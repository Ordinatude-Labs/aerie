//! Handing a secret to a child process without putting it in an argument list.
//!
//! The caller reads a secret, runs a program to exchange it for something — a
//! provider token, a signed URL — and the program needs the secret. Every obvious
//! channel is wrong: an argument is visible in `ps`, an environment variable is
//! visible in `/proc/<pid>/environ` and inherited by every grandchild, and a file
//! outlives the process.
//!
//! So the secret goes down a pipe whose descriptor the child inherits, and the
//! descriptor's number travels in `AERIE_SECRET_FD`. The descriptor is created
//! without `CLOEXEC`, which is what makes it survive `exec`. Nothing else about the
//! child changes: it sees the same arguments it would have seen.

#[cfg(unix)]
use std::io::Write as _;
use std::path::Path;

use aerie_core::{AerieError, Result};

/// The environment variable that names the inherited descriptor.
pub const FD_VAR: &str = "AERIE_SECRET_FD";

/// What one injection produced.
pub struct Injected {
    /// The child's standard output.
    pub stdout: String,
    /// The child's exit code, when it ended normally.
    pub code: Option<i32>,
}

/// Returns true when `target` is in the allowlist.
///
/// The comparison is exact and case-insensitive on the host part only: a rule that
/// allowed `api.example.com:443` must not allow `api.example.com.evil.test:443` or
/// a different port, so there is no suffix match and no wildcard.
#[must_use]
pub fn allowlisted(target: &str, allow: &[String]) -> bool {
    let wanted = target.trim().to_ascii_lowercase();
    allow
        .iter()
        .any(|entry| entry.trim().to_ascii_lowercase() == wanted)
}

/// Runs one program with the secret on an inherited descriptor.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the program is empty, and
/// [`AerieError::Storage`] when the pipe or the child cannot be created. On a platform
/// with no inherited descriptors it returns [`AerieError::Config`]: a descriptor number
/// that means nothing to the child would be worse than a refusal.
#[cfg(not(unix))]
pub fn run_with_secret(
    program: &str,
    args: &[String],
    env: &[(String, String)],
    secret: &str,
    cwd: Option<&Path>,
) -> Result<Injected> {
    let _ = (program, args, env, secret, cwd);
    Err(AerieError::Config(
        "secret injection needs a Unix descriptor and is not built for this platform".to_owned(),
    ))
}

/// Runs one program with the secret on an inherited descriptor.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the program is empty, and
/// [`AerieError::Storage`] when the pipe or the child cannot be created.
#[cfg(unix)]
pub fn run_with_secret(
    program: &str,
    args: &[String],
    env: &[(String, String)],
    secret: &str,
    cwd: Option<&Path>,
) -> Result<Injected> {
    if program.trim().is_empty() {
        return Err(AerieError::Invalid(
            "an injection needs a program to run".to_owned(),
        ));
    }
    // A plain `pipe()` leaves the descriptors inheritable, which the exec needs:
    // the child reads the secret from its descriptor number. Both ends are owned
    // descriptors, so they cannot leak past this function. macOS has no `pipe2`,
    // so this is the one call every Unix shares.
    let (reader, writer) = rustix::pipe::pipe()
        .map_err(|e| AerieError::Storage(format!("create the secret pipe: {e}")))?;
    // The owned descriptor is turned into a file so the write is a plain one.
    let mut sink = std::fs::File::from(writer);
    sink.write_all(secret.as_bytes())
        .map_err(|e| AerieError::Storage(format!("write the secret: {e}")))?;
    // Closing the write end before the spawn is what tells the child when to stop
    // reading; a child that waited for more would wait for ever.
    drop(sink);

    use std::os::fd::AsRawFd as _;
    let descriptor = reader.as_raw_fd();
    let mut command = std::process::Command::new(program);
    command.args(args);
    for (name, value) in env {
        command.env(name, value);
    }
    command.env(FD_VAR, descriptor.to_string());
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }
    let output = command
        .output()
        .map_err(|e| AerieError::Storage(format!("run {program}: {e}")))?;
    // The child has the descriptor now; closing ours here means a child that
    // outlives this call holds the only copy.
    drop(reader);
    Ok(Injected {
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        code: output.status.code(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bash() -> Option<&'static str> {
        ["/bin/bash", "/usr/bin/bash"]
            .into_iter()
            .find(|path| Path::new(path).exists())
    }

    #[test]
    fn the_allowlist_is_exact() {
        let allow = vec!["api.example.com:443".to_owned()];
        assert!(allowlisted("api.example.com:443", &allow));
        assert!(allowlisted("API.EXAMPLE.COM:443", &allow));
        assert!(!allowlisted("api.example.com.evil.test:443", &allow));
        assert!(!allowlisted("api.example.com:8443", &allow));
        assert!(!allowlisted("api.example.com", &allow));
    }

    #[test]
    fn the_secret_arrives_on_the_descriptor_and_nowhere_else() {
        let Some(shell) = bash() else {
            return;
        };
        let secret = "s3cret-value-that-must-not-leak";
        // The child prints the descriptor's contents, then its own argument list
        // and environment, so the test can prove the secret is in one place only.
        let script = format!(
            "printf 'fd=%s\\n' \"$(cat <&${{{FD_VAR}}})\"; \
             printf 'env=%s\\n' \"$(tr '\\0' '\\n' < /proc/self/environ | grep -c '{secret}')\"; \
             printf 'cmdline=%s\\n' \"$(tr '\\0' '\\n' < /proc/self/cmdline | grep -c '{secret}')\""
        );
        let args = vec!["-c".to_owned(), script];
        let injected = run_with_secret(shell, &args, &[], secret, None).expect("the child runs");
        assert_eq!(injected.code, Some(0));
        assert!(
            injected.stdout.contains(&format!("fd={secret}")),
            "the secret must reach the child on the descriptor: {}",
            injected.stdout
        );
        assert!(
            injected.stdout.contains("env=0"),
            "the secret must not be in the environment: {}",
            injected.stdout
        );
        assert!(
            injected.stdout.contains("cmdline=0"),
            "the secret must not be in the argument list: {}",
            injected.stdout
        );
    }

    #[test]
    fn a_program_that_is_missing_is_an_error() {
        assert!(run_with_secret("/nonexistent/program", &[], &[], "x", None).is_err());
        assert!(run_with_secret("  ", &[], &[], "x", None).is_err());
    }
}
