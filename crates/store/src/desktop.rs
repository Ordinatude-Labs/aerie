//! Desktop sessions: one at a time on a machine, watched or driven.
//!
//! A desktop is a container that stays up and is observed by a person, which is
//! why it has a table of its own instead of borrowing the job rows. The two facts
//! this table exists to answer are who was watching and whether they could also
//! type: a session that was watched and a session that was driven are different
//! events, and the difference is not visible anywhere else.

use aerie_core::{AerieError, Result};
use sqlx::{AnyPool, Row};

/// One desktop session.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Session {
    /// The identifier.
    pub id: String,
    /// The machine it runs on.
    pub machine_id: String,
    /// The image it runs in.
    pub image: String,
    /// The display it owns, as `:N`.
    pub display: String,
    /// The account watching.
    pub viewer: String,
    /// True when the viewer may also drive it.
    pub input: bool,
    /// When it started.
    pub started_at: i64,
    /// When it ended, or `None` while it is live.
    pub ended_at: Option<i64>,
    /// Why it ended. Empty while it is live.
    pub ended_reason: String,
}

fn from_row(row: &sqlx::any::AnyRow) -> Result<Session> {
    Ok(Session {
        id: row.try_get("id")?,
        machine_id: row.try_get("machine_id")?,
        image: row.try_get("image")?,
        display: row.try_get("display")?,
        viewer: row.try_get("viewer")?,
        input: crate::pool::read_flag(row, "input")?,
        started_at: row.try_get("started_at")?,
        ended_at: row.try_get("ended_at")?,
        ended_reason: row.try_get("ended_reason")?,
    })
}

/// Opens a session, or refuses because one is already live on that machine.
///
/// The refusal is an [`AerieError::Busy`] that names the live session, because
/// the caller's next question is always "which one?".
///
/// # Errors
///
/// Returns [`AerieError::Busy`] when a session is live on the machine, and
/// [`AerieError::Storage`] when the insert fails.
pub async fn open(
    pool: &AnyPool,
    machine_id: &str,
    image: &str,
    display: &str,
    viewer: &str,
    input: bool,
) -> Result<Session> {
    if let Some(live) = live(pool, machine_id).await? {
        return Err(AerieError::Busy(format!(
            "a desktop is already open on {machine_id}: {} watched by {}",
            live.id, live.viewer
        )));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let result = sqlx::query(
        "INSERT INTO desktop_sessions \
         (id, machine_id, image, display, viewer, input, started_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(&id)
    .bind(machine_id)
    .bind(image)
    .bind(display)
    .bind(viewer)
    .bind(i64::from(input))
    .bind(aerie_core::now_unix())
    .execute(pool)
    .await;
    match result {
        Ok(_) => {}
        // Two callers can pass the check and race the insert; the index is what
        // makes "one at a time" true, so its violation is the same refusal.
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
            return Err(AerieError::Busy(format!(
                "a desktop is already open on {machine_id}"
            )));
        }
        Err(error) => return Err(error.into()),
    }
    get(pool, &id)
        .await?
        .ok_or_else(|| AerieError::Storage("the session vanished after its insert".to_owned()))
}

/// Returns one session by identifier.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn get(pool: &AnyPool, id: &str) -> Result<Option<Session>> {
    let row = sqlx::query(
        "SELECT id, machine_id, image, display, viewer, input, started_at, ended_at, \
         ended_reason FROM desktop_sessions WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(from_row).transpose()
}

/// Returns the live session on a machine, if there is one.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn live(pool: &AnyPool, machine_id: &str) -> Result<Option<Session>> {
    let row = sqlx::query(
        "SELECT id, machine_id, image, display, viewer, input, started_at, ended_at, \
         ended_reason FROM desktop_sessions \
         WHERE machine_id = $1 AND ended_at IS NULL",
    )
    .bind(machine_id)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(from_row).transpose()
}

/// Returns every live session, newest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn live_all(pool: &AnyPool) -> Result<Vec<Session>> {
    let rows = sqlx::query(
        "SELECT id, machine_id, image, display, viewer, input, started_at, ended_at, \
         ended_reason FROM desktop_sessions WHERE ended_at IS NULL \
         ORDER BY started_at DESC, id DESC",
    )
    .fetch_all(pool)
    .await?;
    rows.iter().map(from_row).collect()
}

/// Ends a session.
///
/// A session that is already ended keeps its first reason: the record of why a
/// desktop closed is worth more than the second caller's opinion.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no session has that identifier.
pub async fn close(pool: &AnyPool, id: &str, reason: &str) -> Result<Session> {
    sqlx::query(
        "UPDATE desktop_sessions SET ended_at = $2, ended_reason = $3 \
         WHERE id = $1 AND ended_at IS NULL",
    )
    .bind(id)
    .bind(aerie_core::now_unix())
    .bind(reason)
    .execute(pool)
    .await?;
    get(pool, id)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("a desktop session {id}")))
}

/// Reports what the machine started for a live session.
///
/// A session is recorded before the machine starts it, because the ticket that
/// opens the stream needs an identifier. The image and the display are the
/// machine's facts, though: the caller does not know which display the machine
/// claimed, and an image the hub guessed is an audit row that answers nothing.
/// So the record starts empty and this call fills it in from `desktop.opened`.
///
/// A session that is already ended is refused. The record of a session is the
/// audit row for it, and a fact that arrives after the end would be a change to
/// a record that is supposed to be history.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no live session has that identifier,
/// and [`AerieError::Storage`] when the update fails.
pub async fn adopt(pool: &AnyPool, id: &str, image: &str, display: &str) -> Result<Session> {
    let updated = sqlx::query(
        "UPDATE desktop_sessions SET image = $2, display = $3 \
         WHERE id = $1 AND ended_at IS NULL",
    )
    .bind(id)
    .bind(image)
    .bind(display)
    .execute(pool)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(AerieError::NotFound(format!("a live desktop session {id}")));
    }
    get(pool, id)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("a desktop session {id}")))
}

/// Ends a live session and reports whether this call ended it.
///
/// [`close`] always returns the row, so a caller cannot tell its own close from
/// one that happened first. A caller that writes an audit row for the end needs
/// that difference: two paths end a stream — the viewer leaving and the machine
/// reporting its own end — and a history with two rows for one session is a
/// history that says two sessions ended.
///
/// The first reason wins, exactly as in [`close`].
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the update fails.
pub async fn finish(pool: &AnyPool, id: &str, reason: &str) -> Result<Option<Session>> {
    let updated = sqlx::query(
        "UPDATE desktop_sessions SET ended_at = $2, ended_reason = $3 \
         WHERE id = $1 AND ended_at IS NULL",
    )
    .bind(id)
    .bind(aerie_core::now_unix())
    .bind(reason)
    .execute(pool)
    .await?;
    if updated.rows_affected() != 1 {
        return Ok(None);
    }
    get(pool, id).await
}

/// Returns the most recent sessions, newest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn recent(pool: &AnyPool, limit: i64) -> Result<Vec<Session>> {
    let clamp = if limit <= 0 { 20 } else { limit.min(200) };
    let rows = sqlx::query(
        "SELECT id, machine_id, image, display, viewer, input, started_at, ended_at, \
         ended_reason FROM desktop_sessions ORDER BY started_at DESC, id DESC LIMIT $1",
    )
    .bind(clamp)
    .fetch_all(pool)
    .await?;
    rows.iter().map(from_row).collect()
}

/// The largest clipboard payload either direction carries.
///
/// A clipboard is text a person copied; anything larger is a file, and a file has
/// its own path with its own caps. The limit is enforced by the caller and
/// re-checked here, because a limit that only one layer knows is a limit that
/// gets forgotten.
pub const CLIPBOARD_MAX: usize = 64 * 1024;

/// Which way data crossed the boundary.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    /// From the person into the session.
    In,
    /// From the session out to the person.
    Out,
}

impl Direction {
    /// Returns the stored name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::In => "in",
            Self::Out => "out",
        }
    }
}

/// What kind of thing crossed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    /// Text on the clipboard.
    Clipboard,
    /// A file.
    File,
}

impl Kind {
    /// Returns the stored name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Clipboard => "clipboard",
            Self::File => "file",
        }
    }
}

/// One transfer, as the record shows it. It never holds the bytes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Transfer {
    /// The identifier.
    pub id: String,
    /// The session it belongs to.
    pub session_id: String,
    /// Clipboard or file.
    pub kind: String,
    /// Which way.
    pub direction: String,
    /// The file name, empty for a clipboard.
    pub name: String,
    /// How many bytes.
    pub bytes: i64,
    /// The SHA-256 of the bytes.
    pub sha256: String,
    /// The shape that made this look like a secret, or empty.
    ///
    /// A paste that looks like a credential is **not** refused: a person pasting a
    /// password into a desktop is what a clipboard is for, and the refusal that
    /// protects the local path would make the feature useless in the one place it
    /// is most needed. The reason is recorded instead, so the paste is visible
    /// afterwards.
    pub sensitive_reason: String,
    /// When it happened.
    pub at: i64,
}

/// Records one transfer on a live session.
///
/// A transfer is refused when the session is closed: a paste into a desktop that
/// has ended names a session nobody is watching, and the record would be a claim
/// about a surface that no longer exists. The bytes are never stored; the hash is.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a clipboard payload over [`CLIPBOARD_MAX`]
/// or a file with no name, [`AerieError::NotFound`] when the session is not live,
/// and [`AerieError::Storage`] when the insert fails.
pub async fn record_transfer(
    pool: &AnyPool,
    session_id: &str,
    kind: Kind,
    direction: Direction,
    name: &str,
    bytes: &[u8],
    sensitive_reason: Option<&str>,
) -> Result<Transfer> {
    if kind == Kind::Clipboard && bytes.len() > CLIPBOARD_MAX {
        return Err(AerieError::Invalid(format!(
            "a clipboard transfer of {} bytes is over the {CLIPBOARD_MAX} limit",
            bytes.len()
        )));
    }
    if kind == Kind::File && name.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a file transfer needs the name it was sent as".to_owned(),
        ));
    }
    let session = get(pool, session_id)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("a desktop session {session_id}")))?;
    if session.ended_at.is_some() {
        return Err(AerieError::NotFound(format!(
            "a live desktop session {session_id}"
        )));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let sha256 = aerie_core::hash::sha256_hex(bytes);
    let reason = sensitive_reason.unwrap_or_default();
    sqlx::query(
        "INSERT INTO desktop_transfers \
         (id, session_id, kind, direction, name, bytes, sha256, at, sensitive_reason) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(&id)
    .bind(session_id)
    .bind(kind.as_str())
    .bind(direction.as_str())
    .bind(name)
    .bind(i64::try_from(bytes.len()).unwrap_or(i64::MAX))
    .bind(&sha256)
    .bind(aerie_core::now_unix())
    .bind(reason)
    .execute(pool)
    .await?;
    Ok(Transfer {
        id,
        session_id: session_id.to_owned(),
        kind: kind.as_str().to_owned(),
        direction: direction.as_str().to_owned(),
        name: name.to_owned(),
        bytes: i64::try_from(bytes.len()).unwrap_or(i64::MAX),
        sha256,
        sensitive_reason: reason.to_owned(),
        at: aerie_core::now_unix(),
    })
}

/// Returns the transfers of one session, in the order they happened.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn transfers(pool: &AnyPool, session_id: &str) -> Result<Vec<Transfer>> {
    let rows = sqlx::query(
        "SELECT id, session_id, kind, direction, name, bytes, sha256, at, \
         sensitive_reason FROM desktop_transfers \
         WHERE session_id = $1 ORDER BY at ASC, id ASC",
    )
    .bind(session_id)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(Transfer {
            id: row.try_get("id")?,
            session_id: row.try_get("session_id")?,
            kind: row.try_get("kind")?,
            direction: row.try_get("direction")?,
            name: row.try_get("name")?,
            bytes: row.try_get("bytes")?,
            sha256: row.try_get("sha256")?,
            sensitive_reason: row.try_get("sensitive_reason")?,
            at: row.try_get("at")?,
        });
    }
    Ok(out)
}

/// The lifetime of a ticket when the caller does not name one.
///
/// Two minutes is long enough to open a WebSocket and short enough that a
/// stolen ticket is worth little.
pub const TICKET_LIFETIME_SECS: i64 = 120;

/// The longest lifetime a ticket may be given.
///
/// A ticket is a bearer credential for a live surface, so a long-lived one is a
/// permanent key by another name. The limit is a refusal, not a clamp, because
/// a caller that asks for an hour has a different design in mind.
pub const TICKET_MAX_LIFETIME_SECS: i64 = 900;

/// A ticket that the hub issues once and stores only as a hash.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IssuedTicket {
    /// The row identifier.
    pub id: String,
    /// The plaintext token. The hub shows it once and keeps no copy.
    pub token: String,
    /// When the ticket stops working, in Unix seconds.
    pub expires_at: i64,
}

/// Issues one ticket for a session and an account.
///
/// The token is generated and hashed by [`crate::api_keys`], so a ticket and an
/// API key use one scheme. The token is returned to the caller and never stored:
/// the row keeps its SHA-256 only. A ticket is bound to one session and one
/// account, and to nothing else.
///
/// A lifetime of zero or less uses [`TICKET_LIFETIME_SECS`]. A lifetime over
/// [`TICKET_MAX_LIFETIME_SECS`] is refused.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a lifetime over the limit,
/// [`AerieError::NotFound`] when the session does not exist or has ended, and
/// [`AerieError::Storage`] when the insert fails.
pub async fn issue_ticket(
    pool: &AnyPool,
    session_id: &str,
    account: &str,
    lifetime_secs: i64,
) -> Result<IssuedTicket> {
    if lifetime_secs > TICKET_MAX_LIFETIME_SECS {
        return Err(AerieError::Invalid(format!(
            "a desktop ticket may live at most {TICKET_MAX_LIFETIME_SECS} seconds"
        )));
    }
    let lifetime = if lifetime_secs <= 0 {
        TICKET_LIFETIME_SECS
    } else {
        lifetime_secs
    };
    let session = get(pool, session_id)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("a desktop session {session_id}")))?;
    if session.ended_at.is_some() {
        return Err(AerieError::NotFound(format!(
            "a live desktop session {session_id}"
        )));
    }
    let token = crate::api_keys::random_token();
    let id = uuid::Uuid::new_v4().to_string();
    let expires_at = aerie_core::now_unix().saturating_add(lifetime);
    sqlx::query(
        "INSERT INTO desktop_tickets (id, session_id, account, token_hash, expires_at) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(&id)
    .bind(session_id)
    .bind(account)
    .bind(crate::api_keys::hash_token(&token))
    .bind(expires_at)
    .execute(pool)
    .await?;
    Ok(IssuedTicket {
        id,
        token,
        expires_at,
    })
}

/// Consumes one ticket, or refuses it.
///
/// A ticket is accepted exactly once and only for the session it was issued for.
/// A token that does not verify, a session that does not match, an expired
/// ticket, and a ticket that was already used all return the same refusal, so a
/// caller cannot learn which one it hit.
///
/// The consumption is one conditional `UPDATE`, and `rows_affected() == 1` is the
/// success test, so two callers cannot both spend one ticket.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the ticket is not accepted, and
/// [`AerieError::Storage`] when the update fails.
pub async fn consume_ticket(pool: &AnyPool, token: &str, session_id: &str) -> Result<()> {
    let now = aerie_core::now_unix();
    let used = sqlx::query(
        "UPDATE desktop_tickets SET used_at = $1 \
         WHERE token_hash = $2 AND session_id = $3 AND used_at IS NULL AND expires_at > $4",
    )
    .bind(now)
    .bind(crate::api_keys::hash_token(token))
    .bind(session_id)
    .bind(now)
    .execute(pool)
    .await?;
    if used.rows_affected() != 1 {
        return Err(AerieError::PolicyDenied(
            "the desktop ticket is not valid for this session".to_owned(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    async fn store() -> Store {
        let store = Store::open_memory().await.unwrap();
        crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        store
    }

    #[tokio::test]
    async fn a_machine_has_one_desktop_at_a_time() {
        let store = store().await;
        let first = open(store.pool(), "m1", "debian-xfce", ":99", "owner", false)
            .await
            .unwrap();
        assert!(
            !first.input,
            "a session is view-only unless it says otherwise"
        );
        let refused = open(store.pool(), "m1", "debian-xfce", ":100", "jesse", true)
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("already open"), "{refused}");
        // Another machine is a different desktop.
        let other = open(store.pool(), "m2", "debian-xfce", ":99", "owner", false)
            .await
            .unwrap();
        assert_ne!(other.id, first.id);
        store.close().await;
    }

    #[tokio::test]
    async fn closing_frees_the_machine_and_keeps_the_first_reason() {
        let store = store().await;
        let session = open(store.pool(), "m1", "debian-xfce", ":99", "owner", true)
            .await
            .unwrap();
        assert!(
            session.input,
            "input is recorded because it is the question"
        );
        let closed = close(store.pool(), &session.id, "viewer left")
            .await
            .unwrap();
        assert!(closed.ended_at.is_some());
        assert_eq!(closed.ended_reason, "viewer left");
        let again = close(store.pool(), &session.id, "hub stopped")
            .await
            .unwrap();
        assert_eq!(
            again.ended_reason, "viewer left",
            "a session keeps the reason it ended for"
        );
        assert!(live(store.pool(), "m1").await.unwrap().is_none());
        open(store.pool(), "m1", "debian-xfce", ":99", "jesse", false)
            .await
            .expect("a closed session does not hold the machine");
        store.close().await;
    }

    #[tokio::test]
    async fn a_paste_is_recorded_with_its_hash_and_not_its_bytes() {
        let store = store().await;
        let session = open(store.pool(), "m1", "img", ":99", "owner", true)
            .await
            .unwrap();
        let record = record_transfer(
            store.pool(),
            &session.id,
            Kind::Clipboard,
            Direction::In,
            "",
            b"a pasted line",
            None,
        )
        .await
        .unwrap();
        assert_eq!(record.bytes, 13);
        assert!(record.sensitive_reason.is_empty());
        assert_eq!(
            record.sha256,
            aerie_core::hash::sha256_hex(b"a pasted line")
        );
        let rows = transfers(store.pool(), &session.id).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].direction, "in");
        store.close().await;
    }

    #[tokio::test]
    async fn a_clipboard_over_the_cap_and_a_nameless_file_are_refused() {
        let store = store().await;
        let session = open(store.pool(), "m1", "img", ":99", "owner", true)
            .await
            .unwrap();
        let big = vec![b'a'; CLIPBOARD_MAX + 1];
        let refused = record_transfer(
            store.pool(),
            &session.id,
            Kind::Clipboard,
            Direction::Out,
            "",
            &big,
            None,
        )
        .await
        .unwrap_err();
        assert!(refused.to_string().contains("over the"), "{refused}");
        let nameless = record_transfer(
            store.pool(),
            &session.id,
            Kind::File,
            Direction::In,
            "  ",
            b"x",
            None,
        )
        .await
        .unwrap_err();
        assert!(
            nameless.to_string().contains("needs the name"),
            "{nameless}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_paste_that_looks_like_a_secret_is_recorded_and_not_refused() {
        // The local clipboard refuses a secret shape. A desktop paste is the case
        // where refusing would defeat the feature, so the shape is recorded and
        // the paste happens.
        let store = store().await;
        let session = open(store.pool(), "m1", "img", ":99", "owner", true)
            .await
            .unwrap();
        let record = record_transfer(
            store.pool(),
            &session.id,
            Kind::Clipboard,
            Direction::In,
            "",
            b"AKIAIOSFODNN7EXAMPLE",
            Some("an AWS access key identifier"),
        )
        .await
        .expect("a paste of a secret is allowed");
        assert_eq!(record.sensitive_reason, "an AWS access key identifier");
        let rows = transfers(store.pool(), &session.id).await.unwrap();
        assert_eq!(
            rows[0].sensitive_reason, "an AWS access key identifier",
            "the record says what the paste looked like"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_transfer_into_a_closed_session_is_refused() {
        let store = store().await;
        let session = open(store.pool(), "m1", "img", ":99", "owner", true)
            .await
            .unwrap();
        close(store.pool(), &session.id, "done").await.unwrap();
        let refused = record_transfer(
            store.pool(),
            &session.id,
            Kind::File,
            Direction::In,
            "notes.txt",
            b"x",
            None,
        )
        .await
        .unwrap_err();
        assert!(
            refused.to_string().contains("live desktop session"),
            "{refused}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_live_session_adopts_the_image_and_display_the_machine_reports() {
        // The row is written before the machine starts, so the caller's guess is
        // all it can hold. The machine's report replaces it, and the record is
        // then the one an operator can act on.
        let store = store().await;
        let session = open(store.pool(), "m1", "", "", "owner", false)
            .await
            .unwrap();
        assert_eq!(session.image, "", "the caller names no image");
        let adopted = adopt(store.pool(), &session.id, "registry/xfce:1", ":101")
            .await
            .unwrap();
        assert_eq!(adopted.image, "registry/xfce:1");
        assert_eq!(adopted.display, ":101");
        assert_eq!(
            get(store.pool(), &session.id)
                .await
                .unwrap()
                .unwrap()
                .display,
            ":101",
            "the record holds the machine's display, not the caller's"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_closed_session_adopts_nothing() {
        let store = store().await;
        let session = open(store.pool(), "m1", "", "", "owner", false)
            .await
            .unwrap();
        close(store.pool(), &session.id, "viewer left")
            .await
            .unwrap();
        let refused = adopt(store.pool(), &session.id, "registry/xfce:1", ":101")
            .await
            .expect_err("a closed session is history");
        assert_eq!(refused.code(), "not_found");
        assert_eq!(
            get(store.pool(), &session.id)
                .await
                .unwrap()
                .unwrap()
                .ended_reason,
            "viewer left"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn only_the_first_finish_reports_that_it_ended_the_session() {
        // Two paths end a stream. Only the one that wrote the end may write the
        // audit row, or one session appears as two in the history.
        let store = store().await;
        let session = open(store.pool(), "m1", "img", ":99", "owner", false)
            .await
            .unwrap();
        let first = finish(store.pool(), &session.id, "the viewer left")
            .await
            .unwrap();
        let first = first.expect("the first finish ends the session");
        assert_eq!(first.ended_reason, "the viewer left");
        let second = finish(store.pool(), &session.id, "the machine ended it")
            .await
            .unwrap();
        assert!(second.is_none(), "the second finish changes nothing");
        assert_eq!(
            get(store.pool(), &session.id)
                .await
                .unwrap()
                .unwrap()
                .ended_reason,
            "the viewer left",
            "the first reason is kept"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn the_recent_list_is_newest_first() {
        let store = store().await;
        let first = open(store.pool(), "m1", "img", ":99", "owner", false)
            .await
            .unwrap();
        close(store.pool(), &first.id, "done").await.unwrap();
        let second = open(store.pool(), "m2", "img", ":99", "owner", false)
            .await
            .unwrap();
        let rows = recent(store.pool(), 10).await.unwrap();
        assert_eq!(rows.len(), 2);
        // The contract is "started_at then id, both descending", and the test asserts that
        // rather than insertion order, which no column records. It must sort by the
        // `started_at` the rows actually carry: two sessions opened either side of a second
        // boundary do not tie at all, and an expectation that assumed they did was a coin
        // flip decided by where the clock happened to be.
        let mut expected = [first.clone(), second.clone()];
        expected.sort_by(|a, b| (b.started_at, &b.id).cmp(&(a.started_at, &a.id)));
        let got: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
        let want: Vec<String> = expected.iter().map(|row| row.id.clone()).collect();
        assert_eq!(got, want);
        store.close().await;
    }

    #[tokio::test]
    async fn the_live_list_holds_each_live_session_and_no_closed_one() {
        let store = store().await;
        let first = open(store.pool(), "m1", "img", ":99", "owner", false)
            .await
            .unwrap();
        let second = open(store.pool(), "m2", "img", ":99", "owner", false)
            .await
            .unwrap();
        let closed = open(store.pool(), "m3", "img", ":99", "owner", false)
            .await
            .unwrap();
        close(store.pool(), &closed.id, "done").await.unwrap();
        let rows = live_all(store.pool()).await.unwrap();
        let ids: Vec<String> = rows.iter().map(|row| row.id.clone()).collect();
        assert_eq!(rows.len(), 2);
        assert!(ids.contains(&first.id));
        assert!(ids.contains(&second.id));
        assert!(!ids.contains(&closed.id));
        store.close().await;
    }

    #[tokio::test]
    async fn a_ticket_verifies_once_and_a_second_consume_is_refused() {
        let store = store().await;
        let session = open(store.pool(), "m1", "img", ":99", "owner", true)
            .await
            .unwrap();
        let ticket = issue_ticket(store.pool(), &session.id, "owner", 0)
            .await
            .unwrap();
        assert_eq!(
            ticket.expires_at,
            aerie_core::now_unix() + TICKET_LIFETIME_SECS,
            "a zero lifetime means the default"
        );
        consume_ticket(store.pool(), &ticket.token, &session.id)
            .await
            .expect("the first consume is accepted");
        let refused = consume_ticket(store.pool(), &ticket.token, &session.id)
            .await
            .expect_err("a used ticket is refused");
        assert_eq!(refused.code(), "policy_denied");
        store.close().await;
    }

    #[tokio::test]
    async fn a_ticket_for_one_session_is_refused_for_another() {
        let store = store().await;
        let first = open(store.pool(), "m1", "img", ":99", "owner", true)
            .await
            .unwrap();
        let second = open(store.pool(), "m2", "img", ":99", "owner", true)
            .await
            .unwrap();
        let ticket = issue_ticket(store.pool(), &first.id, "owner", 0)
            .await
            .unwrap();
        let refused = consume_ticket(store.pool(), &ticket.token, &second.id)
            .await
            .expect_err("a ticket does not open another session");
        assert_eq!(refused.code(), "policy_denied");
        consume_ticket(store.pool(), &ticket.token, &first.id)
            .await
            .expect("the ticket still works for its own session");
        store.close().await;
    }

    #[tokio::test]
    async fn an_expired_ticket_is_refused() {
        let store = store().await;
        let session = open(store.pool(), "m1", "img", ":99", "owner", true)
            .await
            .unwrap();
        let ticket = issue_ticket(store.pool(), &session.id, "owner", 1)
            .await
            .unwrap();
        // Move the expiry into the past rather than sleeping past it.
        sqlx::query("UPDATE desktop_tickets SET expires_at = $1 WHERE id = $2")
            .bind(aerie_core::now_unix() - 1)
            .bind(&ticket.id)
            .execute(store.pool())
            .await
            .unwrap();
        let refused = consume_ticket(store.pool(), &ticket.token, &session.id)
            .await
            .expect_err("an expired ticket is refused");
        assert_eq!(refused.code(), "policy_denied");
        store.close().await;
    }

    #[tokio::test]
    async fn a_wrong_token_is_refused() {
        let store = store().await;
        let session = open(store.pool(), "m1", "img", ":99", "owner", true)
            .await
            .unwrap();
        let ticket = issue_ticket(store.pool(), &session.id, "owner", 0)
            .await
            .unwrap();
        let refused = consume_ticket(store.pool(), "aerie-not-the-ticket", &session.id)
            .await
            .expect_err("a wrong token is refused");
        assert_eq!(refused.code(), "policy_denied");
        // A refused attempt does not spend the real ticket.
        consume_ticket(store.pool(), &ticket.token, &session.id)
            .await
            .expect("a wrong attempt leaves the ticket unused");
        store.close().await;
    }

    #[tokio::test]
    async fn a_ticket_lifetime_over_the_limit_is_refused() {
        let store = store().await;
        let session = open(store.pool(), "m1", "img", ":99", "owner", true)
            .await
            .unwrap();
        let refused = issue_ticket(
            store.pool(),
            &session.id,
            "owner",
            TICKET_MAX_LIFETIME_SECS + 1,
        )
        .await
        .expect_err("a long-lived ticket is refused");
        assert_eq!(refused.code(), "invalid");
        store.close().await;
    }

    #[tokio::test]
    async fn only_the_hash_of_a_ticket_is_stored() {
        let store = store().await;
        let session = open(store.pool(), "m1", "img", ":99", "owner", true)
            .await
            .unwrap();
        let ticket = issue_ticket(store.pool(), &session.id, "owner", 0)
            .await
            .unwrap();
        let stored: String =
            sqlx::query_scalar("SELECT token_hash FROM desktop_tickets WHERE id = $1")
                .bind(&ticket.id)
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert_eq!(stored, crate::api_keys::hash_token(&ticket.token));
        assert_ne!(
            stored, ticket.token,
            "the row holds the hash, not the token"
        );
        store.close().await;
    }
}
