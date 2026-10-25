//! MCP host and tool namespacing.
//!
//! A tool from an MCP server is always namespaced, so a server cannot shadow a
//! built-in tool. The namespace is `server.tool`.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)
)]

use aerie_core::{AerieError, Result};

/// A namespaced tool name.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ToolName {
    server: String,
    tool: String,
}

impl ToolName {
    /// Builds a name from a server and a tool.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when either part is empty or holds a
    /// dot. A dot would make the namespace ambiguous.
    pub fn new(server: &str, tool: &str) -> Result<Self> {
        for (label, part) in [("server", server), ("tool", tool)] {
            if part.is_empty() {
                return Err(AerieError::Invalid(format!("empty {label} name")));
            }
            if part.contains('.') || part.contains('/') {
                return Err(AerieError::Invalid(format!(
                    "{label} name may not hold a dot or a slash: {part}"
                )));
            }
        }
        Ok(Self {
            server: server.to_owned(),
            tool: tool.to_owned(),
        })
    }

    /// Parses a `server.tool` name.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when the text is not `server.tool`.
    pub fn parse(text: &str) -> Result<Self> {
        let mut parts = text.split('.');
        match (parts.next(), parts.next(), parts.next()) {
            (Some(server), Some(tool), None) => Self::new(server, tool),
            _ => Err(AerieError::Invalid(format!(
                "not a server.tool name: {text}"
            ))),
        }
    }

    /// Returns the server name.
    #[must_use]
    pub fn server(&self) -> &str {
        &self.server
    }

    /// Returns the tool name without the server prefix.
    #[must_use]
    pub fn tool(&self) -> &str {
        &self.tool
    }
}

impl std::fmt::Display for ToolName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}", self.server, self.tool)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let name = ToolName::new("github", "create_issue").unwrap();
        assert_eq!(name.to_string(), "github.create_issue");
        assert_eq!(ToolName::parse("github.create_issue").unwrap(), name);
        assert_eq!(name.server(), "github");
        assert_eq!(name.tool(), "create_issue");
    }

    #[test]
    fn a_dot_in_a_part_is_refused() {
        assert!(ToolName::new("git.hub", "x").is_err());
        assert!(ToolName::new("github", "a.b").is_err());
        assert!(ToolName::parse("a.b.c").is_err());
        assert!(ToolName::parse("nohyphen").is_err());
        assert!(ToolName::new("", "x").is_err());
    }
}
