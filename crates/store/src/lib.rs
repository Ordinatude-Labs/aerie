//! SQLite storage for Aerie.
//!
//! The store owns four things in Phase 0:
//!
//! - the schema, through `sqlx` migrations;
//! - the single owner and the one default workspace;
//! - the append-only audit log with a SHA-256 hash chain;
//! - the encrypted secret store, with AES-256-GCM under a master key.
//!
//! Every function takes a pool. The caller decides the transaction boundary.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)
)]

pub mod audit;
pub mod auth;
pub mod bootstrap;
pub mod bundles;
pub mod keys;
#[cfg(feature = "keystore")]
pub mod keystore;
pub mod master_key;
pub mod passkey;
pub mod pool;
pub mod recovery;
pub mod secret_store;
#[cfg(feature = "tpm")]
pub mod tpm;

pub use audit::{AuditVerification, append_audit, verify_chain};
pub use bootstrap::{Bootstrap, bootstrap_owner, current_owner};
pub use bundles::{BundleStatus, record_policy_bundle, record_prompt_bundle, start_run};
pub use keys::{ClassKeyring, KeyClass, KeyState};
pub use master_key::{Availability, KeyMethod};
pub use pool::Store;
pub use recovery::RecoveryKey;
pub use secret_store::{MasterKey, SecretStore};
