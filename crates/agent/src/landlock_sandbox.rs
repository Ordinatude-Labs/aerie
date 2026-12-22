//! Landlock enforcement for a job on Linux.
//!
//! Landlock is a Linux security module. A process builds a ruleset, applies the
//! ruleset to itself, and then the kernel refuses the access that the ruleset
//! does not allow. The restriction cannot be dropped, so the ruleset must apply
//! in the process that becomes the job. The agent therefore runs this binary
//! again as `sandbox-exec`, applies the ruleset, and then replaces itself with
//! the job through `exec`.
//!
//! When the caller asks for it, `sandbox-exec` also installs the seccomp filter
//! from [`crate::seccomp`] after the ruleset and before the `exec`, so one
//! process holds both controls.
//!
//! The module holds no `unsafe` code. The `landlock` crate wraps the system
//! calls, and `CommandExt::exec` is a safe function.
//!
//! The ruleset allows:
//!
//! - read and execute under each read path;
//! - read and write under each write path;
//! - read and execute of the paths that a program needs to start, such as
//!   `/usr` and `/lib`;
//! - read and write of `/dev`, because a program writes to `/dev/null`.
//!
//! Every other path is denied. A path that the caller names and that does not
//! exist refuses the ruleset, so the job does not run.

#[cfg(target_os = "linux")]
use std::collections::BTreeMap;
use std::fmt;
#[cfg(target_os = "linux")]
use std::path::Path;
use std::path::PathBuf;

#[cfg(target_os = "linux")]
use landlock::{
    ABI, Access, AccessFs, BitFlags, PathBeneath, PathFd, Ruleset, RulesetAttr, RulesetCreatedAttr,
    RulesetStatus,
};

/// The exit code that the sandbox returns when it cannot apply a ruleset.
///
/// The value is distinct from the value that the limit script returns, so the
/// runner can tell a sandbox failure from a job failure. The job does not run
/// when this value is returned.
pub const EXIT_RULESET_FAILED: u8 = 126;

/// The Landlock ABI that this build asks for.
///
/// The crate trims a right that the kernel does not support, so this value is a
/// request and not a requirement.
#[cfg(target_os = "linux")]
const REQUESTED_ABI: ABI = ABI::V9;

/// The paths that a program needs to start and to load a shared library.
///
/// A path that is absent on this host is skipped, because a distribution does
/// not have all of them.
#[cfg(target_os = "linux")]
const RUNTIME_READ: &[&str] = &[
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib32",
    "/lib64",
    "/etc/ld.so.cache",
];

/// The paths that a program may read and write to do its work.
///
/// A job writes to `/dev/null` often, and a ruleset that denies it breaks an
/// ordinary command.
#[cfg(target_os = "linux")]
const RUNTIME_WRITE: &[&str] = &["/dev"];

/// Why `sandbox-exec` did not run the job.
#[derive(Debug)]
pub enum SandboxError {
    /// The ruleset could not be built or applied. The job did not run.
    Ruleset(String),
    /// The seccomp filter could not be installed. The job did not run.
    Seccomp(String),
    /// The ruleset is applied, but the job could not be started.
    Exec(std::io::Error),
}

impl fmt::Display for SandboxError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ruleset(message) => {
                write!(formatter, "cannot apply the Landlock ruleset: {message}")
            }
            Self::Seccomp(message) => write!(formatter, "{message}"),
            Self::Exec(error) => write!(formatter, "cannot start the job: {error}"),
        }
    }
}

impl std::error::Error for SandboxError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Ruleset(_) | Self::Seccomp(_) => None,
            Self::Exec(error) => Some(error),
        }
    }
}

/// Returns true when this kernel can apply a Landlock ruleset.
///
/// The probe builds a ruleset and creates it, which is the system call that a
/// job needs. A kernel without Landlock returns an error, so the probe returns
/// false. The probe changes nothing in this process.
#[cfg(target_os = "linux")]
#[must_use]
pub fn available() -> bool {
    Ruleset::default()
        .handle_access(AccessFs::from_all(REQUESTED_ABI))
        .and_then(|ruleset| ruleset.create())
        .is_ok()
}

/// Returns false, because Landlock is a Linux feature.
#[cfg(not(target_os = "linux"))]
#[must_use]
pub fn available() -> bool {
    false
}

/// Applies the ruleset, then the seccomp filter when it is requested, and then
/// replaces this process with the job.
///
/// The function returns only when the job does not start.
///
/// # Errors
///
/// Returns [`SandboxError::Ruleset`] when the kernel cannot apply the ruleset,
/// when a requested path does not exist, or when the kernel does not enforce
/// the ruleset. Returns [`SandboxError::Seccomp`] when `seccomp` is true and
/// the filter does not install. The caller must not run the job in either case.
/// Returns [`SandboxError::Exec`] when the controls are applied but the job
/// cannot start.
#[cfg(target_os = "linux")]
pub fn run(
    read: &[PathBuf],
    write: &[PathBuf],
    seccomp: bool,
    argv: &[String],
) -> Result<(), SandboxError> {
    let Some((program, args)) = argv.split_first() else {
        return Err(SandboxError::Exec(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "the job has no command",
        )));
    };
    apply(read, write)?;
    if seccomp {
        crate::seccomp::apply().map_err(|error| SandboxError::Seccomp(error.to_string()))?;
    }
    use std::os::unix::process::CommandExt as _;
    Err(SandboxError::Exec(
        std::process::Command::new(program).args(args).exec(),
    ))
}

/// Returns the error that a platform without Landlock reports.
#[cfg(not(target_os = "linux"))]
pub fn run(
    _read: &[PathBuf],
    _write: &[PathBuf],
    _seccomp: bool,
    _argv: &[String],
) -> Result<(), SandboxError> {
    Err(SandboxError::Ruleset(
        "Landlock is a Linux feature, so this platform cannot apply a ruleset".to_owned(),
    ))
}

/// Builds the ruleset, adds a rule for each path, and applies it to this
/// process.
#[cfg(target_os = "linux")]
fn apply(read: &[PathBuf], write: &[PathBuf]) -> Result<(), SandboxError> {
    let read_access = AccessFs::from_read(REQUESTED_ABI);
    let write_access = AccessFs::from_write(REQUESTED_ABI);
    let mut wanted: BTreeMap<PathBuf, BitFlags<AccessFs>> = BTreeMap::new();
    for path in RUNTIME_READ {
        if Path::new(path).exists() {
            insert(&mut wanted, Path::new(path), read_access);
        }
    }
    for path in RUNTIME_WRITE {
        if Path::new(path).exists() {
            // A program often opens `/dev/null` for read and write.
            insert(
                &mut wanted,
                Path::new(path),
                AccessFs::from_all(REQUESTED_ABI),
            );
        }
    }
    // A requested path is inserted even when it is absent, so that the rule
    // build reports the path instead of silently dropping it.
    for path in read {
        insert(&mut wanted, path, read_access);
    }
    for path in write {
        insert(&mut wanted, path, write_access);
    }

    let mut ruleset = Ruleset::default()
        .handle_access(AccessFs::from_all(REQUESTED_ABI))
        .map_err(|error| SandboxError::Ruleset(format!("request the access rights: {error}")))?
        .create()
        .map_err(|error| SandboxError::Ruleset(format!("create the ruleset: {error}")))?;
    for (path, access) in wanted {
        let descriptor = PathFd::new(&path).map_err(|error| {
            SandboxError::Ruleset(format!(
                "open `{}` for the ruleset: {error}",
                path.display()
            ))
        })?;
        ruleset = ruleset
            .add_rule(PathBeneath::new(descriptor, file_access(&path, access)))
            .map_err(|error| {
                SandboxError::Ruleset(format!("add `{}` to the ruleset: {error}", path.display()))
            })?;
    }
    let status = ruleset
        .restrict_self()
        .map_err(|error| SandboxError::Ruleset(format!("apply the ruleset: {error}")))?;
    if status.ruleset == RulesetStatus::NotEnforced {
        return Err(SandboxError::Ruleset(
            "the kernel did not enforce the ruleset".to_owned(),
        ));
    }
    Ok(())
}

/// Adds the access of one path to the rules that the ruleset will hold.
#[cfg(target_os = "linux")]
fn insert(
    wanted: &mut BTreeMap<PathBuf, BitFlags<AccessFs>>,
    path: &Path,
    access: BitFlags<AccessFs>,
) {
    *wanted.entry(path.to_path_buf()).or_default() |= access;
}

/// Returns the access that the kernel accepts for one path.
///
/// A file accepts the file rights only, so the directory rights are removed
/// before the rule is added.
#[cfg(target_os = "linux")]
fn file_access(path: &Path, access: BitFlags<AccessFs>) -> BitFlags<AccessFs> {
    if path.metadata().is_ok_and(|metadata| metadata.is_file()) {
        access & AccessFs::from_file(REQUESTED_ABI)
    } else {
        access
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The name of the helper test, as the test harness reports it.
    const HELPER: &str = "landlock_sandbox::tests::sandbox_exec_helper";

    /// The facts that the helper test reads from the environment.
    #[derive(serde::Deserialize, serde::Serialize)]
    struct Spec {
        read: Vec<PathBuf>,
        write: Vec<PathBuf>,
        #[serde(default)]
        seccomp: bool,
        argv: Vec<String>,
    }

    /// Runs the sandbox in a child, so the test process keeps its own domain.
    ///
    /// The child applies the ruleset and replaces itself with the job. Its exit
    /// code is the exit code of the job, or [`EXIT_RULESET_FAILED`].
    fn sandboxed(spec: &Spec) -> std::process::Output {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                HELPER,
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("AERIE_SANDBOX_SPEC", serde_json::to_string(spec).unwrap())
            .output()
            .unwrap()
    }

    /// Applies the ruleset in a child, so the tests can call `exec`.
    #[test]
    #[ignore = "helper for the sandbox tests; it replaces its process with the job"]
    fn sandbox_exec_helper() {
        let Ok(text) = std::env::var("AERIE_SANDBOX_SPEC") else {
            return;
        };
        let spec: Spec = serde_json::from_str(&text).unwrap();
        match run(&spec.read, &spec.write, spec.seccomp, &spec.argv) {
            Ok(()) => {}
            Err(SandboxError::Ruleset(message)) => {
                eprintln!("{message}");
                std::process::exit(i32::from(EXIT_RULESET_FAILED));
            }
            Err(error) => {
                eprintln!("{error}");
                std::process::exit(1);
            }
        }
    }

    fn skip_without_landlock() -> bool {
        if available() {
            return false;
        }
        eprintln!("skipped: this kernel does not support Landlock");
        true
    }

    #[test]
    fn available_returns_a_bool() {
        // The probe must answer without a panic on any kernel.
        let _: bool = available();
    }

    #[test]
    fn a_job_reads_a_file_inside_an_allowed_root() {
        if skip_without_landlock() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("note.txt");
        std::fs::write(&file, "hello\n").unwrap();
        let spec = Spec {
            read: vec![dir.path().to_path_buf()],
            write: vec![dir.path().to_path_buf()],
            seccomp: false,
            argv: vec!["cat".to_owned(), file.to_string_lossy().into_owned()],
        };
        let output = sandboxed(&spec);
        assert_eq!(
            output.status.code(),
            Some(0),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("hello\n"),
            "stdout: {}",
            String::from_utf8_lossy(&output.stdout)
        );
    }

    #[test]
    fn a_job_cannot_read_a_file_outside_the_allowed_roots() {
        if skip_without_landlock() {
            return;
        }
        // `/etc/shadow` is the strongest example, but only root reads it
        // without the sandbox. On a normal user, a world-readable file outside
        // the roots shows the same rule.
        let target = ["/etc/shadow", "/etc/hostname"]
            .into_iter()
            .find(|path| {
                std::process::Command::new("cat")
                    .arg(path)
                    .output()
                    .is_ok_and(|output| output.status.success())
            })
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let spec = Spec {
            read: vec![dir.path().to_path_buf()],
            write: vec![dir.path().to_path_buf()],
            seccomp: false,
            argv: vec!["cat".to_owned(), target.to_owned()],
        };
        let output = sandboxed(&spec);
        assert!(
            !output.status.success(),
            "the sandbox allowed a read of {target}"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("Permission denied"),
            "unexpected error for {target}: {stderr}"
        );
    }

    #[test]
    fn a_missing_path_refuses_the_ruleset() {
        if skip_without_landlock() {
            return;
        }
        let spec = Spec {
            read: vec![PathBuf::from("/nonexistent-aerie-sandbox-path")],
            write: Vec::new(),
            seccomp: false,
            argv: vec!["true".to_owned()],
        };
        let output = sandboxed(&spec);
        assert_eq!(
            output.status.code(),
            Some(i32::from(EXIT_RULESET_FAILED)),
            "the job must not run when the ruleset is refused"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("nonexistent-aerie-sandbox-path"),
            "the message must name the path: {stderr}"
        );
    }
}
