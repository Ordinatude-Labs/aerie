//! The routine surface through the desktop client, without a window.
//!
//! Proves cron/time zone creation and editing through the same `GET`/`POST /routines` calls the
//! window uses, over the embedded hub and its store.

use std::path::PathBuf;

use aerie_desktop::hub::{self, NewRoutineForm, SetupForm};

/// A directory that is removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("aerie-routine-{name}-{}", std::process::id()));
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

#[tokio::test(flavor = "multi_thread")]
async fn a_routine_is_added_on_cron_and_then_edited_with_cron_and_an_interval() {
    let scratch = Scratch::new("cron-edit");
    let running = set_up(&scratch, "release_squad").await;
    let form = NewRoutineForm {
        name: "morning",
        bot: "planner",
        prompt: "Summarise the branch",
        scope: "the release branch",
        write_scope: "",
        every_minutes: "",
        cron: "0 9 * * *",
        timezone: "Europe/London",
        budget_dollars: "0.50",
        reasoning_effort: "high",
        deliver: "",
        catch_up: true,
    };
    let (rows, message) = hub::add_routine(&running.address, &form)
        .await
        .expect("the cron routine is added");
    assert!(
        message.is_empty() || message.contains("routine"),
        "{message}"
    );
    let added = rows
        .iter()
        .find(|routine| routine.name == "morning")
        .expect("the routine is listed");
    assert_eq!(added.spec_kind, "cron");
    assert_eq!(added.cron, "0 9 * * *");
    assert_eq!(added.timezone, "Europe/London");
    assert_eq!(added.missed_run, "catch_up");
    assert_eq!(added.prompt, "Summarise the branch");

    // Editing switches to an interval and replaces the fields.
    let edit = NewRoutineForm {
        name: "morning",
        bot: "planner",
        prompt: "Summarise the main branch",
        scope: "main",
        write_scope: "workspace_write",
        every_minutes: "30",
        cron: "",
        timezone: "",
        budget_dollars: "1",
        reasoning_effort: "",
        deliver: "",
        catch_up: false,
    };
    let (rows, _) = hub::edit_routine(&running.address, "morning", &edit)
        .await
        .expect("the routine is edited");
    let edited = rows
        .iter()
        .find(|routine| routine.name == "morning")
        .expect("the routine is still listed");
    assert_eq!(edited.spec_kind, "every");
    assert_eq!(edited.interval_secs, 1800);
    assert_eq!(edited.cron, "");
    assert_eq!(edited.prompt, "Summarise the main branch");
    assert_eq!(edited.write_scope, "workspace_write");
    assert_eq!(edited.budget_micros, 1_000_000);

    // Mixing an interval and cron is refused before any row changes.
    let both = NewRoutineForm {
        name: "morning",
        bot: "planner",
        prompt: "two timings",
        scope: "",
        write_scope: "",
        every_minutes: "30",
        cron: "0 9 * * *",
        timezone: "UTC",
        budget_dollars: "1",
        reasoning_effort: "",
        deliver: "",
        catch_up: false,
    };
    let refused = hub::edit_routine(&running.address, "morning", &both).await;
    assert!(
        refused.is_err(),
        "an interval and cron together were accepted"
    );
    let (rows, _) = hub::routines(&running.address).await.expect("read back");
    let unchanged = rows
        .iter()
        .find(|routine| routine.name == "morning")
        .expect("the routine is still listed");
    assert_eq!(unchanged.prompt, "Summarise the main branch");
}
