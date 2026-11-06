//! The Vault and OpenBao backend.
//!
//! Vault's KV version 2 answers one secret as a JSON object with several fields,
//! so a reference names the field too: `<mount>/<path>#<field>`. The mount is the
//! first segment and is what the provider's vault allowlist matches.
//!
//! The token reaches the server in `X-Vault-Token` and nowhere else: not in the
//! URL, not in a log line, and not in the error. The response is capped and never
//! truncated, and a status the caller does not understand is a refusal rather
//! than a guess.
//!
//! This module does not decide whether the reference is allowed. The resolver
//! checks the allowlist, the enabled flag, and the budget before it calls here.

use aerie_core::{AerieError, Result, SecretValue};

use crate::http::{self, Limits, Target};

/// The most characters of a server error message that an error keeps.
const MAX_ERROR_CHARS: usize = 200;

/// One parsed Vault reference path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Path {
    /// The mount, which the allowlist matches.
    pub mount: String,
    /// The path inside the mount.
    pub secret: String,
    /// The field to return.
    pub field: String,
}

impl Path {
    /// Parses `<mount>/<path>#<field>`.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when the field separator is missing, the
    /// mount or the path is empty, or any part holds a character that cannot
    /// travel in a request.
    pub fn parse(text: &str) -> Result<Self> {
        let (secret, field) = text.rsplit_once('#').ok_or_else(|| {
            AerieError::Invalid(
                "a Vault reference names a field: secret://<provider>/<mount>/<path>#<field>"
                    .to_owned(),
            )
        })?;
        if field.is_empty() {
            return Err(AerieError::Invalid(
                "a Vault reference names an empty field".to_owned(),
            ));
        }
        let (mount, secret) = secret.split_once('/').ok_or_else(|| {
            AerieError::Invalid(
                "a Vault reference has no path after the mount: <mount>/<path>#<field>".to_owned(),
            )
        })?;
        if mount.is_empty() || secret.is_empty() {
            return Err(AerieError::Invalid(
                "a Vault reference needs a mount and a path".to_owned(),
            ));
        }
        for part in [mount, secret, field] {
            if part.chars().any(|c| {
                c.is_control() || c == ' ' || c == '#' || c == '?' || c == '\r' || c == '\n'
            }) {
                return Err(AerieError::Invalid(
                    "a Vault reference holds a character that cannot travel in a request"
                        .to_owned(),
                ));
            }
        }
        Ok(Self {
            mount: mount.to_owned(),
            secret: secret.to_owned(),
            field: field.to_owned(),
        })
    }
}

/// Reads one field from a KV version 2 secret.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a malformed path or a field that is not a
/// string, [`AerieError::NotFound`] for a missing secret or field,
/// [`AerieError::Config`] for a server refusal, and [`AerieError::Storage`] when
/// the connection fails.
pub async fn resolve(host: &str, token: &SecretValue, path: &str) -> Result<SecretValue> {
    let parsed = Path::parse(path)?;
    let target = Target::parse(host)?;
    let url = format!("/v1/{}/data/{}", parsed.mount, parsed.secret);
    let request = http::get_request(&target, &url, &[("X-Vault-Token", token.expose())])?;
    let response = http::exchange(&target, &Limits::default(), &request).await?;
    match response.status {
        200 => {
            let document: serde_json::Value =
                serde_json::from_slice(&response.body).map_err(|_| {
                    AerieError::Protocol("Vault answered with a body that is not JSON".to_owned())
                })?;
            let value = document
                .get("data")
                .and_then(|data| data.get("data"))
                .and_then(|data| data.get(parsed.field.as_str()))
                .ok_or_else(|| {
                    AerieError::NotFound(format!(
                        "the field {:?} in Vault {}",
                        parsed.field, parsed.secret
                    ))
                })?;
            match value {
                serde_json::Value::String(text) => Ok(SecretValue::new(text.clone())),
                _ => Err(AerieError::Invalid(format!(
                    "the Vault field {:?} is not a string",
                    parsed.field
                ))),
            }
        }
        403 => Err(AerieError::Config(format!(
            "Vault answered 403: the token is not allowed to read {}{}",
            parsed.mount,
            message(&response.body)
        ))),
        404 => Err(AerieError::NotFound(format!(
            "the Vault secret {}",
            parsed.secret
        ))),
        other => Err(AerieError::Config(format!(
            "Vault answered {other}{}",
            message(&response.body)
        ))),
    }
}

/// Checks that the server answers a health request.
///
/// The health endpoint is unauthenticated, so this sends no token. Active and
/// standby states are both healthy; sealed, uninitialised, and unreachable are
/// not.
///
/// # Errors
///
/// Returns [`AerieError::Config`] for a state that is not serving, and
/// [`AerieError::Storage`] when the connection fails.
pub async fn health(host: &str) -> Result<()> {
    let target = Target::parse(host)?;
    let request = http::get_request(&target, "/v1/sys/health", &[])?;
    let response = http::exchange(&target, &Limits::default(), &request).await?;
    match response.status {
        200 | 429 | 472 | 473 => Ok(()),
        501 => Err(AerieError::Config("Vault is not initialised".to_owned())),
        503 => Err(AerieError::Config("Vault is sealed".to_owned())),
        other => Err(AerieError::Config(format!(
            "Vault answered {other} to a health request"
        ))),
    }
}

/// Returns the first error message the server sent, shortened.
fn message(body: &[u8]) -> String {
    let Ok(document) = serde_json::from_slice::<serde_json::Value>(body) else {
        return String::new();
    };
    let Some(errors) = document.get("errors").and_then(|value| value.as_array()) else {
        return String::new();
    };
    let text = errors
        .iter()
        .filter_map(|value| value.as_str())
        .collect::<Vec<&str>>()
        .join("; ");
    if text.is_empty() {
        return String::new();
    }
    let mut text = text.replace(['\r', '\n'], " ");
    if text.len() > MAX_ERROR_CHARS {
        text.truncate(MAX_ERROR_CHARS);
        text.push_str("...");
    }
    format!(": {text}")
}

/// The Vault backend as [`crate::secret_provider::SecretProvider`] sees it.
pub struct Provider {
    /// The `host:port` from the provider record.
    pub host: String,
    /// The token, opened from the provider's stored credential.
    pub token: SecretValue,
}

impl crate::secret_provider::SecretProvider for Provider {
    fn kind(&self) -> aerie_store::secrets::Kind {
        aerie_store::secrets::Kind::Vault
    }

    fn resolve<'a>(&'a self, path: &'a str) -> crate::secret_provider::Answer<'a, SecretValue> {
        Box::pin(async move { resolve(&self.host, &self.token, path).await })
    }

    fn verify(&self) -> crate::secret_provider::Answer<'_, crate::secret_provider::Reach> {
        // Listing the mounts a token can read would be a read of the vault, so the token is
        // proved by the first resolve and this proves the record.
        Box::pin(async move {
            Ok(crate::secret_provider::Reach {
                proved: "the record holds a host and a token; the token is proved by the first \
                         resolve",
            })
        })
    }

    fn health(&self) -> crate::secret_provider::Answer<'_, ()> {
        Box::pin(async move { health(&self.host).await })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Starts one plaintext server on loopback, answers one request, and returns
    /// the address and the bytes it received.
    async fn serve_once(response: Vec<u8>) -> (String, tokio::sync::oneshot::Receiver<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0_u8; 1024];
            loop {
                let read = stream.read(&mut buffer).await.unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
            let _ = sender.send(String::from_utf8_lossy(&request).into_owned());
            stream.write_all(&response).await.unwrap();
            stream.flush().await.unwrap();
            tokio::time::sleep(Duration::from_millis(20)).await;
        });
        (format!("127.0.0.1:{}", address.port()), receiver)
    }

    fn response(status: &str, body: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    #[tokio::test]
    async fn a_kv2_field_is_resolved_and_the_token_travels_in_the_header() {
        let body = r#"{"data":{"data":{"password":"hunter2","user":"app"}}}"#;
        let (host, request) = serve_once(response("200 OK", body)).await;
        let secret = resolve(
            &host,
            &SecretValue::new("token".to_owned()),
            "DB/app#password",
        )
        .await
        .unwrap();
        assert_eq!(secret.expose(), "hunter2");
        let request = request.await.unwrap();
        assert!(
            request.starts_with("GET /v1/DB/data/app HTTP/1.1\r\n"),
            "{request}"
        );
        assert!(request.contains("X-Vault-Token: token\r\n"), "{request}");
    }

    #[tokio::test]
    async fn a_chunked_body_is_decoded() {
        let body = chunked(r#"{"data":{"data":{"password":"hunter2"}}}"#);
        let mut response =
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n".to_vec();
        response.extend_from_slice(&body);
        let (host, _request) = serve_once(response).await;
        let secret = resolve(
            &host,
            &SecretValue::new("token".to_owned()),
            "DB/app#password",
        )
        .await
        .unwrap();
        assert_eq!(secret.expose(), "hunter2");
    }

    /// Encodes a body as HTTP chunks of at most sixteen bytes.
    fn chunked(text: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for chunk in text.as_bytes().chunks(16) {
            out.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
            out.extend_from_slice(chunk);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"0\r\n\r\n");
        out
    }

    #[tokio::test]
    async fn a_refusal_names_the_status_and_the_server_message() {
        let (host, _request) = serve_once(response(
            "403 Forbidden",
            r#"{"errors":["permission denied"]}"#,
        ))
        .await;
        let error = resolve(
            &host,
            &SecretValue::new("token".to_owned()),
            "DB/app#password",
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("403"), "{error}");
        assert!(error.to_string().contains("permission denied"), "{error}");
    }

    #[tokio::test]
    async fn a_missing_field_and_a_missing_secret_are_not_found() {
        let (host, _request) =
            serve_once(response("200 OK", r#"{"data":{"data":{"other":"x"}}}"#)).await;
        assert!(
            resolve(
                &host,
                &SecretValue::new("token".to_owned()),
                "DB/app#password"
            )
            .await
            .is_err()
        );

        let (host, _request) = serve_once(response("404 Not Found", "{}")).await;
        let error = resolve(
            &host,
            &SecretValue::new("token".to_owned()),
            "DB/app#password",
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("not found"), "{error}");
    }

    #[tokio::test]
    async fn a_path_without_a_field_or_a_mount_is_refused_before_a_connection() {
        for bad in [
            "DB/app",
            "#password",
            "DB/#password",
            "/app#password",
            "DB/app#",
        ] {
            assert!(Path::parse(bad).is_err(), "{bad} was accepted");
        }
        assert_eq!(
            Path::parse("DB/app#password").unwrap(),
            Path {
                mount: "DB".to_owned(),
                secret: "app".to_owned(),
                field: "password".to_owned(),
            }
        );
    }

    #[tokio::test]
    async fn health_accepts_active_and_standby_and_refuses_sealed() {
        let (host, _request) = serve_once(response("200 OK", "{}")).await;
        health(&host).await.unwrap();

        let (host, _request) = serve_once(response("503 Service Unavailable", "{}")).await;
        let error = health(&host).await.unwrap_err();
        assert!(error.to_string().contains("sealed"), "{error}");
    }
}
