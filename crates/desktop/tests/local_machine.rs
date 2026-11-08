//! The machine this window runs on, enrolled through the hub the window starts.
//!
//! This is the link the product was missing: the window ran a hub nothing could connect to, so a tool
//! call had nowhere to run. The test starts the embedded hub the way the window does, enrols a real
//! `aerie-agent` against its **agent** listener, and waits for the hub to call the machine active.
//!
//! It is an integration test rather than a unit test because the parts are two processes: the hub in
//! this one, the agent in a child, and a WebSocket between them. A fake would prove nothing about the
//! port, the URL, the token path, or the credit.
//!
//! The agent binary is built by the gate (`cargo build --workspace --bins`) before the tests run. A
//! checkout where it has not been built skips with that reason printed, rather than failing a test
//! that could not have run.

#![cfg(not(any(target_os = "android", target_os = "ios")))]

use std::io::Write as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// How long a machine gets to enrol and be seen. Generous, because a debug agent starts a runtime and
/// dials: the number that matters is that it is bounded, so a failure is a failure and not a hang.
const PATIENCE: Duration = Duration::from_secs(60);

#[test]
fn the_window_enrols_this_machine_and_the_hub_calls_it_active() {
    let Ok(agent_binary) = aerie_desktop::agent::binary() else {
        eprintln!(
            "skipped: there is no aerie-agent beside the test binary, so run `cargo build --workspace --bins` first"
        );
        return;
    };
    // The hub logs why it stopped on its own thread, and a test that saw only "never bound" would be
    // a test nobody can debug. A subscriber installed twice is not an error.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new("info"))
        .with_test_writer()
        .try_init();
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path();

    // The same call the window makes, on the same thread: the hub binds both listeners and returns.
    let running = aerie_desktop::hub::start(data_dir).expect("the embedded hub started");

    // The port is bound after the hub has opened (and migrated) its store, so waiting for it is also
    // waiting for the database to be ready. A second handle that migrated the same fresh file at the
    // same time failed with `table users already exists`, which is a race and not a schema.
    let agent_address = wait_for_agent_address(&running.agent_address);

    // A hub with no owner has no account to create a token for, and the window is on its first-run
    // form at that point. Creating the owner is what the wizard does.
    block_on(bootstrap(data_dir));
    let url = aerie_desktop::agent::hub_url(&agent_address);
    assert!(
        url.starts_with("ws://127.0.0.1"),
        "the agent is pointed at loopback: {url}"
    );
    let config = aerie_desktop::agent::write_config(data_dir, &url).expect("the agent config");

    // Enrol with a one-time token, exactly as the supervisor does: on standard input, never in the
    // argument list.
    let token = aerie_desktop::agent::issue_token(data_dir).expect("an enrolment token");
    let mut child = Command::new(&agent_binary)
        .arg("--config")
        .arg(&config)
        .arg("enrol")
        .arg("--hub")
        .arg(&url)
        .arg("--token-stdin")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the agent ran");
    {
        let mut stdin = child.stdin.take().expect("the agent's stdin");
        writeln!(stdin, "{token}").expect("the token was written");
    }
    let enrolled = child.wait_with_output().expect("the agent finished");
    assert!(
        enrolled.status.success(),
        "enrolment failed: {}",
        String::from_utf8_lossy(&enrolled.stderr)
    );

    // A session, so the hub has a machine it has actually heard from. `active` is written by the
    // heartbeat, not by the enrolment: a row that said `active` before anything connected would be
    // the hub guessing.
    let mut session = Command::new(&agent_binary)
        .arg("--config")
        .arg(&config)
        .arg("connect")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the agent connected");

    let active = block_on(wait_for_active(data_dir));
    // The agent is this test's child, so it is this test's to end: a session left behind would keep
    // dialling a hub that went away with the process.
    let _ = session.kill();
    let _ = session.wait();
    let _ = running;

    let machine = active.expect("the hub called the machine active");
    assert!(!machine.hostname.is_empty(), "the machine is named");
    assert_eq!(machine.status, "active");
    assert!(
        data_dir.join("agent").join("identity.json").is_file()
            || data_dir.join("agent").join("machine.json").is_file(),
        "the agent kept its identity under the installation's data directory"
    );
}

/// Runs one async block to completion on a runtime of its own.
fn block_on<F: std::future::Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a runtime")
        .block_on(future)
}

/// Creates the owner a hub needs before it can issue a token.
async fn bootstrap(data_dir: &std::path::Path) {
    let store = aerie_store::Store::open(&data_dir.join("hub.db"))
        .await
        .expect("the store opened");
    aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
        .await
        .expect("the owner was created");
    store.close().await;
}

/// Waits for the port the hub bound on its own thread.
fn wait_for_agent_address(slot: &std::sync::Arc<std::sync::Mutex<String>>) -> String {
    let started = Instant::now();
    loop {
        let address = slot.lock().expect("the agent address").clone();
        if !address.is_empty() {
            return address;
        }
        assert!(
            started.elapsed() < PATIENCE,
            "the embedded hub never bound an agent listener"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Waits for a machine the hub has heard from.
///
/// The store is opened here rather than asked over HTTP because there is no route that lists machines
/// yet; when there is one, this reads it. The row is the same row either way.
async fn wait_for_active(data_dir: &std::path::Path) -> Option<aerie_store::jobs::MachineRow> {
    let store = aerie_store::Store::open(&data_dir.join("hub.db"))
        .await
        .expect("the store opened");
    let started = Instant::now();
    let mut found = None;
    while started.elapsed() < PATIENCE {
        if let Ok(machines) = aerie_store::jobs::list_machines(store.pool()).await
            && let Some(machine) = machines
                .into_iter()
                .find(|machine| machine.status == "active")
        {
            found = Some(machine);
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    store.close().await;
    found
}
