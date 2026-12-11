//! Provider headers, from the form the window saves to the value the hub sends.
//!
//! A header is often a second credential. This proves the window's save writes a name and a sealed
//! value, the provider page shows only the name, and an edit that names no header keeps the stored
//! one.

#![cfg(not(any(target_os = "android", target_os = "ios")))]

use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(30);

#[test]
fn a_header_is_stored_sealed_shown_by_name_and_kept_by_an_empty_save() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path();
    let running = aerie_desktop::hub::start(data_dir).expect("the embedded hub started");
    let address = wait_for_hub(&running.address);

    block_on(bootstrap(data_dir));

    let providers = block_on(aerie_desktop::hub::save_provider(
        &address,
        "azure",
        "openai",
        "https://azure.test/v1",
        "deployment",
        "sk-provider-secret",
        true,
        "api-key: second-secret",
    ))
    .expect("the provider saved");
    let saved = providers
        .iter()
        .find(|provider| provider.name == "azure")
        .expect("the saved provider");
    assert_eq!(saved.headers, vec!["api-key".to_owned()]);
    assert!(saved.has_key);

    // The name is readable; the value is not, and the row is sealed rather than plaintext.
    let opened = block_on(async {
        let store = aerie_store::Store::open(&data_dir.join("hub.db"))
            .await
            .unwrap();
        let provider = aerie_store::providers::resolve(store.pool(), None, "azure")
            .await
            .unwrap();
        let sealed = aerie_store::provider_headers::sealed(store.pool(), &provider.id)
            .await
            .unwrap();
        assert!(!sealed[0].1.contains("second-secret"), "the row is sealed");
        let opened = aerie_hub::secrets::open_headers(store.pool(), data_dir, &provider.id)
            .await
            .unwrap();
        store.close().await;
        opened
    });
    assert_eq!(
        opened,
        vec![("api-key".to_owned(), "second-secret".to_owned())]
    );

    // An empty header field keeps what is stored, the same rule the key follows.
    let providers = block_on(aerie_desktop::hub::save_provider(
        &address,
        "azure",
        "openai",
        "https://azure.test/v1",
        "deployment",
        "",
        true,
        "",
    ))
    .expect("the provider saved again");
    let saved = providers
        .iter()
        .find(|provider| provider.name == "azure")
        .expect("the saved provider");
    assert_eq!(saved.headers, vec!["api-key".to_owned()]);

    // A line that is not `Name: value` is refused in the window rather than sent as a header.
    assert!(
        block_on(aerie_desktop::hub::save_provider(
            &address,
            "azure",
            "openai",
            "https://azure.test/v1",
            "deployment",
            "",
            true,
            "not-a-header",
        ))
        .is_err(),
        "a line with no colon is refused"
    );
    let _ = running;
}

/// Waits for the hub to answer, which is when it has bound.
fn wait_for_hub(address: &str) -> String {
    let started = Instant::now();
    loop {
        if block_on(aerie_desktop::hub::setup_state(address)).is_ok() {
            return address.to_owned();
        }
        assert!(started.elapsed() < PATIENCE, "the hub never answered");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Runs one async block to completion on a runtime of its own.
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime")
        .block_on(future)
}

/// Creates the owner the provider belongs to.
async fn bootstrap(data_dir: &std::path::Path) {
    let store = aerie_store::Store::open(&data_dir.join("hub.db"))
        .await
        .expect("the store opened");
    aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
        .await
        .expect("the owner was created");
    store.close().await;
}
