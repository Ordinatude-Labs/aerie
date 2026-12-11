//! The budgets and permissions section, end to end, without a window.
//!
//! The window reads the same `/window/limits` route Settings draws, saves a cap or a
//! tool list, and reads the board back. The store still validates every number and
//! name, so a refusal is its sentence and the board does not change.

use std::path::PathBuf;

use aerie_desktop::hub::{self, SetupForm};

/// A directory that is removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("aerie-limits-{name}-{}", std::process::id()));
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

/// A hub with an owner, started the way the window starts it.
async fn started(scratch: &Scratch) -> hub::Running {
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
            base_url: "http://127.0.0.1:1/v1".to_owned(),
            api_key: "sk-test".to_owned(),
            models: "test-model".to_owned(),
            reasoning: "openai".to_owned(),
            profile: "solo".to_owned(),
            pack: String::new(),
        },
    )
    .await
    .expect("the first run is accepted");
    running
}

#[tokio::test(flavor = "multi_thread")]
async fn the_window_reads_and_saves_a_bot_budget_and_tool_list() {
    let scratch = Scratch::new("budget");
    let running = started(&scratch).await;

    let board = hub::limits(&running.address)
        .await
        .expect("the section reads the board");
    assert_eq!(board.bots.len(), 1);
    let bot = board.bots[0].name.clone();
    assert_eq!(board.bots[0].daily_tokens, 0);
    assert!(
        board.tools.iter().any(|tool| tool == "run"),
        "the catalogue is offered to the picker: {:?}",
        board.tools
    );
    assert!(board.meaning.contains("no cap"));

    let board = hub::save_bot_budget(&running.address, &bot, 200_000, 5_000_000)
        .await
        .expect("the window saves a budget");
    assert_eq!(board.bots[0].daily_tokens, 200_000);
    assert_eq!(board.bots[0].monthly_cost_micros, 5_000_000);

    let board = hub::save_bot_tools(
        &running.address,
        &bot,
        &["board_list".to_owned(), "read_messages".to_owned()],
    )
    .await
    .expect("the window narrows the tool list");
    assert_eq!(board.bots[0].tools, vec!["board_list", "read_messages"]);

    // Clearing the list is the way back to every offered tool, not a closed door.
    let board = hub::save_bot_tools(&running.address, &bot, &[])
        .await
        .expect("the window clears the tool list");
    assert!(board.bots[0].tools.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_budget_is_the_stores_sentence_and_changes_nothing() {
    let scratch = Scratch::new("refusal");
    let running = started(&scratch).await;
    let board = hub::limits(&running.address)
        .await
        .expect("the section reads the board");
    let bot = board.bots[0].name.clone();

    let error = hub::save_bot_budget(&running.address, &bot, -1, 0)
        .await
        .expect_err("a negative cap is refused");
    assert!(
        error.message().contains("below zero"),
        "{}",
        error.message()
    );

    let board = hub::limits(&running.address)
        .await
        .expect("the section reads the board again");
    assert_eq!(board.bots[0].daily_tokens, 0);
}
