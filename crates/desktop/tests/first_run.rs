//! The first run, end to end, without a window.
//!
//! The form is the one thing a person must be able to complete without a terminal, so the path it
//! takes is tested where it can fail quietly: start the embedded hub, mint the token the route
//! demands, submit the answers, and read the route back. The window is only a set of fields over
//! these calls.

use std::path::PathBuf;

use aerie_desktop::hub::{self, SetupForm};

/// A directory that is removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("aerie-first-run-{name}-{}", std::process::id()));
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

#[tokio::test(flavor = "multi_thread")]
async fn a_person_can_name_the_hub_and_create_the_owner_without_a_terminal() {
    let scratch = Scratch::new("setup");
    let running = hub::start(&scratch.0).expect("the embedded hub starts");

    let before = hub::setup_state(&running.address)
        .await
        .expect("the route answers before setup");
    assert!(before.needs_setup, "a fresh hub needs setup");
    assert_eq!(before.name, "Aerie", "a fresh hub is called Aerie");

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
            profile: "solo".to_owned(),
            pack: String::new(),
        },
    )
    .await
    .expect("the first run is accepted");

    let after = hub::setup_state(&running.address)
        .await
        .expect("the route answers after setup");
    assert!(after.has_owner, "the owner exists");
    assert!(!after.needs_setup, "the wizard is closed");
    assert_eq!(after.name, "Sentinel", "the hub took the name it was given");
    assert!(!after.has_provider, "no provider was asked for");
}

/// The wizard's "what kind of work do you do most?" installs the chosen pack, approves it, and
/// enables it — and an unknown pack is refused before the owner is written.
#[tokio::test(flavor = "multi_thread")]
async fn the_first_run_installs_and_enables_the_pack_it_chose() {
    let scratch = Scratch::new("pack");
    let running = hub::start(&scratch.0).expect("the embedded hub starts");
    let token = hub::first_run_token(&scratch.0, "the test")
        .await
        .expect("a first-run token");

    // A pack the build does not ship is refused with the page still open, so the person can correct
    // the answer rather than being left with a hub that has no way back.
    let refused = hub::complete_setup(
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
            profile: "solo".to_owned(),
            pack: "no-such-domain".to_owned(),
        },
    )
    .await;
    assert!(refused.is_err(), "an unknown pack is refused");
    assert!(
        hub::setup_state(&running.address)
            .await
            .expect("the route answers")
            .needs_setup,
        "the refusal did not spend the first run"
    );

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
            profile: "solo".to_owned(),
            pack: "software-development".to_owned(),
        },
    )
    .await
    .expect("the first run is accepted");

    let packs = hub::packs(&running.address)
        .await
        .expect("the pack list answers");
    let chosen = packs
        .packs
        .iter()
        .find(|pack| pack.pack_id == "software-development")
        .expect("the chosen pack is a row");
    assert_eq!(chosen.state, "approved");
    assert!(chosen.enabled, "the answer enabled it");
    assert_eq!(
        packs.built_in.iter().filter(|pack| !pack.installed).count(),
        6,
        "the other six are shipped and not installed: {:?}",
        packs
            .built_in
            .iter()
            .map(|pack| &pack.name)
            .collect::<Vec<_>>()
    );
}

/// The wizard's question sets the bots, and Settings changes the answer afterwards without deleting
/// one of them.
///
/// The window's half of this is a Slint binding and has no automated test: what is proved here is
/// the two HTTP calls the binding makes — the first-run answer, and the profile route Settings
/// sends to.
#[tokio::test(flavor = "multi_thread")]
async fn the_first_run_answer_sets_the_bots_and_settings_can_change_it() {
    let scratch = Scratch::new("profile");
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
            profile: "small_team".to_owned(),
            pack: String::new(),
        },
    )
    .await
    .expect("the first run is accepted");

    let profile = hub::profile(&running.address)
        .await
        .expect("the profile route answers");
    assert_eq!(profile.name, "small_team");
    assert!(profile.squads && profile.board);
    assert!(!profile.routines, "small team has no routines");
    let bots = hub::bots(&running.address).await.expect("the bot list");
    let names: Vec<&str> = bots.iter().map(|bot| bot.name.as_str()).collect();
    assert!(names.contains(&"Coordinator"), "{names:?}");
    assert!(names.contains(&"Implementer"), "{names:?}");
    assert!(names.contains(&"Verifier"), "{names:?}");
    let roles: Vec<&str> = bots.iter().map(|bot| bot.role.as_str()).collect();
    assert!(roles.contains(&"coordinator"));
    assert!(roles.contains(&"worker") && roles.contains(&"reviewer"));

    // Settings changes the answer. The bots the new profile does not name stay, and the answer says
    // so rather than leaving a person to notice an empty column.
    let change = hub::save_profile(&running.address, "solo", None)
        .await
        .expect("the answer is accepted");
    assert_eq!(change.profile.name, "solo");
    assert_eq!(change.created, Vec::<String>::new());
    assert!(
        change.message.contains("left in place"),
        "{}",
        change.message
    );
    assert_eq!(
        hub::bots(&running.address)
            .await
            .expect("the bot list")
            .len(),
        3,
        "changing the profile deleted no bot"
    );

    // Custom keeps the toggles it was given and keeps the others.
    let mut chosen = change.profile.clone();
    chosen.name = "custom".to_owned();
    chosen.routines = true;
    let custom = hub::save_profile(&running.address, "custom", Some(&chosen))
        .await
        .expect("custom is accepted");
    assert_eq!(custom.profile.name, "custom");
    assert!(custom.profile.routines, "the toggle that was sent");
    assert!(
        !custom.profile.squads,
        "the toggles that were not sent stay"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_route_refuses_a_first_run_with_no_token() {
    let scratch = Scratch::new("no-token");
    let running = hub::start(&scratch.0).expect("the embedded hub starts");

    let refused = hub::complete_setup(
        &running.address,
        "",
        &SetupForm {
            name: "Sentinel".to_owned(),
            owner: "owner".to_owned(),
            password: "a long enough password".to_owned(),
            base_url: String::new(),
            api_key: String::new(),
            models: String::new(),
            reasoning: "openai".to_owned(),
            profile: "solo".to_owned(),
            pack: String::new(),
        },
    )
    .await;
    assert!(
        refused.is_err(),
        "a hub with no owner still needs its token"
    );
    assert!(
        hub::setup_state(&running.address)
            .await
            .expect("the route answers")
            .needs_setup,
        "the refused run changed nothing"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_hub_can_be_renamed_afterwards() {
    let scratch = Scratch::new("rename");
    let running = hub::start(&scratch.0).expect("the embedded hub starts");

    let stored = hub::rename(&running.address, "  Beacon  ")
        .await
        .expect("a rename is accepted");
    assert_eq!(stored, "Beacon", "the name is trimmed");
    assert_eq!(
        hub::setup_state(&running.address)
            .await
            .expect("the route answers")
            .name,
        "Beacon"
    );

    assert!(
        hub::rename(&running.address, "   ").await.is_err(),
        "an empty name is refused"
    );
    assert_eq!(
        hub::setup_state(&running.address)
            .await
            .expect("the route answers")
            .name,
        "Beacon",
        "a refused rename leaves the old name"
    );
}

/// A key beside sealed credentials is never replaced.
///
/// The difference between a first launch and a launch after the key file was lost is one query, and
/// getting it wrong is the worst failure this application has: a new key opens nothing, so every
/// stored API key becomes unreadable while the window reports a normal start.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_master_key_is_refused_rather_than_replaced() {
    let scratch = Scratch::new("lost-key");
    let store = aerie_store::Store::open(&scratch.0.join("hub.db"))
        .await
        .expect("a store");
    aerie_store::providers::add(
        store.pool(),
        None,
        "default",
        aerie_store::providers::Kind::OpenAICompatible,
        aerie_store::providers::ReasoningDialect::OpenAi,
        "https://api.example.com/v1",
        "sealed-value",
        &["a-model".to_owned()],
    )
    .await
    .expect("a provider with a sealed credential");

    let refused = hub::ensure_master_key(&scratch.0, &store).await;
    assert!(
        refused.is_err(),
        "a missing key beside a sealed value is an error"
    );
    assert!(
        !scratch.0.join("master.key").exists(),
        "no key was invented to sit beside credentials it cannot open"
    );
}

/// A fresh installation gets its key, once, and keeps it.
///
/// The key goes wherever this machine can hold it, which is the platform credential store when a
/// session has one and a `0600` file when it does not (ADR 0033). The assertion is the one that
/// matters either way: the second start finds the same key rather than making another.
#[tokio::test(flavor = "multi_thread")]
async fn the_master_key_is_created_once_and_left_alone() {
    let scratch = Scratch::new("master-key");
    let store = aerie_store::Store::open(&scratch.0.join("hub.db"))
        .await
        .expect("a store");

    hub::ensure_master_key(&scratch.0, &store)
        .await
        .expect("a fresh installation gets a key");
    let envelope = aerie_store::master_key::has_keystore_envelope(store.pool())
        .await
        .expect("the envelope query");
    let first: [u8; 32] = if envelope {
        #[cfg(feature = "keystore")]
        {
            aerie_store::keystore::unlock_keystore(store.pool())
                .await
                .expect("the key in the platform store")
        }
        #[cfg(not(feature = "keystore"))]
        {
            unreachable!("an envelope without a keystore backend is a bug in the plan")
        }
    } else {
        std::fs::read(scratch.0.join("master.key"))
            .expect("the key file")
            .try_into()
            .expect("32 bytes")
    };

    hub::ensure_master_key(&scratch.0, &store)
        .await
        .expect("a second start is not an error");
    let second: [u8; 32] = if envelope {
        #[cfg(feature = "keystore")]
        {
            aerie_store::keystore::unlock_keystore(store.pool())
                .await
                .expect("the key in the platform store")
        }
        #[cfg(not(feature = "keystore"))]
        {
            unreachable!("an envelope without a keystore backend is a bug in the plan")
        }
    } else {
        std::fs::read(scratch.0.join("master.key"))
            .expect("the key file")
            .try_into()
            .expect("32 bytes")
    };
    assert_eq!(first, second, "the key does not change between starts");
    assert_eq!(
        hub::key_method(&scratch.0, envelope),
        if envelope { "platform store" } else { "file" },
        "the window names the method the key actually uses"
    );
    store.close().await;
}
