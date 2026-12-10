//! The Google Cloud Secret Manager backend.
//!
//! A Secret Manager secret has a project, a name, and an optional version, so a reference is
//! `secret://<provider>/<project>/<name>` or `secret://<provider>/<project>/<name>/<version>`.
//! The project is what the provider's vault allowlist matches, the way a Vault mount is.
//!
//! # The credential is a service account
//!
//! A service account is a JSON file, and the sealed credential is that file's fields:
//!
//! ```json
//! { "client_email": "…@….iam.gserviceaccount.com", "private_key_pem": "-----BEGIN PRIVATE KEY-----…", "token_uri": "oauth2.googleapis.com:443" }
//! ```
//!
//! `token_uri` is optional and defaults to the public endpoint; it exists because a test cannot
//! reach Google.
//!
//! # One signature, and why it is not a new dependency
//!
//! Google exchanges a JWT assertion for an access token. The assertion is signed with RS256, which
//! needs RSA — and `ring`, which signs with `RSA_PKCS1_SHA256`, is already in every binary as
//! rustls' crypto provider. Naming it as a direct dependency adds no crate to the lock file and no
//! advisory, and it keeps this workspace's promise that it does not carry an RSA implementation of
//! its own. `rsa` in `Cargo.lock` remains the disabled optional dependency of `sqlx-macros-core`,
//! and nothing here changes that.
//!
//! # Two requests
//!
//! The assertion is a JWT of three base64url parts: a header naming RS256 and the signing key,
//! a claim set naming the token endpoint as the audience, the Secret Manager scope, and an expiry
//! of one hour, and the signature. The token request posts it as a form body, and the secret
//! request is a `GET` with `Authorization: Bearer`. The private key never leaves the process, and
//! the access token never appears in a URL, a log line, or an error.

use aerie_core::{AerieError, Result, SecretValue};

use crate::http::{self, Limits, Target};

/// The most characters of a server error message that an error keeps.
const MAX_ERROR_CHARS: usize = 200;

/// The scope a Secret Manager token is asked for.
const SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";

/// The grant type the token endpoint expects for this assertion.
const GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:jwt-bearer";

/// The public token endpoint, used when the credential names none.
const DEFAULT_TOKEN_URI: &str = "oauth2.googleapis.com:443";

/// How long an assertion is valid, in seconds.
///
/// Google refuses one longer than an hour, and a shorter one would be a token request more often
/// than a resolve needs.
const ASSERTION_SECS: i64 = 3600;

/// The credential of a Google Cloud provider.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Credential {
    /// The service account address, which is the assertion's issuer.
    pub client_email: String,
    /// The service account's private key, in PEM form.
    pub private_key_pem: String,
    /// The token endpoint, as `host:port`.
    pub token_uri: String,
}

impl Credential {
    /// Parses the sealed credential of a Google provider.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when the value is not the JSON object above or a field is
    /// empty, and [`AerieError::Config`] when the token endpoint is not `host:port`.
    pub fn parse(text: &str) -> Result<Self> {
        #[derive(serde::Deserialize)]
        struct Fields {
            client_email: String,
            private_key_pem: String,
            #[serde(default)]
            token_uri: Option<String>,
        }
        let fields: Fields = serde_json::from_str(text).map_err(|_| {
            AerieError::Invalid(
                "a Google credential is a JSON object with client_email and private_key_pem"
                    .to_owned(),
            )
        })?;
        if fields.client_email.trim().is_empty() {
            return Err(AerieError::Invalid(
                "the Google credential has an empty client_email".to_owned(),
            ));
        }
        if !fields.client_email.contains('@') || fields.client_email.chars().any(char::is_control) {
            return Err(AerieError::Invalid(
                "the Google client_email is not an address".to_owned(),
            ));
        }
        if !fields
            .private_key_pem
            .contains("-----BEGIN PRIVATE KEY-----")
        {
            return Err(AerieError::Invalid(
                "the Google private_key_pem is not a PKCS#8 private key".to_owned(),
            ));
        }
        let token_uri = fields
            .token_uri
            .filter(|uri| !uri.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_TOKEN_URI.to_owned());
        Target::parse(&token_uri)?;
        Ok(Self {
            client_email: fields.client_email,
            private_key_pem: fields.private_key_pem,
            token_uri,
        })
    }
}

/// One parsed Secret Manager reference.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Path {
    /// The project the secret belongs to.
    pub project: String,
    /// The secret name.
    pub name: String,
    /// The version, when the reference names one.
    pub version: Option<String>,
}

impl Path {
    /// Parses `<project>/<name>` or `<project>/<name>/<version>`.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for a reference without a project and a name, a project or
    /// name that holds a character a request cannot carry, or a version that is not a number.
    pub fn parse(text: &str) -> Result<Self> {
        let parts: Vec<&str> = text.split('/').collect();
        if parts.len() < 2 || parts.len() > 3 {
            return Err(AerieError::Invalid(
                "a Google reference is <project>/<name> or <project>/<name>/<version>".to_owned(),
            ));
        }
        for part in &parts {
            if part.is_empty() {
                return Err(AerieError::Invalid(
                    "a Google reference has an empty part".to_owned(),
                ));
            }
            if part
                .chars()
                .any(|c| c.is_control() || matches!(c, ' ' | '?' | '#' | '\\'))
            {
                return Err(AerieError::Invalid(
                    "a Google reference holds a character a request cannot carry".to_owned(),
                ));
            }
        }
        let version = match parts.get(2) {
            Some(text) => {
                if *text == "latest" {
                    Some("latest".to_owned())
                } else if text.chars().all(|c| c.is_ascii_digit()) {
                    Some((*text).to_owned())
                } else {
                    return Err(AerieError::Invalid(
                        "a Google version is a number or `latest`".to_owned(),
                    ));
                }
            }
            None => None,
        };
        Ok(Self {
            project: parts[0].to_owned(),
            name: parts[1].to_owned(),
            version,
        })
    }
}

/// Reads one secret from Google Cloud Secret Manager.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a malformed credential or reference,
/// [`AerieError::NotFound`] for a secret the project does not hold, [`AerieError::Config`] when the
/// assertion is refused or the caller may not read, [`AerieError::Crypto`] when the private key
/// cannot sign, and [`AerieError::Storage`] when a connection fails.
pub async fn resolve(host: &str, credential: &SecretValue, path: &str) -> Result<SecretValue> {
    let parsed = Path::parse(path)?;
    let credential = Credential::parse(credential.expose())?;
    let token = access_token(&credential).await?;
    let target = Target::parse(host)?;
    let version = parsed.version.as_deref().unwrap_or("latest");
    let url = format!(
        "/v1/projects/{}/secrets/{}/versions/{}:access",
        parsed.project, parsed.name, version
    );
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
                        "Secret Manager answered with a body that is not JSON".to_owned(),
                    )
                })?;
            let encoded = document
                .get("payload")
                .and_then(|payload| payload.get("data"))
                .and_then(|data| data.as_str())
                .ok_or_else(|| {
                    AerieError::NotFound(format!(
                        "the Secret Manager secret {}/{} has no payload",
                        parsed.project, parsed.name
                    ))
                })?;
            let bytes = decode_base64(encoded).ok_or_else(|| {
                AerieError::Protocol(
                    "the Secret Manager payload is not base64, so nothing can be read from it"
                        .to_owned(),
                )
            })?;
            let text = String::from_utf8(bytes).map_err(|_| {
                AerieError::Invalid(format!(
                    "the Secret Manager secret {}/{} is not UTF-8 text",
                    parsed.project, parsed.name
                ))
            })?;
            Ok(SecretValue::new(text))
        }
        401 | 403 => Err(AerieError::Config(format!(
            "Secret Manager answered {}: the service account may not read {}/{}",
            response.status, parsed.project, parsed.name
        ))),
        404 => Err(AerieError::NotFound(format!(
            "the Secret Manager secret {}/{}",
            parsed.project, parsed.name
        ))),
        other => Err(AerieError::Config(format!(
            "Secret Manager answered {other}{}",
            message(&response.body)
        ))),
    }
}

/// Mints one access token from a signed assertion.
///
/// The assertion is the only thing the private key touches, and the key never leaves this
/// function's scope. The token is returned to the caller and dies with it.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the key cannot be loaded or cannot sign,
/// [`AerieError::Config`] when Google refuses the assertion, and [`AerieError::Storage`] when the
/// token endpoint cannot be reached.
async fn access_token(credential: &Credential) -> Result<String> {
    let target = Target::parse(&credential.token_uri)?;
    let audience = format!("https://{}", credential.token_uri);
    let now = aerie_core::now_unix();
    let assertion = assertion(credential, &audience, now)?;
    let form = form_encode(&[("grant_type", GRANT_TYPE), ("assertion", &assertion)]);
    let request = http::post_request(
        &target,
        "/token",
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
            "Google refused the service account assertion ({}): {}",
            response.status,
            message(&response.body)
        ))),
        other => Err(AerieError::Config(format!(
            "the token endpoint answered {other}{}",
            message(&response.body)
        ))),
    }
}

/// Builds and signs one RS256 assertion.
///
/// # Errors
///
/// Returns [`AerieError::Crypto`] when the PEM holds no usable RSA key or the signature fails,
/// and [`AerieError::Internal`] when the claim set cannot be rendered.
fn assertion(credential: &Credential, audience: &str, now: i64) -> Result<String> {
    let der = pem_to_der(&credential.private_key_pem)?;
    let key = ring::signature::RsaKeyPair::from_pkcs8(&der).map_err(|_| {
        AerieError::Crypto(
            "the Google private key is not an RSA key in PKCS#8 form; export the service account \
             key as JSON and use its private_key field"
                .to_owned(),
        )
    })?;
    let header = base64url(
        serde_json::json!({ "alg": "RS256", "typ": "JWT" })
            .to_string()
            .as_bytes(),
    );
    let claims = base64url(
        serde_json::json!({
            "iss": credential.client_email,
            "scope": SCOPE,
            "aud": audience,
            "iat": now,
            "exp": now.saturating_add(ASSERTION_SECS),
        })
        .to_string()
        .as_bytes(),
    );
    let signing_input = format!("{header}.{claims}");
    let mut signature = vec![0_u8; key.public().modulus_len()];
    key.sign(
        &ring::signature::RSA_PKCS1_SHA256,
        &ring::rand::SystemRandom::new(),
        signing_input.as_bytes(),
        &mut signature,
    )
    .map_err(|_| AerieError::Crypto("the assertion could not be signed".to_owned()))?;
    Ok(format!("{signing_input}.{}", base64url(&signature)))
}

/// Extracts the DER bytes of the first PEM block.
fn pem_to_der(pem: &str) -> Result<Vec<u8>> {
    let mut base64 = String::new();
    let mut inside = false;
    for line in pem.lines() {
        let line = line.trim();
        if line.starts_with("-----BEGIN") {
            inside = true;
            continue;
        }
        if line.starts_with("-----END") {
            break;
        }
        if inside {
            base64.push_str(line);
        }
    }
    decode_base64(&base64).ok_or_else(|| {
        AerieError::Crypto("the Google private key is not valid base64 PEM".to_owned())
    })
}

/// Encodes bytes as base64url without padding, which is what a JWT uses.
fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = u32::from(chunk[0]);
        let second = chunk.get(1).map_or(0, |byte| u32::from(*byte));
        let third = chunk.get(2).map_or(0, |byte| u32::from(*byte));
        let joined = (first << 16) | (second << 8) | third;
        out.push(ALPHABET[(joined >> 18) as usize & 63] as char);
        out.push(ALPHABET[(joined >> 12) as usize & 63] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[(joined >> 6) as usize & 63] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[joined as usize & 63] as char);
        }
    }
    out
}

/// Decodes standard or URL-safe base64, with or without padding.
///
/// Returns `None` for a byte that is not in either alphabet, so a payload that is not base64 is a
/// refusal rather than a silently wrong value.
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut accumulator: u32 = 0;
    let mut bits = 0_u32;
    for byte in text.bytes() {
        let value = match byte {
            b'A'..=b'Z' => u32::from(byte - b'A'),
            b'a'..=b'z' => u32::from(byte - b'a') + 26,
            b'0'..=b'9' => u32::from(byte - b'0') + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\r' | b'\n' | b' ' => continue,
            _ => return None,
        };
        accumulator = (accumulator << 6) | value;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((accumulator >> bits) & 0xff) as u8);
            // Only the bits that have not been emitted may be kept. Without this the
            // accumulator overflows a `u32` after five bytes, and a signature — which is 256
            // bytes — decodes to something that verifies against nothing.
            accumulator &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// Percent-encodes a form body.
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
fn message(body: &[u8]) -> String {
    let Ok(document) = serde_json::from_slice::<serde_json::Value>(body) else {
        return String::new();
    };
    let text = document
        .get("error_description")
        .and_then(|value| value.as_str())
        .or_else(|| {
            document
                .get("error")
                .and_then(|error| error.get("message"))
                .and_then(|value| value.as_str())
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

/// The Google Cloud Secret Manager backend as
/// [`crate::secret_provider::SecretProvider`] sees it.
pub struct Provider {
    /// The endpoint from the provider record.
    pub host: String,
    /// The service account, opened from the stored credential.
    pub credential: SecretValue,
}

impl crate::secret_provider::SecretProvider for Provider {
    fn kind(&self) -> aerie_store::secrets::Kind {
        aerie_store::secrets::Kind::GcpSecretManager
    }

    fn resolve<'a>(&'a self, path: &'a str) -> crate::secret_provider::Answer<'a, SecretValue> {
        Box::pin(async move { resolve(&self.host, &self.credential, path).await })
    }

    fn verify(&self) -> crate::secret_provider::Answer<'_, crate::secret_provider::Reach> {
        // A check cannot prove a service account without an assertion that Google signs a token
        // for, so it proves the record instead.
        Box::pin(async move {
            if self.host.is_empty() {
                return Err(AerieError::Config(
                    "the provider has no endpoint, so nothing can reach it".to_owned(),
                ));
            }
            Credential::parse(self.credential.expose())?;
            Ok(crate::secret_provider::Reach {
                proved: "the record holds an endpoint and a service account; the account is \
                         proved by the first resolve",
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A 2048-bit RSA key in PKCS#8 PEM, generated for these tests.
    ///
    /// It signs nothing a service accepts: the token endpoint is a loopback server, so the
    /// assertion is checked for its shape and its signature is verified against the public half
    /// rather than sent to Google.
    const TEST_KEY: &str = include_str!("../testdata/gcp-test-key.pem");

    fn credential(token_uri: &str) -> SecretValue {
        SecretValue::new(
            serde_json::json!({
                "client_email": "aerie@probe.iam.gserviceaccount.com",
                "private_key_pem": TEST_KEY,
                "token_uri": token_uri,
            })
            .to_string(),
        )
    }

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
    fn a_reference_names_a_project_a_secret_and_a_version() {
        let parsed = Path::parse("probe/db-password").unwrap();
        assert_eq!(parsed.project, "probe");
        assert_eq!(parsed.name, "db-password");
        assert!(parsed.version.is_none());
        assert_eq!(
            Path::parse("probe/db-password/3")
                .unwrap()
                .version
                .as_deref(),
            Some("3")
        );
        assert_eq!(
            Path::parse("probe/db-password/latest")
                .unwrap()
                .version
                .as_deref(),
            Some("latest")
        );
        assert!(Path::parse("probe").is_err());
        assert!(Path::parse("/name").is_err());
        assert!(Path::parse("probe/name/one").is_err());
        assert!(Path::parse("probe/na me").is_err());
    }

    #[test]
    fn the_assertion_has_three_parts_and_its_signature_verifies() {
        let credential = Credential::parse(credential("127.0.0.1:1").expose()).unwrap();
        let signed = assertion(
            &credential,
            "https://oauth2.googleapis.com:443/token",
            1_700_000_000,
        )
        .unwrap();
        let parts: Vec<&str> = signed.split('.').collect();
        assert_eq!(parts.len(), 3, "a JWT has three parts");

        let header = decode_base64(parts[0]).unwrap();
        let header: serde_json::Value = serde_json::from_slice(&header).unwrap();
        assert_eq!(header["alg"], "RS256");
        let claims = decode_base64(parts[1]).unwrap();
        let claims: serde_json::Value = serde_json::from_slice(&claims).unwrap();
        assert_eq!(claims["iss"], "aerie@probe.iam.gserviceaccount.com");
        assert_eq!(claims["aud"], "https://oauth2.googleapis.com:443/token");
        assert_eq!(claims["scope"], SCOPE);
        assert_eq!(claims["exp"], 1_700_003_600);

        // The signature verifies against the exported public key, which is what Google does.
        let public = ring::signature::UnparsedPublicKey::new(
            &ring::signature::RSA_PKCS1_2048_8192_SHA256,
            TEST_PUBLIC_KEY,
        );
        let signature = decode_base64(parts[2]).unwrap();
        public
            .verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &signature)
            .expect("the assertion's signature must verify");
    }

    /// The public half of [`TEST_KEY`], exported by `openssl rsa -pubin -RSAPublicKey_out`.
    ///
    /// It is a separate file on purpose: the test verifies the signature with a key that the
    /// signing path never touched, so a bug that made both sides wrong in the same way would
    /// still fail here. The form is the DER `RSAPublicKey` of PKCS#1, which is what `ring`'s
    /// verification takes; a SubjectPublicKeyInfo would be refused.
    const TEST_PUBLIC_KEY: &[u8] = include_bytes!("../testdata/gcp-test-key.pub.der");

    #[test]
    fn base64url_round_trips_and_refuses_a_foreign_byte() {
        for bytes in [
            b"".as_slice(),
            b"a".as_slice(),
            b"ab".as_slice(),
            b"abc".as_slice(),
            &[0xff, 0x00, 0x7f],
        ] {
            let encoded = base64url(bytes);
            assert!(
                !encoded.contains(['+', '/', '=']),
                "{encoded} must be url-safe and unpadded"
            );
            assert_eq!(decode_base64(&encoded).unwrap(), bytes);
        }
        assert!(decode_base64("not*base64").is_none());

        // A length that is not a multiple of three is the case the accumulator gets wrong: the
        // leftover bits have to be dropped at every byte, not only at the end.
        let long: Vec<u8> = (0..=255u8).cycle().take(1000).collect();
        assert_eq!(decode_base64(&base64url(&long)).unwrap(), long);
        // Standard base64 with padding is accepted, because a payload from Google uses it.
        assert_eq!(decode_base64("aGVsbG8=").unwrap(), b"hello");
    }

    #[test]
    fn the_credential_needs_an_issuer_and_a_key() {
        let parsed = Credential::parse(
            &serde_json::json!({
                "client_email": "a@b.iam.gserviceaccount.com",
                "private_key_pem": TEST_KEY,
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(parsed.token_uri, DEFAULT_TOKEN_URI);
        for bad in [
            "not json".to_owned(),
            serde_json::json!({"client_email":"","private_key_pem":TEST_KEY}).to_string(),
            serde_json::json!({"client_email":"a@b","private_key_pem":"not a key"}).to_string(),
            serde_json::json!({"client_email":"a@b"}).to_string(),
            serde_json::json!({"client_email":"a@b","private_key_pem":TEST_KEY,"token_uri":"nope"})
                .to_string(),
        ] {
            assert!(Credential::parse(&bad).is_err(), "{bad} must be refused");
        }
    }

    #[tokio::test]
    async fn two_requests_mint_a_token_and_read_the_secret() {
        let (host, mut received) = serve_all(vec![
            answer("200 OK", r#"{"access_token":"token-1","expires_in":3599}"#),
            answer(
                "200 OK",
                r#"{"payload":{"data":"ZGF0YWJhc2UtcGFzc3dvcmQ="}}"#,
            ),
        ])
        .await;
        let value = resolve(&host, &credential(&host), "probe/db-password")
            .await
            .unwrap();
        assert_eq!(value.expose(), "database-password");

        let first = received.recv().await.unwrap();
        assert!(first.starts_with("POST /token "), "{first}");
        assert!(
            first.contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Ajwt-bearer"),
            "{first}"
        );
        assert!(
            !first.contains("BEGIN PRIVATE KEY"),
            "the private key must never travel: {first}"
        );

        let second = received.recv().await.unwrap();
        assert!(
            second
                .starts_with("GET /v1/projects/probe/secrets/db-password/versions/latest:access "),
            "{second}"
        );
        assert!(
            second
                .to_ascii_lowercase()
                .contains("authorization: bearer token-1"),
            "{second}"
        );
        assert!(
            !second.contains("PRIVATE"),
            "the secret request must carry only the token: {second}"
        );
    }

    #[tokio::test]
    async fn a_versioned_reference_is_asked_for_by_version() {
        let (host, mut received) = serve_all(vec![
            answer("200 OK", r#"{"access_token":"token-1"}"#),
            answer("200 OK", r#"{"payload":{"data":"dg=="}}"#),
        ])
        .await;
        resolve(&host, &credential(&host), "probe/name/7")
            .await
            .unwrap();
        let _ = received.recv().await;
        let second = received.recv().await.unwrap();
        assert!(
            second.starts_with("GET /v1/projects/probe/secrets/name/versions/7:access "),
            "{second}"
        );
    }

    #[tokio::test]
    async fn a_refused_assertion_names_the_refusal() {
        let (host, mut received) = serve_all(vec![answer(
            "400 Bad Request",
            r#"{"error":"invalid_grant","error_description":"Invalid JWT Signature."}"#,
        )])
        .await;
        let error = resolve(&host, &credential(&host), "probe/name")
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("refused the service account"),
            "{error}"
        );
        assert!(
            error.to_string().contains("Invalid JWT Signature"),
            "{error}"
        );
        assert!(received.recv().await.is_some());
        assert!(received.try_recv().is_err(), "the vault must not be asked");
    }

    #[tokio::test]
    async fn a_missing_secret_is_not_found() {
        let (host, _received) = serve_all(vec![
            answer("200 OK", r#"{"access_token":"token-1"}"#),
            answer(
                "404 Not Found",
                r#"{"error":{"message":"Secret not found"}}"#,
            ),
        ])
        .await;
        let error = resolve(&host, &credential(&host), "probe/name")
            .await
            .unwrap_err();
        assert!(matches!(error, AerieError::NotFound(_)), "{error}");
    }

    #[tokio::test]
    async fn a_bad_reference_is_refused_before_a_token_is_asked_for() {
        // Nothing listens on this address, so a request would be a connection error. The
        // reference is refused first, which is what proves no connection was made.
        let error = resolve("127.0.0.1:1", &credential("127.0.0.1:1"), "no-project")
            .await
            .unwrap_err();
        assert!(matches!(error, AerieError::Invalid(_)), "{error}");
    }
}
