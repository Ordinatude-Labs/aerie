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
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a provider port");
    let address = listener.local_addr().expect("the provider address");
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
                let mut buffer = vec![0_u8; 64 * 1024];
                let read = stream.read(&mut buffer).await.unwrap_or(0);
                assert!(read > 0, "the hub sent no request to the provider");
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
            password: "a long enough password".to_owned(),
            base_url: String::new(),
            api_key: String::new(),
            models: String::new(),
        },
    )
    .await
    .expect("the first run is accepted");
    running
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
        }],
    )
    .await
    .expect("the hub answers a loopback peer without a key");
    assert_eq!(reply, "Hello from the provider.");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_surfaces_read_the_hub_with_no_key() {
    // Security, Teams, and Secrets are the window's own reads and hold no key (ADR 0032). A hub
    // with an owner and no team answers all three; the point is that none of them is refused.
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
            password: "a long enough password".to_owned(),
            base_url: String::new(),
            api_key: String::new(),
            models: String::new(),
        },
    )
    .await
    .expect("the first run is accepted");

    let refused = hub::chat(
        &running.address,
        &[ChatMessage {
            role: "user",
            content: "Are you there?".to_owned(),
        }],
    )
    .await
    .expect_err("a hub with no provider cannot answer");
    assert!(
        !refused.message().is_empty(),
        "the refusal is a sentence a person can act on"
    );
}
