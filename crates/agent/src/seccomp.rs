//! Seccomp filtering for a job on Linux.
//!
//! Seccomp is a kernel feature. A process installs a BPF program, and the
//! kernel runs that program for each system call of the process and of its
//! children. This module installs a deny list. A deny list cannot stop a job
//! from starting, because a system call that the list does not name runs as
//! before. An allow list would break every job that needs one call that the
//! list forgot, and the failure would be hard to diagnose.
//!
//! The filter returns `EPERM` for each system call in [`DENIED`]. A job gets
//! `EPERM` and not a kill, because a program can report the failure and
//! continue, and the job output names the call.
//!
//! `clone3` is a special case. The C library starts a thread with `clone3` and
//! uses the older `clone` call only when the kernel reports that it does not
//! know `clone3`. A filter that returns `EPERM` for `clone3` therefore stops a
//! job from starting a thread. A second filter returns `ENOSYS` for `clone3`,
//! so the library falls back to `clone` and the job starts its threads as
//! before. `clone3` stays denied, because a call that reaches the kernel gets
//! `ENOSYS`.
//!
//! The filter applies in the process that becomes the job: after Landlock and
//! before `exec`. A filter that the kernel refuses stops the job with exit code
//! [`EXIT_FILTER_FAILED`], and the job does not run.
//!
//! The module holds no `unsafe` code. The `seccompiler` crate builds the BPF
//! program and installs it, and its API is safe.

use std::fmt;

#[cfg(target_os = "linux")]
use std::collections::BTreeMap;

#[cfg(target_os = "linux")]
use seccompiler::{BpfProgram, SeccompAction, SeccompFilter, SeccompRule, TargetArch};

/// The exit code that `sandbox-exec` returns when the filter does not install.
///
/// The value is distinct from [`crate::landlock_sandbox::EXIT_RULESET_FAILED`],
/// so the runner can tell a seccomp failure from a Landlock failure. The job
/// does not run when this value is returned.
pub const EXIT_FILTER_FAILED: u8 = 125;

/// Why the filter is not installed.
#[derive(Clone, Debug)]
pub enum SeccompError {
    /// The crate could not build a BPF program for this filter.
    Build(String),
    /// The kernel refused the BPF program.
    Install(String),
    /// This platform has no seccomp.
    // The platform selects the variant, so a Linux build does not construct it.
    #[allow(dead_code)]
    Unsupported,
}

impl fmt::Display for SeccompError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Build(reason) => write!(formatter, "cannot build the seccomp filter: {reason}"),
            Self::Install(reason) => {
                write!(formatter, "cannot install the seccomp filter: {reason}")
            }
            Self::Unsupported => write!(
                formatter,
                "seccomp is a Linux feature, so this platform cannot install a filter"
            ),
        }
    }
}

impl std::error::Error for SeccompError {}

/// The system calls that a job never needs.
///
/// Each call is denied with `EPERM`. Every entry has a `libc` constant for each
/// Linux architecture that the agent builds for, so the list skips no call.
///
/// `clone3` is not in this list. [`clone3_filter`] denies it with `ENOSYS`,
/// because a thread library must be able to fall back to `clone`.
#[cfg(target_os = "linux")]
const DENIED: &[libc::c_long] = &[
    // Read and write the memory of another process.
    libc::SYS_ptrace,
    libc::SYS_process_vm_readv,
    libc::SYS_process_vm_writev,
    // Change the mount table or the root.
    libc::SYS_mount,
    libc::SYS_umount2,
    libc::SYS_pivot_root,
    // Change the namespaces of this process.
    libc::SYS_unshare,
    libc::SYS_setns,
    // Load a program into the kernel or read kernel state.
    libc::SYS_bpf,
    libc::SYS_perf_event_open,
    libc::SYS_userfaultfd,
    // Change the kernel key ring.
    libc::SYS_keyctl,
    libc::SYS_add_key,
    libc::SYS_request_key,
    // Load, change, or remove a kernel module.
    libc::SYS_init_module,
    libc::SYS_finit_module,
    libc::SYS_delete_module,
    // Replace the kernel or stop the machine.
    libc::SYS_kexec_load,
    libc::SYS_kexec_file_load,
    libc::SYS_reboot,
    // Change swap or the process accounting file.
    libc::SYS_swapon,
    libc::SYS_swapoff,
    libc::SYS_acct,
    libc::SYS_quotactl,
    // Read or change the kernel log.
    libc::SYS_syslog,
];

/// Returns true when this kernel accepts a seccomp filter.
///
/// The probe installs a filter with no rule in a short-lived child, so the
/// agent process itself is unchanged. The answer is cached, because the kernel
/// of a running machine does not change its seccomp support.
#[cfg(target_os = "linux")]
#[must_use]
pub fn available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        let Ok(binary) = crate::sandbox::agent_binary() else {
            return false;
        };
        std::process::Command::new(binary)
            .args(["sandbox-exec", "--probe"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    })
}

/// Returns false, because seccomp is a Linux feature.
#[cfg(not(target_os = "linux"))]
#[must_use]
pub fn available() -> bool {
    false
}

/// Builds the deny filter and installs it in this process.
///
/// The caller must run this after Landlock and before `exec`, so the filter
/// covers the job and its children.
///
/// # Errors
///
/// Returns [`SeccompError::Build`] when the crate cannot build a program and
/// [`SeccompError::Install`] when the kernel refuses one. The caller must not
/// run the job in either case.
#[cfg(target_os = "linux")]
pub fn apply() -> Result<(), SeccompError> {
    install(&deny_filter()?)?;
    install(&clone3_filter()?)
}

/// Returns the error that a platform without seccomp reports.
#[cfg(not(target_os = "linux"))]
pub fn apply() -> Result<(), SeccompError> {
    Err(SeccompError::Unsupported)
}

/// Installs a filter with no rule in this process.
///
/// The function is the child side of [`available`]. It proves that the kernel
/// accepts a filter, and it does nothing else. A caller runs it in a
/// short-lived process, because a filter cannot be removed.
///
/// # Errors
///
/// Returns [`SeccompError::Build`] when the crate cannot build the program and
/// [`SeccompError::Install`] when the kernel refuses it.
#[cfg(target_os = "linux")]
pub fn probe() -> Result<(), SeccompError> {
    let filter = SeccompFilter::new(
        BTreeMap::new(),
        SeccompAction::Allow,
        SeccompAction::Errno(libc::EPERM as u32),
        arch()?,
    )
    .map_err(|error| SeccompError::Build(format!("create the probe filter: {error}")))?;
    install(&program(filter, "the probe filter")?)
}

/// Returns the error that a platform without seccomp reports.
#[cfg(not(target_os = "linux"))]
pub fn probe() -> Result<(), SeccompError> {
    Err(SeccompError::Unsupported)
}

/// Builds the filter that denies each call in [`DENIED`].
#[cfg(target_os = "linux")]
fn deny_filter() -> Result<BpfProgram, SeccompError> {
    let mut rules: BTreeMap<i64, Vec<SeccompRule>> = BTreeMap::new();
    for syscall in DENIED {
        rules.insert(number(*syscall), Vec::new());
    }
    build(
        rules,
        SeccompAction::Errno(libc::EPERM as u32),
        "the deny filter",
    )
}

/// Builds the filter that denies `clone3` with `ENOSYS`.
///
/// The kernel returns the action of the highest precedence from every filter
/// that it holds. Every call other than `clone3` matches this filter and takes
/// `Allow`, so the action of the deny filter still decides for that call.
#[cfg(target_os = "linux")]
fn clone3_filter() -> Result<BpfProgram, SeccompError> {
    let mut rules: BTreeMap<i64, Vec<SeccompRule>> = BTreeMap::new();
    rules.insert(number(libc::SYS_clone3), Vec::new());
    build(
        rules,
        SeccompAction::Errno(libc::ENOSYS as u32),
        "the clone3 filter",
    )
}

/// Builds a filter that allows every call and denies the calls in `rules`.
#[cfg(target_os = "linux")]
fn build(
    rules: BTreeMap<i64, Vec<SeccompRule>>,
    matched: SeccompAction,
    what: &str,
) -> Result<BpfProgram, SeccompError> {
    let filter = SeccompFilter::new(rules, SeccompAction::Allow, matched, arch()?)
        .map_err(|error| SeccompError::Build(format!("create {what}: {error}")))?;
    program(filter, what)
}

/// Converts a filter into a BPF program.
#[cfg(target_os = "linux")]
fn program(filter: SeccompFilter, what: &str) -> Result<BpfProgram, SeccompError> {
    BpfProgram::try_from(filter)
        .map_err(|error| SeccompError::Build(format!("compile {what}: {error}")))
}

/// Installs a compiled BPF program in this process.
#[cfg(target_os = "linux")]
fn install(program: &BpfProgram) -> Result<(), SeccompError> {
    seccompiler::apply_filter(program)
        .map_err(|error| SeccompError::Install(format!("the kernel refused it: {error}")))
}

/// Returns a system call number as the type that the filter takes.
///
/// The cast is necessary on a 32-bit target, where `libc::c_long` is 32 bits.
#[cfg(target_os = "linux")]
#[allow(clippy::unnecessary_cast)]
fn number(syscall: libc::c_long) -> i64 {
    syscall as i64
}

/// Returns the target architecture of this build.
#[cfg(target_os = "linux")]
fn arch() -> Result<TargetArch, SeccompError> {
    TargetArch::try_from(std::env::consts::ARCH).map_err(|error| {
        SeccompError::Build(format!("this architecture has no seccomp target: {error}"))
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    /// The name of the helper test, as the test harness reports it.
    const HELPER: &str = "seccomp::tests::blocked_seccomp_helper";

    /// Returns true when the test must stop because the kernel has no filter.
    fn skip_without_seccomp() -> bool {
        if available() {
            return false;
        }
        eprintln!("skipped: this kernel does not support a seccomp filter");
        true
    }

    /// Runs a command through the sandbox wrapper and returns its output.
    ///
    /// The wrapper applies Landlock and the filter, and then replaces itself
    /// with the command. The root is the only path that the command can read
    /// and write.
    fn sandboxed(root: &std::path::Path, argv: &[String]) -> std::process::Output {
        let root = root.to_string_lossy().into_owned();
        let (read, write) = crate::sandbox::job_paths(&[root]);
        let wrapped = crate::sandbox::landlock_launch(&read, &write, argv).unwrap();
        std::process::Command::new(&wrapped[0])
            .args(&wrapped[1..])
            .output()
            .unwrap()
    }

    #[test]
    fn available_returns_a_bool() {
        // The probe must answer without a panic on any kernel.
        let _: bool = available();
    }

    #[test]
    fn the_wrapper_requests_the_filter_when_the_kernel_takes_it() {
        let wrapped = crate::sandbox::landlock_launch(&[], &[], &["true".to_owned()]).unwrap();
        let requested = wrapped.iter().any(|part| part == "--seccomp");
        assert_eq!(requested, available());
    }

    #[test]
    fn the_filter_keeps_an_ordinary_command_working() {
        if skip_without_seccomp() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("note.txt");
        std::fs::write(&file, "hello\n").unwrap();
        let argv = vec!["cat".to_owned(), file.to_string_lossy().into_owned()];
        let output = sandboxed(dir.path(), &argv);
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
    fn the_filter_keeps_a_thread_start_working() {
        if skip_without_seccomp() {
            return;
        }
        // The C library starts a thread with `clone3` and falls back to `clone`
        // only when the kernel reports that it does not know `clone3`.
        let script = "import threading; thread = threading.Thread(target=print); thread.start(); thread.join()";
        let outside = std::process::Command::new("python3")
            .args(["-c", script])
            .output();
        let Ok(outside) = outside else {
            eprintln!("skipped: `python3` is not on this host");
            return;
        };
        if !outside.status.success() {
            eprintln!("skipped: `python3` cannot start a thread on this host");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let argv = vec!["python3".to_owned(), "-c".to_owned(), script.to_owned()];
        let output = sandboxed(dir.path(), &argv);
        assert_eq!(
            output.status.code(),
            Some(0),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn the_filter_denies_ptrace() {
        if skip_without_seccomp() {
            return;
        }
        // `strace` calls `ptrace` before it does anything else, so the failure
        // names the call that the filter denies.
        let tracer = ["strace", "-o", "/dev/null", "true"]
            .map(str::to_owned)
            .to_vec();
        let outside = std::process::Command::new(&tracer[0])
            .args(&tracer[1..])
            .output();
        let Ok(outside) = outside else {
            eprintln!("skipped: `strace` is not on this host");
            return;
        };
        if !outside.status.success() {
            eprintln!("skipped: `strace` cannot trace a command on this host");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let output = sandboxed(dir.path(), &tracer);
        assert!(
            !output.status.success(),
            "the filter allowed a `ptrace` call"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("ptrace"), "stderr: {stderr}");
        assert!(
            stderr.contains("Operation not permitted") || stderr.contains("Permission denied"),
            "the failure must be a permission denial: {stderr}"
        );
    }

    #[test]
    fn a_filter_the_kernel_refuses_exits_with_the_filter_code() {
        if skip_without_seccomp() {
            return;
        }
        // The child below denies the `seccomp` syscall in itself and then runs
        // `sandbox-exec`, so the kernel refuses the filter that the job needs.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_string_lossy().into_owned();
        let binary = crate::sandbox::agent_binary().unwrap();
        let argv: Vec<String> = [
            binary.to_string_lossy().into_owned(),
            "sandbox-exec".to_owned(),
            "--seccomp".to_owned(),
            "--read".to_owned(),
            root.clone(),
            "--write".to_owned(),
            root,
            "--".to_owned(),
            "true".to_owned(),
        ]
        .to_vec();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                HELPER,
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("AERIE_SECCOMP_SPEC", serde_json::to_string(&argv).unwrap())
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(i32::from(EXIT_FILTER_FAILED)),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stderr).contains("seccomp"),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn the_deny_list_names_each_call_once() {
        for (index, syscall) in DENIED.iter().enumerate() {
            assert!(
                !DENIED[..index].contains(syscall),
                "the deny list repeats {syscall}"
            );
        }
        assert!(!DENIED.is_empty());
    }

    /// Denies the `seccomp` syscall in this process and then runs a command.
    ///
    /// The outer filter makes the kernel refuse the filter that the command
    /// installs, which is the failure that the test needs.
    #[test]
    #[ignore = "helper for the seccomp tests; it replaces its process with the job"]
    fn blocked_seccomp_helper() {
        let Ok(text) = std::env::var("AERIE_SECCOMP_SPEC") else {
            return;
        };
        let argv: Vec<String> = serde_json::from_str(&text).unwrap();
        let mut rules: BTreeMap<i64, Vec<SeccompRule>> = BTreeMap::new();
        rules.insert(number(libc::SYS_seccomp), Vec::new());
        let filter = build(
            rules,
            SeccompAction::Errno(libc::EPERM as u32),
            "the blocking filter",
        )
        .unwrap();
        seccompiler::apply_filter(&filter).unwrap();
        use std::os::unix::process::CommandExt as _;
        let error = std::process::Command::new(&argv[0]).args(&argv[1..]).exec();
        eprintln!("cannot run the agent: {error}");
        std::process::exit(1);
    }
}
