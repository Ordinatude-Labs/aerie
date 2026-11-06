//! The interface that a secret backend answers through.
//!
//! [ADR 0016](../../../docs/decisions/0016-secret-provider-interface.md) decides one interface
//! with four methods and a backend behind each: `kind`, `resolve`, `verify`, and `health`. This
//! module is that interface. Every backend module implements it, so the resolver asks one
//! question and gets one answer, and no backend decides for itself whether a request is allowed.
//!
//! The controls stay above the interface, in [`crate::secrets`]: the enabled flag, the
//! allowlist, the minute budget, the opened credential, and the audit row happen before
//! [`SecretProvider::resolve`] is called. A backend cannot skip one, because a backend is only
//! reached through [`provider_for`].
//!
//! # The value never leaves the answer
//!
//! [`SecretValue`] does not implement `Serialize`, `Display`, or `Clone`, and prints a
//! placeholder in `Debug`. The answer from `resolve` is the only way a value enters the hub, and
//! the caller hands it to the injector.
//!
//! # What `verify` returns
//!
//! The decision asks `verify` to return the vaults or namespaces a credential can reach. For
//! every service in the closed set, listing them is a request that reads the vault to prove a
//! token, which is the request this feature exists to avoid. `verify` therefore reports what it
//! proved, in words that hold no value, and the record's allowlist is the list of namespaces the
//! resolver may ask for.

use std::future::Future;
use std::pin::Pin;

use aerie_core::{AerieError, Result, SecretValue};
use aerie_store::secrets::{Kind, Provider as Record};

/// A boxed answer, because the resolver holds the interface, not a backend.
pub type Answer<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

/// What one check proved, in words that hold no value.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Reach {
    /// One sentence: what the check proved, and what only a resolve can prove.
    pub proved: &'static str,
}

/// One secret backend, as the resolver sees it.
pub trait SecretProvider: Send + Sync {
    /// The backend kind.
    fn kind(&self) -> Kind;

    /// Returns one value, or a typed refusal.
    fn resolve<'a>(&'a self, path: &'a str) -> Answer<'a, SecretValue>;

    /// Checks the stored credential and reports what it proved.
    fn verify(&self) -> Answer<'_, Reach>;

    /// Reports reachability without resolving a value.
    ///
    /// The default is [`SecretProvider::verify`], because for a backend with no unauthenticated
    /// health endpoint the record is the only thing a check can prove without reading a secret.
    /// Vault overrides it with its own health request.
    fn health(&self) -> Answer<'_, ()> {
        Box::pin(async move { self.verify().await.map(|_| ()) })
    }
}

/// Returns the backend that answers for one record, or a refusal that names the kind.
///
/// This is the only constructor of a provider, so a backend cannot be reached without the record
/// that the allowlist, the budget, and the audit row were checked against.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a kind with no backend that answers a request (`manual`,
/// which the owner answers) and for a kind whose credential is missing.
pub fn provider_for(
    record: &Record,
    credential: Option<SecretValue>,
) -> Result<Box<dyn SecretProvider>> {
    match record.kind {
        Kind::Age => Ok(Box::new(AgeFile {
            path: record.path.clone(),
            identity: need(credential, "an age provider needs its identity")?,
        })),
        Kind::LocalFile => Ok(Box::new(PlainFile {
            path: record.path.clone(),
        })),
        Kind::Env => Ok(Box::new(Environment)),
        Kind::Vault => Ok(Box::new(crate::vault::Provider {
            host: record.host.clone(),
            token: need(credential, "a Vault provider needs its token")?,
        })),
        Kind::Bitwarden => Ok(Box::new(crate::bitwarden::Provider {
            host: record.host.clone(),
            token: need(credential, "a Bitwarden provider needs its access token")?,
        })),
        Kind::OnePassword => Ok(Box::new(crate::onepassword::Provider {
            host: record.host.clone(),
            token: need(credential, "a 1Password provider needs its access token")?,
        })),
        Kind::AzureKeyVault => Ok(Box::new(crate::azure::Provider {
            host: record.host.clone(),
            credential: need(
                credential,
                "an Azure Key Vault provider needs its tenant, client identifier, and client \
                 secret",
            )?,
        })),
        Kind::AwsSecretsManager => Ok(Box::new(crate::aws::Provider {
            host: record.host.clone(),
            credential: need(
                credential,
                "an AWS Secrets Manager provider needs its access key, secret key, and region",
            )?,
        })),
        Kind::GcpSecretManager => Ok(Box::new(crate::gcp::Provider {
            host: record.host.clone(),
            credential: need(
                credential,
                "a Google Cloud provider needs a service account: client_email and \
                 private_key_pem",
            )?,
        })),
        Kind::Keepass => {
            // A database with no password is a decision the owner made, so an absent credential
            // means an empty password rather than a refusal.
            let password = credential
                .map(|credential| crate::keepass::Credential::parse(credential.expose()))
                .transpose()?
                .unwrap_or_else(|| crate::keepass::Credential {
                    password: String::new(),
                    key_file: None,
                });
            Ok(Box::new(crate::keepass::Provider {
                path: record.path.clone(),
                password,
            }))
        }
        Kind::Manual => Err(AerieError::Invalid(
            "a manual provider is answered by the owner, not by the resolver".to_owned(),
        )),
    }
}

fn need(credential: Option<SecretValue>, message: &str) -> Result<SecretValue> {
    credential.ok_or_else(|| AerieError::Invalid(message.to_owned()))
}

/// An age-encrypted file of `key=value` lines.
struct AgeFile {
    path: String,
    identity: SecretValue,
}

impl SecretProvider for AgeFile {
    fn kind(&self) -> Kind {
        Kind::Age
    }

    fn resolve<'a>(&'a self, path: &'a str) -> Answer<'a, SecretValue> {
        Box::pin(async move {
            let text = crate::secrets::read_age_file(&self.path, &self.identity)?;
            crate::secrets::lookup_value(&text, path)
        })
    }

    fn verify(&self) -> Answer<'_, Reach> {
        Box::pin(async move {
            crate::secrets::read_age_file(&self.path, &self.identity)?;
            Ok(Reach {
                proved: "the file decrypts with the stored identity",
            })
        })
    }
}

/// A plain file of `key=value` lines.
struct PlainFile {
    path: String,
}

impl SecretProvider for PlainFile {
    fn kind(&self) -> Kind {
        Kind::LocalFile
    }

    fn resolve<'a>(&'a self, path: &'a str) -> Answer<'a, SecretValue> {
        Box::pin(async move {
            crate::secrets::lookup_value(&crate::secrets::read_plain_file(&self.path)?, path)
        })
    }

    fn verify(&self) -> Answer<'_, Reach> {
        Box::pin(async move {
            crate::secrets::read_plain_file(&self.path)?;
            Ok(Reach {
                proved: "the file is readable and inside the size cap",
            })
        })
    }
}

/// One environment variable of the hub process.
struct Environment;

impl SecretProvider for Environment {
    fn kind(&self) -> Kind {
        Kind::Env
    }

    fn resolve<'a>(&'a self, path: &'a str) -> Answer<'a, SecretValue> {
        Box::pin(async move {
            std::env::var(path).map(SecretValue::new).map_err(|_| {
                AerieError::Invalid(format!("the environment holds no variable named {path:?}"))
            })
        })
    }

    fn verify(&self) -> Answer<'_, Reach> {
        Box::pin(async move {
            Ok(Reach {
                proved: "the hub process exists; a variable is proved by the first resolve",
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(kind: Kind) -> Record {
        // The record fields that a backend reads: a host for the network kinds and a path for
        // the file kinds. `provider_for` must not read the rest.
        Record {
            id: "00000000-0000-0000-0000-000000000000".to_owned(),
            name: "p".to_owned(),
            kind,
            auth_mode: String::new(),
            path: "/nonexistent".to_owned(),
            host: "127.0.0.1:1".to_owned(),
            allowed_vaults: Vec::new(),
            allowed_items: Vec::new(),
            rate_limit_per_min: 30,
            enabled: true,
            created_at: 0,
            updated_at: 0,
        }
    }

    #[test]
    fn every_kind_answers_or_refuses_by_name() {
        for kind in Kind::ALL {
            let made = provider_for(&record(kind), Some(SecretValue::new("x".to_owned())));
            if kind == Kind::Manual {
                let error = made.err().expect("manual has no backend").to_string();
                assert!(error.contains("manual"), "{error}");
                assert!(error.contains("owner"), "{error}");
            } else {
                let provider = made.expect("a backend answers");
                assert_eq!(provider.kind(), kind);
            }
        }
    }

    #[test]
    fn a_kind_that_needs_a_credential_refuses_without_one() {
        for kind in [
            Kind::Age,
            Kind::Vault,
            Kind::Bitwarden,
            Kind::OnePassword,
            Kind::AzureKeyVault,
            Kind::AwsSecretsManager,
            Kind::GcpSecretManager,
        ] {
            let error = provider_for(&record(kind), None)
                .err()
                .expect("the kind needs a credential")
                .to_string();
            assert!(
                error.contains("needs its") || error.contains("needs a"),
                "{kind:?}: {error}"
            );
        }
        // A KeePass database may have no password, and a plain file and an environment variable
        // never have one.
        for kind in [Kind::Keepass, Kind::LocalFile, Kind::Env] {
            assert!(provider_for(&record(kind), None).is_ok(), "{kind:?}");
        }
    }
}
