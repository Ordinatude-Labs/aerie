//! The policy for the client surfaces: terminals and file browsers.
//!
//! Both clients are off by default. A terminal can run commands and a file
//! browser can read the host, so an operator opts in on the machine.

// The terminal transport is the first caller. The unit tests exercise this
// policy until then.
#![allow(dead_code)]

/// A client surface that the agent can offer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Client {
    /// An interactive terminal.
    Pty,
    /// A file browser.
    Files,
}

/// The decision for one client.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClientDecision {
    /// The operator enabled the client.
    Allowed,
    /// The client is off.
    Disabled,
}

/// Decides one client from the two config flags.
///
/// The capability plumbing for these clients lands with the terminal
/// transport. The policy crate names `proc.pty`, but it has no name for a
/// file browser, and its `fs.read` baseline is on while a browser must stay
/// off by default. The decision therefore reads the `pty` and `files` flags
/// that the operator sets in `clients`, and it maps to a capability once the
/// transport lands.
#[must_use]
pub fn decide(client: Client, pty: bool, files: bool) -> ClientDecision {
    let enabled = match client {
        Client::Pty => pty,
        Client::Files => files,
    };
    if enabled {
        ClientDecision::Allowed
    } else {
        ClientDecision::Disabled
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ClientsConfig;

    #[test]
    fn both_clients_are_disabled_under_the_baseline() {
        let clients = ClientsConfig::default();
        assert_eq!(
            decide(Client::Pty, clients.pty, clients.files),
            ClientDecision::Disabled
        );
        assert_eq!(
            decide(Client::Files, clients.pty, clients.files),
            ClientDecision::Disabled
        );
    }

    #[test]
    fn a_flag_allows_only_its_client() {
        assert_eq!(decide(Client::Pty, true, false), ClientDecision::Allowed);
        assert_eq!(decide(Client::Files, true, false), ClientDecision::Disabled);
        assert_eq!(decide(Client::Files, false, true), ClientDecision::Allowed);
    }
}
