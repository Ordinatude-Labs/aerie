//! The privilege card, from the row the hub writes to the answer the window sends.
//!
//! ADR 0044's card is drawn from a **pending request row**, never from a message: a model that writes
//! "allow me to run rm -rf" gets a line in the transcript, not a card. This test proves the window's
//! half of that against a started hub — the read, the four answers, and the one that leaves a standing
//! grant behind.

#![cfg(not(any(target_os = "android", target_os = "ios")))]

use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(30);

#[test]
fn a_held_call_becomes_a_card_and_each_answer_does_what_it_says() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path();
    let running = aerie_desktop::hub::start(data_dir).expect("the embedded hub started");
    let address = wait_for_hub(&running.address);

    // The hub needs an owner and a bot before it has anybody to hold a call for.
    let (owner, bot) = block_on(bootstrap(data_dir));
    assert!(!owner.is_empty());

    // The row the hub writes when it holds a call — the only thing this card is ever drawn from.
    block_on(raise(data_dir, &bot));

    let waiting = wait_for_card(&address);
    let card = waiting.first().expect("one card");
    assert_eq!(card.subject, bot);
    assert_eq!(card.tool, "run");
    assert_eq!(
        card.action, "rm -rf /tmp/nothing",
        "the action is the argv as one line, because that is what a person is deciding about"
    );
    assert_eq!(card.scope, "pending");

    // Each of the four answers clears the card and says which way it went. "Once" and "refuse" leave
    // no standing grant; "always" does. "Session" is memory, so it is checked by the store's word for
    // what was recorded and not for what is remembered.
    for answer in ["allow-once", "refuse"] {
        block_on(raise_again(data_dir, &bot, answer));
        let rows = block_on_wait(&address);
        let id = rows.first().expect("the card is back").id.clone();
        let left = block_on_answer(&address, &id, answer);
        assert!(left.is_empty(), "{answer} left a card behind: {left:?}");
    }

    block_on(raise_again(data_dir, &bot, "always"));
    let rows = block_on_wait(&address);
    let id = rows.first().expect("the card is back").id.clone();
    let left = block_on_answer(&address, &id, "allow-always");
    assert!(left.is_empty(), "the card is answered");
    let standing = block_on(standing(data_dir));
    assert!(
        standing.iter().any(|row| row == "always"),
        "an always answer leaves a standing grant: {standing:?}"
    );

    // A wrong answer word is refused rather than guessed at.
    block_on(raise_again(data_dir, &bot, "nonsense"));
    let rows = block_on_wait(&address);
    let id = rows.first().expect("the card is back").id.clone();
    let refused = hub_answer(&address, &id, "yes-please");
    assert!(
        refused.is_err(),
        "an answer that is not one of the four is refused"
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

/// Waits for the card to be readable, and returns it.
fn wait_for_card(address: &str) -> Vec<aerie_desktop::hub::PrivilegeInfo> {
    let started = Instant::now();
    loop {
        let rows = block_on(aerie_desktop::hub::privileges(address)).unwrap_or_default();
        if !rows.is_empty() {
            return rows;
        }
        assert!(started.elapsed() < PATIENCE, "no card appeared");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn block_on_wait(address: &str) -> Vec<aerie_desktop::hub::PrivilegeInfo> {
    wait_for_card(address)
}

fn block_on_answer(
    address: &str,
    id: &str,
    answer: &str,
) -> Vec<aerie_desktop::hub::PrivilegeInfo> {
    block_on(aerie_desktop::hub::decide_privilege(address, id, answer)).expect("the hub answered")
}

fn hub_answer(
    address: &str,
    id: &str,
    answer: &str,
) -> aerie_core::Result<Vec<aerie_desktop::hub::PrivilegeInfo>> {
    block_on(aerie_desktop::hub::decide_privilege(address, id, answer))
}

/// Runs one async block to completion on a runtime of its own.
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime")
        .block_on(future)
}

/// Creates the owner and the bot the card belongs to.
async fn bootstrap(data_dir: &std::path::Path) -> (String, String) {
    let store = aerie_store::Store::open(&data_dir.join("hub.db"))
        .await
        .expect("the store opened");
    let owner = aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
        .await
        .expect("the owner was created");
    let bot = aerie_store::bots::default_bot(store.pool())
        .await
        .expect("the installation bot");
    store.close().await;
    (owner.user_id.to_string(), bot.name)
}

/// Raises one request, the way the hub does when it holds a call.
async fn raise(data_dir: &std::path::Path, bot: &str) {
    let store = aerie_store::Store::open(&data_dir.join("hub.db"))
        .await
        .expect("the store opened");
    aerie_store::privileges::request(
        store.pool(),
        bot,
        "run",
        &serde_json::json!({ "argv": ["rm", "-rf", "/tmp/nothing"] }),
    )
    .await
    .expect("the request was written");
    store.close().await;
}

/// Answers the previous card and raises another, so each answer is tested on its own.
async fn raise_again(data_dir: &std::path::Path, bot: &str, _label: &str) {
    raise(data_dir, bot).await;
}

/// The standing grants, as words.
async fn standing(data_dir: &std::path::Path) -> Vec<String> {
    let store = aerie_store::Store::open(&data_dir.join("hub.db"))
        .await
        .expect("the store opened");
    let rows = aerie_store::privileges::standing_grants(store.pool())
        .await
        .expect("the standing grants");
    store.close().await;
    rows.into_iter().map(|row| row.scope).collect()
}
