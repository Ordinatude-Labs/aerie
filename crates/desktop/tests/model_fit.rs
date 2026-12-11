//! The model picker's facts, from the route the window asks to the answer it draws.
//!
//! The picker shows a price, the router's reason, and a cheaper model when one exists. This test
//! proves the window's half against a started hub: the read names the cheapest model and a saving,
//! and an answer a person gives is remembered so the same question is not asked again.

#![cfg(not(any(target_os = "android", target_os = "ios")))]

use std::time::{Duration, Instant};

const PATIENCE: Duration = Duration::from_secs(30);

#[test]
fn the_picker_names_the_cheapest_and_a_never_answer_stops_the_question() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path();
    let running = aerie_desktop::hub::start(data_dir).expect("the embedded hub started");
    let address = wait_for_hub(&running.address);

    // An owner and two priced providers, so the choice is between two numbers rather than one name.
    block_on(bootstrap(data_dir));

    let fit = block_on(aerie_desktop::hub::model_fit(&address, "big", "dear"))
        .expect("the picker answered");
    assert_eq!(fit.models.len(), 2, "{fit:?}");
    assert_eq!(fit.chosen.as_ref().expect("a choice").model, "small");
    assert_eq!(fit.chosen.as_ref().unwrap().reason, "cheapest");
    let suggestion = fit.suggestion.expect("a cheaper model for the dear one");
    assert_eq!(suggestion.model, "small");
    assert!(
        suggestion.saving_micros.unwrap_or_default() > 0,
        "{suggestion:?}"
    );

    // "Never" is the answer that stops the question for this kind of work, and it is a row rather
    // than a forgotten click: the next read of the same model says so.
    block_on(aerie_desktop::hub::remember_preference(
        &address,
        "chat",
        "deny-always",
    ))
    .expect("the answer was recorded");
    let fit = block_on(aerie_desktop::hub::model_fit(&address, "big", "dear"))
        .expect("the picker answered again");
    assert!(fit.suggestion.is_none(), "{fit:?}");
    assert_eq!(
        fit.chosen.as_ref().expect("a choice").model,
        "small",
        "the question is silenced, not the picker"
    );

    // An answer that is not one of the four is refused rather than guessed at.
    assert!(
        block_on(aerie_desktop::hub::remember_preference(
            &address,
            "chat",
            "sometimes"
        ))
        .is_err(),
        "an unknown answer is refused"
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

/// Creates the owner, two providers, and one price each: `big` costs ten times `small`.
async fn bootstrap(data_dir: &std::path::Path) {
    use aerie_store::prices::Price;
    use aerie_store::providers::Kind;
    use aerie_store::providers::ReasoningDialect;

    let store = aerie_store::Store::open(&data_dir.join("hub.db"))
        .await
        .expect("the store opened");
    aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
        .await
        .expect("the owner was created");
    let dear = aerie_store::providers::add(
        store.pool(),
        None,
        "dear",
        Kind::OpenAICompatible,
        ReasoningDialect::OpenAi,
        "https://dear.example/v1",
        "",
        &["big".to_owned()],
    )
    .await
    .expect("the dear provider");
    let cheap = aerie_store::providers::add(
        store.pool(),
        None,
        "cheap",
        Kind::OpenAICompatible,
        ReasoningDialect::OpenAi,
        "https://cheap.example/v1",
        "",
        &["small".to_owned()],
    )
    .await
    .expect("the cheap provider");
    aerie_store::prices::set(
        store.pool(),
        &dear,
        "big",
        Price::per_million(10_000_000, 10_000_000),
    )
    .await
    .expect("the dear price");
    aerie_store::prices::set(
        store.pool(),
        &cheap,
        "small",
        Price::per_million(1_000_000, 1_000_000),
    )
    .await
    .expect("the cheap price");
    store.close().await;
}
