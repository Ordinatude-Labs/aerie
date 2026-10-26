//! The agent config.

use std::path::{Path, PathBuf};

use aerie_core::{AerieError, Result};
use serde::{Deserialize, Serialize};

use crate::egress::EgressMode;

/// The agent config file.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AgentConfig {
    /// The machine identifier after enrolment.
    pub machine_id: Option<String>,
    /// The hub URL. It must be `wss://` or loopback.
    pub hub_url: Option<String>,
    /// The data directory.
    pub data_dir: Option<PathBuf>,
    /// The roots where a job may read and write.
    #[serde(default)]
    pub allowed_roots: Vec<String>,
    /// How a job is isolated from the network. The default is a namespace.
    #[serde(default)]
    pub egress: EgressMode,
}

impl AgentConfig {
    /// Loads the config from a path, or returns the default when the path is
    /// absent.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] when the file cannot be read or parsed,
    /// or when a field is unknown.
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let Some(path) = path else {
            return Ok(Self::default());
        };
        let text = std::fs::read_to_string(path)
            .map_err(|e| AerieError::Config(format!("read config: {e}")))?;
        serde_json::from_str(&text).map_err(|e| AerieError::Config(format!("parse config: {e}")))
    }

    /// Checks the values that the agent cannot run without.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Config`] for a plaintext remote hub URL or an
    /// empty root entry.
    pub fn validate(&self) -> Result<()> {
        if let Some(url) = &self.hub_url
            && !is_safe_hub_url(url)
        {
            return Err(AerieError::Config(format!(
                "the hub URL must use wss:// or a loopback address: {url}"
            )));
        }
        for root in &self.allowed_roots {
            if root.trim().is_empty() {
                return Err(AerieError::Config("an allowed root is empty".to_owned()));
            }
        }
        Ok(())
    }
}

/// Returns true when the hub URL is encrypted or loopback.
#[must_use]
pub fn is_safe_hub_url(url: &str) -> bool {
    url.starts_with("wss://")
        || url.starts_with("ws://127.0.0.1")
        || url.starts_with("ws://localhost")
        || url.starts_with("ws://[::1]")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_egress_mode_is_a_namespace() {
        assert_eq!(AgentConfig::default().egress, EgressMode::Netns);
        let text = r#"{"egress":"off"}"#;
        let parsed: AgentConfig = serde_json::from_str(text).unwrap();
        assert_eq!(parsed.egress, EgressMode::Off);
    }

    #[test]
    fn default_is_valid() {
        assert!(AgentConfig::default().validate().is_ok());
    }

    #[test]
    fn a_plaintext_remote_hub_is_refused() {
        let config = AgentConfig {
            hub_url: Some("ws://hub.example.com:8787".to_owned()),
            ..AgentConfig::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn a_secure_hub_is_accepted() {
        for url in ["wss://hub.tailnet.ts.net", "ws://127.0.0.1:8787"] {
            let config = AgentConfig {
                hub_url: Some(url.to_owned()),
                ..AgentConfig::default()
            };
            assert!(config.validate().is_ok(), "{url}");
        }
    }

    #[test]
    fn an_empty_root_is_refused() {
        let config = AgentConfig {
            allowed_roots: vec!["  ".to_owned()],
            ..AgentConfig::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn a_config_file_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent.json");
        let config = AgentConfig {
            machine_id: Some("m1".to_owned()),
            hub_url: Some("wss://hub.example".to_owned()),
            data_dir: Some(PathBuf::from("/var/lib/aerie")),
            allowed_roots: vec!["/srv/app".to_owned()],
            egress: EgressMode::Netns,
        };
        std::fs::write(&path, serde_json::to_string(&config).unwrap()).unwrap();
        assert_eq!(AgentConfig::load(Some(&path)).unwrap(), config);
    }

    #[test]
    fn an_unknown_field_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent.json");
        std::fs::write(&path, r#"{"surprise": 1}"#).unwrap();
        assert!(AgentConfig::load(Some(&path)).is_err());
    }
}
