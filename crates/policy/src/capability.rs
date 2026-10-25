//! The capability set.
//!
//! The agent has no hidden features. Every tool names a capability, and the
//! effective set is the intersection of the owner grant, the machine grant, and
//! the global policy.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// One explicit capability.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub enum Capability {
    /// CPU, memory, disk, load, uptime, and the agent integrity hash.
    #[serde(rename = "sys.metrics")]
    SysMetrics,
    /// Read-only commands from the classifier.
    #[serde(rename = "proc.exec.read")]
    ProcExecRead,
    /// Commands that change state inside an allowed root.
    #[serde(rename = "proc.exec.write")]
    ProcExecWrite,
    /// An interactive terminal inside a sandbox profile.
    #[serde(rename = "proc.pty")]
    ProcPty,
    /// Read files inside an allowed root.
    #[serde(rename = "fs.read")]
    FsRead,
    /// Write and patch files inside an allowed root.
    #[serde(rename = "fs.write")]
    FsWrite,
    /// Network access for a job.
    #[serde(rename = "net.egress")]
    NetEgress,
    /// Install, remove, or upgrade a package.
    #[serde(rename = "pkg.install")]
    PkgInstall,
    /// Start, stop, enable, or disable a service.
    #[serde(rename = "svc.manage")]
    SvcManage,
    /// Shut down, reboot, sleep, or hibernate.
    #[serde(rename = "sys.power")]
    SysPower,
    /// Read a credential store, a key, or a secret file.
    #[serde(rename = "creds.read")]
    CredsRead,
    /// Change autostart, cron, a service, the registry, or a shell profile.
    #[serde(rename = "persist.change")]
    PersistChange,
    /// Write `authorized_keys` or a shell profile entry.
    #[serde(rename = "fs.persist.manage")]
    FsPersistManage,
    /// Capture the screen or one window.
    #[serde(rename = "ui.screenshot")]
    UiScreenshot,
    /// Record microphone audio during an explicit capture.
    #[serde(rename = "ui.audio_capture")]
    UiAudioCapture,
    /// Record video during an explicit capture.
    #[serde(rename = "ui.video_capture")]
    UiVideoCapture,
    /// Read the clipboard.
    #[serde(rename = "ui.clipboard_read")]
    UiClipboardRead,
    /// Write to the clipboard.
    #[serde(rename = "ui.clipboard_write")]
    UiClipboardWrite,
    /// Observe app-level input events. Never a global key logger.
    #[serde(rename = "ui.input_events")]
    UiInputEvents,
    /// Rotate the agent secret, change policy, update, or uninstall.
    #[serde(rename = "agent.admin")]
    AgentAdmin,
}

impl Capability {
    /// Every capability, in table order.
    pub const ALL: [Self; 20] = [
        Self::SysMetrics,
        Self::ProcExecRead,
        Self::ProcExecWrite,
        Self::ProcPty,
        Self::FsRead,
        Self::FsWrite,
        Self::NetEgress,
        Self::PkgInstall,
        Self::SvcManage,
        Self::SysPower,
        Self::CredsRead,
        Self::PersistChange,
        Self::FsPersistManage,
        Self::UiScreenshot,
        Self::UiAudioCapture,
        Self::UiVideoCapture,
        Self::UiClipboardRead,
        Self::UiClipboardWrite,
        Self::UiInputEvents,
        Self::AgentAdmin,
    ];

    /// Returns the wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SysMetrics => "sys.metrics",
            Self::ProcExecRead => "proc.exec.read",
            Self::ProcExecWrite => "proc.exec.write",
            Self::ProcPty => "proc.pty",
            Self::FsRead => "fs.read",
            Self::FsWrite => "fs.write",
            Self::NetEgress => "net.egress",
            Self::PkgInstall => "pkg.install",
            Self::SvcManage => "svc.manage",
            Self::SysPower => "sys.power",
            Self::CredsRead => "creds.read",
            Self::PersistChange => "persist.change",
            Self::FsPersistManage => "fs.persist.manage",
            Self::UiScreenshot => "ui.screenshot",
            Self::UiAudioCapture => "ui.audio_capture",
            Self::UiVideoCapture => "ui.video_capture",
            Self::UiClipboardRead => "ui.clipboard_read",
            Self::UiClipboardWrite => "ui.clipboard_write",
            Self::UiInputEvents => "ui.input_events",
            Self::AgentAdmin => "agent.admin",
        }
    }

    /// Returns true when a machine grants the capability by default.
    ///
    /// Capture and read access are on. Every write, install, service,
    /// credential, persistence, and admin capability is off.
    #[must_use]
    pub const fn default_granted(self) -> bool {
        matches!(
            self,
            Self::SysMetrics | Self::ProcExecRead | Self::FsRead | Self::UiScreenshot
        )
    }
}

/// The effective capability set for one scope.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct CapabilitySet {
    granted: BTreeSet<Capability>,
}

impl CapabilitySet {
    /// Creates an empty set.
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Creates the default set for a new machine.
    #[must_use]
    pub fn baseline() -> Self {
        let granted = Capability::ALL
            .into_iter()
            .filter(|capability| capability.default_granted())
            .collect();
        Self { granted }
    }

    /// Creates a set from capability names.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError::Invalid`] for an unknown name.
    pub fn from_names(names: &[String]) -> aerie_core::Result<Self> {
        let mut set = Self::empty();
        for name in names {
            set.insert(Capability::from_name(name)?);
        }
        Ok(set)
    }

    /// Returns the set as wire names.
    #[must_use]
    pub fn names(&self) -> Vec<String> {
        self.granted
            .iter()
            .map(|capability| capability.as_str().to_owned())
            .collect()
    }

    /// Grants a capability.
    pub fn insert(&mut self, capability: Capability) {
        self.granted.insert(capability);
    }

    /// Revokes a capability.
    pub fn remove(&mut self, capability: Capability) {
        self.granted.remove(&capability);
    }

    /// Returns true when the set grants the capability.
    #[must_use]
    pub fn contains(&self, capability: Capability) -> bool {
        self.granted.contains(&capability)
    }

    /// Returns the intersection of two sets.
    ///
    /// The effective set is the intersection of the owner grant, the machine
    /// grant, and the global policy. A grant cannot add a capability that
    /// another layer removed.
    #[must_use]
    pub fn intersect(&self, other: &Self) -> Self {
        Self {
            granted: self.granted.intersection(&other.granted).copied().collect(),
        }
    }

    /// Returns the number of capabilities in the set.
    #[must_use]
    pub fn len(&self) -> usize {
        self.granted.len()
    }

    /// Returns true when the set is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.granted.is_empty()
    }
}

impl Capability {
    /// Parses a wire name.
    ///
    /// # Errors
    ///
    /// Returns [`aerie_core::AerieError::Invalid`] for an unknown name.
    pub fn from_name(name: &str) -> aerie_core::Result<Self> {
        Self::ALL
            .into_iter()
            .find(|capability| capability.as_str() == name)
            .ok_or_else(|| aerie_core::AerieError::Invalid(format!("unknown capability: {name}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_round_trip() {
        let mut names = BTreeSet::new();
        for capability in Capability::ALL {
            assert!(names.insert(capability.as_str()));
            assert_eq!(
                Capability::from_name(capability.as_str()).unwrap(),
                capability
            );
        }
        assert_eq!(names.len(), Capability::ALL.len());
    }

    #[test]
    fn unknown_name_is_refused() {
        assert!(Capability::from_name("root.everything").is_err());
    }

    #[test]
    fn baseline_grants_only_read_and_capture() {
        let baseline = CapabilitySet::baseline();
        assert!(baseline.contains(Capability::FsRead));
        assert!(baseline.contains(Capability::ProcExecRead));
        assert!(baseline.contains(Capability::UiScreenshot));
        assert!(!baseline.contains(Capability::FsWrite));
        assert!(!baseline.contains(Capability::ProcExecWrite));
        assert!(!baseline.contains(Capability::ProcPty));
        assert!(!baseline.contains(Capability::AgentAdmin));
        assert_eq!(baseline.len(), 4);
    }

    #[test]
    fn intersection_never_adds() {
        let mut owner = CapabilitySet::baseline();
        owner.insert(Capability::FsWrite);
        let machine = CapabilitySet::baseline();
        let effective = owner.intersect(&machine);
        assert!(!effective.contains(Capability::FsWrite));
        assert!(effective.contains(Capability::FsRead));
    }

    #[test]
    fn names_serialize_to_a_flat_array() {
        let set = CapabilitySet::baseline();
        let json = serde_json::to_string(&set).unwrap();
        assert!(json.starts_with('['));
        assert!(json.contains("\"fs.read\""));
    }

    #[test]
    fn parse_from_names() {
        let set =
            CapabilitySet::from_names(&["fs.read".to_owned(), "fs.write".to_owned()]).unwrap();
        assert_eq!(set.len(), 2);
        assert!(CapabilitySet::from_names(&["nope".to_owned()]).is_err());
    }
}
