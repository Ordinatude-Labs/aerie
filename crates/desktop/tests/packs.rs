//! The domain-pack panel, from the list the hub serves to the four actions the buttons send.
//!
//! A pack is a proposal until a person approves it, and it does nothing until it is enabled. This
//! proves the window's own calls against a started hub.

#![cfg(not(any(target_os = "android", target_os = "ios")))]

use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(30);

#[test]
fn a_pack_is_installed_approved_enabled_and_removed_through_the_panel_calls() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path();
    let running = aerie_desktop::hub::start(data_dir).expect("the embedded hub started");
    let address = wait_for_hub(&running.address);
    block_on(bootstrap(data_dir));

    let packs = block_on(aerie_desktop::hub::packs(&address)).expect("the list answers");
    assert_eq!(packs.built_in.len(), 7, "{:?}", packs.built_in);
    assert!(packs.packs.is_empty());

    let installed = block_on(aerie_desktop::hub::pack_action(
        &address, "install", "support",
    ))
    .expect("install");
    let row = installed
        .packs
        .iter()
        .find(|pack| pack.pack_id == "support")
        .expect("the installed row");
    assert_eq!(row.state, "proposed");
    assert!(!row.enabled, "a proposal is not enabled");
    let id = row.id.clone();

    let approved =
        block_on(aerie_desktop::hub::pack_action(&address, "approve", &id)).expect("approve");
    let row = approved.packs.iter().find(|pack| pack.id == id).unwrap();
    assert_eq!(row.state, "approved");
    assert!(!row.enabled, "approval does not switch it on");

    let enabled =
        block_on(aerie_desktop::hub::pack_action(&address, "enable", &id)).expect("enable");
    assert!(
        enabled
            .packs
            .iter()
            .find(|pack| pack.id == id)
            .unwrap()
            .enabled
    );

    let disabled =
        block_on(aerie_desktop::hub::pack_action(&address, "disable", &id)).expect("disable");
    assert!(
        !disabled
            .packs
            .iter()
            .find(|pack| pack.id == id)
            .unwrap()
            .enabled
    );

    let removed =
        block_on(aerie_desktop::hub::pack_action(&address, "remove", &id)).expect("remove");
    assert!(removed.packs.is_empty());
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

/// Creates the owner the pack approval is attributed to.
async fn bootstrap(data_dir: &std::path::Path) {
    let store = aerie_store::Store::open(&data_dir.join("hub.db"))
        .await
        .expect("the store opened");
    aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
        .await
        .expect("the owner was created");
    store.close().await;
}
