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

/// A provider on loopback that answers every request, and records the `Authorization` it was sent.
async fn start_provider(reply: &'static str) -> (String, Arc<Mutex<Vec<String>>>) {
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
                use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
                let mut buffer = vec![0_u8; 64 * 1024];
                let read = stream.read(&mut buffer).await.unwrap_or(0);
                assert!(read > 0, "the hub sent no request to the provider");
                let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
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
            password: "a long enough password".to_owned(),
            base_url: base_url.to_owned(),
            api_key: api_key.to_owned(),
            models: "test-model".to_owned(),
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
        &base_url,
        "test-model",
        new_key,
        true,
    )
    .await
    .expect("the surface saves the provider");
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].base_url, base_url);
    assert!(saved[0].has_key);

    let reply = hub::chat(&running.address, &question())
        .await
        .expect("the next message is answered");
    assert_eq!(reply, "Hello again.");
    let seen = seen.lock().unwrap().clone();
    let last = seen.last().cloned().unwrap_or_default();
    assert!(
        last.ends_with(new_key),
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
        &right_url,
        "test-model",
        "",
        true,
    )
    .await
    .expect("the surface moves the endpoint");

    let reply = hub::chat(&running.address, &question())
        .await
        .expect("the next message is answered");
    assert_eq!(reply, "from the right endpoint");
    assert!(
        wrong_seen.lock().unwrap().is_empty(),
        "the old endpoint was still asked"
    );
    // No key was typed, so the one that was stored is still the one used.
    let seen = right_seen.lock().unwrap().clone();
    let last = seen.last().cloned().unwrap_or_default();
    assert!(
        last.ends_with(stored_key),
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
        &base_url,
        "test-model",
        "",
        false,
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
        &base_url,
        "test-model",
        "",
        true,
    )
    .await
    .expect("the surface enables it again");
    assert!(saved[0].enabled);
    assert_eq!(
        hub::chat(&running.address, &question())
            .await
            .expect("the enabled provider answers"),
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
        "http://example.test/v1",
        "test-model",
        "",
        true,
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
