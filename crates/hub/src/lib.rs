//! The Aerie hub as a library.
//!
//! The binary in `main.rs` is the command line. This crate root exists so that a second
//! front end — the native desktop application — can start the same hub in its own process
//! instead of shelling out to a command, which is what a person setting the product up
//! should never have to do (ADR 0030).
//!
//! Nothing about the safety of the system changes with the caller: every module below
//! enforces its own controls, and the desktop front end reaches the hub through the same
//! API surface a remote client uses, on loopback.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)
)]

pub mod admin;
pub mod admin_api;
pub mod api;
pub mod ask;
pub mod audit_export;
pub mod aws;
pub mod azure;
pub mod bitwarden;
pub mod board;
pub mod broker;
pub mod caldav;
pub mod cancel;
pub mod captures;
pub mod checklist;
pub mod cli;
pub mod collaboration;
pub mod connector;
pub mod connector_adapters;
pub mod connector_transports;
pub mod connectors;
pub mod conversations;
pub mod cron;
pub mod deferred;
pub mod deferred_panel;
pub mod dispatch;
pub mod escalation;
pub mod federation;
pub mod gcp;
pub mod git_host;
pub mod handoffs;
pub mod holdout;
pub mod hooks;
pub mod http;
pub mod hub_lease;
pub mod imap;
pub mod inject;
pub mod keepass;
pub mod lab;
pub mod limits;
pub mod management;
pub mod memory_index;
pub mod memory_panel;
pub mod model_choice;
pub mod notify;
pub mod notify_rules;
pub mod onepassword;
pub mod packs;
pub mod planner;
pub mod plugin_tools;
pub mod poll;
pub mod privileges;
pub mod profile;
pub mod prompt;
pub mod provider;
pub mod provider_config;
pub mod provider_grants;
pub mod reasoning;
pub mod reviews;
pub mod route;
pub mod routine;
pub mod rules;
pub mod scheduler;
pub mod schema;
pub mod secret_leases;
pub mod secret_provider;
pub mod secrets;
pub mod session;
pub mod setup;
pub mod shared_workspace;
pub mod smtp;
pub mod squad;
pub mod subtask;
pub mod supervisor;
pub mod tailscale;
pub mod tasks;
pub mod tls;
pub mod tools;
pub mod trace;
pub mod transport;
pub mod vault;
pub mod whatif;
pub mod workspace;
