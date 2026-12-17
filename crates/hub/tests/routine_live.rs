//! The opt-in live-provider test for routines.
//!
//! It is ignored by default because it needs a real OpenAI-compatible endpoint and key. Set
//! `AERIE_LIVE_BASE_URL`, `AERIE_LIVE_MODEL`, and `AERIE_LIVE_API_KEY`, then run:
//! `cargo test -p aerie-hub --test routine_live -- --ignored`.

use std::sync::Arc;

use aerie_hub::routine::fire;
use aerie_hub::session::SessionRegistry;
use aerie_hub::transport::HubContext;
use aerie_store::Store;

const MACHINE: &str = "00000000-0000-0000-0000-000000000001";

async fn named_routine(store: &Store) -> aerie_store::routines::Routine {
    let owner = aerie_store::bootstrap::current_owner(store.pool())
        .await
        .unwrap()
        .user_id
        .to_string();
    aerie_store::routines::add(
        store.pool(),
        &aerie_store::routines::NewRoutine {
            name: "live-digest",
            owner: &owner,
            bot: "planner",
            prompt: "Reply with one short sentence.",
            scope: "live provider check",
            write_scope: "",
            reasoning_effort: "",
            deliver: "",
            budget_micros: 2_000_000,
            spec: aerie_store::schedules::Spec::Cron {
                text: "0 9 * * *".to_owned(),
                timezone: "UTC".to_owned(),
            },
            window: aerie_store::schedules::Window::default(),
            missed_run: "skip",
            next_run_at: 1_700_000_000,
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "needs a live OpenAI-compatible provider: set AERIE_LIVE_BASE_URL, AERIE_LIVE_MODEL, AERIE_LIVE_API_KEY"]
async fn a_routine_against_a_live_provider_stays_under_its_cap() {
    let base_url = std::env::var("AERIE_LIVE_BASE_URL")
        .expect("AERIE_LIVE_BASE_URL names the provider base URL");
    let model = std::env::var("AERIE_LIVE_MODEL").expect("AERIE_LIVE_MODEL names the model");
    let key = std::env::var("AERIE_LIVE_API_KEY").expect("AERIE_LIVE_API_KEY holds the key");
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("hub.db")).await.unwrap();
    aerie_store::bootstrap_owner(store.pool(), "owner", "correct horse battery", "Main")
        .await
        .unwrap();
    aerie_store::bots::add(store.pool(), "planner", "", "")
        .await
        .unwrap();
    aerie_store::test_support::insert_machine(store.pool(), MACHINE).await;
    let master = aerie_store::secret_store::MasterKey::from_bytes([77u8; 32]);
    master.write_new(&dir.path().join("master.key")).unwrap();
    let sealer = aerie_store::secret_store::SecretStore::new(&master).unwrap();
    let provider = aerie_store::providers::add(
        store.pool(),
        None,
        "live",
        aerie_store::providers::Kind::OpenAICompatible,
        aerie_store::providers::ReasoningDialect::OpenAi,
        &base_url,
        &sealer.seal(&key).unwrap(),
        std::slice::from_ref(&model),
    )
    .await
    .unwrap();
    aerie_store::prices::set(
        store.pool(),
        &provider,
        &model,
        aerie_store::prices::Price::per_million(1_000_000, 2_000_000),
    )
    .await
    .unwrap();
    let registry = SessionRegistry::new();
    let _handle = registry
        .attach_with_close(&aerie_core::MachineId::parse(MACHINE).unwrap())
        .unwrap()
        .0;
    let context = Arc::new(HubContext {
        store: store.clone(),
        registry,
        approval_public_key: String::new(),
        approval_key_id: String::new(),
        heartbeat_interval_secs: 5,
        spill_root: std::path::PathBuf::new(),
        data_dir: dir.path().to_path_buf(),
        allowed_subnets: Vec::new(),
        draining: std::sync::atomic::AtomicBool::new(false),
    });
    let routine = named_routine(&store).await;
    let schedule = aerie_store::schedules::get(store.pool(), &routine.schedule_id)
        .await
        .unwrap();
    let id = tokio::time::timeout(
        std::time::Duration::from_secs(120),
        fire(&context, &schedule, &routine),
    )
    .await
    .expect("the live provider answered in time")
    .unwrap()
    .unwrap();
    let run = aerie_store::routines::run(store.pool(), &id).await.unwrap();
    assert_eq!(run.state, "done", "{}", run.error);
    assert!(run.tokens > 0, "the provider reported its usage");
    assert!(run.cost_micros > 0, "the call was priced from that usage");
    assert!(run.cost_micros <= routine.budget_micros);
    store.close().await;
}
