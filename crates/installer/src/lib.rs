//! Guided installer, doctor, and service units.
//!
//! Phase 0 holds the safety checks that the installer must pass. The wizard and
//! the service units land in Phase 2.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)
)]

use std::net::{IpAddr, SocketAddr};

use aerie_core::{AerieError, Result};

pub mod apply;
pub mod doctor;
pub mod https;
pub mod plan;
pub mod preflight;
pub mod prompt;
pub mod signature;
pub mod tailscale;
pub mod verify;

/// A bind address with its transport facts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BindCheck {
    /// The address that the hub will bind.
    pub address: SocketAddr,
    /// True when the hub holds a certificate and a key.
    pub tls: bool,
    /// True only for local development. It is never the default.
    pub allow_insecure_remote: bool,
}

/// Checks that a bind is safe.
///
/// The hub binds to loopback by default. A remote bind needs TLS. A plaintext
/// remote bind needs the explicit development flag, and the hub logs a warning.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the bind would expose plaintext traffic
/// on a non-loopback address.
pub fn check_bind(bind: BindCheck) -> Result<()> {
    let loopback = match bind.address.ip() {
        IpAddr::V4(ip) => ip.is_loopback(),
        IpAddr::V6(ip) => ip.is_loopback(),
    };
    if loopback || bind.tls {
        return Ok(());
    }
    if bind.allow_insecure_remote {
        return Ok(());
    }
    Err(AerieError::Config(format!(
        "refusing to bind {} without TLS; use loopback, add a certificate, or set allow_insecure_remote for local development",
        bind.address
    )))
}

/// Returns the status of a secret file mode.
///
/// A secret file must be readable by its owner only. The check runs on Unix.
#[must_use]
pub const fn secret_file_mode_ok(mode: u32) -> bool {
    mode & 0o077 == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bind(address: &str, tls: bool) -> BindCheck {
        BindCheck {
            address: address.parse().unwrap(),
            tls,
            allow_insecure_remote: false,
        }
    }

    #[test]
    fn loopback_needs_no_tls() {
        assert!(check_bind(bind("127.0.0.1:8787", false)).is_ok());
        assert!(check_bind(bind("[::1]:8787", false)).is_ok());
    }

    #[test]
    fn remote_needs_tls() {
        assert!(check_bind(bind("0.0.0.0:8787", true)).is_ok());
        assert!(check_bind(bind("0.0.0.0:8787", false)).is_err());
    }

    #[test]
    fn the_development_flag_is_explicit() {
        let mut check = bind("0.0.0.0:8787", false);
        check.allow_insecure_remote = true;
        assert!(check_bind(check).is_ok());
    }

    #[test]
    fn secret_mode_must_be_0600() {
        assert!(secret_file_mode_ok(0o600));
        assert!(secret_file_mode_ok(0o400));
        assert!(!secret_file_mode_ok(0o640));
        assert!(!secret_file_mode_ok(0o644));
    }
}
