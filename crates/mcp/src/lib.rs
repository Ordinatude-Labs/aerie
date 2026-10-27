//! MCP host and tool namespacing.
//!
//! A tool from an MCP server is always namespaced, so a server cannot shadow a
//! built-in tool. The namespace is `mcp__<server>__<tool>`, and a connector
//! action is `conn__<connector>__<action>`. The double underscores and the
//! prefix are the whole point: a name that starts with `mcp__` cannot be a
//! built-in tool name, so a server cannot claim one by naming a tool well.

#![cfg_attr(
    test,
    allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, missing_docs)
)]

pub mod http;
pub mod manifest;
pub mod stdio;

use aerie_core::{AerieError, Result};

/// The prefix of a namespaced MCP tool.
pub const MCP_PREFIX: &str = "mcp__";

/// The prefix of a namespaced connector action.
pub const CONNECTOR_PREFIX: &str = "conn__";

/// The separator between a server and a tool in a namespaced name.
const SEPARATOR: &str = "__";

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
    /// Returns [`AerieError::Invalid`] when either part is empty, or holds a
    /// dot, a slash, a colon, or the separator. Each of those would make the
    /// namespace ambiguous or make a name unparseable.
    pub fn new(server: &str, tool: &str) -> Result<Self> {
        for (label, part) in [("server", server), ("tool", tool)] {
            if part.is_empty() {
                return Err(AerieError::Invalid(format!("empty {label} name")));
            }
            for forbidden in [".", "/", ":", SEPARATOR] {
                if part.contains(forbidden) {
                    return Err(AerieError::Invalid(format!(
                        "{label} name may not hold {forbidden}: {part}"
                    )));
                }
            }
        }
        Ok(Self {
            server: server.to_owned(),
            tool: tool.to_owned(),
        })
    }

    /// Parses a `mcp__<server>__<tool>` name.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when the text is not that form. A name
    /// without the prefix is refused rather than accepted, because accepting it
    /// would let an unnamespaced name reach the tool list.
    pub fn parse(text: &str) -> Result<Self> {
        let rest = text.strip_prefix(MCP_PREFIX).ok_or_else(|| {
            AerieError::Invalid(format!("the name {text} does not start with {MCP_PREFIX}"))
        })?;
        let mut parts = rest.splitn(2, SEPARATOR);
        match (parts.next(), parts.next()) {
            (Some(server), Some(tool)) => Self::new(server, tool),
            _ => Err(AerieError::Invalid(format!(
                "not a mcp__<server>__<tool> name: {text}"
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
        write!(f, "{MCP_PREFIX}{}{SEPARATOR}{}", self.server, self.tool)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let name = ToolName::new("github", "create_issue").unwrap();
        assert_eq!(name.to_string(), "mcp__github__create_issue");
        assert_eq!(ToolName::parse("mcp__github__create_issue").unwrap(), name);
        assert_eq!(name.server(), "github");
        assert_eq!(name.tool(), "create_issue");
    }

    #[test]
    fn a_dot_in_a_part_is_refused() {
        assert!(ToolName::new("git.hub", "x").is_err());
        assert!(ToolName::new("github", "a.b").is_err());
        assert!(ToolName::parse("mcp__git.hub__x").is_err());
        assert!(ToolName::parse("nohyphen").is_err());
        assert!(ToolName::new("", "x").is_err());
    }

    #[test]
    fn a_name_without_the_prefix_is_refused() {
        // A built-in tool name has no prefix, and parsing it as an MCP tool
        // would let a server reach a name it does not own.
        assert!(ToolName::parse("read_file").is_err());
        assert!(ToolName::parse("github.create_issue").is_err());
        assert!(ToolName::parse("conn__github__create_issue").is_err());
    }

    #[test]
    fn a_separator_inside_a_part_is_refused() {
        assert!(ToolName::new("git__hub", "x").is_err());
        assert!(ToolName::new("github", "create__issue").is_err());
        // The parse splits on the first separator, so the tool may hold one
        // that the constructor then refuses.
        assert!(ToolName::parse("mcp__github__create__issue").is_err());
    }

    #[test]
    fn a_namespaced_name_cannot_look_like_a_built_in() {
        let name = ToolName::new("bash", "run").unwrap();
        assert!(name.to_string().starts_with(MCP_PREFIX));
        assert_ne!(name.to_string(), "bash");
    }
}
