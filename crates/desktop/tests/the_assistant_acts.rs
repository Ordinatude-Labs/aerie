//! One tool call, executed: the assistant acts.
//!
//! Every other test in this crate proves a seam. This one proves the whole: a **model** asks for a
//! tool, the hub offers it, the executor asks the **machine** over the admin channel, an enrolled
//! **agent** reads a file out of the bot's workspace, the result goes back to the model, and the
//! model's answer is what the window receives.
//!
//! The model is a fake on loopback, because a real one would make this test need a key, a network, and
//! a bill. Everything else is real: the embedded hub, the agent binary, the identity, the socket, and
//! the file.
//!
//! It skips — with a sentence, not a failure — when this host has no `aerie-agent` beside the test
//! binary, because the gate builds it and a bare `cargo test -p aerie-desktop` may not have.

// The admin channel is a Unix socket, so a host without one cannot dispatch the tool call this
// test proves. The window and the hub still run there; the machine refuses jobs by design.
#![cfg(all(unix, not(any(target_os = "android", target_os = "ios"))))]

use std::io::Write as _;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aerie_desktop::hub::{self, ChatMessage, SetupForm};

/// How long the machine gets to enrol, connect, and answer. Generous, because a debug agent starts a
/// runtime; the number that matters is that it is bounded.
const PATIENCE: Duration = Duration::from_secs(90);

/// What the fake model was sent, in order.
type Seen = Arc<Mutex<Vec<String>>>;

#[tokio::test(flavor = "multi_thread")]
async fn the_assistant_reads_a_file_out_of_its_workspace_and_answers_with_it() {
    let Ok(agent_binary) = aerie_desktop::agent::binary() else {
        eprintln!(
            "skipped: no aerie-agent beside the test binary; run `cargo build --workspace --bins`"
        );
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path();
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new("info"))
        .with_test_writer()
        .try_init();

    // The model: first it asks for the tool, then it answers with what it was given.
    let (base_url, seen) = start_model().await;

    // A hub with an owner and that provider, the way the window's first run leaves it.
    {
        let store = aerie_store::Store::open(&data_dir.join("hub.db"))
            .await
            .expect("a store");
        hub::ensure_master_key(data_dir, &store)
            .await
            .expect("a master key");
        store.close().await;
    }
    let running = hub::start(data_dir).expect("the embedded hub starts");
    let address = running.address.clone();
    {
        let token = hub::first_run_token(data_dir, "the test")
            .await
            .expect("a first-run token");
        hub::complete_setup(
            &address,
            &token,
            &SetupForm {
                name: "Aerie".to_owned(),
                owner: "owner".to_owned(),
                password: String::new(),
                base_url,
                api_key: "sk-test".to_owned(),
                models: "test-model".to_owned(),
                reasoning: "openai".to_owned(),
                profile: "solo".to_owned(),
                pack: String::new(),
            },
        )
        .await
        .expect("the first run is accepted");
    }

    // The bot's workspace, with one file in it. This is the file the model will ask for, and the only
    // way it can know the word inside is if a real tool read it.
    let agent_address = wait_for_agent_address(&running.agent_address);
    let workspace = data_dir.join("workspaces").join("aerie");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("hello.txt"), "the word is marmalade\n").unwrap();

    // A machine: enrolled and connected, exactly as the window's supervisor does it.
    // Reading the bot list is what creates the installation's own bot, which is what the window does
    // when it opens. The turn needs that bot because its name is the header that routes it.
    let bots = hub::bots(&address).await.expect("the bot list");
    assert!(
        bots.iter().any(|bot| bot.name == "Aerie"),
        "the installation has its own bot"
    );
    let url = aerie_desktop::agent::hub_url(&agent_address);
    let agent_config =
        aerie_desktop::agent::write_config(data_dir, &url).expect("the agent config");
    enrol_then_connect(&agent_binary, &agent_config, data_dir);
    wait_for_active(data_dir).await;

    // The turn: the window's own client, with the bot's name, which is what routes it through the
    // tool loop rather than straight to the provider.
    let reply = hub::chat_with(
        &address,
        &[ChatMessage {
            role: "user",
            content: "What is the word in hello.txt?".to_owned(),
            sender: String::new(),
            thread_id: String::new(),
            created_at: 0,
        }],
        &[],
        None,
        "Aerie",
    )
    .await
    .expect("the assistant answered");

    let _ = running;
    assert_eq!(
        reply.content, "the word is marmalade",
        "the answer is the model's, about what the machine read"
    );
    // And the window is told what was done, which is what it draws above the answer. A reply that
    // said the word without saying where it came from is one a person has to take on trust.
    assert_eq!(reply.calls.len(), 1, "one call, reported");
    assert_eq!(reply.calls[0].tool, "read_file");
    assert!(
        reply.calls[0].action.ends_with("hello.txt"),
        "the call names the file: {}",
        reply.calls[0].action
    );
    assert_eq!(reply.calls[0].decision, "allowed");

    // The window's transcript, built from that reply the way the window builds it: the steps in the
    // order they ran, the answer last, and the steps folded behind one line until a person opens it.
    let history: Vec<ChatMessage> = std::iter::once(ChatMessage {
        role: "user",
        content: "What is the word in hello.txt?".to_owned(),
        sender: String::new(),
        thread_id: String::new(),
        created_at: 0,
    })
    .chain(reply.calls.iter().map(|call| ChatMessage {
        role: aerie_desktop::transcript::CALL_ROLE,
        content: aerie_desktop::transcript::encode(&aerie_desktop::transcript::Step {
            tool: call.tool.clone(),
            action: call.action.clone(),
            decision: call.decision.clone(),
        }),
        sender: String::new(),
        thread_id: String::new(),
        created_at: 0,
    }))
    .chain(std::iter::once(ChatMessage {
        role: "assistant",
        content: reply.content.clone(),
        sender: String::new(),
        thread_id: String::new(),
        created_at: 0,
    }))
    .collect();
    let nothing = std::collections::BTreeSet::new();
    let folded = aerie_desktop::transcript::rows(&history, &nothing, &nothing);
    assert_eq!(folded.len(), 3, "the question, one folded step, the answer");
    assert_eq!(folded[1].text, "\u{25b8} 1 step");
    assert_eq!(folded[2].text, "the word is marmalade");
    let opened = aerie_desktop::transcript::rows(&history, &[0].into_iter().collect(), &nothing);
    assert_eq!(
        opened.len(),
        4,
        "the question, the header, the step, the answer"
    );
    assert!(
        opened[2]
            .text
            .starts_with("read_file \u{b7} allowed \u{b7} "),
        "the open step names the tool and the file: {}",
        opened[2].text
    );

    // Two requests, and the second carried the tool's result. The fake model echoes nothing: the word
    // is in that message because a file on this machine held it.
    let requests = seen.lock().unwrap();
    assert_eq!(requests.len(), 2, "one to ask, one to answer");
    assert!(
        !requests[0].contains("marmalade"),
        "the first request could not have known the word"
    );
    assert!(
        requests[1].contains("marmalade"),
        "the second carries the file's contents: {}",
        requests[1]
    );
    assert!(
        requests[1].contains("\"role\":\"tool\""),
        "and carries it as a tool result: {}",
        requests[1]
    );
    // The catalogue was offered, which is what makes a model ask in the first place.
    assert!(
        requests[0].contains("read_file"),
        "the first request offers the tools: {}",
        requests[0]
    );
    drop(requests);

    // And the call is in the chain: one row, carrying the tool and the decision and **not** the
    // file's contents.
    let audit = {
        // Read on a thread of its own: this test is already inside a runtime, and a second one cannot
        // be built inside it.
        let dir = data_dir.to_path_buf();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("a runtime");
            runtime.block_on(async move {
                let store = aerie_store::Store::open(&dir.join("hub.db"))
                    .await
                    .expect("a store");
                let rows = aerie_store::audit::rows_after(store.pool(), 0, 200)
                    .await
                    .expect("the chain");
                store.close().await;
                rows
            })
        })
        .join()
        .expect("the audit thread")
    };
    let call = audit
        .iter()
        .find(|row| row.action == "tool.call")
        .expect("one audit row for the call");
    assert!(
        call.detail_json.contains("read_file"),
        "{}",
        call.detail_json
    );
    assert!(
        !call.detail_json.contains("marmalade"),
        "the chain records what happened, never what was read: {}",
        call.detail_json
    );
}

/// A model on loopback: it asks for `read_file` and then answers with the contents it was given.
async fn start_model() -> (String, Seen) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a provider port");
    let address = listener.local_addr().expect("the provider address");
    let seen: Seen = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                return;
            };
            let recorded = Arc::clone(&recorded);
            tokio::spawn(answer_one(stream, recorded));
        }
    });
    (format!("http://{address}/v1"), seen)
}

/// One request from the hub, answered the way a provider answers.
async fn answer_one(mut stream: tokio::net::TcpStream, recorded: Seen) {
    use tokio::io::AsyncWriteExt as _;
    let request = read_request(&mut stream).await;
    assert!(!request.is_empty(), "the hub sent no request");
    let first = {
        let mut held = recorded.lock().unwrap();
        let first = held.is_empty();
        held.push(request);
        first
    };
    let body = reply_body(first, &recorded).to_string();
    let answer = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(answer.as_bytes()).await;
    let _ = stream.flush().await;
}

/// Reads the whole request, not one segment of it.
///
/// A body split across two reads left unread bytes in the socket, and dropping the connection with
/// data still queued sends a reset: under the gate's parallel load the hub saw the reset instead of
/// the reply, and reported it as a refused credential.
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

/// The reply the fake model sends: a tool call first, then the word it was given.
fn reply_body(first: bool, recorded: &Seen) -> serde_json::Value {
    let message = if first {
        // Ask for the file. The arguments are JSON *text*, which is what a provider sends and what
        // the hub validates.
        serde_json::json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [{
                "id": "call-1",
                "type": "function",
                "function": {
                    "name": "read_file",
                    "arguments": "{\"path\":\"hello.txt\"}"
                }
            }]
        })
    } else {
        // Answer with what the tool said. The word is lifted out of the conversation, so this reply
        // cannot exist unless a tool result was in it.
        let contents = recorded.lock().unwrap().last().cloned().unwrap_or_default();
        let word = contents
            .split("the word is ")
            .nth(1)
            .map(|rest| rest.split('\\').next().unwrap_or(rest).trim().to_owned())
            .unwrap_or_default();
        serde_json::json!({
            "role": "assistant",
            "content": format!("the word is {word}"),
        })
    };
    serde_json::json!({
        "id": "chatcmpl-test",
        "object": "chat.completion",
        "model": "test-model",
        "choices": [{ "index": 0, "message": message, "finish_reason": "stop" }],
        "usage": { "prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2 },
    })
}

/// Enrols this agent and starts its session, the way the window's supervisor does.
fn enrol_then_connect(
    binary: &std::path::Path,
    config: &std::path::Path,
    data_dir: &std::path::Path,
) {
    // The token is issued here rather than through `agent::issue_token`, which blocks on a runtime of
    // its own: this test is already inside one.
    let token = {
        let dir = data_dir.to_path_buf();
        std::thread::spawn(move || aerie_desktop::agent::issue_token(&dir))
            .join()
            .expect("the thread")
            .expect("an enrolment token")
    };
    let url = {
        let text = std::fs::read_to_string(config).expect("the agent config");
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("json");
        parsed["hub_url"].as_str().expect("a url").to_owned()
    };
    let mut child = Command::new(binary)
        .arg("--config")
        .arg(config)
        .arg("enrol")
        .arg("--hub")
        .arg(&url)
        .arg("--token-stdin")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the agent ran");
    {
        let mut stdin = child.stdin.take().expect("the agent's stdin");
        writeln!(stdin, "{token}").expect("the token was written");
    }
    let enrolled = child.wait_with_output().expect("the agent finished");
    assert!(
        enrolled.status.success(),
        "enrolment failed: {}",
        String::from_utf8_lossy(&enrolled.stderr)
    );
    // The session outlives this call, so nobody waits on it: the process ends when the test does.
    let _session = Command::new(binary)
        .arg("--config")
        .arg(config)
        .arg("connect")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the agent connected");
    // A `Child` that is dropped is not waited for, which is what a session should be: it ends with
    // the process, and its handle is deliberately not kept.
    std::mem::forget(_session);
}

/// Waits for the hub to call a machine active.
async fn wait_for_active(data_dir: &std::path::Path) {
    let store = aerie_store::Store::open(&data_dir.join("hub.db"))
        .await
        .expect("a store");
    let started = Instant::now();
    loop {
        if let Ok(machines) = aerie_store::jobs::list_machines(store.pool()).await
            && machines.iter().any(|machine| machine.status == "active")
        {
            store.close().await;
            return;
        }
        assert!(
            started.elapsed() < PATIENCE,
            "the machine never became active"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Waits for the hub to bind its agent listener.
fn wait_for_agent_address(slot: &Arc<Mutex<String>>) -> String {
    let started = Instant::now();
    loop {
        let address = slot.lock().expect("the agent address").clone();
        if !address.is_empty() {
            return address;
        }
        assert!(started.elapsed() < PATIENCE, "no agent listener");
        std::thread::sleep(Duration::from_millis(50));
    }
}
