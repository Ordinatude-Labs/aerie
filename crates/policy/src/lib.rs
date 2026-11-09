//! Policy for Aerie.
//!
//! The policy engine answers one question: may this action run, and what does
//! it cost the user in attention? It runs outside the model. The hub makes the
//! first decision and the agent repeats it before it acts, so a hub bug or a
//! forged hub message cannot bypass the local check.
//!
//! The module set:
//!
//! - [`risk`]: the R0 to R3 classes and their approval rules.
//! - [`capability`]: the explicit capability set and its defaults.
//! - [`mode`]: the four policy modes, which control only R0 and R1.
//! - [`classifier`]: a conservative command classifier.
//! - [`paths`]: protected paths, persistence paths, and root containment.
//! - [`action`]: the canonical action descriptor and its hash.
//! - [`grant`]: the signed, single-use approval grant.
//! - [`tools`]: the risk class of each tool the assistant may call.
//! - [`bundle`]: a versioned policy bundle with a content hash.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)
)]

pub mod action;
pub mod bundle;
pub mod capability;
pub mod classifier;
pub mod decision;
pub mod engine;
pub mod grant;
pub mod hmac;
pub mod mode;
pub mod paths;
pub mod risk;
pub mod tools;

pub use action::{ActionDescriptor, NetworkPolicy};
pub use bundle::PolicyBundle;
pub use capability::{Capability, CapabilitySet};
pub use classifier::{Classified, ClassifyContext, classify_argv, classify_shell};
pub use decision::Decision;
pub use engine::{NETWORK_BINARIES, PolicyEngine, Request, exec_capability, needed_capabilities};
pub use grant::{ApprovalGrant, GrantError, GrantLedger};
pub use mode::PolicyMode;
pub use risk::RiskClass;
