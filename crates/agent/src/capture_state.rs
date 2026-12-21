//! What this machine is capturing, where a running agent can read it.
//!
//! The line a capture prints goes to the terminal of the person who ran it, which is the right
//! witness for the person at the machine. It is not a witness for anybody else: the owner of the
//! fleet, looking at the interface, had no way to learn that a machine three rooms away was reading
//! a screen.
//!
//! A capture runs in its own process — `aerie-agent capture` is a command, not a frame on the
//! agent's session — and opening a second session to announce it would **replace** the agent's
//! session, because the hub keeps one per machine (`a session replaces the one before it`). So the
//! two processes talk through the data directory they already share: the capture writes one small
//! file, and the agent that holds the session reads it on a timer and sends `capture.state`.
//!
//! # Why liveness and not a message
//!
//! A capture process that is killed, panics, or is stopped by a signal never writes an "ended"
//! line. The file therefore names the process that wrote it, and a reader drops an entry whose
//! process is gone — so the failure mode is a banner that disappears when the process does, without
//! anybody having to remember to clear it. On a system with no `/proc` the check is not available,
//! and the entry then ends with its consent instead, which is the bound the consent already
//! carries.
//!
//! # What the file holds
//!
//! The kind, the account the consent names, when the capture started, and when the consent
//! expires. It is the same three facts the printed line carries. It never holds a frame, a path, a
//! window title, or anything that was read.

use aerie_core::{AerieError, Result};
use aerie_protocol::messages::CaptureState;
use std::path::{Path, PathBuf};

/// The directory under the data directory that holds one file per running capture.
pub const DIRECTORY: &str = "capture-state";

/// The mode every file is created with: only the owner reads it.
const MODE: u32 = 0o600;

/// One capture that this machine is running.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Running {
    /// The process that is capturing, which is what makes the entry live.
    pub pid: u32,
    /// What the process is capturing, as the hub is told it.
    pub state: CaptureState,
}

/// Returns the directory that holds the records, creating it.
fn directory(dir: &Path) -> Result<PathBuf> {
    let path = dir.join(DIRECTORY);
    std::fs::create_dir_all(&path).map_err(|error| {
        AerieError::Storage(format!("create the capture state directory: {error}"))
    })?;
    Ok(path)
}

/// Records that this process is capturing `kind` for `account` until `ends`.
///
/// The record is written before the capture reads anything, so a reader that sees the file can
/// assume the capture may already be running. A failure to write it is returned rather than
/// ignored: the caller is a capture that has just told a person it is happening, and a banner
/// nobody else can see is the defect this module exists to fix.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the directory or the file cannot be written.
pub fn record(dir: &Path, kind: &str, account: &str, started: i64, ends: i64) -> Result<PathBuf> {
    let path = directory(dir)?.join(format!("{}-{kind}-{started}.json", std::process::id()));
    let state = CaptureState {
        kind: kind.to_owned(),
        account: account.to_owned(),
        active: true,
        started,
        ends,
    };
    let text = serde_json::to_vec(&state)
        .map_err(|error| AerieError::Storage(format!("encode a capture state: {error}")))?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(MODE);
    }
    use std::io::Write as _;
    let mut file = options
        .open(&path)
        .map_err(|error| AerieError::Storage(format!("write {}: {error}", path.display())))?;
    file.write_all(&text)
        .map_err(|error| AerieError::Storage(format!("write {}: {error}", path.display())))?;
    Ok(path)
}

/// Returns the captures that are running at `now`, dropping the records that are not.
///
/// A record whose process is gone, whose consent has expired, or which cannot be read is deleted
/// here, so the directory does not grow with the history of every capture this machine ever ran.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the directory cannot be read. A single unreadable record
/// is not an error: it is dropped, because a banner is a courtesy and not a record of authority.
pub fn live(dir: &Path, now: i64) -> Result<Vec<Running>> {
    let path = dir.join(DIRECTORY);
    let entries = match std::fs::read_dir(&path) {
        Ok(entries) => entries,
        // No capture has ever run here, which is not a failure.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(AerieError::Storage(format!(
                "read {}: {error}",
                path.display()
            )));
        }
    };
    let mut running = Vec::new();
    for entry in entries.flatten() {
        let file = entry.path();
        let Some(pid) = pid_of(&file) else {
            let _ = std::fs::remove_file(&file);
            continue;
        };
        let state = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<CaptureState>(&bytes).ok());
        match state {
            Some(state) if state.ends > now && alive(pid) => running.push(Running { pid, state }),
            _ => {
                let _ = std::fs::remove_file(&file);
            }
        }
    }
    running.sort_by(|left, right| {
        (left.state.started, &left.state.kind).cmp(&(right.state.started, &right.state.kind))
    });
    Ok(running)
}

/// The process identifier the file name carries.
fn pid_of(path: &Path) -> Option<u32> {
    path.file_name()?
        .to_str()?
        .split('-')
        .next()?
        .parse::<u32>()
        .ok()
}

/// Returns true when the process that wrote a record is still there.
#[cfg(target_os = "linux")]
fn alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

/// Returns true when the process that wrote a record is still there.
///
/// A system with no `/proc` cannot answer the question, so the answer is "yes" and the entry ends
/// with its consent instead. Reporting a capture that has finished is a smaller fault than hiding
/// one that is running.
#[cfg(not(target_os = "linux"))]
fn alive(_pid: u32) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record_for(dir: &Path, kind: &str, started: i64, ends: i64) -> PathBuf {
        record(dir, kind, "ryan", started, ends).unwrap()
    }

    #[test]
    fn a_record_is_what_a_reader_sees_and_what_it_holds_is_all_it_holds() {
        let dir = tempfile::tempdir().unwrap();
        let path = record_for(dir.path(), "screen", 100, 200);
        let running = live(dir.path(), 150).unwrap();
        assert_eq!(running.len(), 1);
        assert_eq!(running[0].pid, std::process::id());
        assert_eq!(running[0].state.kind, "screen");
        assert_eq!(running[0].state.account, "ryan");
        assert_eq!(running[0].state.started, 100);
        // The record is the frame the hub receives, and the frame has five fields.
        let text = std::fs::read_to_string(&path).unwrap();
        let state: CaptureState = serde_json::from_str(&text).unwrap();
        assert_eq!(state.kind, "screen");
        assert!(!text.contains("frame") && !text.contains("path"), "{text}");
        // A capture that ends removes its own file; a process that was killed cannot, and
        // `live` drops what is left.
        std::fs::remove_file(&path).unwrap();
        assert!(live(dir.path(), 150).unwrap().is_empty());
    }

    /// Only Linux has the `/proc` liveness check this test relies on.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_record_whose_process_is_gone_is_dropped() {
        // A capture that was killed never writes an end. The pid in the name is the whole
        // mechanism, so a name that is not a live process must not produce a banner.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(DIRECTORY);
        std::fs::create_dir_all(&path).unwrap();
        let state = CaptureState {
            kind: "screen".to_owned(),
            account: "ryan".to_owned(),
            active: true,
            started: 100,
            ends: 1_000,
        };
        let file = path.join(format!("{}-screen-100.json", dead_pid()));
        std::fs::write(&file, serde_json::to_vec(&state).unwrap()).unwrap();
        assert!(live(dir.path(), 150).unwrap().is_empty());
        assert!(!file.exists(), "the record of a dead process is removed");
    }

    #[test]
    fn an_expired_record_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let path = record_for(dir.path(), "video", 100, 200);
        assert!(live(dir.path(), 200).unwrap().is_empty());
        assert!(!path.exists());
    }

    #[test]
    fn a_directory_that_was_never_written_is_empty_and_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(live(dir.path(), 100).unwrap().is_empty());
    }

    #[test]
    fn two_captures_of_one_kind_are_two_records() {
        let dir = tempfile::tempdir().unwrap();
        record_for(dir.path(), "audio", 100, 200);
        record_for(dir.path(), "audio", 101, 201);
        assert_eq!(live(dir.path(), 150).unwrap().len(), 2);
    }

    /// A process identifier that is almost certainly not running, and is checked when it is.
    #[cfg(target_os = "linux")]
    fn dead_pid() -> u32 {
        for candidate in [4_000_000_u32, 3_999_999, 3_999_998] {
            if !alive(candidate) {
                return candidate;
            }
        }
        panic!("every candidate process identifier is in use");
    }
}
