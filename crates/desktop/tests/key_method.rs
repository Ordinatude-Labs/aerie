//! Where an installation keeps its master key, and the rule that never invents one.
//!
//! The matrix is checked as a pure decision first, then the two paths that need real machinery:
//! a fresh installation created through the embedded hub, and the refusal when a key is gone
//! (ADR 0033).

use std::path::PathBuf;

use aerie_desktop::hub::{self, KeyPlan};

/// A directory that is removed when the test ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("aerie-key-{name}-{}", std::process::id()));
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

#[test]
fn the_decision_matrix_never_invents_a_key_over_a_sealed_value() {
    // An existing file wins, whatever else is or is not around.
    assert_eq!(key_plan(true, false, 0, true), KeyPlan::Existing);
    assert_eq!(key_plan(true, true, 3, true), KeyPlan::Existing);
    // A live envelope is a key that already exists, even when the store is unreadable here: the
    // sealer refuses with the reason, and the decision does not replace it.
    assert_eq!(key_plan(false, true, 9, false), KeyPlan::Existing);
    // Nothing anywhere and something sealed: refuse, and say how much is at stake.
    assert_eq!(
        key_plan(false, false, 4, true),
        KeyPlan::Refuse { sealed: 4 }
    );
    // A first run: the platform store when it works, the file when it does not.
    assert_eq!(key_plan(false, false, 0, true), KeyPlan::CreateInStore);
    assert_eq!(key_plan(false, false, 0, false), KeyPlan::CreateFile);
}

fn key_plan(file: bool, envelope: bool, sealed: u64, usable: bool) -> KeyPlan {
    hub::key_plan(file, envelope, sealed, usable)
}

#[test]
#[cfg(feature = "keystore")]
fn the_first_run_follows_this_machine_and_says_which_method_it_used() {
    // The choice is made by the machine, not by this test, so the assertion is the pair: exactly one
    // of the two places holds the key afterwards, and the name matches where it is. A machine with
    // no session bus has no platform store, and the file branch it takes instead is the matrix
    // above, so skip rather than fail on the machine's shape.
    if !hub::platform_store_usable() {
        eprintln!("skipped: this machine has no usable platform store");
        return;
    }
    let scratch = Scratch::new("first-run");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    runtime.block_on(async {
        let store = aerie_store::Store::open(&scratch.0.join("hub.db"))
            .await
            .expect("a store");
        hub::ensure_master_key(&scratch.0, &store)
            .await
            .expect("a fresh installation gets a key");
        assert!(
            hub::platform_store_usable(),
            "this test needs the platform store: the other branch is the file, covered by the \
             matrix above"
        );

        let envelope = aerie_store::master_key::has_keystore_envelope(store.pool())
            .await
            .expect("the envelope query");
        assert!(envelope, "no envelope was recorded for the platform store");
        assert!(
            !scratch.0.join("master.key").exists(),
            "the key was written to a file as well as the store, which is two copies to lose"
        );
        assert_eq!(hub::key_method(&scratch.0, envelope), "platform store");

        // The key is the store's, and the hub's sealer reads it from there.
        let sealer = aerie_hub::secrets::sealer_for(store.pool(), &scratch.0)
            .await
            .expect("the sealer reads the platform store");
        let sealed = sealer.seal("a provider credential").expect("seal");
        assert_eq!(
            sealer.open(&sealed).expect("open").expose(),
            "a provider credential"
        );

        // A second start is not a second key.
        let cookie = aerie_store::keystore::unlock_keystore(store.pool())
            .await
            .expect("unlock");
        hub::ensure_master_key(&scratch.0, &store)
            .await
            .expect("a second start is not an error");
        assert_eq!(
            aerie_store::keystore::unlock_keystore(store.pool())
                .await
                .expect("unlock again"),
            cookie,
            "the key changed between starts"
        );
        store.close().await;
    });
}

#[test]
fn a_lost_key_beside_a_sealed_value_is_still_a_refusal() {
    // The row-245 rule, now that there are two places a key can be: neither one holds it.
    let scratch = Scratch::new("lost");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime");
    runtime.block_on(async {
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
        assert!(refused.is_err(), "a lost key was replaced");
        assert!(
            !scratch.0.join("master.key").exists(),
            "a key was invented beside credentials it cannot open"
        );
        assert!(
            !aerie_store::master_key::has_keystore_envelope(store.pool())
                .await
                .expect("the envelope query"),
            "a platform-store key was invented beside credentials it cannot open"
        );
        store.close().await;
    });
}
