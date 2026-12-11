//! The security checklist, from the route the window reads to the sentence a person sees.
//!
//! The checklist is a read of facts the hub already owns, and this proves the window's half against
//! a started hub: before setup the owner check fails, and after setup the owner and provider pass
//! while the things a new installation has not done yet are warnings rather than failures.

#![cfg(not(any(target_os = "android", target_os = "ios")))]

use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(30);

#[test]
fn the_checklist_fails_before_setup_and_warns_about_what_is_not_done_yet() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path();
    let running = aerie_desktop::hub::start(data_dir).expect("the embedded hub started");
    let address = wait_for_hub(&running.address);

    let before = block_on(aerie_desktop::hub::window_view(&address, "checklist"))
        .expect("the checklist answered");
    assert_eq!(before["checks"].as_array().unwrap().len(), 7, "{before}");
    assert_eq!(before["summary"]["fail"], 1, "{before}");
    let owner = before["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|check| check["id"] == "owner")
        .unwrap();
    assert_eq!(owner["state"], "fail");
    assert!(
        before["links"]["doctor"]
            .as_str()
            .unwrap()
            .contains("doctor"),
        "{before}"
    );

    block_on(bootstrap(data_dir));
    let after = block_on(aerie_desktop::hub::window_view(&address, "checklist"))
        .expect("the checklist answered again");
    assert_eq!(after["summary"]["fail"], 0, "{after}");
    for id in ["owner", "provider", "audit"] {
        let check = after["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|check| check["id"] == id)
            .unwrap();
        assert_eq!(check["state"], "pass", "{id}: {check}");
    }
    let machines = after["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|check| check["id"] == "machines")
        .unwrap();
    assert_eq!(machines["state"], "warn", "{machines}");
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

/// Creates the owner and one enabled provider.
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
