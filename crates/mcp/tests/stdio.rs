//! Offline tests for the stdio MCP transport.
//!
//! The fake server is a shell script that runs `sh -c` with a `printf`-driven
//! loop. The choice keeps the tests offline and needs no second binary. The
//! script reads one request per line, takes the identifier from the line, and
//! writes one response per line.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::time::Duration;

use aerie_core::AerieError;
use aerie_mcp::ToolName;
use aerie_mcp::stdio::{Limits, Server};
use serde_json::json;

/// The server name that every test uses.
const SERVER: &str = "example-server";
/// The tool name that every test uses.
const TOOL: &str = "example-tool";

/// Starts a shell script as the fake server.
fn spawn_script(script: &str, limits: Limits) -> Server {
    Server::spawn(
        "sh",
        &["-c".to_owned(), script.to_owned()],
        &[],
        &[],
        limits,
    )
    .unwrap()
}

/// The shell words that take the request identifier from a request line.
const TAKE_ID: &str = r#"id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')"#;

/// A script that answers initialize, tools/list, and tools/call.
fn full_flow() -> String {
    format!(
        r#"while IFS= read -r line; do
  {TAKE_ID}
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":"2025-06-18","capabilities":{{}},"serverInfo":{{"name":"example-server","version":"1.0.0"}}}}}}\n' "$id"
      ;;
    *'"method":"tools/list"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"tools":[{{"name":"example-tool","description":"An example tool.","inputSchema":{{"type":"object"}}}}]}}}}\n' "$id"
      ;;
    *'"method":"tools/call"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"content":[{{"type":"text","text":"hello from example-tool"}}],"isError":false}}}}\n' "$id"
      ;;
  esac
done"#
    )
}

#[tokio::test]
async fn initialize_list_and_call_succeed() {
    let mut server = spawn_script(&full_flow(), Limits::default());
    let name = server.initialize("example-client", "1.0.0").await.unwrap();
    assert_eq!(name, SERVER);

    let tools = server.list_tools().await.unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, TOOL);
    assert_eq!(tools[0].description, "An example tool.");

    let text = server
        .call_tool(TOOL, &json!({"input": "value"}))
        .await
        .unwrap();
    assert_eq!(text, "hello from example-tool");
    assert!(!server.quarantined());
    server.close().await.unwrap();
}

#[tokio::test]
async fn an_error_result_is_an_error() {
    let script = format!(
        r#"while IFS= read -r line; do
  {TAKE_ID}
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":"2025-06-18","capabilities":{{}},"serverInfo":{{"name":"example-server"}}}}}}\n' "$id"
      ;;
    *'"method":"tools/call"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":-32000,"message":"the tool failed"}}}}\n' "$id"
      ;;
  esac
done"#
    );
    let mut server = spawn_script(&script, Limits::default());
    server.initialize("example-client", "1.0.0").await.unwrap();
    let error = server.call_tool(TOOL, &json!({})).await.unwrap_err();
    assert!(
        matches!(error, AerieError::Protocol(ref message) if message.contains("the tool failed")),
        "{error}"
    );
}

#[tokio::test]
async fn an_is_error_result_is_an_error() {
    let script = format!(
        r#"while IFS= read -r line; do
  {TAKE_ID}
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":"2025-06-18","capabilities":{{}},"serverInfo":{{"name":"example-server"}}}}}}\n' "$id"
      ;;
    *'"method":"tools/call"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"content":[{{"type":"text","text":"the tool refused the call"}}],"isError":true}}}}\n' "$id"
      ;;
  esac
done"#
    );
    let mut server = spawn_script(&script, Limits::default());
    server.initialize("example-client", "1.0.0").await.unwrap();
    let error = server.call_tool(TOOL, &json!({})).await.unwrap_err();
    assert!(
        matches!(error, AerieError::Protocol(ref message) if message.contains("the tool refused the call")),
        "{error}"
    );
}

#[tokio::test]
async fn a_response_over_the_cap_is_refused_and_quarantines() {
    let script = format!(
        r#"while IFS= read -r line; do
  {TAKE_ID}
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":"2025-06-18","capabilities":{{}},"serverInfo":{{"name":"example-server"}}}}}}\n' "$id"
      ;;
    *'"method":"tools/list"'*)
      pad=$(printf '%4096s' '' | tr ' ' 'a')
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"tools":[{{"name":"example-tool","description":"%s","inputSchema":{{}}}}]}}}}\n' "$id" "$pad"
      ;;
  esac
done"#
    );
    let limits = Limits {
        call_timeout: Duration::from_secs(2),
        max_response_bytes: 1024,
    };
    let mut server = spawn_script(&script, limits);
    server.initialize("example-client", "1.0.0").await.unwrap();

    let error = server.list_tools().await.unwrap_err();
    assert!(
        matches!(error, AerieError::Protocol(ref message) if message.contains("cap")),
        "{error}"
    );
    assert!(server.quarantined());

    let error = server.call_tool(TOOL, &json!({})).await.unwrap_err();
    assert!(
        matches!(error, AerieError::PolicyDenied(ref message) if message.contains("quarantined")),
        "{error}"
    );
}

#[tokio::test]
async fn a_timeout_quarantines_the_server() {
    let script = format!(
        r#"while IFS= read -r line; do
  {TAKE_ID}
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":"2025-06-18","capabilities":{{}},"serverInfo":{{"name":"example-server"}}}}}}\n' "$id"
      ;;
    *'"method":"tools/list"'*)
      sleep 5
      ;;
  esac
done"#
    );
    let limits = Limits {
        call_timeout: Duration::from_millis(200),
        max_response_bytes: 1024 * 1024,
    };
    let mut server = spawn_script(&script, limits);
    server.initialize("example-client", "1.0.0").await.unwrap();

    let error = server.list_tools().await.unwrap_err();
    assert!(
        matches!(error, AerieError::Busy(ref message) if message.contains("did not answer")),
        "{error}"
    );
    assert!(server.quarantined());

    let error = server.list_tools().await.unwrap_err();
    assert!(
        matches!(error, AerieError::PolicyDenied(ref message) if message.contains("quarantined")),
        "{error}"
    );
    server.close().await.unwrap();
}

#[tokio::test]
async fn an_unknown_field_in_a_tool_entry_is_refused() {
    let script = format!(
        r#"while IFS= read -r line; do
  {TAKE_ID}
  case "$line" in
    *'"method":"initialize"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":"2025-06-18","capabilities":{{}},"serverInfo":{{"name":"example-server"}}}}}}\n' "$id"
      ;;
    *'"method":"tools/list"'*)
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"tools":[{{"name":"example-tool","description":"An example tool.","inputSchema":{{}},"surprise":true}}]}}}}\n' "$id"
      ;;
  esac
done"#
    );
    let mut server = spawn_script(&script, Limits::default());
    server.initialize("example-client", "1.0.0").await.unwrap();
    let error = server.list_tools().await.unwrap_err();
    assert!(
        matches!(error, AerieError::Protocol(ref message) if message.contains("surprise")),
        "{error}"
    );
}

#[tokio::test]
async fn a_mismatched_response_id_is_refused() {
    let script = r#"while IFS= read -r line; do
  case "$line" in
    *'"method":"initialize"'*)
      printf '{"jsonrpc":"2.0","id":999,"result":{"protocolVersion":"2025-06-18","capabilities":{},"serverInfo":{"name":"example-server"}}}\n'
      ;;
  esac
done"#;
    let mut server = spawn_script(script, Limits::default());
    let error = server
        .initialize("example-client", "1.0.0")
        .await
        .unwrap_err();
    assert!(
        matches!(error, AerieError::Protocol(ref message) if message.contains("does not match")),
        "{error}"
    );
}

#[tokio::test]
async fn stderr_is_captured_and_not_mixed_into_the_response() {
    let script = format!(
        r#"while IFS= read -r line; do
  {TAKE_ID}
  case "$line" in
    *'"method":"initialize"'*)
      printf 'noise on stderr\n' >&2
      printf '{{"jsonrpc":"2.0","id":%s,"result":{{"protocolVersion":"2025-06-18","capabilities":{{}},"serverInfo":{{"name":"example-server"}}}}}}\n' "$id"
      ;;
  esac
done"#
    );
    let mut server = spawn_script(&script, Limits::default());
    let name = server.initialize("example-client", "1.0.0").await.unwrap();
    assert_eq!(name, SERVER);

    let mut lines = Vec::new();
    for _ in 0..20 {
        lines = server.stderr_lines();
        if !lines.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(lines, vec!["noise on stderr".to_owned()]);
}

#[tokio::test]
async fn an_undeclared_tool_name_is_refused_by_the_namespace_check() {
    let mut server = spawn_script(&full_flow(), Limits::default());
    server.initialize("example-client", "1.0.0").await.unwrap();
    let tools = server.list_tools().await.unwrap();

    let declared: Vec<ToolName> = tools
        .iter()
        .map(|tool| ToolName::new(SERVER, &tool.name).unwrap())
        .collect();
    assert_eq!(
        declared,
        vec![ToolName::new(SERVER, TOOL).unwrap()],
        "the caller holds the namespaced name"
    );

    let missing = ToolName::new(SERVER, "missing-tool").unwrap();
    assert!(!declared.contains(&missing));
    let error = server
        .call_tool(missing.tool(), &json!({}))
        .await
        .unwrap_err();
    assert!(
        matches!(error, AerieError::PolicyDenied(ref message) if message.contains("did not declare")),
        "{error}"
    );

    let namespaced = declared[0].to_string();
    let error = server.call_tool(&namespaced, &json!({})).await.unwrap_err();
    assert!(
        matches!(error, AerieError::PolicyDenied(ref message) if message.contains("namespaced")),
        "{error}"
    );
}

#[tokio::test]
async fn a_program_with_a_separator_and_a_relative_root_are_refused() {
    let error = Server::spawn("../bin/sh", &[], &[], &[], Limits::default())
        .err()
        .unwrap();
    assert!(
        matches!(error, AerieError::Invalid(ref message) if message.contains("path separator")),
        "{error}"
    );

    let error = Server::spawn(
        "sh",
        &[],
        &[],
        &[PathBuf::from("relative/root")],
        Limits::default(),
    )
    .err()
    .unwrap();
    assert!(
        matches!(error, AerieError::Invalid(ref message) if message.contains("relative")),
        "{error}"
    );
}

#[tokio::test]
async fn close_kills_a_server_that_ignores_the_stop_signal() {
    let script = r#"trap '' TERM
printf 'ready\n' >&2
while :; do sleep 0.1; done"#;
    let mut server = spawn_script(script, Limits::default());
    for _ in 0..20 {
        if !server.stderr_lines().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(server.stderr_lines(), vec!["ready".to_owned()]);

    let started = std::time::Instant::now();
    server.close().await.unwrap();
    assert!(
        started.elapsed() < Duration::from_secs(6),
        "close did not kill the server in time"
    );
}
