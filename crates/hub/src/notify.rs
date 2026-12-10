//! One notification, delivered to a webhook or written down.
//!
//! A notification is a fixed shape: an event name, a severity, one line of
//! summary, a timestamp, and an optional link. There is no field for a command
//! line, a path, or output, and a summary that holds a control character is
//! refused. That is deliberate: a notification travels to a third-party URL, and
//! a payload that can carry anything becomes a leak by the first endpoint that
//! logs it.
//!
//! The delivery signature is the trigger scheme: `HMAC-SHA256(secret,
//! "<timestamp>.<body>")`, so an operator can verify one with `openssl` and the
//! same secret that already guards a webhook. See `docs/operations/notifications.md`.

use aerie_core::{AerieError, Result};

/// How urgent a notification is.
///
/// The set is closed, so a reader can filter on it and a sender cannot invent a
/// level that nothing recognises.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Severity {
    /// Something happened that the owner may want to see.
    Info,
    /// Something needs attention but nothing is broken.
    Warning,
    /// Something is broken or a control fired.
    Critical,
}

impl Severity {
    /// Returns the stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Critical => "critical",
        }
    }

    /// Parses a level.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for any other value.
    pub fn parse(text: &str) -> Result<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "info" => Ok(Self::Info),
            "warning" => Ok(Self::Warning),
            "critical" => Ok(Self::Critical),
            other => Err(AerieError::Invalid(format!(
                "{other:?} is not a severity; use info, warning, or critical"
            ))),
        }
    }
}

/// The length cap on a summary.
///
/// A notification is one line for a human. A longer value is a report, and a
/// report belongs in the audit log where it can be read in full and where it
/// does not leave the machine.
pub const MAX_SUMMARY: usize = 200;

/// The most a link may be.
pub const MAX_LINK: usize = 512;

/// One notification, checked.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Notification {
    /// The event name, for example `job.failed`.
    pub event: String,
    /// How urgent it is.
    pub severity: Severity,
    /// One line for a human.
    pub summary: String,
    /// A URL a reader can open, when there is one.
    pub link: Option<String>,
}

/// Checks that the event name is a dotted lower-case name.
fn check_event(event: &str) -> Result<()> {
    if event.is_empty()
        || event.len() > 64
        || !event
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
    {
        return Err(AerieError::Invalid(format!(
            "{event:?} is not an event name; use lower-case letters, digits, dots, dashes, and underscores"
        )));
    }
    if event.starts_with('.') || event.ends_with('.') {
        return Err(AerieError::Invalid(
            "an event name does not start or end with a dot".to_owned(),
        ));
    }
    Ok(())
}

/// Checks that the summary is one line of at most [`MAX_SUMMARY`] characters.
fn check_summary(summary: &str) -> Result<()> {
    if summary.is_empty() {
        return Err(AerieError::Invalid(
            "a notification needs one line of summary".to_owned(),
        ));
    }
    if summary.chars().count() > MAX_SUMMARY {
        return Err(AerieError::Invalid(format!(
            "the summary is longer than {MAX_SUMMARY} characters"
        )));
    }
    // A newline would let one field become two lines in whatever reads it,
    // and a control character is never part of a summary a person wrote.
    if summary.chars().any(char::is_control) {
        return Err(AerieError::Invalid(
            "the summary must be one line without control characters".to_owned(),
        ));
    }
    Ok(())
}

/// Checks the link and returns it trimmed, or `None` when it is blank.
fn check_link(link: Option<&str>) -> Result<Option<String>> {
    let Some(text) = link.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(None);
    };
    if text.len() > MAX_LINK {
        return Err(AerieError::Invalid(format!(
            "the link is longer than {MAX_LINK} characters"
        )));
    }
    if !(text.starts_with("https://") || text.starts_with("http://")) {
        return Err(AerieError::Invalid(
            "the link must start with http:// or https://".to_owned(),
        ));
    }
    if text.chars().any(char::is_control) {
        return Err(AerieError::Invalid(
            "the link must not hold a control character".to_owned(),
        ));
    }
    Ok(Some(text.to_owned()))
}

impl Notification {
    /// Builds a notification and checks every field.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when the event is not a dotted lower-case
    /// name, the summary is empty, too long, or holds a control character, or
    /// the link is not `http` or `https`.
    pub fn new(event: &str, severity: Severity, summary: &str, link: Option<&str>) -> Result<Self> {
        let event = event.trim();
        check_event(event)?;
        let summary = summary.trim();
        check_summary(summary)?;
        let link = check_link(link)?;
        Ok(Self {
            event: event.to_owned(),
            severity,
            summary: summary.to_owned(),
            link,
        })
    }

    /// Returns the JSON body that travels.
    ///
    /// The keys are fixed and in one order, so a receiver can compare a body it
    /// kept against one it receives.
    #[must_use]
    pub fn body(&self, timestamp: i64) -> String {
        serde_json::json!({
            "event": self.event,
            "severity": self.severity.as_str(),
            "summary": self.summary,
            "ts": timestamp,
            "link": self.link,
        })
        .to_string()
    }

    /// Returns the line that the local transport writes.
    ///
    /// A summary that already names the event is not repeated: the reader builds
    /// one from the action, and `job.finished: job.finished: failed` reads like a
    /// mistake even though it is not one.
    #[must_use]
    pub fn line(&self) -> String {
        let text = if self.summary.starts_with(&self.event) {
            self.summary.clone()
        } else {
            format!("{}: {}", self.event, self.summary)
        };
        match &self.link {
            Some(link) => format!("[{}] {text} ({link})", self.severity.as_str()),
            None => format!("[{}] {text}", self.severity.as_str()),
        }
    }
}

/// Posts one body to a webhook and returns the status code.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a URL the transport will not use and
/// [`AerieError::Storage`] when the connection fails.
pub async fn post(url: &str, secret: &str, timestamp: i64, body: &str) -> Result<u16> {
    let stamp = timestamp.to_string();
    let signature = crate::hooks::sign(secret, &stamp, body.as_bytes());
    crate::poll::post(
        url,
        &[
            ("X-Aerie-Timestamp", &stamp),
            ("X-Aerie-Signature", &signature),
        ],
        body.as_bytes(),
    )
    .await
}

/// Posts one body to a URL with no signature and returns the status code.
///
/// A Slack or Teams incoming webhook authenticates with the URL itself: the path is the
/// credential, which is why a channel listing masks it. Adding a signature the receiver does
/// not check would be theatre, so the body is posted as it is.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a URL the transport will not use and
/// [`AerieError::Storage`] when the connection fails.
pub async fn post_json(url: &str, body: &str) -> Result<u16> {
    crate::poll::post(url, &[], body.as_bytes()).await
}

/// Returns the body a Slack incoming webhook takes.
///
/// One `text` field, because that is the only field a plain incoming webhook renders. The
/// line is the same one the local transport prints, so an operator reading two places sees
/// one sentence.
#[must_use]
pub fn slack_body(note: &Notification) -> String {
    serde_json::json!({ "text": note.line() }).to_string()
}

/// Returns the body a Teams incoming webhook takes.
///
/// A message card needs a `summary` for the notification centre and a `text` for the card,
/// and both come from the same one-line notification.
#[must_use]
pub fn teams_body(note: &Notification) -> String {
    serde_json::json!({
        "@type": "MessageCard",
        "@context": "https://schema.org/extensions",
        "summary": note.summary,
        "text": note.line(),
    })
    .to_string()
}

/// Returns the subject and the body an email notification carries.
///
/// The subject is the severity and the event, and the body is the line plus the link. No
/// header is taken from the notification without being checked first: an event name may not
/// hold a control character and the replace is the second guard, because a subject with a
/// newline in it would be two headers.
#[must_use]
pub fn mail_subject_and_body(note: &Notification) -> (String, String) {
    let subject = format!("[{}] {}", note.severity.as_str(), note.event).replace(['\r', '\n'], " ");
    let mut body = note.line();
    if let Some(link) = &note.link {
        body.push_str("\r\n\r\n");
        body.push_str(link);
    }
    (subject, body)
}

/// Returns one complete RFC 5322 message for an email notification.
///
/// The headers are written here and nowhere else, so a value that reaches a header has been
/// through the checks above. The body is plain UTF-8 text: a notification is one line, and a
/// message that needs markup is a report rather than a notification.
#[must_use]
pub fn mail_message(note: &Notification, from: &str, to: &str, timestamp: i64) -> Vec<u8> {
    let (subject, body) = mail_subject_and_body(note);
    let date = chrono::DateTime::from_timestamp(timestamp, 0)
        .map(|stamp| stamp.to_rfc2822())
        .unwrap_or_default();
    format!(
        "From: {from}\r\nTo: {to}\r\nSubject: {subject}\r\nDate: {date}\r\n\
         MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Content-Transfer-Encoding: 8bit\r\n\r\n{body}\r\n"
    )
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_event_name_is_checked() {
        assert!(Notification::new("job.failed", Severity::Info, "one", None).is_ok());
        assert!(Notification::new("Job Failed", Severity::Info, "one", None).is_err());
        assert!(Notification::new(".job", Severity::Info, "one", None).is_err());
        assert!(Notification::new("", Severity::Info, "one", None).is_err());
        assert!(Notification::new("job failed", Severity::Info, "one", None).is_err());
    }

    #[test]
    fn a_channel_body_carries_one_line_and_no_header_break() {
        let note = Notification::new(
            "job.finished",
            Severity::Warning,
            "job.finished: failed",
            Some("https://hub.example/jobs/1"),
        )
        .unwrap();
        let slack: serde_json::Value = serde_json::from_str(&slack_body(&note)).unwrap();
        assert_eq!(slack["text"], note.line());
        assert_eq!(slack.as_object().unwrap().len(), 1);

        let teams: serde_json::Value = serde_json::from_str(&teams_body(&note)).unwrap();
        assert_eq!(teams["text"], note.line());
        assert_eq!(teams["summary"], note.summary);

        let (subject, body) = mail_subject_and_body(&note);
        assert_eq!(subject, "[warning] job.finished");
        assert!(!subject.contains(['\r', '\n']));
        assert!(body.contains("https://hub.example/jobs/1"));

        let message = String::from_utf8(mail_message(&note, "aerie@host", "ops@host", 0)).unwrap();
        assert!(message.starts_with("From: aerie@host\r\nTo: ops@host\r\n"));
        assert!(message.contains("Subject: [warning] job.finished\r\n"));
        // The body follows one empty line, and the link is in it.
        let (head, body) = message.split_once("\r\n\r\n").unwrap();
        assert!(!head.contains("https://hub.example/jobs/1"));
        assert!(body.contains("https://hub.example/jobs/1"));
    }

    #[test]
    fn a_summary_is_one_line() {
        assert!(Notification::new("e", Severity::Info, "", None).is_err());
        assert!(Notification::new("e", Severity::Info, "two\nlines", None).is_err());
        assert!(
            Notification::new("e", Severity::Info, &"x".repeat(MAX_SUMMARY + 1), None).is_err()
        );
        assert!(Notification::new("e", Severity::Info, &"x".repeat(MAX_SUMMARY), None).is_ok());
    }

    #[test]
    fn a_link_must_be_http() {
        assert!(
            Notification::new("e", Severity::Info, "one", Some("javascript:alert(1)")).is_err()
        );
        assert!(Notification::new("e", Severity::Info, "one", Some("file:///etc/passwd")).is_err());
        assert!(
            Notification::new("e", Severity::Info, "one", Some("https://example.test/x")).is_ok()
        );
    }

    #[test]
    fn the_body_holds_the_five_fields_and_nothing_else() {
        let note = Notification::new(
            "job.failed",
            Severity::Warning,
            "the job printed nothing",
            Some("https://example.test/jobs/1"),
        )
        .unwrap();
        let body = note.body(1_700_000_000);
        let value: serde_json::Value = serde_json::from_str(&body).unwrap();
        let mut keys: Vec<&str> = value
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, ["event", "link", "severity", "summary", "ts"]);
        assert_eq!(value["ts"], 1_700_000_000);
        assert_eq!(value["severity"], "warning");
    }

    #[test]
    fn the_severity_set_is_closed() {
        assert_eq!(Severity::parse("INFO").unwrap(), Severity::Info);
        assert_eq!(Severity::parse("critical").unwrap(), Severity::Critical);
        assert!(Severity::parse("urgent").is_err());
        assert!(Severity::parse("").is_err());
    }

    #[tokio::test]
    async fn a_delivery_carries_a_signature_the_receiver_can_check() {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0u8; 1024];
            loop {
                let read = socket.read(&mut buffer).await.unwrap();
                if read == 0 {
                    break;
                }
                request.extend_from_slice(&buffer[..read]);
                let text = String::from_utf8_lossy(&request).to_string();
                if let Some(end) = text.find("\r\n\r\n") {
                    let length: usize = text[..end]
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse().ok())?
                        })
                        .unwrap_or(0);
                    if request.len() >= end + 4 + length {
                        break;
                    }
                }
            }
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
            request
        });

        let note = Notification::new("smoke", Severity::Warning, "one line", None).unwrap();
        let body = note.body(1_700_000_000);
        let status = post(
            &format!("http://{address}/hook"),
            "secret",
            1_700_000_000,
            &body,
        )
        .await
        .unwrap();
        assert_eq!(status, 200);

        let request = String::from_utf8(server.await.unwrap()).unwrap();
        let expected = crate::hooks::sign("secret", "1700000000", body.as_bytes());
        assert!(
            request.contains(&format!("X-Aerie-Signature: {expected}")),
            "the receiver must be able to check the signature: {request}"
        );
        assert!(request.contains("X-Aerie-Timestamp: 1700000000"));
        assert!(request.contains(r#""severity":"warning""#), "{request}");
        // Nothing that a notification must not carry.
        assert!(!request.contains("argv"), "{request}");
        assert!(!request.contains("/home/"), "{request}");
    }

    #[tokio::test]
    async fn the_signature_is_the_one_openssl_produces() {
        // The known answer comes from:
        //   printf '%s' '1700000000.{"event":"smoke"}' |
        //   openssl dgst -sha256 -hmac 'secret' -hex
        let body = r#"{"event":"smoke"}"#;
        let signature = crate::hooks::sign("secret", "1700000000", body.as_bytes());
        assert_eq!(
            signature,
            "fa8f96b0e1b4e7c7ed41fca515eebe28bcc64d39f1c8b08454287a0ab4c4f45a"
        );
    }
}
