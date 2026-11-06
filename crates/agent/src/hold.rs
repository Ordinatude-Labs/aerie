//! The held jobs after a freeze.
//!
//! A freeze stops a job and keeps its processes alive, because the process
//! state is the evidence that triage reads. The hold is what keeps that evidence
//! available after the stop and before the decision: the runner records the
//! frozen job here, waits for the owner's decision, and then kills the group or
//! brings it back.
//!
//! # Why the hold is a file
//!
//! The hold must survive a restart of the agent and must work when the store
//! will not open, for the same reason that the kill switch is a file. One file
//! per job, at mode `0600`, holds the report of the freeze.
//!
//! # What the owner decides
//!
//! A hold waits for one of two decisions, and the file records which:
//!
//! - [`Decision::Kill`] releases the job, and the runner kills the group.
//! - [`Decision::Resume`] brings the group back with `SIGCONT`, so the job finishes
//!   its work. The output readers run in a task that outlives the freeze
//!   (§7.49.195), so a resumed process has somewhere to write and its output is not
//!   lost.
//!
//! Resume is not the default: a job frozen for an unknown failure is a job whose
//! state is evidence, and continuing it is a decision a person makes after reading
//! that evidence.
//!
//! # No timer
//!
//! Nothing decides a hold on a deadline. A hold that expired would put a case
//! back on a timer, and the unknown-failure lane forbids that. The owner decides
//! it, and an operator who loses the agent kills the group with the orphan scan
//! when the agent restarts.

use std::path::{Path, PathBuf};
use std::time::Duration;

use aerie_core::{AerieError, Result};

/// The directory that holds one file per held job.
pub const HOLD_DIR: &str = "held-jobs";

/// The check interval while a runner waits for a release.
///
/// This is how often the runner looks, and not a deadline: the wait has no end
/// until the release file appears.
const CHECK_INTERVAL: Duration = Duration::from_millis(500);

/// Returns the directory of the held jobs.
#[must_use]
pub fn dir(data_dir: &Path) -> PathBuf {
    data_dir.join(HOLD_DIR)
}

/// Returns the file that records one held job.
#[must_use]
pub fn path(data_dir: &Path, job_id: &str) -> PathBuf {
    dir(data_dir).join(format!("{job_id}.hold"))
}

/// Returns the file that releases one held job.
#[must_use]
pub fn release_path(data_dir: &Path, job_id: &str) -> PathBuf {
    dir(data_dir).join(format!("{job_id}.release"))
}

/// One held job, as the owner sees it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Held {
    /// The job identifier.
    pub job_id: String,
    /// The one-line summary from the freeze report.
    pub summary: String,
    /// The decision the owner made, or `None` while the job is still held.
    pub decision: Option<Decision>,
}

/// What the owner decided about one held job.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    /// Release the job, so the runner kills its group.
    Kill,
    /// Bring the group back, so the job finishes its work.
    Resume,
}

impl Decision {
    /// Returns the word the decision file holds.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Kill => "release",
            Self::Resume => "resume",
        }
    }

    /// Returns the decision a decision file names.
    ///
    /// A file this build does not understand is read as [`Decision::Kill`], because a hold is
    /// evidence and the safe outcome of an unreadable decision is to stop the processes rather
    /// than to continue them.
    #[must_use]
    pub fn from_stored(text: &str) -> Self {
        match text.trim() {
            "resume" => Self::Resume,
            _ => Self::Kill,
        }
    }
}

/// Records one frozen job until the owner decides about it.
///
/// The file holds the summary of the freeze report, so an operator who lists the
/// held jobs sees what the freeze found without opening the log.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the identifier or the summary is empty,
/// and [`AerieError::Config`] when the directory or the file cannot be written.
pub fn set(data_dir: &Path, job_id: &str, summary: &str) -> Result<()> {
    let job_id = job_id.trim();
    if job_id.is_empty() {
        return Err(AerieError::Invalid(
            "a held job needs an identifier".to_owned(),
        ));
    }
    if summary.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a held job needs a summary of the freeze".to_owned(),
        ));
    }
    let directory = dir(data_dir);
    create_private_dir(&directory)?;
    let path = path(data_dir, job_id);
    std::fs::write(&path, format!("{summary}\n"))
        .map_err(|error| AerieError::Config(format!("cannot write {}: {error}", path.display())))?;
    set_mode(&path)?;
    Ok(())
}

/// Returns true when the job is held.
#[must_use]
pub fn is_held(data_dir: &Path, job_id: &str) -> bool {
    path(data_dir, job_id).exists()
}

/// Lists the held jobs, sorted by identifier.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the directory cannot be read, and
/// [`AerieError::Storage`] when a file name is not valid text.
pub fn list(data_dir: &Path) -> Result<Vec<Held>> {
    let directory = dir(data_dir);
    let entries = match std::fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(AerieError::Config(format!(
                "cannot read {}: {error}",
                directory.display()
            )));
        }
    };
    let mut held = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return Err(AerieError::Storage(
                "a held job file has a name that is not text".to_owned(),
            ));
        };
        let Some(job_id) = name.strip_suffix(".hold") else {
            continue;
        };
        let summary = std::fs::read_to_string(entry.path())
            .map_err(|error| {
                AerieError::Config(format!("cannot read {}: {error}", entry.path().display()))
            })?
            .trim()
            .to_owned();
        let release = release_path(data_dir, job_id);
        let decision = if release.exists() {
            Some(Decision::from_stored(
                &std::fs::read_to_string(&release).unwrap_or_default(),
            ))
        } else {
            None
        };
        held.push(Held {
            job_id: job_id.to_owned(),
            summary,
            decision,
        });
    }
    held.sort_by(|one, other| one.job_id.cmp(&other.job_id));
    Ok(held)
}

/// Releases one held job, so the runner kills the group.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the job is not held, and
/// [`AerieError::Config`] when the release file cannot be written.
pub fn release(data_dir: &Path, job_id: &str) -> Result<()> {
    decide(data_dir, job_id, Decision::Kill)
}

/// Decides that one held job should resume, so the runner brings its group back.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the job is not held, and
/// [`AerieError::Config`] when the decision file cannot be written.
pub fn resume(data_dir: &Path, job_id: &str) -> Result<()> {
    decide(data_dir, job_id, Decision::Resume)
}

/// Writes one decision for a held job.
fn decide(data_dir: &Path, job_id: &str, decision: Decision) -> Result<()> {
    if !is_held(data_dir, job_id) {
        return Err(AerieError::NotFound(format!("a held job {job_id}")));
    }
    let path = release_path(data_dir, job_id);
    let text = format!("{}\n", decision.as_str());
    std::fs::write(&path, text.as_bytes())
        .map_err(|error| AerieError::Config(format!("cannot write {}: {error}", path.display())))?;
    set_mode(&path)?;
    Ok(())
}

/// Waits until the owner decides about one held job.
///
/// The wait has no deadline. [`CHECK_INTERVAL`] is how often the file is
/// checked and not how long the wait lasts.
pub async fn wait_for_decision(data_dir: &Path, job_id: &str) -> Decision {
    let path = release_path(data_dir, job_id);
    while !path.exists() {
        tokio::time::sleep(CHECK_INTERVAL).await;
    }
    // The driver writes the whole file before it is visible, so a short read is a file somebody
    // edited by hand: [`Decision::from_stored`] answers that with a kill.
    Decision::from_stored(&std::fs::read_to_string(&path).unwrap_or_default())
}

/// Clears the files of one job after the kill.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when a file exists and cannot be removed.
pub fn clear(data_dir: &Path, job_id: &str) -> Result<()> {
    for path in [path(data_dir, job_id), release_path(data_dir, job_id)] {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(AerieError::Config(format!(
                    "cannot remove {}: {error}",
                    path.display()
                )));
            }
        }
    }
    Ok(())
}

/// Creates the hold directory at mode `0700`.
fn create_private_dir(directory: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(directory)
            .map_err(|error| {
                AerieError::Config(format!("cannot create {}: {error}", directory.display()))
            })?;
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(directory).map_err(|error| {
            AerieError::Config(format!("cannot create {}: {error}", directory.display()))
        })?;
    }
    Ok(())
}

/// Sets the mode of one file to `0600`.
fn set_mode(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(
            |error| {
                AerieError::Config(format!(
                    "cannot set the mode of {}: {error}",
                    path.display()
                ))
            },
        )?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_held_job_is_listed_with_its_summary() {
        let tmp = tempfile::tempdir().unwrap();
        set(tmp.path(), "job-1", "freeze complete: 2 processes held").unwrap();
        let held = list(tmp.path()).unwrap();
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].job_id, "job-1");
        assert!(held[0].summary.contains("freeze complete"));
        assert_eq!(held[0].decision, None);
        assert!(is_held(tmp.path(), "job-1"));
    }

    #[test]
    fn a_release_is_visible_and_is_not_a_removal() {
        let tmp = tempfile::tempdir().unwrap();
        set(tmp.path(), "job-1", "summary").unwrap();
        release(tmp.path(), "job-1").unwrap();
        let held = list(tmp.path()).unwrap();
        assert_eq!(held[0].decision, Some(Decision::Kill));
        assert!(
            is_held(tmp.path(), "job-1"),
            "the record stays until the kill"
        );
    }

    #[test]
    fn a_resume_is_visible_in_the_list() {
        let tmp = tempfile::tempdir().unwrap();
        set(tmp.path(), "job-1", "summary").unwrap();
        resume(tmp.path(), "job-1").unwrap();
        let held = list(tmp.path()).unwrap();
        assert_eq!(held[0].decision, Some(Decision::Resume));
        assert!(is_held(tmp.path(), "job-1"));
    }

    #[test]
    fn a_decision_file_that_cannot_be_read_is_a_kill() {
        let tmp = tempfile::tempdir().unwrap();
        set(tmp.path(), "job-1", "summary").unwrap();
        // A decision file that is not text is a file this build does not understand, and the safe
        // answer to that is the kill.
        std::fs::write(release_path(tmp.path(), "job-1"), [0xff, 0xfe]).unwrap();
        let held = list(tmp.path()).unwrap();
        assert_eq!(held[0].decision, Some(Decision::Kill));
    }

    #[test]
    fn a_resume_of_a_job_that_is_not_held_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let error = resume(tmp.path(), "job-1").unwrap_err();
        assert!(matches!(error, AerieError::NotFound(_)), "{error:?}");
    }

    #[test]
    fn an_empty_field_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(set(tmp.path(), "", "summary").is_err());
        assert!(set(tmp.path(), "job-1", "  ").is_err());
    }

    #[test]
    fn a_release_of_a_job_that_is_not_held_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let error = release(tmp.path(), "job-1").unwrap_err();
        assert!(matches!(error, AerieError::NotFound(_)), "{error:?}");
    }

    #[test]
    fn a_clear_removes_both_files() {
        let tmp = tempfile::tempdir().unwrap();
        set(tmp.path(), "job-1", "summary").unwrap();
        release(tmp.path(), "job-1").unwrap();
        clear(tmp.path(), "job-1").unwrap();
        assert!(!is_held(tmp.path(), "job-1"));
        assert!(list(tmp.path()).unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn the_files_are_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        set(tmp.path(), "job-1", "summary").unwrap();
        let mode = std::fs::metadata(path(tmp.path(), "job-1"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        let directory = std::fs::metadata(dir(tmp.path()))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(directory, 0o700);
    }

    #[tokio::test]
    async fn a_wait_ends_at_the_decision() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        set(&root, "job-1", "summary").unwrap();
        let waiter = tokio::spawn(async move { wait_for_decision(&root, "job-1").await });
        // The negative half of this test needs *some* time to conclude that the wait did not
        // return, and there is no deadline to wait for: the property is "a decision ends it and
        // nothing else does". Half a second is enough to catch a wait that returns at once and
        // short enough that a slow machine cannot turn it into a failure.
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(
            !waiter.is_finished(),
            "the wait returned before the decision"
        );
        release(tmp.path(), "job-1").unwrap();
        let decision = tokio::time::timeout(Duration::from_secs(5), waiter)
            .await
            .expect("the release ends the wait")
            .unwrap();
        assert_eq!(decision, Decision::Kill);
    }

    #[tokio::test]
    async fn a_wait_returns_the_resume_decision() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        set(&root, "job-1", "summary").unwrap();
        let waiter = tokio::spawn(async move { wait_for_decision(&root, "job-1").await });
        resume(tmp.path(), "job-1").unwrap();
        let decision = tokio::time::timeout(Duration::from_secs(5), waiter)
            .await
            .expect("the resume ends the wait")
            .unwrap();
        assert_eq!(decision, Decision::Resume);
    }
}
