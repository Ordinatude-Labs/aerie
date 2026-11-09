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
    let mut session = enrol_and_connect(data_dir, &agent_address, &agent_binary);

    let active = block_on(wait_for_active(&running.address));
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

#[test]
fn the_footer_says_absent_when_the_agent_stops_rather_than_running() {
    let Ok(agent_binary) = aerie_desktop::agent::binary() else {
        eprintln!(
            "skipped: there is no aerie-agent beside the test binary, so run `cargo build --workspace --bins` first"
        );
        return;
    };
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new("info"))
        .with_test_writer()
        .try_init();
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path();
    let running = aerie_desktop::hub::start(data_dir).expect("the embedded hub started");
    let agent_address = wait_for_agent_address(&running.agent_address);
    block_on(bootstrap(data_dir));
    let mut session = enrol_and_connect(data_dir, &agent_address, &agent_binary);

    // Enrolled and connected: the hub says active, and the footer says so with a last-seen time.
    let active = block_on(wait_for_active(&running.address)).expect("the hub called it active");
    let now = aerie_core::now_unix();
    let line =
        aerie_desktop::machine::line(Some(&active), Some("the agent says it is connected"), now);
    assert!(line.contains(" · active"), "{line}");
    assert!(line.contains("last seen"), "{line}");
    assert!(
        active.last_seen.is_some(),
        "the hub recorded when it heard from the machine"
    );

    // The agent stops. The row is still there and its status is still `active`, which is exactly the
    // reading that used to make the footer say the machine was running: the supervisor's process had
    // exited, the hub had nobody in the slot, and a tool call had nowhere to go.
    let _ = session.kill();
    let _ = session.wait();
    let absent = block_on(wait_for_absent(&running.address)).expect("the hub called it absent");
    assert_eq!(
        absent.status, "active",
        "the row itself is unchanged by a disconnect"
    );
    let line = aerie_desktop::machine::line(
        Some(&absent),
        Some("the agent is restarting"),
        aerie_core::now_unix(),
    );
    assert!(line.contains(" · absent"), "{line}");
    assert!(line.contains("the agent is restarting"), "{line}");
    assert!(!line.contains("running"), "{line}");
}

#[test]
fn a_hub_with_no_machine_says_no_machine_and_not_a_blank() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path();
    let running = aerie_desktop::hub::start(data_dir).expect("the embedded hub started");
    // Waiting for the agent port is waiting for the store, as above, and this hub never enrols
    // anything: no owner, no agent, no row.
    let _ = wait_for_agent_address(&running.agent_address);
    let reading = block_on(aerie_desktop::machine::read(&running.address))
        .expect("the hub answered the machine read");
    assert_eq!(reading, None, "a hub with no machine says null");
    let line =
        aerie_desktop::machine::line(None, Some("the agent is connected"), aerie_core::now_unix());
    assert!(line.starts_with("no machine"), "{line}");
    assert!(line.contains("a tool call cannot run"), "{line}");
}

/// Enrols the real agent and starts one session, exactly as the supervisor does.
///
/// The token goes in on standard input, never in the argument list, and the session is returned so
/// the test can end it: an agent left behind would keep dialling a hub that went away.
fn enrol_and_connect(
    data_dir: &std::path::Path,
    agent_address: &str,
    agent_binary: &std::path::Path,
) -> std::process::Child {
    let url = aerie_desktop::agent::hub_url(agent_address);
    assert!(
        url.starts_with("ws://127.0.0.1"),
        "the agent is pointed at loopback: {url}"
    );
    let config = aerie_desktop::agent::write_config(data_dir, &url).expect("the agent config");
    let token = aerie_desktop::agent::issue_token(data_dir).expect("an enrolment token");
    let mut child = Command::new(agent_binary)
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
    Command::new(agent_binary)
        .arg("--config")
        .arg(&config)
        .arg("connect")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the agent connected")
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
/// It reads the window's own route rather than the store: the store says the row is `active`, and
/// the route adds the live session, which is the fact a tool call uses and the footer draws.
async fn wait_for_active(address: &str) -> Option<aerie_desktop::machine::LocalMachine> {
    let started = Instant::now();
    while started.elapsed() < PATIENCE {
        if let Ok(Some(machine)) = aerie_desktop::machine::read(address).await
            && machine.state == "active"
        {
            return Some(machine);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    None
}

/// Waits for the hub to stop counting a session, which is what "absent" means.
async fn wait_for_absent(address: &str) -> Option<aerie_desktop::machine::LocalMachine> {
    let started = Instant::now();
    while started.elapsed() < PATIENCE {
        if let Ok(Some(machine)) = aerie_desktop::machine::read(address).await
            && machine.state == "absent"
        {
            return Some(machine);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    None
}

/// The supervisor restarts an agent that dies, and a stop leaves nothing behind.
///
/// This is the half the earlier test did not cover: it enrolled and connected by hand and ended the
/// session itself. Here the window's own supervisor does the work, the agent is killed from outside,
/// and the assertion is again the hub's answer — a machine that comes back is `active` again, and a
/// machine whose window closed is `absent` and stays that way.
///
/// Linux only because finding the child to kill reads `/proc`. The product runs everywhere; this
/// one test needs a way to name the process the supervisor started without a handle the product
/// would have to expose only for a test.
#[cfg(target_os = "linux")]
#[test]
fn the_supervisor_restarts_the_agent_and_a_stop_leaves_it_stopped() {
    use std::time::Duration;

    let Ok(agent_binary) = aerie_desktop::agent::binary() else {
        eprintln!(
            "skipped: there is no aerie-agent beside the test binary, so run `cargo build --workspace --bins` first"
        );
        return;
    };
    let _ = agent_binary;
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::new("info"))
        .with_test_writer()
        .try_init();
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path();
    let running = aerie_desktop::hub::start(data_dir).expect("the embedded hub started");
    let agent_address = wait_for_agent_address(&running.agent_address);
    block_on(bootstrap(data_dir));

    // The window's supervisor: it enrols this machine and keeps a session open, with no help.
    let supervisor = aerie_desktop::agent::start(data_dir, &agent_address);
    let first = block_on(wait_for_active(&running.address)).expect("the supervisor connected");
    assert_eq!(first.state, "active");

    // Kill the agent the supervisor started. Nothing tells the supervisor; its own wait notices the
    // exit, waits out the backoff, and starts another.
    let config = aerie_desktop::agent::config_path(data_dir);
    let pid = wait_for_agent_process(&config, PATIENCE).expect("the agent the supervisor started");
    let killed = std::process::Command::new("kill")
        .arg("-9")
        .arg(pid.to_string())
        .status()
        .expect("kill ran");
    assert!(killed.success(), "the agent was killed");

    // The hub stops counting it at once, and the restarted agent brings it back. The backoff is five
    // seconds, so this is a wait of seconds and not of a minute.
    assert!(
        block_on(wait_for_absent(&running.address)).is_some(),
        "the hub noticed the session end"
    );
    let back = block_on(wait_for_active(&running.address));
    assert!(
        back.is_some(),
        "the supervisor restarted the agent and the hub heard from it again"
    );

    // Closing the window stops it, and nothing starts it again.
    supervisor.stop();
    assert!(
        block_on(wait_for_absent(&running.address)).is_some(),
        "the hub stopped counting the machine after the stop"
    );
    std::thread::sleep(Duration::from_secs(8));
    let after = block_on(aerie_desktop::machine::read(&running.address)).expect("the hub answered");
    let after = after.expect("the row is still there");
    assert_eq!(
        after.state, "absent",
        "a stopped supervisor does not restart the agent"
    );
    // Five seconds is enough for a kill to land, and short enough that "it is gone" is an
    // assertion rather than a minute of silence.
    assert!(
        wait_for_agent_process(&config, Duration::from_secs(5)).is_none(),
        "no agent process is left behind"
    );
}

/// Finds the agent the supervisor started, by its config path in `/proc`.
///
/// A handle for the child would be a field the product exposes only for a test, so the test finds the
/// process the way an operator would: the command line names the config it was given.
#[cfg(target_os = "linux")]
fn wait_for_agent_process(config: &std::path::Path, patience: Duration) -> Option<u32> {
    let needle = config.display().to_string();
    let started = Instant::now();
    while started.elapsed() < patience {
        if let Some(pid) = std::fs::read_dir("/proc")
            .into_iter()
            .flatten()
            .flatten()
            .find_map(|entry| {
                let pid: u32 = entry.file_name().to_string_lossy().parse().ok()?;
                let command = std::fs::read(entry.path().join("cmdline")).ok()?;
                let command = String::from_utf8_lossy(&command);
                (command.contains("aerie-agent") && command.contains(&needle)).then_some(pid)
            })
        {
            return Some(pid);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}
