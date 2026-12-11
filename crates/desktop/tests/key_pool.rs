//! The provider key pool as the window reads and changes it.
//!
//! The Settings page's key drawer is a read/write surface over the loopback route: a read names the
//! keys, their state, caps, and usage, and every write goes through the same window client the
//! buttons use. This proves the panel's own calls against a started hub, that an empty pool means
//! the provider's own credential, that a credential is sealed rather than returned, and that each
//! action (caps, rate, disable, pause, clear, remove) reaches the store.

#![cfg(not(any(target_os = "android", target_os = "ios")))]

use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(30);

#[test]
fn the_key_drawer_adds_changes_and_removes_a_sealed_key() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path();
    let running = aerie_desktop::hub::start(data_dir).expect("the embedded hub started");
    let address = wait_for_hub(&running.address);

    block_on(bootstrap(data_dir));

    // An empty pool is not an error: the provider's own credential is what a call would use.
    let empty = block_on(aerie_desktop::hub::provider_keys(&address, "local"))
        .expect("an empty pool answered");
    assert!(empty.keys.is_empty());
    assert!(empty.provider_key_in_use);
    assert!(empty.next_key_id.is_none());

    // The credential is written once, sealed, and never comes back in the read.
    let secret = "sk-live-pool-secret";
    let added = block_on(aerie_desktop::hub::provider_key_change(
        &address, "local", "add", "", "prod-1", secret, 5_000, 5_000_000, 30, 0, "",
    ))
    .expect("the key was added");
    assert!(!added.provider_key_in_use, "a non-empty pool wins");
    assert_eq!(added.keys.len(), 1);
    let key = &added.keys[0];
    assert_eq!(key.label, "prod-1");
    assert_eq!(key.status, "healthy");
    assert!(key.next, "the only healthy key is next");
    assert_eq!(added.next_key_id.as_deref(), Some(key.id.as_str()));
    assert_eq!(key.tokens_per_day, 5_000);
    assert_eq!(key.micros_per_month, 5_000_000);
    assert_eq!(key.requests_per_minute, 30);
    assert!(
        !format!("{added:?}").contains(secret),
        "no value in the read"
    );

    // The store keeps a sealed value, not the credential.
    block_on(async {
        let store = aerie_store::Store::open(&data_dir.join("hub.db"))
            .await
            .unwrap();
        let sealed = aerie_store::provider_keys::sealed_credential(store.pool(), &key.id)
            .await
            .unwrap();
        assert!(!sealed.contains(secret), "the row is sealed");
        store.close().await;
    });

    // Caps and rate are edited in place, and the read reflects the write.
    let capped = block_on(aerie_desktop::hub::provider_key_change(
        &address, "local", "set_caps", &key.id, "", "", 9_000, 9_000_000, 0, 0, "",
    ))
    .expect("caps saved");
    assert_eq!(capped.keys[0].tokens_per_day, 9_000);
    assert_eq!(capped.keys[0].micros_per_month, 9_000_000);
    let rated = block_on(aerie_desktop::hub::provider_key_change(
        &address, "local", "set_rate", &key.id, "", "", 0, 0, 45, 0, "",
    ))
    .expect("rate saved");
    assert_eq!(rated.keys[0].requests_per_minute, 45);

    // A disabled key is listed but is not the next choice.
    let disabled = block_on(aerie_desktop::hub::provider_key_change(
        &address, "local", "disable", &key.id, "", "", 0, 0, 0, 0, "",
    ))
    .expect("the key was disabled");
    assert_eq!(disabled.keys[0].status, "disabled");
    assert!(!disabled.keys[0].next);
    assert!(disabled.next_key_id.is_none(), "no key is available");

    let enabled = block_on(aerie_desktop::hub::provider_key_change(
        &address, "local", "enable", &key.id, "", "", 0, 0, 0, 0, "",
    ))
    .expect("the key was enabled");
    assert_eq!(enabled.keys[0].status, "healthy");
    assert!(enabled.keys[0].next);

    // Pause is a quarantine with the person's reason, and Clear lifts it.
    let paused = block_on(aerie_desktop::hub::provider_key_change(
        &address, "local", "pause", &key.id, "", "", 0, 0, 0, 900, "rotating",
    ))
    .expect("the key was paused");
    assert_eq!(paused.keys[0].status, "quarantined");
    assert_eq!(paused.keys[0].last_error.as_deref(), Some("rotating"));
    assert!(
        paused.keys[0]
            .quarantined_until
            .is_some_and(|until| until > aerie_core::now_unix()),
        "the pause has an end"
    );
    let cleared = block_on(aerie_desktop::hub::provider_key_change(
        &address, "local", "clear", &key.id, "", "", 0, 0, 0, 0, "",
    ))
    .expect("the quarantine was cleared");
    assert_eq!(cleared.keys[0].status, "healthy");
    assert!(cleared.keys[0].last_error.is_none());

    // Removing the last key returns the provider to its own credential.
    let removed = block_on(aerie_desktop::hub::provider_key_change(
        &address, "local", "remove", &key.id, "", "", 0, 0, 0, 0, "",
    ))
    .expect("the key was removed");
    assert!(removed.keys.is_empty());
    assert!(removed.provider_key_in_use, "back to the provider key");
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

/// Creates the owner and one provider whose pool the drawer manages.
async fn bootstrap(data_dir: &std::path::Path) {
    let store = aerie_store::Store::open(&data_dir.join("hub.db"))
        .await
        .expect("the store opened");
    aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
        .await
        .expect("the owner was created");
    aerie_store::providers::add(
        store.pool(),
        None,
        "local",
        aerie_store::providers::Kind::OpenAICompatible,
        aerie_store::providers::ReasoningDialect::OpenAi,
        "http://127.0.0.1:11434/v1",
        "",
        &["small".to_owned()],
    )
    .await
    .expect("the provider");
    store.close().await;
}
