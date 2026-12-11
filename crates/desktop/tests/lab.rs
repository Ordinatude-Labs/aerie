//! The lab surface, end to end, without a window.
//!
//! The window's half of the lab panel is a Slint binding, and a binding has no automated test. What
//! is proved here is what the binding does: the `GET /lab` the panel is painted from and the `POST`
//! the buttons send — read through the same client the window uses, over the embedded hub and its
//! store. The rules themselves are `aerie_store::lab`'s and are tested there.

use std::path::PathBuf;

use aerie_desktop::hub::{self, SetupForm};

/// A directory that is removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        // Cargo's own scratch directory under `target/`, so the test writes inside the checkout and
        // never to the system's temporary directory.
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("aerie-lab-{name}-{}", std::process::id()));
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
async fn the_lab_route_reads_the_inventory_and_the_lock_the_window_draws() {
    let scratch = Scratch::new("inventory");
    let running = set_up(&scratch, "release_squad").await;
    let store = store(&scratch).await;

    let empty = hub::lab(&running.address, "")
        .await
        .expect("the route answers");
    assert!(empty.on, "the release squad has a lab");
    assert!(!empty.hidden);
    assert!(empty.resources.is_empty());
    assert!(empty.message.contains("The lab is empty"));

    // A build server that is an enrolled machine, so its lock refuses work.
    aerie_store::test_support::insert_machine(store.pool(), "00000000-0000-0000-0000-000000000001")
        .await;
    let after = hub::save_lab(
        &running.address,
        serde_json::json!({
            "action": "add",
            "kind": "build_server",
            "name": "build-01",
            "labels": "x86, build",
            "owner": "alice",
            "access_path": "ssh build01.lab",
            "snapshot_baseline": "git:4f4e4f6",
            "config_hash": "git:4f4e4f6",
            "machine": "00000000-0000-0000-0000-000000000001",
            "secret": "lab/build-01/root",
        }),
    )
    .await
    .expect("the add is accepted");
    let resource = &after.resources[0];
    assert_eq!(resource.name, "build-01");
    assert_eq!(resource.kind, "build_server");
    assert_eq!(resource.labels, "build,x86");
    assert_eq!(resource.snapshot_baseline, "git:4f4e4f6");
    assert_eq!(resource.secret, "lab/build-01/root", "a name, not a value");
    assert!(resource.enforced);
    assert!(!resource.gateway.configured, "this build has no adapter");
    assert_eq!(resource.gateway.adapter, "none");
    assert_eq!(
        resource.gateway.detail,
        aerie_store::lab::NO_GATEWAY_ADAPTER,
        "the route names the missing adapter"
    );
    assert_eq!(resource.lock, "unlocked");

    let locked = hub::save_lab(
        &running.address,
        serde_json::json!({ "action": "lock", "name": "build-01", "owner": "alice", "ttl_secs": 600 }),
    )
    .await
    .expect("the lock is taken");
    assert_eq!(locked.resources[0].lock, "held");
    assert_eq!(locked.resources[0].lock_owner, "alice");
    assert!(locked.resources[0].lock_until > 0);

    // A second holder is refused in the store's sentence, through the route.
    let error = hub::save_lab(
        &running.address,
        serde_json::json!({ "action": "lock", "name": "build-01", "owner": "bob", "ttl_secs": 60 }),
    )
    .await
    .expect_err("a second holder is refused");
    assert!(
        error.message().contains("held by alice"),
        "{}",
        error.message()
    );

    let released = hub::save_lab(
        &running.address,
        serde_json::json!({ "action": "unlock", "name": "build-01", "owner": "alice" }),
    )
    .await
    .expect("the lock is released");
    assert_eq!(released.resources[0].lock, "unlocked");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_solo_profile_hides_the_lab_and_refuses_a_write_in_the_same_words() {
    let scratch = Scratch::new("solo");
    let running = set_up(&scratch, "solo").await;

    let read = hub::lab(&running.address, "")
        .await
        .expect("the route answers");
    assert!(!read.on);
    assert!(read.hidden, "solo hides the lab");
    assert!(read.resources.is_empty(), "a hidden lab draws nothing");
    assert_eq!(read.message, aerie_hub::lab::HIDDEN);

    let error = hub::save_lab(
        &running.address,
        serde_json::json!({
            "action": "add",
            "kind": "shared_directory",
            "name": "scratch",
            "owner": "alice",
            "access_path": "/srv/lab/scratch",
        }),
    )
    .await
    .expect_err("a hidden lab refuses a write");
    assert_eq!(error.message(), aerie_hub::lab::HIDDEN);
    // Nothing was written, so turning the profile back on draws nothing new.
    let store = store(&scratch).await;
    assert!(
        aerie_store::lab::list(store.pool())
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resource_that_is_not_a_machine_says_its_lock_refuses_no_job() {
    let scratch = Scratch::new("directory");
    let running = set_up(&scratch, "release_squad").await;

    let added = hub::save_lab(
        &running.address,
        serde_json::json!({
            "action": "add",
            "kind": "shared_directory",
            "name": "scratch",
            "owner": "alice",
            "access_path": "/srv/lab/scratch",
        }),
    )
    .await
    .expect("the add is accepted");
    assert!(!added.resources[0].enforced);

    let locked = hub::save_lab(
        &running.address,
        serde_json::json!({ "action": "lock", "name": "scratch", "owner": "alice" }),
    )
    .await
    .expect("the lock is recorded");
    assert_eq!(locked.resources[0].lock, "held");
    assert!(
        !locked.resources[0].enforced,
        "the answer says the lock refuses no dispatched job"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_snapshot_is_recorded_and_restore_only_moves_the_baseline_pointer() {
    let scratch = Scratch::new("snapshot");
    let running = set_up(&scratch, "release_squad").await;
    let store = store(&scratch).await;

    aerie_store::test_support::insert_machine(store.pool(), "00000000-0000-0000-0000-000000000001")
        .await;
    hub::save_lab(
        &running.address,
        serde_json::json!({
            "action": "add",
            "kind": "build_server",
            "name": "build-01",
            "owner": "alice",
            "access_path": "ssh build01.lab",
            "snapshot_baseline": "git:0000000",
            "machine": "00000000-0000-0000-0000-000000000001",
        }),
    )
    .await
    .expect("the add is accepted");

    // A snapshot is a record: the route writes the row and changes no baseline.
    let recorded = hub::save_lab(
        &running.address,
        serde_json::json!({
            "action": "snapshot",
            "name": "build-01",
            "label": "before-upgrade",
            "hash": "git:4f4e4f6",
            "operator": "alice",
        }),
    )
    .await
    .expect("the snapshot is recorded");
    assert_eq!(recorded.resources[0].snapshot_baseline, "git:0000000");
    // The window's read names the resource and carries its recorded snapshots, with the marker.
    let read = hub::lab(&running.address, "build-01")
        .await
        .expect("the route answers the resource");
    assert_eq!(read.snapshot_resource, "build-01");
    let snapshots = read.snapshots.expect("the route listed snapshots");
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].label, "before-upgrade");
    assert_eq!(snapshots[0].hash, "git:4f4e4f6");
    assert_eq!(snapshots[0].operator, "alice");
    assert!(snapshots[0].recorded_at > 0);
    assert!(!snapshots[0].baseline);
    let rows = aerie_store::lab::snapshots(store.pool(), "build-01")
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].label, "before-upgrade");
    assert_eq!(rows[0].hash, "git:4f4e4f6");
    assert!(!rows[0].is_baseline());

    // Restore marks the record as the baseline; it restores nothing on a machine.
    let restored = hub::save_lab(
        &running.address,
        serde_json::json!({
            "action": "restore",
            "name": "build-01",
            "label": "before-upgrade",
            "operator": "alice",
        }),
    )
    .await
    .expect("the baseline is marked");
    assert_eq!(restored.resources[0].snapshot_baseline, "git:4f4e4f6");
    let read = hub::lab(&running.address, "build-01")
        .await
        .expect("the route answers the resource");
    let snapshots = read.snapshots.expect("the route listed snapshots");
    assert!(snapshots[0].baseline, "restore moved the recorded marker");
    assert!(snapshots[0].baseline_at > 0);
    let rows = aerie_store::lab::snapshots(store.pool(), "build-01")
        .await
        .unwrap();
    assert!(rows[0].is_baseline());

    // A label nobody recorded is refused by name.
    let error = hub::save_lab(
        &running.address,
        serde_json::json!({
            "action": "restore",
            "name": "build-01",
            "label": "never-recorded",
            "operator": "alice",
        }),
    )
    .await
    .expect_err("an unrecorded label is refused");
    assert!(
        error.message().contains("record it first"),
        "{}",
        error.message()
    );

    // The gateway actions are refused before they could record or move anything.
    for body in [
        serde_json::json!({
            "action": "snapshot",
            "name": "build-01",
            "label": "through-the-gateway",
            "hash": "git:4f4e4f6",
            "operator": "alice",
            "execute": true,
        }),
        serde_json::json!({
            "action": "restore",
            "name": "build-01",
            "label": "before-upgrade",
            "operator": "alice",
            "execute": true,
        }),
        serde_json::json!({ "action": "delete", "name": "build-01" }),
    ] {
        let error = hub::save_lab(&running.address, body)
            .await
            .expect_err("a gateway operation is refused");
        assert!(
            error.message().contains("no gateway adapter configured"),
            "{}",
            error.message()
        );
    }
    // The recorded baseline is unchanged, and no new record was written.
    assert_eq!(
        aerie_store::lab::snapshots(store.pool(), "build-01")
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        aerie_store::lab::get(store.pool(), "build-01")
            .await
            .unwrap()
            .snapshot_baseline,
        "git:4f4e4f6"
    );
}
