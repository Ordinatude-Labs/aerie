//! The squad surface, end to end, without a window.
//!
//! The window's half of the squad panel is a Slint binding, and a binding has no automated test. What
//! is proved here is what the binding does: the `GET /squad` the panel is painted from, the `POST`
//! the buttons send, and the `?squad=` the board and the bot column are drawn from — read through the
//! same client the window uses, over the embedded hub and its store.

use std::path::PathBuf;

use aerie_desktop::hub::{self, SetupForm};

/// A directory that is removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        // Cargo's own scratch directory under `target/`, so the test writes inside the checkout and
        // never to the system's temporary directory.
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("aerie-squad-{name}-{}", std::process::id()));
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
async fn the_squad_route_reads_and_changes_the_members_the_window_draws() {
    let scratch = Scratch::new("members");
    let running = set_up(&scratch, "small_team").await;
    let squad = hub::squad(&running.address, "")
        .await
        .expect("the route answers");
    assert!(squad.on, "small team has squads on");
    let names: Vec<&str> = squad
        .members
        .iter()
        .map(|member| member.name.as_str())
        .collect();
    assert_eq!(names, vec!["Coordinator", "Implementer", "Verifier"]);
    assert_eq!(squad.members[0].role, "coordinator");
    assert_eq!(squad.members[1].role, "worker");
    assert_eq!(squad.members[2].role, "reviewer");
    assert_eq!(squad.roles.len(), 7);
    assert_eq!(
        squad
            .members
            .iter()
            .filter(|member| member.supervisor)
            .count(),
        1,
        "small team names its coordinator as supervisor"
    );
    // Remove the coordinator so the test can appoint Rover as the one supervisor.
    hub::save_squad(&running.address, &squad.id, "remove", "Coordinator", "")
        .await
        .expect("the coordinator leaves");

    // A bot the hub already has joins the squad, and the answer is the squad as it now stands.
    let store = store(&scratch).await;
    aerie_store::bots::add(store.pool(), "Rover", "", "")
        .await
        .expect("a bot to add");
    let joined = hub::save_squad(&running.address, &squad.id, "join", "Rover", "")
        .await
        .expect("the bot joins");
    assert_eq!(joined.members.len(), 3);
    let roled = hub::save_squad(&running.address, &squad.id, "role", "Rover", "coordinator")
        .await
        .expect("the role is set");
    let rover = roled
        .members
        .iter()
        .find(|member| member.name == "Rover")
        .expect("Rover is a member");
    assert_eq!(rover.role, "coordinator");
    let supervised = hub::save_squad(&running.address, &squad.id, "supervisor", "Rover", "")
        .await
        .expect("the supervisor is set");
    assert_eq!(
        supervised
            .members
            .iter()
            .filter(|member| member.supervisor)
            .count(),
        1
    );
    // A second supervisor is refused in a sentence naming the one already there.
    let refused =
        hub::save_squad(&running.address, &squad.id, "supervisor", "Implementer", "").await;
    let said = refused.expect_err("a squad has one supervisor").to_string();
    assert!(said.contains("Rover"), "{said}");
    assert!(said.contains("exactly one"), "{said}");
    // A custom role is defined and then assigned like a built-in label.
    let created = hub::create_squad_role(&running.address, &squad.id, "Auditor")
        .await
        .expect("the custom role is defined");
    assert!(created.roles.iter().any(|role| role == "auditor"));
    let custom = hub::save_squad(&running.address, &squad.id, "role", "Rover", "auditor")
        .await
        .expect("the custom role is assigned");
    let rover = custom
        .members
        .iter()
        .find(|member| member.name == "Rover")
        .expect("Rover is a member");
    assert_eq!(rover.role, "auditor");
    assert!(
        rover.supervisor,
        "a role label does not change who supervises"
    );
    store.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_board_is_the_selected_squads_and_not_the_first_one() {
    let scratch = Scratch::new("selected");
    let running = set_up(&scratch, "small_team").await;
    let first = hub::squad(&running.address, "")
        .await
        .expect("the route answers");
    // A second squad, its board, and a task on it. The implementer is moved there, so the task can
    // be claimed by a bot the board accepts.
    let store = store(&scratch).await;
    let second = aerie_store::squads::add(store.pool(), "owner", "second")
        .await
        .expect("a second squad");
    let board = aerie_store::board::create_board(store.pool(), &second, "board")
        .await
        .expect("a board");
    let task =
        aerie_store::board::add_task(store.pool(), &board, "Only the second squad's", "", "high")
            .await
            .expect("a task");
    aerie_store::membership::join(store.pool(), &second, "Implementer")
        .await
        .expect("the implementer moves");
    aerie_store::board::claim(store.pool(), &task, "Implementer")
        .await
        .expect("a member claims it");

    let drawn = hub::board(&running.address, "")
        .await
        .expect("the board route answers");
    assert!(
        drawn.tasks.is_empty(),
        "the first squad's board is the one drawn when no squad is named"
    );
    let chosen = hub::board(&running.address, &second)
        .await
        .expect("the selected board answers");
    assert_eq!(chosen.tasks.len(), 1);
    assert_eq!(chosen.tasks[0].title, "Only the second squad's");
    assert_eq!(chosen.tasks[0].owner, "Implementer");
    // The bot column is the selected squad's: the panel's answer for the second squad names the
    // implementer and no other squad's bot.
    let selected = hub::squad(&running.address, &second)
        .await
        .expect("the selected squad answers");
    assert_eq!(selected.id, second);
    assert_eq!(selected.members.len(), 1);
    assert_eq!(selected.members[0].name, "Implementer");
    assert_ne!(selected.id, first.id);
    store.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_solo_installation_says_the_profile_hides_squads() {
    let scratch = Scratch::new("solo");
    let running = set_up(&scratch, "solo").await;
    let squad = hub::squad(&running.address, "")
        .await
        .expect("the route answers");
    assert!(!squad.on, "solo has squads off");
    assert!(squad.members.is_empty(), "nothing is drawn");
    assert!(
        squad.message.contains("hides squads"),
        "the surface says why it is empty: {}",
        squad.message
    );
    let refused = hub::save_squad(&running.address, "", "join", "Aerie", "").await;
    let said = refused
        .expect_err("a hidden surface refuses a write")
        .to_string();
    assert!(said.contains("hides squads"), "{said}");
}
