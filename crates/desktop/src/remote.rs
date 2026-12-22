//! The mobile client's connection to a hub on another machine.
//!
//! A phone cannot host a hub, so the shared window reaches a remote hub through its
//! OpenAI-compatible API: `GET /v1/models` proves the key and address, and
//! `POST /v1/chat/completions` carries the conversation. The address and key are kept in the
//! application's own data directory with mode `0600`; the platform key store is a later decision
//! (ADR 0031).

use std::net::IpAddr;
use std::path::{Path, PathBuf};

use aerie_core::{AerieError, Result};

/// The saved connection to a remote hub.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RemoteConfig {
    /// The hub address as the person typed it, for example `https://hub.example.lan:8443`.
    pub address: String,
    /// The `aer_` API key issued by `aerie-hub apikey new`.
    pub api_key: String,
}

/// One message in the remote conversation.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Message {
    /// `user` or `assistant`.
    pub role: String,
    /// What was said.
    pub content: String,
}

/// The application data directory on a mobile host.
///
/// On iOS this is inside the application's sandbox (`HOME` is the container's home). Android
/// exposes the same variable in the native activity environment; a missing home falls back to the
/// temporary directory so the window still opens instead of crashing.
#[must_use]
pub fn default_data_dir() -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    home.join(".local").join("share").join("aerie")
}

/// The path of the saved remote-hub file.
#[must_use]
pub fn config_path(data_dir: &Path) -> PathBuf {
    data_dir.join("remote.json")
}

/// Loads the saved connection, or `None` when none has been saved yet.
#[must_use]
pub fn load_config(data_dir: &Path) -> Option<RemoteConfig> {
    let bytes = std::fs::read(config_path(data_dir)).ok()?;
    let config: RemoteConfig = serde_json::from_slice(&bytes).ok()?;
    if config.address.trim().is_empty() || config.api_key.trim().is_empty() {
        return None;
    }
    Some(config)
}

/// Saves the connection in the data directory, readable only by this app account.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the directory or the file cannot be written.
pub fn save_config(data_dir: &Path, config: &RemoteConfig) -> Result<()> {
    std::fs::create_dir_all(data_dir)
        .map_err(|e| AerieError::Storage(format!("create {}: {e}", data_dir.display())))?;
    let bytes = serde_json::to_vec_pretty(config)
        .map_err(|e| AerieError::Storage(format!("encode the remote connection: {e}")))?;
    let path = config_path(data_dir);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options
        .open(&path)
        .map_err(|e| AerieError::Storage(format!("write {}: {e}", path.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|e| AerieError::Storage(format!("protect {}: {e}", path.display())))?;
    }
    use std::io::Write as _;
    file.write_all(&bytes)
        .map_err(|e| AerieError::Storage(format!("write {}: {e}", path.display())))?;
    file.sync_all()
        .map_err(|e| AerieError::Storage(format!("sync {}: {e}", path.display())))?;
    Ok(())
}

/// Parses the hub address into a target the HTTP client understands.
///
/// The address may be `https://hub.example.lan:8443`, `http://127.0.0.1:8790`, or a bare
/// `host:port`; a trailing `/` or `/v1` is accepted. Plaintext is allowed only on loopback because
/// the API key would otherwise cross the network in the clear.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the address is empty, malformed, has a path other than `/v1`,
/// or uses plaintext for a remote host.
pub fn target(address: &str) -> Result<aerie_hub::http::Target> {
    let trimmed = address.trim();
    if trimmed.is_empty() {
        return Err(AerieError::Config("enter a hub address".to_owned()));
    }
    let (scheme, rest) = match trimmed.split_once("://") {
        Some((scheme, rest)) => (scheme.to_ascii_lowercase(), rest),
        None => (String::new(), trimmed),
    };
    if !matches!(scheme.as_str(), "" | "http" | "https") {
        return Err(AerieError::Config(
            "a hub address starts with https:// or http://".to_owned(),
        ));
    }
    let rest = rest.trim().trim_end_matches('/');
    let rest = rest.strip_suffix("/v1").unwrap_or(rest);
    if rest.is_empty() || rest.contains('/') || rest.contains('?') || rest.contains('#') {
        return Err(AerieError::Config(
            "use the hub's address without a path, for example https://hub.example.lan:8443"
                .to_owned(),
        ));
    }
    let (host, port_text) = if let Some(inner) = rest.strip_prefix('[') {
        let (host, after) = inner.split_once(']').ok_or_else(|| {
            AerieError::Config("the IPv6 address is missing its closing `]`".to_owned())
        })?;
        let port = after.strip_prefix(':');
        if after.starts_with(':') && port.is_none() {
            return Err(AerieError::Config("the port is empty".to_owned()));
        }
        (host.to_owned(), port.map(str::to_owned))
    } else if rest.matches(':').count() > 1 {
        return Err(AerieError::Config(
            "put an IPv6 address in brackets, for example [::1]:8790".to_owned(),
        ));
    } else if let Some((host, port)) = rest.rsplit_once(':') {
        (host.to_owned(), Some(port.to_owned()))
    } else {
        (rest.to_owned(), None)
    };
    if host.is_empty() || host.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(AerieError::Config(
            "the hub address has no valid host".to_owned(),
        ));
    }
    let loopback = matches!(host.as_str(), "localhost")
        || host
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback());
    let default_port = match scheme.as_str() {
        "https" => 443,
        "http" => 80,
        _ if loopback => 80,
        _ => 443,
    };
    let port = match port_text {
        Some(text) => text.parse::<u16>().map_err(|_| {
            AerieError::Config(format!("{:?} has a port that is not a number", trimmed))
        })?,
        None => default_port,
    };
    if port == 0 {
        return Err(AerieError::Config(
            "a hub address has a port above zero".to_owned(),
        ));
    }
    let tls = match scheme.as_str() {
        "https" => true,
        "http" => false,
        _ => !loopback,
    };
    if !tls && !loopback {
        return Err(AerieError::Config(
            "http is only allowed on loopback; use https for a remote hub".to_owned(),
        ));
    }
    Ok(aerie_hub::http::Target { host, port, tls })
}

/// Formats one refusal from the hub's OpenAI error envelope.
fn refusal(status: u16, body: &[u8]) -> AerieError {
    let message = serde_json::from_slice::<serde_json::Value>(body)
        .ok()
        .and_then(|value| {
            value
                .get("error")
                .and_then(|error| error.get("message"))
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_else(|| {
            let text = String::from_utf8_lossy(body);
            let text = text.trim();
            if text.is_empty() {
                format!("the hub answered {status}")
            } else {
                text.chars().take(240).collect()
            }
        });
    AerieError::Invalid(format!("the hub answered {status}: {message}"))
}

/// The `Authorization` header value for a saved key.
fn authorization(key: &str) -> Result<String> {
    let key = key.trim();
    if key.is_empty() {
        return Err(AerieError::Config("enter the hub API key".to_owned()));
    }
    if key.chars().any(char::is_control) {
        return Err(AerieError::Config(
            "the hub API key holds a control character".to_owned(),
        ));
    }
    Ok(format!("Bearer {key}"))
}

/// Asks the hub which models it serves, proving the address and API key.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the address, key, transport, or hub answer is refused.
pub async fn models(config: &RemoteConfig) -> Result<Vec<String>> {
    let target = target(&config.address)?;
    let authorization = authorization(&config.api_key)?;
    let request = aerie_hub::http::get_request(
        &target,
        "/v1/models",
        &[("Authorization", authorization.as_str())],
    )?;
    let limits = aerie_hub::http::Limits::default();
    let answer = aerie_hub::http::exchange(&target, &limits, &request).await?;
    if answer.status != 200 {
        return Err(refusal(answer.status, &answer.body));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| AerieError::Storage(format!("the hub's model list: {e}")))?;
    let models = parsed
        .get("data")
        .and_then(serde_json::Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row.get("id").and_then(serde_json::Value::as_str))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if models.is_empty() {
        return Err(AerieError::Storage(
            "the hub listed no models; check its provider configuration".to_owned(),
        ));
    }
    Ok(models)
}

/// Sends the conversation to the remote hub and returns the assistant's reply.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError`] when the address, key, transport, or hub answer is refused.
pub async fn chat(config: &RemoteConfig, messages: &[Message]) -> Result<String> {
    let target = target(&config.address)?;
    let authorization = authorization(&config.api_key)?;
    let body = serde_json::json!({
        "model": "aerie",
        "messages": messages
            .iter()
            .map(|message| serde_json::json!({
                "role": message.role,
                "content": message.content,
            }))
            .collect::<Vec<_>>(),
    });
    let bytes = serde_json::to_vec(&body)
        .map_err(|e| AerieError::Invalid(format!("the conversation: {e}")))?;
    let request = aerie_hub::http::post_request(
        &target,
        aerie_hub::api::CHAT_PATH,
        &[("Authorization", authorization.as_str())],
        "application/json",
        &bytes,
    )?;
    let limits = aerie_hub::http::Limits::default();
    let answer = aerie_hub::http::exchange(&target, &limits, &request).await?;
    if answer.status != 200 {
        return Err(refusal(answer.status, &answer.body));
    }
    let parsed: serde_json::Value = serde_json::from_slice(&answer.body)
        .map_err(|e| AerieError::Storage(format!("the chat answer: {e}")))?;
    let content = parsed["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or_default()
        .trim()
        .to_owned();
    if content.is_empty() {
        return Err(AerieError::Storage(
            "the hub answered with no reply".to_owned(),
        ));
    }
    Ok(content)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};

    #[test]
    fn addresses_parse_with_defaults_and_both_schemes() {
        let https = target("https://hub.example.lan:8443/v1").unwrap();
        assert_eq!(https.host, "hub.example.lan");
        assert_eq!(https.port, 8443);
        assert!(https.tls);

        let loopback = target("http://127.0.0.1:8790/").unwrap();
        assert_eq!(loopback.host, "127.0.0.1");
        assert_eq!(loopback.port, 8790);
        assert!(!loopback.tls);

        let bare = target("hub.example.lan").unwrap();
        assert_eq!(bare.port, 443);
        assert!(bare.tls);

        let ipv6 = target("http://[::1]:8790").unwrap();
        assert_eq!(ipv6.host, "::1");
        assert_eq!(ipv6.port, 8790);
        assert!(!ipv6.tls);
    }

    #[test]
    fn plaintext_remote_and_bad_paths_are_refused() {
        assert!(target("http://hub.example.lan:8790").is_err());
        assert!(target("https://hub.example.lan/v1/extra").is_err());
        assert!(target("").is_err());
        assert!(target("https://hub.example.lan:0").is_err());
    }

    #[test]
    fn config_round_trips_with_private_mode() {
        let dir = tempfile::tempdir().unwrap();
        let config = RemoteConfig {
            address: "https://hub.example.lan:8443".to_owned(),
            api_key: "aer_test".to_owned(),
        };
        save_config(dir.path(), &config).unwrap();
        assert_eq!(load_config(dir.path()), Some(config));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(config_path(dir.path()))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    /// Starts a two-request loopback server: `GET /v1/models` and one chat completion.
    fn mock_hub() -> (String, std::thread::JoinHandle<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                    .unwrap();
                let mut bytes = Vec::new();
                let mut buffer = [0u8; 1024];
                loop {
                    let read = stream.read(&mut buffer).unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    bytes.extend_from_slice(&buffer[..read]);
                    if let Some(head_end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&bytes[..head_end]);
                        let length = head
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(str::trim)
                                    .and_then(|value| value.parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        if bytes.len() >= head_end + 4 + length {
                            break;
                        }
                    }
                }
                let request = String::from_utf8_lossy(&bytes);
                assert!(
                    request.contains("Authorization: Bearer test-key"),
                    "the API key travels on the request: {request}"
                );
                let body = if request.starts_with("GET /v1/models") {
                    r#"{"object":"list","data":[{"id":"aerie"}]}"#
                } else {
                    assert!(request.starts_with("POST /v1/chat/completions"));
                    assert!(request.contains("hello hub"));
                    r#"{"choices":[{"message":{"role":"assistant","content":"hello back"}}]}"#
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                stream.write_all(response.as_bytes()).unwrap();
            }
        });
        (format!("http://{address}"), handle)
    }

    #[test]
    fn models_and_chat_work_against_a_loopback_hub() {
        let (address, server) = mock_hub();
        let config = RemoteConfig {
            address,
            api_key: "test-key".to_owned(),
        };
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let models = runtime.block_on(models(&config)).unwrap();
        assert_eq!(models, vec!["aerie".to_owned()]);
        let reply = runtime
            .block_on(chat(
                &config,
                &[Message {
                    role: "user".to_owned(),
                    content: "hello hub".to_owned(),
                }],
            ))
            .unwrap();
        assert_eq!(reply, "hello back");
        server.join().unwrap();
    }
}
