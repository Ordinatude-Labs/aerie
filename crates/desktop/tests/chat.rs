//! The chat surface, end to end, without a window.
//!
//! The window has no API key and must not need one, so this is where the loopback trust is proved
//! against a real embedded hub rather than a fake: the request goes over `127.0.0.1`, with no
//! `Authorization` header, and comes back as a reply (ADR 0032).

use std::path::PathBuf;

use aerie_desktop::hub::{self, ChatMessage, SetupForm};

/// A directory that is removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("aerie-chat-{name}-{}", std::process::id()));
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

/// A provider on loopback that answers one completion with a fixed reply.
///
/// Reading the request first is what makes the assertion about the reply meaningful: an endpoint
/// that never read the body could answer before the client had finished writing it.
async fn start_provider(reply: &'static str) -> String {
    start_provider_with(reply, serde_json::Value::Null).await
}

/// The same provider, answering with the `aerie` key the hub adds to a turn it ran itself.
async fn start_provider_with(reply: &'static str, aerie: serde_json::Value) -> String {
    delayed_provider(reply, aerie, std::time::Duration::ZERO).await
}

async fn delayed_provider(
    reply: &'static str,
    aerie: serde_json::Value,
    delay: std::time::Duration,
) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a provider port");
    let address = listener.local_addr().expect("the provider address");
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let aerie = aerie.clone();
            tokio::spawn(async move {
                use tokio::io::AsyncWriteExt as _;
                let request = read_request(&mut stream).await;
                assert!(
                    !request.is_empty(),
                    "the hub sent no request to the provider"
                );
                tokio::time::sleep(delay).await;
                let body = serde_json::json!({
                    "id": "chatcmpl-test",
                    "object": "chat.completion",
                    "choices": [{
                        "index": 0,
                        "message": { "role": "assistant", "content": reply },
                        "finish_reason": "stop",
                    }],
                    "aerie": aerie,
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
    format!("http://{address}/v1")
}

/// Reads the whole request, not one segment of it.
///
/// The hub writes headers and body separately; answering after one partial read could leave body
/// bytes queued and reset the connection before the reply was read.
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

/// A provider on loopback that answers a streaming request with two delayed content deltas.
async fn start_streaming_provider() -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a provider port");
    let address = listener.local_addr().expect("the provider address");
    tokio::spawn(async move {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let count = stream.read(&mut chunk).await.unwrap_or(0);
            if count == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..count]);
            if let Some(head_end) = buffer
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .map(|at| at + 4)
            {
                let head = String::from_utf8_lossy(&buffer[..head_end]);
                let length = head
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.trim()
                            .eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                if buffer.len() >= head_end + length {
                    break;
                }
            }
        }
        let first = "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n";
        let rest = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"\"},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let body = format!("{first}{rest}");
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        let _ = stream.write_all(head.as_bytes()).await;
        let _ = stream.write_all(first.as_bytes()).await;
        let _ = stream.flush().await;
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        let _ = stream.write_all(rest.as_bytes()).await;
        let _ = stream.flush().await;
    });
    format!("http://{address}/v1")
}

/// A hub with an owner and one provider, started the way the window starts it.
async fn started(scratch: &Scratch, base_url: &str) -> hub::Running {
    let store = aerie_store::Store::open(&scratch.0.join("hub.db"))
        .await
        .expect("a store");
    hub::ensure_master_key(&scratch.0, &store)
        .await
        .expect("a master key");
    // An empty credential is a local endpoint, which is the one case that needs none.
    aerie_store::providers::add(
        store.pool(),
        None,
        "default",
        aerie_store::providers::Kind::OpenAICompatible,
        aerie_store::providers::ReasoningDialect::OpenAi,
        base_url,
        "",
        &["test-model".to_owned()],
    )
    .await
    .expect("a provider");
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
            base_url: String::new(),
            api_key: String::new(),
            models: String::new(),
            reasoning: "openai".to_owned(),
            profile: "solo".to_owned(),
            pack: String::new(),
        },
    )
    .await
    .expect("the first run is accepted");
    running
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_waits_past_the_short_management_request_timeout() {
    let scratch = Scratch::new("slow-reply");
    let delay = aerie_hub::http::DEFAULT_COMMAND_TIMEOUT + std::time::Duration::from_secs(1);
    let base_url = delayed_provider("Still here.", serde_json::Value::Null, delay).await;
    let running = started(&scratch, &base_url).await;
    let reply = hub::chat(
        &running.address,
        &[ChatMessage {
            role: "user",
            content: "Are you there?".to_owned(),
            sender: String::new(),
            thread_id: String::new(),
            created_at: 0,
        }],
    )
    .await
    .expect("a slow turn should reach the window");
    assert_eq!(reply.content, "Still here.");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_window_sends_a_prompt_with_no_key_and_gets_the_reply() {
    let scratch = Scratch::new("reply");
    let base_url = start_provider("Hello from the provider.").await;
    let running = started(&scratch, &base_url).await;

    let reply = hub::chat(
        &running.address,
        &[ChatMessage {
            role: "user",
            content: "Are you there?".to_owned(),
            sender: String::new(),
            thread_id: String::new(),
            created_at: 0,
        }],
    )
    .await
    .expect("the hub answers a loopback peer without a key");
    assert_eq!(reply.content, "Hello from the provider.");
    assert!(
        reply.calls.is_empty(),
        "a turn that ran no tools reported calls"
    );
    // A provider that answers plain JSON to a streaming request produces no invented deltas.
    let page = hub::trace(&running.address, 0)
        .await
        .expect("the live trace is readable");
    assert!(
        page.events.iter().all(|event| event.kind != "model.delta"),
        "a plain JSON reply invented a model delta"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_streaming_provider_reaches_the_window_trace_while_the_reply_is_still_open() {
    let scratch = Scratch::new("stream");
    let base_url = start_streaming_provider().await;
    let running = started(&scratch, &base_url).await;
    let address = running.address.clone();
    let chat = tokio::spawn(async move {
        hub::chat_in(
            &address,
            &[ChatMessage {
                role: "user",
                content: "Say hello.".to_owned(),
                sender: String::new(),
                thread_id: String::new(),
                created_at: 0,
            }],
            &[],
            None,
            "Aerie",
            "",
        )
        .await
    });

    let mut saw_first_delta = false;
    for _ in 0..40 {
        let page = hub::trace(&running.address, 0)
            .await
            .expect("the live trace is readable");
        if page
            .events
            .iter()
            .any(|event| event.kind == "model.delta" && event.text == "Hel")
        {
            saw_first_delta = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        saw_first_delta,
        "the window did not see the first delta while the provider stream was still open"
    );

    let reply = chat.await.expect("the chat task").expect("the reply");
    assert_eq!(reply.content, "Hello");
    let page = hub::trace(&running.address, 0)
        .await
        .expect("the live trace is readable");
    let kinds: Vec<&str> = page
        .events
        .iter()
        .map(|event| event.kind.as_str())
        .collect();
    assert_eq!(
        kinds,
        [
            "run.started",
            "model.asked",
            "model.delta",
            "model.delta",
            "run.finished"
        ]
    );
    let runs = hub::trace_runs(&running.address, 10)
        .await
        .expect("the stored run history is readable");
    assert_eq!(runs.len(), 1, "{runs:?}");
    assert_eq!(runs[0].run_id, page.events[0].run_id);
    assert_eq!(runs[0].actor, "Aerie");
    assert_eq!(runs[0].state, "done");
    assert_eq!(runs[0].event_count, 5);
    let stored = hub::trace_run(&running.address, &runs[0].run_id)
        .await
        .expect("the stored run replays");
    assert_eq!(stored.len(), 5);
    assert_eq!(stored[2].text, "Hel");
    assert_eq!(stored[3].text, "lo");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_turn_that_ran_tools_reports_what_it_did() {
    // The window draws the calls under the reply, so what the hub put in the answer has to survive
    // the trip through the client. A turn with no words and one call is still a turn.
    let scratch = Scratch::new("calls");
    let base_url = start_provider_with(
        "",
        serde_json::json!({
            "calls": [
                { "tool": "read_file", "action": "notes.txt", "decision": "allowed" },
                { "tool": "run_host", "action": "ls -1", "decision": "refused" },
            ],
        }),
    )
    .await;
    let running = started(&scratch, &base_url).await;

    let reply = hub::chat(
        &running.address,
        &[ChatMessage {
            role: "user",
            content: "What is in notes.txt?".to_owned(),
            sender: String::new(),
            thread_id: String::new(),
            created_at: 0,
        }],
    )
    .await
    .expect("a turn that acted and said nothing is still a reply");
    assert_eq!(reply.content, "");
    assert_eq!(reply.calls.len(), 2);
    assert_eq!(reply.calls[0].tool, "read_file");
    assert_eq!(reply.calls[0].action, "notes.txt");
    assert_eq!(reply.calls[0].decision, "allowed");
    assert_eq!(reply.calls[1].decision, "refused");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_surfaces_read_the_hub_with_no_key() {
    // Security, Teams, Secrets, and the mailbox are the window's own reads and hold no key
    // (ADR 0032). A hub with an owner and no team answers all of them; the point is that none is
    // refused.
    let scratch = Scratch::new("surfaces");
    let base_url = start_provider("unused").await;
    let running = started(&scratch, &base_url).await;

    let status = hub::window_view(&running.address, "status")
        .await
        .expect("the status surface answers");
    assert_eq!(status["machines"]["total"], 0);
    assert!(status["provider"].is_object(), "{status}");

    let teams = hub::window_view(&running.address, "teams")
        .await
        .expect("the teams surface answers");
    assert!(teams["teams"].is_array(), "{teams}");

    let secrets = hub::window_view(&running.address, "secrets")
        .await
        .expect("the secrets surface answers");
    assert!(secrets["providers"].is_array(), "{secrets}");

    // The prefix is a read: nothing on it accepts a write.
    assert!(
        hub::window_view(&running.address, "teams/../providers")
            .await
            .is_err()
    );
    assert!(hub::window_view(&running.address, "").await.is_err());

    // The mailbox is the window's own read and relay, and neither holds a key either. The relay is
    // a loopback POST and the hub stamps the origin it witnessed.
    assert!(
        hub::messages(&running.address, "Aerie")
            .await
            .expect("an empty mailbox over loopback")
            .is_empty(),
        "a fresh installation has no messages"
    );

    let body = serde_json::to_vec(&serde_json::json!({
        "to": "Aerie",
        "body": "please check the build",
        "kind": "relay",
    }))
    .expect("a relay body");
    let client =
        hub::HubClient::new(&running.address, &running.owner_secret).expect("a hub client");
    let request = client
        .post_request(
            aerie_hub::workspace::MESSAGES,
            &[],
            "application/json",
            &body,
        )
        .expect("a request");
    let answer = client
        .exchange(&request)
        .await
        .expect("the hub answers the relay without a key");
    assert_eq!(
        answer.status,
        200,
        "{}",
        String::from_utf8_lossy(&answer.body)
    );

    let list = hub::messages(&running.address, "Aerie")
        .await
        .expect("the mailbox over loopback");
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].origin, "human", "the hub's stamp, not the caller's");
    assert_eq!(list[0].body, "please check the build");
    assert!(list[0].is_for_a_person() || list[0].to == "Aerie");
    assert!(
        !list[0].is_urgent(),
        "a relay is normal priority by default"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hub_with_no_owner_refuses_the_window_rather_than_answering() {
    // A fresh hub has nobody to attribute a local request to, so the composer says so instead of
    // getting a provider's answer.
    let scratch = Scratch::new("no-owner");
    let running = hub::start(&scratch.0).expect("the embedded hub starts");
    let refused = hub::chat(
        &running.address,
        &[ChatMessage {
            role: "user",
            content: "Are you there?".to_owned(),
            sender: String::new(),
            thread_id: String::new(),
            created_at: 0,
        }],
    )
    .await;
    assert!(
        refused.is_err(),
        "a hub with no owner served a chat request"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hub_with_no_provider_refuses_with_a_sentence() {
    let scratch = Scratch::new("no-provider");
    let running = hub::start(&scratch.0).expect("the embedded hub starts");
    // The window mints its token from the form, which is only reachable once the hub answers, so
    // the store is already migrated by the time this opens it.
    hub::setup_state(&running.address)
        .await
        .expect("the hub answers");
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
            base_url: String::new(),
            api_key: String::new(),
            models: String::new(),
            reasoning: "openai".to_owned(),
            profile: "solo".to_owned(),
            pack: String::new(),
        },
    )
    .await
    .expect("the first run is accepted");

    let refused = hub::chat(
        &running.address,
        &[ChatMessage {
            role: "user",
            content: "Are you there?".to_owned(),
            sender: String::new(),
            thread_id: String::new(),
            created_at: 0,
        }],
    )
    .await
    .expect_err("a hub with no provider cannot answer");
    assert!(
        !refused.message().is_empty(),
        "the refusal is a sentence a person can act on"
    );
}
