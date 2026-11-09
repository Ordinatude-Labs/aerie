//! A session grant, from the row a person answered to the list Settings draws.
//!
//! ADR 0044: "for this session" is a grant that lives in the hub process's memory. The window had no
//! way to see it or take it back, because the list was built from the store rows that outlive the
//! process. This test proves the window's half against a started hub — the same way
//! `privilege_card.rs` does — that the answer is listed, that the list says where it came from, and
//! that a revocation drops the memory that *is* the grant.

#![cfg(not(any(target_os = "android", target_os = "ios")))]

use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(30);

#[test]
fn a_session_grant_is_listed_and_can_be_revoked_from_the_window() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path();
    let running = aerie_desktop::hub::start(data_dir).expect("the embedded hub started");
    let address = wait_for_hub(&running.address);
    let bot = block_on(bootstrap(data_dir));

    let action = serde_json::json!({ "argv": ["uptime", "the-window-session"] });
    let id = block_on(raise(data_dir, &bot, &action));
    let hash = aerie_store::privileges::action_hash(&action).expect("the action hashes");

    let answered = block_on(aerie_desktop::hub::decide_privilege(
        &address,
        &id,
        "allow-session",
    ))
    .expect("the hub answered");
    assert!(answered.is_empty(), "the card is answered: {answered:?}");

    // The window's list now carries it, and says which promise it makes.
    let listed = block_on(aerie_desktop::hub::grants(&address)).expect("the grants were read");
    let ours = listed
        .iter()
        .find(|grant| grant.id == id)
        .unwrap_or_else(|| panic!("a session grant is not listed: {listed:?}"));
    assert_eq!(ours.scope, "session");
    assert_eq!(ours.subject, bot);
    assert_eq!(ours.tool, "run");
    assert!(
        ours.action.contains("the-window-session"),
        "the list shows the action as the card did: {}",
        ours.action
    );

    // Revoking it is the window's one click, and it drops the memory and the record together.
    let left = block_on(aerie_desktop::hub::revoke_grant(&address, &id))
        .expect("the hub answered the revocation");
    assert!(
        left.is_empty(),
        "a revoked session grant is still listed: {left:?}"
    );
    assert!(
        !aerie_hub::privileges::allowed_in_session(&bot, "run", &hash).expect("the session set"),
        "the memory that was the grant is gone"
    );
    let rows = block_on(session_rows(data_dir));
    assert!(
        rows.iter().all(|row| row != &id),
        "the answer it recorded is gone with it: {rows:?}"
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

/// Creates the owner and the bot the grant belongs to.
async fn bootstrap(data_dir: &std::path::Path) -> String {
    let store = aerie_store::Store::open(&data_dir.join("hub.db"))
        .await
        .expect("the store opened");
    aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
        .await
        .expect("the owner was created");
    let bot = aerie_store::bots::default_bot(store.pool())
        .await
        .expect("the installation bot");
    store.close().await;
    bot.name
}

/// Raises one request, the way the hub does when it holds a call.
async fn raise(data_dir: &std::path::Path, bot: &str, action: &serde_json::Value) -> String {
    let store = aerie_store::Store::open(&data_dir.join("hub.db"))
        .await
        .expect("the store opened");
    let id = aerie_store::privileges::request(store.pool(), bot, "run", action)
        .await
        .expect("the request was written");
    store.close().await;
    id
}

/// The recorded session answers, as identifiers.
async fn session_rows(data_dir: &std::path::Path) -> Vec<String> {
    let store = aerie_store::Store::open(&data_dir.join("hub.db"))
        .await
        .expect("the store opened");
    let rows = aerie_store::privileges::session_grants(store.pool())
        .await
        .expect("the session answers");
    store.close().await;
    rows.into_iter().map(|row| row.id).collect()
}
