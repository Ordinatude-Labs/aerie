//! Tailscale detection and the checks that an install must pass.
//!
//! The installer asks the local `tailscale` binary what it knows, rather than
//! guessing from DNS or from an interface name. Three facts decide the next
//! step: the backend state, whether MagicDNS gives this host a name that the
//! tailnet resolves, and whether Funnel is on.
//!
//! Funnel is refused. Funnel publishes to the public internet, and Aerie is a
//! private control plane; an operator who wants it can run it, but the installer
//! will not do it by accident.

use std::path::Path;
use std::process::Command;

use aerie_core::{AerieError, Result};
use serde::Deserialize;

/// The state of the local tailscaled.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Backend {
    /// The node is up and has an address.
    Running,
    /// The node is installed and not logged in.
    NeedsLogin,
    /// The node is installed and stopped.
    Stopped,
    /// Another state that the installer does not act on.
    Other,
}

impl Backend {
    fn parse(text: &str) -> Self {
        match text {
            "Running" => Self::Running,
            "NeedsLogin" => Self::NeedsLogin,
            "Stopped" => Self::Stopped,
            _ => Self::Other,
        }
    }

    /// Returns the name that the status output uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::NeedsLogin => "NeedsLogin",
            Self::Stopped => "Stopped",
            Self::Other => "Other",
        }
    }
}

/// The facts that the installer reads from `tailscale status --json`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Tailnet {
    /// The backend state.
    pub backend: Backend,
    /// The MagicDNS name of this host, without the trailing dot.
    pub dns_name: Option<String>,
    /// The tailnet suffix, for example `tailnet.ts.net`.
    pub magic_dns_suffix: Option<String>,
    /// The certificate domains that the coordination server allows.
    pub cert_domains: Vec<String>,
    /// The tailscale version.
    pub version: Option<String>,
    /// The addresses that the tailnet assigned.
    pub addresses: Vec<String>,
}

/// What the installer needs to know about the local node.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Readiness {
    /// The parsed status.
    pub tailnet: Tailnet,
    /// True when the node holds a certificate for its own name.
    pub has_certificate: bool,
    /// True when Funnel is enabled for this node.
    pub funnel: bool,
}

impl Readiness {
    /// Returns the reason that the installer cannot use this node, if any.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] when the node needs a login, has no
    /// MagicDNS name, has no certificate, or has Funnel enabled.
    pub fn blocker(&self) -> Result<()> {
        match self.tailnet.backend {
            Backend::Running => {}
            other => {
                return Err(AerieError::Config(format!(
                    "tailscale is {}; run `tailscale up` and sign in",
                    other.as_str()
                )));
            }
        }
        if self.tailnet.dns_name.is_none() {
            return Err(AerieError::Config(
                "this host has no MagicDNS name; enable MagicDNS in the tailnet".to_owned(),
            ));
        }
        if !self.has_certificate {
            return Err(AerieError::Config(
                "this host has no HTTPS certificate; enable HTTPS certificates in the tailnet"
                    .to_owned(),
            ));
        }
        if self.funnel {
            return Err(AerieError::Config(
                "Funnel is enabled for this host; Aerie is private and Funnel publishes it"
                    .to_owned(),
            ));
        }
        Ok(())
    }

    /// Returns the HTTPS base URL that the hub will be served at.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] when the node has no name.
    pub fn base_url(&self) -> Result<String> {
        let name = self
            .tailnet
            .dns_name
            .as_deref()
            .ok_or_else(|| AerieError::Config("this host has no MagicDNS name".to_owned()))?;
        Ok(format!("https://{name}"))
    }
}

#[derive(Debug, Deserialize)]
struct StatusJson {
    #[serde(rename = "BackendState", default)]
    backend_state: String,
    #[serde(rename = "MagicDNSSuffix", default)]
    magic_dns_suffix: Option<String>,
    #[serde(rename = "Version", default)]
    version: Option<String>,
    #[serde(rename = "Self", default)]
    own: Option<OwnNode>,
    #[serde(rename = "CertDomains", default)]
    cert_domains: Option<Vec<String>>,
    #[serde(rename = "AllowFunnel", default)]
    allow_funnel: Option<std::collections::BTreeMap<String, bool>>,
}

#[derive(Debug, Deserialize)]
struct OwnNode {
    #[serde(rename = "DNSName", default)]
    dns_name: Option<String>,
    #[serde(rename = "TailscaleIPs", default)]
    addresses: Option<Vec<String>>,
}

/// Parses the output of `tailscale status --json`.
///
/// # Errors
///
/// Returns [`AerieError::Protocol`] when the text is not the expected JSON.
pub fn parse_status(text: &str) -> Result<Readiness> {
    let status: StatusJson = serde_json::from_str(text)
        .map_err(|e| AerieError::Protocol(format!("tailscale status: {e}")))?;
    let own = status.own.unwrap_or(OwnNode {
        dns_name: None,
        addresses: None,
    });
    let dns_name = own
        .dns_name
        .map(|name| name.trim_end_matches('.').to_owned())
        .filter(|name| !name.is_empty());
    let cert_domains = status.cert_domains.unwrap_or_default();
    let has_certificate = match &dns_name {
        Some(name) => cert_domains.iter().any(|domain| domain == name),
        None => false,
    };
    let funnel = status
        .allow_funnel
        .map(|map| map.values().any(|allowed| *allowed))
        .unwrap_or(false);
    Ok(Readiness {
        tailnet: Tailnet {
            backend: Backend::parse(&status.backend_state),
            dns_name,
            magic_dns_suffix: status.magic_dns_suffix,
            cert_domains,
            version: status.version,
            addresses: own.addresses.unwrap_or_default(),
        },
        has_certificate,
        funnel,
    })
}

/// Runs `tailscale status --json` and parses the result.
///
/// The command is an argument vector, never a shell string, and it takes no
/// secret.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the binary is not installed, and
/// [`AerieError::Protocol`] when the output is not the expected JSON.
pub fn detect() -> Result<Readiness> {
    let output = Command::new("tailscale")
        .args(["status", "--json"])
        .output()
        .map_err(|e| AerieError::NotFound(format!("the tailscale binary is not available: {e}")))?;
    if !output.status.success() {
        return Err(AerieError::Config(format!(
            "`tailscale status` failed with {}",
            output.status
        )));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    parse_status(&text)
}

/// Returns the argument vector that publishes the hub over the tailnet.
///
/// `tailscale serve` terminates TLS with the node certificate and forwards to
/// the loopback port, so the hub keeps its loopback bind and the tailnet carries
/// the encryption.
#[must_use]
pub fn serve_args(port: u16) -> Vec<String> {
    vec![
        "serve".to_owned(),
        "--bg".to_owned(),
        format!("http://127.0.0.1:{port}"),
    ]
}

/// Returns the argument vector that removes the serve mapping.
#[must_use]
pub fn unserve_args() -> Vec<String> {
    vec!["serve".to_owned(), "reset".to_owned()]
}

/// Publishes the loopback hub over the tailnet.
///
/// This call changes the tailnet: it adds a serve mapping on the local node.
/// The installer asks the operator before it calls this function.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when `tailscale` is missing or exits with a
/// non-zero status. The message holds the output from `tailscale`.
pub fn serve(port: u16) -> Result<()> {
    run(&serve_args(port)).map(|_| ())
}

/// Runs `tailscale serve status` and returns its output.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when `tailscale` is missing or exits with a
/// non-zero status. The message holds the output from `tailscale`.
pub fn serve_status() -> Result<String> {
    run(&["serve".to_owned(), "status".to_owned()])
}

/// Returns the argument vector that prints the serve mapping as JSON.
#[must_use]
pub fn serve_status_args() -> Vec<String> {
    vec!["serve".to_owned(), "status".to_owned(), "--json".to_owned()]
}

/// Returns the argument vector that logs in with an auth key from a file.
///
/// The key is read by `tailscale` from the file, so it never appears in `argv`
/// or in the process list.
#[must_use]
pub fn up_args(auth_key_file: &str, tags: &[String]) -> Vec<String> {
    let mut args = vec![
        "up".to_owned(),
        format!("--auth-key=file:{auth_key_file}"),
        "--ssh=false".to_owned(),
    ];
    if !tags.is_empty() {
        args.push(format!("--advertise-tags={}", tags.join(",")));
    }
    args
}

/// Runs `tailscale` with `argv` and returns its standard output.
fn run(argv: &[String]) -> Result<String> {
    run_with_path(argv, None)
}

/// Runs `tailscale` with an optional `PATH` value.
///
/// The `PATH` argument exists for a test that must prove a missing binary is a
/// configuration error, without a change to the host environment.
fn run_with_path(argv: &[String], path: Option<&Path>) -> Result<String> {
    let mut command = Command::new("tailscale");
    command.args(argv);
    if let Some(path) = path {
        command.env("PATH", path);
    }
    let output = command.output().map_err(|e| {
        AerieError::Config(format!(
            "cannot run `tailscale`: {e}; install Tailscale and add it to PATH"
        ))
    })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let message = stderr.trim();
        let detail = if message.is_empty() {
            "no message"
        } else {
            message
        };
        return Err(AerieError::Config(format!(
            "`tailscale {}` failed with {}: {detail}",
            argv.join(" "),
            output.status
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUNNING: &str = r#"{
      "BackendState": "Running",
      "Version": "1.104.2",
      "MagicDNSSuffix": "example.ts.net",
      "Self": {
        "DNSName": "hub.example.ts.net.",
        "TailscaleIPs": ["100.64.0.1", "fd7a:115c:a1e0::1"]
      },
      "CertDomains": ["hub.example.ts.net"],
      "AllowFunnel": {"hub.example.ts.net:443": false}
    }"#;

    #[test]
    fn a_running_node_with_a_certificate_is_ready() {
        let ready = parse_status(RUNNING).unwrap();
        assert_eq!(ready.tailnet.backend, Backend::Running);
        assert_eq!(
            ready.tailnet.dns_name.as_deref(),
            Some("hub.example.ts.net")
        );
        assert!(ready.has_certificate);
        assert!(!ready.funnel);
        assert!(ready.blocker().is_ok());
        assert_eq!(ready.base_url().unwrap(), "https://hub.example.ts.net");
    }

    #[test]
    fn a_node_that_needs_a_login_is_a_blocker() {
        let text = r#"{"BackendState":"NeedsLogin","Self":{"DNSName":""}}"#;
        let ready = parse_status(text).unwrap();
        assert_eq!(ready.tailnet.backend, Backend::NeedsLogin);
        let error = ready.blocker().err();
        assert!(error.is_some());
        assert!(
            error
                .map(|e| e.to_string())
                .unwrap_or_default()
                .contains("tailscale is NeedsLogin")
        );
    }

    #[test]
    fn a_node_without_a_certificate_is_a_blocker() {
        let text = RUNNING.replace(
            r#""CertDomains": ["hub.example.ts.net"],"#,
            "\"CertDomains\": [],",
        );
        let ready = parse_status(&text).unwrap();
        assert!(!ready.has_certificate);
        assert!(ready.blocker().is_err());
    }

    #[test]
    fn funnel_is_a_blocker() {
        let text = RUNNING.replace(
            r#""AllowFunnel": {"hub.example.ts.net:443": false}"#,
            r#""AllowFunnel": {"hub.example.ts.net:443": true}"#,
        );
        let ready = parse_status(&text).unwrap();
        assert!(ready.funnel);
        let error = ready
            .blocker()
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(error.contains("Funnel"));
    }

    #[test]
    fn a_node_without_magic_dns_is_a_blocker() {
        let text = r#"{"BackendState":"Running","Self":{"DNSName":""}}"#;
        let ready = parse_status(text).unwrap();
        assert!(ready.tailnet.dns_name.is_none());
        assert!(ready.blocker().is_err());
    }

    #[test]
    fn an_unknown_extra_field_is_ignored() {
        // The real output has many fields; a new one must not break the parse.
        let text = RUNNING.replace(
            "{\n      \"BackendState\"",
            "{\n      \"SomethingNew\": 1,\n      \"BackendState\"",
        );
        assert!(parse_status(&text).is_ok());
    }

    #[test]
    fn bad_json_is_refused() {
        assert!(parse_status("not json").is_err());
    }

    #[test]
    fn serve_is_loopback_only() {
        let args = serve_args(8787);
        assert_eq!(args[0], "serve");
        assert_eq!(args[1], "--bg");
        assert!(args[2].starts_with("http://127.0.0.1:"));
    }

    #[test]
    fn the_auth_key_never_appears_in_the_vector() {
        let args = up_args("/run/aerie/authkey", &["tag:aerie".to_owned()]);
        assert!(
            args.iter()
                .any(|arg| arg == "--auth-key=file:/run/aerie/authkey")
        );
        assert!(!args.iter().any(|arg| arg.contains("tskey-")));
        assert!(args.iter().any(|arg| arg == "--advertise-tags=tag:aerie"));
    }

    #[test]
    fn an_empty_tag_list_is_not_passed() {
        let args = up_args("/run/aerie/authkey", &[]);
        assert!(!args.iter().any(|arg| arg.starts_with("--advertise-tags")));
    }

    #[test]
    fn a_missing_binary_is_a_config_error() {
        // An empty directory on PATH makes the lookup fail without a change to
        // the host, so the test does not depend on an installed Tailscale. That is a
        // Unix rule: Windows searches the application and system directories before
        // PATH, so the same setup finds a `tailscale.exe` that is installed there and
        // runs it instead of failing. On Windows the test hung on exactly that, for
        // over a minute, which is how it was found.
        #[cfg(windows)]
        {
            eprintln!("skipped: PATH is not the whole search order on Windows");
            return;
        }
        let empty = tempfile::tempdir().unwrap();
        let argv = serve_args(8787);
        let error = run_with_path(&argv, Some(empty.path())).err().unwrap();
        assert!(matches!(error, AerieError::Config(_)));
    }
}
