//! The project-fit card, from the question the hub holds to the answer the window sends.

#![cfg(not(any(target_os = "android", target_os = "ios")))]

use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(30);

#[test]
fn a_waiting_question_is_listed_and_answered_through_the_window_calls() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path();
    let running = aerie_desktop::hub::start(data_dir).expect("the embedded hub started");
    let address = wait_for_hub(&running.address);

    let question = block_on(async {
        let store = aerie_store::Store::open(&data_dir.join("hub.db"))
            .await
            .expect("the store opened");
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .expect("the owner");
        aerie_store::projects::create(store.pool(), "Work")
            .await
            .unwrap();
        aerie_store::projects::set_categories(store.pool(), "Work", &["change".to_owned()])
            .await
            .unwrap();
        aerie_store::projects::create(store.pool(), "Personal")
            .await
            .unwrap();
        aerie_store::projects::set_categories(store.pool(), "Personal", &["support".to_owned()])
            .await
            .unwrap();
        let fit = aerie_store::project_fit::Fit {
            clear: false,
            signal: aerie_store::project_fit::Signal::Category,
            reason: "Work declares change, not support".to_owned(),
            alternatives: vec!["Personal".to_owned()],
            preference: None,
        };
        let question =
            aerie_store::project_fit::open_pending(store.pool(), "Work", "support", &fit, 300)
                .await
                .unwrap();
        store.close().await;
        question
    });

    let pending =
        block_on(aerie_desktop::hub::project_fit_pending(&address)).expect("the card list answers");
    assert_eq!(pending.len(), 1, "{pending:?}");
    assert_eq!(pending[0].id, question.id);
    assert_eq!(pending[0].project, "Work");
    assert_eq!(pending[0].alternatives, vec!["Personal".to_owned()]);

    block_on(aerie_desktop::hub::answer_project_fit(
        &address,
        &question.id,
        "switch",
        "Personal",
    ))
    .expect("the answer is accepted");
    assert!(
        block_on(aerie_desktop::hub::project_fit_pending(&address))
            .expect("the card list answers")
            .is_empty(),
        "the answered question leaves the card"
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
