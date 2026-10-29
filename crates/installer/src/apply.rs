//! Running a plan.
//!
//! `--apply` runs the same list that `--dry-run` prints. A command that fails
//! stops the install, because a later step would build on a broken one. A
//! `Manual` action is printed and skipped: the installer cannot log in to
//! Tailscale for the operator, and it must not pretend that it did.
//!
//! The password never travels on a command line. It arrives on standard input
//! through a pipe, from a file that only the operator can read, or from the
//! installer's own standard input.

use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use aerie_core::{AerieError, Result};

use crate::plan::{Action, Plan, Stdin};

/// What the operator supplied, and where the tools are.
#[derive(Clone, Debug)]
pub struct Input {
    /// The password for the owner, or `None` when no step needs it.
    pub password: Option<String>,
    /// The one-time enrolment token, or `None` when no step needs it.
    pub token: Option<String>,
    /// The path to the hub binary.
    pub hub_binary: PathBuf,
    /// The path to the agent binary.
    pub agent_binary: PathBuf,
}

/// The number of actions that ran, and the number that a person must do.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Summary {
    /// Actions that changed the host.
    pub changed: usize,
    /// Actions for a person.
    pub manual: usize,
}

/// Runs a plan.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when a step needs a password that the
/// operator did not supply, and [`AerieError::Internal`] when a command fails.
pub fn run(plan: &Plan, input: &Input, out: &mut impl Write) -> Result<Summary> {
    let mut summary = Summary::default();
    for (index, step) in plan.steps.iter().enumerate() {
        writeln!(out, "{}. {}", index + 1, step.step.title()).map_err(write_error)?;
        for action in &step.actions {
            match action {
                Action::MakeDir { path, mode } => {
                    make_dir(path, *mode)?;
                    writeln!(out, "   created {path} with mode {mode:o}").map_err(write_error)?;
                    summary.changed += 1;
                }
                Action::Manual { note } => {
                    writeln!(out, "   you: {note}").map_err(write_error)?;
                    summary.manual += 1;
                }
                Action::WriteFile {
                    path,
                    mode,
                    contents,
                    owner,
                } => {
                    write_file(path, *mode, contents)?;
                    set_owner(path, owner.as_deref())?;
                    match owner {
                        Some(owner) => {
                            writeln!(out, "   wrote {path} with mode {mode:o} and owner {owner}")
                        }
                        None => writeln!(out, "   wrote {path} with mode {mode:o}"),
                    }
                    .map_err(write_error)?;
                    summary.changed += 1;
                }
                Action::RemoveFile { path } => {
                    if remove_file(path)? {
                        writeln!(out, "   removed {path}").map_err(write_error)?;
                        summary.changed += 1;
                    } else {
                        writeln!(out, "   {path} was already absent").map_err(write_error)?;
                    }
                }
                Action::RemoveDir { path } => {
                    if remove_dir(path)? {
                        writeln!(out, "   removed {path} and everything under it")
                            .map_err(write_error)?;
                        summary.changed += 1;
                    } else {
                        writeln!(out, "   {path} was already absent").map_err(write_error)?;
                    }
                }
                Action::Run {
                    program,
                    args,
                    stdin,
                } => {
                    spawn(program, args, *stdin, input)?;
                    summary.changed += 1;
                }
            }
        }
        out.flush().map_err(write_error)?;
    }
    Ok(summary)
}

/// Returns the password, or refuses when a step needs one and there is none.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when a command that reads the password is in
/// the plan and the operator gave none.
pub fn require_password(plan: &Plan, password: Option<&str>) -> Result<Option<String>> {
    match (plan.needs_password(), password) {
        (false, _) => Ok(None),
        (true, Some(password)) if !password.is_empty() => Ok(Some(password.to_owned())),
        (true, _) => Err(AerieError::Config(
            "a step reads the owner password and none was supplied; pass --password-file <path>, or pipe the password on standard input"
                .to_owned(),
        )),
    }
}

/// Returns the token, or refuses when a step needs one and there is none.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when a command that reads the enrolment token
/// is in the plan and the operator gave none.
pub fn require_token(plan: &Plan, token: Option<&str>) -> Result<Option<String>> {
    match (plan.needs_token(), token) {
        (false, _) => Ok(None),
        (true, Some(token)) if !token.is_empty() => Ok(Some(token.to_owned())),
        (true, _) => Err(AerieError::Config(
            "a step reads an enrolment token and none was supplied; pass --token-file <path>, or pipe the token on standard input"
                .to_owned(),
        )),
    }
}

/// Reads the password from a file that only the operator can read.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the file is missing, unreadable, or
/// readable by another user.
pub fn password_from_file(path: &std::path::Path) -> Result<String> {
    let _meta = std::fs::metadata(path)
        .map_err(|e| AerieError::Config(format!("read {}: {e}", path.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = _meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(AerieError::Config(format!(
                "{} has mode {mode:o}; a password file must not be readable by another user",
                path.display()
            )));
        }
    }
    let text = std::fs::read_to_string(path)
        .map_err(|e| AerieError::Config(format!("read {}: {e}", path.display())))?;
    Ok(text.trim_end_matches(['\n', '\r']).to_owned())
}

/// Reads the password from the installer's standard input.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when standard input is a terminal, because a
/// password typed at a terminal echoes and stays in the scrollback, and when
/// the read fails.
pub fn password_from_stdin() -> Result<String> {
    secret_from_stdin("owner password", "--password-file")
}

/// Reads the enrolment token from a file that only the operator can read.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the file is missing, unreadable, or
/// readable by another user.
pub fn token_from_file(path: &std::path::Path) -> Result<String> {
    password_from_file(path)
}

/// Reads the enrolment token from the installer's standard input.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when standard input is a terminal, because a
/// token typed at a terminal stays in the scrollback, and when the read fails.
pub fn token_from_stdin() -> Result<String> {
    secret_from_stdin("enrolment token", "--token-file")
}

fn secret_from_stdin(what: &str, file_flag: &str) -> Result<String> {
    let stdin = std::io::stdin();
    if stdin.is_terminal() {
        return Err(AerieError::Config(format!(
            "the {what} is not read from a terminal; pass {file_flag} <path>, or pipe it on standard input"
        )));
    }
    let mut text = String::new();
    std::io::Read::read_to_string(&mut stdin.lock(), &mut text)
        .map_err(|e| AerieError::Config(format!("read standard input: {e}")))?;
    Ok(text.trim_end_matches(['\n', '\r']).to_owned())
}

fn spawn(program: &str, args: &[String], stdin: Stdin, input: &Input) -> Result<()> {
    let binary = match program {
        "aerie-hub" => input.hub_binary.clone(),
        "aerie-agent" => input.agent_binary.clone(),
        other => PathBuf::from(other),
    };
    let mut command = Command::new(&binary);
    command.args(args);
    command.stdout(Stdio::inherit());
    command.stderr(Stdio::inherit());
    command.stdin(match stdin {
        Stdin::Empty => Stdio::null(),
        Stdin::Password | Stdin::Token => Stdio::piped(),
    });
    let mut child = command
        .spawn()
        .map_err(|e| AerieError::Internal(format!("start {}: {e}", binary.display())))?;
    let secret = match stdin {
        Stdin::Empty => None,
        Stdin::Password => Some(("password", input.password.as_deref())),
        Stdin::Token => Some(("token", input.token.as_deref())),
    };
    if let Some((what, value)) = secret {
        let value = value.ok_or_else(|| {
            AerieError::Config(format!("a command reads the {what} and none was supplied"))
        })?;
        let mut pipe = child
            .stdin
            .take()
            .ok_or_else(|| AerieError::Internal("the child holds no standard input".to_owned()))?;
        pipe.write_all(value.as_bytes())
            .and_then(|()| pipe.write_all(b"\n"))
            .map_err(|e| AerieError::Internal(format!("write the {what}: {e}")))?;
        drop(pipe);
    }
    let status = child
        .wait()
        .map_err(|e| AerieError::Internal(format!("wait for {}: {e}", binary.display())))?;
    if !status.success() {
        let code = status.code().unwrap_or(1);
        return Err(AerieError::Internal(format!(
            "`{} {}` exited {code}",
            binary.display(),
            args.join(" ")
        )));
    }
    Ok(())
}

#[cfg(unix)]
fn make_dir(path: &str, mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(path)
        .map_err(|e| AerieError::Internal(format!("create {path}: {e}")))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .map_err(|e| AerieError::Internal(format!("set the mode of {path}: {e}")))
}

#[cfg(not(unix))]
fn make_dir(path: &str, _mode: u32) -> Result<()> {
    std::fs::create_dir_all(path).map_err(|e| AerieError::Internal(format!("create {path}: {e}")))
}

/// Writes a file and sets its mode, so a second run does not widen it.
#[cfg(unix)]
fn write_file(path: &str, mode: u32, contents: &str) -> Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(mode)
        .open(path)
        .map_err(|e| AerieError::Internal(format!("create {path}: {e}")))?;
    file.write_all(contents.as_bytes())
        .map_err(|e| AerieError::Internal(format!("write {path}: {e}")))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .map_err(|e| AerieError::Internal(format!("set the mode of {path}: {e}")))
}

#[cfg(not(unix))]
fn write_file(path: &str, _mode: u32, contents: &str) -> Result<()> {
    std::fs::write(path, contents).map_err(|e| AerieError::Internal(format!("write {path}: {e}")))
}

/// Gives a file to the service user and its group.
#[cfg(unix)]
fn set_owner(path: &str, owner: Option<&str>) -> Result<()> {
    let Some(owner) = owner else {
        return Ok(());
    };
    let status = Command::new("chown")
        .arg(format!("{owner}:{owner}"))
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .map_err(|e| AerieError::Internal(format!("start chown: {e}")))?;
    if !status.success() {
        let code = status.code().unwrap_or(1);
        return Err(AerieError::Internal(format!(
            "`chown {owner}:{owner} {path}` exited {code}"
        )));
    }
    Ok(())
}

#[cfg(not(unix))]
fn set_owner(_path: &str, _owner: Option<&str>) -> Result<()> {
    Ok(())
}

/// Removes a file. Returns true when this call removed it.
fn remove_file(path: &str) -> Result<bool> {
    check_removal_path(path)?;
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(AerieError::Internal(format!("remove {path}: {e}"))),
    }
}

/// Removes a directory tree. Returns true when this call removed it.
fn remove_dir(path: &str) -> Result<bool> {
    check_removal_path(path)?;
    if !std::path::Path::new(path).is_dir() {
        return Ok(false);
    }
    std::fs::remove_dir_all(path)
        .map_err(|e| AerieError::Internal(format!("remove {path}: {e}")))?;
    Ok(true)
}

/// Refuses a removal that would take the top of the machine.
fn check_removal_path(path: &str) -> Result<()> {
    if path.trim().is_empty() || path.trim() == "/" {
        return Err(AerieError::Config(
            "refusing to remove an empty path or the root directory".to_owned(),
        ));
    }
    Ok(())
}

fn write_error(error: std::io::Error) -> AerieError {
    AerieError::Internal(format!("write the progress: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::{PlannedStep, Step};

    fn plan_with(actions: Vec<Action>) -> Plan {
        Plan {
            steps: vec![PlannedStep {
                step: Step::Store,
                actions,
            }],
            base_url: None,
        }
    }

    fn input() -> Input {
        Input {
            password: Some("correct horse".to_owned()),
            token: Some("token-value".to_owned()),
            hub_binary: PathBuf::from("/bin/true"),
            agent_binary: PathBuf::from("/bin/true"),
        }
    }

    // The fixture runs `/bin/sh` with a shell one-liner, which is a Unix path in a
    // test about standard input; the answer itself is platform-neutral.
    #[cfg(unix)]
    #[test]
    fn a_token_reaches_the_child_on_standard_input() {
        let plan = plan_with(vec![Action::Run {
            program: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "cat > /dev/null".to_owned()],
            stdin: Stdin::Token,
        }]);
        let mut out = Vec::new();
        let summary = run(&plan, &input(), &mut out).unwrap();
        assert_eq!(summary.changed, 1);
        assert!(require_token(&plan, None).is_err());
        assert!(require_token(&plan, Some("token-value")).is_ok());
    }

    #[test]
    fn a_written_config_has_mode_0600() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent.json");
        let plan = plan_with(vec![Action::WriteFile {
            path: path.display().to_string(),
            mode: 0o600,
            contents: "{}".to_owned(),
            owner: None,
        }]);
        let mut out = Vec::new();
        run(&plan, &input(), &mut out).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn a_removed_directory_is_gone_and_a_second_run_is_quiet() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("data");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("aerie.db"), b"").unwrap();
        let plan = plan_with(vec![Action::RemoveDir {
            path: target.display().to_string(),
        }]);
        let mut out = Vec::new();
        let summary = run(&plan, &input(), &mut out).unwrap();
        assert_eq!(summary.changed, 1);
        assert!(!target.exists());
        let summary = run(&plan, &input(), &mut out).unwrap();
        assert_eq!(summary.changed, 0);
    }

    #[test]
    fn a_removal_of_the_root_is_refused() {
        let plan = plan_with(vec![Action::RemoveDir {
            path: "/".to_owned(),
        }]);
        let mut out = Vec::new();
        assert!(run(&plan, &input(), &mut out).is_err());
    }

    // The fixture runs `/bin/sh` with a shell one-liner, which is a Unix path in a
    // test about standard input; the answer itself is platform-neutral.
    #[cfg(unix)]
    #[test]
    fn a_password_reaches_the_child_on_standard_input() {
        let plan = plan_with(vec![Action::Run {
            program: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "cat > /dev/null".to_owned()],
            stdin: Stdin::Password,
        }]);
        let mut out = Vec::new();
        let summary = run(&plan, &input(), &mut out).unwrap();
        assert_eq!(summary.changed, 1);
    }

    #[test]
    fn a_failing_command_stops_the_install() {
        let plan = plan_with(vec![
            Action::Run {
                program: "/bin/false".to_owned(),
                args: Vec::new(),
                stdin: Stdin::Empty,
            },
            Action::Manual {
                note: "never reached".to_owned(),
            },
        ]);
        let mut out = Vec::new();
        let error = run(&plan, &input(), &mut out).unwrap_err();
        assert!(error.message().contains("/bin/false"));
    }

    #[test]
    fn a_manual_action_is_printed_and_not_a_change() {
        let plan = plan_with(vec![Action::Manual {
            note: "log in to Tailscale".to_owned(),
        }]);
        let mut out = Vec::new();
        let summary = run(&plan, &input(), &mut out).unwrap();
        assert_eq!(summary.manual, 1);
        assert_eq!(summary.changed, 0);
        assert!(String::from_utf8_lossy(&out).contains("log in to Tailscale"));
    }

    #[test]
    fn a_step_that_reads_the_password_refuses_when_there_is_none() {
        let plan = plan_with(vec![Action::Run {
            program: "aerie-hub".to_owned(),
            args: vec!["store".to_owned(), "init".to_owned()],
            stdin: Stdin::Password,
        }]);
        assert!(require_password(&plan, None).is_err());
        assert!(require_password(&plan, Some("x")).is_ok());
    }

    #[test]
    fn a_world_readable_password_file_is_refused() {
        let dir = std::env::temp_dir().join(format!("aerie-apply-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("password");
        std::fs::write(&path, "secret\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
            assert!(password_from_file(&path).is_err());
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        assert_eq!(password_from_file(&path).unwrap(), "secret");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
