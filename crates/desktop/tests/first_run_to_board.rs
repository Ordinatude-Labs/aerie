//! The core product path, end to end, without a window.
//!
//! One test drives the first run through the real loopback routes and then follows the work a
//! squad does: the profile creates its bots, the supervisor assigns an unowned board task, the
//! gate refuses a tool outside a bot's allowlist, a bot over its budget is refused before the
//! provider is asked, and a person relays a message the hub stamps `origin=human`.
//!
//! The provider is a fake on loopback. Nothing here reaches the network: the embedded hub, its
//! store, its routes, and the tool loop are the product, and the model is the one seam a test may
//! script.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aerie_desktop::hub::{self, SetupForm};
use aerie_hub::tools::{Executor, Gate, Loop, Outcome};

/// A directory that is removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("aerie-acceptance-{name}-{}", std::process::id()));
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

/// A model on loopback, answering from a script and recording what it was sent.
struct FakeProvider {
    base_url: String,
    seen: Arc<Mutex<Vec<String>>>,
}

/// Starts a provider that answers each request with the next scripted message.
async fn start_provider(script: Vec<serde_json::Value>) -> FakeProvider {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a provider port");
    let address = listener.local_addr().expect("the provider address");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen_by_server = Arc::clone(&seen);
    let script = Arc::new(Mutex::new(VecDeque::from(script)));
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let seen = Arc::clone(&seen_by_server);
            let script = Arc::clone(&script);
            tokio::spawn(async move {
                use tokio::io::AsyncWriteExt as _;
                let request = read_http(&mut stream).await;
                seen.lock().expect("the request log").push(request);
                let message = script
                    .lock()
                    .expect("the script")
                    .pop_front()
                    .unwrap_or_else(|| serde_json::json!({ "content": "no script entry" }));
                let body = serde_json::json!({
                    "id": "chatcmpl-acceptance",
                    "object": "chat.completion",
                    "choices": [{
                        "index": 0,
                        "message": message,
                        "finish_reason": "stop",
                    }],
                    "usage": { "prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2 },
                })
                .to_string();
                let answer = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
                     Connection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(answer.as_bytes()).await;
                let _ = stream.flush().await;
                let _ = stream.shutdown().await;
            });
        }
    });
    FakeProvider {
        base_url: format!("http://{address}/v1"),
        seen,
    }
}

/// Reads one whole HTTP request, headers and body.
async fn read_http(stream: &mut tokio::net::TcpStream) -> String {
    use tokio::io::AsyncReadExt as _;
    let mut data = Vec::new();
    let mut buffer = [0_u8; 8192];
    loop {
        let read = stream.read(&mut buffer).await.unwrap_or(0);
        if read == 0 {
            break;
        }
        data.extend_from_slice(&buffer[..read]);
        let Some(head) = data.windows(4).position(|window| window == b"\r\n\r\n") else {
            if data.len() > 1_048_576 {
                break;
            }
            continue;
        };
        let headers = String::from_utf8_lossy(&data[..head]);
        let length = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                if name.eq_ignore_ascii_case("content-length") {
                    value.trim().parse::<usize>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0);
        if data.len() >= head + 4 + length || data.len() > 1_048_576 {
            break;
        }
    }
    String::from_utf8_lossy(&data).into_owned()
}

/// An executor that records the calls it was asked to run.
#[derive(Clone, Default)]
struct Recorder {
    ran: Arc<Mutex<Vec<String>>>,
}

impl Executor for Recorder {
    async fn run(&self, call: &aerie_llm::ToolCall) -> Outcome {
        self.ran
            .lock()
            .expect("the executor log")
            .push(call.name.clone());
        Outcome::ran("the executor ran")
    }
}

fn config(base_url: &str, tools: &[aerie_llm::ToolSpec]) -> aerie_llm::Config {
    aerie_llm::Config {
        base_url: base_url.to_owned(),
        api_key: aerie_llm::SecretKey::new("test-key"),
        model: "test-model".to_owned(),
        reasoning_effort: None,
        reasoning_dialect: aerie_llm::ReasoningDialect::OpenAi,
        tools: tools.to_vec(),
        headers: Vec::new(),
    }
}

/// The store the hub is using, opened beside it. The routes are the product; this is the fixture.
async fn store(scratch: &Scratch) -> aerie_store::Store {
    aerie_store::Store::open(&scratch.0.join("hub.db"))
        .await
        .expect("the hub's store")
}

/// Calls one real loopback write and returns its JSON answer.
async fn post(address: &str, path: &str, body: serde_json::Value) -> serde_json::Value {
    let target = aerie_hub::http::Target::parse(address).expect("the hub address");
    let bytes = serde_json::to_vec(&body).expect("a request body");
    let request = aerie_hub::http::post_request(&target, path, &[], "application/json", &bytes)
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
    serde_json::from_slice(&answer.body).expect("a JSON answer")
}

#[tokio::test(flavor = "multi_thread")]
async fn the_first_run_reaches_a_supervised_board_and_the_gates_hold() {
    let scratch = Scratch::new("path");
    let provider = start_provider(vec![]).await;

    // The installation's provider is a real loopback row, as the first-run form writes it.
    {
        let store = store(&scratch).await;
        hub::ensure_master_key(&scratch.0, &store)
            .await
            .expect("a master key");
        aerie_store::providers::add(
            store.pool(),
            None,
            "default",
            aerie_store::providers::Kind::OpenAICompatible,
            aerie_store::providers::ReasoningDialect::OpenAi,
            &provider.base_url,
            "",
            &["test-model".to_owned()],
        )
        .await
        .expect("a provider");
        store.close().await;
    }

    let running = hub::start(&scratch.0).expect("the embedded hub starts");
    let address = running.address.clone();
    let token = hub::first_run_token(&scratch.0, "the test")
        .await
        .expect("a first-run token");

    // The first run chooses Small team. It creates the coordinator, implementer, and verifier it
    // names, turns on the board, and makes the coordinator the supervisor.
    hub::complete_setup(
        &address,
        &token,
        &SetupForm {
            name: "Sentinel".to_owned(),
            owner: "owner".to_owned(),
            password: String::new(),
            base_url: String::new(),
            api_key: String::new(),
            models: String::new(),
            reasoning: "openai".to_owned(),
            profile: "small_team".to_owned(),
            pack: String::new(),
        },
    )
    .await
    .expect("the first run is accepted");

    let after = hub::setup_state(&address).await.expect("the setup route");
    assert!(!after.needs_setup, "the wizard is closed");
    assert!(after.has_owner, "the owner exists");
    assert!(after.has_provider, "the provider exists");
    let small = hub::profile(&address).await.expect("the profile route");
    assert_eq!(small.name, "small_team");
    assert!(small.squads && small.board);
    let names: Vec<String> = hub::bots(&address)
        .await
        .expect("the bot list")
        .into_iter()
        .map(|bot| bot.name)
        .collect();
    assert!(names.contains(&"Coordinator".to_owned()), "{names:?}");
    assert!(names.contains(&"Implementer".to_owned()), "{names:?}");
    assert!(names.contains(&"Verifier".to_owned()), "{names:?}");

    // Small team itself produces a supervised squad; no second profile answer is needed.
    let squad = hub::squad(&address, "").await.expect("the squad route");
    let supervisor = squad
        .members
        .iter()
        .find(|member| member.supervisor)
        .expect("the squad has a supervisor");
    assert_eq!(supervisor.name, "Coordinator");
    assert_eq!(supervisor.role, "coordinator");

    let store = store(&scratch).await;
    let squad_id = aerie_store::squads::first(store.pool())
        .await
        .expect("the squads are readable")
        .expect("the profile made the installation's squad");
    if aerie_store::board::first_board(store.pool(), &squad_id)
        .await
        .expect("the boards are readable")
        .is_none()
    {
        aerie_store::board::create_board(store.pool(), &squad_id, "board")
            .await
            .expect("a board");
    }

    // A task with no owner, added through the board route. The required role is a label, and the
    // supervisor compares it to choose an eligible member.
    post(
        &address,
        aerie_hub::board::PATH,
        serde_json::json!({
            "action": "add",
            "title": "Sort the build logs",
            "priority": "high",
            "required_role": "worker",
        }),
    )
    .await;
    let assigned = aerie_hub::supervisor::sweep(store.pool(), aerie_core::now_unix())
        .await
        .expect("the supervisor sweep");
    assert_eq!(assigned.assigned, 1, "the sweep assigned the task");
    let board = hub::board(&address, &squad_id)
        .await
        .expect("the board route");
    assert_eq!(board.tasks.len(), 1);
    assert_eq!(
        board.tasks[0].owner, "Implementer",
        "the least-loaded worker, chosen deterministically by name"
    );
    assert_eq!(board.tasks[0].required_role, "worker");

    // The allowlist is checked before the executor or the gate sees the call. The model asks for
    // read_file; the bot may only ask for board_list.
    aerie_store::bot_limits::set_tools(store.pool(), "Implementer", &["board_list"])
        .await
        .expect("the tool allowlist");
    let allowlist_provider = start_provider(vec![
        serde_json::json!({
            "content": "",
            "tool_calls": [{
                "id": "call-1",
                "type": "function",
                "function": { "name": "read_file", "arguments": "{\"path\":\"notes.txt\"}" },
            }],
        }),
        serde_json::json!({ "content": "I could not read it." }),
    ])
    .await;
    let tools = aerie_hub::tools::catalogue();
    let allowlist_config = config(&allowlist_provider.base_url, &tools);
    let recorder = Recorder::default();
    let ran = Arc::clone(&recorder.ran);
    let allowlist_loop = Loop {
        config: &allowlist_config,
        tools,
        executor: recorder,
        pool: Some(store.pool()),
        trace: None,
        cancel: None,
        cancels: None,
        key_id: None,
        gate: Some(Gate {
            subject: "Implementer".to_owned(),
            pool: store.pool().clone(),
            patience: std::time::Duration::from_secs(1),
        }),
        project: None,
    };
    let turn = allowlist_loop
        .run(vec![aerie_llm::ChatMessage::User {
            content: "read notes.txt".to_owned(),
        }])
        .await
        .expect("the turn answered");
    assert_eq!(turn.content, "I could not read it.");
    assert_eq!(turn.calls.len(), 1);
    assert_eq!(turn.calls[0].tool, "read_file");
    assert_eq!(turn.calls[0].decision, "refused");
    assert!(
        ran.lock().expect("the executor log").is_empty(),
        "the executor never ran the refused call"
    );
    {
        let allowlist_seen = allowlist_provider.seen.lock().expect("the request log");
        assert_eq!(allowlist_seen.len(), 2, "the model was asked twice");
        assert!(
            allowlist_seen[1].contains("not in this bot's tool allowlist"),
            "the model is told why: {}",
            allowlist_seen[1]
        );
    }

    // A bot over its budget is refused before the provider is asked. The usage row is the real
    // ledger the budget check reads, and the provider records any request it receives.
    let budget_provider = start_provider(vec![serde_json::json!({
        "content": "must not be asked"
    })])
    .await;
    let verifier = aerie_store::bots::resolve(store.pool(), "Verifier")
        .await
        .expect("the verifier");
    aerie_store::bot_limits::set_limits(store.pool(), &verifier.name, 100, 0)
        .await
        .expect("a budget");
    let now = aerie_core::now_unix();
    aerie_store::usage_events::record(
        store.pool(),
        &aerie_store::usage_events::New {
            run_id: Some("acceptance-run"),
            task_id: None,
            conversation_id: None,
            bot_id: Some(&verifier.id),
            user_id: None,
            project_id: None,
            provider_id: None,
            provider: "default",
            model: "test-model",
            kind: "chat",
            input_tokens: 60,
            output_tokens: 40,
            cost_micros: 0,
            estimated: false,
            started_at: now,
            finished_at: Some(now),
            status: "done",
        },
    )
    .await
    .expect("a usage row");
    let budget_tools = aerie_hub::tools::catalogue();
    let budget_config = config(&budget_provider.base_url, &budget_tools);
    let budget_loop = Loop {
        config: &budget_config,
        tools: budget_tools,
        executor: Recorder::default(),
        pool: Some(store.pool()),
        trace: None,
        cancel: None,
        cancels: None,
        key_id: None,
        gate: Some(Gate {
            subject: verifier.name.clone(),
            pool: store.pool().clone(),
            patience: std::time::Duration::from_secs(1),
        }),
        project: None,
    };
    let refused = budget_loop
        .run(vec![aerie_llm::ChatMessage::User {
            content: "do some work".to_owned(),
        }])
        .await
        .expect_err("the turn is refused");
    assert_eq!(refused.code(), "policy_denied");
    assert!(
        refused.message().contains("100") && refused.message().contains("daily tokens"),
        "{}",
        refused.message()
    );
    assert!(
        budget_provider
            .seen
            .lock()
            .expect("the request log")
            .is_empty(),
        "the provider was asked after the budget was spent"
    );

    // A person relays one message into a bot's mailbox and reads it back. The origin is the hub's
    // stamp, and the text is stored exactly as it was typed.
    let sent = hub::send_message(&address, "Implementer", "please check the build logs", "")
        .await
        .expect("the relay is accepted");
    assert_eq!(sent.origin, "human");
    let mailbox = hub::messages(&address, "Implementer")
        .await
        .expect("the mailbox");
    let stored = mailbox
        .iter()
        .find(|message| message.message_id == sent.message_id)
        .expect("the relay is in the mailbox");
    assert_eq!(stored.origin, "human");
    assert_eq!(stored.body, "please check the build logs");
    assert_eq!(stored.to, "Implementer");

    // Bot-to-bot collaboration is transparent: the window can read the complete stored history of a
    // collaboration thread, with the routing supervisor and delivery state the hub recorded.
    for (id, from, to, kind, via) in [
        ("bot-1", "Implementer", "Verifier", "handoff", ""),
        (
            "bot-2",
            "Verifier",
            "Implementer",
            "response",
            "Coordinator",
        ),
    ] {
        aerie_store::mailbox::send(
            store.pool(),
            &aerie_store::mailbox::New {
                message_id: id,
                thread_id: "acceptance-bot-thread",
                from,
                to,
                kind,
                priority: "normal",
                reply_to: None,
                correlation_id: None,
                origin: aerie_store::mailbox::Origin::Bot,
                deadline: None,
                ttl: None,
                visibility: "private",
                body: "the build is ready for review",
                attachments: &[],
                via,
                grant_id: "",
                relay_request: false,
                relay_target: "",
            },
        )
        .await
        .expect("a bot-to-bot message");
    }
    aerie_store::mailbox::deliver(store.pool(), "Verifier", 10)
        .await
        .expect("the verifier's read marks the first row delivered and read");
    let history = hub::message_thread(&address, "acceptance-bot-thread")
        .await
        .expect("the complete thread history is readable");
    assert_eq!(history.len(), 2, "{history:?}");
    assert_eq!(history[0].from, "Implementer");
    assert_eq!(history[0].to, "Verifier");
    assert_eq!(history[1].via, "Coordinator");
    assert_eq!(history[0].state(), "read");
    assert_eq!(history[1].state(), "waiting");
    let all = hub::message_threads(&address, 100)
        .await
        .expect("the thread list answers");
    assert!(
        all.iter()
            .any(|message| message.thread_id == "acceptance-bot-thread"),
        "the thread is listed with its full history"
    );

    let _ = running;
    store.close().await;
}
