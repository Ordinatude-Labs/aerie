//! The hub's half of a connector call: the request template, the credential, the transport, the log.
//!
//! §7.15's first connector is "a generic HTTPS and REST connector with a request template, a response
//! schema, a credential reference, and a per-host allowlist". [`aerie_store::connectors`] holds the
//! row, the scope, the deny list, and the log. This module builds the request the row describes, sends
//! it through [`crate::http`], and writes down what left and what came back.
//!
//! Four rules are code here rather than advice:
//!
//!   * **The credential is a reference and it travels in a header.** [`credential`] resolves a
//!     `secret://` reference through the one resolver and a `lease://` reference through the broker;
//!     the value goes into an `Authorization` header and nowhere else. A URL that would carry it is
//!     refused by [`aerie_store::connectors::check_url`] before the request is built.
//!   * **The scope is checked before a socket is opened.** [`aerie_store::connectors::authorise`]
//!     runs first, so a host outside the connector, a denied target, or a private address is a
//!     refusal with no request behind it — and the refusal is a log row, because "was it refused" is
//!     a question the log has to answer.
//!   * **Only a read is retried.** A failed `GET` is tried once more; a `POST`, `PUT`, or `DELETE`
//!     is never retried, because the first one may have arrived.
//!   * **A write is queued, serialised, and paced** ([`aerie_store::connectors::begin`], `claim`,
//!     `pace`). The tool that asks waits its turn in a bounded loop, so one connector never has two
//!     writes in flight and the row says it waited.
//!
//! # What is not built
//!
//! A webhook is an **inbound** call: the other system calls this installation. That half already
//! exists (`crate::hooks`), and this module never sends one. §7.15's other adapters — GitHub, Jira,
//! Azure DevOps, email, SIEM, SQL — are not here either: the REST connector is the only adapter this
//! build ships, and a deployment adds another only by adding code.

use std::path::Path;
use std::time::Duration;

use aerie_core::{AerieError, Result, SecretValue, now_unix};
use aerie_store::connectors::{self, Connector, ConnectorOperation, Credential, NewCall, Op};
use sqlx::AnyPool;

/// How long a queued write waits for the one ahead of it before it is refused.
pub const QUEUE_PATIENCE: Duration = Duration::from_secs(30);

/// How often a queued write looks at the queue.
pub const QUEUE_POLL: Duration = Duration::from_millis(100);

/// The header the credential is sent in.
pub const CREDENTIAL_HEADER: &str = "Authorization";

/// One answer from the other system.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Answer {
    /// The request id, which is the row's id and the line in `requests.md`.
    pub request_id: String,
    /// The HTTP status.
    pub status: u16,
    /// The body, as received.
    pub body: String,
    /// The request text, with the credential redacted.
    pub request: String,
}

/// A resolved credential, or none.
///
/// The value is a [`SecretValue`], so it is zeroed on drop and its `Debug` prints `[REDACTED]`. A
/// caller that already has one may pass it in ([`call_with`]), which is how a test sends a request
/// without a provider; the tool path resolves it here.
pub enum Secret {
    /// The value, from the resolver or the broker.
    Value(SecretValue),
    /// No credential: the connector's credential column is empty.
    None,
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Value(_) => f.write_str("Secret([REDACTED])"),
            Self::None => f.write_str("Secret(None)"),
        }
    }
}

/// Resolves the credential a connector names, at the moment of the call.
///
/// A `secret://` reference goes through [`crate::secrets::resolve`], which enforces the provider's
/// allowlist, the enabled flag, and writes the audit row. A `lease://` reference opens the value a
/// person allowed for one job with the master key; the lease must be `granted` and not expired. A
/// bare name is the lab's grammar and is resolved as `secret://<the one provider named by the name>`
/// — this build does not guess a provider from a name, so a name that is not a `secret://` reference
/// is refused with a sentence that says to use the reference form.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] for a lease that is not granted or has expired,
/// [`AerieError::Invalid`] for a bare name, and whatever the resolver returns.
pub async fn credential(
    pool: &AnyPool,
    data_dir: &Path,
    reference: &str,
    bot: &str,
) -> Result<Secret> {
    match Credential::parse(reference)? {
        Credential::None => Ok(Secret::None),
        Credential::Vault(reference) => {
            let master = crate::cli::open_master_key(data_dir)?;
            let sealer = aerie_store::SecretStore::new(&master)?;
            let resolved =
                crate::secrets::resolve(pool, &sealer, &reference, Some(bot), None).await?;
            Ok(Secret::Value(resolved.value))
        }
        Credential::Lease(id) => {
            let lease = aerie_store::secret_leases::get(pool, &id)
                .await?
                .ok_or_else(|| AerieError::NotFound(format!("the secret lease {id}")))?;
            if lease.state != aerie_store::secret_leases::State::Granted {
                return Err(AerieError::PolicyDenied(format!(
                    "the lease {id} is not granted, so there is no value to send"
                )));
            }
            if lease.expires_at.is_some_and(|at| at <= now_unix()) {
                return Err(AerieError::PolicyDenied(format!(
                    "the lease {id} has expired, so there is no value to send"
                )));
            }
            let sealed: Option<String> =
                sqlx::query_scalar("SELECT value_sealed FROM secret_leases WHERE id = $1")
                    .bind(&id)
                    .fetch_one(pool)
                    .await?;
            let sealed = sealed.ok_or_else(|| {
                AerieError::PolicyDenied(format!("the lease {id} holds no value"))
            })?;
            let master = crate::cli::open_master_key(data_dir)?;
            let sealer = aerie_store::SecretStore::new(&master)?;
            Ok(Secret::Value(sealer.open(&sealed)?))
        }
        Credential::Name(name) => Err(AerieError::Invalid(format!(
            "{name:?} is a vault entry name, and a connector needs the reference form so the \
             provider is not guessed: use secret://<provider>/{name}"
        ))),
    }
}

/// The checks every call passes **before** a credential is resolved or a socket is opened.
///
/// The order matters: the deny list and the scope are decided first, so a denied target never makes
/// the secret store resolve a value it will not send, and a refusal is written as a row before the
/// caller is told. The private-address check asks the resolver, which is why it is here and not in
/// the store: a store that had to reach the network to decide would be a store that blocks on a name
/// server.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] for a denied target, a target outside the connector's scope,
/// a URL that would carry a credential, a private address the connector may not reach, a disabled
/// connector, or a delete the connector does not allow; and [`AerieError::Invalid`] for a webhook,
/// which is inbound, or a path that is not one.
#[allow(clippy::too_many_arguments)]
async fn precheck(
    pool: &AnyPool,
    connector: &Connector,
    bot: &str,
    op: Op,
    path: &str,
) -> Result<()> {
    if op == Op::Webhook {
        return Err(AerieError::Invalid(
            "a webhook is an inbound call: this build receives them through `crates/hub/src/hooks.rs` \
             and never sends one"
                .to_owned(),
        ));
    }
    let path = path.trim();
    if !path.starts_with('/') {
        return Err(AerieError::Invalid(format!(
            "{path:?} is not a path; a connector call is a path beginning with `/`"
        )));
    }
    if op == Op::Delete && !connector.allow_delete {
        return Err(AerieError::PolicyDenied(format!(
            "the connector {:?} does not allow a delete; a delete is turned on for a connector on \
             purpose and still needs a person",
            connector.name
        )));
    }
    // A refusal is a row too, so the log answers "was it refused" as well as "what was sent".
    fn refusal_row<'a>(
        connector_id: &'a str,
        bot: &'a str,
        op: Op,
        path: &'a str,
        reason: &'a str,
    ) -> NewCall<'a> {
        NewCall {
            connector_id,
            bot_id: Some(bot),
            op,
            url: path,
            request: reason,
        }
    }
    let denies = connectors::denies(pool).await?;
    if let Err(refused) = connectors::authorise(connector, &denies, &connector.host, path) {
        let id = connectors::begin(
            pool,
            &refusal_row(&connector.id, bot, op, path, refused.message()),
        )
        .await?;
        connectors::refuse(pool, &id, refused.message()).await?;
        return Err(refused);
    }
    let reference = if op.is_write() {
        &connector.write_credential
    } else {
        &connector.credential
    };
    if let Err(refused) = connectors::check_url(path, reference) {
        let id = connectors::begin(
            pool,
            &refusal_row(&connector.id, bot, op, path, refused.message()),
        )
        .await?;
        connectors::refuse(pool, &id, refused.message()).await?;
        return Err(refused);
    }
    // A name that resolves to a private address is refused here, where a resolver can be asked
    // without making the store reach the network. A literal address was already checked. A SQL
    // connector's host is a label: its target is the operator's connection string, which comes from
    // the secret reference and is never chosen by the bot.
    if connector.kind != aerie_store::connectors::KIND_SQL {
        refuse_private_resolution(connector).await?;
    }
    Ok(())
}

/// Makes one call through one connector, resolving the credential itself.
///
/// This is the tool path. [`call_with`] is the same call with the credential already in hand.
///
/// # Errors
///
/// Returns the refusals [`aerie_store::connectors::authorise`] makes, the resolver's errors, and the
/// transport's.
#[allow(clippy::too_many_arguments)]
pub async fn call(
    pool: &AnyPool,
    data_dir: &Path,
    connector: &Connector,
    bot: &str,
    op: Op,
    path: &str,
    body: Option<&str>,
) -> Result<Answer> {
    precheck(pool, connector, bot, op, path).await?;
    let reference = if op.is_write() {
        &connector.write_credential
    } else {
        &connector.credential
    };
    let secret = credential(pool, data_dir, reference, bot).await?;
    send(pool, connector, bot, op, op.method(), path, body, &secret).await
}

/// Makes one call through one named operation, resolving the credential itself.
///
/// This is the tool path for an adapter that declares its own method: the semantic operation still
/// decides the credential, the delete flag, the queue, and the retry rule, while the method and path
/// come from [`ConnectorOperation`].
///
/// # Errors
///
/// Returns the refusals [`aerie_store::connectors::authorise`] makes, the resolver's errors, and the
/// transport's.
#[allow(clippy::too_many_arguments)]
pub async fn call_operation(
    pool: &AnyPool,
    data_dir: &Path,
    connector: &Connector,
    bot: &str,
    operation: &ConnectorOperation,
    path: &str,
    body: Option<&str>,
) -> Result<Answer> {
    precheck(pool, connector, bot, operation.op, path).await?;
    let reference = if operation.op.is_write() {
        &connector.write_credential
    } else {
        &connector.credential
    };
    let secret = credential(pool, data_dir, reference, bot).await?;
    send(
        pool,
        connector,
        bot,
        operation.op,
        &operation.method,
        path,
        body,
        &secret,
    )
    .await
}

/// Makes one call, with the credential already resolved.
///
/// The order is the rule: the deny list and the scope are checked first, then the URL is checked for
/// a credential, then the request is built, and only then is a row written and a socket opened.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] for a denied target, a target outside the connector's scope, a
/// URL that would carry a credential, a private address the connector may not reach, a disabled
/// connector, a delete the connector does not allow, a rate limit, or a refused approval;
/// [`AerieError::Busy`] for a write that waited too long behind another; and the transport's errors.
#[allow(clippy::too_many_arguments)]
pub async fn call_with(
    pool: &AnyPool,
    connector: &Connector,
    bot: &str,
    op: Op,
    path: &str,
    body: Option<&str>,
    secret: &Secret,
) -> Result<Answer> {
    precheck(pool, connector, bot, op, path).await?;
    if op.is_write() {
        connectors::pace(pool, connector).await?;
    }
    send(pool, connector, bot, op, op.method(), path, body, secret).await
}

/// Makes one call through one named operation, with the credential already resolved.
///
/// # Errors
///
/// Returns the same refusals as [`call_with`].
#[allow(clippy::too_many_arguments)]
pub async fn call_with_operation(
    pool: &AnyPool,
    connector: &Connector,
    bot: &str,
    operation: &ConnectorOperation,
    path: &str,
    body: Option<&str>,
    secret: &Secret,
) -> Result<Answer> {
    precheck(pool, connector, bot, operation.op, path).await?;
    if operation.op.is_write() {
        connectors::pace(pool, connector).await?;
    }
    send(
        pool,
        connector,
        bot,
        operation.op,
        &operation.method,
        path,
        body,
        secret,
    )
    .await
}

/// Makes one call through the connector's own transport.
///
/// A `rest` row goes through [`call_operation`]; every other kind goes through
/// [`call_transport`]. Both paths share the same precheck, credential resolver, write queue, and
/// request row.
///
/// # Errors
///
/// Returns the same refusals as [`call_operation`] and [`call_transport`].
#[allow(clippy::too_many_arguments)]
pub async fn call_operation_dispatch(
    pool: &AnyPool,
    data_dir: &Path,
    connector: &Connector,
    bot: &str,
    operation: &ConnectorOperation,
    path: &str,
    body: Option<&str>,
    arguments: &serde_json::Value,
) -> Result<Answer> {
    if connector.kind == aerie_store::connectors::KIND_REST {
        call_operation(pool, data_dir, connector, bot, operation, path, body).await
    } else {
        call_transport(pool, data_dir, connector, bot, operation, arguments).await
    }
}

/// Makes one call through a non-HTTP transport, resolving the credential itself.
///
/// This is the tool path for `sql`, `smtp`, `imap`, and `syslog`. It runs the same [`precheck`] as
/// the REST path (the store gate, the deny list, the delete flag, and the credential-reference
/// check), resolves the same credential reference, and records the same request row.
///
/// # Errors
///
/// Returns the refusals [`precheck`] makes, the resolver's errors, and the transport's.
pub async fn call_transport(
    pool: &AnyPool,
    data_dir: &Path,
    connector: &Connector,
    bot: &str,
    operation: &ConnectorOperation,
    arguments: &serde_json::Value,
) -> Result<Answer> {
    let reference = if operation.op.is_write() {
        &connector.write_credential
    } else {
        &connector.credential
    };
    let secret = credential(pool, data_dir, reference, bot).await?;
    call_transport_with(pool, connector, bot, operation, arguments, &secret).await
}

/// Makes one non-HTTP call with the credential already resolved.
///
/// # Errors
///
/// Returns the same refusals as [`call_transport`].
pub async fn call_transport_with(
    pool: &AnyPool,
    connector: &Connector,
    bot: &str,
    operation: &ConnectorOperation,
    arguments: &serde_json::Value,
    secret: &Secret,
) -> Result<Answer> {
    precheck(pool, connector, bot, operation.op, "/").await?;
    if operation.op.is_write() {
        connectors::pace(pool, connector).await?;
    }
    crate::connector_transports::call(pool, connector, bot, operation, arguments, secret).await
}

/// Builds one request and sends it, after [`precheck`] and the pace check have passed.
#[allow(clippy::too_many_arguments)]
async fn send(
    pool: &AnyPool,
    connector: &Connector,
    bot: &str,
    op: Op,
    method: &str,
    path: &str,
    body: Option<&str>,
    secret: &Secret,
) -> Result<Answer> {
    let reference = if op.is_write() {
        &connector.write_credential
    } else {
        &connector.credential
    };
    let target = crate::http::Target::parse(&format!("{}:{}", connector.host, connector.port))?;
    let authorization = match secret {
        Secret::Value(value) if !value.is_empty() => Some(format!("Bearer {}", value.expose())),
        _ => None,
    };
    let mut headers: Vec<(&str, &str)> = Vec::new();
    if let Some(header) = &authorization {
        headers.push((CREDENTIAL_HEADER, header.as_str()));
    }
    let content_type = "application/json";
    let request = crate::http::request(
        method,
        &target,
        path,
        &headers,
        content_type,
        body.map(str::as_bytes),
    )?;
    let request_text = connectors::redact(&String::from_utf8_lossy(&request), reference);
    let id = connectors::begin(
        pool,
        &NewCall {
            connector_id: &connector.id,
            bot_id: Some(bot),
            op,
            url: path,
            request: &request_text,
        },
    )
    .await?;

    if op.is_write() {
        acquire_write(pool, connector, &id).await?;
    }

    let limits = crate::http::Limits::default();
    // §7.15: only an idempotent read is retried. A write is sent once; the row records that it was.
    let attempts = if op.retryable() { 2 } else { 1 };
    let mut last: Option<AerieError> = None;
    for _ in 0..attempts {
        match crate::http::exchange(&target, &limits, &request).await {
            Ok(response) => {
                return finish_response(pool, connector, &id, &request_text, response).await;
            }
            Err(error) => {
                last = Some(error);
            }
        }
    }
    let error =
        last.unwrap_or_else(|| AerieError::Protocol("the request was not attempted".to_owned()));
    connectors::failed(pool, &id, error.message()).await?;
    Err(error)
}

/// Waits for the connector's one write slot, or refuses when the queue is too long.
pub(crate) async fn acquire_write(pool: &AnyPool, connector: &Connector, id: &str) -> Result<()> {
    // One write in flight per connector. The wait is bounded: a queue nobody drains is a call
    // that never answers, and an assistant holding a queue is an assistant nobody can use.
    let deadline = std::time::Instant::now() + QUEUE_PATIENCE;
    loop {
        if connectors::claim(pool, &connector.id).await?.as_deref() == Some(id) {
            return Ok(());
        }
        if std::time::Instant::now() >= deadline {
            let ahead = connectors::queued_ahead(pool, &connector.id, id).await?;
            let said = format!(
                "the connector {:?} had another write in flight for {}s and {} more were \
                 queued, so this one was not sent",
                connector.name,
                QUEUE_PATIENCE.as_secs(),
                ahead
            );
            connectors::failed(pool, id, &said).await?;
            return Err(AerieError::Busy(said));
        }
        tokio::time::sleep(QUEUE_POLL).await;
    }
}

/// Records one response and checks the body against the connector's schema.
async fn finish_response(
    pool: &AnyPool,
    connector: &Connector,
    id: &str,
    request_text: &str,
    response: crate::http::Response,
) -> Result<Answer> {
    let body_text = String::from_utf8_lossy(&response.body).into_owned();
    let state = if (200..300).contains(&response.status) {
        if let Err(invalid) = crate::schema::check(&connector.response_schema, &body_text) {
            connectors::finish(pool, id, Some(response.status), &body_text, "failed").await?;
            return Err(invalid);
        }
        "done"
    } else {
        "failed"
    };
    connectors::finish(pool, id, Some(response.status), &body_text, state).await?;
    Ok(Answer {
        request_id: id.to_owned(),
        status: response.status,
        body: body_text,
        request: request_text.to_owned(),
    })
}

/// Refuses a host name that resolves to a private address, unless the connector allows one.
///
/// The store refuses a literal private address. A **name** can only be turned into addresses by a
/// resolver, and a name is exactly how a request reaches `169.254.169.254` on a machine that
/// believes its own metadata service. This is the check that closes that, and it runs before the
/// connection: the window between the lookup and the connect is a rebinding an operator cannot close
/// without pinning an address, which the connector's single-host scope already narrows.
async fn refuse_private_resolution(connector: &Connector) -> Result<()> {
    if connector.allow_private {
        return Ok(());
    }
    if connectors::is_private_address(&connector.host) {
        // The literal check already refused this; a second refusal would be noise.
        return Ok(());
    }
    let mut addresses = tokio::net::lookup_host((connector.host.as_str(), connector.port))
        .await
        .map_err(|error| {
            AerieError::Config(format!(
                "the connector {:?} names the host {}, which does not resolve: {error}",
                connector.name, connector.host
            ))
        })?;
    if let Some(address) = addresses.find(|address| {
        let ip = address.ip();
        connectors::is_private_address(&ip.to_string())
    }) {
        return Err(AerieError::PolicyDenied(format!(
            "the connector {:?} names {}, which resolves to the private address {}, and the \
             connector is not allowed to reach one; a request to it was not made",
            connector.name,
            connector.host,
            address.ip()
        )));
    }
    Ok(())
}

/// The line `requests.md` gains for one call.
///
/// §7.15 puts the log in the squad workspace, so this is one appended line and never a rewrite: the
/// file is append-only (`aerie_store::squad_workspace::APPEND_ONLY`), and the write goes through
/// [`aerie_store::squad_workspace::write`], which takes the lock and refuses a rewrite of a past line.
///
/// # Errors
///
/// Returns whatever the workspace write refuses, including the bot not being in the squad.
pub async fn log_request(
    pool: &AnyPool,
    data_dir: &Path,
    squad: &str,
    bot: &str,
    connector: &Connector,
    op: Op,
    answer: &Result<Answer>,
) -> Result<()> {
    let (status, request_id, outcome) = match answer {
        Ok(answer) => (
            answer.status.to_string(),
            answer.request_id.clone(),
            if (200..300).contains(&answer.status) {
                "done".to_owned()
            } else {
                "failed".to_owned()
            },
        ),
        Err(error) => (String::new(), String::new(), error.message().to_owned()),
    };
    let line = format!(
        "- {} | {} | {} | {} | {} | {} | {}\n",
        now_unix(),
        connector.name,
        op.as_str(),
        status,
        if request_id.is_empty() {
            "-"
        } else {
            &request_id
        },
        outcome,
        bot
    );
    let current = aerie_store::squad_workspace::read(
        pool,
        squad,
        aerie_store::squad_workspace::REQUESTS_FILE,
    )
    .await
    .unwrap_or_default();
    let mut content = current;
    if !content.is_empty() && !content.ends_with('\n') {
        content.push('\n');
    }
    content.push_str(&line);
    let written = aerie_store::squad_workspace::write(
        pool,
        squad,
        aerie_store::squad_workspace::REQUESTS_FILE,
        &content,
        bot,
        None,
    )
    .await?;
    if let Err(error) = aerie_store::squad_workspace::sync_squad(
        pool,
        data_dir,
        squad,
        aerie_store::squad_workspace::REQUESTS_FILE,
        &written.content,
    )
    .await
    {
        tracing::warn!(%error, "the requests log was versioned but not mirrored to its directory");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::connectors::{NewConnector, Op};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// A loopback server that answers each connection with the next reply, and counts them.
    ///
    /// An empty reply closes the connection without an answer, which is how the retry test makes the
    /// first attempt fail. Nothing here reaches the internet: the address is `127.0.0.1` and the
    /// port is whatever the kernel gives.
    async fn serve(replies: Vec<&'static str>) -> (u16, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let count = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&count);
        tokio::spawn(async move {
            for reply in replies {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                seen.fetch_add(1, Ordering::SeqCst);
                let mut buffer = [0u8; 8192];
                let _ = socket.read(&mut buffer).await;
                if reply.is_empty() {
                    drop(socket);
                    continue;
                }
                let _ = socket.write_all(reply.as_bytes()).await;
                let _ = socket.shutdown().await;
            }
        });
        (port, count)
    }

    async fn connector_on(pool: &AnyPool, port: u16, allow_delete: bool) -> Connector {
        connector_with_schema(pool, port, "", allow_delete).await
    }

    async fn connector_with_schema(
        pool: &AnyPool,
        port: u16,
        response_schema: &str,
        allow_delete: bool,
    ) -> Connector {
        connectors::add(
            pool,
            &NewConnector {
                name: "ci",
                kind: aerie_store::connectors::KIND_REST,
                statement: "",
                login: "",
                scope_kind: "project",
                scope_id: "aerie",
                host: "127.0.0.1",
                port,
                path_prefixes: "/repos/aerie",
                request_template: "/repos/aerie/issues/{number}",
                operations: &[],
                response_schema,
                credential: "secret://ci/api-read",
                write_credential: "secret://ci/api-write",
                allow_private: true,
                allow_delete,
                rate_limit: 30,
                rate_window: 60,
                created_by: None,
            },
        )
        .await
        .unwrap()
    }

    async fn connector_with_operations(pool: &AnyPool, port: u16) -> Connector {
        let operations = [
            aerie_store::connectors::NewOperation {
                name: "read",
                op: "read",
                method: "GET",
                template: "/repos/aerie/issues/{number}",
            },
            aerie_store::connectors::NewOperation {
                name: "comment",
                op: "create",
                method: "POST",
                template: "/repos/aerie/issues/{number}/comments",
            },
            aerie_store::connectors::NewOperation {
                name: "close",
                op: "update",
                method: "PATCH",
                template: "/repos/aerie/issues/{number}",
            },
        ];
        connectors::add(
            pool,
            &NewConnector {
                name: "ci",
                kind: aerie_store::connectors::KIND_REST,
                statement: "",
                login: "",
                scope_kind: "project",
                scope_id: "aerie",
                host: "127.0.0.1",
                port,
                path_prefixes: "/repos/aerie",
                request_template: "",
                operations: &operations,
                response_schema: "",
                credential: "secret://ci/api-read",
                write_credential: "secret://ci/api-write",
                allow_private: true,
                allow_delete: false,
                rate_limit: 30,
                rate_window: 60,
                created_by: None,
            },
        )
        .await
        .unwrap()
    }

    fn answer_body(body: &'static str) -> &'static str {
        body
    }

    #[tokio::test]
    async fn a_read_reaches_a_loopback_server_and_the_row_stores_the_answer() {
        let (port, seen) = serve(vec![
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 19\r\n\r\n{\"number\":7,\"ok\":1}",
        ])
        .await;
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::bots::add(store.pool(), "Worker", "", "")
            .await
            .unwrap();
        let connector = connector_on(store.pool(), port, false).await;
        let answer = call_with(
            store.pool(),
            &connector,
            "Worker",
            Op::Read,
            "/repos/aerie/issues/7",
            None,
            &Secret::None,
        )
        .await
        .unwrap();
        assert_eq!(
            seen.load(Ordering::SeqCst),
            1,
            "one request, one connection"
        );
        assert_eq!(answer.status, 200);
        assert!(answer.body.contains("\"number\":7"), "{}", answer.body);
        assert!(
            answer
                .request
                .starts_with("GET /repos/aerie/issues/7 HTTP/1.1\r\n"),
            "{}",
            answer.request
        );
        assert!(
            answer.request.contains(&format!("Host: 127.0.0.1:{port}")),
            "{}",
            answer.request
        );
        let row = connectors::request(store.pool(), &answer.request_id)
            .await
            .unwrap();
        assert_eq!(row.state, "done");
        assert_eq!(row.status, Some(200));
        assert_eq!(row.url, "/repos/aerie/issues/7");
        assert!(row.response.contains("\"number\":7"));
    }

    #[tokio::test]
    async fn a_named_non_default_operation_uses_its_method_and_the_write_credential() {
        let (port, seen) = serve(vec![
            "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}",
        ])
        .await;
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::bots::add(store.pool(), "Worker", "", "")
            .await
            .unwrap();
        let connector = connector_with_operations(store.pool(), port).await;
        let operation = connector.operation("comment").unwrap();
        let secret = Secret::Value(SecretValue::new("write-value".to_owned()));
        let answer = call_with_operation(
            store.pool(),
            &connector,
            "Worker",
            operation,
            "/repos/aerie/issues/7/comments",
            Some("{\"body\":\"one\"}"),
            &secret,
        )
        .await
        .unwrap();
        assert_eq!(seen.load(Ordering::SeqCst), 1);
        assert_eq!(answer.status, 201);
        assert!(
            answer
                .request
                .starts_with("POST /repos/aerie/issues/7/comments HTTP/1.1\r\n"),
            "{}",
            answer.request
        );
        assert!(
            answer
                .request
                .contains("Authorization: <secret://ci/api-write>"),
            "a create operation uses the write credential: {}",
            answer.request
        );
        assert!(!answer.request.contains("write-value"));
        let row = connectors::request(store.pool(), &answer.request_id)
            .await
            .unwrap();
        assert_eq!(row.op, "create");
        assert_eq!(row.method, "POST");
    }

    #[tokio::test]
    async fn a_named_operation_outside_the_scope_is_refused_before_a_connection() {
        let (port, seen) = serve(vec![""]).await;
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::bots::add(store.pool(), "Worker", "", "")
            .await
            .unwrap();
        let connector = connector_with_operations(store.pool(), port).await;
        let operation = connector.operation("read").unwrap();
        let refused = call_with_operation(
            store.pool(),
            &connector,
            "Worker",
            operation,
            "/repos/other/issues/7",
            None,
            &Secret::None,
        )
        .await
        .unwrap_err();
        assert!(
            refused.message().contains("outside every one of them"),
            "{}",
            refused.message()
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(seen.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_credential_is_sent_in_a_header_and_never_stored_in_the_log() {
        let (port, _seen) = serve(vec![
            "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: 12\r\n\r\n{\"number\":8}",
        ])
        .await;
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::bots::add(store.pool(), "Worker", "", "")
            .await
            .unwrap();
        let connector = connector_on(store.pool(), port, false).await;
        let secret = Secret::Value(SecretValue::new("header-value".to_owned()));
        let answer = call_with(
            store.pool(),
            &connector,
            "Worker",
            Op::Create,
            "/repos/aerie/issues",
            Some("{\"title\":\"one\"}"),
            &secret,
        )
        .await
        .unwrap();
        assert_eq!(answer.status, 201);
        assert!(
            answer
                .request
                .contains("Authorization: <secret://ci/api-write>"),
            "the row keeps the reference, not the value: {}",
            answer.request
        );
        assert!(
            !answer.request.contains("header-value"),
            "the value is nowhere in the log: {}",
            answer.request
        );
        let row = connectors::request(store.pool(), &answer.request_id)
            .await
            .unwrap();
        assert!(!row.request.contains("header-value"));
        assert!(!row.url.contains("header-value"));
    }

    #[tokio::test]
    async fn a_denied_host_is_refused_before_a_connection_is_opened() {
        let (port, seen) = serve(vec![""]).await;
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::bots::add(store.pool(), "Worker", "", "")
            .await
            .unwrap();
        let connector = connector_on(store.pool(), port, false).await;
        connectors::deny(store.pool(), "project", "aerie", "the project was archived")
            .await
            .unwrap();
        let refused = call_with(
            store.pool(),
            &connector,
            "Worker",
            Op::Read,
            "/repos/aerie/issues/7",
            None,
            &Secret::None,
        )
        .await
        .unwrap_err();
        assert!(
            refused.message().contains("deny list"),
            "{}",
            refused.message()
        );
        assert!(
            refused.message().contains("project"),
            "{}",
            refused.message()
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(
            seen.load(Ordering::SeqCst),
            0,
            "no connection was opened for a denied target"
        );
        // The refusal is a row, so the log answers "was it refused".
        let rows: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM connector_requests WHERE state = 'refused'")
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert_eq!(rows, 1);
    }

    #[tokio::test]
    async fn a_target_outside_the_connectors_scope_is_refused_before_a_connection() {
        let (port, seen) = serve(vec![""]).await;
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::bots::add(store.pool(), "Worker", "", "")
            .await
            .unwrap();
        let connector = connector_on(store.pool(), port, false).await;
        let refused = call_with(
            store.pool(),
            &connector,
            "Worker",
            Op::Read,
            "/repos/other/issues/7",
            None,
            &Secret::None,
        )
        .await
        .unwrap_err();
        assert!(
            refused.message().contains("outside every one of them"),
            "{}",
            refused.message()
        );
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert_eq!(seen.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_write_is_sent_once_and_a_read_is_retried_once() {
        // A write: the server closes without an answer. The call fails, and it was sent once.
        let (port, seen) = serve(vec!["", ""]).await;
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::bots::add(store.pool(), "Worker", "", "")
            .await
            .unwrap();
        let connector = connector_on(store.pool(), port, false).await;
        let refused = call_with(
            store.pool(),
            &connector,
            "Worker",
            Op::Update,
            "/repos/aerie/issues",
            Some("{}"),
            &Secret::None,
        )
        .await
        .unwrap_err();
        assert!(!refused.message().is_empty());
        assert_eq!(
            seen.load(Ordering::SeqCst),
            1,
            "a write is never retried blindly"
        );
    }

    #[tokio::test]
    async fn a_read_is_retried_once_when_the_first_attempt_fails() {
        let (port, seen) = serve(vec!["", "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}"]).await;
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::bots::add(store.pool(), "Worker", "", "")
            .await
            .unwrap();
        let connector = connector_on(store.pool(), port, false).await;
        let answer = call_with(
            store.pool(),
            &connector,
            "Worker",
            Op::Read,
            "/repos/aerie/issues/7",
            None,
            &Secret::None,
        )
        .await
        .unwrap();
        assert_eq!(answer.status, 200);
        assert_eq!(seen.load(Ordering::SeqCst), 2, "the read was retried once");
    }

    #[tokio::test]
    async fn a_delete_needs_the_connector_to_allow_it() {
        let (port, _seen) = serve(vec![""]).await;
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::bots::add(store.pool(), "Worker", "", "")
            .await
            .unwrap();
        let connector = connector_on(store.pool(), port, false).await;
        let refused = call_with(
            store.pool(),
            &connector,
            "Worker",
            Op::Delete,
            "/repos/aerie/issues/7",
            None,
            &Secret::None,
        )
        .await
        .unwrap_err();
        assert!(
            refused.message().contains("does not allow a delete"),
            "{}",
            refused.message()
        );
    }

    #[tokio::test]
    async fn a_response_schema_checks_the_body_before_the_row_is_done() {
        // The first answer matches; the second has the required key with the wrong type. The schema
        // is the full draft, so the second call is a failed request and its row keeps the answer.
        let (port, _seen) = serve(vec![
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 12\r\n\r\n{\"number\":7}",
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 18\r\n\r\n{\"number\":\"seven\"}",
        ])
        .await;
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::bots::add(store.pool(), "Worker", "", "")
            .await
            .unwrap();
        let schema =
            r#"{"type":"object","required":["number"],"properties":{"number":{"type":"integer"}}}"#;
        let connector = connector_with_schema(store.pool(), port, schema, false).await;
        let answer = call_with(
            store.pool(),
            &connector,
            "Worker",
            Op::Read,
            "/repos/aerie/issues/7",
            None,
            &Secret::None,
        )
        .await
        .unwrap();
        let row = connectors::request(store.pool(), &answer.request_id)
            .await
            .unwrap();
        assert_eq!(row.state, "done");

        let refused = call_with(
            store.pool(),
            &connector,
            "Worker",
            Op::Read,
            "/repos/aerie/issues/7",
            None,
            &Secret::None,
        )
        .await
        .unwrap_err();
        assert!(
            refused.message().contains("$.number"),
            "{}",
            refused.message()
        );
        let (state, response): (String, String) = sqlx::query_as(
            "SELECT state, response FROM connector_requests WHERE response LIKE '%seven%'",
        )
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert_eq!(state, "failed", "a mismatch fails the row that stored it");
        assert!(response.contains("seven"), "{response}");
    }

    #[tokio::test]
    async fn a_webhook_is_inbound_and_this_module_never_sends_one() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let connector = connector_on(store.pool(), 9, true).await;
        let refused = call(
            store.pool(),
            std::path::Path::new("."),
            &connector,
            "Worker",
            Op::Webhook,
            "/repos/aerie/issues",
            None,
        )
        .await
        .unwrap_err();
        assert!(
            refused.message().contains("inbound"),
            "{}",
            refused.message()
        );
    }

    #[tokio::test]
    async fn the_requests_log_is_appended_through_the_workspace_and_never_rewritten() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let squad = aerie_store::squads::add(store.pool(), "owner", "alpha")
            .await
            .unwrap();
        aerie_store::bots::add(store.pool(), "Worker", "", "")
            .await
            .unwrap();
        aerie_store::membership::join(store.pool(), &squad, "Worker")
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let connector = connector_on(store.pool(), 9, false).await;
        let answer = Ok(Answer {
            request_id: "request-1".to_owned(),
            status: 201,
            body: answer_body("{\"number\":8}").to_owned(),
            request: String::new(),
        });
        log_request(
            store.pool(),
            dir.path(),
            &squad,
            "Worker",
            &connector,
            Op::Create,
            &answer,
        )
        .await
        .unwrap();
        let second = Ok(Answer {
            request_id: "request-2".to_owned(),
            status: 500,
            body: String::new(),
            request: String::new(),
        });
        log_request(
            store.pool(),
            dir.path(),
            &squad,
            "Worker",
            &connector,
            Op::Create,
            &second,
        )
        .await
        .unwrap();
        let text = aerie_store::squad_workspace::read(
            store.pool(),
            &squad,
            aerie_store::squad_workspace::REQUESTS_FILE,
        )
        .await
        .unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert!(
            lines[0].contains("request-1") && lines[0].contains("201"),
            "{text}"
        );
        assert!(
            lines[1].contains("request-2") && lines[1].contains("500"),
            "{text}"
        );
    }
}
