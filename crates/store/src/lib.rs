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
//!
//! SQL text is a literal or is assembled from compile-time constants only. sqlx
//! 0.9 refuses a non-`'static` string from `query`, so where the store builds one
//! from a column list or an internal table name it wraps it in
//! [`sqlx::AssertSqlSafe`]; every value in those statements is still bound.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)
)]

pub mod accounts;
pub mod api_approvals;
pub mod api_keys;
pub mod approvals;
pub mod artefacts;
pub mod audit;
pub mod auth;
pub mod backup;
pub mod board;
pub mod bootstrap;
pub mod bot_limits;
pub mod bots;
pub mod bundles;
pub mod calendar;
pub mod capabilities;
pub mod collaboration;
pub mod commit_status;
pub mod connector_adapters;
pub mod connectors;
pub mod context;
pub mod conversations;
pub mod cost_anomaly;
pub mod criteria;
pub mod criteria_gap;
pub mod deferred;
pub mod desktop;
pub mod desktop_notifications;
pub mod enrolment;
pub mod evidence;
pub mod families;
pub mod federation;
pub mod fleet;
pub mod grants;
pub mod handoffs;
pub mod holdout;
pub mod hub_keys;
pub mod jobs;
pub mod kdf;
pub mod keys;
#[cfg(feature = "keystore")]
pub mod keystore;
pub mod lab;
pub mod leases;
pub mod mail;
pub mod mailbox;
pub mod mailbox_grants;
pub mod mailbox_groups;
pub mod management;
pub mod master_key;
pub mod membership;
pub mod memory;
pub mod message_queue;
pub mod model_fit;
pub mod model_roles;
pub mod notification_channels;
pub mod notification_rules;
pub mod packs;
pub mod passkey;
pub mod peer_grants;
pub mod peer_requests;
pub mod peer_tokens;
pub mod persist_approvals;
pub mod pki;
pub mod plugins;
pub mod pool;
pub mod prices;
pub mod privileges;
pub mod profiles;
pub mod project_fit;
pub mod projects;
pub mod provider_headers;
pub mod provider_keys;
pub mod provider_model_reasoning;
pub mod providers;
pub mod recovery;
pub mod reservation;
pub mod residency;
pub mod retrospective;
pub mod reviewer_bindings;
pub mod reviews;
pub mod routines;
pub mod routing;
pub mod rules;
pub mod run_events;
pub mod schedules;
pub mod secret_leases;
pub mod secret_store;
pub mod secrets;
pub mod settings;
pub mod setup_tokens;
pub mod squad_workspace;
pub mod squads;
pub mod subtasks;
pub mod tailnet;
pub mod tasks;
pub mod teams;
pub mod term;
#[cfg(feature = "tpm")]
pub mod tpm;
pub mod triggers;
pub mod unclassified;
pub mod usage_events;
pub mod users;
pub mod vault;
pub mod workflow;

pub use audit::{AuditVerification, append_audit, verify_chain};
pub use bootstrap::{Bootstrap, bootstrap_owner, bootstrap_owner_without_password, current_owner};
pub use bundles::{BundleStatus, record_policy_bundle, record_prompt_bundle, start_run};
pub use keys::{ClassKeyring, KeyClass, KeyState};
pub use master_key::{Availability, KeyMethod};
pub use pool::Store;
pub use recovery::RecoveryKey;
pub use secret_store::{MasterKey, SecretStore};
pub use term::Term;

/// Helpers for tests in other crates.
///
/// A crate-visible fixture builder keeps every test insert in one place, so a
/// schema change breaks one file instead of ten.
pub mod test_support {
    use sqlx::AnyPool;

    /// Returns the identifier of the newest job, when one exists.
    ///
    /// # Errors
    ///
    /// Returns [`crate::AerieError::Storage`] when the query fails.
    pub async fn newest_job_id(pool: &AnyPool) -> Result<String, sqlx::Error> {
        let id: String =
            sqlx::query_scalar("SELECT id FROM jobs ORDER BY created_at DESC, id DESC LIMIT 1")
                .fetch_one(pool)
                .await?;
        Ok(id)
    }

    /// Returns the number of jobs.
    pub async fn job_count(pool: &AnyPool) -> i64 {
        sqlx::query_scalar("SELECT COUNT(*) FROM jobs")
            .fetch_one(pool)
            .await
            .unwrap_or(0)
    }

    /// Inserts an active machine with a generated secret hash.
    pub async fn insert_machine(pool: &AnyPool, machine_id: &str) {
        let _ = sqlx::query(
            "INSERT INTO machines (id, name, hostname, os, arch, agent_version, status, created_at) \
             VALUES ($1, 'test', 'host', 'linux', 'x86_64', '0', 'active', 0)",
        )
        .bind(machine_id)
        .execute(pool)
        .await;
    }
}
