//! The 1Password Connect backend.
//!
//! A Connect server holds vaults, a vault holds items, and an item holds fields, so a reference
//! names all three: `secret://<provider>/<vault-id>/<item-id>#<field>`. The field is matched
//! against a field's identifier and then its label, because 1Password's own export writes
//! labels like `password` and Connect's identifiers like `password` differ per item.
//!
//! The access token reaches the server in `Authorization` and nowhere else. A vault-only
//! reference is refused: a whole item is a set of fields and one reference returns one value.
//!
//! This module does not decide whether the reference is allowed. The resolver checks the
//! allowlist, the enabled flag, and the budget before it calls here.

use aerie_core::{AerieError, Result, SecretValue};

use crate::http::{self, Limits, Target};

/// The most characters of a server error message that an error keeps.
const MAX_ERROR_CHARS: usize = 200;

/// One parsed Connect reference path.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Path {
    /// The vault identifier, which the allowlist matches.
    pub vault: String,
    /// The item identifier inside the vault.
    pub item: String,
    /// The field to return, by identifier or by label.
    pub field: String,
}

impl Path {
    /// Parses `<vault>/<item>#<field>`.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when the field separator is missing, a part is empty, or
    /// a part holds a character that cannot travel in a request.
    pub fn parse(text: &str) -> Result<Self> {
        let (body, field) = text.rsplit_once('#').ok_or_else(|| {
            AerieError::Invalid(
                "a 1Password reference names a field: \
                 secret://<provider>/<vault>/<item>#<field>"
                    .to_owned(),
            )
        })?;
        if field.is_empty() {
            return Err(AerieError::Invalid(
                "a 1Password reference names an empty field".to_owned(),
            ));
        }
        let (vault, item) = body.split_once('/').ok_or_else(|| {
            AerieError::Invalid(
                "a 1Password reference names a vault and an item: <vault>/<item>#<field>"
                    .to_owned(),
            )
        })?;
        if vault.is_empty() || item.is_empty() {
            return Err(AerieError::Invalid(
                "a 1Password reference needs a vault and an item".to_owned(),
            ));
        }
        for part in [vault, item, field] {
            if part
                .chars()
                .any(|c| c.is_control() || matches!(c, ' ' | '#' | '?' | '/' | '\\'))
            {
                return Err(AerieError::Invalid(
                    "a 1Password reference holds a character that cannot travel in a request"
                        .to_owned(),
                ));
            }
        }
        Ok(Self {
            vault: vault.to_owned(),
            item: item.to_owned(),
            field: field.to_owned(),
        })
    }
}

/// Reads one field of one item from a 1Password Connect server.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a malformed path or a field that is not a string,
/// [`AerieError::NotFound`] for a missing item or field, [`AerieError::Config`] for a refused
/// token, and [`AerieError::Storage`] when the connection fails.
pub async fn resolve(host: &str, token: &SecretValue, path: &str) -> Result<SecretValue> {
    let parsed = Path::parse(path)?;
    let target = Target::parse(host)?;
    let url = format!("/v1/vaults/{}/items/{}", parsed.vault, parsed.item);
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
                        "1Password answered with a body that is not JSON".to_owned(),
                    )
                })?;
            let fields = document
                .get("fields")
                .and_then(|value| value.as_array())
                .ok_or_else(|| {
                    AerieError::NotFound(format!("the 1Password item {}", parsed.item))
                })?;
            // The identifier first and the label second: an item that someone edited in
            // the desktop app may carry either, and both name the same field.
            let found = fields
                .iter()
                .find(|field| field.get("id").and_then(|v| v.as_str()) == Some(&parsed.field))
                .or_else(|| {
                    fields.iter().find(|field| {
                        field.get("label").and_then(|v| v.as_str()) == Some(&parsed.field)
                    })
                });
            match found.and_then(|field| field.get("value")) {
                Some(serde_json::Value::String(value)) => Ok(SecretValue::new(value.clone())),
                Some(serde_json::Value::Null) | None => Err(AerieError::NotFound(format!(
                    "the field {:?} in the 1Password item {}",
                    parsed.field, parsed.item
                ))),
                Some(_) => Err(AerieError::Invalid(format!(
                    "the 1Password field {:?} is not a string",
                    parsed.field
                ))),
            }
        }
        401 | 403 => Err(AerieError::Config(format!(
            "1Password answered {}: the access token cannot read item {}",
            response.status, parsed.item
        ))),
        404 => Err(AerieError::NotFound(format!(
            "the 1Password item {} in vault {}",
            parsed.item, parsed.vault
        ))),
        other => Err(AerieError::Config(format!(
            "1Password answered {other}{}",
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

/// The 1Password Connect backend as [`crate::secret_provider::SecretProvider`] sees it.
pub struct Provider {
    /// The `host:port` from the provider record.
    pub host: String,
    /// The access token, opened from the provider's stored credential.
    pub token: SecretValue,
}

impl crate::secret_provider::SecretProvider for Provider {
    fn kind(&self) -> aerie_store::secrets::Kind {
        aerie_store::secrets::Kind::OnePassword
    }

    fn resolve<'a>(&'a self, path: &'a str) -> crate::secret_provider::Answer<'a, SecretValue> {
        Box::pin(async move { resolve(&self.host, &self.token, path).await })
    }

    fn verify(&self) -> crate::secret_provider::Answer<'_, crate::secret_provider::Reach> {
        // Connect has no unauthenticated health endpoint, and a request that guessed a path would
        // read a secret to prove a token.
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
    fn a_reference_names_a_vault_an_item_and_a_field() {
        let parsed = Path::parse("vault-1/item-1#password").unwrap();
        assert_eq!(parsed.vault, "vault-1");
        assert_eq!(parsed.item, "item-1");
        assert_eq!(parsed.field, "password");
        assert!(
            Path::parse("vault-1/item-1").is_err(),
            "a field is required"
        );
        assert!(
            Path::parse("vault-1#password").is_err(),
            "an item is required"
        );
        assert!(Path::parse("#password").is_err());
        assert!(Path::parse("vault-1/item-1#").is_err());
        assert!(
            Path::parse("vault-1/item-1#pass word").is_err(),
            "a space cannot travel in a request"
        );
    }

    #[tokio::test]
    async fn a_field_is_read_by_its_identifier_or_its_label() {
        let body = r#"{"fields":[{"id":"username","label":"username","value":"owner"},{"id":"f2","label":"password","value":"s3cret"}]}"#;
        let (host, received) = serve_once(answer("200 OK", body)).await;
        let value = resolve(
            &host,
            &SecretValue::new("token-1".to_owned()),
            "vault-1/item-1#f2",
        )
        .await
        .unwrap();
        assert_eq!(value.expose(), "s3cret");
        let request = received.await.unwrap();
        assert!(
            request.contains("GET /v1/vaults/vault-1/items/item-1 "),
            "{request}"
        );
        assert!(
            request
                .to_ascii_lowercase()
                .contains("authorization: bearer token-1"),
            "{request}"
        );

        // The same item, asking by the label this time.
        let (host, _received) = serve_once(answer("200 OK", body)).await;
        let value = resolve(
            &host,
            &SecretValue::new("token-1".to_owned()),
            "vault-1/item-1#password",
        )
        .await
        .unwrap();
        assert_eq!(value.expose(), "s3cret");
    }

    #[tokio::test]
    async fn a_field_the_item_does_not_hold_is_not_found() {
        let body = r#"{"fields":[{"id":"username","label":"username","value":"owner"}]}"#;
        let (host, _received) = serve_once(answer("200 OK", body)).await;
        let error = resolve(
            &host,
            &SecretValue::new("token-1".to_owned()),
            "vault-1/item-1#password",
        )
        .await
        .unwrap_err();
        assert!(matches!(error, AerieError::NotFound(_)), "{error}");
    }

    #[tokio::test]
    async fn a_refused_token_is_a_configuration_error() {
        let (host, _received) = serve_once(answer("403 Forbidden", "{}")).await;
        let error = resolve(
            &host,
            &SecretValue::new("token-1".to_owned()),
            "vault-1/item-1#password",
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("access token"), "{error}");
    }

    #[tokio::test]
    async fn a_missing_item_is_not_found() {
        let (host, _received) = serve_once(answer("404 Not Found", "{}")).await;
        let error = resolve(
            &host,
            &SecretValue::new("token-1".to_owned()),
            "vault-1/item-1#password",
        )
        .await
        .unwrap_err();
        assert!(matches!(error, AerieError::NotFound(_)), "{error}");
    }
}
