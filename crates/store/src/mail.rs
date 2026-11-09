//! Outbound mail drafts, confirmations, and send records.
//!
//! This module records and gates a send. It does not transmit. It makes no
//! network call, no model call, and no SMTP connection.
//!
//! A message starts as a [`Draft`]. The row holds the SHA-256 of the body and
//! the body character count, and never the body. [`review`] returns the fields
//! that the review card shows: the account, the recipients, the subject, the
//! body hash, the body character count, the attachments, and the warnings.
//!
//! Sending is a separate action. [`confirm`] writes a confirmation for one
//! message and one body hash, and [`send`] refuses unless an unused
//! confirmation covers the stored body hash. A draft that is edited after its
//! confirmation is therefore not the draft that was confirmed, and a send is
//! refused.
//!
//! The recipient count has a hard cap. A count above [`RECIPIENT_CAP`] is a
//! refusal, not a warning. A repeat of the same recipients, subject, and body
//! hash inside [`DUPLICATE_WINDOW_SECS`] is a refusal unless the caller sets
//! the duplicate override, which the receipt records.
//!
//! The audit row for a send holds the account, the recipients, the subject,
//! the body hash, the attachment hashes, the confirmation identifier, and the
//! message identifier. It never holds the body.
//!
//! # Body text is data
//!
//! A body cannot instruct anything. This slice does not run a model, so a body
//! is data and nothing else. A later slice that reads a body must keep that
//! rule: the text of a message never grants a capability and never approves an
//! action.

use aerie_core::hash::sha256_hex;
use aerie_core::{AerieError, Result, now_unix};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{AnyPool, Row};

use crate::audit::append_audit;

/// The maximum number of recipients in one message.
///
/// A count above this value is a refusal, not a warning.
pub const RECIPIENT_CAP: usize = 25;

/// The window for a duplicate send, in seconds. The window is 24 hours.
pub const DUPLICATE_WINDOW_SECS: i64 = 86_400;

/// The recipient count above which the review card shows a warning.
const WARN_RECIPIENT_COUNT: usize = 5;

/// The state of one outbound message.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    /// The message is a draft and nothing was sent.
    Draft,
    /// A confirmation covers this exact draft.
    Confirmed,
    /// The message was sent and its receipt exists.
    Sent,
    /// A policy gate refused the message.
    Refused,
}

impl State {
    /// Every state that the schema accepts.
    pub const ALL: [Self; 4] = [Self::Draft, Self::Confirmed, Self::Sent, Self::Refused];

    /// Returns the stored name of the state.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Draft => "draft",
            Self::Confirmed => "confirmed",
            Self::Sent => "sent",
            Self::Refused => "refused",
        }
    }

    /// Returns the state for a stored name.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Integrity`] for a name that the schema does not
    /// allow, which means that the row was edited by hand.
    pub fn from_stored(stored: &str) -> Result<Self> {
        match stored {
            "draft" => Ok(Self::Draft),
            "confirmed" => Ok(Self::Confirmed),
            "sent" => Ok(Self::Sent),
            "refused" => Ok(Self::Refused),
            other => Err(AerieError::Integrity(format!(
                "the outbound message state {other} is not one that the schema allows"
            ))),
        }
    }
}

/// One attachment on a draft.
///
/// The JSON form is strict. An object with an unknown key does not parse, so a
/// caller cannot add a field that the review card does not show.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Attachment {
    /// The file name that the recipient sees.
    pub name: String,
    /// The SHA-256 digest of the file content, in lowercase hex.
    pub sha256: String,
}

impl Attachment {
    /// Parses a JSON array of attachments in the strict form.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] when the text is not a JSON array of
    /// attachment objects, or when an entry has a shape that this type does
    /// not allow.
    pub fn from_json_list(text: &str) -> Result<Vec<Self>> {
        serde_json::from_str(text).map_err(|error| {
            AerieError::Invalid(format!("the attachment list does not parse: {error}"))
        })
    }

    /// Refuses an attachment with no name or a digest that is not SHA-256 hex.
    fn require_valid(&self) -> Result<()> {
        if self.name.trim().is_empty() {
            return Err(AerieError::Invalid("an attachment needs a name".to_owned()));
        }
        if self.sha256.len() != 64
            || !self
                .sha256
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(AerieError::Invalid(format!(
                "attachment {} needs a SHA-256 digest of 64 lowercase hex characters",
                self.name
            )));
        }
        Ok(())
    }
}

/// One outbound message row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Draft {
    /// The message identifier.
    pub id: String,
    /// The account that would send the message.
    pub account: String,
    /// The recipients, in the order of the draft.
    pub recipients: Vec<String>,
    /// The subject line.
    pub subject: String,
    /// The SHA-256 digest of the body, in hex.
    pub body_sha256: String,
    /// The number of Unicode scalar values in the body.
    pub body_chars: i64,
    /// The attachments, with their names and hashes.
    pub attachments: Vec<Attachment>,
    /// The state that the message is in now.
    pub state: State,
    /// The reason that a policy gate refused the message, while it is refused.
    pub refusal: Option<String>,
    /// When the draft was created, in Unix seconds.
    pub created_at: i64,
    /// When the row last changed, in Unix seconds.
    pub updated_at: i64,
}

/// The fields that the review card shows for one message.
///
/// The body is not a field. The card shows the body hash and the character
/// count, and the user compares them with the body that the user selected.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Review {
    /// The account that would send the message.
    pub account: String,
    /// The full recipient list.
    pub recipients: Vec<String>,
    /// The subject line.
    pub subject: String,
    /// The SHA-256 digest of the body, in hex.
    pub body_sha256: String,
    /// The number of Unicode scalar values in the body.
    pub body_chars: i64,
    /// The attachments, with their names and hashes.
    pub attachments: Vec<Attachment>,
    /// The warnings that the card shows, one per line.
    pub warnings: Vec<String>,
}

/// One send receipt.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Receipt {
    /// The message identifier.
    pub message_id: String,
    /// The identifier that the remote side gave the message.
    pub message_id_remote: String,
    /// When the message was sent, in Unix seconds.
    pub sent_at: i64,
    /// True when the sender chose to repeat a send inside the window.
    pub duplicate_override: bool,
}

/// The columns that [`Draft`] needs, in the order of [`draft_from_row`].
const COLUMNS: &str = "id, account, recipients_json, subject, body_sha256, body_chars, \
                       attachments_json, state, refusal, created_at, updated_at";

fn recipients_from_json(id: &str, text: &str) -> Result<Vec<String>> {
    serde_json::from_str(text).map_err(|error| {
        AerieError::Integrity(format!(
            "outbound message {id} holds a recipient list that does not parse: {error}"
        ))
    })
}

fn attachments_from_json(id: &str, text: &str) -> Result<Vec<Attachment>> {
    Attachment::from_json_list(text).map_err(|error| {
        AerieError::Integrity(format!(
            "outbound message {id} holds an attachment list that does not parse: {error}"
        ))
    })
}

fn draft_from_row(row: &sqlx::any::AnyRow) -> Result<Draft> {
    let id: String = row.try_get("id")?;
    Ok(Draft {
        recipients: recipients_from_json(&id, &row.try_get::<String, _>("recipients_json")?)?,
        attachments: attachments_from_json(&id, &row.try_get::<String, _>("attachments_json")?)?,
        account: row.try_get("account")?,
        subject: row.try_get("subject")?,
        body_sha256: row.try_get("body_sha256")?,
        body_chars: row.try_get("body_chars")?,
        state: State::from_stored(&row.try_get::<String, _>("state")?)?,
        refusal: row.try_get("refusal")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
        id,
    })
}

/// Returns the domain part of an address, or an empty string.
fn domain_of(address: &str) -> &str {
    address.rsplit_once('@').map_or("", |(_, domain)| domain)
}

/// Builds the warnings that the review card shows.
///
/// The external-domain check compares each recipient domain with the account
/// domain. An account without `@` has no domain, so that check does not run.
fn warnings(account: &str, recipients: &[String]) -> Vec<String> {
    let account_domain = domain_of(account);
    let mut warnings = Vec::new();
    if !account_domain.is_empty() {
        for recipient in recipients {
            let recipient_domain = domain_of(recipient);
            if recipient_domain != account_domain {
                warnings.push(format!(
                    "recipient {recipient} is outside the sending account domain {account_domain}"
                ));
            }
        }
    }
    if recipients.len() > WARN_RECIPIENT_COUNT {
        warnings.push(format!(
            "message has {} recipients, and a message with more than {WARN_RECIPIENT_COUNT} \
             recipients needs care",
            recipients.len()
        ));
    }
    warnings
}

fn review_of(draft: &Draft) -> Review {
    Review {
        account: draft.account.clone(),
        recipients: draft.recipients.clone(),
        subject: draft.subject.clone(),
        body_sha256: draft.body_sha256.clone(),
        body_chars: draft.body_chars,
        attachments: draft.attachments.clone(),
        warnings: warnings(&draft.account, &draft.recipients),
    }
}

/// Refuses a recipient that is not an address or that repeats an earlier one.
fn require_valid_recipients(recipients: &[String]) -> Result<()> {
    for (index, recipient) in recipients.iter().enumerate() {
        if !recipient.contains('@') {
            return Err(AerieError::Invalid(format!(
                "recipient {recipient} has no @, so it is not an address"
            )));
        }
        if recipients[..index].contains(recipient) {
            return Err(AerieError::Invalid(format!(
                "recipient {recipient} appears more than once"
            )));
        }
    }
    Ok(())
}

/// Creates one draft and returns it with the review that the card shows.
///
/// The call refuses an empty account, an empty subject, an empty recipient
/// list, a count above [`RECIPIENT_CAP`], a recipient without `@`, a duplicate
/// recipient, and an attachment with no name or a digest that is not SHA-256
/// hex.
///
/// The row holds the SHA-256 of the body and its character count. It does not
/// hold the body. The audit row `mail.drafted` holds the identifier, the
/// account, the recipient count, and the body hash. It does not hold the body
/// or the subject.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a refusal, and
/// [`AerieError::Storage`] when a write fails.
pub async fn draft(
    pool: &AnyPool,
    account: &str,
    recipients: &[String],
    subject: &str,
    body: &str,
    attachments: &[Attachment],
) -> Result<(Draft, Review)> {
    let account = account.trim();
    let subject = subject.trim();
    if account.is_empty() {
        return Err(AerieError::Invalid(
            "a mail draft needs a sending account".to_owned(),
        ));
    }
    if subject.is_empty() {
        return Err(AerieError::Invalid(
            "a mail draft needs a subject".to_owned(),
        ));
    }
    if recipients.is_empty() {
        return Err(AerieError::Invalid(
            "a mail draft needs at least one recipient".to_owned(),
        ));
    }
    if recipients.len() > RECIPIENT_CAP {
        return Err(AerieError::Invalid(format!(
            "the draft has {} recipients, and the cap is {RECIPIENT_CAP}",
            recipients.len()
        )));
    }
    let recipients: Vec<String> = recipients
        .iter()
        .map(|recipient| recipient.trim().to_owned())
        .collect();
    require_valid_recipients(&recipients)?;
    for attachment in attachments {
        attachment.require_valid()?;
    }

    let id = uuid::Uuid::new_v4().to_string();
    let body_sha256 = sha256_hex(body.as_bytes());
    let body_chars = i64::try_from(body.chars().count()).map_err(|error| {
        AerieError::Internal(format!("the body character count does not fit: {error}"))
    })?;
    let recipients_json = serde_json::to_string(&recipients)
        .map_err(|error| AerieError::Internal(format!("the recipient list: {error}")))?;
    let attachments_json = serde_json::to_string(attachments)
        .map_err(|error| AerieError::Internal(format!("the attachment list: {error}")))?;
    let now = now_unix();
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO outbound_message ({COLUMNS}) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)"
    )))
    .bind(&id)
    .bind(account)
    .bind(&recipients_json)
    .bind(subject)
    .bind(&body_sha256)
    .bind(body_chars)
    .bind(&attachments_json)
    .bind(State::Draft.as_str())
    .bind(Option::<String>::None)
    .bind(now)
    .bind(now)
    .execute(pool)
    .await?;
    append_audit(
        pool,
        None,
        None,
        "mail.drafted",
        &json!({
            "message_id": &id,
            "account": account,
            "recipient_count": recipients.len(),
            "body_sha256": &body_sha256,
        }),
    )
    .await?;
    let draft = Draft {
        id,
        account: account.to_owned(),
        recipients,
        subject: subject.to_owned(),
        body_sha256,
        body_chars,
        attachments: attachments.to_vec(),
        state: State::Draft,
        refusal: None,
        created_at: now,
        updated_at: now,
    };
    let review = review_of(&draft);
    Ok((draft, review))
}

/// Reads one message inside a transaction.
async fn draft_in_tx(tx: &mut sqlx::Transaction<'_, sqlx::Any>, id: &str) -> Result<Draft> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM outbound_message WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(&mut **tx)
    .await?;
    let row = row.ok_or_else(|| AerieError::NotFound(format!("outbound message {id}")))?;
    draft_from_row(&row)
}

/// Returns the review of one stored message.
///
/// The warnings are recomputed from the stored row, so a hand edit of the
/// recipients changes the warnings that the card shows.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the message does not exist,
/// [`AerieError::Integrity`] when a stored document or state is not one that
/// the schema allows, and [`AerieError::Storage`] when the query fails.
pub async fn review(pool: &AnyPool, id: &str) -> Result<Review> {
    let draft = get(pool, id)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("outbound message {id}")))?;
    Ok(review_of(&draft))
}

/// Confirms one draft and returns the confirmation identifier.
///
/// The confirmation holds the body hash of this draft. The call refuses a
/// message that is not [`State::Draft`], a second confirmation, and an empty
/// confirmer.
///
/// The audit row `mail.confirmed` holds the message identifier and the
/// confirmer. It does not hold the body.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the message does not exist,
/// [`AerieError::Invalid`] for a refusal, and [`AerieError::Storage`] when a
/// query or a write fails.
pub async fn confirm(pool: &AnyPool, id: &str, confirmed_by: &str) -> Result<String> {
    let confirmed_by = confirmed_by.trim();
    if confirmed_by.is_empty() {
        return Err(AerieError::Invalid(format!(
            "a confirmation of outbound message {id} needs a confirmer"
        )));
    }
    let mut tx = pool.begin().await?;
    let draft = draft_in_tx(&mut tx, id.trim()).await?;
    let existing: Option<String> =
        sqlx::query_scalar("SELECT id FROM outbound_confirmation WHERE message_id = $1")
            .bind(&draft.id)
            .fetch_optional(&mut *tx)
            .await?;
    if let Some(existing) = existing {
        tx.rollback().await?;
        return Err(AerieError::Invalid(format!(
            "outbound message {} already has confirmation {existing}",
            draft.id
        )));
    }
    if draft.state != State::Draft {
        tx.rollback().await?;
        return Err(AerieError::Invalid(format!(
            "outbound message {} is {}; only a draft can be confirmed",
            draft.id,
            draft.state.as_str()
        )));
    }
    let confirmation_id = uuid::Uuid::new_v4().to_string();
    let now = now_unix();
    sqlx::query(
        "INSERT INTO outbound_confirmation \
             (id, message_id, body_sha256, confirmed_by, confirmed_at, used_at) \
         VALUES ($1, $2, $3, $4, $5, NULL)",
    )
    .bind(&confirmation_id)
    .bind(&draft.id)
    .bind(&draft.body_sha256)
    .bind(confirmed_by)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "UPDATE outbound_message SET state = $1, updated_at = $2 WHERE id = $3 AND state = $4",
    )
    .bind(State::Confirmed.as_str())
    .bind(now)
    .bind(&draft.id)
    .bind(State::Draft.as_str())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    append_audit(
        pool,
        None,
        None,
        "mail.confirmed",
        &json!({
            "message_id": &draft.id,
            "confirmed_by": confirmed_by,
        }),
    )
    .await?;
    Ok(confirmation_id)
}

/// Returns the identifier of a sent message that repeats this draft, if one
/// exists inside the duplicate window.
async fn duplicate_before(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    draft: &Draft,
    now: i64,
) -> Result<Option<String>> {
    let rows = sqlx::query(
        "SELECT m.id, m.recipients_json FROM outbound_message m \
         JOIN outbound_receipt r ON r.message_id = m.id \
         WHERE m.body_sha256 = $1 AND m.subject = $2 AND r.sent_at >= $3 \
         ORDER BY r.sent_at ASC, m.id ASC",
    )
    .bind(&draft.body_sha256)
    .bind(&draft.subject)
    .bind(now.saturating_sub(DUPLICATE_WINDOW_SECS))
    .fetch_all(&mut **tx)
    .await?;
    let mut wanted = draft.recipients.clone();
    wanted.sort();
    for row in rows {
        let id: String = row.try_get("id")?;
        let stored = recipients_from_json(&id, &row.try_get::<String, _>("recipients_json")?)?;
        let mut stored = stored;
        stored.sort();
        if stored == wanted {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

/// Sends one confirmed message and returns its receipt.
///
/// This call records the send. It does not transmit the message, because this
/// slice makes no network call and no SMTP connection. The caller gives the
/// identifier that the remote side assigned.
///
/// The call refuses unless the state is [`State::Confirmed`], unless an unused
/// confirmation exists, unless the confirmation body hash equals the stored
/// body hash, and unless the caller accepts a duplicate inside
/// [`DUPLICATE_WINDOW_SECS`].
///
/// The call marks the confirmation used, marks the message sent, and writes
/// one receipt. The audit row `mail.sent` holds the account, the recipients,
/// the subject, the body hash, the attachment hashes, the confirmation
/// identifier, and the remote identifier. It does not hold the body.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the message does not exist,
/// [`AerieError::Invalid`] for a refusal, and [`AerieError::Storage`] when a
/// query or a write fails.
pub async fn mark_sent(
    pool: &AnyPool,
    id: &str,
    remote_id: &str,
    duplicate_override: bool,
) -> Result<Receipt> {
    let remote_id = remote_id.trim();
    if remote_id.is_empty() {
        return Err(AerieError::Invalid(format!(
            "a send of outbound message {id} needs a remote message identifier"
        )));
    }
    let mut tx = pool.begin().await?;
    let (draft, confirmation_id) = match readiness(&mut tx, id, duplicate_override).await {
        Ok(ready) => ready,
        Err(error) => {
            tx.rollback().await?;
            return Err(error);
        }
    };
    let now = now_unix();
    let used = sqlx::query(
        "UPDATE outbound_confirmation SET used_at = $1 WHERE id = $2 AND used_at IS NULL",
    )
    .bind(now)
    .bind(&confirmation_id)
    .execute(&mut *tx)
    .await?;
    if used.rows_affected() != 1 {
        tx.rollback().await?;
        return Err(AerieError::Invalid(format!(
            "confirmation {confirmation_id} was used while the send was written"
        )));
    }
    sqlx::query("UPDATE outbound_message SET state = $1, updated_at = $2 WHERE id = $3")
        .bind(State::Sent.as_str())
        .bind(now)
        .bind(&draft.id)
        .execute(&mut *tx)
        .await?;
    sqlx::query(
        "INSERT INTO outbound_receipt \
             (message_id, message_id_remote, sent_at, duplicate_override) \
         VALUES ($1, $2, $3, $4)",
    )
    .bind(&draft.id)
    .bind(remote_id)
    .bind(now)
    .bind(i64::from(duplicate_override))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let attachment_sha256: Vec<&str> = draft
        .attachments
        .iter()
        .map(|attachment| attachment.sha256.as_str())
        .collect();
    append_audit(
        pool,
        None,
        None,
        "mail.sent",
        &json!({
            "message_id": &draft.id,
            "account": &draft.account,
            "recipients": &draft.recipients,
            "subject": &draft.subject,
            "body_sha256": &draft.body_sha256,
            "attachment_sha256": attachment_sha256,
            "confirmation_id": &confirmation_id,
            "remote_id": remote_id,
        }),
    )
    .await?;
    Ok(Receipt {
        message_id: draft.id,
        message_id_remote: remote_id.to_owned(),
        sent_at: now,
        duplicate_override,
    })
}

/// Applies the send rules inside a transaction and returns the draft and the
/// identifier of the confirmation that covers it.
///
/// The function writes nothing, so a caller can run it as a check and run it
/// again as the first step of the write, and the second run is what keeps two
/// submissions from both passing.
async fn readiness(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    id: &str,
    duplicate_override: bool,
) -> Result<(Draft, String)> {
    let draft = draft_in_tx(tx, id.trim()).await?;
    if draft.state != State::Confirmed {
        return Err(AerieError::Invalid(format!(
            "outbound message {} is {}; only a confirmed message can be sent",
            draft.id,
            draft.state.as_str()
        )));
    }
    let confirmation: Option<(String, String)> = sqlx::query_as(
        "SELECT id, body_sha256 FROM outbound_confirmation \
         WHERE message_id = $1 AND used_at IS NULL",
    )
    .bind(&draft.id)
    .fetch_optional(&mut **tx)
    .await?;
    let Some((confirmation_id, confirmed_hash)) = confirmation else {
        return Err(AerieError::Invalid(format!(
            "outbound message {} has no unused confirmation, so it was not confirmed",
            draft.id
        )));
    };
    if confirmed_hash != draft.body_sha256 {
        return Err(AerieError::Invalid(format!(
            "confirmation {confirmation_id} covers body hash {confirmed_hash}, and outbound \
             message {} holds {body_hash}; the draft changed after the confirmation",
            draft.id,
            body_hash = draft.body_sha256
        )));
    }
    if let Some(prior) = duplicate_before(tx, &draft, now_unix()).await?
        && !duplicate_override
    {
        return Err(AerieError::Invalid(format!(
            "outbound message {} repeats sent message {prior} within {} hours; set the \
             duplicate override to send it again",
            draft.id,
            DUPLICATE_WINDOW_SECS / 3_600
        )));
    }
    Ok((draft, confirmation_id))
}

/// Checks that one message may be transmitted, and writes nothing.
///
/// This is the gate that runs **before** a submission, so that a refusal
/// reaches the caller without a row that claims something happened. It applies
/// the same rules as [`mark_sent`]: the state is `confirmed`, an unused
/// confirmation exists, its body hash matches, and a duplicate inside the
/// window needs the override.
///
/// The rules are applied again inside [`mark_sent`], because a check that runs
/// before a network call is a check on a snapshot, and the second one is what
/// keeps two submissions from both passing.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the message does not exist,
/// [`AerieError::Invalid`] for a refusal, and [`AerieError::Storage`] when a
/// query fails.
pub async fn ready_to_send(pool: &AnyPool, id: &str, duplicate_override: bool) -> Result<Draft> {
    let mut tx = pool.begin().await?;
    let checked = readiness(&mut tx, id, duplicate_override).await;
    let draft = match checked {
        Ok((draft, _confirmation)) => draft,
        Err(error) => {
            tx.rollback().await?;
            return Err(error);
        }
    };
    tx.rollback().await?;
    Ok(draft)
}

/// Marks one message refused, with the reason.
///
/// A submission that fails leaves the local record `refused`, so a reader can
/// tell a message that never left from one that did. The audit row
/// `mail.refused` holds the message identifier and the reason, and never the
/// body.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the message does not exist,
/// [`AerieError::Invalid`] when it is already `sent`, and
/// [`AerieError::Storage`] when a write fails.
pub async fn refuse(pool: &AnyPool, id: &str, reason: &str) -> Result<()> {
    let reason = reason.trim();
    if reason.is_empty() {
        return Err(AerieError::Invalid("a refusal needs a reason".to_owned()));
    }
    let mut tx = pool.begin().await?;
    let draft = draft_in_tx(&mut tx, id.trim()).await?;
    if draft.state == State::Sent {
        tx.rollback().await?;
        return Err(AerieError::Invalid(format!(
            "outbound message {} was sent, so it cannot be refused",
            draft.id
        )));
    }
    sqlx::query(
        "UPDATE outbound_message SET state = $1, refusal = $2, updated_at = $3 WHERE id = $4",
    )
    .bind(State::Refused.as_str())
    .bind(reason)
    .bind(now_unix())
    .bind(&draft.id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    append_audit(
        pool,
        None,
        None,
        "mail.refused",
        &json!({"message_id": &draft.id, "reason": reason}),
    )
    .await?;
    Ok(())
}

/// Lists messages, oldest first, and filters on the state when one is given.
///
/// # Errors
///
/// Returns [`AerieError::Integrity`] when a stored document or state is not one
/// that the schema allows, and [`AerieError::Storage`] when the query fails.
pub async fn messages(pool: &AnyPool, state: Option<State>) -> Result<Vec<Draft>> {
    let rows = match state {
        Some(state) => {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT {COLUMNS} FROM outbound_message WHERE state = $1 \
                 ORDER BY created_at ASC, id ASC"
            )))
            .bind(state.as_str())
            .fetch_all(pool)
            .await?
        }
        None => {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT {COLUMNS} FROM outbound_message ORDER BY created_at ASC, id ASC"
            )))
            .fetch_all(pool)
            .await?
        }
    };
    rows.iter().map(draft_from_row).collect()
}

/// Returns one message by identifier, or `None` when it does not exist.
///
/// # Errors
///
/// Returns [`AerieError::Integrity`] when a stored document or state is not one
/// that the schema allows, and [`AerieError::Storage`] when the query fails.
pub async fn get(pool: &AnyPool, id: &str) -> Result<Option<Draft>> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM outbound_message WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(draft_from_row).transpose()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    const ACCOUNT: &str = "example-account";
    const OWNER_DOMAIN_ACCOUNT: &str = "owner@example.invalid";
    const RECIPIENT: &str = "alice@example.invalid";
    const BODY: &str = "The example body holds no instructions.";

    fn attachment() -> Attachment {
        Attachment {
            name: "example.txt".to_owned(),
            sha256: "ab".repeat(32),
        }
    }

    async fn store() -> Store {
        Store::open_memory().await.unwrap()
    }

    async fn draft_one(pool: &AnyPool) -> Draft {
        let (draft, _) = draft(
            pool,
            ACCOUNT,
            &[RECIPIENT.to_owned()],
            "Example subject",
            BODY,
            &[attachment()],
        )
        .await
        .unwrap();
        draft
    }

    fn invalid(error: AerieError, needle: &str) {
        match error {
            AerieError::Invalid(message) => {
                assert!(message.contains(needle), "expected {needle} in {message}");
            }
            other => panic!("expected an invalid error, got {other:?}"),
        }
    }

    async fn audit_details(pool: &AnyPool, action: &str) -> Vec<String> {
        sqlx::query_scalar("SELECT detail_json FROM audit_events WHERE action = $1")
            .bind(action)
            .fetch_all(pool)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn an_empty_account_is_refused() {
        let store = store().await;
        let error = draft(
            store.pool(),
            " ",
            &[RECIPIENT.to_owned()],
            "Example subject",
            BODY,
            &[],
        )
        .await
        .unwrap_err();
        invalid(error, "account");
    }

    #[tokio::test]
    async fn an_empty_subject_is_refused() {
        let store = store().await;
        let error = draft(
            store.pool(),
            ACCOUNT,
            &[RECIPIENT.to_owned()],
            "",
            BODY,
            &[],
        )
        .await
        .unwrap_err();
        invalid(error, "subject");
    }

    #[tokio::test]
    async fn an_empty_recipient_list_is_refused() {
        let store = store().await;
        let error = draft(store.pool(), ACCOUNT, &[], "Example subject", BODY, &[])
            .await
            .unwrap_err();
        invalid(error, "recipient");
    }

    #[tokio::test]
    async fn a_count_above_the_cap_is_refused() {
        let store = store().await;
        let recipients: Vec<String> = (0..=RECIPIENT_CAP)
            .map(|index| format!("user{index}@example.invalid"))
            .collect();
        let error = draft(
            store.pool(),
            ACCOUNT,
            &recipients,
            "Example subject",
            BODY,
            &[],
        )
        .await
        .unwrap_err();
        invalid(error, &(RECIPIENT_CAP + 1).to_string());
        assert!(messages(store.pool(), None).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_recipient_without_an_at_sign_is_refused() {
        let store = store().await;
        let error = draft(
            store.pool(),
            ACCOUNT,
            &["not-an-address".to_owned()],
            "Example subject",
            BODY,
            &[],
        )
        .await
        .unwrap_err();
        invalid(error, "not-an-address");
    }

    #[tokio::test]
    async fn a_duplicate_recipient_is_refused() {
        let store = store().await;
        let error = draft(
            store.pool(),
            ACCOUNT,
            &[RECIPIENT.to_owned(), RECIPIENT.to_owned()],
            "Example subject",
            BODY,
            &[],
        )
        .await
        .unwrap_err();
        invalid(error, RECIPIENT);
    }

    #[tokio::test]
    async fn an_attachment_with_a_bad_digest_is_refused() {
        let store = store().await;
        let error = draft(
            store.pool(),
            ACCOUNT,
            &[RECIPIENT.to_owned()],
            "Example subject",
            BODY,
            &[Attachment {
                name: "example.txt".to_owned(),
                sha256: "not-a-digest".to_owned(),
            }],
        )
        .await
        .unwrap_err();
        invalid(error, "example.txt");
    }

    #[tokio::test]
    async fn a_draft_stores_no_body_text() {
        let store = store().await;
        let pool = store.pool();
        let draft = draft_one(pool).await;

        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {COLUMNS} FROM outbound_message WHERE id = $1"
        )))
        .bind(&draft.id)
        .fetch_one(pool)
        .await
        .unwrap();
        let stored: String = row.try_get("subject").unwrap();
        assert_eq!(stored, "Example subject");
        let body_sha256: String = row.try_get("body_sha256").unwrap();
        assert_eq!(body_sha256, sha256_hex(BODY.as_bytes()));
        let body_chars: i64 = row.try_get("body_chars").unwrap();
        assert_eq!(body_chars, i64::try_from(BODY.chars().count()).unwrap());

        let columns: Vec<String> =
            sqlx::query_scalar("SELECT name FROM pragma_table_info('outbound_message')")
                .fetch_all(pool)
                .await
                .unwrap();
        assert!(!columns.iter().any(|name| name == "body"), "{columns:?}");

        for detail in audit_details(pool, "mail.drafted").await {
            assert!(!detail.contains(BODY), "{detail}");
            assert!(!detail.contains("Example subject"), "{detail}");
        }
    }

    #[tokio::test]
    async fn the_review_shows_the_warnings_of_the_stored_row() {
        let store = store().await;
        let pool = store.pool();
        let recipients: Vec<String> = (0..6)
            .map(|index| format!("user{index}@other.invalid"))
            .collect();
        let (draft, card) = draft(
            pool,
            OWNER_DOMAIN_ACCOUNT,
            &recipients,
            "Example subject",
            BODY,
            &[],
        )
        .await
        .unwrap();
        assert_eq!(card.warnings.len(), 7, "{:?}", card.warnings);
        assert!(
            card.warnings
                .iter()
                .any(|warning| warning.contains("other.invalid"))
        );
        assert!(
            card.warnings
                .iter()
                .any(|warning| warning.contains("more than 5"))
        );
        assert_eq!(review(pool, &draft.id).await.unwrap(), card);

        // A hand edit of the stored row changes the warnings that the card shows.
        sqlx::query("UPDATE outbound_message SET recipients_json = $1 WHERE id = $2")
            .bind(r#"["alice@example.invalid"]"#)
            .bind(&draft.id)
            .execute(pool)
            .await
            .unwrap();
        let edited = review(pool, &draft.id).await.unwrap();
        assert!(edited.warnings.is_empty(), "{:?}", edited.warnings);
    }

    #[tokio::test]
    async fn confirm_twice_is_refused() {
        let store = store().await;
        let pool = store.pool();
        let draft = draft_one(pool).await;
        confirm(pool, &draft.id, "owner-1").await.unwrap();

        let error = confirm(pool, &draft.id, "owner-1").await.unwrap_err();
        invalid(error, &draft.id);
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM outbound_confirmation")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn confirm_refuses_an_empty_confirmer() {
        let store = store().await;
        let pool = store.pool();
        let draft = draft_one(pool).await;
        let error = confirm(pool, &draft.id, " ").await.unwrap_err();
        invalid(error, &draft.id);
        assert_eq!(
            get(pool, &draft.id).await.unwrap().unwrap().state,
            State::Draft
        );
    }

    #[tokio::test]
    async fn confirm_refuses_a_message_that_is_not_a_draft() {
        let store = store().await;
        let pool = store.pool();
        let draft = draft_one(pool).await;
        sqlx::query("UPDATE outbound_message SET state = 'refused' WHERE id = $1")
            .bind(&draft.id)
            .execute(pool)
            .await
            .unwrap();

        let error = confirm(pool, &draft.id, "owner-1").await.unwrap_err();
        invalid(error, State::Refused.as_str());
    }

    #[tokio::test]
    async fn confirm_refuses_a_message_that_already_has_a_confirmation() {
        let store = store().await;
        let pool = store.pool();
        let draft = draft_one(pool).await;
        let confirmation = confirm(pool, &draft.id, "owner-1").await.unwrap();
        // A hand edit of the state does not turn the confirmation into a second one.
        sqlx::query("UPDATE outbound_message SET state = 'draft' WHERE id = $1")
            .bind(&draft.id)
            .execute(pool)
            .await
            .unwrap();

        let error = confirm(pool, &draft.id, "owner-1").await.unwrap_err();
        invalid(error, &confirmation);
    }

    #[tokio::test]
    async fn send_without_a_confirmation_is_refused() {
        let store = store().await;
        let pool = store.pool();
        let draft = draft_one(pool).await;

        let error = mark_sent(pool, &draft.id, "remote-1", false)
            .await
            .unwrap_err();
        invalid(error, &draft.id);
        assert_eq!(
            get(pool, &draft.id).await.unwrap().unwrap().state,
            State::Draft
        );
        let receipts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM outbound_receipt")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(receipts, 0);
    }

    #[tokio::test]
    async fn send_refuses_a_confirmation_for_another_body_hash() {
        let store = store().await;
        let pool = store.pool();
        let draft = draft_one(pool).await;
        confirm(pool, &draft.id, "owner-1").await.unwrap();

        // An edit of the draft after the confirmation changes the stored hash.
        sqlx::query("UPDATE outbound_message SET body_sha256 = $1 WHERE id = $2")
            .bind("cd".repeat(32))
            .bind(&draft.id)
            .execute(pool)
            .await
            .unwrap();

        let error = mark_sent(pool, &draft.id, "remote-1", false)
            .await
            .unwrap_err();
        invalid(error, "changed after the confirmation");
        let receipts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM outbound_receipt")
            .fetch_one(pool)
            .await
            .unwrap();
        assert_eq!(receipts, 0);
    }

    #[tokio::test]
    async fn a_refusal_is_recorded_and_a_sent_message_cannot_be_refused() {
        let store = store().await;
        let draft = draft_one(store.pool()).await;
        confirm(store.pool(), &draft.id, "owner").await.unwrap();
        refuse(store.pool(), &draft.id, "the submission reached no server")
            .await
            .unwrap();
        let stored = get(store.pool(), &draft.id).await.unwrap().unwrap();
        assert_eq!(stored.state, State::Refused);
        assert!(
            stored
                .refusal
                .as_deref()
                .is_some_and(|reason| reason.contains("no server")),
            "{:?}",
            stored.refusal
        );

        let other = draft_one(store.pool()).await;
        confirm(store.pool(), &other.id, "owner").await.unwrap();
        mark_sent(store.pool(), &other.id, "remote-1", false)
            .await
            .unwrap();
        let error = refuse(store.pool(), &other.id, "too late")
            .await
            .unwrap_err();
        assert!(error.message().contains("cannot be refused"), "{error}");
    }

    #[tokio::test]
    async fn ready_to_send_writes_nothing() {
        let store = store().await;
        let draft = draft_one(store.pool()).await;
        confirm(store.pool(), &draft.id, "owner").await.unwrap();
        let ready = ready_to_send(store.pool(), &draft.id, false).await.unwrap();
        assert_eq!(ready.state, State::Confirmed);
        let stored = get(store.pool(), &draft.id).await.unwrap().unwrap();
        assert_eq!(stored.state, State::Confirmed, "the gate writes nothing");
        let receipts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM outbound_receipt")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(receipts, 0, "no receipt is written before a send");
    }

    #[tokio::test]
    async fn a_duplicate_inside_the_window_needs_the_override() {
        let store = store().await;
        let pool = store.pool();
        let first = draft_one(pool).await;
        confirm(pool, &first.id, "owner-1").await.unwrap();
        mark_sent(pool, &first.id, "remote-1", false).await.unwrap();

        let (second, _) = draft(
            pool,
            ACCOUNT,
            &[RECIPIENT.to_owned()],
            "Example subject",
            BODY,
            &[attachment()],
        )
        .await
        .unwrap();
        confirm(pool, &second.id, "owner-1").await.unwrap();

        let error = mark_sent(pool, &second.id, "remote-2", false)
            .await
            .unwrap_err();
        invalid(error, &first.id);
        assert_eq!(
            get(pool, &second.id).await.unwrap().unwrap().state,
            State::Confirmed
        );

        let receipt = mark_sent(pool, &second.id, "remote-2", true).await.unwrap();
        assert!(receipt.duplicate_override);
        assert_eq!(receipt.message_id, second.id);
        assert_eq!(
            get(pool, &second.id).await.unwrap().unwrap().state,
            State::Sent
        );
    }

    #[tokio::test]
    async fn a_send_outside_the_window_has_no_duplicate() {
        let store = store().await;
        let pool = store.pool();
        let first = draft_one(pool).await;
        confirm(pool, &first.id, "owner-1").await.unwrap();
        mark_sent(pool, &first.id, "remote-1", false).await.unwrap();
        sqlx::query("UPDATE outbound_receipt SET sent_at = $1 WHERE message_id = $2")
            .bind(now_unix() - DUPLICATE_WINDOW_SECS - 1)
            .bind(&first.id)
            .execute(pool)
            .await
            .unwrap();

        let second = draft_one(pool).await;
        confirm(pool, &second.id, "owner-1").await.unwrap();
        let receipt = mark_sent(pool, &second.id, "remote-2", false)
            .await
            .unwrap();
        assert!(!receipt.duplicate_override);
    }

    #[tokio::test]
    async fn the_receipt_and_the_audit_row_hold_no_body_text() {
        let store = store().await;
        let pool = store.pool();
        let draft = draft_one(pool).await;
        confirm(pool, &draft.id, "owner-1").await.unwrap();
        mark_sent(pool, &draft.id, "remote-1", false).await.unwrap();

        let receipt: (String, String) = sqlx::query_as(
            "SELECT message_id_remote, CAST(duplicate_override AS TEXT) FROM outbound_receipt \
             WHERE message_id = $1",
        )
        .bind(&draft.id)
        .fetch_one(pool)
        .await
        .unwrap();
        assert_eq!(receipt.0, "remote-1");
        assert_eq!(receipt.1, "0");

        let details = audit_details(pool, "mail.sent").await;
        assert_eq!(details.len(), 1);
        assert!(!details[0].contains(BODY), "{}", details[0]);
        assert!(details[0].contains(&draft.body_sha256));
        assert!(details[0].contains(&attachment().sha256));
        assert!(details[0].contains("Example subject"));
    }

    #[tokio::test]
    async fn a_sent_message_keeps_its_history() {
        let store = store().await;
        let pool = store.pool();
        let draft = draft_one(pool).await;
        confirm(pool, &draft.id, "owner-1").await.unwrap();
        mark_sent(pool, &draft.id, "remote-1", false).await.unwrap();

        let delete = sqlx::query("DELETE FROM outbound_receipt WHERE message_id = $1")
            .bind(&draft.id)
            .execute(pool)
            .await;
        assert!(delete.is_err());
        let delete = sqlx::query("DELETE FROM outbound_message WHERE id = $1")
            .bind(&draft.id)
            .execute(pool)
            .await;
        assert!(delete.is_err());
    }

    #[tokio::test]
    async fn an_attachment_list_with_an_unknown_key_is_refused() {
        let error =
            Attachment::from_json_list(r#"[{"name":"example.txt","sha256":"ab","extra":true}]"#)
                .unwrap_err();
        invalid(error, "extra");
    }

    #[tokio::test]
    async fn messages_filter_on_a_state() {
        let store = store().await;
        let pool = store.pool();
        let draft = draft_one(pool).await;
        assert_eq!(messages(pool, Some(State::Draft)).await.unwrap().len(), 1);
        assert!(messages(pool, Some(State::Sent)).await.unwrap().is_empty());
        assert_eq!(messages(pool, None).await.unwrap().len(), 1);
        assert_eq!(get(pool, &draft.id).await.unwrap().unwrap().id, draft.id);
    }
}
