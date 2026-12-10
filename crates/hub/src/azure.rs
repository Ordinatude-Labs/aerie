//! The Azure Key Vault backend.
//!
//! A Key Vault secret is one value with a name and an optional version, so a reference is
//! `secret://<provider>/<name>` or `secret://<provider>/<name>/<version>`. The name is what the
//! provider's item allowlist matches.
//!
//! # The credential is three facts, not one
//!
//! Key Vault is reached with a Microsoft Entra access token, and a token is minted from a tenant,
//! a client identifier, and a client secret. All three are the credential, so the sealed value is
//! a JSON object:
//!
//! ```json
//! { "tenant": "…", "client_id": "…", "client_secret": "…", "login_host": "login.microsoftonline.com:443" }
//! ```
//!
//! `login_host` is optional and defaults to the public endpoint. It exists because a test cannot
//! reach Microsoft and a sovereign cloud does not use that host, and a backend that could only be
//! tested against production would be a backend whose token path is never exercised.
//!
//! # Two requests, and the second one carries the token
//!
//! The token request is a form post to the tenant with `grant_type=client_credentials` and the
//! scope `https://vault.azure.net/.default`. The secret request is a `GET` to the vault with
//! `Authorization: Bearer`. The token never appears in a URL, a log line, or an error; the client
//! secret never appears anywhere but the form body.
//!
//! This module does not decide whether the reference is allowed. The resolver checks the
//! allowlist, the enabled flag, and the budget before it calls here.

use aerie_core::{AerieError, Result, SecretValue};

use crate::http::{self, Limits, Target};

/// The most characters of a server error message that an error keeps.
const MAX_ERROR_CHARS: usize = 200;

/// The API version Key Vault requires on every secret request.
///
/// A version is mandatory, and pinning one is how a service that changes its default does not
/// change what this hub sends.
const API_VERSION: &str = "7.4";

/// The scope a Key Vault token is asked for.
const SCOPE: &str = "https://vault.azure.net/.default";

/// The public login endpoint, used when the credential names none.
const DEFAULT_LOGIN_HOST: &str = "login.microsoftonline.com:443";

/// The credential of an Azure Key Vault provider.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Credential {
    /// The tenant, which the token is minted in.
    pub tenant: String,
    /// The client (application) identifier.
    pub client_id: String,
    /// The client secret.
    pub client_secret: String,
    /// The login endpoint, as `host:port`.
    pub login_host: String,
}

impl Credential {
    /// Parses the sealed credential of an Azure provider.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when the value is not the JSON object above or a field is
    /// empty, and [`AerieError::Config`] when the login endpoint is not `host:port`.
    pub fn parse(text: &str) -> Result<Self> {
        #[derive(serde::Deserialize)]
        struct Fields {
            tenant: String,
            client_id: String,
            client_secret: String,
            #[serde(default)]
            login_host: Option<String>,
        }
        let fields: Fields = serde_json::from_str(text).map_err(|_| {
            AerieError::Invalid(
                "an Azure Key Vault credential is a JSON object with tenant, client_id, and \
                 client_secret"
                    .to_owned(),
            )
        })?;
        for (name, value) in [
            ("tenant", &fields.tenant),
            ("client_id", &fields.client_id),
            ("client_secret", &fields.client_secret),
        ] {
            if value.trim().is_empty() {
                return Err(AerieError::Invalid(format!(
                    "the Azure credential has an empty {name}"
                )));
            }
            if value.chars().any(char::is_control) {
                return Err(AerieError::Invalid(format!(
                    "the Azure {name} holds a control character"
                )));
            }
        }
        let login_host = fields
            .login_host
            .filter(|host| !host.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_LOGIN_HOST.to_owned());
        // Parsed here so a bad endpoint is a configuration error at the first resolve and not a
        // connection failure that reads like a network problem.
        Target::parse(&login_host)?;
        Ok(Self {
            tenant: fields.tenant,
            client_id: fields.client_id,
            client_secret: fields.client_secret,
            login_host,
        })
    }
}

/// One parsed Key Vault reference.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Path {
    /// The secret name.
    pub name: String,
    /// The version, when the reference names one.
    pub version: Option<String>,
}

impl Path {
    /// Parses `<name>` or `<name>/<version>`.
    ///
    /// A Key Vault name is up to 127 characters of letters, digits, and hyphens. Checking the
    /// shape before a request means a path that the service would refuse is refused here, with a
    /// sentence about the name rather than about an HTTP status.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for an empty name, a name with a character Key Vault does
    /// not allow, a name longer than 127 characters, or a path with more than two segments.
    pub fn parse(text: &str) -> Result<Self> {
        let mut parts = text.split('/');
        let name = parts.next().unwrap_or_default();
        let version = parts.next();
        if parts.next().is_some() {
            return Err(AerieError::Invalid(
                "an Azure reference is <name> or <name>/<version>".to_owned(),
            ));
        }
        if name.is_empty() {
            return Err(AerieError::Invalid(
                "an Azure reference needs a secret name".to_owned(),
            ));
        }
        if name.len() > 127 || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err(AerieError::Invalid(
                "an Azure secret name is up to 127 letters, digits, and hyphens".to_owned(),
            ));
        }
        if let Some(version) = version {
            if version.is_empty() {
                return Err(AerieError::Invalid(
                    "an Azure reference names an empty version".to_owned(),
                ));
            }
            // A version is a 32-character hexadecimal identifier. Anything else is a typo, and a
            // typo that reached the service would be a 404 that reads like a missing secret.
            if version.len() != 32 || !version.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(AerieError::Invalid(
                    "an Azure secret version is 32 hexadecimal characters".to_owned(),
                ));
            }
        }
        Ok(Self {
            name: name.to_owned(),
            version: version.map(str::to_owned),
        })
    }
}

/// Reads one secret from Azure Key Vault.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a malformed credential or reference,
/// [`AerieError::NotFound`] for a secret the vault does not hold, [`AerieError::Config`] when the
/// token is refused or the vault refuses the caller, and [`AerieError::Storage`] when a
/// connection fails.
pub async fn resolve(host: &str, credential: &SecretValue, path: &str) -> Result<SecretValue> {
    let parsed = Path::parse(path)?;
    let credential = Credential::parse(credential.expose())?;
    let token = access_token(&credential).await?;
    let target = Target::parse(host)?;
    let url = match &parsed.version {
        Some(version) => format!(
            "/secrets/{}/{}?api-version={API_VERSION}",
            parsed.name, version
        ),
        None => format!("/secrets/{}?api-version={API_VERSION}", parsed.name),
    };
    let request = http::get_request(
        &target,
        &url,
        &[("Authorization", &format!("Bearer {token}"))],
    )?;
    let response = http::exchange(&target, &Limits::default(), &request).await?;
    match response.status {
        200 => {
            let document: serde_json::Value =
                serde_json::from_slice(&response.body).map_err(|_| {
                    AerieError::Protocol(
                        "Key Vault answered with a body that is not JSON".to_owned(),
                    )
                })?;
            match document.get("value") {
                Some(serde_json::Value::String(value)) => Ok(SecretValue::new(value.clone())),
                Some(_) => Err(AerieError::Invalid(
                    "the Key Vault secret value is not a string".to_owned(),
                )),
                None => Err(AerieError::NotFound(format!(
                    "the Key Vault secret {}",
                    parsed.name
                ))),
            }
        }
        401 | 403 => Err(AerieError::Config(format!(
            "Key Vault answered {}: the application may not read {}",
            response.status, parsed.name
        ))),
        404 => Err(AerieError::NotFound(format!(
            "the Key Vault secret {}",
            parsed.name
        ))),
        other => Err(AerieError::Config(format!(
            "Key Vault answered {other}{}",
            message(&response.body)
        ))),
    }
}

/// Mints one access token for the vault scope.
///
/// The form is the client-credentials grant, and it is the only place the client secret appears.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the tenant refuses the credential, and
/// [`AerieError::Storage`] when the login endpoint cannot be reached.
async fn access_token(credential: &Credential) -> Result<String> {
    let target = Target::parse(&credential.login_host)?;
    let path = format!("/{}/oauth2/v2.0/token", credential.tenant);
    let form = form_encode(&[
        ("grant_type", "client_credentials"),
        ("client_id", &credential.client_id),
        ("client_secret", &credential.client_secret),
        ("scope", SCOPE),
    ]);
    let request = http::post_request(
        &target,
        &path,
        &[],
        "application/x-www-form-urlencoded",
        form.as_bytes(),
    )?;
    let response = http::exchange(&target, &Limits::default(), &request).await?;
    match response.status {
        200 => {
            let document: serde_json::Value =
                serde_json::from_slice(&response.body).map_err(|_| {
                    AerieError::Protocol(
                        "the token endpoint answered with a body that is not JSON".to_owned(),
                    )
                })?;
            match document.get("access_token") {
                Some(serde_json::Value::String(token)) if !token.is_empty() => Ok(token.clone()),
                _ => Err(AerieError::Config(
                    "the token endpoint answered without an access token".to_owned(),
                )),
            }
        }
        400 | 401 | 403 => Err(AerieError::Config(format!(
            "the token endpoint refused the application credential ({}): {}",
            response.status,
            // The body names an AADSTS code, which is what an operator takes to the provider's
            // documentation. It is not a secret: it is a refusal code.
            message(&response.body)
        ))),
        other => Err(AerieError::Config(format!(
            "the token endpoint answered {other}{}",
            message(&response.body)
        ))),
    }
}

/// Percent-encodes a form body.
///
/// A client secret and a tenant are both opaque strings, and a value with `&` or `=` in it would
/// otherwise end a field and add another. Every byte outside the unreserved set is escaped.
fn form_encode(fields: &[(&str, &str)]) -> String {
    fn escape(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for byte in text.as_bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
                out.push(char::from(*byte));
            } else {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
        out
    }
    fields
        .iter()
        .map(|(name, value)| format!("{}={}", escape(name), escape(value)))
        .collect::<Vec<String>>()
        .join("&")
}

/// Returns the error information the server sent, shortened.
///
/// Key Vault sends `{"error":{"code":"…","message":"…"}}` and the token endpoint sends
/// `{"error":"…","error_description":"…"}`. Both shapes are read, because the two failures are the
/// two an operator has to tell apart.
fn message(body: &[u8]) -> String {
    let Ok(document) = serde_json::from_slice::<serde_json::Value>(body) else {
        return String::new();
    };
    // The token endpoint's `error_description` carries the AADSTS code an operator needs, and it
    // is the more specific of the two, so it is read first. The vault's refusal is an object with
    // a message; a bare `error` string is the least useful and comes last.
    let text = document
        .get("error_description")
        .and_then(|value| value.as_str())
        .or_else(|| {
            document
                .get("error")
                .and_then(|error| error.get("message").and_then(|value| value.as_str()))
        })
        .or_else(|| document.get("error").and_then(|value| value.as_str()))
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

/// The Azure Key Vault backend as [`crate::secret_provider::SecretProvider`] sees it.
pub struct Provider {
    /// The vault host from the provider record.
    pub host: String,
    /// The tenant, client identifier, and client secret, opened from the stored credential.
    pub credential: SecretValue,
}

impl crate::secret_provider::SecretProvider for Provider {
    fn kind(&self) -> aerie_store::secrets::Kind {
        aerie_store::secrets::Kind::AzureKeyVault
    }

    fn resolve<'a>(&'a self, path: &'a str) -> crate::secret_provider::Answer<'a, SecretValue> {
        Box::pin(async move { resolve(&self.host, &self.credential, path).await })
    }

    fn verify(&self) -> crate::secret_provider::Answer<'_, crate::secret_provider::Reach> {
        // A health request would mint a token, which is a billable and auditable event at the
        // provider. A complete record is what a check can prove.
        Box::pin(async move {
            if self.host.is_empty() {
                return Err(AerieError::Config(
                    "the provider has no vault host, so nothing can reach it".to_owned(),
                ));
            }
            Credential::parse(self.credential.expose())?;
            Ok(crate::secret_provider::Reach {
                proved: "the record holds a host and three credential fields; the token is \
                         proved by the first resolve",
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn credential(login_host: &str) -> SecretValue {
        SecretValue::new(format!(
            r#"{{"tenant":"contoso","client_id":"app-1","client_secret":"s3cret+with/slash=","login_host":"{login_host}"}}"#
        ))
    }

    /// Answers one request, then a second on a new connection.
    async fn serve_all(responses: Vec<Vec<u8>>) -> (String, tokio::sync::mpsc::Receiver<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, receiver) = tokio::sync::mpsc::channel(responses.len().max(1));
        tokio::spawn(async move {
            for response in responses {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let request = read_request(&mut stream).await;
                let _ = stream.write_all(&response).await;
                let _ = sender
                    .send(String::from_utf8_lossy(&request).into_owned())
                    .await;
            }
        });
        (address.to_string(), receiver)
    }

    /// Reads one request, head and announced body.
    async fn read_request(stream: &mut tokio::net::TcpStream) -> Vec<u8> {
        let mut request = Vec::new();
        let mut buffer = [0_u8; 4096];
        loop {
            let read = stream.read(&mut buffer).await.unwrap_or(0);
            if read == 0 {
                break;
            }
            request.extend_from_slice(&buffer[..read]);
            let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") else {
                continue;
            };
            let length = content_length(&request[..end]);
            while request.len() < end + 4 + length {
                let more = stream.read(&mut buffer).await.unwrap_or(0);
                if more == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..more]);
            }
            break;
        }
        request
    }

    /// Reads the announced body length from a request head.
    fn content_length(head: &[u8]) -> usize {
        String::from_utf8_lossy(head)
            .to_ascii_lowercase()
            .lines()
            .find_map(|line| line.strip_prefix("content-length:"))
            .and_then(|value| value.trim().parse::<usize>().ok())
            .unwrap_or(0)
    }

    fn answer(status: &str, body: &str) -> Vec<u8> {
        format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        )
        .into_bytes()
    }

    #[test]
    fn a_reference_names_a_secret_and_an_optional_version() {
        let parsed = Path::parse("db-password").unwrap();
        assert_eq!(parsed.name, "db-password");
        assert!(parsed.version.is_none());
        let versioned = Path::parse("db-password/0123456789abcdef0123456789abcdef").unwrap();
        assert_eq!(
            versioned.version.as_deref(),
            Some("0123456789abcdef0123456789abcdef")
        );
        assert!(Path::parse("").is_err());
        assert!(Path::parse("with space").is_err());
        assert!(Path::parse("a/b/c").is_err());
        assert!(Path::parse("db/not-a-version").is_err());
        assert!(Path::parse(&"a".repeat(128)).is_err(), "127 is the limit");
        assert!(Path::parse(&"a".repeat(127)).is_ok());
    }

    #[test]
    fn the_credential_needs_three_facts_and_defaults_the_endpoint() {
        let parsed =
            Credential::parse(r#"{"tenant":"contoso","client_id":"app-1","client_secret":"s"}"#)
                .unwrap();
        assert_eq!(parsed.login_host, DEFAULT_LOGIN_HOST);
        for bad in [
            "not json",
            r#"{"tenant":"","client_id":"a","client_secret":"s"}"#,
            r#"{"tenant":"t","client_id":"","client_secret":"s"}"#,
            r#"{"tenant":"t","client_id":"a","client_secret":""}"#,
            r#"{"tenant":"t","client_id":"a"}"#,
            r#"{"tenant":"t","client_id":"a","client_secret":"s","login_host":"no-port"}"#,
        ] {
            assert!(Credential::parse(bad).is_err(), "{bad} must be refused");
        }
    }

    #[test]
    fn a_client_secret_with_reserved_characters_is_escaped_in_the_form() {
        let form = form_encode(&[("client_secret", "a&b=c d"), ("grant_type", "x")]);
        assert_eq!(
            form, "client_secret=a%26b%3Dc%20d&grant_type=x",
            "an unescaped & would add a field"
        );
    }

    #[tokio::test]
    async fn two_requests_mint_a_token_and_read_the_secret() {
        let (host, mut received) = serve_all(vec![
            answer("200 OK", r#"{"access_token":"token-1","expires_in":3599}"#),
            answer("200 OK", r#"{"value":"db-password-value","id":"x"}"#),
        ])
        .await;
        let value = resolve(&host, &credential(&host), "db-password")
            .await
            .unwrap();
        assert_eq!(value.expose(), "db-password-value");

        let first = received.recv().await.unwrap();
        assert!(
            first.starts_with("POST /contoso/oauth2/v2.0/token "),
            "{first}"
        );
        assert!(
            first
                .to_ascii_lowercase()
                .contains("content-type: application/x-www-form-urlencoded"),
            "{first}"
        );
        assert!(first.contains("grant_type=client_credentials"), "{first}");
        assert!(
            first.contains("client_secret=s3cret%2Bwith%2Fslash%3D"),
            "the client secret must be form-encoded: {first}"
        );
        assert!(
            first.contains("scope=https%3A%2F%2Fvault.azure.net%2F.default"),
            "{first}"
        );

        let second = received.recv().await.unwrap();
        assert!(
            second.starts_with("GET /secrets/db-password?api-version=7.4 "),
            "{second}"
        );
        assert!(
            second
                .to_ascii_lowercase()
                .contains("authorization: bearer token-1"),
            "{second}"
        );
        assert!(
            !second.contains("s3cret"),
            "the client secret must not reach the vault: {second}"
        );
    }

    #[tokio::test]
    async fn a_versioned_reference_is_asked_for_by_version() {
        let (host, mut received) = serve_all(vec![
            answer("200 OK", r#"{"access_token":"token-1"}"#),
            answer("200 OK", r#"{"value":"v"}"#),
        ])
        .await;
        let version = "0123456789abcdef0123456789abcdef";
        resolve(&host, &credential(&host), &format!("db-password/{version}"))
            .await
            .unwrap();
        let _ = received.recv().await;
        let second = received.recv().await.unwrap();
        assert!(
            second.starts_with(&format!(
                "GET /secrets/db-password/{version}?api-version=7.4 "
            )),
            "{second}"
        );
    }

    #[tokio::test]
    async fn a_refused_credential_names_the_refusal_and_does_not_read_a_secret() {
        let (host, mut received) = serve_all(vec![answer(
            "401 Unauthorized",
            r#"{"error":"invalid_client","error_description":"AADSTS7000215: invalid client secret"}"#,
        )])
        .await;
        let error = resolve(&host, &credential(&host), "db-password")
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("refused the application"),
            "{error}"
        );
        assert!(error.to_string().contains("AADSTS7000215"), "{error}");
        // One connection only: the vault was never asked.
        assert!(received.recv().await.is_some());
        assert!(received.try_recv().is_err(), "the vault must not be asked");
    }

    #[tokio::test]
    async fn a_missing_secret_is_not_found() {
        let (host, _received) = serve_all(vec![
            answer("200 OK", r#"{"access_token":"token-1"}"#),
            answer(
                "404 Not Found",
                r#"{"error":{"code":"SecretNotFound","message":"no such secret"}}"#,
            ),
        ])
        .await;
        let error = resolve(&host, &credential(&host), "db-password")
            .await
            .unwrap_err();
        assert!(matches!(error, AerieError::NotFound(_)), "{error}");
    }

    #[tokio::test]
    async fn a_vault_refusal_is_a_configuration_error() {
        let (host, _received) = serve_all(vec![
            answer("200 OK", r#"{"access_token":"token-1"}"#),
            answer(
                "403 Forbidden",
                r#"{"error":{"code":"Forbidden","message":"no key permission"}}"#,
            ),
        ])
        .await;
        let error = resolve(&host, &credential(&host), "db-password")
            .await
            .unwrap_err();
        assert!(matches!(error, AerieError::Config(_)), "{error}");
        assert!(error.to_string().contains("may not read"), "{error}");
    }

    #[tokio::test]
    async fn a_bad_reference_is_refused_before_a_token_is_asked_for() {
        // Nothing listens on this address, so a request would be a connection error. The
        // reference is refused first, which is what proves no connection was made.
        let error = resolve("127.0.0.1:1", &credential("127.0.0.1:1"), "not a name")
            .await
            .unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)), "{error}");
    }
}
