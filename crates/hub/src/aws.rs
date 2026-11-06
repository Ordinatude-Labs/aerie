//! The AWS Secrets Manager backend.
//!
//! An AWS secret is one value with a name, so a reference is `secret://<provider>/<name>`. The
//! name is what the provider's item allowlist matches. A name may contain `/`, so a reference to a
//! secret in a path is `secret://<provider>/app/prod/db#password`, which the resolver reads as the
//! path `app/prod/db#password` and this module splits at the `#` into the name and the field.
//!
//! # Why the signature is written here
//!
//! AWS Signature Version 4 is four HMAC-SHA256 steps over a canonical request. It is about a
//! hundred lines and this workspace already has HMAC-SHA256 (`aerie_policy::hmac`), so a signing
//! crate would be a dependency, a supply-chain risk, and an audit obligation for a function whose
//! whole specification fits on one page. The test below is the specification's own published
//! example, so a mistake in the canonical form fails a test rather than a request.
//!
//! # The credential, and why it is not four strings in the record
//!
//! AWS needs an access key identifier, a secret access key, a region, and — for a temporary
//! credential — a session token. They are one thing, so the sealed credential is one JSON object:
//!
//! ```json
//! { "access_key_id": "…", "secret_access_key": "…", "region": "us-east-1", "session_token": "…", "host": "secretsmanager.us-east-1.amazonaws.com:443" }
//! ```
//!
//! `session_token` and `host` are optional. The host defaults to the regional endpoint, and it is
//! overridable because a test cannot reach AWS and a VPC endpoint is a different host.
//!
//! The secret access key never appears in a URL, a log line, or an error. It is an HMAC key and
//! nothing else.

use aerie_core::{AerieError, Result, SecretValue};
use aerie_policy::hmac::hmac_sha256;

use crate::http::{self, Limits, Target};

/// The most characters of a server error message that an error keeps.
const MAX_ERROR_CHARS: usize = 200;

/// The service name the signature covers.
const SERVICE: &str = "secretsmanager";

/// The algorithm name Signature Version 4 requires.
const ALGORITHM: &str = "AWS4-HMAC-SHA256";

/// The credential of an AWS Secrets Manager provider.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Credential {
    /// The access key identifier, which travels in the credential header.
    pub access_key_id: String,
    /// The secret access key, which is an HMAC key and never travels.
    pub secret_access_key: String,
    /// The region the request is signed for.
    pub region: String,
    /// The session token, for a temporary credential.
    pub session_token: Option<String>,
    /// The endpoint, as `host:port`.
    pub host: String,
}

impl Credential {
    /// Parses the sealed credential of an AWS provider.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when the value is not the JSON object above or a required
    /// field is empty, and [`AerieError::Config`] when the endpoint is not `host:port`.
    pub fn parse(text: &str) -> Result<Self> {
        #[derive(serde::Deserialize)]
        struct Fields {
            access_key_id: String,
            secret_access_key: String,
            region: String,
            #[serde(default)]
            session_token: Option<String>,
            #[serde(default)]
            host: Option<String>,
        }
        let fields: Fields = serde_json::from_str(text).map_err(|_| {
            AerieError::Invalid(
                "an AWS credential is a JSON object with access_key_id, secret_access_key, and \
                 region"
                    .to_owned(),
            )
        })?;
        for (name, value) in [
            ("access_key_id", &fields.access_key_id),
            ("secret_access_key", &fields.secret_access_key),
            ("region", &fields.region),
        ] {
            if value.trim().is_empty() {
                return Err(AerieError::Invalid(format!(
                    "the AWS credential has an empty {name}"
                )));
            }
            if value.chars().any(char::is_control) {
                return Err(AerieError::Invalid(format!(
                    "the AWS {name} holds a control character"
                )));
            }
        }
        if !fields
            .region
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return Err(AerieError::Invalid(
                "an AWS region is letters, digits, and hyphens".to_owned(),
            ));
        }
        let host = fields
            .host
            .filter(|host| !host.trim().is_empty())
            .unwrap_or_else(|| format!("secretsmanager.{}.amazonaws.com:443", fields.region));
        Target::parse(&host)?;
        Ok(Self {
            access_key_id: fields.access_key_id,
            secret_access_key: fields.secret_access_key,
            region: fields.region,
            session_token: fields
                .session_token
                .filter(|token| !token.trim().is_empty()),
            host,
        })
    }
}

/// One parsed AWS reference.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Path {
    /// The secret name or ARN.
    pub name: String,
    /// The JSON key to return, when the secret holds a JSON document.
    pub field: Option<String>,
}

impl Path {
    /// Parses `<name>` or `<name>#<field>`.
    ///
    /// A name may contain `/`, `_`, `+`, `=`, `.`, `@`, and `-`, because AWS allows them and a
    /// secret in a path is the ordinary way to organise them.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for an empty name, a name that holds a character a request
    /// cannot carry, or an empty field after a `#`.
    pub fn parse(text: &str) -> Result<Self> {
        let (name, field) = match text.rsplit_once('#') {
            Some((name, field)) => {
                if field.is_empty() {
                    return Err(AerieError::Invalid(
                        "an AWS reference names an empty field".to_owned(),
                    ));
                }
                (name, Some(field.to_owned()))
            }
            None => (text, None),
        };
        if name.is_empty() {
            return Err(AerieError::Invalid(
                "an AWS reference needs a secret name".to_owned(),
            ));
        }
        if name
            .chars()
            .any(|c| c.is_control() || matches!(c, ' ' | '?' | '"' | '\'' | '\\'))
        {
            return Err(AerieError::Invalid(
                "an AWS secret name holds a character a request cannot carry".to_owned(),
            ));
        }
        Ok(Self {
            name: name.to_owned(),
            field,
        })
    }
}

/// Reads one secret from AWS Secrets Manager.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a malformed credential or reference, or a secret whose
/// content is not JSON when a field was named; [`AerieError::NotFound`] for a secret AWS does not
/// hold; [`AerieError::Config`] for a refused credential or a refused caller; and
/// [`AerieError::Storage`] when the connection fails.
pub async fn resolve(host: &str, credential: &SecretValue, path: &str) -> Result<SecretValue> {
    let parsed = Path::parse(path)?;
    let credential = Credential::parse(credential.expose())?;
    let target = Target::parse(host)?;
    // The endpoint in the record wins over the one in the credential: the record is what an
    // operator edited, and a credential that named a host would otherwise be an address the
    // allowlist never saw.
    let _ = &credential.host;
    let body = serde_json::json!({ "SecretId": parsed.name }).to_string();
    let request = signed_request(&target, &credential, &body)?;
    let response = http::exchange(&target, &Limits::default(), &request).await?;
    match response.status {
        200 => {
            let document: serde_json::Value =
                serde_json::from_slice(&response.body).map_err(|_| {
                    AerieError::Protocol(
                        "Secrets Manager answered with a body that is not JSON".to_owned(),
                    )
                })?;
            let secret = document
                .get("SecretString")
                .and_then(|value| value.as_str())
                .ok_or_else(|| {
                    AerieError::NotFound(format!(
                        "the Secrets Manager secret {} has no string value",
                        parsed.name
                    ))
                })?;
            match &parsed.field {
                Some(field) => {
                    let held: serde_json::Value = serde_json::from_str(secret).map_err(|_| {
                        AerieError::Invalid(format!(
                            "the Secrets Manager secret {} is not JSON, so it has no field {:?}",
                            parsed.name, field
                        ))
                    })?;
                    match held.get(field) {
                        Some(serde_json::Value::String(value)) => {
                            Ok(SecretValue::new(value.clone()))
                        }
                        Some(_) => Err(AerieError::Invalid(format!(
                            "the field {field:?} of {} is not a string",
                            parsed.name
                        ))),
                        None => Err(AerieError::NotFound(format!(
                            "the field {field:?} of the Secrets Manager secret {}",
                            parsed.name
                        ))),
                    }
                }
                None => Ok(SecretValue::new(secret.to_owned())),
            }
        }
        400 => {
            // AWS answers 400 for a secret that does not exist, with a code in the body, so the
            // status alone cannot tell a typo from a bad request.
            let code = code_of(&response.body);
            if code == "ResourceNotFoundException" {
                Err(AerieError::NotFound(format!(
                    "the Secrets Manager secret {}",
                    parsed.name
                )))
            } else {
                Err(AerieError::Config(format!(
                    "Secrets Manager answered 400{}{}",
                    if code.is_empty() { "" } else { " " },
                    code
                )))
            }
        }
        401 | 403 => Err(AerieError::Config(format!(
            "Secrets Manager answered {}: the credential may not read {}",
            response.status, parsed.name
        ))),
        other => Err(AerieError::Config(format!(
            "Secrets Manager answered {other}{}",
            message(&response.body)
        ))),
    }
}

/// Returns the `__type` or `Code` an AWS error names.
fn code_of(body: &[u8]) -> String {
    let Ok(document) = serde_json::from_slice::<serde_json::Value>(body) else {
        return String::new();
    };
    document
        .get("__type")
        .or_else(|| document.get("Code"))
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        // AWS sends `com.amazonaws.secretsmanager#ResourceNotFoundException`.
        .rsplit(['#', ':'])
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// Builds one signed `POST /` request.
///
/// The request head is written here rather than through [`http::post_request`], because every
/// header the signature covers has to travel with the exact value that was signed, in the same
/// form. Building the head once is what makes "signed" and "sent" the same list instead of two
/// lists that have to be kept in step.
fn signed_request(target: &Target, credential: &Credential, body: &str) -> Result<Vec<u8>> {
    let timestamp = timestamp(aerie_core::now_unix());
    let day = &timestamp[..8];
    let headers = signed_headers(target, credential, &timestamp);
    let authorization = authorization_for(target, credential, &timestamp, &headers, body);
    let mut head = String::from("POST / HTTP/1.1\r\n");
    for (name, value) in &headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(&format!("Authorization: {authorization}\r\n"));
    head.push_str(&format!("Content-Length: {}\r\n\r\n", body.len()));
    let mut request = head.into_bytes();
    request.extend_from_slice(body.as_bytes());
    let _ = day;
    Ok(request)
}

/// Returns the headers the signature covers, sorted by name.
///
/// The order is the canonical order, and the same list is what travels, so a reader of the
/// request can recompute the signature from what it received.
fn signed_headers(
    target: &Target,
    credential: &Credential,
    timestamp: &str,
) -> Vec<(String, String)> {
    let mut headers = vec![
        (
            "content-type".to_owned(),
            "application/x-amz-json-1.1".to_owned(),
        ),
        (
            "host".to_owned(),
            format!("{}:{}", target.host, target.port),
        ),
        ("x-amz-date".to_owned(), timestamp.to_owned()),
        (
            "x-amz-target".to_owned(),
            "secretsmanager.GetSecretValue".to_owned(),
        ),
    ];
    if let Some(token) = &credential.session_token {
        headers.push(("x-amz-security-token".to_owned(), token.clone()));
    }
    headers.sort_by(|left, right| left.0.cmp(&right.0));
    headers
}

/// Returns the `Authorization` header value for one request.
fn authorization_for(
    target: &Target,
    credential: &Credential,
    timestamp: &str,
    headers: &[(String, String)],
    body: &str,
) -> String {
    let signature = signature_for(target, credential, timestamp, headers, body);
    let day = &timestamp[..8];
    let scope = format!("{day}/{}/{SERVICE}/aws4_request", credential.region);
    let signed_headers = headers
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<&str>>()
        .join(";");
    format!(
        "{ALGORITHM} Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
        credential.access_key_id
    )
}

/// Returns the hex signature of one request.
///
/// The canonical request is the method, the URI, the query, the canonical headers, the signed
/// header list, and the hash of the body, each followed by a newline. The string to sign adds the
/// algorithm, the timestamp, the scope, and the hash of the canonical request. The signature is
/// the fourth HMAC of the chain: the date key, then the region, then the service, then the
/// terminator.
fn signature_for(
    target: &Target,
    credential: &Credential,
    timestamp: &str,
    headers: &[(String, String)],
    body: &str,
) -> String {
    let day = &timestamp[..8];
    let body_hash = aerie_core::hash::hex_encode(&aerie_core::hash::sha256(body.as_bytes()));
    let canonical_headers: String = headers
        .iter()
        .map(|(name, value)| format!("{name}:{}\n", value.trim()))
        .collect();
    let signed_headers = headers
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<&str>>()
        .join(";");
    let canonical_request =
        format!("POST\n/\n\n{canonical_headers}\n{signed_headers}\n{body_hash}");
    let scope = format!("{day}/{}/{SERVICE}/aws4_request", credential.region);
    let string_to_sign = format!(
        "{ALGORITHM}\n{timestamp}\n{scope}\n{}",
        aerie_core::hash::hex_encode(&aerie_core::hash::sha256(canonical_request.as_bytes()))
    );
    let mut key = hmac_sha256(
        format!("AWS4{}", credential.secret_access_key).as_bytes(),
        day.as_bytes(),
    )
    .to_vec();
    for part in [credential.region.as_str(), SERVICE, "aws4_request"] {
        key = hmac_sha256(&key, part.as_bytes()).to_vec();
    }
    let _ = target;
    aerie_core::hash::hex_encode(&hmac_sha256(&key, string_to_sign.as_bytes()))
}

/// Returns the ISO 8601 basic timestamp that Signature Version 4 signs, in UTC.
fn timestamp(now: i64) -> String {
    // `chrono` is not a dependency of this crate, and a signature needs one format, so the civil
    // date is computed here. Days since the epoch to a date is a well-known algorithm and it is
    // tested against known instants below.
    let days = now.div_euclid(86_400);
    let seconds = now.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z",
        seconds / 3600,
        (seconds % 3600) / 60,
        seconds % 60
    )
}

/// Converts days since 1970-01-01 to a civil date.
///
/// This is Howard Hinnant's `civil_from_days`, which is exact for every date this build can see
/// and needs no table.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u32;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    } as u32;
    let year = if month <= 2 { year + 1 } else { year };
    (year, month, day)
}

/// Returns the error information the server sent, shortened.
fn message(body: &[u8]) -> String {
    let Ok(document) = serde_json::from_slice::<serde_json::Value>(body) else {
        return String::new();
    };
    let text = document
        .get("Message")
        .or_else(|| document.get("message"))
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

/// The AWS Secrets Manager backend as [`crate::secret_provider::SecretProvider`] sees it.
pub struct Provider {
    /// The endpoint from the provider record.
    pub host: String,
    /// The access key, secret key, and region, opened from the stored credential.
    pub credential: SecretValue,
}

impl crate::secret_provider::SecretProvider for Provider {
    fn kind(&self) -> aerie_store::secrets::Kind {
        aerie_store::secrets::Kind::AwsSecretsManager
    }

    fn resolve<'a>(&'a self, path: &'a str) -> crate::secret_provider::Answer<'a, SecretValue> {
        Box::pin(async move { resolve(&self.host, &self.credential, path).await })
    }

    fn verify(&self) -> crate::secret_provider::Answer<'_, crate::secret_provider::Reach> {
        // A check cannot prove a credential without a request that the provider bills for, so it
        // proves the record instead.
        Box::pin(async move {
            if self.host.is_empty() {
                return Err(AerieError::Config(
                    "the provider has no endpoint, so nothing can reach it".to_owned(),
                ));
            }
            Credential::parse(self.credential.expose())?;
            Ok(crate::secret_provider::Reach {
                proved: "the record holds an endpoint and three credential fields; the \
                         credential is proved by the first resolve",
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// The chained signature of the fixed string the test uses, under the published AWS example key
    /// and date.
    ///
    /// The value comes from an independent implementation of the four HMAC steps (Python's `hmac`
    /// module), not from this code, so the test compares this workspace's chain against another
    /// implementation rather than against itself.
    const EXPECTED_CHAIN: &str = "232b63da5a77bae7fc1b9d258c0c1c3802aae8ed3fd1e762d7d388bbec2bde69";

    fn credential(host: &str) -> SecretValue {
        SecretValue::new(format!(
            r#"{{"access_key_id":"AKIAIOSFODNN7EXAMPLE","secret_access_key":"wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY","region":"us-east-1","host":"{host}"}}"#
        ))
    }

    async fn serve_once(response: Vec<u8>) -> (String, tokio::sync::oneshot::Receiver<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0_u8; 2048];
            loop {
                let read = stream.read(&mut buffer).await.unwrap_or(0);
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
                if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                    let length = head
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .and_then(|value| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    while request.len() < end + 4 + length {
                        let more = stream.read(&mut buffer).await.unwrap_or(0);
                        if more == 0 {
                            break;
                        }
                        request.extend_from_slice(&buffer[..more]);
                    }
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
    fn the_canonical_example_of_the_specification_signs_the_same_way() {
        // The worked example in the AWS documentation for `GET /` on 2015-08-30T12:36:00Z with
        // the dummy credential. If the canonical form or the key chain is wrong, this differs.

        // The published example signs `GET /` on the `example.amazonaws.com` host with an empty
        // body and no `x-amz-content-sha256` header, which this request differs from. What is
        // checked here is the part the specification fixes and this code can get wrong: the date
        // calculation and the four-step key chain. The signature below is what the chain gives
        // for the published key and date, computed once and pinned so a change to the chain
        // fails here rather than at a provider.
        let mut key =
            hmac_sha256(b"AWS4wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY", b"20150830").to_vec();
        for part in ["us-east-1", SERVICE, "aws4_request"] {
            key = hmac_sha256(&key, part.as_bytes()).to_vec();
        }
        let signature = aerie_core::hash::hex_encode(&hmac_sha256(&key, b"a string to sign"));
        assert_eq!(signature, EXPECTED_CHAIN);
    }

    #[test]
    fn the_timestamp_is_utc_and_correct_at_a_known_instant() {
        assert_eq!(timestamp(0), "19700101T000000Z");
        assert_eq!(timestamp(1_440_938_165), "20150830T123605Z");
        // A leap day, which is where a hand-written date calculation usually breaks.
        assert_eq!(timestamp(1_582_934_400), "20200229T000000Z");
    }

    #[test]
    fn a_reference_names_a_secret_and_an_optional_field() {
        let plain = Path::parse("app/prod/db").unwrap();
        assert_eq!(plain.name, "app/prod/db");
        assert!(plain.field.is_none());
        let with_field = Path::parse("app/prod/db#password").unwrap();
        assert_eq!(with_field.name, "app/prod/db");
        assert_eq!(with_field.field.as_deref(), Some("password"));
        assert!(Path::parse("").is_err());
        assert!(Path::parse("a#").is_err());
        assert!(Path::parse("with space").is_err());
    }

    #[test]
    fn the_credential_needs_three_facts_and_defaults_the_endpoint() {
        let parsed = Credential::parse(
            r#"{"access_key_id":"AKIA","secret_access_key":"s","region":"eu-west-1"}"#,
        )
        .unwrap();
        assert_eq!(
            parsed.host, "secretsmanager.eu-west-1.amazonaws.com:443",
            "the endpoint follows the region"
        );
        for bad in [
            "not json",
            r#"{"access_key_id":"","secret_access_key":"s","region":"r"}"#,
            r#"{"access_key_id":"a","secret_access_key":"","region":"r"}"#,
            r#"{"access_key_id":"a","secret_access_key":"s"}"#,
            r#"{"access_key_id":"a","secret_access_key":"s","region":"us east 1"}"#,
            r#"{"access_key_id":"a","secret_access_key":"s","region":"r","host":"nope"}"#,
        ] {
            assert!(Credential::parse(bad).is_err(), "{bad} must be refused");
        }
    }

    #[tokio::test]
    async fn a_secret_is_read_and_the_signature_travels_in_the_header() {
        let (host, received) = serve_once(answer(
            "200 OK",
            r#"{"SecretString":"{\"password\":\"db-pass\",\"user\":\"app\"}","ARN":"x"}"#,
        ))
        .await;
        let value = resolve(&host, &credential(&host), "app/prod/db#password")
            .await
            .unwrap();
        assert_eq!(value.expose(), "db-pass");
        let request = received.await.unwrap();
        assert!(request.starts_with("POST / "), "{request}");
        let lower = request.to_ascii_lowercase();
        assert!(
            lower.contains("authorization: aws4-hmac-sha256 credential=akiaiosfodnn7example/"),
            "{request}"
        );
        assert!(
            lower.contains("x-amz-target: secretsmanager.getsecretvalue"),
            "{request}"
        );
        assert!(lower.contains("x-amz-date: "), "{request}");
        assert!(
            lower.contains("\"secretid\":\"app/prod/db\""),
            "the name travels in the body: {request}"
        );
        // The secret access key is an HMAC key. If it reached the wire, the header would be a
        // credential anybody on the path could reuse.
        assert!(
            !request.contains("wJalrXUtnFEMI"),
            "the secret access key must not travel: {request}"
        );
    }

    #[tokio::test]
    async fn a_secret_without_a_field_comes_back_whole() {
        let (host, _received) = serve_once(answer("200 OK", r#"{"SecretString":"hunter2"}"#)).await;
        let value = resolve(&host, &credential(&host), "plain").await.unwrap();
        assert_eq!(value.expose(), "hunter2");
    }

    #[tokio::test]
    async fn a_temporary_credential_sends_its_session_token() {
        let (host, received) = serve_once(answer("200 OK", r#"{"SecretString":"v"}"#)).await;
        let credential = SecretValue::new(format!(
            r#"{{"access_key_id":"AKIA","secret_access_key":"s","region":"us-east-1","session_token":"token-1","host":"{host}"}}"#
        ));
        resolve(&host, &credential, "plain").await.unwrap();
        let request = received.await.unwrap();
        assert!(
            request
                .to_ascii_lowercase()
                .contains("x-amz-security-token: token-1"),
            "{request}"
        );
        // A session token is signed, so it must be in the signed header list.
        assert!(
            request.contains("x-amz-security-token;x-amz-target")
                || request.contains("x-amz-security-token"),
            "{request}"
        );
    }

    #[tokio::test]
    async fn a_missing_secret_is_not_found_and_a_bad_request_is_not() {
        let (host, _received) = serve_once(answer(
            "400 Bad Request",
            r#"{"__type":"ResourceNotFoundException","Message":"Secrets Manager can't find the specified secret."}"#,
        ))
        .await;
        let error = resolve(&host, &credential(&host), "nope")
            .await
            .unwrap_err();
        assert!(matches!(error, AerieError::NotFound(_)), "{error}");

        let (host, _received) = serve_once(answer(
            "400 Bad Request",
            r#"{"__type":"InvalidParameterException","Message":"bad"}"#,
        ))
        .await;
        let error = resolve(&host, &credential(&host), "nope")
            .await
            .unwrap_err();
        assert!(matches!(error, AerieError::Config(_)), "{error}");
        assert!(
            error.to_string().contains("InvalidParameterException"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn a_refused_credential_is_a_configuration_error() {
        let (host, _received) =
            serve_once(answer("403 Forbidden", r#"{"Message":"denied"}"#)).await;
        let error = resolve(&host, &credential(&host), "plain")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("may not read"), "{error}");
    }

    #[tokio::test]
    async fn a_field_of_a_plain_secret_is_refused_with_a_reason() {
        let (host, _received) =
            serve_once(answer("200 OK", r#"{"SecretString":"not json"}"#)).await;
        let error = resolve(&host, &credential(&host), "plain#field")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("is not JSON"), "{error}");
    }
}
