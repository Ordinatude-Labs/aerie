//! How the master key is unlocked on this machine.
//!
//! There are several unlock methods. Each one supplies a key-encryption key
//! (KEK), and the KEK opens an envelope that holds the master key. The envelope
//! is stored in `key_envelopes`. The master key itself is never stored in a
//! form that any method can read without its own secret.
//!
//! Methods:
//!
//! - `file`: a `0600` file. Works everywhere. This is the bootstrapping method.
//! - `env`: an environment variable. Explicit only, because an environment
//!   leaks to child processes and to `/proc`.
//! - `passkey`: a WebAuthn credential with the PRF extension. The
//!   authenticator holds the KEK material, so file access alone is not enough.
//! - `recovery`: the offline recovery string, through Argon2id. Used to restore
//!   an install after the file is lost.
//! - `tpm`: a TPM 2.0 sealed blob. Needs the TSS libraries at build time.
//! - `keystore`: the operating system secret store. Needs a Secret Service or
//!   Keychain provider at run time.
//!
//! A method that is not available is an error with a reason. The code never
//! falls back to a weaker method.

use std::path::{Path, PathBuf};

use aerie_core::{AerieError, Result};

/// A method that unlocks the master key.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum KeyMethod {
    /// A `0600` file.
    File {
        /// The file path.
        path: PathBuf,
    },
    /// An environment variable.
    Env {
        /// The variable name.
        var: String,
    },
    /// A WebAuthn passkey with the PRF extension.
    Passkey {
        /// The credential identifier, in hex.
        credential_id: String,
    },
    /// The offline recovery string.
    Recovery,
    /// A TPM sealed blob.
    Tpm {
        /// The blob path.
        path: PathBuf,
    },
    /// The operating system secret store.
    Keystore {
        /// The entry name.
        entry: String,
    },
}

impl KeyMethod {
    /// Returns the stored name.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::File { .. } => "file",
            Self::Env { .. } => "env",
            Self::Passkey { .. } => "passkey",
            Self::Recovery => "recovery",
            Self::Tpm { .. } => "tpm",
            Self::Keystore { .. } => "keystore",
        }
    }

    /// Parses a method name with its argument.
    ///
    /// Accepted forms: `file`, `env`, `passkey`, `recovery`, `tpm`, `keystore`.
    /// A path or a name comes from the caller, not from the string.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] for an unknown method.
    pub fn parse(name: &str, data_dir: &Path) -> Result<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "file" => Ok(Self::File {
                path: data_dir.join("master.key"),
            }),
            "env" => Ok(Self::Env {
                var: "AERIE_MASTER_KEY".to_owned(),
            }),
            "passkey" => Ok(Self::Passkey {
                credential_id: String::new(),
            }),
            "recovery" => Ok(Self::Recovery),
            "tpm" => Ok(Self::Tpm {
                path: data_dir.join("master.key.tpm"),
            }),
            "keystore" => Ok(Self::Keystore {
                entry: "aerie-master-key".to_owned(),
            }),
            other => Err(AerieError::Config(format!(
                "unknown key method: {other}; use file, env, passkey, recovery, tpm, or keystore"
            ))),
        }
    }

    /// Reports whether the method can work on this machine.
    ///
    /// The doctor shows the reason, so an owner knows what to install.
    #[must_use]
    pub fn availability(&self) -> Availability {
        match self {
            Self::File { path } => Availability::Ready {
                detail: format!(
                    "{} ({} bytes)",
                    path.display(),
                    path.metadata().map(|m| m.len()).unwrap_or(0)
                ),
            },
            Self::Env { var } => {
                if std::env::var_os(var).is_some() {
                    Availability::Ready {
                        detail: format!("{var} is set; it is visible to child processes"),
                    }
                } else {
                    Availability::Missing {
                        reason: format!("{var} is not set"),
                        fix: format!(
                            "export {var} before you start the hub, or use the file method"
                        ),
                    }
                }
            }
            Self::Tpm { .. } => tpm_availability(),
            Self::Keystore { .. } => keystore_availability(),
            Self::Passkey { .. } => Availability::Ready {
                detail: "a passkey unlock is available; it needs the browser flow".to_owned(),
            },
            Self::Recovery => Availability::Ready {
                detail: "the recovery string restores a lost master key".to_owned(),
            },
        }
    }

    /// Returns true when the method needs a value from the owner at run time.
    #[must_use]
    pub const fn needs_input(&self) -> bool {
        matches!(self, Self::Passkey { .. } | Self::Recovery)
    }
}

/// Reports the credential-store state for this build and this machine.
fn keystore_availability() -> Availability {
    #[cfg(feature = "keystore")]
    {
        match crate::keystore::probe() {
            Ok(detail) => Availability::Ready { detail },
            Err(error) => Availability::Missing {
                reason: format!("the platform credential store is not usable: {error}"),
                fix: "start a Secret Service provider on Linux, or use the file, passkey, or TPM method"
                    .to_owned(),
            },
        }
    }
    #[cfg(not(feature = "keystore"))]
    {
        Availability::Missing {
            reason: "this build has no credential-store backend; build with --features keystore"
                .to_owned(),
            fix: "use the file, passkey, TPM, or recovery method".to_owned(),
        }
    }
}

/// Reports the TPM state for this build and this machine.
fn tpm_availability() -> Availability {
    #[cfg(feature = "tpm")]
    {
        match crate::tpm::describe() {
            Ok(detail) => Availability::Ready { detail },
            Err(error) => Availability::Missing {
                reason: format!("the TPM is not reachable: {error}"),
                fix:
                    "check that /dev/tpmrm0 exists and that the user can open it, or set TSS2_TCTI"
                        .to_owned(),
            },
        }
    }
    #[cfg(not(feature = "tpm"))]
    {
        Availability::Missing {
            reason: "this build has no TPM backend; it needs the TSS 2.0 development libraries"
                .to_owned(),
            fix: "build with --features tpm inside devcontainer/tpm, or use the file or passkey method"
                .to_owned(),
        }
    }
}

/// Whether a method can work here.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Availability {
    /// The method can work.
    Ready {
        /// A short note for the doctor.
        detail: String,
    },
    /// The method cannot work.
    Missing {
        /// Why it cannot work.
        reason: String,
        /// What the owner can do.
        fix: String,
    },
}

impl Availability {
    /// Returns true for a ready method.
    #[must_use]
    pub const fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }
}

/// Reports whether this database records a key in the platform credential store.
///
/// This reads the database and never the platform store, and it is available whether or not this
/// build has a backend for one. That is the point: a machine whose keyring is unavailable still
/// knows that its key belongs there, and must refuse rather than invent a file for it (ADR 0033).
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn has_keystore_envelope(pool: &sqlx::AnyPool) -> Result<bool> {
    let found: Option<i64> = sqlx::query_scalar(
        "SELECT id FROM key_envelopes WHERE method = 'keystore' AND revoked_at IS NULL LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;
    Ok(found.is_some())
}

/// Selects the method from the environment, with a default of `file`.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the variable names an unknown method.
pub fn select_from_env(data_dir: &Path) -> Result<KeyMethod> {
    let name = std::env::var("AERIE_KEY_METHOD").unwrap_or_else(|_| "file".to_owned());
    let method = KeyMethod::parse(&name, data_dir)?;
    // A method that cannot work is refused here, not at the first read.
    if let Availability::Missing { reason, fix } = method.availability() {
        return Err(AerieError::Config(format!("{reason}; {fix}")));
    }
    Ok(method)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> PathBuf {
        PathBuf::from("/tmp/aerie-test")
    }

    #[test]
    fn file_is_the_default() {
        let method = KeyMethod::parse("file", &dir()).unwrap();
        assert_eq!(method.as_str(), "file");
        assert!(matches!(method, KeyMethod::File { .. }));
    }

    #[test]
    fn every_name_parses() {
        for name in ["file", "env", "passkey", "recovery", "tpm", "keystore"] {
            let method = KeyMethod::parse(name, &dir()).unwrap();
            assert_eq!(method.as_str(), name);
        }
    }

    #[test]
    fn case_and_space_are_ignored() {
        assert_eq!(
            KeyMethod::parse("  FILE ", &dir()).unwrap().as_str(),
            "file"
        );
    }

    #[test]
    fn an_unknown_name_is_refused_with_the_list() {
        let error = KeyMethod::parse("magic", &dir()).unwrap_err();
        assert!(error.to_string().contains("passkey"));
    }

    #[test]
    fn the_keystore_reports_a_ready_state_or_a_reason() {
        // The same rule as the TPM: a method either works or says why not.
        match KeyMethod::parse("keystore", &dir()).unwrap().availability() {
            Availability::Ready { detail } => assert!(!detail.is_empty()),
            Availability::Missing { reason, fix } => {
                assert!(!reason.is_empty());
                assert!(!fix.is_empty());
            }
        }
    }

    #[test]
    fn the_tpm_reports_a_ready_state_or_a_reason() {
        // Without the feature, or without a TPM, the method must explain itself.
        // With both, it must be ready.
        let method = KeyMethod::parse("tpm", &dir()).unwrap();
        match method.availability() {
            Availability::Ready { detail } => assert!(!detail.is_empty()),
            Availability::Missing { reason, fix } => {
                assert!(!reason.is_empty());
                assert!(!fix.is_empty());
            }
        }
    }

    #[test]
    fn the_env_method_reports_a_missing_variable() {
        let method = KeyMethod::Env {
            var: "AERIE_TEST_KEY_NOT_SET".to_owned(),
        };
        assert!(!method.availability().is_ready());
    }

    #[test]
    fn interactive_methods_need_input() {
        assert!(
            KeyMethod::Passkey {
                credential_id: String::new()
            }
            .needs_input()
        );
        assert!(KeyMethod::Recovery.needs_input());
        assert!(!KeyMethod::File { path: dir() }.needs_input());
    }
}
