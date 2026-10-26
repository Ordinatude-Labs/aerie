//! An nftables egress allowlist for a job network namespace.
//!
//! The ruleset drops input and output by default, allows loopback and
//! established traffic, and accepts only the approved address and port pairs.
//! Each pair gets one TCP rule and one UDP rule, because the allowlist holds no
//! protocol field.
//!
//! A job that asks for an allowlist and does not get these rules must not run.
//! Every function here therefore returns an error rather than a partial result.

use std::fmt::Write as _;
use std::io::Write as _;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use aerie_core::{AerieError, Result};
use serde::{Deserialize, Serialize};

/// The destinations that an approved job may reach.
///
/// The JSON form is an object such as
/// `{"addresses": ["10.0.0.5"], "ports": [443]}`. An address is parsed as an
/// [`IpAddr`], so a malformed address stops the config load.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Allowlist {
    /// The approved addresses.
    #[serde(default)]
    pub addresses: Vec<IpAddr>,
    /// The approved ports. They apply to TCP and UDP.
    #[serde(default)]
    pub ports: Vec<u16>,
}

impl Allowlist {
    /// Returns true when the allowlist yields no destination rule.
    ///
    /// An address without a port, or a port without an address, is empty
    /// because it cannot produce a pair.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.addresses.is_empty() || self.ports.is_empty()
    }

    /// Checks that the list can form a destination pair.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] when the list names addresses but no
    /// ports, or ports but no addresses. Such a list cannot produce a rule, so
    /// a job must not start with it.
    pub fn validate(&self) -> Result<()> {
        if self.addresses.is_empty() == self.ports.is_empty() {
            return Ok(());
        }
        Err(AerieError::Config(
            "`network_allowlist` needs both `addresses` and `ports`; a list with one side only cannot form a destination"
                .to_owned(),
        ))
    }
}

/// Returns the nftables ruleset for one network namespace.
///
/// The ruleset sets `policy drop` on input and output, allows `lo`, allows
/// established and related packets, and then accepts each address and port
/// pair for TCP and UDP. A final `counter` rule in each chain makes a dropped
/// packet visible.
#[must_use]
pub fn render(allowlist: &Allowlist) -> String {
    let mut ruleset = String::new();
    ruleset.push_str("table inet aerie_egress {\n");
    ruleset.push_str("  chain input {\n");
    ruleset.push_str("    type filter hook input priority 0; policy drop;\n");
    ruleset.push_str("    iif lo accept\n");
    ruleset.push_str("    ct state established,related accept\n");
    ruleset.push_str("    counter\n");
    ruleset.push_str("  }\n");
    ruleset.push_str("  chain output {\n");
    ruleset.push_str("    type filter hook output priority 0; policy drop;\n");
    ruleset.push_str("    oif lo accept\n");
    ruleset.push_str("    ct state established,related accept\n");
    for address in &allowlist.addresses {
        let family = if address.is_ipv4() { "ip" } else { "ip6" };
        for port in &allowlist.ports {
            // Both protocols, because the approval names a port and not a
            // protocol. A destination that must stay TCP only is a separate
            // model change.
            for protocol in ["tcp", "udp"] {
                let _ = writeln!(
                    ruleset,
                    "    {family} daddr {address} {protocol} dport {port} accept"
                );
            }
        }
    }
    ruleset.push_str("    counter\n");
    ruleset.push_str("  }\n");
    ruleset.push_str("}\n");
    ruleset
}

/// Applies the ruleset to the current network namespace.
///
/// This function changes the namespace that calls it. A caller must already be
/// inside the job namespace; the agent process must never call it, because that
/// would drop the host network.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when `nft` is missing or the allowlist is
/// empty, and [`AerieError::PolicyDenied`] when `nft` refuses the ruleset. The
/// caller then has no allowlist and must treat the job as denied.
#[allow(dead_code)] // Reserved for a caller that runs inside the namespace.
pub fn apply(allowlist: &Allowlist) -> Result<()> {
    ensure_available()?;
    let ruleset = checked(allowlist)?;
    let file = RulesetFile::write(&ruleset)?;
    run_nft(file.path())
}

/// Returns an error when `nft` cannot be started.
pub(crate) fn ensure_available() -> Result<()> {
    match Command::new("nft")
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
    {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(AerieError::Config(format!(
            "nft --version exited with {status}, so a job cannot get an egress allowlist"
        ))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(AerieError::Config(
            "nft is not installed, so a job cannot get an egress allowlist".to_owned(),
        )),
        Err(error) => Err(AerieError::Config(format!("cannot run nft: {error}"))),
    }
}

/// Writes the ruleset to a private file and returns the path.
///
/// The file stays on disk until the shell script that runs `nft` removes it.
/// The path is generated here, never from a caller.
pub(crate) fn prepare(allowlist: &Allowlist) -> Result<PathBuf> {
    let ruleset = checked(allowlist)?;
    let file = RulesetFile::write(&ruleset)?;
    Ok(file.keep())
}

fn checked(allowlist: &Allowlist) -> Result<String> {
    if allowlist.is_empty() {
        return Err(AerieError::Config(
            "the egress allowlist has no address and port pair".to_owned(),
        ));
    }
    Ok(render(allowlist))
}

fn run_nft(path: &Path) -> Result<()> {
    let output = Command::new("nft")
        .arg("-f")
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                AerieError::Config(
                    "nft is not installed, so the allowlist was not applied".to_owned(),
                )
            } else {
                AerieError::Config(format!("cannot run nft: {error}"))
            }
        })?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let reason = stderr.lines().next().unwrap_or("no message").trim();
    Err(AerieError::PolicyDenied(format!(
        "nft refused the egress allowlist: {reason}"
    )))
}

/// A ruleset file with mode `0600`.
struct RulesetFile {
    path: PathBuf,
    keep: bool,
}

impl RulesetFile {
    fn write(ruleset: &str) -> Result<Self> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "aerie-egress-{}-{sequence}.nft",
            std::process::id()
        ));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut file = options.open(&path).map_err(|error| {
            AerieError::Config(format!("cannot create the egress ruleset file: {error}"))
        })?;
        file.write_all(ruleset.as_bytes()).map_err(|error| {
            AerieError::Config(format!("cannot write the egress ruleset file: {error}"))
        })?;
        Ok(Self { path, keep: false })
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn keep(mut self) -> PathBuf {
        self.keep = true;
        self.path.clone()
    }
}

impl Drop for RulesetFile {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(addresses: &[&str], ports: &[u16]) -> Allowlist {
        Allowlist {
            addresses: addresses
                .iter()
                .map(|address| address.parse().unwrap())
                .collect(),
            ports: ports.to_vec(),
        }
    }

    #[test]
    fn the_policy_drops_both_directions() {
        let ruleset = render(&list(&["192.0.2.10"], &[443]));
        assert!(ruleset.contains("type filter hook input priority 0; policy drop;"));
        assert!(ruleset.contains("type filter hook output priority 0; policy drop;"));
    }

    #[test]
    fn loopback_and_established_are_allowed() {
        let ruleset = render(&list(&["192.0.2.10"], &[443]));
        assert!(ruleset.contains("iif lo accept"));
        assert!(ruleset.contains("oif lo accept"));
        assert!(ruleset.contains("ct state established,related accept"));
    }

    #[test]
    fn one_rule_per_address_port_and_protocol() {
        let ruleset = render(&list(&["192.0.2.10"], &[443, 8443]));
        assert!(ruleset.contains("ip daddr 192.0.2.10 tcp dport 443 accept"));
        assert!(ruleset.contains("ip daddr 192.0.2.10 udp dport 443 accept"));
        assert!(ruleset.contains("ip daddr 192.0.2.10 tcp dport 8443 accept"));
        assert!(ruleset.contains("ip daddr 192.0.2.10 udp dport 8443 accept"));
        assert_eq!(
            ruleset
                .lines()
                .filter(|line| line.trim_start().starts_with("ip daddr"))
                .count(),
            4
        );
    }

    #[test]
    fn a_v6_address_uses_ip6() {
        let ruleset = render(&list(&["2001:db8::1"], &[443]));
        assert!(ruleset.contains("ip6 daddr 2001:db8::1 tcp dport 443 accept"));
        assert!(ruleset.contains("ip6 daddr 2001:db8::1 udp dport 443 accept"));
        assert!(!ruleset.contains("ip daddr 2001:db8::1"));
    }

    #[test]
    fn each_chain_ends_with_a_counter_for_drops() {
        let ruleset = render(&list(&["192.0.2.10"], &[443]));
        let lines: Vec<&str> = ruleset.lines().collect();
        // The last chain closes with `}`, then the table closes with `}`.
        assert_eq!(lines[lines.len() - 1], "}");
        assert_eq!(lines[lines.len() - 2], "  }");
        assert_eq!(lines[lines.len() - 3], "    counter");
        let input_end = ruleset.find("  chain output").unwrap();
        let input = &ruleset[..input_end];
        let mut input_lines = input.lines().rev();
        assert_eq!(input_lines.next().unwrap().trim(), "}");
        assert_eq!(input_lines.next().unwrap().trim(), "counter");
    }

    #[test]
    fn an_empty_allowlist_reports_empty() {
        assert!(Allowlist::default().is_empty());
        assert!(list(&[], &[443]).is_empty());
        assert!(list(&["192.0.2.10"], &[]).is_empty());
        assert!(!list(&["192.0.2.10"], &[443]).is_empty());
    }

    #[test]
    fn apply_refuses_an_empty_allowlist() {
        let error = apply(&Allowlist::default()).unwrap_err();
        assert_eq!(error.code(), "config");
    }

    #[test]
    fn a_ruleset_file_is_private_and_removed() {
        let file = RulesetFile::write("table inet aerie_egress {}\n").unwrap();
        let path = file.path().to_path_buf();
        assert!(path.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        drop(file);
        assert!(!path.exists());
    }
}
