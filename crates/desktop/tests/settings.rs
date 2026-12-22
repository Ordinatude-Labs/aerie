//! The settings surface, end to end, without a window.
//!
//! The window's one write is the provider that answers. It exists because a key entered at setup
//! can be wrong, or later rotated, and a person who cannot fix it from the window they just used is
//! a person who has to find a terminal. These tests prove the fix reaches the next message: the hub
//! is started with one key, the surface saves another, and the provider sees the second one.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aerie_desktop::hub::{self, ChatMessage, SetupForm};

/// A directory that is removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("aerie-settings-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What one provider request carried, as the provider saw it.
#[derive(Clone, Debug, Default)]
struct Recorded {
    authorization: String,
    request: String,
}

/// A provider on loopback that answers every request, and records what it was sent.
async fn start_provider(reply: &'static str) -> (String, Arc<Mutex<Vec<Recorded>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a provider port");
    let address = listener.local_addr().expect("the provider address");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let recorded = Arc::clone(&recorded);
            tokio::spawn(async move {
                use tokio::io::AsyncWriteExt as _;
                let request = read_request(&mut stream).await;
                assert!(
                    !request.is_empty(),
                    "the hub sent no request to the provider"
                );
                let authorization = request
                    .lines()
                    .find_map(|line| {
                        line.split_once(':').and_then(|(name, value)| {
                            name.eq_ignore_ascii_case("authorization")
                                .then(|| value.trim().to_owned())
                        })
                    })
                    .unwrap_or_default();
                recorded.lock().unwrap().push(Recorded {
                    authorization,
                    request,
                });
                let body = serde_json::json!({
                    "id": "chatcmpl-test",
                    "object": "chat.completion",
                    "choices": [{
                        "index": 0,
                        "message": { "role": "assistant", "content": reply },
                        "finish_reason": "stop",
                    }],
                })
                .to_string();
                let answer = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(answer.as_bytes()).await;
                let _ = stream.flush().await;
            });
        }
    });
    (format!("http://{address}/v1"), seen)
}

/// Reads the whole request, not one segment of it.
///
/// Headers and body are written separately, so one `read` can return only the head and leave the
/// body in the socket. Recording that partial read made the instruction check flaky under CI load.
async fn read_request(stream: &mut tokio::net::TcpStream) -> String {
    use tokio::io::AsyncReadExt as _;
    let mut request = String::new();
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = stream.read(&mut buffer).await.unwrap_or(0);
        if read == 0 {
            break;
        }
        request.push_str(&String::from_utf8_lossy(&buffer[..read]));
        if let Some(end) = request.find("\r\n\r\n") {
            let length = content_length(&request[..end]);
            if request.len() >= end + 4 + length {
                break;
            }
        }
    }
    request
}

/// The content length a request's head declares, or zero when it declares none.
fn content_length(head: &str) -> usize {
    head.lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())?
        })
        .unwrap_or(0)
}

/// A hub with an owner and one provider, started the way the window starts it.
async fn started(scratch: &Scratch, base_url: &str, api_key: &str) -> hub::Running {
    // The store and the key first, the way the window's own first start leaves them, so the hub
    // thread opens a database that is already migrated.
    let store = aerie_store::Store::open(&scratch.0.join("hub.db"))
        .await
        .expect("a store");
    hub::ensure_master_key(&scratch.0, &store)
        .await
        .expect("a master key");
    store.close().await;
    let running = hub::start(&scratch.0).expect("the embedded hub starts");
    let token = hub::first_run_token(&scratch.0, "the test")
        .await
        .expect("a first-run token");
    hub::complete_setup(
        &running.address,
        &token,
        &SetupForm {
            name: "Aerie".to_owned(),
            owner: "owner".to_owned(),
            password: String::new(),
            base_url: base_url.to_owned(),
            api_key: api_key.to_owned(),
            models: "test-model".to_owned(),
            reasoning: "openai".to_owned(),
            profile: "solo".to_owned(),
            pack: String::new(),
        },
    )
    .await
    .expect("the first run is accepted");
    running
}

/// One question, as the window asks it.
fn question() -> [ChatMessage; 1] {
    [ChatMessage {
        role: "user",
        content: "Are you there?".to_owned(),
        sender: String::new(),
        thread_id: String::new(),
        created_at: 0,
    }]
}

#[tokio::test(flavor = "multi_thread")]
async fn the_key_typed_at_setup_can_be_replaced_from_the_window() {
    // The complaint this surface answers: the hub was set up with the wrong key and every message
    // failed. The fix is a new key on the same endpoint, and the next message has to use it without
    // the program being restarted.
    let scratch = Scratch::new("replace-key");
    let (base_url, seen) = start_provider("Hello again.").await;
    let running = started(&scratch, &base_url, "sk-wrong").await;

    let listed = hub::providers(&running.address)
        .await
        .expect("the settings surface reads the provider");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, "default");
    assert_eq!(listed[0].base_url, base_url);
    assert!(listed[0].has_key, "the setup key is stored");
    assert!(listed[0].enabled);

    // The window never receives the key, so the field it shows is empty and empty means "keep
    // what is stored". A typed value replaces it.
    let new_key = "sk-right";
    let saved = hub::save_provider(
        &running.address,
        "default",
        "openai",
        &base_url,
        "test-model",
        new_key,
        true,
        "",
    )
    .await
    .expect("the surface saves the provider");
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].base_url, base_url);
    assert!(saved[0].has_key);

    let reply = hub::chat(&running.address, &question())
        .await
        .expect("the next message is answered");
    assert_eq!(reply.content, "Hello again.");
    let seen = seen.lock().unwrap().clone();
    let last = seen.last().cloned().unwrap_or_default();
    assert!(
        last.authorization.ends_with(new_key),
        "the provider was not sent the key that replaced the old one"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_endpoint_is_the_one_the_next_message_uses() {
    // The second half of the same complaint: the address can be wrong too, and a person who moved
    // from one vendor to another should not have to reinstall.
    let scratch = Scratch::new("move-endpoint");
    let (_wrong_url, wrong_seen) = start_provider("from the wrong endpoint").await;
    let (right_url, right_seen) = start_provider("from the right endpoint").await;
    let stored_key = "sk-one";
    let running = started(&scratch, &_wrong_url, stored_key).await;

    hub::save_provider(
        &running.address,
        "default",
        "openai",
        &right_url,
        "test-model",
        "",
        true,
        "",
    )
    .await
    .expect("the surface moves the endpoint");

    let reply = hub::chat(&running.address, &question())
        .await
        .expect("the next message is answered");
    assert_eq!(reply.content, "from the right endpoint");
    assert!(
        wrong_seen.lock().unwrap().is_empty(),
        "the old endpoint was still asked"
    );
    // No key was typed, so the one that was stored is still the one used.
    let seen = right_seen.lock().unwrap().clone();
    let last = seen.last().cloned().unwrap_or_default();
    assert!(
        last.authorization.ends_with(stored_key),
        "an edit that typed no key did not keep the stored one"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_provider_can_be_turned_off_from_the_window() {
    // Disabling is how a person says "not this one", and it is a stored row rather than a delete:
    // the key stays sealed and comes back with the switch.
    let scratch = Scratch::new("disable");
    let (base_url, _seen) = start_provider("unused").await;
    let running = started(&scratch, &base_url, "sk-one").await;

    let saved = hub::save_provider(
        &running.address,
        "default",
        "openai",
        &base_url,
        "test-model",
        "",
        false,
        "",
    )
    .await
    .expect("the surface disables the provider");
    assert!(!saved[0].enabled);
    assert!(saved[0].has_key, "the key is kept, not dropped");

    let refused = hub::chat(&running.address, &question()).await;
    assert!(refused.is_err(), "a disabled provider answered a message");

    let saved = hub::save_provider(
        &running.address,
        "default",
        "openai",
        &base_url,
        "test-model",
        "",
        true,
        "",
    )
    .await
    .expect("the surface enables it again");
    assert!(saved[0].enabled);
    assert_eq!(
        hub::chat(&running.address, &question())
            .await
            .expect("the enabled provider answers")
            .content,
        "unused"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_names_what_is_wrong_and_changes_nothing() {
    let scratch = Scratch::new("refusal");
    let (base_url, _seen) = start_provider("unused").await;
    let running = started(&scratch, &base_url, "sk-one").await;

    // A remote endpoint needs a key, and this provider has none to keep only if it never had one.
    // Here it has one, so the refusal that has to come back is about the address: https, or
    // loopback.
    let refused = hub::save_provider(
        &running.address,
        "default",
        "openai",
        "http://example.test/v1",
        "test-model",
        "",
        true,
        "",
    )
    .await
    .expect_err("a remote plaintext address is refused");
    assert!(
        refused.message().contains("not safe"),
        "the sentence names the rule: {}",
        refused.message()
    );

    let listed = hub::providers(&running.address)
        .await
        .expect("the surface still reads the provider");
    assert_eq!(listed[0].base_url, base_url, "the row was not changed");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_picked_in_the_window_is_the_model_the_provider_is_asked_for() {
    // The composer's picker: the person says "answer with this one". The name travels in a header of
    // its own so the hub routes to it, and the provider it chose is the one that answers.
    let scratch = Scratch::new("pick-model");
    let (base_url, _seen) = start_provider("from the chosen model").await;
    let running = started(&scratch, &base_url, "sk-one").await;

    let reply = hub::chat_with(&running.address, &question(), &[], Some("test-model"), "")
        .await
        .expect("the chosen model answers");
    assert_eq!(reply.content, "from the chosen model");

    // A model nobody serves is a refusal with the names that exist, not a silent substitution.
    let refused = hub::chat_with(&running.address, &question(), &[], Some("gpt-9"), "")
        .await
        .expect_err("a model nobody serves answered");
    assert!(
        refused.message().contains("gpt-9"),
        "the refusal names the model: {}",
        refused.message()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_is_a_listed_row_whose_instructions_and_model_are_its_own() {
    let scratch = Scratch::new("bots");
    let (base_url, seen) = start_provider("from the reviewer").await;
    let running = started(&scratch, &base_url, "sk-one").await;

    // A fresh installation lists the one assistant it comes with.
    let bots = hub::bots(&running.address).await.expect("the list answers");
    assert_eq!(bots.len(), 1);
    assert_eq!(bots[0].name, "Aerie");

    let bots = hub::save_bot(
        &running.address,
        "Reviewer",
        "test-model",
        "You are terse.",
        true,
        "",
    )
    .await
    .expect("the bot is saved");
    assert_eq!(bots.len(), 2);
    let reviewer = bots
        .iter()
        .find(|bot| bot.name == "Reviewer")
        .expect("the saved bot is listed");
    assert_eq!(reviewer.model, "test-model");
    assert_eq!(reviewer.instructions, "You are terse.");

    // A conversation held with it carries what it was told to be, as a system turn.
    let reply = hub::chat_with(
        &running.address,
        &[
            hub::ChatMessage {
                role: "system",
                content: reviewer.instructions.clone(),
                sender: String::new(),
                thread_id: String::new(),
                created_at: 0,
            },
            hub::ChatMessage {
                role: "user",
                content: "Are you there?".to_owned(),
                sender: String::new(),
                thread_id: String::new(),
                created_at: 0,
            },
        ],
        &[],
        Some(&reviewer.model),
        // The bot's name, which is what lets the hub find its workspace and its container.
        &reviewer.name,
    )
    .await
    .expect("the bot answers");
    assert_eq!(reply.content, "from the reviewer");
    let request = seen
        .lock()
        .unwrap()
        .last()
        .map(|recorded| recorded.request.clone())
        .unwrap_or_default();
    assert!(
        request.contains("You are terse."),
        "the instructions did not reach the provider"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_right_column_lists_the_secrets_a_bot_may_reach() {
    let scratch = Scratch::new("vault-list");
    let (base_url, _seen) = start_provider("unused").await;
    let running = started(&scratch, &base_url, "sk-one").await;

    // The window reads its bots first, which is what creates the installation's own assistant.
    let bots = hub::bots(&running.address)
        .await
        .expect("the bot list answers");
    assert_eq!(bots[0].name, "Aerie");

    // Nothing is stored yet, and the panel says so with an empty list rather than a refusal.
    let empty = hub::vault(&running.address, "Aerie")
        .await
        .expect("the read answers");
    assert!(empty.is_empty());

    // The hub's own route stores one, sealed; the window only ever sees the name and the vault.
    put_secret(&running, "hub", "shared-key", "hunter2").await;
    let entries = hub::vault(&running.address, "Aerie")
        .await
        .expect("the read answers");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "shared-key");
    assert_eq!(entries[0].scope, "hub");
    assert!(
        !format!("{entries:?}").contains("hunter2"),
        "a value reached the window"
    );
}

/// Stores one secret through the hub's own route, the way the window's dialog will.
async fn put_secret(running: &hub::Running, scope: &str, name: &str, value: &str) {
    let target = aerie_hub::http::Target::parse(&running.address).expect("a target");
    let body = serde_json::json!({
        "action": "put",
        "scope": scope,
        "for_selected_bot": true,
        "name": name,
        "value": value,
    });
    let bytes = serde_json::to_vec(&body).expect("a body");
    let request = aerie_hub::http::post_request(
        &target,
        aerie_hub::workspace::VAULT,
        &[],
        "application/json",
        &bytes,
    )
    .expect("a request");
    let answer = aerie_hub::http::exchange(&target, &aerie_hub::http::Limits::default(), &request)
        .await
        .expect("the hub answers");
    assert_eq!(
        answer.status,
        200,
        "{}",
        String::from_utf8_lossy(&answer.body)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn teams_are_created_and_managed_from_the_window() {
    // The sentence this replaces was "a team is created from the hub's command line": a control that
    // made a person leave the program to use it.
    let scratch = Scratch::new("teams");
    let (base_url, _seen) = start_provider("unused").await;
    let running = started(&scratch, &base_url, "sk-one").await;

    let empty = hub::teams(&running.address)
        .await
        .expect("the list answers");
    assert!(empty.is_empty());

    let teams = hub::save_team(&running.address, "create", "", "", "Lab Crew")
        .await
        .expect("the team is created");
    assert_eq!(teams.len(), 1);
    assert_eq!(teams[0].name, "Lab Crew");
    assert_eq!(teams[0].slug, "lab-crew");
    // The account that made it is its first member and its owner.
    assert_eq!(teams[0].members.len(), 1);
    assert_eq!(teams[0].members[0].0, "owner");
    assert_eq!(teams[0].members[0].1, "active");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_team_change_that_cannot_work_says_why_and_leaves_the_list_alone() {
    let scratch = Scratch::new("teams-refuse");
    let (base_url, _seen) = start_provider("unused").await;
    let running = started(&scratch, &base_url, "sk-one").await;
    hub::save_team(&running.address, "create", "", "", "Lab")
        .await
        .expect("the team is created");

    let refused = hub::save_team(&running.address, "add-member", "Lab", "ghost", "")
        .await
        .expect_err("an account that does not exist was added");
    assert!(
        refused.message().contains("ghost"),
        "the sentence names the account: {}",
        refused.message()
    );
    let teams = hub::teams(&running.address)
        .await
        .expect("the list answers");
    assert_eq!(teams.len(), 1);
    assert_eq!(teams[0].members.len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_team_is_joined_with_a_link_that_works_once() {
    // How an account joins without anybody typing a name: the inviter makes a link, the person
    // pastes it, and the hub compares a hash rather than revealing whether an account exists.
    let scratch = Scratch::new("invite");
    let (base_url, _seen) = start_provider("unused").await;
    let running = started(&scratch, &base_url, "sk-one").await;
    hub::save_team(&running.address, "create", "", "", "Lab")
        .await
        .expect("the team is created");

    let (teams, issued) = hub::invite_to_team(&running.address, "Lab", "")
        .await
        .expect("the invitation is made");
    let token = issued.token;
    assert!(!token.is_empty(), "the invitation returns its token once");
    // An invitation carries no key. A machine is on one network at a time (ADR 0041), so a team is
    // reached by sharing its node with the person, not by moving their machine onto it.
    assert!(issued.node.is_empty(), "a team with no node has no name");
    assert_eq!(teams[0].invitations.len(), 1);
    assert!(
        !format!("{teams:?}").contains(&token),
        "a listing carried the token"
    );

    // The account this window is signed in as is already a member, so accepting is a no-op for the
    // membership and proves the token itself: one use, then nothing.
    hub::accept_invitation(&running.address, &token)
        .await
        .expect("the link is accepted");
    let again = hub::accept_invitation(&running.address, &token).await;
    assert!(again.is_err(), "a link was accepted twice");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_invitation_can_be_revoked_from_the_window() {
    let scratch = Scratch::new("revoke");
    let (base_url, _seen) = start_provider("unused").await;
    let running = started(&scratch, &base_url, "sk-one").await;
    hub::save_team(&running.address, "create", "", "", "Lab")
        .await
        .expect("the team is created");
    let (teams, issued) = hub::invite_to_team(&running.address, "Lab", "")
        .await
        .expect("the invitation is made");
    let id = teams[0].invitations[0].0.clone();
    let (teams, _) = hub::revoke_invitation(&running.address, &id)
        .await
        .expect("the invitation is revoked");
    assert!(teams[0].invitations.is_empty());
    let refused = hub::accept_invitation(&running.address, &issued.token).await;
    assert!(refused.is_err(), "a revoked link was accepted");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_network_is_configured_from_the_window_and_names_this_machine() {
    // The wizard's Network step and the Settings panel write through this: one credential, sealed,
    // and a label that is ours to choose because the suffix belongs to Tailscale.
    let scratch = Scratch::new("network");
    let (base_url, _seen) = start_provider("unused").await;
    let running = started(&scratch, &base_url, "sk-one").await;

    let (before, _) = hub::network(&running.address)
        .await
        .expect("the read answers");
    assert!(!before.configured, "a fresh hub has no credential");
    assert!(before.label.starts_with("aerie-"), "{}", before.label);
    assert!(before.device_name.is_empty(), "there is no suffix yet");

    hub::save_network(
        &running.address,
        "configure",
        &hub::NetworkFields {
            client_id: "client-1".to_owned(),
            secret: "hunter2".to_owned(),
            dns_name: "Lab.TS.net".to_owned(),
            ..hub::NetworkFields::default()
        },
    )
    .await
    .expect("the credential is recorded");

    let (after, teams) = hub::network(&running.address)
        .await
        .expect("the read answers");
    assert!(after.configured);
    assert_eq!(after.client_id, "client-1");
    assert_eq!(after.dns_name, "lab.ts.net");
    assert_eq!(
        after.device_name,
        format!("{}.lab.ts.net", after.label),
        "the name is the label and the suffix"
    );
    assert!(teams.is_empty(), "no team has been made yet");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_team_records_the_node_its_members_reach() {
    // A team has a network of its own, and one node is the way in (ADR 0041). The identifier comes
    // off the owner's own Tailscale console, so it is recorded rather than derived; a team with no
    // node is a team on one machine, which is a real deployment.
    let scratch = Scratch::new("network-team");
    let (base_url, _seen) = start_provider("unused").await;
    let running = started(&scratch, &base_url, "sk-one").await;
    let teams = hub::save_team(&running.address, "create", "", "", "Lab Crew")
        .await
        .expect("the team is created");
    assert_eq!(teams.len(), 1);
    assert!(
        teams[0].node.is_empty(),
        "a new team has no node until somebody records one"
    );

    hub::save_network(
        &running.address,
        "team-node",
        &hub::NetworkFields {
            team: "Lab Crew".to_owned(),
            code: "n123ABC".to_owned(),
            dns_name: "hub.lab.ts.net".to_owned(),
            ..hub::NetworkFields::default()
        },
    )
    .await
    .expect("the node is recorded");

    let (_, network) = hub::network(&running.address)
        .await
        .expect("the read answers");
    let team = network
        .iter()
        .find(|team| team.name == "Lab Crew")
        .expect("the team is listed on the network");
    assert_eq!(team.node, "n123ABC");
    assert_eq!(team.dns_name, "hub.lab.ts.net");
    assert!(team.shares.is_empty(), "nobody has been given the node yet");

    // The teams route carries the same place, because the Teams panel draws from it.
    let teams = hub::teams(&running.address)
        .await
        .expect("the list answers");
    assert_eq!(teams[0].node, "n123ABC");
    assert_eq!(teams[0].node_name, "hub.lab.ts.net");
}

#[tokio::test(flavor = "multi_thread")]
async fn sharing_a_team_node_needs_a_credential_and_says_so() {
    let scratch = Scratch::new("network-share");
    let (base_url, _seen) = start_provider("unused").await;
    let running = started(&scratch, &base_url, "sk-one").await;
    hub::save_team(&running.address, "create", "", "", "Lab Crew")
        .await
        .expect("the team is created");

    // A team with no node has nothing to share, and the refusal names the missing step rather than
    // asking Tailscale about a node that does not exist.
    let refused = hub::save_network(
        &running.address,
        "share",
        &hub::NetworkFields {
            team: "Lab Crew".to_owned(),
            email: "someone@example.com".to_owned(),
            ..hub::NetworkFields::default()
        },
    )
    .await
    .expect_err("a team with no node was shared");
    assert!(
        refused.message().to_lowercase().contains("node"),
        "{}",
        refused.message()
    );

    hub::save_network(
        &running.address,
        "team-node",
        &hub::NetworkFields {
            team: "Lab Crew".to_owned(),
            code: "n123ABC".to_owned(),
            dns_name: "hub.lab.ts.net".to_owned(),
            ..hub::NetworkFields::default()
        },
    )
    .await
    .expect("the node is recorded");

    // Sharing is Tailscale's call, so with no credential it is a refusal that names the credential.
    let refused = hub::save_network(
        &running.address,
        "share",
        &hub::NetworkFields {
            team: "Lab Crew".to_owned(),
            email: "someone@example.com".to_owned(),
            ..hub::NetworkFields::default()
        },
    )
    .await
    .expect_err("a node was shared with no credential");
    assert!(
        refused.message().to_lowercase().contains("credential"),
        "{}",
        refused.message()
    );
}

/// A loopback endpoint that lists two chat models with published prices and records the key it
/// was sent, like a provider card's Fetch models path.
async fn start_models_provider() -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a provider port");
    let address = listener.local_addr().expect("the provider address");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let recorded = Arc::clone(&recorded);
            tokio::spawn(async move {
                use tokio::io::AsyncWriteExt as _;
                let request = read_request(&mut stream).await;
                let authorization = request
                    .lines()
                    .find_map(|line| {
                        line.split_once(':').and_then(|(name, value)| {
                            name.eq_ignore_ascii_case("authorization")
                                .then(|| value.trim().to_owned())
                        })
                    })
                    .unwrap_or_default();
                recorded.lock().unwrap().push(authorization);
                let body = serde_json::json!({
                    "data": [
                        {
                            "id": "small",
                            "metadata": {
                                "capabilities": {"streaming": true, "tools": true},
                                "pricing": {
                                    "input_per_million": 0.06,
                                    "output_per_million": 0.36,
                                    "currency": "USD",
                                    "pricing_tbd": false
                                }
                            }
                        },
                        {
                            "id": "big",
                            "metadata": {
                                "capabilities": {"streaming": true, "reasoning": true},
                                "pricing": {
                                    "input_per_million": 0.18,
                                    "output_per_million": 0.9,
                                    "currency": "USD",
                                    "pricing_tbd": false
                                }
                            }
                        }
                    ]
                })
                .to_string();
                let answer = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(answer.as_bytes()).await;
                let _ = stream.flush().await;
            });
        }
    });
    (format!("http://{address}/v1"), seen)
}

#[tokio::test(flavor = "multi_thread")]
async fn fetch_models_uses_the_stored_key_and_lists_prices() {
    let scratch = Scratch::new("models-price");
    let (base_url, seen) = start_models_provider().await;
    let running = started(&scratch, &base_url, "sk-stored").await;

    let discovered = hub::discover_catalog(&running.address, "default", &base_url, "")
        .await
        .expect("the provider card fetched its models with the stored key");
    assert_eq!(discovered.models, vec!["small", "big"]);
    let small = discovered
        .details
        .iter()
        .find(|model| model.id == "small")
        .expect("the price detail travel with the model");
    assert_eq!(small.input_micros_per_million, Some(60_000));
    assert_eq!(small.output_micros_per_million, Some(360_000));
    assert_eq!(small.capabilities, vec!["streaming", "tools"]);
    let sent = seen.lock().unwrap().clone();
    assert!(
        sent.iter().any(|header| header.ends_with("sk-stored")),
        "the stored key was not opened for discovery: {sent:?}"
    );

    let providers = hub::providers(&running.address)
        .await
        .expect("Settings reads the provider card");
    let provider = providers
        .iter()
        .find(|provider| provider.name == "default")
        .expect("the provider is listed");
    assert_eq!(provider.models, vec!["small", "big"]);
    let price = provider
        .prices
        .iter()
        .find(|price| price.model == "small")
        .expect("discovery persisted the published price");
    assert_eq!(price.input_micros_per_million, 60_000);
    assert_eq!(price.output_micros_per_million, 360_000);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_join_code_with_no_credential_is_refused_and_says_why() {
    let scratch = Scratch::new("network-code");
    let (base_url, _seen) = start_provider("unused").await;
    let running = started(&scratch, &base_url, "sk-one").await;
    let refused = hub::save_network(&running.address, "code", &hub::NetworkFields::default())
        .await
        .expect_err("a code was made with no credential");
    assert!(
        refused.message().to_lowercase().contains("credential"),
        "{}",
        refused.message()
    );
}
