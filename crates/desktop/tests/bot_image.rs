//! A bot's image, from the field in Customize to the row a job reads.
//!
//! ADR 0045: a bot's work runs in a container, and the image names which one. The Customize panel
//! shows the workspace and the network policy; it did not show the image, so a person could not see
//! what their bot was running as. This test proves the window's half against a started hub, the way
//! `privilege_card.rs` does: the list carries the image, an empty image is the machine's default, and
//! a save writes it without starting anything.
//!
//! A Slint property has no automated test. What is proved here is the HTTP client and the store the
//! field is bound to; the panel's binding is compile-checked.

#![cfg(not(any(target_os = "android", target_os = "ios")))]

use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(30);
const IMAGE: &str = "ghcr.io/example/dev:1";

#[test]
fn a_bots_image_is_shown_saved_and_cleared() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path();
    let running = aerie_desktop::hub::start(data_dir).expect("the embedded hub started");
    let address = wait_for_hub(&running.address);
    let bot = block_on(bootstrap(data_dir));

    let before = block_on(aerie_desktop::hub::bots(&address)).expect("the bots were read");
    let ours = before
        .iter()
        .find(|row| row.name == bot)
        .unwrap_or_else(|| panic!("the bot is not listed: {before:?}"));
    assert_eq!(
        ours.image, "",
        "a new bot has no image of its own, and empty is the machine's default"
    );

    let after = block_on(aerie_desktop::hub::set_bot_image(&address, &bot, IMAGE))
        .expect("the hub saved the image");
    let ours = after
        .iter()
        .find(|row| row.name == bot)
        .unwrap_or_else(|| panic!("the bot is not listed: {after:?}"));
    assert_eq!(ours.image, IMAGE);
    assert_eq!(
        ours.computer, "asleep",
        "saving an image starts no container"
    );
    assert_eq!(
        block_on(stored_image(data_dir, &bot)),
        IMAGE,
        "the row a job reads is the field that was saved"
    );

    let cleared = block_on(aerie_desktop::hub::set_bot_image(&address, &bot, ""))
        .expect("the hub cleared the image");
    let ours = cleared
        .iter()
        .find(|row| row.name == bot)
        .unwrap_or_else(|| panic!("the bot is not listed: {cleared:?}"));
    assert_eq!(
        ours.image, "",
        "empty is the machine's default image, and it is stored as empty"
    );
    assert_eq!(block_on(stored_image(data_dir, &bot)), "");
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

/// Creates the owner and the bot whose image is being changed.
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

/// The image in the row, which is what a job carries into its container.
async fn stored_image(data_dir: &std::path::Path, bot: &str) -> String {
    let store = aerie_store::Store::open(&data_dir.join("hub.db"))
        .await
        .expect("the store opened");
    let row = aerie_store::bots::resolve(store.pool(), bot)
        .await
        .expect("the bot");
    store.close().await;
    row.image
}
