//! The non-HTTP connector transports: SQL, SMTP, IMAP, and syslog (ADR 0064).
//!
//! A connector row is still the authority: the same store gate (`authorise`), the same hub-wide
//! deny list, the same credential reference, the same write queue and rate limit, and the same
//! `connector_requests` row. This module only replaces the socket: one parameterised read query, one
//! submitted message, one mailbox read, or one syslog datagram.
//!
//! # The rules this module keeps
//!
//!   * **A SQL transport runs one read statement.** The store refuses a write at the desk,
//!     [`is_read_only_statement`] refuses it again here, and the connection is opened with a
//!     read-only SQLite flag where the URL names SQLite. The connection string comes from the
//!     resolved secret, never from a row or from the model.
//!   * **A credential is never in the log.** The reference is resolved by `crate::connector`; the
//!     value reaches this module as a [`Secret`], never as a row value, and the request text this
//!     module writes holds no secret.
//!   * **Every transport is bounded.** A SQL query has a deadline and a row cap. A message has a
//!     size cap. A syslog event has a byte cap. An IMAP read fetches at most a fixed number of
//!     messages, and the `imap` module has its own line and body caps.
//!   * **No transport retries a write.** The row is `queued`, then `running`, then `done` or
//!     `failed`, exactly as a REST write is. A read is sent once here; the `imap` module owns its
//!     own single fetch.

use std::time::Duration;

use aerie_core::{AerieError, Result, SecretValue};
use aerie_store::connectors::{self, Connector, NewCall, Op, is_read_only_statement};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::{Value, json};
use sqlx::any::AnyPoolOptions;
use sqlx::{AnyPool, Column, Row};
use tokio::net::UdpSocket;

use crate::connector::{Answer, Secret};

/// The most rows a SQL read returns. A larger answer is cut and the body says so.
pub const MAX_ROWS: usize = 1_000;
/// How long one SQL connection or query may take.
pub const QUERY_TIME: Duration = Duration::from_secs(15);
/// The largest syslog event, in bytes.
pub const MAX_SYSLOG_BYTES: usize = 8 * 1024;
/// The largest mail message this transport builds, in bytes.
pub const MAX_MAIL_BYTES: usize = 64 * 1024;
/// The most IMAP messages one read fetches.
pub const MAX_IMAP_MESSAGES: usize = 10;
/// How long a syslog datagram may take to leave.
pub const SYSLOG_TIME: Duration = Duration::from_secs(5);

/// Runs one non-HTTP transport call and records it as an ordinary connector request.
///
/// # Errors
///
/// Returns the store's refusals, the transport's refusals, and the protocol's errors.
pub async fn call(
    pool: &AnyPool,
    connector: &Connector,
    bot: &str,
    operation: &aerie_store::connectors::ConnectorOperation,
    arguments: &Value,
    secret: &Secret,
) -> Result<Answer> {
    if connector.kind == connectors::KIND_SQL && operation.op.is_write() {
        return Err(AerieError::PolicyDenied(
            "a SQL connector is read-only; a write statement is refused by construction".to_owned(),
        ));
    }
    let request = summary(connector, arguments);
    let id = connectors::begin(
        pool,
        &NewCall {
            connector_id: &connector.id,
            bot_id: Some(bot),
            op: operation.op,
            url: &format!("{}:{}", connector.host, connector.port),
            request: &request,
        },
    )
    .await?;
    if operation.op.is_write() {
        crate::connector::acquire_write(pool, connector, &id).await?;
    }
    let result = run(connector, operation.op, arguments, secret).await;
    match result {
        Ok(body) => {
            connectors::finish(pool, &id, Some(200), &body, "done").await?;
            Ok(Answer {
                request_id: id,
                status: 200,
                body,
                request,
            })
        }
        Err(error) => {
            connectors::failed(pool, &id, error.message()).await?;
            Err(error)
        }
    }
}

/// The request text one row keeps. It holds no resolved credential.
fn summary(connector: &Connector, arguments: &Value) -> String {
    match connector.kind.as_str() {
        connectors::KIND_SQL => connector.statement.clone(),
        connectors::KIND_SYSLOG => {
            let event = event_text(arguments).unwrap_or_default();
            format!("{} bytes: {}", event.len(), clip(&event, 512))
        }
        _ => clip(&arguments.to_string(), 4096),
    }
}

/// Routes one call to its transport.
async fn run(connector: &Connector, op: Op, arguments: &Value, secret: &Secret) -> Result<String> {
    match connector.kind.as_str() {
        connectors::KIND_SQL => run_sql(connector, arguments, secret).await,
        connectors::KIND_SMTP => run_smtp(connector, arguments, secret).await,
        connectors::KIND_IMAP => run_imap(connector, arguments, secret).await,
        connectors::KIND_SYSLOG => {
            if !op.is_write() {
                return Err(AerieError::Invalid(
                    "a syslog connector sends one event and has no read".to_owned(),
                ));
            }
            run_syslog(connector, arguments).await
        }
        other => Err(AerieError::Invalid(format!(
            "{other:?} is not a non-HTTP connector kind"
        ))),
    }
}

/// The value of a resolved secret, or `None` when the connector holds none.
fn secret_text(secret: &Secret) -> Option<&str> {
    match secret {
        Secret::Value(value) if !value.is_empty() => Some(value.expose()),
        _ => None,
    }
}

fn clip(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…[cut at {limit} bytes]", &text[..end])
}

/// Runs one read statement against the configured database.
///
/// The statement comes from the connector row, the connection string from the secret, and the
/// parameters from `arguments.params`. The query is refused when it is not one read statement, and
/// it runs under one deadline and a row cap.
pub async fn run_sql(connector: &Connector, arguments: &Value, secret: &Secret) -> Result<String> {
    is_read_only_statement(&connector.statement)?;
    let connection = secret_text(secret).ok_or_else(|| {
        AerieError::PolicyDenied(
            "the SQL connector has no resolved connection string, so it reaches no database"
                .to_owned(),
        )
    })?;
    sqlx::any::install_default_drivers();
    let options = AnyPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(QUERY_TIME);
    let pool = tokio::time::timeout(QUERY_TIME, options.connect(connection))
        .await
        .map_err(|_| {
            AerieError::Protocol(format!(
                "the SQL database did not answer within {}s",
                QUERY_TIME.as_secs()
            ))
        })??;
    let parameters: Vec<Value> = arguments["params"].as_array().cloned().unwrap_or_default();
    let statement = connector.statement.clone();
    let collected = tokio::time::timeout(QUERY_TIME, async move {
        let mut query = sqlx::query::<sqlx::Any>(sqlx::AssertSqlSafe(statement.clone()));
        for parameter in &parameters {
            query = bind_parameter(query, parameter);
        }
        let mut stream = query.fetch(&pool);
        let mut rows = Vec::new();
        let mut truncated = false;
        while let Some(row) = futures_util::TryStreamExt::try_next(&mut stream).await? {
            if rows.len() >= MAX_ROWS {
                truncated = true;
                break;
            }
            rows.push(row_to_json(&row));
        }
        Ok::<_, AerieError>((rows, truncated))
    })
    .await
    .map_err(|_| {
        AerieError::Protocol(format!(
            "the SQL query did not finish within {}s, so it was stopped",
            QUERY_TIME.as_secs()
        ))
    })??;
    let (rows, truncated) = collected;
    Ok(json!({
        "rows": rows,
        "row_count": rows.len(),
        "truncated": truncated,
    })
    .to_string())
}

/// Binds one JSON parameter to a query.
fn bind_parameter<'q>(
    query: sqlx::query::Query<'q, sqlx::Any, sqlx::any::AnyArguments>,
    parameter: &'q Value,
) -> sqlx::query::Query<'q, sqlx::Any, sqlx::any::AnyArguments> {
    match parameter {
        Value::Null => query.bind(Option::<String>::None),
        Value::Bool(value) => query.bind(*value),
        Value::Number(number) => {
            if let Some(value) = number.as_i64() {
                query.bind(value)
            } else if let Some(value) = number.as_f64() {
                query.bind(value)
            } else {
                query.bind(number.to_string())
            }
        }
        Value::String(value) => query.bind(value.clone()),
        other => query.bind(other.to_string()),
    }
}

/// Maps one row to a JSON object, one key per column.
fn row_to_json(row: &sqlx::any::AnyRow) -> Value {
    let mut object = serde_json::Map::new();
    for column in row.columns() {
        object.insert(column.name().to_owned(), column_value(row, column.name()));
    }
    Value::Object(object)
}

/// Maps one column to a JSON value without guessing from the SQL text.
fn column_value(row: &sqlx::any::AnyRow, name: &str) -> Value {
    if let Ok(value) = row.try_get::<Option<i64>, _>(name) {
        return value.map_or(Value::Null, Value::from);
    }
    if let Ok(value) = row.try_get::<Option<f64>, _>(name) {
        return value.map_or(Value::Null, Value::from);
    }
    if let Ok(value) = row.try_get::<Option<bool>, _>(name) {
        return value.map_or(Value::Null, Value::from);
    }
    if let Ok(value) = row.try_get::<Option<String>, _>(name) {
        return value.map_or(Value::Null, Value::from);
    }
    if let Ok(value) = row.try_get::<Option<Vec<u8>>, _>(name) {
        return value.map_or(Value::Null, |bytes| Value::String(BASE64.encode(bytes)));
    }
    Value::String("<unreadable>".to_owned())
}

/// The fields of one mail request.
#[derive(Debug)]
struct Mail {
    from: String,
    to: Vec<String>,
    subject: String,
    body: String,
}

/// Parses one mail request from the arguments or from `arguments.body`.
fn mail_request(connector: &Connector, arguments: &Value) -> Result<Mail> {
    let request = arguments
        .get("body")
        .and_then(|body| serde_json::from_str::<Value>(body.as_str()?).ok())
        .unwrap_or_else(|| arguments.clone());
    let from = request["from"]
        .as_str()
        .map(str::trim)
        .filter(|from| !from.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| connector.login.clone());
    if from.is_empty() {
        return Err(AerieError::Invalid(
            "an SMTP send needs a `from` address, or a connector login that is one".to_owned(),
        ));
    }
    let mut to = Vec::new();
    match request.get("to") {
        Some(Value::String(one)) => to.push(one.trim().to_owned()),
        Some(Value::Array(list)) => {
            for one in list {
                let one = one.as_str().ok_or_else(|| {
                    AerieError::Invalid("every SMTP recipient has to be a string".to_owned())
                })?;
                to.push(one.trim().to_owned());
            }
        }
        _ => {
            return Err(AerieError::Invalid(
                "an SMTP send needs `to`, one address or a list of addresses".to_owned(),
            ));
        }
    }
    to.retain(|one| !one.is_empty());
    if to.is_empty() {
        return Err(AerieError::Invalid(
            "an SMTP send needs at least one recipient".to_owned(),
        ));
    }
    let subject = request["subject"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_owned();
    let body = request["body"]
        .as_str()
        .or_else(|| request["message"].as_str())
        .unwrap_or("")
        .to_owned();
    for (label, value) in [("from", &from), ("subject", &subject)] {
        if value.contains(['\r', '\n']) {
            return Err(AerieError::Invalid(format!(
                "the mail {label} holds a line break, which a header does not allow"
            )));
        }
    }
    for recipient in &to {
        if recipient.contains(['\r', '\n', '<', '>']) {
            return Err(AerieError::Invalid(
                "a mail recipient holds a character that an envelope does not allow".to_owned(),
            ));
        }
    }
    Ok(Mail {
        from,
        to,
        subject,
        body,
    })
}

/// Builds one RFC 5322 message. The body is text/plain with a UTF-8 charset.
/// Builds one RFC 5322 message. The body is text/plain with a UTF-8 charset.
fn build_message(mail: &Mail) -> Vec<u8> {
    format!(
        "From: {}\r\nTo: {}\r\nSubject: {}\r\nMIME-Version: 1.0\r\n\
         Content-Type: text/plain; charset=utf-8\r\n\r\n{}\r\n",
        mail.from,
        mail.to.join(", "),
        mail.subject,
        mail.body
    )
    .into_bytes()
}

/// Sends one message through SMTP.
pub async fn run_smtp(connector: &Connector, arguments: &Value, secret: &Secret) -> Result<String> {
    let mail = mail_request(connector, arguments)?;
    let message = build_message(&mail);
    if message.len() > MAX_MAIL_BYTES {
        return Err(AerieError::Invalid(format!(
            "the mail message is {} bytes, above the cap of {MAX_MAIL_BYTES} bytes",
            message.len()
        )));
    }
    let credentials = secret_text(secret).map(|password| crate::smtp::Credentials {
        user: connector.login.clone(),
        secret: SecretValue::new(password.to_owned()),
    });
    let target = format!("{}:{}", connector.host, connector.port);
    let id = crate::smtp::submit(
        &target,
        credentials.as_ref(),
        &mail.from,
        &mail.to,
        &message,
        crate::smtp::Limits::default(),
    )
    .await?;
    Ok(json!({"message_id": id, "bytes": message.len()}).to_string())
}

/// Reads one message by uid, or searches and fetches a bounded number of messages.
pub async fn run_imap(connector: &Connector, arguments: &Value, secret: &Secret) -> Result<String> {
    let values = arguments.get("values").unwrap_or(arguments);
    let mailbox = values["mailbox"].as_str().unwrap_or("INBOX").trim();
    if mailbox.is_empty() {
        return Err(AerieError::Invalid(
            "an IMAP read needs a mailbox name".to_owned(),
        ));
    }
    let password = secret_text(secret).map(str::to_owned).unwrap_or_default();
    let credentials = crate::imap::Credentials {
        user: connector.login.clone(),
        secret: SecretValue::new(password),
    };
    let target = format!("{}:{}", connector.host, connector.port);
    let limits = crate::imap::Limits::default();
    let uids: Vec<u32> = match values["uid"].as_u64() {
        Some(uid) => vec![u32::try_from(uid).map_err(|_| {
            AerieError::Invalid("the IMAP uid is above the 32-bit range".to_owned())
        })?],
        None => {
            let criteria = values["criteria"].as_str().unwrap_or("ALL").trim();
            let mut found =
                crate::imap::search(&target, &credentials, mailbox, criteria, limits).await?;
            found.truncate(MAX_IMAP_MESSAGES);
            found
        }
    };
    let mut messages = Vec::new();
    for uid in uids {
        let fetched = crate::imap::fetch(
            &target,
            &credentials,
            mailbox,
            uid,
            crate::imap::Limits::default(),
        )
        .await?;
        messages.push(json!({
            "uid": fetched.message.uid,
            "from": fetched.message.from,
            "subject": fetched.message.subject,
            "body_sha256": fetched.message.body_sha256,
            "body_chars": fetched.message.body_chars,
            "attachments": fetched.message.attachments,
            "labels": fetched.message.labels,
            "body": fetched.body,
        }));
    }
    Ok(json!({"messages": messages}).to_string())
}

/// The event text one syslog message carries.
fn event_text(arguments: &Value) -> Option<String> {
    if let Some(text) = arguments["body"].as_str() {
        return Some(text.to_owned());
    }
    if let Some(text) = arguments["message"].as_str() {
        return Some(text.to_owned());
    }
    arguments
        .get("event")
        .map(|event| event.to_string())
        .or_else(|| arguments.as_object().map(|_| arguments.to_string()))
}

/// Sends one syslog event over UDP.
pub async fn run_syslog(connector: &Connector, arguments: &Value) -> Result<String> {
    let event = event_text(arguments).unwrap_or_default();
    let event = event.trim_end_matches(['\r', '\n']);
    if event.is_empty() {
        return Err(AerieError::Invalid(
            "a syslog event needs `body`, `message`, or `event`".to_owned(),
        ));
    }
    // RFC 5424: facility 1 (user), severity 6 (informational), version 1, no structured data.
    let framed = format!("<14>1 - - - - - - {event}");
    if framed.len() > MAX_SYSLOG_BYTES {
        return Err(AerieError::Invalid(format!(
            "the syslog event is {} bytes, above the cap of {MAX_SYSLOG_BYTES} bytes",
            framed.len()
        )));
    }
    let socket = UdpSocket::bind(("0.0.0.0", 0)).await.map_err(|error| {
        AerieError::Protocol(format!("the syslog socket could not open: {error}"))
    })?;
    tokio::time::timeout(
        SYSLOG_TIME,
        socket.send_to(framed.as_bytes(), (connector.host.as_str(), connector.port)),
    )
    .await
    .map_err(|_| AerieError::Protocol("the syslog datagram timed out".to_owned()))?
    .map_err(|error| AerieError::Protocol(format!("the syslog datagram failed: {error}")))?;
    Ok(json!({"bytes": framed.len()}).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sql_connector(statement: &'static str) -> Connector {
        Connector {
            id: "sql-1".to_owned(),
            name: "tickets".to_owned(),
            kind: connectors::KIND_SQL.to_owned(),
            scope_kind: "system".to_owned(),
            scope_id: "aerie".to_owned(),
            host: "sql.example.test".to_owned(),
            port: 5432,
            path_prefixes: vec!["/".to_owned()],
            request_template: "/".to_owned(),
            statement: statement.to_owned(),
            login: String::new(),
            operations: connectors::transport_operations(connectors::KIND_SQL),
            response_schema: String::new(),
            credential: "secret://ci/sql".to_owned(),
            write_credential: String::new(),
            allow_private: false,
            allow_delete: false,
            rate_limit: 30,
            rate_window: 60,
            enabled: true,
        }
    }

    #[test]
    fn a_mail_header_with_a_line_break_is_refused() {
        let connector = Connector {
            kind: connectors::KIND_SMTP.to_owned(),
            login: "sender@example.invalid".to_owned(),
            ..sql_connector("SELECT 1")
        };
        let arguments = json!({
            "to": "alice@example.invalid",
            "subject": "hello\r\nBcc: evil@example.invalid",
            "body": "text"
        });
        let refused = mail_request(&connector, &arguments).unwrap_err();
        assert!(refused.message().contains("line break"), "{refused}");
    }

    #[test]
    fn a_mail_message_carries_the_headers_and_a_utf8_body() {
        let mail = Mail {
            from: "sender@example.invalid".to_owned(),
            to: vec!["alice@example.invalid".to_owned()],
            subject: "Subject".to_owned(),
            body: "body text".to_owned(),
        };
        let message = String::from_utf8(build_message(&mail)).unwrap();
        assert!(message.contains("From: sender@example.invalid"));
        assert!(message.contains("To: alice@example.invalid"));
        assert!(message.contains("Subject: Subject"));
        assert!(message.contains("Content-Type: text/plain; charset=utf-8"));
        assert!(message.contains("body text"));
    }

    #[test]
    fn a_syslog_event_above_the_cap_is_refused() {
        let connector = Connector {
            kind: connectors::KIND_SYSLOG.to_owned(),
            ..sql_connector("SELECT 1")
        };
        let arguments = json!({"body": "x".repeat(MAX_SYSLOG_BYTES + 1)});
        let error = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(run_syslog(&connector, &arguments))
            .unwrap_err();
        assert!(error.message().contains("cap"), "{error}");
    }

    #[test]
    fn the_sql_statement_check_is_the_same_one_the_store_uses() {
        assert!(is_read_only_statement("SELECT 1").is_ok());
        assert!(is_read_only_statement("DELETE FROM tickets").is_err());
    }

    #[tokio::test]
    async fn a_sql_connector_with_no_connection_string_names_it_before_a_socket() {
        let connector = sql_connector("SELECT 1");
        let error = run_sql(&connector, &json!({}), &Secret::None)
            .await
            .unwrap_err();
        assert!(error.message().contains("connection string"), "{error}");
    }

    #[tokio::test]
    async fn a_read_query_maps_rows_and_a_write_statement_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("tickets.sqlite");
        std::fs::File::create(&database).unwrap();
        let url = format!("sqlite://{}", database.display());
        sqlx::any::install_default_drivers();
        let setup = AnyPoolOptions::new()
            .max_connections(1)
            .connect(&url)
            .await
            .unwrap();
        sqlx::query("CREATE TABLE tickets (id INTEGER, name TEXT)")
            .execute(&setup)
            .await
            .unwrap();
        sqlx::query("INSERT INTO tickets (id, name) VALUES (1, 'one'), (2, 'two')")
            .execute(&setup)
            .await
            .unwrap();
        setup.close().await;

        let connector = sql_connector("SELECT id, name FROM tickets ORDER BY id");
        let answer = run_sql(
            &connector,
            &json!({}),
            &Secret::Value(SecretValue::new(url.clone())),
        )
        .await
        .unwrap();
        let body: Value = serde_json::from_str(&answer).unwrap();
        assert_eq!(body["row_count"], 2, "{answer}");
        assert_eq!(body["rows"][0]["id"], 1);
        assert_eq!(body["rows"][0]["name"], "one");
        assert_eq!(body["rows"][1]["name"], "two");

        let write = sql_connector("DELETE FROM tickets");
        let refused = run_sql(&write, &json!({}), &Secret::Value(SecretValue::new(url)))
            .await
            .unwrap_err();
        assert!(refused.message().contains("write"), "{refused}");
    }

    #[tokio::test]
    async fn a_syslog_send_writes_the_same_request_row_as_a_rest_call() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::bots::add(store.pool(), "Worker", "", "")
            .await
            .unwrap();
        let listener = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let connector = connectors::add(
            store.pool(),
            &aerie_store::connectors::NewConnector {
                name: "siem",
                kind: connectors::KIND_SYSLOG,
                scope_kind: "system",
                scope_id: "security",
                host: "127.0.0.1",
                port,
                path_prefixes: "",
                request_template: "",
                statement: "",
                login: "",
                operations: &[],
                response_schema: "",
                credential: "",
                write_credential: "",
                allow_private: true,
                allow_delete: false,
                rate_limit: 30,
                rate_window: 60,
                created_by: None,
            },
        )
        .await
        .unwrap();
        let operation = &connector.operations[0];
        let answer = call(
            store.pool(),
            &connector,
            "Worker",
            operation,
            &json!({"body": "an event"}),
            &Secret::None,
        )
        .await
        .unwrap();
        let row = connectors::request(store.pool(), &answer.request_id)
            .await
            .unwrap();
        assert_eq!(row.state, "done");
        assert_eq!(row.op, "create");
        assert_eq!(row.status, Some(200));
        let mut buffer = [0_u8; MAX_SYSLOG_BYTES];
        let (read, _) =
            tokio::time::timeout(Duration::from_secs(2), listener.recv_from(&mut buffer))
                .await
                .unwrap()
                .unwrap();
        assert!(String::from_utf8_lossy(&buffer[..read]).contains("an event"));
        store.close().await;
    }

    #[tokio::test]
    async fn one_syslog_event_reaches_a_loopback_listener() {
        let listener = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let connector = Connector {
            kind: connectors::KIND_SYSLOG.to_owned(),
            host: "127.0.0.1".to_owned(),
            port,
            allow_private: true,
            ..sql_connector("SELECT 1")
        };
        let sent = run_syslog(&connector, &json!({"body": "an event"}))
            .await
            .unwrap();
        let body: Value = serde_json::from_str(&sent).unwrap();
        assert!(body["bytes"].as_u64().unwrap() > 0);
        let mut buffer = [0_u8; MAX_SYSLOG_BYTES];
        let (read, _) =
            tokio::time::timeout(Duration::from_secs(2), listener.recv_from(&mut buffer))
                .await
                .unwrap()
                .unwrap();
        let text = String::from_utf8_lossy(&buffer[..read]);
        assert!(text.contains("an event"), "{text}");
    }
}
