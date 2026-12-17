//! Provider presets and model roles, from the store the hub writes to the window's fields.
//!
//! A preset fills a form and writes nothing; a role is a preference that names a provider and a
//! model the provider lists, and an empty answer clears it. This proves the window's client against
//! a started hub.

#![cfg(not(any(target_os = "android", target_os = "ios")))]

use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(30);

#[test]
fn the_provider_page_names_the_presets_and_remembers_a_role() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path();
    let running = aerie_desktop::hub::start(data_dir).expect("the embedded hub started");
    let address = wait_for_hub(&running.address);

    block_on(bootstrap(data_dir));

    let (presets, roles, max_latency) =
        block_on(aerie_desktop::hub::provider_meta(&address)).expect("the provider page answered");
    assert_eq!(presets.len(), 7, "{presets:?}");
    assert_eq!(max_latency, None, "no latency ceiling yet");
    assert!(presets.iter().any(|preset| preset.name == "NeuralWatt"));
    assert!(
        presets
            .iter()
            .any(|preset| preset.name == "Ollama" && !preset.needs_key),
        "a local preset needs no key: {presets:?}"
    );
    assert_eq!(roles.len(), 3, "every role is present, unset: {roles:?}");
    assert!(roles.iter().all(|role| role.provider.is_none()));

    block_on(aerie_desktop::hub::set_role(
        &address, "planner", "local", "small",
    ))
    .expect("the role was saved");
    let (_, roles, _) = block_on(aerie_desktop::hub::provider_meta(&address)).unwrap();
    let planner = roles.iter().find(|role| role.role == "planner").unwrap();
    assert_eq!(planner.provider.as_deref(), Some("local"));
    assert_eq!(planner.model.as_deref(), Some("small"));

    // A model the provider does not list is refused rather than stored as a typo.
    assert!(
        block_on(aerie_desktop::hub::set_role(
            &address, "worker", "local", "typo"
        ))
        .is_err(),
        "a model nobody serves is not a role"
    );

    // Empty provider and model clear the role, which is the router deciding again.
    block_on(aerie_desktop::hub::set_role(&address, "planner", "", "")).expect("the role cleared");
    let (_, roles, _) = block_on(aerie_desktop::hub::provider_meta(&address)).unwrap();
    let planner = roles.iter().find(|role| role.role == "planner").unwrap();
    assert!(planner.provider.is_none(), "{planner:?}");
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

/// Creates the owner and one provider that lists two models.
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
        &["small".to_owned(), "big".to_owned()],
    )
    .await
    .expect("the provider");
    store.close().await;
}
