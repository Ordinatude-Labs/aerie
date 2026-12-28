//! The machine this window runs on, enrolled with the hub the window starts.
//!
//! A tool call has to run somewhere, and the place it runs is an agent (ADR 0045). The window starts
//! its own hub on loopback, so the machine that hub can use is the one the window is on — but only if
//! something enrols it and keeps a session open. That is this module: it writes the agent's config,
//! enrols the machine with a one-time token the hub issues, and keeps `aerie-agent connect` running
//! for as long as the window is.
//!
//! Three rules shape it:
//!
//!   * **The agent is a separate process.** The sandbox, the allowed roots, the capability set and the
//!     audit chain are the agent's, and a second executor inside the hub would duplicate all of them.
//!   * **A missing binary is a sentence, not a crash.** The window opens and works without a
//!     machine; it just cannot run a command, and the footer says so.
//!   * **Restart, but do not hammer.** An agent that exits is restarted after a delay, and the delay
//!     grows to a minute, so a machine with a broken runtime is not a spin loop.
//!
//! The agent's own files live under the installation's data directory — `<data>/agent` holds the
//! identity, and `<data>/agent.json` holds the config — so one installation is one machine and
//! uninstalling it removes both.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use aerie_core::{AerieError, Result};

/// How long the supervisor waits before restarting an agent that exited.
const RESTART_SECS: u64 = 5;

/// The delay doubles on each consecutive failure up to this, so a machine that cannot run the agent
/// at all is retried once a minute instead of twice a second.
const RESTART_MAX_SECS: u64 = 60;

type SharedFolder = Arc<std::sync::Mutex<Option<PathBuf>>>;

/// The handle a window holds so it can stop the supervisor on quit.
#[derive(Clone)]
pub struct Supervisor {
    folder: SharedFolder,
    finished: Arc<std::sync::Mutex<std::sync::mpsc::Receiver<()>>>,
    stop: Arc<AtomicBool>,
    state: Arc<std::sync::Mutex<State>>,
}

/// What the supervisor is doing, which is the **reason** beside a machine the hub says is not there.
///
/// It is a state and not a sentence because the footer has to tell a claim from a reason: "the agent
/// is connected" printed next to the hub's "absent" is the disagreement a person needs to see, and
/// printing it as if it were the machine's state would be the footer lying in the agent's favour.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum State {
    /// The supervisor thread has not got as far as the binary yet.
    #[default]
    Starting,
    /// Enrolling this machine with a one-time token.
    Enrolling,
    /// The agent holds a session and the supervisor is waiting for it.
    Connected,
    /// The agent is between sessions, waiting out the backoff before trying again.
    Restarting {
        /// The reason the last session ended, or empty when it simply exited.
        reason: String,
    },
    /// The supervisor will not try again, and the reason says why.
    Stopped(String),
}

impl State {
    /// The sentence the footer shows when this is the reason a machine is absent or pending.
    #[must_use]
    pub fn message(&self) -> String {
        match self {
            Self::Starting => "waiting for the agent to start".to_owned(),
            Self::Enrolling => "the agent is enrolling".to_owned(),
            Self::Connected => "the agent says it is connected".to_owned(),
            Self::Restarting { reason } if reason.is_empty() => {
                "the agent is restarting".to_owned()
            }
            Self::Restarting { reason } => format!("the agent is restarting: {reason}"),
            Self::Stopped(reason) => reason.clone(),
        }
    }
}

impl Supervisor {
    pub(crate) fn share(&self, path: Option<PathBuf>) {
        set_state(&self.state, State::Starting);
        *self.folder.lock().expect("the local folder") = path;
    }

    /// Stops the supervisor and the agent it started.
    ///
    /// Called when the window closes. The agent is asked to exit and then killed if it has not, so a
    /// session is not left behind on a hub that is going away.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        // Main returns immediately after stop. Give the worker a chance to reap the child
        // and drop its session configuration, without hanging on an enrolment call.
        if let Ok(done) = self.finished.lock() {
            let _ = done.recv_timeout(std::time::Duration::from_secs(2));
        }
    }

    /// What the supervisor is doing.
    ///
    /// The footer uses it only as the reason beside the hub's own answer; the hub's machine row is
    /// what says whether a tool call can run.
    #[must_use]
    pub fn state(&self) -> State {
        self.state.lock().expect("the agent state").clone()
    }

    /// The last thing the supervisor has to say.
    ///
    /// Kept for the places that want one sentence: the agent's own words while it enrols, and the
    /// reason it will not start.
    #[must_use]
    pub fn message(&self) -> String {
        self.state().message()
    }
}

/// The config the local agent runs with.
///
/// Written rather than left to the agent's defaults because a default agent has no data directory and
/// no allowed root, so it would enrol and then refuse every job for having nowhere to work.
#[derive(serde::Serialize, serde::Deserialize)]
struct AgentFile<'a> {
    data_dir: PathBuf,
    hub_url: &'a str,
    allowed_roots: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    shared_project: Option<PathBuf>,
}

/// The agent's config path, which is also how the window knows whether this machine is set up.
#[must_use]
pub fn config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("agent.json")
}

/// The agent's own data directory: its identity, its log, and nothing the hub reads.
#[must_use]
pub fn agent_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("agent")
}

/// Where the jobs' files live: the root the agent may read and write under.
#[must_use]
pub fn workspaces_root(data_dir: &Path) -> PathBuf {
    data_dir.join("workspaces")
}

/// Returns the `aerie-agent` that sits beside this binary.
///
/// A packaged installation puts both in the same directory, and a development build puts both in
/// `target/debug`, so "beside me" is the one rule that is true in both.
///
/// # Errors
///
/// Returns [`AerieError::Config`] naming the path when no such file is there.
pub fn binary() -> Result<PathBuf> {
    let name = if cfg!(windows) {
        "aerie-agent.exe"
    } else {
        "aerie-agent"
    };
    let me = std::env::current_exe()
        .map_err(|e| AerieError::Config(format!("this window's own path: {e}")))?;
    // Beside the window, and one directory up from it: a release build and a packaged installation
    // put both binaries in the same directory, and `cargo test` puts the test binary one level
    // deeper, in `target/debug/deps`. Looking in both is what makes the same rule true of a test and
    // of the window.
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(dir) = me.parent() {
        #[cfg(target_os = "linux")]
        candidates.push(dir.join("aerie-desktop-agent"));
        candidates.push(dir.join(name));
        if let Some(up) = dir.parent() {
            candidates.push(up.join(name));
        }
    }
    if let Some(found) = candidates.into_iter().find(|path| path.is_file()) {
        return Ok(found);
    }
    Err(AerieError::Config(format!(
        "there is no {name} beside this window ({}), so this machine cannot run a command",
        me.display()
    )))
}

/// Writes the agent's config for this hub, and returns where it wrote it.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the directories or the file cannot be written.
pub fn write_config(data_dir: &Path, hub_url: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(agent_dir(data_dir)).map_err(|e| {
        AerieError::Storage(format!("create {}: {e}", agent_dir(data_dir).display()))
    })?;
    std::fs::create_dir_all(workspaces_root(data_dir)).map_err(|e| {
        AerieError::Storage(format!(
            "create {}: {e}",
            workspaces_root(data_dir).display()
        ))
    })?;
    let file = AgentFile {
        data_dir: agent_dir(data_dir),
        hub_url,
        allowed_roots: vec![workspaces_root(data_dir).display().to_string()],
        shared_project: None,
    };
    let text = serde_json::to_string_pretty(&file)
        .map_err(|e| AerieError::Storage(format!("the agent config: {e}")))?;
    let path = config_path(data_dir);
    std::fs::write(&path, text)
        .map_err(|e| AerieError::Storage(format!("write {}: {e}", path.display())))?;
    Ok(path)
}

/// The URL a local agent enrols and connects on.
///
/// `/agent` is the listener's only path: the API and the agent protocol have never shared one, so the
/// scheme is the agent's and the address is the port the embedded hub bound for it.
#[must_use]
pub fn hub_url(agent_address: &str) -> String {
    format!("ws://{agent_address}/agent")
}

/// Starts supervising the local agent, and returns the handle that stops it.
///
/// The work happens on its own thread: enrolling runs a process, and a window that waited for it would
/// open with a frozen frame. The first thing the thread does is write the config, so the file exists
/// before anything reads it.
pub fn start(data_dir: &Path, agent_address: &str) -> Supervisor {
    let stop = Arc::new(AtomicBool::new(false));
    let state = Arc::new(std::sync::Mutex::new(State::Starting));
    let folder = SharedFolder::default();
    let (done, finished) = std::sync::mpsc::channel();
    let supervisor = Supervisor {
        finished: Arc::new(std::sync::Mutex::new(finished)),
        folder: Arc::clone(&folder),
        stop: Arc::clone(&stop),
        state: Arc::clone(&state),
    };
    let dir = data_dir.to_path_buf();
    let address = agent_address.to_owned();
    std::thread::Builder::new()
        .name("aerie-agent-supervisor".to_owned())
        .spawn(move || {
            supervise(&dir, &address, &stop, &state, &folder);
            let _ = done.send(());
        })
        .ok();
    supervisor
}

/// The supervisor's loop: enrol once, then keep a session open.
fn supervise(
    data_dir: &Path,
    agent_address: &str,
    stop: &AtomicBool,
    state: &Arc<std::sync::Mutex<State>>,
    folder: &SharedFolder,
) {
    let binary = match binary() {
        Ok(binary) => binary,
        Err(error) => {
            set_state(state, State::Stopped(error.message().to_owned()));
            return;
        }
    };
    let url = hub_url(agent_address);
    let config = match write_config(data_dir, &url) {
        Ok(config) => config,
        Err(error) => {
            set_state(state, State::Stopped(error.message().to_owned()));
            return;
        }
    };
    let mut delay = RESTART_SECS;
    while !stop.load(Ordering::SeqCst) {
        if !enrolled(data_dir) {
            match enrol_once(&binary, &config, data_dir, &url, stop, state, &mut delay) {
                Enrolment::Ready => {}
                Enrolment::Retry => continue,
                Enrolment::Stop => return,
            }
        }
        let reason = match connect(&binary, &config, data_dir, stop, folder, state) {
            Ok(true) => continue,
            Ok(false) => {
                delay = RESTART_SECS;
                String::new()
            }
            Err(error) => error.message().to_owned(),
        };
        // A quit is checked inside the backoff, so the window closes without waiting out a delay.
        set_state(state, State::Restarting { reason });
        if stopped(stop, delay) {
            return;
        }
        delay = (delay * 2).min(RESTART_MAX_SECS);
    }
}

/// What one enrolment attempt means for the supervisor's loop.
enum Enrolment {
    /// The machine is enrolled, so a session can be started.
    Ready,
    /// The attempt failed, the backoff has passed, and the loop goes round again.
    Retry,
    /// A quit arrived while waiting out the backoff, so the loop is done.
    Stop,
}

/// Records what the supervisor is doing, for the footer to read.
fn set_state(state: &Arc<std::sync::Mutex<State>>, next: State) {
    *state.lock().expect("the agent state") = next;
}

/// Enrols the machine once, then waits out the backoff after a refusal.
fn enrol_once(
    binary: &Path,
    config: &Path,
    data_dir: &Path,
    url: &str,
    stop: &AtomicBool,
    state: &Arc<std::sync::Mutex<State>>,
    delay: &mut u64,
) -> Enrolment {
    set_state(state, State::Enrolling);
    let Err(error) = enrol(binary, config, data_dir, url) else {
        return Enrolment::Ready;
    };
    // A refused enrolment is not retried slowly: the token is single-use and the reason it failed
    // is what a person needs to read. The state is set before the backoff, so the footer says
    // "restarting" for the whole wait rather than claiming a session that is not there.
    set_state(
        state,
        State::Restarting {
            reason: error.message().to_owned(),
        },
    );
    if stopped(stop, *delay) {
        return Enrolment::Stop;
    }
    *delay = (*delay * 2).min(RESTART_MAX_SECS);
    Enrolment::Retry
}

/// True once the agent has written its identity.
fn enrolled(data_dir: &Path) -> bool {
    agent_dir(data_dir).join("identity.json").is_file()
        || agent_dir(data_dir).join("machine.json").is_file()
}

/// Sleeps in short steps so a quit is not held up by the backoff.
fn stopped(stop: &AtomicBool, secs: u64) -> bool {
    for _ in 0..(secs * 4) {
        if stop.load(Ordering::SeqCst) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    stop.load(Ordering::SeqCst)
}

/// Runs `aerie-agent enrol`, handing the one-time token on standard input.
///
/// The token goes in on stdin rather than in the argument list, so it is not in the process table for
/// anything on the machine to read. It is single use, so a failure here is reported and not retried
/// with the same value.
fn enrol(binary: &Path, config: &Path, data_dir: &Path, url: &str) -> Result<()> {
    let token = issue_token(data_dir)?;
    let mut child = Command::new(binary)
        .arg("--config")
        .arg(config)
        .arg("enrol")
        .arg("--hub")
        .arg(url)
        .arg("--token-stdin")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| AerieError::Config(format!("run {}: {e}", binary.display())))?;
    if let Some(mut stdin) = child.stdin.take() {
        // A broken pipe means the agent exited before reading, and its stderr says why; that is the
        // answer, so the write error itself is not reported.
        let _ = stdin.write_all(token.as_bytes());
        let _ = stdin.write_all(b"\n");
    }
    let output = child
        .wait_with_output()
        .map_err(|e| AerieError::Config(format!("wait for the agent: {e}")))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(AerieError::PolicyDenied(format!(
        "this machine could not be enrolled: {}",
        last_line(&stderr)
    )))
}

/// The last line of the agent's own error, which is the sentence that names the problem.
fn last_line(text: &str) -> String {
    text.lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(|line| {
            // The agent logs JSON, so the message is the `fields.message` value. Read the plain text
            // out of it when it is there rather than showing a person a log line.
            serde_json::from_str::<serde_json::Value>(line)
                .ok()
                .and_then(|value| {
                    value["fields"]["message"]
                        .as_str()
                        .map(std::borrow::ToOwned::to_owned)
                })
                .unwrap_or_else(|| line.trim().to_owned())
        })
        .unwrap_or_else(|| "the agent gave no reason".to_owned())
}

/// Asks the hub's store for one enrolment token, for the local agent.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the installation has no owner yet, and
/// [`AerieError::Storage`] when the store cannot be opened or the token cannot be written.
pub fn issue_token(data_dir: &Path) -> Result<String> {
    block_on_token(data_dir)
}

/// Asks the hub's store for one enrolment token.
///
/// The store is opened here and closed again, which is how the first-run token is done: the window is
/// the process that started the hub, so it may mint what only that process could have. SQLite takes a
/// second short-lived handle without fighting the hub's pool, and the token is one row.
fn block_on_token(data_dir: &Path) -> Result<String> {
    let dir = data_dir.to_path_buf();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| AerieError::Config(format!("a runtime for the token: {e}")))?;
    runtime.block_on(async move {
        let store = aerie_store::Store::open(&dir.join("hub.db")).await?;
        let owner = aerie_store::bootstrap::current_owner(store.pool()).await;
        let issued = match owner {
            Ok(owner) => {
                aerie_store::enrolment::issue_token(store.pool(), &owner.user_id, 600).await
            }
            Err(error) => Err(error),
        };
        store.close().await;
        issued.map(|issued| issued.token)
    })
}

// Keep an explicit project grant out of the next desktop session.
fn session_config(config: &Path, folder: &Path) -> Result<tempfile::NamedTempFile> {
    let error = |e: std::io::Error| AerieError::Storage(format!("Local tool setup: {e}"));
    let bytes = std::fs::read(config).map_err(error)?;
    let mut file: AgentFile<'_> =
        serde_json::from_slice(&bytes).map_err(|e| AerieError::Config(e.to_string()))?;
    file.allowed_roots.push(folder.display().to_string());
    file.shared_project = Some(folder.to_owned());
    let mut temp = tempfile::NamedTempFile::new_in(&file.data_dir).map_err(error)?;
    serde_json::to_writer(&mut temp, &file).map_err(|e| AerieError::Storage(e.to_string()))?;
    Ok(temp)
}

pub(crate) fn project_hint(text: &str) -> Option<&str> {
    text.split_whitespace()
        .map(|word| word.trim_matches(['"', '\'', '`', '(', ')', ',', ';']))
        .map(|word| word.trim_end_matches(['.', '?', '!']))
        .find(|word| {
            (word.starts_with("~/") || (word.starts_with('/') && word[1..].contains('/')))
                && !word.starts_with("//")
                && word.len() > 2
        })
}

pub(crate) fn project_folder(input: &str, data: &Path, home: &Path) -> Result<PathBuf> {
    let path = input
        .trim()
        .strip_prefix("~/")
        .map_or_else(|| PathBuf::from(input.trim()), |rest| home.join(rest));
    if !path.is_absolute() {
        return Err(AerieError::Invalid(
            "Use an absolute folder path or ~/project.".into(),
        ));
    }
    let path = path
        .canonicalize()
        .map_err(|e| AerieError::Invalid(format!("Cannot open folder: {e}")))?;
    let home = home.canonicalize().unwrap_or_else(|_| home.to_owned());
    let data = data.canonicalize().unwrap_or_else(|_| data.to_owned());
    if path.to_str().is_none_or(|path| path.contains(':')) {
        return Err(AerieError::Invalid(
            "Choose a folder with a UTF-8 path without a colon for container sharing.".into(),
        ));
    }
    if path.parent().is_none()
        || !path.is_dir()
        || home.starts_with(&path)
        || data.starts_with(&path)
        || path.starts_with(&data)
    {
        return Err(AerieError::Invalid(
            "Choose a project folder outside Aerie data, not your whole home or disk.".into(),
        ));
    }
    Ok(path)
}

/// Runs `aerie-agent connect` until it exits or the window closes.
fn connect(
    binary: &Path,
    config: &Path,
    data_dir: &Path,
    stop: &AtomicBool,
    folder: &SharedFolder,
    state: &Arc<std::sync::Mutex<State>>,
) -> Result<bool> {
    let selected = folder.lock().expect("the local folder").clone();
    let temporary = selected
        .as_deref()
        .map(|path| session_config(config, path))
        .transpose()?;
    let config = temporary.as_ref().map_or(config, |file| file.path());
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(agent_dir(data_dir).join("agent.log"))
        .ok();
    let mut command = Command::new(binary);
    command
        .arg("--config")
        .arg(config)
        .arg("connect")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| AerieError::Config(format!("run {}: {e}", binary.display())))?;
    // The agent's own log is the file because a window has no console: a session that fails at three
    // in the morning has to have said something somewhere, and this is the somewhere.
    if let Some(stderr) = child.stderr.take() {
        let log = log;
        std::thread::spawn(move || copy_to(stderr, log));
    }
    set_state(state, State::Connected);
    let changed = || *folder.lock().expect("the local folder") != selected;
    wait_or_stop(&mut child, stop, &changed);
    Ok(changed())
}

/// Copies the agent's stderr into its log until the pipe closes.
fn copy_to(mut from: impl std::io::Read, mut to: Option<std::fs::File>) {
    let mut buffer = [0u8; 4096];
    loop {
        match from.read(&mut buffer) {
            Ok(0) | Err(_) => return,
            Ok(read) => {
                if let Some(file) = to.as_mut() {
                    let _ = file.write_all(&buffer[..read]);
                }
            }
        }
    }
}

/// Waits for the agent, and ends it when the window closes.
///
/// The poll is what makes a quit prompt: a person closing the window should not wait for the agent's
/// own shutdown, and an agent that ignores the request is killed rather than left running against a
/// hub that is about to stop.
fn wait_or_stop(child: &mut Child, stop: &AtomicBool, changed: &impl Fn() -> bool) {
    loop {
        if stop.load(Ordering::SeqCst) || changed() {
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(250)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agent_url_is_the_listener_the_hub_bound() {
        // The API and the agent protocol have never shared a listener, so the local agent must be
        // pointed at the agent port and the `/agent` path and not at the window's own address.
        assert_eq!(hub_url("127.0.0.1:41234"), "ws://127.0.0.1:41234/agent");
        // Which is a URL the agent accepts: it refuses a plaintext hub that is not loopback, so an
        // address built here from anything else would enrol and then fail every connection. The
        // agent is a binary-only crate, so the rule is restated rather than imported.
        let url = hub_url("127.0.0.1:41234");
        assert!(
            url.starts_with("ws://127.0.0.1") || url.starts_with("wss://"),
            "{url} is a hub URL an agent would accept"
        );
    }

    #[test]
    fn the_config_gives_the_agent_a_data_directory_and_one_root() {
        // An agent with no data directory enrols and then refuses every job for having nowhere to
        // work, and its allowed roots are the only paths a job may touch.
        let dir = tempfile::tempdir().unwrap();
        let path = write_config(dir.path(), "ws://127.0.0.1:9/agent").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed["hub_url"], "ws://127.0.0.1:9/agent");
        assert_eq!(
            parsed["data_dir"].as_str().unwrap(),
            agent_dir(dir.path()).display().to_string()
        );
        let roots = parsed["allowed_roots"].as_array().unwrap();
        assert_eq!(roots.len(), 1, "one root, and it is the workspace root");
        assert_eq!(
            roots[0].as_str().unwrap(),
            workspaces_root(dir.path()).display().to_string()
        );
        // Written once and read by the agent, so it has to be a file that parses as its config.
        assert!(path.is_file());
        assert!(workspaces_root(dir.path()).is_dir());
    }

    #[test]
    fn the_agent_beside_the_window_is_what_a_missing_one_says() {
        // A packaged installation and a development build both put the two binaries together, so
        // "beside me" is the rule. When it is not there the sentence names the path rather than
        // failing a spawn at the moment a job is asked for.
        match binary() {
            Ok(path) => assert!(
                path.ends_with("aerie-desktop-agent")
                    || path.ends_with(if cfg!(windows) {
                        "aerie-agent.exe"
                    } else {
                        "aerie-agent"
                    })
            ),
            Err(error) => assert!(error.message().contains("aerie-agent")),
        }
    }

    #[test]
    fn an_agents_json_log_is_reduced_to_the_sentence_it_carries() {
        // The agent logs JSON, and a footer that showed a person a log line would be a footer nobody
        // reads. The message field is the sentence; no message field is the line itself.
        let log = "{\"level\":\"INFO\",\"fields\":{\"message\":\"machine enrolled\"}}\n";
        assert_eq!(last_line(log), "machine enrolled");
        assert_eq!(
            last_line("the runtime is missing\n"),
            "the runtime is missing"
        );
        assert_eq!(last_line(""), "the agent gave no reason");
    }
}

#[cfg(test)]
mod sharing_tests {
    use super::*;

    #[test]
    fn a_local_path_suggests_a_folder_but_a_url_does_not() {
        assert_eq!(
            project_hint("look in `~/code/project`"),
            Some("~/code/project")
        );
        assert_eq!(project_hint("check /srv/app"), Some("/srv/app"));
        assert_eq!(
            project_hint("review ~/code/project?"),
            Some("~/code/project")
        );
        assert_eq!(project_hint("see https://example.com/"), None);
        assert_eq!(project_hint("hello"), None);
        assert_eq!(project_hint("/help"), None);
    }

    #[test]
    fn a_project_is_shared_only_in_the_live_config() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let data = home.join("aerie");
        let config = write_config(&data, "ws://localhost/agent").unwrap();
        std::fs::create_dir(home.join("project")).unwrap();
        let project = project_folder("~/project", &data, home).unwrap();
        for bad in [
            "~/project/..",
            "~/aerie",
            "relative",
            "~/missing",
            "~/aerie/agent.json",
        ] {
            assert!(project_folder(bad, &data, home).is_err());
        }
        let live = session_config(&config, &project).unwrap();
        let read = |path: &Path| {
            serde_json::from_slice::<serde_json::Value>(&std::fs::read(path).unwrap()).unwrap()
        };
        assert_eq!(
            read(live.path())["allowed_roots"][1],
            project.to_str().unwrap()
        );
        assert_eq!(read(&config)["allowed_roots"].as_array().unwrap().len(), 1);
        assert_eq!(
            read(live.path())["shared_project"],
            project.to_str().unwrap()
        );
        assert!(read(&config).get("shared_project").is_none());
        let path = live.path().to_owned();
        drop(live);
        assert!(!path.exists());
    }
}
