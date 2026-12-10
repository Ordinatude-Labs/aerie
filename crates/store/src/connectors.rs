//! Connectors: the scope, the deny list, the credential reference, and the log of every call.
//!
//! §7.15's "External integrations (optional adapters)" is a list of rules about reaching somebody
//! else's system, and this module is the half of it that can be decided without a socket:
//!
//!   * a connector is **one host and one port**, with a newline-separated list of path prefixes it
//!     may reach ([`Connector`]), and a target outside them is refused before a request is built;
//!   * the deny list **beats the allow list** ([`authorise`]): a denied host, organization, project,
//!     repository, or mailbox is refused even when the connector allows it;
//!   * a host that is a private address is refused unless the connector says it may reach one, so a
//!     bot talked into a request cannot find the installation's own network with it;
//!   * the credential is a **reference** ([`Credential`]) validated by the lab's grammar, and a URL
//!     that would carry it in a query string is refused ([`check_url`]);
//!   * a write is a row **before** it is a request, and exactly one row per connector may be
//!     running, so writes are serialised ([`begin`], [`claim`]);
//!   * pacing is counted from finished rows, not from a bucket in a process ([`pace`]).
//!
//! # Where the role question lives
//!
//! ADR 0047: "A role never grants a capability, and no code path may read a role when it decides
//! what a tool may do." §7.15 says only the `integrator` role holds external write tokens. Those two
//! are not a contradiction, and the resolution is written here rather than in a comment somewhere
//! else: **the role is a label and the assignment is the authority.** A connector with a write
//! credential is offered to a bot only when [`assign`] gave that bot `may_write` on it. No function
//! in this module takes a role, and no caller may pass one.
//!
//! # Why the queue is here and not the job table
//!
//! The job table sends an argument vector to a **machine** and an agent runs it. A connector call is
//! the **hub** making one HTTP request, with no agent involved and nothing to schedule. Reusing the
//! job machinery would mean a second dispatcher and a job row that no agent could ever run. So the
//! queue is one table with one rule — one `running` row per connector — and the tool that queues a
//! write waits its turn in a bounded loop. It is the smallest thing that serialises, and it is the
//! same table the log is in, so a queued write and a finished write are one row.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row as _};

/// The HTTP request/response adapter kind.
pub const KIND_REST: &str = "rest";
/// A read-only SQL transport: one parameterised query against a configured database.
pub const KIND_SQL: &str = "sql";
/// An SMTP submission transport for outbound mail.
pub const KIND_SMTP: &str = "smtp";
/// An IMAP transport for inbound mail.
pub const KIND_IMAP: &str = "imap";
/// A syslog transport for one security event.
pub const KIND_SYSLOG: &str = "syslog";

/// The connector kinds this build sends with (ADR 0064).
pub const KINDS: &[&str] = &[KIND_REST, KIND_SQL, KIND_SMTP, KIND_IMAP, KIND_SYSLOG];

/// True when the kind is one this build sends with.
#[must_use]
pub fn is_known_kind(kind: &str) -> bool {
    KINDS
        .iter()
        .any(|known| known.eq_ignore_ascii_case(kind.trim()))
}

/// How many writes one connector may make per window, when a row names no limit.
pub const DEFAULT_RATE_LIMIT: i64 = 30;

/// The default window for the rate limit, in seconds.
pub const DEFAULT_RATE_WINDOW: i64 = 60;

/// The longest request or response text one row keeps, in bytes.
///
/// The transport already caps a response; this is the store's own bound so a caller that hands it a
/// longer text cannot make the row unbounded. The text is cut with a marker rather than silently.
pub const MAX_TEXT: usize = 256 * 1024;

/// One operation the interface names.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Op {
    /// Fetch one thing.
    Read,
    /// Search or list, with the parameters in the query string.
    Query,
    /// Make one thing.
    Create,
    /// Change one thing.
    Update,
    /// Remove one thing.
    Delete,
    /// An inbound call this connector accepts.
    Webhook,
}

impl Op {
    /// Parses one operation name.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for a name the interface does not have.
    pub fn parse(text: &str) -> Result<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "read" => Ok(Self::Read),
            "query" => Ok(Self::Query),
            "create" => Ok(Self::Create),
            "update" => Ok(Self::Update),
            "delete" => Ok(Self::Delete),
            "webhook" => Ok(Self::Webhook),
            other => Err(AerieError::Invalid(format!(
                "{other:?} is not a connector operation; the interface is read, query, create, \
                 update, delete, and webhook"
            ))),
        }
    }

    /// The name a row and a tool argument carry.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Query => "query",
            Self::Create => "create",
            Self::Update => "update",
            Self::Delete => "delete",
            Self::Webhook => "webhook",
        }
    }

    /// The HTTP method the operation uses.
    #[must_use]
    pub const fn method(self) -> &'static str {
        match self {
            Self::Read | Self::Query => "GET",
            Self::Create => "POST",
            Self::Update => "PUT",
            Self::Delete => "DELETE",
            // A webhook is inbound: the connector is the endpoint, and this build does not send one.
            Self::Webhook => "",
        }
    }

    /// True when the operation changes the other system.
    #[must_use]
    pub const fn is_write(self) -> bool {
        matches!(self, Self::Create | Self::Update | Self::Delete)
    }

    /// True when repeating the operation cannot change an answer twice.
    ///
    /// `GET` is idempotent by definition, and so is a `PUT` of the whole thing. `POST` is not, and a
    /// `DELETE` is only idempotent in the sense that a second one fails the same way — which is an
    /// answer a caller can act on but not one this build retries on its own. The retry rule is
    /// therefore "reads only" ([`Op::retryable`]), and this method exists so the row records what the
    /// operation would have allowed.
    #[must_use]
    pub const fn is_idempotent(self) -> bool {
        matches!(self, Self::Read | Self::Query | Self::Update)
    }

    /// True when the connector may retry the operation by itself.
    ///
    /// §7.15: "The integrator retries only idempotent reads. Writes are never retried blindly."
    #[must_use]
    pub const fn retryable(self) -> bool {
        matches!(self, Self::Read | Self::Query)
    }
}

/// One named operation an adapter declares: its place in the interface, its HTTP method, and its
/// path template.
///
/// The operation's **name** is what a caller passes as `operation`; its [`Op`] says whether it is a
/// read, a query, a create, an update, a delete, or an inbound webhook. The method is stored rather
/// than derived because an adapter knows its own API: GitHub updates with `PATCH`, Jira with `PUT`,
/// ServiceNow with `PATCH`, and a GraphQL adapter queries with `POST`. The `op` still decides the
/// credential, the write queue, and the retry rule, so a method cannot make a write look like a read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConnectorOperation {
    /// The name a call's `operation` argument uses.
    pub name: String,
    /// The interface operation it is.
    pub op: Op,
    /// The HTTP method. Upper case, one of `GET`, `POST`, `PUT`, `PATCH`, or `DELETE`.
    pub method: String,
    /// The path template, with `{name}` placeholders.
    pub template: String,
}

impl ConnectorOperation {
    /// Parses and validates one operation.
    ///
    /// The method has to agree with the operation's meaning: a read or query is `GET` or `POST`
    /// (GraphQL queries use `POST`), a create is `POST`, an update is `PUT`, `PATCH`, or `POST`, a
    /// delete is `DELETE` or `POST`, and a webhook carries no outbound method. That agreement is what
    /// keeps a write from being sent with a read's credential or outside the write queue.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for a bad name, operation, method, or template.
    pub fn parse(name: &str, op: &str, method: &str, template: &str) -> Result<Self> {
        let name = name.trim().to_ascii_lowercase();
        if name.is_empty() || name.len() > 64 {
            return Err(AerieError::Invalid(
                "an operation name is one word, at most 64 characters".to_owned(),
            ));
        }
        if !name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        {
            return Err(AerieError::Invalid(
                "an operation name is lowercase letters, digits, `-`, and `_`".to_owned(),
            ));
        }
        let op = Op::parse(op)?;
        let method = method.trim().to_ascii_uppercase();
        let allowed = match op {
            Op::Read | Op::Query => matches!(method.as_str(), "GET" | "POST"),
            Op::Create => method == "POST",
            // A GraphQL mutation is a POST; the semantic operation still decides the credential,
            // the queue, and the card.
            Op::Update => matches!(method.as_str(), "PUT" | "PATCH" | "POST"),
            Op::Delete => matches!(method.as_str(), "DELETE" | "POST"),
            // An inbound webhook has no outbound method; the empty method says so.
            Op::Webhook => method.is_empty(),
        };
        if !allowed {
            return Err(AerieError::Invalid(format!(
                "the operation {name:?} is {}, and its method {method:?} does not agree; a read or \
                 query is GET or POST, a create is POST, an update is PUT, PATCH, or POST, and a \
                 delete is DELETE or POST",
                op.as_str()
            )));
        }
        let template = template.trim();
        if template.is_empty() || !template.starts_with('/') || template.contains(char::is_control)
        {
            return Err(AerieError::Invalid(
                "an operation template is a path beginning with `/`, with `{name}` placeholders for \
                 the caller's values"
                    .to_owned(),
            ));
        }
        Ok(Self {
            name,
            op,
            method,
            template: template.to_owned(),
        })
    }
}

/// One operation in a preset, as static data.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PresetOperation {
    /// The name a call's `operation` argument uses.
    pub name: &'static str,
    /// The interface operation it is.
    pub op: &'static str,
    /// The HTTP method.
    pub method: &'static str,
    /// The path template.
    pub template: &'static str,
}

/// A built-in adapter shape: a host, prefixes, scopes, and operations.
///
/// A preset **writes nothing**. It fills a form or a command's defaults, and a person adds the row;
/// its credential is still a reference the person chooses, its scope id is still theirs to name, and
/// a delete is still off unless they pass `--allow-delete`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Preset {
    /// The identifier `connector add --preset` takes.
    pub id: &'static str,
    /// A human title.
    pub title: &'static str,
    /// One sentence on the API it speaks.
    pub summary: &'static str,
    /// The host the adapter's API is at.
    pub host: &'static str,
    /// The port.
    pub port: u16,
    /// The path prefixes the preset declares.
    pub path_prefixes: &'static [&'static str],
    /// The default scope kind.
    pub scope_kind: &'static str,
    /// The operations the adapter declares.
    pub operations: &'static [PresetOperation],
}

/// The adapters this build ships as HTTP presets.
///
/// These are shapes over the one REST connector, not vendor SDKs. FreeScout is here because it has
/// an HTTP API. Email, SIEM, and SQL are **not** presets: they are separate transport kinds
/// ([`KIND_SMTP`], [`KIND_IMAP`], [`KIND_SYSLOG`], [`KIND_SQL`]) with their own target and
/// credential rules (ADR 0064).
pub const PRESETS: &[Preset] = &[
    Preset {
        id: "github",
        title: "GitHub",
        summary: "Issues and comments on github.com through the REST v3 API.",
        host: "api.github.com",
        port: 443,
        path_prefixes: &["/repos"],
        scope_kind: "project",
        operations: &[
            PresetOperation {
                name: "read",
                op: "read",
                method: "GET",
                template: "/repos/{owner}/{repo}/issues/{number}",
            },
            PresetOperation {
                name: "query",
                op: "query",
                method: "GET",
                template: "/repos/{owner}/{repo}/issues",
            },
            PresetOperation {
                name: "create",
                op: "create",
                method: "POST",
                template: "/repos/{owner}/{repo}/issues",
            },
            PresetOperation {
                name: "comment",
                op: "create",
                method: "POST",
                template: "/repos/{owner}/{repo}/issues/{number}/comments",
            },
            PresetOperation {
                name: "update",
                op: "update",
                method: "PATCH",
                template: "/repos/{owner}/{repo}/issues/{number}",
            },
            PresetOperation {
                name: "delete",
                op: "delete",
                method: "DELETE",
                template: "/repos/{owner}/{repo}/issues/{number}",
            },
        ],
    },
    Preset {
        id: "azure-devops",
        title: "Azure DevOps",
        summary: "Work items on dev.azure.com through the REST API.",
        host: "dev.azure.com",
        port: 443,
        // The organization and project are path segments a person supplies, so the preset cannot
        // narrow the prefix without knowing them. The deny list still matches them as segments.
        path_prefixes: &["/"],
        scope_kind: "project",
        operations: &[
            PresetOperation {
                name: "read",
                op: "read",
                method: "GET",
                template: "/{organization}/{project}/_apis/wit/workitems/{id}",
            },
            PresetOperation {
                name: "query",
                op: "query",
                method: "GET",
                template: "/{organization}/{project}/_apis/wit/workitems",
            },
            PresetOperation {
                name: "create",
                op: "create",
                method: "POST",
                template: "/{organization}/{project}/_apis/wit/workitems/{type}",
            },
            PresetOperation {
                name: "update",
                op: "update",
                method: "PATCH",
                template: "/{organization}/{project}/_apis/wit/workitems/{id}",
            },
            PresetOperation {
                name: "delete",
                op: "delete",
                method: "DELETE",
                template: "/{organization}/{project}/_apis/wit/workitems/{id}",
            },
        ],
    },
    Preset {
        id: "jira",
        title: "Jira",
        summary: "Issues on a Jira Cloud site through REST API v3.",
        host: "your-domain.atlassian.net",
        port: 443,
        path_prefixes: &["/rest/api/3"],
        scope_kind: "project",
        operations: &[
            PresetOperation {
                name: "read",
                op: "read",
                method: "GET",
                template: "/rest/api/3/issue/{key}",
            },
            PresetOperation {
                name: "query",
                op: "query",
                method: "GET",
                template: "/rest/api/3/search",
            },
            PresetOperation {
                name: "create",
                op: "create",
                method: "POST",
                template: "/rest/api/3/issue",
            },
            PresetOperation {
                name: "update",
                op: "update",
                method: "PUT",
                template: "/rest/api/3/issue/{key}",
            },
            PresetOperation {
                name: "delete",
                op: "delete",
                method: "DELETE",
                template: "/rest/api/3/issue/{key}",
            },
        ],
    },
    Preset {
        id: "linear",
        title: "Linear",
        summary: "GraphQL at api.linear.app; every operation is a POST to `/graphql`.",
        host: "api.linear.app",
        port: 443,
        path_prefixes: &["/graphql"],
        scope_kind: "project",
        operations: &[
            PresetOperation {
                name: "read",
                op: "read",
                method: "POST",
                template: "/graphql",
            },
            PresetOperation {
                name: "query",
                op: "query",
                method: "POST",
                template: "/graphql",
            },
            PresetOperation {
                name: "create",
                op: "create",
                method: "POST",
                template: "/graphql",
            },
            PresetOperation {
                name: "update",
                op: "update",
                method: "POST",
                template: "/graphql",
            },
            PresetOperation {
                name: "delete",
                op: "delete",
                method: "POST",
                template: "/graphql",
            },
        ],
    },
    Preset {
        id: "servicenow",
        title: "ServiceNow",
        summary: "Table records on a ServiceNow instance through the Table API.",
        host: "your-instance.service-now.com",
        port: 443,
        path_prefixes: &["/api/now/table"],
        scope_kind: "system",
        operations: &[
            PresetOperation {
                name: "read",
                op: "read",
                method: "GET",
                template: "/api/now/table/{table}/{sys_id}",
            },
            PresetOperation {
                name: "query",
                op: "query",
                method: "GET",
                template: "/api/now/table/{table}",
            },
            PresetOperation {
                name: "create",
                op: "create",
                method: "POST",
                template: "/api/now/table/{table}",
            },
            PresetOperation {
                name: "update",
                op: "update",
                method: "PATCH",
                template: "/api/now/table/{table}/{sys_id}",
            },
            PresetOperation {
                name: "delete",
                op: "delete",
                method: "DELETE",
                template: "/api/now/table/{table}/{sys_id}",
            },
        ],
    },
    Preset {
        id: "zendesk",
        title: "Zendesk",
        summary: "Support tickets on a Zendesk subdomain through API v2.",
        host: "your-subdomain.zendesk.com",
        port: 443,
        path_prefixes: &["/api/v2"],
        scope_kind: "queue",
        operations: &[
            PresetOperation {
                name: "read",
                op: "read",
                method: "GET",
                template: "/api/v2/tickets/{id}",
            },
            PresetOperation {
                name: "query",
                op: "query",
                method: "GET",
                template: "/api/v2/tickets",
            },
            PresetOperation {
                name: "create",
                op: "create",
                method: "POST",
                template: "/api/v2/tickets",
            },
            PresetOperation {
                name: "update",
                op: "update",
                method: "PUT",
                template: "/api/v2/tickets/{id}",
            },
            PresetOperation {
                name: "delete",
                op: "delete",
                method: "DELETE",
                template: "/api/v2/tickets/{id}",
            },
        ],
    },
    Preset {
        id: "freescout",
        title: "FreeScout",
        summary: "Help-desk conversations on a FreeScout instance through its HTTP API.",
        host: "your-freescout.example.com",
        port: 443,
        path_prefixes: &["/api"],
        scope_kind: "queue",
        operations: &[
            PresetOperation {
                name: "read",
                op: "read",
                method: "GET",
                template: "/api/conversations/{id}",
            },
            PresetOperation {
                name: "query",
                op: "query",
                method: "GET",
                template: "/api/conversations",
            },
            PresetOperation {
                name: "create",
                op: "create",
                method: "POST",
                template: "/api/conversations",
            },
            PresetOperation {
                name: "reply",
                op: "create",
                method: "POST",
                template: "/api/conversations/{id}/threads",
            },
            PresetOperation {
                name: "update",
                op: "update",
                method: "PUT",
                template: "/api/conversations/{id}",
            },
            PresetOperation {
                name: "delete",
                op: "delete",
                method: "DELETE",
                template: "/api/conversations/{id}",
            },
        ],
    },
];

/// Returns one preset by identifier, case-insensitively.
#[must_use]
pub fn preset(id: &str) -> Option<&'static Preset> {
    let id = id.trim();
    PRESETS
        .iter()
        .find(|preset| preset.id.eq_ignore_ascii_case(id))
}

/// What a connector is scoped to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScopeKind {
    /// One environment, such as `staging`.
    Environment,
    /// One project.
    Project,
    /// One board.
    Board,
    /// One queue.
    Queue,
    /// One whole system.
    System,
}

impl ScopeKind {
    /// Parses one scope kind.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for a kind the plan does not name.
    pub fn parse(text: &str) -> Result<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "environment" => Ok(Self::Environment),
            "project" => Ok(Self::Project),
            "board" => Ok(Self::Board),
            "queue" => Ok(Self::Queue),
            "system" => Ok(Self::System),
            other => Err(AerieError::Invalid(format!(
                "{other:?} is not a connector scope; the scope is an environment, project, board, \
                 queue, or system"
            ))),
        }
    }

    /// The name a row carries.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Environment => "environment",
            Self::Project => "project",
            Self::Board => "board",
            Self::Queue => "queue",
            Self::System => "system",
        }
    }
}

/// A credential the connector refers to, never one it holds.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Credential {
    /// A `secret://<provider>/<path>` reference, resolved through the one resolver.
    Vault(String),
    /// A `lease://<id>` reference: a value a person allowed for one job.
    Lease(String),
    /// The name of a vault entry, in the lab's grammar.
    Name(String),
    /// No credential at all.
    None,
}

impl Credential {
    /// Parses and validates one reference.
    ///
    /// Three shapes are accepted, and each is a **name**: a `secret://` reference is checked by
    /// [`aerie_store::secrets::parse_reference`]; a `lease://` reference must be a lease id; and a
    /// bare name is checked by [`crate::lab::validate_secret_ref`], the grammar the lab already uses
    /// for a resource's credential. That grammar has no `=`, no space, and no `+`, so a password
    /// pasted into the column is refused before a row is written.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for a value that is not one of those three shapes, or one that
    /// looks like the secret itself.
    pub fn parse(text: &str) -> Result<Self> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(Self::None);
        }
        if text.starts_with("secret://") {
            crate::secrets::parse_reference(text)?;
            return Ok(Self::Vault(text.to_owned()));
        }
        if let Some(id) = text.strip_prefix("lease://") {
            let id = id.trim();
            if id.len() != 36
                || !id.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
                || id.matches('-').count() != 4
            {
                return Err(AerieError::Invalid(
                    "a lease reference is `lease://<id>`, and the id is the one the broker gave the \
                     request"
                        .to_owned(),
                ));
            }
            return Ok(Self::Lease(id.to_owned()));
        }
        crate::lab::validate_secret_ref(text)?;
        Ok(Self::Name(text.to_owned()))
    }

    /// The text a row carries.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Vault(text) | Self::Lease(text) | Self::Name(text) => text,
            Self::None => "",
        }
    }

    /// True when there is no credential.
    #[must_use]
    pub const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }
}

/// One connector, as a row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Connector {
    /// The identifier.
    pub id: String,
    /// The name a tool argument uses.
    pub name: String,
    /// The adapter kind.
    pub kind: String,
    /// What it is scoped to.
    pub scope_kind: String,
    /// The name of that environment, project, board, queue, or system.
    pub scope_id: String,
    /// The one host it may reach.
    pub host: String,
    /// The one port.
    pub port: u16,
    /// The path prefixes it may reach.
    pub path_prefixes: Vec<String>,
    /// The path template, with `{name}` placeholders.
    ///
    /// This is the row's old single template. It is kept for a caller that reads it and for a row
    /// written before operations existed; [`Self::operations`] is what a call resolves.
    pub request_template: String,
    /// A SQL transport's one parameterised read statement, or empty.
    pub statement: String,
    /// An SMTP or IMAP transport's login name, or empty.
    pub login: String,
    /// The named operations the adapter declares, in the order the row lists them.
    pub operations: Vec<ConnectorOperation>,
    /// The response schema, as JSON, or empty.
    pub response_schema: String,
    /// The credential reference for a read.
    pub credential: String,
    /// The credential reference for a write.
    pub write_credential: String,
    /// Whether it may reach a private or loopback address.
    pub allow_private: bool,
    /// Whether a delete may run through it.
    pub allow_delete: bool,
    /// How many writes it may make in [`Self::rate_window`] seconds.
    pub rate_limit: i64,
    /// The window, in seconds.
    pub rate_window: i64,
    /// Whether it may be used at all.
    pub enabled: bool,
}

impl Connector {
    /// Returns the operation with one name.
    #[must_use]
    pub fn operation(&self, name: &str) -> Option<&ConnectorOperation> {
        let name = name.trim();
        self.operations
            .iter()
            .find(|operation| operation.name.eq_ignore_ascii_case(name))
    }

    /// Returns the operation a call uses when it names none.
    ///
    /// A legacy row synthesises read first, so this is its read operation. A preset lists its
    /// operations in the order the guide shows them, and the first non-webhook one is the default.
    #[must_use]
    pub fn default_operation(&self) -> Option<&ConnectorOperation> {
        self.operations
            .iter()
            .find(|operation| operation.op != Op::Webhook)
            .or_else(|| self.operations.first())
    }
}

/// One operation a new connector declares.
#[derive(Clone, Copy, Debug)]
pub struct NewOperation<'a> {
    /// The name a call's `operation` argument uses.
    pub name: &'a str,
    /// `read`, `query`, `create`, `update`, `delete`, or `webhook`.
    pub op: &'a str,
    /// `GET`, `POST`, `PUT`, `PATCH`, or `DELETE`.
    pub method: &'a str,
    /// The path template.
    pub template: &'a str,
}

/// The fields a new connector is written from.
#[derive(Clone, Copy, Debug)]
pub struct NewConnector<'a> {
    /// The name a tool argument uses.
    pub name: &'a str,
    /// The transport kind: `rest`, `sql`, `smtp`, `imap`, or `syslog`.
    pub kind: &'a str,
    /// What it is scoped to.
    pub scope_kind: &'a str,
    /// The name of that scope.
    pub scope_id: &'a str,
    /// The one host.
    pub host: &'a str,
    /// The one port.
    pub port: u16,
    /// Newline-separated path prefixes.
    pub path_prefixes: &'a str,
    /// The path template.
    ///
    /// When [`Self::operations`] is empty this one template is kept for every read, query, create,
    /// update, and delete, which is the row shape before adapters could declare operations.
    pub request_template: &'a str,
    /// A SQL transport's one parameterised read statement, or empty.
    pub statement: &'a str,
    /// An SMTP or IMAP transport's login name, or empty.
    pub login: &'a str,
    /// The named operations. Empty means the legacy single-template row.
    pub operations: &'a [NewOperation<'a>],
    /// The response schema, as JSON, or empty.
    pub response_schema: &'a str,
    /// The read credential reference.
    pub credential: &'a str,
    /// The write credential reference.
    pub write_credential: &'a str,
    /// Whether a private address is allowed.
    pub allow_private: bool,
    /// Whether a delete is allowed.
    pub allow_delete: bool,
    /// The write budget per window.
    pub rate_limit: i64,
    /// The window, in seconds.
    pub rate_window: i64,
    /// The bot that added it, if any.
    pub created_by: Option<&'a str>,
}

/// One row of the deny list.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Deny {
    /// `host`, `path`, `organization`, `project`, `repository`, or `mailbox`.
    pub kind: String,
    /// The value, compared case-insensitively.
    pub value: String,
    /// Why it is denied, as a sentence a refusal can carry.
    pub note: String,
}

/// One call through one connector.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RequestRecord {
    /// The request id.
    pub id: String,
    /// The connector.
    pub connector_id: String,
    /// The bot, if one made it.
    pub bot_id: Option<String>,
    /// The operation.
    pub op: String,
    /// The HTTP method.
    pub method: String,
    /// The URL, with no credential in it.
    pub url: String,
    /// The request text as sent.
    pub request: String,
    /// Whether the operation could be repeated.
    pub idempotent: bool,
    /// `queued`, `running`, `done`, `failed`, or `refused`.
    pub state: String,
    /// The HTTP status, once there is one.
    pub status: Option<i64>,
    /// The response body.
    pub response: String,
    /// Why the call did not leave, if it did not.
    pub refusal: String,
    /// The gate's action hash, when a person approved the write.
    pub approval: String,
    /// When the row was made.
    pub created_at: i64,
    /// When the request was sent.
    pub started_at: Option<i64>,
    /// When the answer came back.
    pub finished_at: Option<i64>,
}

/// The target and operations parsed from a new connector's fields.
struct ParsedConnector {
    name: String,
    scope_id: String,
    host: String,
    prefixes: Vec<String>,
    operations: Vec<ConnectorOperation>,
    template: String,
}

/// Checks and parses the target and operations of a new connector.
fn parse_new_connector(new: &NewConnector<'_>) -> Result<ParsedConnector> {
    let (name, scope_id, host) = check_target(new)?;
    let prefixes = path_prefixes(new.path_prefixes)?;
    let operations = parse_operations(new)?;
    let template = check_template(new.request_template, &operations)?;
    Ok(ParsedConnector {
        name,
        scope_id,
        host,
        prefixes,
        operations,
        template,
    })
}

/// Checks the name, scope, host, and port of a new connector.
fn check_target(new: &NewConnector<'_>) -> Result<(String, String, String)> {
    let name = new.name.trim();
    if name.is_empty() || name.len() > 64 {
        return Err(AerieError::Invalid(
            "a connector name is one word, at most 64 characters".to_owned(),
        ));
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err(AerieError::Invalid(
            "a connector name is lowercase letters, digits, `-`, and `_`".to_owned(),
        ));
    }
    ScopeKind::parse(new.scope_kind)?;
    let scope_id = new.scope_id.trim();
    if scope_id.is_empty() {
        return Err(AerieError::Invalid(
            "a connector is scoped to a named environment, project, board, queue, or system; the \
             scope's name is empty"
                .to_owned(),
        ));
    }
    let host = new.host.trim().to_ascii_lowercase();
    if host.is_empty()
        || host.contains('/')
        || host.contains(':')
        || host.contains(char::is_whitespace)
    {
        return Err(AerieError::Invalid(format!(
            "{host:?} is not a host; a connector names one host and one port, and a scheme, a path, \
             or a port belongs in the port column"
        )));
    }
    if new.port == 0 {
        return Err(AerieError::Invalid(
            "a connector names a port above zero".to_owned(),
        ));
    }
    Ok((name.to_owned(), scope_id.to_owned(), host))
}

/// Parses the declared operations, or the legacy one-template operation.
fn parse_operations(new: &NewConnector<'_>) -> Result<Vec<ConnectorOperation>> {
    if new.operations.is_empty() {
        let template = new.request_template.trim();
        if template.is_empty() || !template.starts_with('/') {
            return Err(AerieError::Invalid(
                "a request template is a path beginning with `/`, with `{name}` placeholders for \
                 the caller's values; a connector with no operations needs one"
                    .to_owned(),
            ));
        }
        // The row before adapters declared operations: one template, used by each interface
        // operation. `read` is first, so it is the default.
        return Ok(legacy_operations(template));
    }
    let mut operations = Vec::with_capacity(new.operations.len());
    for operation in new.operations {
        let parsed = ConnectorOperation::parse(
            operation.name,
            operation.op,
            operation.method,
            operation.template,
        )?;
        if operations
            .iter()
            .any(|existing: &ConnectorOperation| existing.name == parsed.name)
        {
            return Err(AerieError::Invalid(format!(
                "the connector declares the operation {:?} twice",
                parsed.name
            )));
        }
        operations.push(parsed);
    }
    Ok(operations)
}

/// Resolves the request template: the given one, or the first operation's.
fn check_template(given: &str, operations: &[ConnectorOperation]) -> Result<String> {
    let given = given.trim();
    if given.is_empty() {
        return Ok(operations
            .first()
            .map(|operation| operation.template.clone())
            .unwrap_or_default());
    }
    if !given.starts_with('/') || given.contains(char::is_control) {
        return Err(AerieError::Invalid(
            "a request template is a path beginning with `/`, with `{name}` placeholders \
             for the caller's values"
                .to_owned(),
        ));
    }
    Ok(given.to_owned())
}

/// Adds one connector, refusing a name, a scope, a host, or a credential the rules do not allow.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a field the rules refuse, and [`AerieError::Storage`] when
/// the row cannot be written.
pub async fn add(pool: &AnyPool, new: &NewConnector<'_>) -> Result<Connector> {
    let kind = new.kind.trim().to_ascii_lowercase();
    match kind.as_str() {
        KIND_REST => add_rest(pool, new).await,
        KIND_SQL | KIND_SMTP | KIND_IMAP | KIND_SYSLOG => add_transport(pool, new, &kind).await,
        other => Err(AerieError::Invalid(format!(
            "{other:?} is not a connector kind; the kinds are {}",
            KINDS.join(", ")
        ))),
    }
}

/// Adds one connector of a non-HTTP transport kind (ADR 0064).
///
/// The row keeps the same scope, host, port, deny-list match, credential reference, queue, rate
/// limit, and request log as a REST connector. The transport-specific rules are here:
///
///   * SQL needs a read-only statement and a `secret://` or `lease://` reference that holds the
///     connection string, which is never a column and never a row value.
///   * SMTP and IMAP need a login and a credential reference; the reference holds the password.
///   * Syslog needs a target and no credential.
async fn add_transport(pool: &AnyPool, new: &NewConnector<'_>, kind: &str) -> Result<Connector> {
    let (name, scope_id, host) = check_target(new)?;
    let read = Credential::parse(new.credential)?;
    let write = Credential::parse(new.write_credential)?;
    if kind == KIND_SQL {
        is_read_only_statement(new.statement)?;
        if !matches!(&read, Credential::Vault(_) | Credential::Lease(_)) {
            return Err(AerieError::Invalid(
                "a SQL connector takes its connection string from a secret reference; \
                 `credential` must be a `secret://` or `lease://` reference and never a value"
                    .to_owned(),
            ));
        }
    }
    if matches!(kind, KIND_SMTP | KIND_IMAP) && read.is_none() && write.is_none() {
        return Err(AerieError::Invalid(format!(
            "a {kind} connector takes its password from a secret reference; the credential is a \
             `secret://` or `lease://` reference and never a value"
        )));
    }
    if new.allow_delete {
        return Err(AerieError::Invalid(format!(
            "a {kind} transport is read-only or appends only; it has no delete to allow"
        )));
    }
    if new.rate_limit <= 0 || new.rate_window <= 0 {
        return Err(AerieError::Invalid(
            "a connector's rate limit is a positive number of writes per positive window"
                .to_owned(),
        ));
    }
    let prefixes = if new.path_prefixes.trim().is_empty() {
        "/".to_owned()
    } else {
        path_prefixes(new.path_prefixes)?.join("\n")
    };
    let template = if new.request_template.trim().is_empty() {
        "/"
    } else {
        new.request_template.trim()
    };
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO connectors (id, name, kind, scope_kind, scope_id, host, port, path_prefixes, \
         request_template, operations, statement, login, response_schema, credential, \
         write_credential, allow_private, allow_delete, rate_limit, rate_window, enabled, \
         created_by, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, '', $10, $11, '', $12, $13, $14, 0, $15, \
         $16, 1, $17, $18)",
    )
    .bind(&id)
    .bind(name)
    .bind(kind)
    .bind(new.scope_kind.trim().to_ascii_lowercase())
    .bind(scope_id)
    .bind(&host)
    .bind(i64::from(new.port))
    .bind(prefixes)
    .bind(template)
    .bind(new.statement.trim())
    .bind(new.login.trim())
    .bind(read.as_str())
    .bind(write.as_str())
    .bind(i64::from(new.allow_private))
    .bind(new.rate_limit)
    .bind(new.rate_window)
    .bind(new.created_by)
    .bind(now_unix())
    .execute(pool)
    .await?;
    get_by_id(pool, &id).await
}

/// Adds one REST connector: the shape every earlier slice wrote.
async fn add_rest(pool: &AnyPool, new: &NewConnector<'_>) -> Result<Connector> {
    let ParsedConnector {
        name,
        scope_id,
        host,
        prefixes,
        operations,
        template,
    } = parse_new_connector(new)?;
    let operations_json = stored_operations(&operations)?;
    let read = Credential::parse(new.credential)?;
    let write = Credential::parse(new.write_credential)?;
    if write.is_none() && new.allow_delete {
        return Err(AerieError::Invalid(
            "a connector with no write credential cannot be allowed to delete; a delete needs a \
             credential and a person"
                .to_owned(),
        ));
    }
    if new.rate_limit <= 0 || new.rate_window <= 0 {
        return Err(AerieError::Invalid(
            "a connector's rate limit is a positive number of writes per positive window"
                .to_owned(),
        ));
    }
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO connectors (id, name, kind, scope_kind, scope_id, host, port, path_prefixes, \
         request_template, operations, response_schema, credential, write_credential, \
         allow_private, allow_delete, rate_limit, rate_window, enabled, created_by, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, 1, \
         $18, $19)",
    )
    .bind(&id)
    .bind(name)
    .bind(KIND_REST)
    .bind(new.scope_kind.trim().to_ascii_lowercase())
    .bind(scope_id)
    .bind(&host)
    .bind(i64::from(new.port))
    .bind(prefixes.join("\n"))
    .bind(&template)
    .bind(operations_json)
    .bind(new.response_schema.trim())
    .bind(read.as_str())
    .bind(write.as_str())
    .bind(i64::from(new.allow_private))
    .bind(i64::from(new.allow_delete))
    .bind(new.rate_limit)
    .bind(new.rate_window)
    .bind(new.created_by)
    .bind(now_unix())
    .execute(pool)
    .await?;
    get_by_id(pool, &id).await
}

/// Removes one connector that has never made a call.
///
/// The request log is evidence, so a connector with a request row is refused rather than deleted.
/// The caller can disable it instead, which is the right answer when the goal is to stop using it
/// but keep the record of what it did.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when there is no such connector,
/// [`AerieError::PolicyDenied`] when it has request rows, and [`AerieError::Storage`] when the rows
/// cannot be removed.
pub async fn remove(pool: &AnyPool, name: &str) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let id: Option<String> = sqlx::query_scalar("SELECT id FROM connectors WHERE name = $1")
        .bind(name.trim())
        .fetch_optional(&mut *tx)
        .await?;
    let Some(id) = id else {
        return Ok(false);
    };
    let calls: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM connector_requests WHERE connector_id = $1")
            .bind(&id)
            .fetch_one(&mut *tx)
            .await?;
    if calls > 0 {
        return Err(AerieError::PolicyDenied(format!(
            "the connector {name:?} has {calls} request rows; the log is evidence, so disable it \
             rather than removing it"
        )));
    }
    sqlx::query("DELETE FROM connector_assignments WHERE connector_id = $1")
        .bind(&id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM connectors WHERE id = $1")
        .bind(&id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(true)
}

/// Returns one connector by name.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when there is no such connector.
pub async fn get(pool: &AnyPool, name: &str) -> Result<Connector> {
    let row = sqlx::query("SELECT * FROM connectors WHERE name = $1")
        .bind(name.trim())
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("the connector {name:?}")))?;
    Ok(from_row(&row))
}

/// Returns one connector by identifier.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when there is no such connector.
pub async fn get_by_id(pool: &AnyPool, id: &str) -> Result<Connector> {
    let row = sqlx::query("SELECT * FROM connectors WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("the connector {id}")))?;
    Ok(from_row(&row))
}

/// Lists every connector.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn list(pool: &AnyPool) -> Result<Vec<Connector>> {
    let rows = sqlx::query("SELECT * FROM connectors ORDER BY name")
        .fetch_all(pool)
        .await?;
    Ok(rows.iter().map(from_row).collect())
}

fn from_row(row: &sqlx::any::AnyRow) -> Connector {
    let prefixes: String = row.get("path_prefixes");
    let request_template: String = row.get("request_template");
    let operations_text: String = row.try_get("operations").unwrap_or_default();
    let kind: String = row.get("kind");
    let operations = if kind == KIND_REST {
        stored_operations_in(&operations_text, &request_template)
    } else {
        transport_operations(&kind)
    };
    Connector {
        id: row.get("id"),
        name: row.get("name"),
        kind,
        scope_kind: row.get("scope_kind"),
        scope_id: row.get("scope_id"),
        host: row.get("host"),
        port: u16::try_from(row.get::<i64, _>("port")).unwrap_or(0),
        path_prefixes: prefixes
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect(),
        operations,
        request_template,
        statement: row.try_get("statement").unwrap_or_default(),
        login: row.try_get("login").unwrap_or_default(),
        response_schema: row.get("response_schema"),
        credential: row.get("credential"),
        write_credential: row.get("write_credential"),
        allow_private: row.get::<i64, _>("allow_private") != 0,
        allow_delete: row.get::<i64, _>("allow_delete") != 0,
        rate_limit: row.get("rate_limit"),
        rate_window: row.get("rate_window"),
        enabled: row.get::<i64, _>("enabled") != 0,
    }
}

/// The operations a non-HTTP transport offers.
///
/// The operation's semantic `op` still decides the credential, the queue, the card, and the retry
/// rule. The method names the protocol rather than an HTTP verb, so the log and the card say what
/// the transport will do.
#[must_use]
pub fn transport_operations(kind: &str) -> Vec<ConnectorOperation> {
    let operation = |name: &str, op: Op, method: &str| ConnectorOperation {
        name: name.to_owned(),
        op,
        method: method.to_owned(),
        template: "/".to_owned(),
    };
    match kind.trim().to_ascii_lowercase().as_str() {
        KIND_SQL => vec![operation("read", Op::Read, "SQL")],
        KIND_IMAP => vec![operation("read", Op::Read, "IMAP")],
        KIND_SMTP => vec![operation("send", Op::Create, "SMTP")],
        KIND_SYSLOG => vec![operation("send", Op::Create, "SYSLOG")],
        _ => Vec::new(),
    }
}

/// Refuses a SQL statement that is not one read query.
///
/// The check is the construction that keeps a write out of the SQL transport: one statement, a
/// `SELECT` or a `WITH` that selects, no second statement, and no write keyword at the start. The
/// transport checks it again before it runs the statement, and it runs on a read-only connection.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty, compound, or write statement.
pub fn is_read_only_statement(statement: &str) -> Result<()> {
    let statement = statement.trim();
    if statement.is_empty() {
        return Err(AerieError::Invalid(
            "a SQL transport needs one read statement".to_owned(),
        ));
    }
    let without_trailing = statement.strip_suffix(';').unwrap_or(statement).trim_end();
    if without_trailing.contains(';') {
        return Err(AerieError::Invalid(
            "a SQL transport runs one statement, and this text holds more than one".to_owned(),
        ));
    }
    let first = without_trailing
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !matches!(first.as_str(), "select" | "with") {
        return Err(AerieError::Invalid(format!(
            "the SQL transport runs one read query, and {first:?} is not SELECT or WITH; a write \
             statement is refused by construction"
        )));
    }
    // A `WITH` can still end in a write. A write keyword outside a string is refused; this is a
    // conservative scan, and the read-only connection is the second check.
    for word in without_trailing.split_whitespace() {
        let word = word
            .trim_matches(|character: char| {
                matches!(character, '(' | ')' | ',' | '"' | '\'' | '`' | ';')
            })
            .to_ascii_lowercase();
        if matches!(
            word.as_str(),
            "insert"
                | "update"
                | "delete"
                | "merge"
                | "upsert"
                | "create"
                | "alter"
                | "drop"
                | "truncate"
                | "grant"
                | "revoke"
                | "attach"
                | "detach"
                | "pragma"
                | "vacuum"
                | "replace"
        ) {
            return Err(AerieError::Invalid(format!(
                "the SQL transport runs one read query, and it names the write keyword {word:?}; a \
                 write statement is refused by construction"
            )));
        }
    }
    Ok(())
}

/// The operations a row written before operations existed is read as.
fn legacy_operations(template: &str) -> Vec<ConnectorOperation> {
    [Op::Read, Op::Query, Op::Create, Op::Update, Op::Delete]
        .into_iter()
        .map(|op| ConnectorOperation {
            name: op.as_str().to_owned(),
            op,
            method: op.method().to_owned(),
            template: template.to_owned(),
        })
        .collect()
}

#[derive(serde::Deserialize, serde::Serialize)]
struct StoredOperation {
    name: String,
    op: String,
    method: String,
    template: String,
}

fn stored_operations(operations: &[ConnectorOperation]) -> Result<String> {
    let rows: Vec<StoredOperation> = operations
        .iter()
        .map(|operation| StoredOperation {
            name: operation.name.clone(),
            op: operation.op.as_str().to_owned(),
            method: operation.method.clone(),
            template: operation.template.clone(),
        })
        .collect();
    serde_json::to_string(&rows)
        .map_err(|error| AerieError::Internal(format!("the connector operations: {error}")))
}

fn stored_operations_in(text: &str, template: &str) -> Vec<ConnectorOperation> {
    let Ok(rows) = serde_json::from_str::<Vec<StoredOperation>>(text.trim()) else {
        return legacy_operations(template);
    };
    if rows.is_empty() {
        return legacy_operations(template);
    }
    let mut operations = Vec::with_capacity(rows.len());
    for row in rows {
        match ConnectorOperation::parse(&row.name, &row.op, &row.method, &row.template) {
            Ok(operation) => operations.push(operation),
            // A row whose stored operations are malformed is not silently turned into a different
            // target: the old single template is the shape every build knows.
            Err(_) => return legacy_operations(template),
        }
    }
    operations
}

fn path_prefixes(text: &str) -> Result<Vec<String>> {
    let mut prefixes = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if !line.starts_with('/') || line.contains("..") || line.contains(char::is_control) {
            return Err(AerieError::Invalid(format!(
                "{line:?} is not a path prefix; a prefix begins with `/` and holds no `..`"
            )));
        }
        prefixes.push(line.to_ascii_lowercase());
    }
    if prefixes.is_empty() {
        return Err(AerieError::Invalid(
            "a connector names at least one path prefix it may reach; a connector with no prefix \
             could reach the whole host, which is not a scope"
                .to_owned(),
        ));
    }
    Ok(prefixes)
}

/// Assigns one connector to one bot, and says whether it may read and whether it may write.
///
/// **This is the authority for who may write.** §7.15 says only the integrator holds write tokens;
/// ADR 0047 says a role grants nothing. Both hold when the assignment is the grant: a bot without
/// `may_write` here is offered no write on this connector, whatever its role is called.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] for an unknown connector or bot, and [`AerieError::Invalid`] when
/// `may_write` is asked for on a connector that has no write credential — a write with no credential
/// is a request that would be sent unauthenticated.
pub async fn assign(
    pool: &AnyPool,
    connector: &str,
    bot: &str,
    may_read: bool,
    may_write: bool,
    by: Option<&str>,
) -> Result<()> {
    let connector = get(pool, connector).await?;
    let bot = crate::bots::resolve(pool, bot).await?;
    if may_write && connector.write_credential.trim().is_empty() {
        return Err(AerieError::Invalid(format!(
            "the connector {:?} has no write credential, so a write assignment would send an \
             unauthenticated request",
            connector.name
        )));
    }
    sqlx::query(
        "INSERT INTO connector_assignments (connector_id, bot_id, may_read, may_write, assigned_by, \
         assigned_at) VALUES ($1, $2, $3, $4, $5, $6) \
         ON CONFLICT (connector_id, bot_id) DO UPDATE SET may_read = $3, may_write = $4",
    )
    .bind(&connector.id)
    .bind(&bot.id)
    .bind(i64::from(may_read))
    .bind(i64::from(may_write))
    .bind(by)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// Returns what one bot may do with one connector.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn assignment(pool: &AnyPool, connector: &str, bot: &str) -> Result<(bool, bool)> {
    let bot = crate::bots::resolve(pool, bot).await?;
    let row = sqlx::query(
        "SELECT may_read, may_write FROM connector_assignments WHERE connector_id = $1 AND bot_id = $2",
    )
    .bind(connector)
    .bind(&bot.id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map_or((false, false), |row| {
        (
            row.get::<i64, _>("may_read") != 0,
            row.get::<i64, _>("may_write") != 0,
        )
    }))
}

/// Adds one entry to the deny list.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a kind or a value the list does not take.
pub async fn deny(pool: &AnyPool, kind: &str, value: &str, note: &str) -> Result<()> {
    let kind = kind.trim().to_ascii_lowercase();
    if !matches!(
        kind.as_str(),
        "host" | "path" | "organization" | "project" | "repository" | "mailbox"
    ) {
        return Err(AerieError::Invalid(format!(
            "{kind:?} is not a deny-list kind; the list covers hosts, paths, organizations, \
             projects, repositories, and mailboxes"
        )));
    }
    let value = value.trim();
    if value.is_empty() {
        return Err(AerieError::Invalid(
            "a deny-list entry needs a value to deny".to_owned(),
        ));
    }
    sqlx::query(
        "INSERT INTO connector_deny (id, kind, value, note, created_at) VALUES ($1, $2, $3, $4, $5) \
         ON CONFLICT (kind, value) DO UPDATE SET note = $4",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(&kind)
    .bind(value)
    .bind(note.trim())
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// Returns the whole deny list.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn denies(pool: &AnyPool) -> Result<Vec<Deny>> {
    let rows = sqlx::query("SELECT kind, value, note FROM connector_deny ORDER BY kind, value")
        .fetch_all(pool)
        .await?;
    Ok(rows
        .iter()
        .map(|row| Deny {
            kind: row.get("kind"),
            value: row.get("value"),
            note: row.get("note"),
        })
        .collect())
}

/// Returns true when a value names a private, loopback, link-local, or unspecified address.
///
/// A **name** is not resolved here: a lookup is a network call, and a policy check that has to reach
/// the network to decide is a policy check that blocks on a name server. [`crate::connectors`] is
/// asked about a literal address, and the hub asks the resolver before it connects, where a name can
/// be turned into addresses without pretending the store did it.
#[must_use]
pub fn is_private_address(host: &str) -> bool {
    let host = host.trim().trim_matches(['[', ']']);
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(address)) => {
            let octets = address.octets();
            address.is_private()
                || address.is_loopback()
                || address.is_link_local()
                || address.is_unspecified()
                || address.is_broadcast()
                || octets[0] == 169
                || octets[0] == 0
        }
        Ok(std::net::IpAddr::V6(address)) => {
            address.is_loopback()
                || address.is_unspecified()
                || (address.segments()[0] & 0xfe00) == 0xfc00
                || (address.segments()[0] & 0xffc0) == 0xfe80
        }
        // A name is not an address, and this function says nothing about one.
        Err(_) => false,
    }
}

/// Refuses a target the connector may not reach. **The deny list is checked first.**
///
/// The order is the rule: a host on the deny list is refused even when it is in the connector's
/// allowlist, and the refusal names the entry that denied it so a person can see which decision was
/// in the way.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] for a host outside the connector's scope, a denied host,
/// path, organization, project, repository, or mailbox, or a private address the connector is not
/// allowed to reach.
pub fn authorise(connector: &Connector, denies: &[Deny], host: &str, path: &str) -> Result<()> {
    let host = host.trim().to_ascii_lowercase();
    let path = path.trim();

    // The deny list beats the allow list. A host matches itself and any name under it.
    for deny in denies {
        if let Some(what) = deny_matches(connector, deny, &host, path) {
            return Err(deny_refusal(deny, &what));
        }
    }

    if !connector.enabled {
        return Err(AerieError::PolicyDenied(format!(
            "the connector {:?} is disabled; a disabled connector sends nothing",
            connector.name
        )));
    }
    if host != connector.host.to_ascii_lowercase() {
        return Err(AerieError::PolicyDenied(format!(
            "the connector {:?} is scoped to the host {}, so a call to {host} is outside its scope",
            connector.name, connector.host
        )));
    }
    if !connector
        .path_prefixes
        .iter()
        .any(|prefix| path_matches(path, prefix))
    {
        return Err(AerieError::PolicyDenied(format!(
            "the connector {:?} may reach {}, and {path} is outside every one of them",
            connector.name,
            connector.path_prefixes.join(", ")
        )));
    }
    if !connector.allow_private && is_private_address(&host) {
        return Err(AerieError::PolicyDenied(format!(
            "the connector {:?} may not reach a private address, and {host} is one; a connector \
             that may is set so on purpose",
            connector.name
        )));
    }
    Ok(())
}

/// The call a deny entry refuses, or `None` when the entry does not name it.
fn deny_matches(connector: &Connector, deny: &Deny, host: &str, path: &str) -> Option<String> {
    let value = deny.value.trim().to_ascii_lowercase();
    match deny.kind.as_str() {
        "host" => {
            if host == value || host.ends_with(&format!(".{value}")) {
                return Some(format!("a call to {host}"));
            }
        }
        "path" => {
            if path_matches(path, &value) {
                return Some(format!("a call to {path}"));
            }
        }
        // An organization, project, repository, or mailbox is a name: it is denied when the
        // connector's own scope names it, or when it appears as a path segment.
        _ => {
            if connector.scope_id.eq_ignore_ascii_case(&value)
                || path
                    .split('/')
                    .any(|segment| segment.eq_ignore_ascii_case(&value))
            {
                return Some(format!("a call to {path}"));
            }
        }
    }
    None
}

/// The refusal for a call an entry on the deny list names, with that entry's note.
fn deny_refusal(deny: &Deny, what: &str) -> AerieError {
    let value = deny.value.trim().to_ascii_lowercase();
    let note = if deny.note.is_empty() {
        String::new()
    } else {
        format!(" ({})", deny.note)
    };
    AerieError::PolicyDenied(format!(
        "the {} {value:?} is on the deny list{note}, so {what} is refused before any request is \
         made",
        deny.kind
    ))
}

/// True when `path` sits at or under `prefix`, on a segment boundary, case-insensitively.
#[must_use]
pub fn path_matches(path: &str, prefix: &str) -> bool {
    let path = path.to_ascii_lowercase();
    let prefix = prefix.trim().to_ascii_lowercase();
    if prefix == "/" {
        return true;
    }
    let prefix = prefix.trim_end_matches('/');
    path == prefix
        || path
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/') || rest.starts_with('?'))
}

/// The query parameters that name a credential and may not carry one in a URL.
pub const CREDENTIAL_PARAMETERS: [&str; 10] = [
    "access_token",
    "api_key",
    "apikey",
    "auth",
    "key",
    "password",
    "secret",
    "sig",
    "signature",
    "token",
];

/// Refuses a URL that would put a credential in the query string.
///
/// A query string is the part of a request that lands in a proxy log, a browser history, and the
/// other system's access log. The value belongs in a header, so a parameter whose **name** says it is
/// a credential is refused by name, and so is a URL that carries the credential's own text.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] naming the parameter, and [`AerieError::Invalid`] for a URL
/// that is not a path or that holds a control character.
pub fn check_url(url: &str, credential: &str) -> Result<()> {
    if url.chars().any(char::is_control) {
        return Err(AerieError::Invalid(
            "a request URL holds a control character".to_owned(),
        ));
    }
    let Some((_, query)) = url.split_once('?') else {
        return Ok(());
    };
    // A percent-encoded query is decoded before it is read: `secret%3A%2F%2Fci%2Ftoken` is the same
    // reference as `secret://ci/token`, and a check that only looks at the raw text would pass it.
    let decoded = percent_decode(query);
    let credential = credential.trim();
    if !credential.is_empty()
        && (query
            .to_ascii_lowercase()
            .contains(&credential.to_ascii_lowercase())
            || decoded
                .to_ascii_lowercase()
                .contains(&credential.to_ascii_lowercase()))
    {
        return Err(AerieError::PolicyDenied(
            "the request would carry the credential's reference in its query string; a credential \
             goes in a header and never in a URL"
                .to_owned(),
        ));
    }
    for pair in decoded.split('&') {
        let name = pair.split('=').next().unwrap_or_default().trim();
        if CREDENTIAL_PARAMETERS
            .iter()
            .any(|parameter| name.eq_ignore_ascii_case(parameter))
        {
            return Err(AerieError::PolicyDenied(format!(
                "the request would carry {name:?} in its query string; a credential goes in a \
                 header and never in a URL"
            )));
        }
    }
    Ok(())
}

/// Decodes `%XX` escapes, leaving anything malformed as written.
///
/// It is not a general URL decoder: it exists so a credential written encoded is still seen by
/// [`check_url`], and a byte that is not an escape stays as it is rather than failing the check.
#[must_use]
pub fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok();
            if let Some(byte) = hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                out.push(byte);
                index += 3;
                continue;
            }
        }
        out.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Fills one path template from the caller's values, refusing a value that would escape the path.
///
/// A placeholder is `{name}`. Every placeholder must be given, every given value must be used, and a
/// value may not contain `/`, `?`, `#`, `..`, or a control character: a value that could add a path
/// segment is a value that could leave the connector's scope, and the scope check cannot see a path
/// that was assembled after it ran.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a missing or unused placeholder, or a value that would change
/// the path's shape.
pub fn render(template: &str, values: &[(String, String)]) -> Result<String> {
    let mut out = String::with_capacity(template.len());
    let mut used = vec![false; values.len()];
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            return Err(AerieError::Invalid(format!(
                "the request template {template:?} has a `{{` with no `}}`"
            )));
        };
        let name = &after[..close];
        let Some(position) = values.iter().position(|(key, _)| key == name) else {
            return Err(AerieError::Invalid(format!(
                "the request template needs a value for {{{name}}}, and none was given"
            )));
        };
        let value = values[position].1.as_str();
        if value.is_empty()
            || value.contains('/')
            || value.contains('?')
            || value.contains('#')
            || value.contains("..")
            || value.chars().any(char::is_control)
            || value.contains(char::is_whitespace)
        {
            return Err(AerieError::Invalid(format!(
                "the value for {{{name}}} is {value:?}; a path value may not hold `/`, `?`, `#`, \
                 `..`, a space, or a control character, because it could leave the connector's scope"
            )));
        }
        out.push_str(value);
        used[position] = true;
        rest = &after[close + 1..];
    }
    if rest.contains('}') {
        return Err(AerieError::Invalid(format!(
            "the request template {template:?} has a `}}` with no `{{`"
        )));
    }
    out.push_str(rest);
    if let Some((key, _)) = values
        .iter()
        .zip(used.iter())
        .find(|(_, used)| !**used)
        .map(|(pair, _)| pair)
    {
        return Err(AerieError::Invalid(format!(
            "a value was given for {key:?}, which the request template does not have; the template \
             is {template:?}"
        )));
    }
    Ok(out)
}

/// The request, as the row keeps it, with the credential header redacted.
///
/// The value never appears in this table, and the reference is kept instead: an auditor can act on
/// "the call used `secret://ci/github/token`" and cannot steal the token from the log.
#[must_use]
pub fn redact(request: &str, credential: &str) -> String {
    let mut out = String::with_capacity(request.len());
    for line in request.split_inclusive('\n') {
        let is_credential_line = {
            let lower = line.to_ascii_lowercase();
            lower.starts_with("authorization:") || lower.starts_with("x-api-key:")
        };
        if is_credential_line {
            let name = line.split(':').next().unwrap_or("authorization");
            out.push_str(&format!("{name}: <{credential}>\r\n"));
        } else {
            out.push_str(line);
        }
    }
    out
}

/// The fields a call is recorded from, before it leaves.
#[derive(Clone, Copy, Debug)]
pub struct NewCall<'a> {
    /// The connector.
    pub connector_id: &'a str,
    /// The bot making it, if any.
    pub bot_id: Option<&'a str>,
    /// The operation.
    pub op: Op,
    /// The URL, with no credential in it.
    pub url: &'a str,
    /// The request text, already redacted.
    pub request: &'a str,
}

/// Inserts the row for one call and returns its request id.
///
/// A read starts `running`: there is nothing to serialise against. A write starts `queued`, and
/// [`claim`] is what turns it into a request, so the row exists before the network is touched.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be written.
pub async fn begin(pool: &AnyPool, call: &NewCall<'_>) -> Result<String> {
    let id = uuid::Uuid::new_v4().to_string();
    // The row names the bot's **identifier**: a name is what a person types and a bot can be renamed,
    // and a log that lost its author to a rename is a log that cannot say who made the call.
    let bot_id = match call.bot_id {
        Some(bot) => Some(crate::bots::resolve(pool, bot).await?.id),
        None => None,
    };
    let state = if call.op.is_write() {
        "queued"
    } else {
        "running"
    };
    let now = now_unix();
    sqlx::query(
        "INSERT INTO connector_requests (id, connector_id, bot_id, op, method, url, request, \
         idempotent, state, created_at, started_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)",
    )
    .bind(&id)
    .bind(call.connector_id)
    .bind(bot_id.as_deref())
    .bind(call.op.as_str())
    .bind(call.op.method())
    .bind(call.url)
    .bind(clip(call.request))
    .bind(i64::from(call.op.is_idempotent()))
    .bind(state)
    .bind(now)
    .bind(if call.op.is_write() { None } else { Some(now) })
    .execute(pool)
    .await?;
    Ok(id)
}

/// Claims the next queued write for one connector, or returns `None` while another one runs.
///
/// The rule is one `running` write per connector. The check and the claim are in one transaction, so
/// two callers that ask at the same moment cannot both see "nothing running".
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read or written.
pub async fn claim(pool: &AnyPool, connector_id: &str) -> Result<Option<String>> {
    let mut transaction = pool.begin().await?;
    let running: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM connector_requests WHERE connector_id = $1 AND state = 'running'",
    )
    .bind(connector_id)
    .fetch_one(&mut *transaction)
    .await?;
    if running > 0 {
        transaction.commit().await?;
        return Ok(None);
    }
    let next: Option<String> = sqlx::query_scalar(
        "SELECT id FROM connector_requests WHERE connector_id = $1 AND state = 'queued' \
         ORDER BY created_at LIMIT 1",
    )
    .bind(connector_id)
    .fetch_optional(&mut *transaction)
    .await?;
    if let Some(id) = &next {
        sqlx::query(
            "UPDATE connector_requests SET state = 'running', started_at = $2 WHERE id = $1 AND \
             state = 'queued'",
        )
        .bind(id)
        .bind(now_unix())
        .execute(&mut *transaction)
        .await?;
    }
    transaction.commit().await?;
    Ok(next)
}

/// Returns how many rows are queued ahead of `id`, for the sentence a waiting caller reads.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn queued_ahead(pool: &AnyPool, connector_id: &str, id: &str) -> Result<i64> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM connector_requests WHERE connector_id = $1 AND state = 'queued' \
         AND created_at < (SELECT created_at FROM connector_requests WHERE id = $2)",
    )
    .bind(connector_id)
    .bind(id)
    .fetch_one(pool)
    .await?;
    Ok(count)
}

/// Records the answer to one call.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be written.
pub async fn finish(
    pool: &AnyPool,
    id: &str,
    status: Option<u16>,
    response: &str,
    state: &str,
) -> Result<()> {
    sqlx::query(
        "UPDATE connector_requests SET state = $2, status = $3, response = $4, finished_at = $5 \
         WHERE id = $1",
    )
    .bind(id)
    .bind(state)
    .bind(status.map(i64::from))
    .bind(clip(response))
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// Records that one call did not leave, and why.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be written.
pub async fn refuse(pool: &AnyPool, id: &str, reason: &str) -> Result<()> {
    sqlx::query(
        "UPDATE connector_requests SET state = 'refused', refusal = $2, finished_at = $3 WHERE id = $1",
    )
    .bind(id)
    .bind(clip(reason))
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// Records the gate's approval on one call, so the row says a person answered.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be written.
pub async fn approved(pool: &AnyPool, id: &str, approval: &str) -> Result<()> {
    sqlx::query("UPDATE connector_requests SET approval = $2 WHERE id = $1")
        .bind(id)
        .bind(approval)
        .execute(pool)
        .await?;
    Ok(())
}

/// Returns one call by request id.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when there is no such row.
pub async fn request(pool: &AnyPool, id: &str) -> Result<RequestRecord> {
    let row = sqlx::query("SELECT * FROM connector_requests WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("the connector request {id}")))?;
    Ok(request_from_row(&row))
}

fn request_from_row(row: &sqlx::any::AnyRow) -> RequestRecord {
    RequestRecord {
        id: row.get("id"),
        connector_id: row.get("connector_id"),
        bot_id: row.get("bot_id"),
        op: row.get("op"),
        method: row.get("method"),
        url: row.get("url"),
        request: row.get("request"),
        idempotent: row.get::<i64, _>("idempotent") != 0,
        state: row.get("state"),
        status: row.get("status"),
        response: row.get("response"),
        refusal: row.get("refusal"),
        approval: row.get("approval"),
        created_at: row.get("created_at"),
        started_at: row.get("started_at"),
        finished_at: row.get("finished_at"),
    }
}

/// Refuses a write that would exceed the connector's own budget, naming the bound.
///
/// The count is of the writes this connector made inside the window, whatever their outcome: a write
/// that failed still spent a request at the other end. That is the conservative reading, and it is
/// the one a rate limit is for.
///
/// # Errors
///
/// Returns [`AerieError::Busy`] naming the limit and the window.
pub async fn pace(pool: &AnyPool, connector: &Connector) -> Result<()> {
    let since = now_unix() - connector.rate_window;
    let used: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM connector_requests WHERE connector_id = $1 AND op IN \
         ('create', 'update', 'delete') AND created_at > $2",
    )
    .bind(&connector.id)
    .bind(since)
    .fetch_one(pool)
    .await?;
    if used >= connector.rate_limit {
        return Err(AerieError::Busy(format!(
            "the connector {:?} allows {} writes per {} seconds and has used {}; wait for the \
             window to pass",
            connector.name, connector.rate_limit, connector.rate_window, used
        )));
    }
    Ok(())
}

/// Records a write that was claimed and then could not be completed, so the row is not left `running`.
///
/// A write is **not** retried: the request may have reached the other system, and repeating it would
/// be the blind retry §7.15 forbids. The row goes to `failed` with the reason, and a person decides
/// whether to ask again.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be written.
pub async fn failed(pool: &AnyPool, id: &str, reason: &str) -> Result<()> {
    sqlx::query(
        "UPDATE connector_requests SET state = 'failed', refusal = $2, finished_at = $3 WHERE id = $1",
    )
    .bind(id)
    .bind(clip(reason))
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

fn clip(text: &str) -> String {
    if text.len() <= MAX_TEXT {
        return text.to_owned();
    }
    let mut end = MAX_TEXT;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n… cut at {end} of {} bytes", &text[..end], text.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn pool() -> AnyPool {
        crate::pool::Store::open_memory()
            .await
            .unwrap()
            .pool()
            .clone()
    }

    fn connector() -> Connector {
        Connector {
            id: "c1".to_owned(),
            name: "ci".to_owned(),
            kind: KIND_REST.to_owned(),
            scope_kind: "project".to_owned(),
            scope_id: "aerie".to_owned(),
            host: "api.example.test".to_owned(),
            port: 443,
            path_prefixes: vec!["/repos/aerie".to_owned()],
            request_template: "/repos/aerie/issues/{number}".to_owned(),
            statement: String::new(),
            login: String::new(),
            operations: legacy_operations("/repos/aerie/issues/{number}"),
            response_schema: String::new(),
            credential: String::new(),
            write_credential: String::new(),
            allow_private: false,
            allow_delete: false,
            rate_limit: 30,
            rate_window: 60,
            enabled: true,
        }
    }

    async fn add_one(pool: &AnyPool, write_credential: &str, rate_limit: i64) -> Connector {
        add(
            pool,
            &NewConnector {
                name: "ci",
                kind: KIND_REST,
                statement: "",
                login: "",
                scope_kind: "project",
                scope_id: "aerie",
                host: "127.0.0.1",
                port: 8080,
                path_prefixes: "/repos/aerie",
                request_template: "/repos/aerie/issues/{number}",
                operations: &[],
                response_schema: "",
                credential: "secret://ci/api-read",
                write_credential,
                allow_private: true,
                allow_delete: false,
                rate_limit,
                rate_window: 60,
                created_by: None,
            },
        )
        .await
        .unwrap()
    }

    #[test]
    fn the_deny_list_beats_the_allow_list_and_the_refusal_names_the_entry() {
        let connector = connector();
        let denies = vec![Deny {
            kind: "host".to_owned(),
            value: "API.Example.Test".to_owned(),
            note: "the customer's production system".to_owned(),
        }];
        let refused = authorise(
            &connector,
            &denies,
            "api.example.test",
            "/repos/aerie/issues/1",
        )
        .unwrap_err();
        let said = refused.message();
        assert!(said.contains("deny list"), "{said}");
        assert!(said.contains("the customer's production system"), "{said}");
        assert!(said.contains("before any request is made"), "{said}");
        // The same target with no deny entry is inside the connector's scope.
        authorise(&connector, &[], "api.example.test", "/repos/aerie/issues/1").unwrap();
    }

    #[test]
    fn a_prefix_matches_on_a_segment_boundary_and_case_insensitively() {
        assert!(path_matches("/REPOS/Aerie/Issues", "/repos/aerie"));
        assert!(path_matches("/repos/aerie?state=open", "/repos/aerie"));
        assert!(!path_matches("/repos/aeriefied", "/repos/aerie"));
        let connector = connector();
        let denied = vec![Deny {
            kind: "path".to_owned(),
            value: "/repos/AERIE/secret".to_owned(),
            note: String::new(),
        }];
        let refused = authorise(
            &connector,
            &denied,
            "API.example.test",
            "/repos/aerie/SECRET/1",
        )
        .unwrap_err();
        assert!(refused.message().contains("deny list"));
    }

    #[test]
    fn a_target_outside_the_connectors_scope_is_refused() {
        let connector = connector();
        let other_host = authorise(
            &connector,
            &[],
            "evil.example.test",
            "/repos/aerie/issues/1",
        )
        .unwrap_err();
        assert!(
            other_host.message().contains("outside its scope"),
            "{}",
            other_host.message()
        );
        let other_path =
            authorise(&connector, &[], "api.example.test", "/repos/other/issues/1").unwrap_err();
        assert!(
            other_path.message().contains("outside every one of them"),
            "{}",
            other_path.message()
        );
        let denied_project = vec![Deny {
            kind: "project".to_owned(),
            value: "aerie".to_owned(),
            note: "the project was archived".to_owned(),
        }];
        assert!(
            authorise(
                &connector,
                &denied_project,
                "api.example.test",
                "/repos/aerie/issues/1"
            )
            .is_err()
        );
    }

    #[test]
    fn a_private_address_needs_the_connector_to_say_so() {
        let mut connector = connector();
        connector.host = "10.0.0.7".to_owned();
        connector.path_prefixes = vec!["/".to_owned()];
        assert!(is_private_address("10.0.0.7"));
        assert!(is_private_address("127.0.0.1"));
        assert!(is_private_address("localhost"));
        assert!(is_private_address("fd00::1"));
        assert!(!is_private_address("api.example.test"));
        assert!(!is_private_address("93.184.216.34"));
        let refused = authorise(&connector, &[], "10.0.0.7", "/health").unwrap_err();
        assert!(
            refused
                .message()
                .contains("may not reach a private address"),
            "{}",
            refused.message()
        );
        connector.allow_private = true;
        authorise(&connector, &[], "10.0.0.7", "/health").unwrap();
    }

    #[test]
    fn a_credential_is_a_reference_and_a_value_is_refused() {
        assert_eq!(
            Credential::parse("secret://ci/github/token").unwrap(),
            Credential::Vault("secret://ci/github/token".to_owned())
        );
        assert_eq!(
            Credential::parse("lab/build-01/root").unwrap(),
            Credential::Name("lab/build-01/root".to_owned())
        );
        assert_eq!(Credential::parse("").unwrap(), Credential::None);
        assert!(Credential::parse("lab/build-01/root=hunter2").is_err());
        assert!(Credential::parse("ghp_Zx9Qm2Lp7Rt4Vb8Nc3Kd6Wf1Yh5Jg0Sa").is_err());
        assert!(Credential::parse("lease://not-a-lease").is_err());
        assert!(Credential::parse("lease://3f2a1c4e-5b6d-4e7f-8a9b-0c1d2e3f4a5b").is_ok());
    }

    #[test]
    fn a_credential_in_a_url_query_string_is_refused() {
        check_url("/repos/aerie/issues?state=open", "secret://ci/token").unwrap();
        let token = check_url("/issues?access_token=abc", "").unwrap_err();
        assert!(
            token.message().contains("access_token"),
            "{}",
            token.message()
        );
        let value = check_url("/issues?x=secret%3A%2F%2Fci%2Ftoken", "secret://ci/token");
        assert!(value.is_err(), "the reference itself in a query is refused");
        let reference = check_url("/issues?ref=secret://ci/token", "secret://ci/token");
        assert!(
            reference.unwrap_err().message().contains("never in a URL"),
            "the reference's own text is refused"
        );
    }

    #[test]
    fn a_path_value_cannot_escape_the_template() {
        let values = vec![("number".to_owned(), "7".to_owned())];
        assert_eq!(
            render("/repos/aerie/issues/{number}", &values).unwrap(),
            "/repos/aerie/issues/7"
        );
        for bad in ["../admin", "7/../../etc", "7?token=x", "7 8", "7\r\n"] {
            let values = vec![("number".to_owned(), bad.to_owned())];
            assert!(
                render("/repos/aerie/issues/{number}", &values).is_err(),
                "{bad:?} was accepted"
            );
        }
        assert!(render("/repos/aerie/issues/{number}", &[]).is_err());
        let unused = vec![
            ("number".to_owned(), "7".to_owned()),
            ("extra".to_owned(), "x".to_owned()),
        ];
        assert!(render("/repos/aerie/issues/{number}", &unused).is_err());
    }

    #[tokio::test]
    async fn an_assignment_grants_a_write_and_a_role_grants_nothing() {
        let pool = pool().await;
        crate::bots::add(&pool, "Integrator", "", "").await.unwrap();
        crate::bots::add(&pool, "Worker", "", "").await.unwrap();
        let connector = add_one(&pool, "secret://ci/github-write", 30).await;
        // Nobody is assigned yet: nobody may write, whatever a squad calls them.
        assert_eq!(
            assignment(&pool, &connector.id, "Integrator")
                .await
                .unwrap(),
            (false, false)
        );
        assign(
            &pool,
            &connector.name,
            "Integrator",
            true,
            true,
            Some("the owner"),
        )
        .await
        .unwrap();
        assert_eq!(
            assignment(&pool, &connector.id, "Integrator")
                .await
                .unwrap(),
            (true, true)
        );
        assert_eq!(
            assignment(&pool, &connector.id, "Worker").await.unwrap(),
            (false, false)
        );
    }

    #[tokio::test]
    async fn a_write_assignment_on_a_connector_with_no_write_credential_is_refused() {
        let pool = pool().await;
        crate::bots::add(&pool, "Integrator", "", "").await.unwrap();
        let connector = add_one(&pool, "", 30).await;
        let refused = assign(&pool, &connector.name, "Integrator", true, true, None)
            .await
            .unwrap_err();
        assert!(
            refused.message().contains("no write credential"),
            "{}",
            refused.message()
        );
    }

    #[tokio::test]
    async fn writes_queue_serialise_and_are_rate_limited_naming_the_bound() {
        let pool = pool().await;
        let connector = add_one(&pool, "secret://ci/github-write", 1).await;
        fn call<'a>(connector_id: &'a str, url: &'a str) -> NewCall<'a> {
            NewCall {
                connector_id,
                bot_id: None,
                op: Op::Create,
                url,
                request: "POST /repos/aerie/issues HTTP/1.1\r\n\r\n{}",
            }
        }
        let first = begin(&pool, &call(&connector.id, "/repos/aerie/issues"))
            .await
            .unwrap();
        let second = begin(&pool, &call(&connector.id, "/repos/aerie/issues"))
            .await
            .unwrap(); // Only one write runs at a time, and it is the oldest.
        assert_eq!(
            claim(&pool, &connector.id).await.unwrap().as_deref(),
            Some(first.as_str())
        );
        assert_eq!(claim(&pool, &connector.id).await.unwrap(), None);
        assert_eq!(
            queued_ahead(&pool, &connector.id, &second).await.unwrap(),
            0
        );
        finish(&pool, &first, Some(201), "{\"id\":1}", "done")
            .await
            .unwrap();
        assert_eq!(
            claim(&pool, &connector.id).await.unwrap().as_deref(),
            Some(second.as_str())
        );
        let refused = pace(&pool, &connector).await.unwrap_err();
        let said = refused.message();
        assert!(said.contains("1 writes per 60 seconds"), "{said}");
        assert!(said.contains("has used 2"), "{said}");
    }

    #[tokio::test]
    async fn a_write_stores_the_request_the_response_the_status_and_the_id() {
        let pool = pool().await;
        let connector = add_one(&pool, "secret://ci/github-write", 30).await;
        let text = redact(
            "POST /repos/aerie/issues HTTP/1.1\r\nAuthorization: Bearer header-value\r\n\r\n{}",
            "secret://ci/github-write",
        );
        assert!(
            !text.contains("header-value"),
            "the value is not in the log: {text}"
        );
        assert!(
            text.contains("Authorization: <secret://ci/github-write>"),
            "the reference is: {text}"
        );
        let id = begin(
            &pool,
            &NewCall {
                connector_id: &connector.id,
                bot_id: None,
                op: Op::Create,
                url: "/repos/aerie/issues",
                request: &text,
            },
        )
        .await
        .unwrap();
        claim(&pool, &connector.id).await.unwrap();
        approved(&pool, &id, "the action hash").await.unwrap();
        finish(&pool, &id, Some(201), "{\"number\":7}", "done")
            .await
            .unwrap();
        let record = request(&pool, &id).await.unwrap();
        assert_eq!(record.id, id, "the request id is the row's id");
        assert_eq!(record.status, Some(201));
        assert_eq!(record.response, "{\"number\":7}");
        assert_eq!(record.state, "done");
        assert!(record.request.contains("POST /repos/aerie/issues"));
        assert_eq!(record.approval, "the action hash");
        assert!(record.started_at.is_some() && record.finished_at.is_some());
    }

    #[tokio::test]
    async fn an_adapter_can_declare_several_named_operations_and_the_row_keeps_them() {
        let pool = pool().await;
        let operations = [
            NewOperation {
                name: "read",
                op: "read",
                method: "GET",
                template: "/repos/aerie/issues/{number}",
            },
            NewOperation {
                name: "comment",
                op: "create",
                method: "POST",
                template: "/repos/aerie/issues/{number}/comments",
            },
            NewOperation {
                name: "close",
                op: "update",
                method: "PATCH",
                template: "/repos/aerie/issues/{number}",
            },
        ];
        let made = add(
            &pool,
            &NewConnector {
                name: "issues",
                kind: KIND_REST,
                statement: "",
                login: "",
                scope_kind: "project",
                scope_id: "aerie",
                host: "api.example.test",
                port: 443,
                path_prefixes: "/repos/aerie",
                request_template: "",
                operations: &operations,
                response_schema: "",
                credential: "secret://ci/read",
                write_credential: "secret://ci/write",
                allow_private: false,
                allow_delete: false,
                rate_limit: 30,
                rate_window: 60,
                created_by: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(made.operations.len(), 3);
        assert_eq!(made.default_operation().unwrap().name, "read");
        assert_eq!(made.operation("comment").unwrap().op, Op::Create);
        assert_eq!(made.operation("comment").unwrap().method, "POST");
        assert_eq!(
            made.operation("close").unwrap().template,
            "/repos/aerie/issues/{number}"
        );
        // A reload reads the same operations from the JSON column.
        let loaded = get(&pool, "issues").await.unwrap();
        assert_eq!(loaded.operations, made.operations);
        assert_eq!(loaded.request_template, "/repos/aerie/issues/{number}");
    }

    #[tokio::test]
    async fn a_legacy_single_template_still_loads_as_the_interface_operations() {
        let pool = pool().await;
        let made = add_one(&pool, "secret://ci/write", 30).await;
        assert_eq!(made.request_template, "/repos/aerie/issues/{number}");
        assert_eq!(made.default_operation().unwrap().name, "read");
        for name in ["read", "query", "create", "update", "delete"] {
            let operation = made.operation(name).unwrap();
            assert_eq!(operation.template, "/repos/aerie/issues/{number}");
        }
    }

    #[test]
    fn every_declared_operation_is_checked_against_the_deny_list_and_the_scope() {
        let mut connector = connector();
        connector.operations = vec![
            ConnectorOperation {
                name: "read".to_owned(),
                op: Op::Read,
                method: "GET".to_owned(),
                template: "/repos/aerie/issues/{number}".to_owned(),
            },
            ConnectorOperation {
                name: "comment".to_owned(),
                op: Op::Create,
                method: "POST".to_owned(),
                template: "/repos/aerie/issues/{number}/comments".to_owned(),
            },
            ConnectorOperation {
                name: "close".to_owned(),
                op: Op::Update,
                method: "PATCH".to_owned(),
                template: "/repos/aerie/issues/{number}".to_owned(),
            },
        ];
        // Each operation's own template is inside the connector's host and prefixes.
        for operation in &connector.operations {
            authorise(&connector, &[], "api.example.test", &operation.template).unwrap();
        }
        // A deny that covers one operation's path refuses that operation even though the connector
        // allows the host.
        let denies = vec![Deny {
            kind: "path".to_owned(),
            value: "/repos/aerie/issues".to_owned(),
            note: "the customer archived the repository".to_owned(),
        }];
        for operation in &connector.operations {
            assert!(
                authorise(&connector, &denies, "api.example.test", &operation.template).is_err(),
                "the deny list did not cover {:?}",
                operation.name
            );
        }
        // The scope refuses a host or path that is outside it, for each operation too.
        let outside = ConnectorOperation {
            name: "elsewhere".to_owned(),
            op: Op::Read,
            method: "GET".to_owned(),
            template: "/repos/other/issues/{number}".to_owned(),
        };
        assert!(authorise(&connector, &[], "api.example.test", &outside.template).is_err());
        assert!(
            authorise(
                &connector,
                &[],
                "evil.example.test",
                &connector.operations[1].template
            )
            .is_err()
        );
    }

    #[test]
    fn the_built_in_presets_name_real_hosts_and_http_operations() {
        let ids: Vec<&str> = PRESETS.iter().map(|preset| preset.id).collect();
        for id in [
            "github",
            "azure-devops",
            "jira",
            "linear",
            "servicenow",
            "zendesk",
            "freescout",
        ] {
            assert!(ids.contains(&id), "the preset {id} is missing");
            let preset = preset(id).unwrap();
            assert!(!preset.host.is_empty());
            assert!(!preset.path_prefixes.is_empty());
            assert!(!preset.operations.is_empty());
            for operation in preset.operations {
                ConnectorOperation::parse(
                    operation.name,
                    operation.op,
                    operation.method,
                    operation.template,
                )
                .unwrap_or_else(|error| panic!("{id} {}: {}", operation.name, error.message()));
            }
        }
        assert!(preset("free-scout").is_none());
    }

    #[test]
    fn the_operations_name_the_interface_and_the_retry_rule() {
        for (text, op) in [
            ("read", Op::Read),
            ("query", Op::Query),
            ("create", Op::Create),
            ("update", Op::Update),
            ("delete", Op::Delete),
            ("webhook", Op::Webhook),
        ] {
            assert_eq!(Op::parse(text).unwrap(), op);
            assert_eq!(op.as_str(), text);
        }
        assert!(Op::parse("publish").is_err());
        assert!(!Op::Create.is_idempotent());
        assert!(!Op::Create.retryable());
        assert!(!Op::Delete.retryable(), "a delete is never retried blindly");
        assert!(Op::Read.retryable());
        assert_eq!(Op::Update.method(), "PUT");
        assert_eq!(Op::Delete.method(), "DELETE");
    }

    #[test]
    fn the_sql_transport_refuses_a_write_statement_at_the_desk() {
        // The property: only one SELECT or WITH statement gets in, and every write keyword is a
        // refusal. This is the construction that keeps a write out of the SQL transport.
        for statement in [
            "SELECT id, name FROM tickets",
            "select * from people where id = ?",
            "WITH recent AS (SELECT id FROM tickets) SELECT id FROM recent",
            "SELECT id FROM tickets;",
        ] {
            is_read_only_statement(statement)
                .unwrap_or_else(|error| panic!("{statement}: {}", error.message()));
        }
        for statement in [
            "",
            "DELETE FROM tickets",
            "UPDATE tickets SET state = 'closed'",
            "INSERT INTO tickets (id) VALUES (1)",
            "DROP TABLE tickets",
            "SELECT 1; DELETE FROM tickets",
            "WITH gone AS (DELETE FROM tickets RETURNING id) SELECT id FROM gone",
            "PRAGMA writable_schema = 1",
            "SELECT * FROM tickets WHERE note = 'delete'",
        ] {
            let refused = is_read_only_statement(statement).unwrap_err();
            assert_eq!(refused.code(), "invalid", "{statement}");
        }
    }

    #[tokio::test]
    async fn a_sql_connector_requires_a_secret_reference_and_a_read_statement() {
        let pool = pool().await;
        let base = |credential: &'static str, statement: &'static str| NewConnector {
            name: "tickets",
            kind: KIND_SQL,
            scope_kind: "system",
            scope_id: "aerie",
            host: "sql.example.test",
            port: 5432,
            path_prefixes: "/",
            request_template: "/",
            statement,
            login: "",
            operations: &[],
            response_schema: "",
            credential,
            write_credential: "",
            allow_private: false,
            allow_delete: false,
            rate_limit: 30,
            rate_window: 60,
            created_by: None,
        };
        let value = add(&pool, &base("a-connection-string", "SELECT 1")).await;
        assert!(value.unwrap_err().message().contains("secret reference"));
        let write = add(&pool, &base("secret://ci/sql", "DELETE FROM tickets")).await;
        assert!(write.unwrap_err().message().contains("write statement"));
        let made = add(&pool, &base("secret://ci/sql", "SELECT id FROM tickets"))
            .await
            .unwrap();
        assert_eq!(made.kind, KIND_SQL);
        assert_eq!(made.statement, "SELECT id FROM tickets");
        assert_eq!(made.operations.len(), 1);
        assert_eq!(made.operations[0].op, Op::Read);
        assert_eq!(made.operations[0].method, "SQL");
    }

    #[test]
    fn each_transport_kind_names_its_protocol_and_its_readiness() {
        assert_eq!(transport_operations(KIND_SQL)[0].method, "SQL");
        assert_eq!(transport_operations(KIND_IMAP)[0].op, Op::Read);
        assert_eq!(transport_operations(KIND_IMAP)[0].method, "IMAP");
        assert_eq!(transport_operations(KIND_SMTP)[0].op, Op::Create);
        assert_eq!(transport_operations(KIND_SMTP)[0].method, "SMTP");
        assert_eq!(transport_operations(KIND_SYSLOG)[0].method, "SYSLOG");
        for kind in KINDS {
            assert!(is_known_kind(kind));
        }
        assert!(!is_known_kind("carrier-pigeon"));
    }
}
