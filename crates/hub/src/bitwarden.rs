//! The Bitwarden Secrets Manager backend.
//!
//! A Bitwarden secret is one value with an identifier, so a reference is
//! `secret://<provider>/<secret-id>` and names no field. The access token reaches the server in
//! `Authorization` and nowhere else: not in the URL, not in a log line, and not in an error.
//!
//! The host is the region or the self-hosted installation, for example
//! `api.bitwarden.com:443` or `bitwarden.example.ts.net:443`. The provider's item allowlist
//! matches the identifier, so a provider may be limited to the secrets one job needs.
//!
//! This module does not decide whether the reference is allowed. The resolver checks the
//! allowlist, the enabled flag, and the budget before it calls here.

use aerie_core::{AerieError, Result, SecretValue};

use crate::http::{self, Limits, Target};

/// The most characters of a server error message that an error keeps.
const MAX_ERROR_CHARS: usize = 200;

/// Checks that a reference path is a Bitwarden secret identifier.
///
/// Bitwarden identifiers are UUIDs, so the check is a shape and not a lookup: a value that
/// cannot be an identifier is refused before a request is built.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the text is not a UUID with no extra part.
pub fn validate_path(path: &str) -> Result<()> {
    if path.contains('#') {
        return Err(AerieError::Invalid(
            "a Bitwarden reference names no field: secret://<provider>/<secret-id>".to_owned(),
        ));
    }
    let bytes = path.as_bytes();
    let shaped = bytes.len() == 36
        && bytes.iter().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                *byte == b'-'
            } else {
                byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()
            }
        });
    if !shaped {
        return Err(AerieError::Invalid(
            "a Bitwarden reference path is a lowercase UUID, for example \
             4f9c2f1e-8b7a-4c3d-9e2f-1a2b3c4d5e6f"
                .to_owned(),
        ));
    }
    Ok(())
}

/// Reads one secret from Bitwarden Secrets Manager.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a reference that is not an identifier,
/// [`AerieError::NotFound`] for a secret the account does not hold,
/// [`AerieError::Config`] for a refused token, and [`AerieError::Storage`] when the connection
/// fails.
pub async fn resolve(host: &str, token: &SecretValue, path: &str) -> Result<SecretValue> {
    validate_path(path)?;
    let target = Target::parse(host)?;
    let url = format!("/secrets/{path}");
    let request = http::get_request(
        &target,
        &url,
        &[("Authorization", &format!("Bearer {}", token.expose()))],
    )?;
    let response = http::exchange(&target, &Limits::default(), &request).await?;
    match response.status {
        200 => {
            let document: serde_json::Value =
                serde_json::from_slice(&response.body).map_err(|_| {
                    AerieError::Protocol(
                        "Bitwarden answered with a body that is not JSON".to_owned(),
                    )
                })?;
            match document.get("value") {
                Some(serde_json::Value::String(value)) => Ok(SecretValue::new(value.clone())),
                Some(_) => Err(AerieError::Invalid(
                    "the Bitwarden secret value is not a string".to_owned(),
                )),
                None => Err(AerieError::NotFound(format!("the Bitwarden secret {path}"))),
            }
        }
        401 | 403 => Err(AerieError::Config(format!(
            "Bitwarden answered {}: the access token cannot read {path}",
            response.status
        ))),
        404 => Err(AerieError::NotFound(format!("the Bitwarden secret {path}"))),
        other => Err(AerieError::Config(format!(
            "Bitwarden answered {other}{}",
            message(&response.body)
        ))),
    }
}

/// Returns the first error message the server sent, shortened.
fn message(body: &[u8]) -> String {
    let Ok(document) = serde_json::from_slice::<serde_json::Value>(body) else {
        return String::new();
    };
    let text = document
        .get("message")
        .and_then(|value| value.as_str())
        .unwrap_or_default();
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

/// The Bitwarden backend as [`crate::secret_provider::SecretProvider`] sees it.
pub struct Provider {
    /// The `host:port` from the provider record.
    pub host: String,
    /// The access token, opened from the provider's stored credential.
    pub token: SecretValue,
}

impl crate::secret_provider::SecretProvider for Provider {
    fn kind(&self) -> aerie_store::secrets::Kind {
        aerie_store::secrets::Kind::Bitwarden
    }

    fn resolve<'a>(&'a self, path: &'a str) -> crate::secret_provider::Answer<'a, SecretValue> {
        Box::pin(async move { resolve(&self.host, &self.token, path).await })
    }

    fn verify(&self) -> crate::secret_provider::Answer<'_, crate::secret_provider::Reach> {
        // Neither Bitwarden nor 1Password has an unauthenticated health endpoint, and a request
        // that guessed a path would read a secret to prove a token.
        Box::pin(async move {
            if self.host.is_empty() {
                return Err(AerieError::Config(
                    "the provider has no host, so nothing can reach it".to_owned(),
                ));
            }
            Ok(crate::secret_provider::Reach {
                proved: "the record holds a host and a token; the token is proved by the first \
                         resolve",
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Starts one plaintext server on loopback, answers one request, and returns the address
    /// and the bytes it received.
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
            let _ = stream.write_all(&response).await;
            let _ = sender.send(String::from_utf8_lossy(&request).into_owned());
        });
        (address.to_string(), receiver)
    }

    fn answer(status: &str, body: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    #[test]
    fn a_reference_is_a_lowercase_uuid() {
        assert!(validate_path("4f9c2f1e-8b7a-4c3d-9e2f-1a2b3c4d5e6f").is_ok());
        assert!(validate_path("4F9C2F1E-8B7A-4C3D-9E2F-1A2B3C4D5E6F").is_err());
        assert!(validate_path("4f9c2f1e8b7a4c3d9e2f1a2b3c4d5e6f").is_err());
        assert!(validate_path("4f9c2f1e-8b7a-4c3d-9e2f-1a2b3c4d5e6f#value").is_err());
        assert!(validate_path("../../v1/secrets").is_err());
    }

    #[tokio::test]
    async fn a_secret_is_read_and_the_token_travels_in_the_header() {
        let (host, received) = serve_once(answer("200 OK", r#"{"id":"x","value":"s3cret"}"#)).await;
        let value = resolve(
            &host,
            &SecretValue::new("token-1".to_owned()),
            "4f9c2f1e-8b7a-4c3d-9e2f-1a2b3c4d5e6f",
        )
        .await
        .unwrap();
        assert_eq!(value.expose(), "s3cret");
        let request = received.await.unwrap();
        assert!(
            request.contains("GET /secrets/4f9c2f1e-8b7a-4c3d-9e2f-1a2b3c4d5e6f "),
            "{request}"
        );
        assert!(
            request
                .to_ascii_lowercase()
                .contains("authorization: bearer token-1"),
            "{request}"
        );
        let line = request.lines().next().unwrap_or_default();
        assert!(
            !line.contains("token-1"),
            "the token must not be in the request line: {line}"
        );
    }

    #[tokio::test]
    async fn a_refused_token_is_a_configuration_error() {
        let (host, _received) = serve_once(answer("401 Unauthorized", "{}")).await;
        let error = resolve(
            &host,
            &SecretValue::new("token-1".to_owned()),
            "4f9c2f1e-8b7a-4c3d-9e2f-1a2b3c4d5e6f",
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("access token"), "{error}");
    }

    #[tokio::test]
    async fn a_missing_secret_is_not_found() {
        let (host, _received) = serve_once(answer("404 Not Found", "{}")).await;
        let error = resolve(
            &host,
            &SecretValue::new("token-1".to_owned()),
            "4f9c2f1e-8b7a-4c3d-9e2f-1a2b3c4d5e6f",
        )
        .await
        .unwrap_err();
        assert!(matches!(error, AerieError::NotFound(_)), "{error}");
    }

    #[tokio::test]
    async fn a_body_without_a_value_names_the_absent_secret() {
        let (host, _received) = serve_once(answer("200 OK", r#"{"id":"x"}"#)).await;
        let error = resolve(
            &host,
            &SecretValue::new("token-1".to_owned()),
            "4f9c2f1e-8b7a-4c3d-9e2f-1a2b3c4d5e6f",
        )
        .await
        .unwrap_err();
        assert!(matches!(error, AerieError::NotFound(_)), "{error}");
    }

    #[tokio::test]
    async fn a_bad_reference_is_refused_before_a_request() {
        // Nothing listens on this address, so a request would fail with a connection
        // error. The reference is refused first, which is what proves no request was built.
        let error = resolve(
            "127.0.0.1:1",
            &SecretValue::new("token-1".to_owned()),
            "not-a-uuid",
        )
        .await
        .unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)), "{error}");
    }
}
