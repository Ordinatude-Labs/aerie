//! The board surface, end to end, without a window.
//!
//! The window's half of the board is a Slint binding, and a binding has no automated test. What is
//! proved here is what the binding does: the `GET /board` the panel is painted from, read through
//! the same client the window uses, over the embedded hub and its store.

use std::path::PathBuf;

use aerie_desktop::hub::{self, SetupForm};

/// A directory that is removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("aerie-board-{name}-{}", std::process::id()));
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

async fn set_up(scratch: &Scratch, profile: &str) -> hub::Running {
    let running = hub::start(&scratch.0).expect("the embedded hub starts");
    let token = hub::first_run_token(&scratch.0, "the test")
        .await
        .expect("a first-run token");
    hub::complete_setup(
        &running.address,
        &token,
        &SetupForm {
            name: "Sentinel".to_owned(),
            owner: "owner".to_owned(),
            password: "a long enough password".to_owned(),
            base_url: String::new(),
            api_key: String::new(),
            models: String::new(),
            reasoning: "openai".to_owned(),
            profile: profile.to_owned(),
            pack: String::new(),
        },
    )
    .await
    .expect("the first run is accepted");
    running
}

/// The store the hub is using, opened beside it. The routes are the product; this is the fixture.
async fn store(scratch: &Scratch) -> aerie_store::Store {
    aerie_store::Store::open(&scratch.0.join("hub.db"))
        .await
        .expect("the hub's store")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_solo_installation_says_the_profile_hides_the_board() {
    let scratch = Scratch::new("solo");
    let running = set_up(&scratch, "solo").await;
    let board = hub::board(&running.address, "")
        .await
        .expect("the route answers");
    assert!(!board.on, "solo has the board off");
    assert!(board.tasks.is_empty(), "nothing is drawn");
    assert!(
        board.message.contains("hides the board"),
        "the surface says why it is empty: {}",
        board.message
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_board_panel_reads_tasks_by_state_with_owner_and_evidence() {
    let scratch = Scratch::new("shown");
    let running = set_up(&scratch, "small_team").await;
    // The profile's bots joined the installation's squad (§7.15 membership), so the fixture uses
    // that squad's board and the route draws it as the first squad.
    let store = store(&scratch).await;
    let squad = aerie_store::squads::first(store.pool())
        .await
        .expect("the squads are readable")
        .expect("small team made a squad");
    let board = match aerie_store::board::first_board(store.pool(), &squad)
        .await
        .expect("the boards are readable")
    {
        Some(board) => board.id,
        None => aerie_store::board::create_board(store.pool(), &squad, "board")
            .await
            .expect("a board"),
    };
    let task = aerie_store::board::add_task(store.pool(), &board, "Sort the logs", "", "high")
        .await
        .expect("a task");
    aerie_store::board::claim(store.pool(), &task, "Implementer")
        .await
        .expect("the implementer claims it");
    aerie_store::board::start(store.pool(), &task, "Implementer")
        .await
        .expect("the implementer starts it");
    aerie_store::board::record_evidence(store.pool(), &task, "Implementer", "evidence/logs.txt")
        .await
        .expect("evidence is left");

    let drawn = hub::board(&running.address, "")
        .await
        .expect("the route answers");
    assert!(drawn.on, "small team has the board on");
    assert_eq!(drawn.tasks.len(), 1);
    assert_eq!(drawn.tasks[0].title, "Sort the logs");
    assert_eq!(drawn.tasks[0].state, "active");
    assert_eq!(drawn.tasks[0].owner, "Implementer");
    assert_eq!(drawn.tasks[0].evidence, "evidence/logs.txt");
    assert_eq!(drawn.tasks[0].priority, "high");
    store.close().await;
}
