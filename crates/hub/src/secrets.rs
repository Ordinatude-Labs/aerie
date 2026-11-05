//! The secret resolver: one path from a reference to a value.
//!
//! Every backend is reached through [`resolve`], so the allowlist, the enabled
//! flag, the credential, the audit row, and the redaction rule are the same for
//! all of them. A backend that is not built yet refuses with a named reason
//! rather than pretending the provider is broken.
//!
//! The value is returned in a [`SecretValue`], which zeroes on drop and prints a
//! placeholder. It is never written to the audit log, to standard output, or to
//! a log line; the caller hands it to the injector.

use std::io::Read;
use std::str::FromStr;

use aerie_core::{AerieError, Result, SecretValue};
use aerie_store::secret_store::SecretStore;
use aerie_store::secrets::{self, HealthStatus, Kind, Reference};
use sqlx::AnyPool;

/// Opens the master key that a credential is sealed with.
///
/// The key is the hub's, not the caller's: a credential that the interface stores is sealed here
/// and opened by the same resolver a job uses, so a provider added through the browser is the same
/// kind of record as one added by the command line.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when this hub has no master key, because creating one here would
/// make a hub that lost its key quietly start a new one and orphan every sealed credential it
/// holds.
pub fn sealer(data_dir: &std::path::Path) -> Result<SecretStore> {
    let path = data_dir.join("master.key");
    if !path.is_file() {
        return Err(AerieError::Config(format!(
            "no master key at {}; this hub cannot seal a credential",
            path.display()
        )));
    }
    let master = aerie_store::MasterKey::load_or_create(&path)?;
    SecretStore::new(&master)
}

/// The largest local secret file the resolver reads.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// One resolved secret.
pub struct Resolved {
    /// The value, zeroed on drop.
    pub value: SecretValue,
    /// The provider record that answered.
    pub provider: String,
    /// The path inside that provider.
    pub path: String,
}

impl std::fmt::Debug for Resolved {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Resolved")
            .field("provider", &self.provider)
            .field("path", &self.path)
            .field("value", &"[REDACTED]")
            .finish()
    }
}

/// Resolves a `secret://` reference.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a malformed reference, a provider that is
/// disabled, a path outside its allowlist, or a missing credential;
/// [`AerieError::NotFound`] for an unknown provider; and
/// [`AerieError::Storage`] when the audit row cannot be written. Every refusal
/// writes one `secret.refused` row before it returns.
pub async fn resolve(
    pool: &AnyPool,
    sealer: &SecretStore,
    text: &str,
    actor: Option<&str>,
    machine: Option<&str>,
) -> Result<Resolved> {
    let reference = match secrets::parse_reference(text) {
        Ok(reference) => reference,
        Err(error) => {
            aerie_store::append_audit(
                pool,
                actor,
                machine,
                "secret.refused",
                &serde_json::json!({
                    "reason": "invalid_reference",
                    "bytes": text.len(),
                }),
            )
            .await?;
            return Err(error);
        }
    };
    let provider = match secrets::find(pool, &reference.provider).await? {
        Some(provider) => provider,
        None => {
            return refuse(
                pool,
                &reference,
                actor,
                machine,
                "unknown_provider",
                &format!("no provider named {:?}", reference.provider),
            )
            .await;
        }
    };
    if !provider.enabled {
        return refuse(
            pool,
            &reference,
            actor,
            machine,
            "disabled",
            "the provider is disabled",
        )
        .await;
    }
    if !secrets::allowed(&provider, &reference.path) {
        return refuse(
            pool,
            &reference,
            actor,
            machine,
            "not_allowed",
            "the path is outside the provider's allowlist",
        )
        .await;
    }
    if !within_rate(&provider.name, &reference.path, provider.rate_limit_per_min) {
        return refuse(
            pool,
            &reference,
            actor,
            machine,
            "rate_limited",
            "the provider's rate limit is spent for this path",
        )
        .await;
    }

    let sealed = secrets::sealed_credential(pool, &provider.name).await?;
    let credential = match sealed {
        Some(sealed) => Some(sealer.open(&sealed)?),
        None => None,
    };
    if provider.kind.needs_credential() && credential.is_none() {
        return refuse(
            pool,
            &reference,
            actor,
            machine,
            "unconfigured",
            "the provider holds no credential",
        )
        .await;
    }

    let value = match read(&provider, credential, &reference).await {
        Ok(value) => value,
        Err(error) => {
            return refuse(
                pool,
                &reference,
                actor,
                machine,
                "backend_error",
                &error.to_string(),
            )
            .await;
        }
    };

    aerie_store::append_audit(
        pool,
        actor,
        machine,
        "secret.resolved",
        &serde_json::json!({
            "provider": provider.name,
            "kind": provider.kind.as_str(),
            "path": reference.path,
            "bytes": value.len(),
        }),
    )
    .await?;
    Ok(Resolved {
        value,
        provider: provider.name,
        path: reference.path,
    })
}

/// Returns true when the provider and path are inside the last minute's budget.
///
/// The window is in the process, like the API key's bucket: a restart refills
/// it, and two hubs on one store count separately. The operations page says so
/// rather than implying a global limit that does not exist.
fn within_rate(provider: &str, path: &str, limit: i64) -> bool {
    use std::collections::{HashMap, VecDeque};
    use std::sync::{LazyLock, Mutex};
    use std::time::{Duration, Instant};

    static HITS: LazyLock<Mutex<HashMap<String, VecDeque<Instant>>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    let Ok(mut hits) = HITS.lock() else {
        // A poisoned lock means a panic held it; refusing is the safe answer.
        return false;
    };
    let key = format!("{provider}\u{0}{path}");
    let now = Instant::now();
    let entry = hits.entry(key).or_default();
    while let Some(front) = entry.front() {
        if now.duration_since(*front) >= Duration::from_secs(60) {
            entry.pop_front();
        } else {
            break;
        }
    }
    if i64::try_from(entry.len()).unwrap_or(i64::MAX) >= limit {
        return false;
    }
    entry.push_back(now);
    true
}

/// Writes one refusal row and returns the error.
async fn refuse<T>(
    pool: &AnyPool,
    reference: &Reference,
    actor: Option<&str>,
    machine: Option<&str>,
    reason: &str,
    detail: &str,
) -> Result<T> {
    aerie_store::append_audit(
        pool,
        actor,
        machine,
        "secret.refused",
        &serde_json::json!({
            "provider": reference.provider,
            "path": reference.path,
            "reason": reason,
        }),
    )
    .await?;
    Err(AerieError::Invalid(format!(
        "secret {} refused: {detail}",
        reference_text(reference)
    )))
}

fn reference_text(reference: &Reference) -> String {
    format!("secret://{}/{}", reference.provider, reference.path)
}

/// Reads the value from one backend.
async fn read(
    provider: &secrets::Provider,
    credential: Option<SecretValue>,
    reference: &Reference,
) -> Result<SecretValue> {
    match provider.kind {
        Kind::Age => {
            let identity = credential.ok_or_else(|| {
                AerieError::Invalid("an age provider needs its identity".to_owned())
            })?;
            let text = read_age_file(&provider.path, &identity)?;
            lookup(&text, &reference.path)
        }
        Kind::LocalFile => {
            let text = read_plain_file(&provider.path)?;
            lookup(&text, &reference.path)
        }
        Kind::Vault => {
            let token = credential.ok_or_else(|| {
                AerieError::Invalid("a Vault provider needs its token".to_owned())
            })?;
            crate::vault::resolve(&provider.host, &token, &reference.path).await
        }
        Kind::Bitwarden => {
            let token = credential.ok_or_else(|| {
                AerieError::Invalid("a Bitwarden provider needs its access token".to_owned())
            })?;
            crate::bitwarden::resolve(&provider.host, &token, &reference.path).await
        }
        Kind::OnePassword => {
            let token = credential.ok_or_else(|| {
                AerieError::Invalid("a 1Password provider needs its access token".to_owned())
            })?;
            crate::onepassword::resolve(&provider.host, &token, &reference.path).await
        }
        Kind::AzureKeyVault => {
            let credential = credential.ok_or_else(|| {
                AerieError::Invalid(
                    "an Azure Key Vault provider needs its tenant, client identifier, and client \
                     secret"
                        .to_owned(),
                )
            })?;
            crate::azure::resolve(&provider.host, &credential, &reference.path).await
        }
        Kind::AwsSecretsManager => {
            let credential = credential.ok_or_else(|| {
                AerieError::Invalid(
                    "an AWS Secrets Manager provider needs its access key, secret key, and region"
                        .to_owned(),
                )
            })?;
            crate::aws::resolve(&provider.host, &credential, &reference.path).await
        }
        Kind::GcpSecretManager => {
            let credential = credential.ok_or_else(|| {
                AerieError::Invalid(
                    "a Google Cloud provider needs a service account: client_email and \
                     private_key_pem"
                        .to_owned(),
                )
            })?;
            crate::gcp::resolve(&provider.host, &credential, &reference.path).await
        }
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
            let wanted = crate::keepass::Path::parse(&reference.path)?;
            let file = provider.path.clone();
            // The derivation is deliberately slow — a second or more of Argon2 — so it runs off
            // the reactor and cannot stall another job's request.
            tokio::task::spawn_blocking(move || crate::keepass::resolve(&file, &password, &wanted))
                .await
                .map_err(|error| {
                    AerieError::Storage(format!("the KeePass read did not finish: {error}"))
                })?
                .map(SecretValue::new)
        }
        Kind::Env => std::env::var(&reference.path)
            .map(SecretValue::new)
            .map_err(|_| {
                AerieError::Invalid(format!(
                    "the environment holds no variable named {:?}",
                    reference.path
                ))
            }),
        Kind::Manual => Err(AerieError::Invalid(
            "a manual provider is answered by the owner, not by the resolver".to_owned(),
        )),
    }
}

fn lookup(text: &str, path: &str) -> Result<SecretValue> {
    secrets::lookup_key(text, path)
        .map(SecretValue::new)
        .ok_or_else(|| AerieError::NotFound(format!("the key {path:?} in the secret file")))
}

fn read_plain_file(path: &str) -> Result<String> {
    let metadata =
        std::fs::metadata(path).map_err(|e| AerieError::Storage(format!("read {path}: {e}")))?;
    if metadata.len() > MAX_FILE_BYTES {
        return Err(AerieError::Invalid(format!(
            "{path} is larger than {MAX_FILE_BYTES} bytes"
        )));
    }
    std::fs::read_to_string(path).map_err(|e| AerieError::Storage(format!("read {path}: {e}")))
}

fn read_age_file(path: &str, identity: &SecretValue) -> Result<String> {
    let identity = age::x25519::Identity::from_str(identity.expose())
        .map_err(|error| AerieError::Config(format!("the age identity is not valid: {error}")))?;
    let file =
        std::fs::File::open(path).map_err(|e| AerieError::Storage(format!("read {path}: {e}")))?;
    let decryptor = age::Decryptor::new(file)
        .map_err(|error| AerieError::Config(format!("{path} is not an age file: {error}")))?;
    let mut reader = decryptor
        .decrypt(std::iter::once(&identity as &dyn age::Identity))
        .map_err(|error| AerieError::Config(format!("decrypt {path}: {error}")))?;
    let mut text = String::new();
    reader
        .by_ref()
        .take(MAX_FILE_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|e| AerieError::Storage(format!("read the decrypted {path}: {e}")))?;
    if text.len() as u64 > MAX_FILE_BYTES {
        return Err(AerieError::Invalid(format!(
            "the decrypted {path} is larger than {MAX_FILE_BYTES} bytes"
        )));
    }
    Ok(text)
}

/// Checks a provider without resolving a value, and records the result.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] for an unknown provider, and
/// [`AerieError::Storage`] when the health row cannot be written.
pub async fn check(pool: &AnyPool, sealer: &SecretStore, name: &str) -> Result<HealthStatus> {
    let provider = secrets::get(pool, name).await?;
    let started = std::time::Instant::now();
    let (status, error_class) = if !provider.enabled {
        (HealthStatus::Unconfigured, "disabled".to_owned())
    } else {
        match check_one(&provider, sealer, pool).await {
            Ok(()) => (HealthStatus::Ok, String::new()),
            Err(error) => (HealthStatus::Refused, error_class(&error)),
        }
    };
    let latency = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
    secrets::record_health(pool, name, status, &error_class, latency).await?;
    Ok(status)
}

async fn check_one(
    provider: &secrets::Provider,
    sealer: &SecretStore,
    pool: &AnyPool,
) -> Result<()> {
    let sealed = secrets::sealed_credential(pool, &provider.name).await?;
    let credential = sealed.map(|sealed| sealer.open(&sealed)).transpose()?;
    match provider.kind {
        Kind::Age => {
            let identity = credential
                .ok_or_else(|| AerieError::Config("the provider holds no identity".to_owned()))?;
            read_age_file(&provider.path, &identity).map(|_| ())
        }
        Kind::LocalFile | Kind::Env => Ok(()),
        // A manual provider has nothing outward to reach: the owner answers each request, so a
        // check proves the record and no more.
        Kind::Manual => Ok(()),
        Kind::Vault => crate::vault::health(&provider.host).await,
        Kind::AwsSecretsManager => {
            // As with Azure: a check cannot prove a credential without a request that the
            // provider bills for, so it proves the record instead.
            if provider.host.is_empty() {
                return Err(AerieError::Config(
                    "the provider has no endpoint, so nothing can reach it".to_owned(),
                ));
            }
            let credential = credential
                .ok_or_else(|| AerieError::Config("the provider holds no credential".to_owned()))?;
            crate::aws::Credential::parse(credential.expose())?;
            Ok(())
        }
        Kind::GcpSecretManager => {
            // As with Azure and AWS: a check cannot prove a service account without an
            // assertion that Google signs a token for, so it proves the record.
            if provider.host.is_empty() {
                return Err(AerieError::Config(
                    "the provider has no endpoint, so nothing can reach it".to_owned(),
                ));
            }
            let credential = credential
                .ok_or_else(|| AerieError::Config("the provider holds no credential".to_owned()))?;
            crate::gcp::Credential::parse(credential.expose())?;
            Ok(())
        }
        Kind::AzureKeyVault => {
            // A health request would mint a token, which is a billable and auditable event at the
            // provider, and the vault has no endpoint that answers a credential without doing
            // work. A complete record is what a check can prove: a host, and a credential that
            // parses as the three facts it must hold.
            if provider.host.is_empty() {
                return Err(AerieError::Config(
                    "the provider has no vault host, so nothing can reach it".to_owned(),
                ));
            }
            let credential = credential
                .ok_or_else(|| AerieError::Config("the provider holds no credential".to_owned()))?;
            crate::azure::Credential::parse(credential.expose())?;
            Ok(())
        }
        Kind::Bitwarden | Kind::OnePassword => {
            // Neither has an unauthenticated health endpoint, and a request that guessed a
            // path would read a secret to prove a token. A check can prove that the record is
            // complete; the first resolve proves the token, and its refusal is recorded.
            if provider.host.is_empty() {
                return Err(AerieError::Config(
                    "the provider has no host, so nothing can reach it".to_owned(),
                ));
            }
            credential.ok_or_else(|| {
                AerieError::Config("the provider holds no access token".to_owned())
            })?;
            Ok(())
        }
        Kind::Keepass => {
            // A check proves what it can afford: that the database is there and is the format
            // this build reads. The password is proved by the first resolve.
            if provider.path.is_empty() {
                return Err(AerieError::Config(
                    "the provider has no database path, so nothing can reach it".to_owned(),
                ));
            }
            crate::keepass::check_file(&provider.path)
        }
    }
}

fn error_class(error: &AerieError) -> String {
    match error {
        AerieError::Invalid(_) => "invalid",
        AerieError::NotFound(_) => "not_found",
        AerieError::Config(_) => "not_built",
        AerieError::Storage(_) => "unreachable",
        _ => "failed",
    }
    .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;
    use aerie_store::secret_store::MasterKey;
    use aerie_store::secrets::{Kind, NewProvider};
    use age::secrecy::ExposeSecret;
    use std::io::Write;
    use std::path::{Path, PathBuf};

    fn sealer() -> SecretStore {
        SecretStore::new(&MasterKey::from_bytes([7u8; 32])).unwrap()
    }

    fn write_age_file(dir: &Path, identity: &age::x25519::Identity, text: &str) -> PathBuf {
        let recipient = identity.to_public();
        let encryptor =
            age::Encryptor::with_recipients(std::iter::once(&recipient as &dyn age::Recipient))
                .unwrap();
        let path = dir.join("secrets.age");
        let file = std::fs::File::create(&path).unwrap();
        let mut writer = encryptor.wrap_output(file).unwrap();
        writer.write_all(text.as_bytes()).unwrap();
        writer.finish().unwrap();
        path
    }

    async fn age_provider(
        pool: &AnyPool,
        sealer: &SecretStore,
        path: &Path,
        allowed: &[String],
        identity: &age::x25519::Identity,
    ) {
        let secret = identity.to_string();
        let sealed = sealer.seal(secret.expose_secret()).unwrap();
        secrets::create(
            pool,
            &NewProvider {
                name: "team",
                kind: Kind::Age,
                auth_mode: "",
                sealed_credential: &sealed,
                path: path.to_str().unwrap(),
                host: "",
                allowed_vaults: allowed,
                allowed_items: &[],
                rate_limit_per_min: 30,
                created_by: None,
            },
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn an_age_file_resolves_an_allowed_key_and_the_audit_never_holds_it() {
        let store = Store::open_memory().await.unwrap();
        let sealer = sealer();
        let dir = tempfile::tempdir().unwrap();
        let identity = age::x25519::Identity::generate();
        let path = write_age_file(dir.path(), &identity, "DB/password=hunter2\n");
        age_provider(store.pool(), &sealer, &path, &["DB".to_owned()], &identity).await;

        let resolved = resolve(
            store.pool(),
            &sealer,
            "secret://team/DB/password",
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(resolved.value.expose(), "hunter2");
        assert_eq!(resolved.provider, "team");

        let detail: String = sqlx::query_scalar(
            "SELECT detail_json FROM audit_events WHERE action = 'secret.resolved'",
        )
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert!(!detail.contains("hunter2"), "{detail}");
        assert!(detail.contains("DB/password"));
        store.close().await;
    }

    #[tokio::test]
    async fn a_path_outside_the_allowlist_is_refused_and_recorded() {
        let store = Store::open_memory().await.unwrap();
        let sealer = sealer();
        let dir = tempfile::tempdir().unwrap();
        let identity = age::x25519::Identity::generate();
        let path = write_age_file(dir.path(), &identity, "OPS/token=abc\n");
        age_provider(store.pool(), &sealer, &path, &["DB".to_owned()], &identity).await;

        let error = resolve(store.pool(), &sealer, "secret://team/OPS/token", None, None)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("allowlist"), "{error}");
        let reason: String = sqlx::query_scalar(
            "SELECT detail_json FROM audit_events WHERE action = 'secret.refused'",
        )
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert!(reason.contains("not_allowed"), "{reason}");
        store.close().await;
    }

    #[tokio::test]
    async fn a_disabled_or_unknown_provider_is_refused() {
        let store = Store::open_memory().await.unwrap();
        let sealer = sealer();
        let dir = tempfile::tempdir().unwrap();
        let identity = age::x25519::Identity::generate();
        let path = write_age_file(dir.path(), &identity, "DB/password=x\n");
        age_provider(store.pool(), &sealer, &path, &["DB".to_owned()], &identity).await;
        secrets::set_enabled(store.pool(), "team", false, None)
            .await
            .unwrap();

        assert!(
            resolve(
                store.pool(),
                &sealer,
                "secret://team/DB/password",
                None,
                None
            )
            .await
            .is_err()
        );
        assert!(
            resolve(
                store.pool(),
                &sealer,
                "secret://absent/DB/password",
                None,
                None
            )
            .await
            .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_malformed_reference_is_refused_without_a_lookup() {
        let store = Store::open_memory().await.unwrap();
        let sealer = sealer();
        assert!(
            resolve(store.pool(), &sealer, "op://team/DB/password", None, None)
                .await
                .is_err()
        );
        let reason: String = sqlx::query_scalar(
            "SELECT detail_json FROM audit_events WHERE action = 'secret.refused'",
        )
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert!(reason.contains("invalid_reference"), "{reason}");
        store.close().await;
    }

    #[tokio::test]
    async fn a_plain_file_provider_reads_a_key_without_a_credential() {
        let store = Store::open_memory().await.unwrap();
        let sealer = sealer();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secrets.env");
        std::fs::write(&path, "DB/password=plain\n").unwrap();
        secrets::create(
            store.pool(),
            &NewProvider {
                name: "file",
                kind: Kind::LocalFile,
                auth_mode: "",
                sealed_credential: "",
                path: path.to_str().unwrap(),
                host: "",
                allowed_vaults: &["DB".to_owned()],
                allowed_items: &[],
                rate_limit_per_min: 30,
                created_by: None,
            },
        )
        .await
        .unwrap();

        let resolved = resolve(
            store.pool(),
            &sealer,
            "secret://file/DB/password",
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(resolved.value.expose(), "plain");
        store.close().await;
    }

    /// The fixture every KeePass test opens: a database pykeepass wrote.
    const KEEPASS_FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/test.kdbx");

    #[tokio::test]
    async fn a_keepass_reference_is_read_through_the_store() {
        let store = Store::open_memory().await.unwrap();
        let sealer = sealer();
        let sealed = sealer.seal("correct horse battery").unwrap();
        secrets::create(
            store.pool(),
            &NewProvider {
                name: "kp",
                kind: Kind::Keepass,
                auth_mode: "",
                sealed_credential: &sealed,
                path: KEEPASS_FIXTURE,
                host: "",
                // A KeePass group is the vault, as it is in Bitwarden, so the group is what the
                // allowlist grants and the entry path is what a reference names.
                allowed_vaults: &["apps".to_owned()],
                allowed_items: &[],
                rate_limit_per_min: 30,
                created_by: None,
            },
        )
        .await
        .unwrap();

        let value = resolve(
            store.pool(),
            &sealer,
            "secret://kp/apps/db-password#api_token",
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(value.value.expose(), "token-123");
        assert_eq!(
            check(store.pool(), &sealer, "kp").await.unwrap(),
            HealthStatus::Ok
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_keepass_health_check_refuses_a_file_that_is_not_a_database() {
        let store = Store::open_memory().await.unwrap();
        let sealer = sealer();
        // A record whose path is a file of the wrong kind is refused without a derivation.
        let wrong = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(wrong.path(), b"not a database").unwrap();
        let sealed = sealer.seal("correct horse battery").unwrap();
        secrets::create(
            store.pool(),
            &NewProvider {
                name: "kp",
                kind: Kind::Keepass,
                auth_mode: "",
                sealed_credential: &sealed,
                path: &wrong.path().to_string_lossy(),
                host: "",
                allowed_vaults: &[],
                allowed_items: &[],
                rate_limit_per_min: 30,
                created_by: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(
            check(store.pool(), &sealer, "kp").await.unwrap(),
            HealthStatus::Refused
        );
        store.close().await;
    }

    #[tokio::test]
    async fn an_aws_reference_reaches_its_backend() {
        // The dispatch, again: the AWS name check refuses this before a request is signed.
        let store = Store::open_memory().await.unwrap();
        let sealer = sealer();
        let sealed = sealer
            .seal(r#"{"access_key_id":"AKIA","secret_access_key":"s","region":"us-east-1"}"#)
            .unwrap();
        secrets::create(
            store.pool(),
            &NewProvider {
                name: "aws",
                kind: Kind::AwsSecretsManager,
                auth_mode: "",
                sealed_credential: &sealed,
                path: "",
                host: "127.0.0.1:1",
                allowed_vaults: &[],
                allowed_items: &["not a name".to_owned()],
                rate_limit_per_min: 30,
                created_by: None,
            },
        )
        .await
        .unwrap();
        let error = resolve(store.pool(), &sealer, "secret://aws/not a name", None, None)
            .await
            .unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)), "{error}");
        assert!(error.to_string().contains("cannot carry"), "{error}");
        assert_eq!(
            check(store.pool(), &sealer, "aws").await.unwrap(),
            HealthStatus::Ok
        );
        store.close().await;
    }

    #[tokio::test]
    async fn an_azure_reference_reaches_its_backend() {
        // The dispatch is what this proves: the reference is refused by the Azure backend's own
        // name check, so the call arrived there and built no request.
        let store = Store::open_memory().await.unwrap();
        let sealer = sealer();
        let sealed = sealer
            .seal(r#"{"tenant":"t","client_id":"a","client_secret":"s"}"#)
            .unwrap();
        secrets::create(
            store.pool(),
            &NewProvider {
                name: "kv",
                kind: Kind::AzureKeyVault,
                auth_mode: "",
                sealed_credential: &sealed,
                path: "",
                host: "127.0.0.1:1",
                allowed_vaults: &[],
                allowed_items: &["not a name".to_owned()],
                rate_limit_per_min: 30,
                created_by: None,
            },
        )
        .await
        .unwrap();
        let error = resolve(store.pool(), &sealer, "secret://kv/not a name", None, None)
            .await
            .unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)), "{error}");
        assert!(error.to_string().contains("letters, digits"), "{error}");
        // A complete record is what a check can prove for a backend that bills for a token.
        assert_eq!(
            check(store.pool(), &sealer, "kv").await.unwrap(),
            HealthStatus::Ok
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_bitwarden_reference_reaches_its_backend() {
        // The dispatch is what this proves: the reference is refused by the Bitwarden
        // backend's own shape check, so the call arrived there and built no request.
        let store = Store::open_memory().await.unwrap();
        let sealer = sealer();
        let sealed = sealer.seal("bw-token").unwrap();
        secrets::create(
            store.pool(),
            &NewProvider {
                name: "bw",
                kind: Kind::Bitwarden,
                auth_mode: "",
                sealed_credential: &sealed,
                path: "",
                host: "127.0.0.1:1",
                allowed_vaults: &[],
                allowed_items: &["not-a-uuid".to_owned()],
                rate_limit_per_min: 30,
                created_by: None,
            },
        )
        .await
        .unwrap();
        let error = resolve(store.pool(), &sealer, "secret://bw/not-a-uuid", None, None)
            .await
            .unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)), "{error}");
        assert!(error.to_string().contains("UUID"), "{error}");
        // A complete record is what a check can prove for this backend.
        assert_eq!(
            check(store.pool(), &sealer, "bw").await.unwrap(),
            HealthStatus::Ok
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_check_records_an_age_provider_as_ok() {
        let store = Store::open_memory().await.unwrap();
        let sealer = sealer();
        let dir = tempfile::tempdir().unwrap();
        let identity = age::x25519::Identity::generate();
        let path = write_age_file(dir.path(), &identity, "DB/password=x\n");
        age_provider(store.pool(), &sealer, &path, &["DB".to_owned()], &identity).await;

        let status = check(store.pool(), &sealer, "team").await.unwrap();
        let health = secrets::latest_health(store.pool(), "team")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(status, HealthStatus::Ok, "{health:?}");
        assert_eq!(health.status, HealthStatus::Ok);
        store.close().await;
    }

    #[tokio::test]
    async fn a_provider_budget_refuses_the_second_call_in_a_minute() {
        let store = Store::open_memory().await.unwrap();
        let sealer = sealer();
        let dir = tempfile::tempdir().unwrap();
        let identity = age::x25519::Identity::generate();
        let path = write_age_file(dir.path(), &identity, "DB/password=x\n");
        let secret = identity.to_string();
        let sealed = sealer.seal(secret.expose_secret()).unwrap();
        secrets::create(
            store.pool(),
            &NewProvider {
                name: "rate",
                kind: Kind::Age,
                auth_mode: "",
                sealed_credential: &sealed,
                path: path.to_str().unwrap(),
                host: "",
                allowed_vaults: &["DB".to_owned()],
                allowed_items: &[],
                rate_limit_per_min: 1,
                created_by: None,
            },
        )
        .await
        .unwrap();

        assert!(
            resolve(
                store.pool(),
                &sealer,
                "secret://rate/DB/password",
                None,
                None
            )
            .await
            .is_ok()
        );
        let error = resolve(
            store.pool(),
            &sealer,
            "secret://rate/DB/password",
            None,
            None,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("rate limit"), "{error}");
        store.close().await;
    }
}
