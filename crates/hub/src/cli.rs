//! The subcommands.

use std::io::Read;
use std::path::PathBuf;

use aerie_core::{AerieError, Result};
use aerie_policy::PolicyBundle;
use aerie_store::{
    BundleStatus, Store, append_audit, bootstrap_owner, current_owner, record_policy_bundle,
    record_prompt_bundle, verify_chain,
};
use clap::{Parser, Subcommand};
use serde_json::json;

/// The hub command line.
#[derive(Debug, Parser)]
#[command(name = "aerie-hub", version, about = "The Aerie control plane")]
pub struct Cli {
    /// The data directory. The database and the master key live here.
    #[arg(long, env = "AERIE_DATA_DIR", global = true, default_value = "./data")]
    pub data_dir: PathBuf,
    /// The subcommand.
    #[command(subcommand)]
    pub command: Command,
}

/// The hub subcommands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Storage commands.
    Store {
        /// The storage action.
        #[command(subcommand)]
        action: StoreAction,
    },
    /// Audit commands.
    Audit {
        /// The audit action.
        #[command(subcommand)]
        action: AuditAction,
    },
}

/// Storage actions.
#[derive(Debug, Subcommand)]
pub enum StoreAction {
    /// Create the owner and the default workspace, then show the state.
    Init {
        /// The owner name.
        #[arg(long, default_value = "owner")]
        owner: String,
        /// Read the password from standard input. Never pass it as an argument.
        #[arg(long)]
        password_stdin: bool,
    },
    /// Show the stored state.
    Status,
}

/// Audit actions.
#[derive(Debug, Subcommand)]
pub enum AuditAction {
    /// Verify the hash chain.
    Verify,
}

impl Cli {
    /// Runs the command.
    ///
    /// # Errors
    ///
    /// Returns the first error from storage, input, or the audit check. A
    /// failed audit check is an error, so a caller cannot ignore it.
    pub fn run(self) -> Result<()> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| AerieError::Internal(format!("runtime: {e}")))?;
        runtime.block_on(self.run_async())
    }

    async fn run_async(self) -> Result<()> {
        std::fs::create_dir_all(&self.data_dir)
            .map_err(|e| AerieError::Storage(format!("data directory: {e}")))?;
        let path = self.data_dir.join("aerie.db");
        let store = Store::open(&path).await?;
        match self.command {
            Command::Store {
                action:
                    StoreAction::Init {
                        owner,
                        password_stdin,
                    },
            } => {
                if !password_stdin {
                    return Err(AerieError::Invalid(
                        "pass --password-stdin; a password on the command line leaks to the process list"
                            .to_owned(),
                    ));
                }
                let mut password = String::new();
                std::io::stdin()
                    .read_to_string(&mut password)
                    .map_err(|e| AerieError::Invalid(format!("read password: {e}")))?;
                let password = password.trim_end_matches(['\n', '\r']).to_owned();
                let created = bootstrap_owner(store.pool(), &owner, &password, "Default").await?;
                let hash = append_audit(
                    store.pool(),
                    Some(&created.user_id.to_string()),
                    None,
                    "setup.owner_created",
                    &json!({"workspace_id": created.workspace_id.to_string()}),
                )
                .await?;
                let (policy_hash, prompt_hash) = register_bundles(store.pool()).await?;
                append_audit(
                    store.pool(),
                    Some(&created.user_id.to_string()),
                    None,
                    "setup.bundles_registered",
                    &json!({"policy": policy_hash, "prompt": prompt_hash}),
                )
                .await?;
                tracing::info!(
                    user_id = %created.user_id,
                    workspace_id = %created.workspace_id,
                    audit_hash = %hash,
                    "owner created"
                );
                Ok(())
            }
            Command::Store {
                action: StoreAction::Status,
            } => {
                let owner = current_owner(store.pool()).await?;
                let schema_version = store.schema_version().await?;
                tracing::info!(
                    user_id = %owner.user_id,
                    workspace_id = %owner.workspace_id,
                    schema_version,
                    "store is ready"
                );
                Ok(())
            }
            Command::Audit {
                action: AuditAction::Verify,
            } => {
                let report = verify_chain(store.pool()).await?;
                tracing::info!(
                    count = report.count,
                    ok = report.ok,
                    head_hash = %report.head_hash,
                    "audit chain checked"
                );
                if report.ok {
                    Ok(())
                } else {
                    Err(AerieError::Storage(format!(
                        "the audit chain is broken at row {:?}",
                        report.first_bad_id
                    )))
                }
            }
        }
    }
}

/// Registers the policy and prompt bundles that ship with this build.
///
/// The hash comes from the file, so a run can prove which bundle it used.
async fn register_bundles(pool: &sqlx::SqlitePool) -> Result<(String, String)> {
    let policy_text = include_str!("../../../bundles/policy/default-1.0.0.json");
    let bundle = PolicyBundle::from_json(policy_text)?;
    let policy_hash = bundle.sha256_hex()?;
    record_policy_bundle(
        pool,
        &bundle.bundle,
        &bundle.version,
        &policy_hash,
        BundleStatus::Applied,
    )
    .await?;

    let prompt_text = include_str!("../../../bundles/prompts/planner-1.0.0.md");
    let prompt_hash = aerie_core::hash::sha256_hex(prompt_text.as_bytes());
    record_prompt_bundle(
        pool,
        "planner",
        "1.0.0",
        &prompt_hash,
        BundleStatus::Applied,
    )
    .await?;
    Ok((policy_hash, prompt_hash))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;

    #[tokio::test]
    async fn init_then_status_then_verify() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("aerie.db")).await.unwrap();
        let owner = bootstrap_owner(store.pool(), "owner", "a long password 1", "Default")
            .await
            .unwrap();
        append_audit(
            store.pool(),
            Some(&owner.user_id.to_string()),
            None,
            "setup",
            &json!({}),
        )
        .await
        .unwrap();
        let report = verify_chain(store.pool()).await.unwrap();
        assert!(report.ok);
        store.close().await;
    }

    #[test]
    fn a_password_argument_is_refused() {
        let cli = Cli {
            data_dir: PathBuf::from("/tmp/aerie-test"),
            command: Command::Store {
                action: StoreAction::Init {
                    owner: "owner".to_owned(),
                    password_stdin: false,
                },
            },
        };
        assert!(cli.run().is_err());
    }
}
