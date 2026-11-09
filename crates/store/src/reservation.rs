//! Reservations: a slot, a person, a state, and the hold that sets the deadline.
//!
//! The assistant can find an option, prepare a quote, and fill a vendor form. It
//! cannot complete a payment, and it must never hold a card number. So a
//! reservation records where the assistant stopped: the slot is held, a person
//! takes over in a desktop session, and that person says when the checkout
//! finished.
//!
//! # The state walk
//!
//! A reservation starts `held` from a live [`calendar::hold`](crate::calendar).
//! Linking a desktop session moves it to `checkout`. From there a named account
//! moves it to `confirmed`, or the reservation becomes `cancelled` or `expired`.
//! Only those five names are stored, and the schema refuses the rest.
//!
//! # What `confirmed` means
//!
//! The hub cannot see a payment. `confirmed` therefore means that a named
//! account said the purchase finished, in a desktop session that this
//! reservation names, before the hold expired. It is a person's assertion with
//! the handover on record; it is not a receipt. A confirmation needs a linked
//! session, because a claim with no handover is the one shape this module must
//! refuse: a reservation that confirms itself is worse than no reservation.
//!
//! # The deadline is the hold
//!
//! This module has no timer. A reservation is live while its hold is live, and
//! [`expire`] reads `calendar_hold` to find the ones whose time has passed. The
//! hold is the store's one deadline, as [`calendar`](crate::calendar) says.
//!
//! # What is never stored
//!
//! A reservation holds no payment method, no card number, no cookie, and no
//! page content. The audit rows for it hold the identifiers, the person, the
//! state, and the quote; the vendor reference is kept on the row and is not
//! copied into the audit chain.

use aerie_core::{AerieError, Result, now_unix};
use serde_json::json;
use sqlx::{AnyConnection, AnyPool, Row};

use crate::audit::append_audit;

/// The state of one reservation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    /// The hold is live and no person has started the checkout.
    Held,
    /// A desktop session is linked and the person is buying.
    Checkout,
    /// A named account said the purchase finished.
    Confirmed,
    /// The hold deadline passed before a confirmation.
    Expired,
    /// A person gave up, and the hold was released.
    Cancelled,
}

impl State {
    /// Every state that the schema accepts.
    pub const ALL: [Self; 5] = [
        Self::Held,
        Self::Checkout,
        Self::Confirmed,
        Self::Expired,
        Self::Cancelled,
    ];

    /// Returns the stored name of the state.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Held => "held",
            Self::Checkout => "checkout",
            Self::Confirmed => "confirmed",
            Self::Expired => "expired",
            Self::Cancelled => "cancelled",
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
            "held" => Ok(Self::Held),
            "checkout" => Ok(Self::Checkout),
            "confirmed" => Ok(Self::Confirmed),
            "expired" => Ok(Self::Expired),
            "cancelled" => Ok(Self::Cancelled),
            other => Err(AerieError::Integrity(format!(
                "the reservation state {other} is not one that the schema allows"
            ))),
        }
    }

    /// Returns true when the reservation still expects a person.
    #[must_use]
    pub fn is_open(self) -> bool {
        matches!(self, Self::Held | Self::Checkout)
    }
}

/// One reservation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Reservation {
    /// The identifier.
    pub id: String,
    /// The calendar that owns the slot.
    pub calendar: String,
    /// The hold that the reservation came from and takes its deadline from.
    pub hold_id: String,
    /// The person the reservation is for.
    pub person: String,
    /// The vendor.
    pub merchant: String,
    /// The item or service.
    pub item: String,
    /// The quoted total, in minor units of `currency`.
    pub total_minor: i64,
    /// The currency, as three uppercase letters.
    pub currency: String,
    /// The vendor page that the person opens in the desktop.
    pub vendor_url: String,
    /// The start of the slot, in Unix seconds.
    pub starts_at: i64,
    /// The end of the slot, in Unix seconds.
    pub ends_at: i64,
    /// The zone label that the slot is shown in.
    pub zone: String,
    /// The state.
    pub state: State,
    /// The vendor reference that the person typed, or an empty string.
    pub confirmation: String,
    /// The account that said the purchase finished, or an empty string.
    pub confirmed_by: String,
    /// When the confirmation was recorded, in Unix seconds.
    pub confirmed_at: Option<i64>,
    /// When the reservation was created, in Unix seconds.
    pub created_at: i64,
    /// When the reservation last changed, in Unix seconds.
    pub updated_at: i64,
    /// The deadline, read from the hold and not copied into this table.
    pub expires_at: i64,
    /// When the hold was released, in Unix seconds, or null while it blocks.
    pub released_at: Option<i64>,
}

impl Reservation {
    /// Returns true while the hold still blocks the slot.
    #[must_use]
    pub fn is_live(&self, now: i64) -> bool {
        self.released_at.is_none() && self.expires_at > now
    }
}

/// One desktop session that a person used for a reservation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Evidence {
    /// The session identifier.
    pub session_id: String,
    /// The machine the session ran on.
    pub machine_id: String,
    /// The account that watched it.
    pub viewer: String,
    /// When the session started, in Unix seconds.
    pub started_at: i64,
    /// When it ended, in Unix seconds, or null while it is live.
    pub ended_at: Option<i64>,
    /// Why it ended.
    pub ended_reason: String,
    /// When the reservation was linked to it, in Unix seconds.
    pub linked_at: i64,
}

/// The fields that a caller gives to open a reservation.
#[derive(Clone, Copy, Debug)]
pub struct New<'a> {
    /// The account that opens the reservation.
    pub actor: &'a str,
    /// The live hold that the slot came from.
    pub hold_id: &'a str,
    /// The person the reservation is for.
    pub person: &'a str,
    /// The vendor.
    pub merchant: &'a str,
    /// The item or service.
    pub item: &'a str,
    /// The quoted total, in minor units of [`New::currency`].
    pub total_minor: i64,
    /// The currency, as three uppercase letters.
    pub currency: &'a str,
    /// The vendor page that the person opens in the desktop.
    pub vendor_url: &'a str,
}

/// The columns that every read asks for.
///
/// `expires_at` and `released_at` come from the hold, because the hold is the
/// deadline. Without the join a reader would have to guess when a reservation
/// stops, and a guess is not a fact.
const SELECT: &str = "SELECT r.id, r.calendar, r.hold_id, r.person, r.merchant, r.item, \
     r.total_minor, r.currency, r.vendor_url, r.starts_at, r.ends_at, r.zone, r.state, \
     r.confirmation, r.confirmed_by, r.confirmed_at, r.created_at, r.updated_at, \
     h.expires_at, h.released_at \
     FROM reservation r JOIN calendar_hold h ON h.id = r.hold_id";

fn from_row(row: &sqlx::any::AnyRow) -> Result<Reservation> {
    Ok(Reservation {
        id: row.try_get("id")?,
        calendar: row.try_get("calendar")?,
        hold_id: row.try_get("hold_id")?,
        person: row.try_get("person")?,
        merchant: row.try_get("merchant")?,
        item: row.try_get("item")?,
        total_minor: row.try_get("total_minor")?,
        currency: row.try_get("currency")?,
        vendor_url: row.try_get("vendor_url")?,
        starts_at: row.try_get("starts_at")?,
        ends_at: row.try_get("ends_at")?,
        zone: row.try_get("zone")?,
        state: State::from_stored(&row.try_get::<String, _>("state")?)?,
        confirmation: row.try_get("confirmation")?,
        confirmed_by: row.try_get("confirmed_by")?,
        confirmed_at: row.try_get("confirmed_at")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
        expires_at: row.try_get("expires_at")?,
        released_at: row.try_get("released_at")?,
    })
}

/// Refuses an empty value with a field name.
fn require<'a>(value: &'a str, name: &str) -> Result<&'a str> {
    let value = value.trim();
    if value.is_empty() {
        return Err(AerieError::Invalid(format!("a reservation needs a {name}")));
    }
    Ok(value)
}

/// Refuses a currency that is not three uppercase letters.
fn require_currency(currency: &str) -> Result<()> {
    let ok = currency.len() == 3 && currency.bytes().all(|b| b.is_ascii_uppercase());
    if !ok {
        return Err(AerieError::Invalid(format!(
            "the currency {currency} is not three uppercase letters, for example EUR"
        )));
    }
    Ok(())
}

/// Refuses a vendor page that is not an absolute `http` or `https` address.
fn require_url(url: &str) -> Result<()> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    let Some(rest) = rest else {
        return Err(AerieError::Invalid(format!(
            "the vendor page {url} is not an http or https address"
        )));
    };
    if rest.is_empty() || rest.starts_with('/') {
        return Err(AerieError::Invalid(format!(
            "the vendor page {url} names no host"
        )));
    }
    Ok(())
}

/// Reads one reservation inside a transaction.
async fn get_in_tx(conn: &mut AnyConnection, id: &str) -> Result<Reservation> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!("{SELECT} WHERE r.id = $1")))
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("a reservation {id}")))?;
    from_row(&row)
}

/// Returns one reservation by identifier.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no reservation has that identifier,
/// and [`AerieError::Storage`] when the query fails.
pub async fn get(pool: &AnyPool, id: &str) -> Result<Reservation> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!("{SELECT} WHERE r.id = $1")))
        .bind(id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("a reservation {id}")))?;
    from_row(&row)
}

/// Returns the reservations, newest first.
///
/// `state` filters to one state, and `limit` caps the answer.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a limit that is not positive, and
/// [`AerieError::Storage`] when the query fails.
pub async fn list(pool: &AnyPool, state: Option<State>, limit: i64) -> Result<Vec<Reservation>> {
    if limit <= 0 {
        return Err(AerieError::Invalid(
            "a reservation list needs a positive limit".to_owned(),
        ));
    }
    let rows = match state {
        Some(state) => {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "{SELECT} WHERE r.state = $1 ORDER BY r.created_at DESC, r.id DESC LIMIT $2"
            )))
            .bind(state.as_str())
            .bind(limit)
            .fetch_all(pool)
            .await?
        }
        None => {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "{SELECT} ORDER BY r.created_at DESC, r.id DESC LIMIT $1"
            )))
            .bind(limit)
            .fetch_all(pool)
            .await?
        }
    };
    rows.iter().map(from_row).collect()
}

/// Opens a reservation from a live hold.
///
/// The slot and the zone are copied from the hold, because the slot is a fact
/// of the reservation after the hold is gone. The deadline is not copied: it
/// stays on the hold and every read joins it.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty field, a negative total, a
/// currency that is not three uppercase letters, a vendor page that is not
/// `http` or `https`, or a hold that is no longer live. Returns
/// [`AerieError::NotFound`] when the hold does not exist, and
/// [`AerieError::Storage`] when a query or a write fails.
pub async fn open(pool: &AnyPool, request: &New<'_>) -> Result<Reservation> {
    let hold_id = require(request.hold_id, "hold")?;
    let person = require(request.person, "person")?;
    let merchant = require(request.merchant, "merchant")?;
    let item = require(request.item, "item")?;
    let currency = request.currency.trim();
    require_currency(currency)?;
    require_url(request.vendor_url.trim())?;
    if request.total_minor < 0 {
        return Err(AerieError::Invalid(
            "a quoted total cannot be negative".to_owned(),
        ));
    }
    let now = now_unix();
    let mut tx = pool.begin().await?;
    let hold = sqlx::query(
        "SELECT calendar, starts_at, ends_at, zone, expires_at, released_at \
         FROM calendar_hold WHERE id = $1",
    )
    .bind(hold_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| AerieError::NotFound(format!("calendar hold {hold_id}")))?;
    let expires_at: i64 = hold.try_get("expires_at")?;
    let released_at: Option<i64> = hold.try_get("released_at")?;
    if released_at.is_some() || expires_at <= now {
        tx.rollback().await?;
        return Err(AerieError::Invalid(format!(
            "the calendar hold {hold_id} stopped at {expires_at}, so it cannot back a reservation"
        )));
    }
    let exists: Option<String> =
        sqlx::query_scalar("SELECT id FROM reservation WHERE hold_id = $1")
            .bind(hold_id)
            .fetch_optional(&mut *tx)
            .await?;
    if let Some(existing) = exists {
        tx.rollback().await?;
        return Err(AerieError::Invalid(format!(
            "the calendar hold {hold_id} already backs reservation {existing}"
        )));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let calendar: String = hold.try_get("calendar")?;
    let starts_at: i64 = hold.try_get("starts_at")?;
    let ends_at: i64 = hold.try_get("ends_at")?;
    let zone: String = hold.try_get("zone")?;
    sqlx::query(
        "INSERT INTO reservation \
         (id, calendar, hold_id, person, merchant, item, total_minor, currency, vendor_url, \
          starts_at, ends_at, zone, state, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, 'held', $13, $13)",
    )
    .bind(&id)
    .bind(&calendar)
    .bind(hold_id)
    .bind(person)
    .bind(merchant)
    .bind(item)
    .bind(request.total_minor)
    .bind(currency)
    .bind(request.vendor_url.trim())
    .bind(starts_at)
    .bind(ends_at)
    .bind(&zone)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    append_audit(
        pool,
        Some(request.actor),
        None,
        "reservation.opened",
        &json!({
            "reservation": &id,
            "hold": hold_id,
            "calendar": &calendar,
            "person": person,
            "merchant": merchant,
            "item": item,
            "total_minor": request.total_minor,
            "currency": currency,
            "starts_at": starts_at,
            "ends_at": ends_at,
            "zone": &zone,
        }),
    )
    .await?;
    get(pool, &id).await
}

/// Links a desktop session to a reservation and moves it to `checkout`.
///
/// The session must exist. It does not have to be live: a person can close the
/// window before recording the link, and the record of the session still says
/// who watched it and when it ended. `actor` is the account that records the
/// link, and the audit row names it.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] for an unknown reservation or session,
/// [`AerieError::Invalid`] when the reservation is already finished, and
/// [`AerieError::Storage`] when a query or a write fails.
pub async fn attach_session(
    pool: &AnyPool,
    id: &str,
    session_id: &str,
    actor: &str,
) -> Result<Reservation> {
    let id = require(id, "reservation")?;
    let session_id = require(session_id, "desktop session")?;
    let now = now_unix();
    let mut tx = pool.begin().await?;
    let reservation = get_in_tx(&mut tx, id).await?;
    if !reservation.state.is_open() {
        tx.rollback().await?;
        return Err(AerieError::Invalid(format!(
            "reservation {id} is {}, so it cannot take another desktop session",
            reservation.state.as_str()
        )));
    }
    let session = sqlx::query("SELECT id FROM desktop_sessions WHERE id = $1")
        .bind(session_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("a desktop session {session_id}")))?;
    let session_id: String = session.try_get("id")?;
    // A session is evidence of one handover. The table has a UNIQUE index over
    // `session_id`, so a second reservation that names the same session must be
    // refused here. Without the check the insert would do nothing and the state
    // would still move to `checkout`, which is a claim with no session behind
    // it.
    let holder: Option<String> =
        sqlx::query_scalar("SELECT reservation_id FROM reservation_session WHERE session_id = $1")
            .bind(&session_id)
            .fetch_optional(&mut *tx)
            .await?;
    if let Some(holder) = holder
        && holder != id
    {
        tx.rollback().await?;
        return Err(AerieError::Invalid(format!(
            "the desktop session {session_id} already backs reservation {holder}, and one session \
             is one handover"
        )));
    }
    sqlx::query(
        "INSERT INTO reservation_session (reservation_id, session_id, at) \
         VALUES ($1, $2, $3) ON CONFLICT DO NOTHING",
    )
    .bind(id)
    .bind(&session_id)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE reservation SET state = 'checkout', updated_at = $2 WHERE id = $1")
        .bind(id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    append_audit(
        pool,
        Some(actor),
        None,
        "reservation.session_linked",
        &json!({
            "reservation": id,
            "session": &session_id,
            "person": &reservation.person,
        }),
    )
    .await?;
    get(pool, id).await
}

/// Returns the desktop sessions linked to a reservation, in link order.
///
/// The start and the end come from the session rows, so the answer says when
/// the session existed and when it ended.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn sessions(pool: &AnyPool, id: &str) -> Result<Vec<Evidence>> {
    let rows = sqlx::query(
        "SELECT l.session_id, l.at AS linked_at, s.machine_id, s.viewer, s.started_at, \
         s.ended_at, s.ended_reason \
         FROM reservation_session l JOIN desktop_sessions s ON s.id = l.session_id \
         WHERE l.reservation_id = $1 ORDER BY l.at ASC, l.session_id ASC",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(Evidence {
                session_id: row.try_get("session_id")?,
                machine_id: row.try_get("machine_id")?,
                viewer: row.try_get("viewer")?,
                started_at: row.try_get("started_at")?,
                ended_at: row.try_get("ended_at")?,
                ended_reason: row.try_get("ended_reason")?,
                linked_at: row.try_get("linked_at")?,
            })
        })
        .collect()
}

/// Records that a named account completed the checkout.
///
/// The confirmation needs a linked desktop session, a named account, and a hold
/// that is still live. It does not check a payment, because the hub cannot see
/// one: the row says that the person said so, and `confirmed_by` and
/// `confirmed_at` say who said it and when.
///
/// When the hold has passed, the reservation becomes `expired` and the call
/// fails. An expiry is recorded either way, so a confirmation that arrives too
/// late leaves the true state behind and not a refusal that hides it.
///
/// `actor` is the account that made the call. It is usually the same name as
/// `confirmed_by`, and it is separate because the two are separate facts: one
/// is who the reservation is for, and the other is who signed the record.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty confirmer, a state that cannot
/// be confirmed, no linked session, or a hold whose time has passed. Returns
/// [`AerieError::NotFound`] for an unknown reservation, and
/// [`AerieError::Storage`] when a query or a write fails.
pub async fn confirm(
    pool: &AnyPool,
    id: &str,
    confirmed_by: &str,
    reference: &str,
    actor: &str,
) -> Result<Reservation> {
    let id = require(id, "reservation")?;
    let confirmed_by = require(confirmed_by, "confirmer")?;
    let reference = reference.trim();
    let now = now_unix();
    let mut tx = pool.begin().await?;
    let reservation = get_in_tx(&mut tx, id).await?;
    match reservation.state {
        State::Checkout => {}
        State::Held => {
            tx.rollback().await?;
            return Err(AerieError::Invalid(format!(
                "reservation {id} has no desktop session, so there is no handover to confirm; \
                 link the session with `reservation session` first"
            )));
        }
        other => {
            tx.rollback().await?;
            return Err(AerieError::Invalid(format!(
                "reservation {id} is {}, so it cannot be confirmed",
                other.as_str()
            )));
        }
    }
    let linked: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM reservation_session WHERE reservation_id = $1")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    if linked == 0 {
        tx.rollback().await?;
        return Err(AerieError::Invalid(format!(
            "reservation {id} is in checkout with no recorded desktop session, so there is no \
             handover to confirm"
        )));
    }
    if !reservation.is_live(now) {
        sqlx::query("UPDATE reservation SET state = 'expired', updated_at = $2 WHERE id = $1")
            .bind(id)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        append_audit(
            pool,
            Some(actor),
            None,
            "reservation.expired",
            &json!({
                "reservation": id,
                "hold": &reservation.hold_id,
                "person": &reservation.person,
                "reason": "the hold deadline passed before a confirmation",
            }),
        )
        .await?;
        return Err(AerieError::Invalid(format!(
            "reservation {id} expired at {}, so the checkout cannot be confirmed",
            reservation.expires_at
        )));
    }
    sqlx::query(
        "UPDATE reservation SET state = 'confirmed', confirmation = $2, confirmed_by = $3, \
         confirmed_at = $4, updated_at = $4 WHERE id = $1",
    )
    .bind(id)
    .bind(reference)
    .bind(confirmed_by)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    append_audit(
        pool,
        Some(actor),
        None,
        "reservation.confirmed",
        &json!({
            "reservation": id,
            "hold": &reservation.hold_id,
            "person": &reservation.person,
            "confirmed_by": confirmed_by,
            "has_reference": !reference.is_empty(),
        }),
    )
    .await?;
    get(pool, id).await
}

/// Cancels an open reservation and releases its hold.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty reason or a reservation that is
/// already finished, [`AerieError::NotFound`] for an unknown reservation, and
/// [`AerieError::Storage`] when a query or a write fails.
pub async fn cancel(pool: &AnyPool, id: &str, reason: &str, actor: &str) -> Result<Reservation> {
    let id = require(id, "reservation")?;
    let reason = require(reason, "reason")?;
    let now = now_unix();
    let mut tx = pool.begin().await?;
    let reservation = get_in_tx(&mut tx, id).await?;
    if !reservation.state.is_open() {
        tx.rollback().await?;
        return Err(AerieError::Invalid(format!(
            "reservation {id} is {}, so it cannot be cancelled",
            reservation.state.as_str()
        )));
    }
    crate::calendar::release_hold(&mut tx, &reservation.hold_id).await?;
    sqlx::query("UPDATE reservation SET state = 'cancelled', updated_at = $2 WHERE id = $1")
        .bind(id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    append_audit(
        pool,
        Some(actor),
        None,
        "reservation.cancelled",
        &json!({
            "reservation": id,
            "hold": &reservation.hold_id,
            "person": &reservation.person,
            "reason": reason,
        }),
    )
    .await?;
    get(pool, id).await
}

/// Marks every open reservation whose hold has passed as `expired`.
///
/// The deadline belongs to `calendar_hold`, so this call reads it and adds no
/// timer of its own. A hold that [`calendar::expire`](crate::calendar::expire)
/// already released counts as passed.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a query or a write fails.
pub async fn expire(pool: &AnyPool) -> Result<u64> {
    let now = now_unix();
    let rows = sqlx::query(
        "UPDATE reservation SET state = 'expired', updated_at = $1 \
         WHERE state IN ('held', 'checkout') AND hold_id IN \
         (SELECT id FROM calendar_hold WHERE released_at IS NOT NULL OR expires_at <= $1) \
         RETURNING id, hold_id, person",
    )
    .bind(now)
    .fetch_all(pool)
    .await?;
    for row in &rows {
        let id: String = row.try_get("id")?;
        let hold_id: String = row.try_get("hold_id")?;
        let person: String = row.try_get("person")?;
        append_audit(
            pool,
            None,
            None,
            "reservation.expired",
            &json!({
                "reservation": &id,
                "hold": &hold_id,
                "person": &person,
                "reason": "the hold deadline passed",
            }),
        )
        .await?;
    }
    u64::try_from(rows.len()).map_err(|_| AerieError::Internal("a count overflowed".to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar::{self, DEFAULT_WINDOW, hold, propose};
    use crate::desktop;
    use crate::pool::Store;

    const CALENDAR: &str = "example-calendar";
    const ZONE: &str = "Europe/Amsterdam";
    const DAY: i64 = 1_700_000_000;
    const HOUR: i64 = 3_600;

    async fn store() -> Store {
        Store::open_memory().await.unwrap()
    }

    async fn a_hold(pool: &AnyPool) -> calendar::Hold {
        let proposal = propose(
            pool,
            CALENDAR,
            DAY,
            DAY + 24 * HOUR,
            HOUR,
            calendar::DEFAULT_BUFFER_SECS,
            DEFAULT_WINDOW,
            ZONE,
        )
        .await
        .unwrap();
        hold(pool, &proposal.id, 0, "buying a ticket")
            .await
            .unwrap()
    }

    fn request<'a>(hold_id: &'a str) -> New<'a> {
        New {
            actor: "owner",
            hold_id,
            person: "guest@example.invalid",
            merchant: "Example Rail",
            item: "One seat, 08:10",
            total_minor: 4_250,
            currency: "EUR",
            vendor_url: "https://vendor.example.invalid/checkout",
        }
    }

    async fn a_reservation(pool: &AnyPool) -> Reservation {
        let hold = a_hold(pool).await;
        open(pool, &request(&hold.id)).await.unwrap()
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
    async fn a_reservation_copies_the_slot_and_reads_the_deadline_from_the_hold() {
        let store = store().await;
        let hold = a_hold(store.pool()).await;
        let reservation = open(store.pool(), &request(&hold.id)).await.unwrap();
        assert_eq!(reservation.state, State::Held);
        assert_eq!(reservation.starts_at, hold.starts_at);
        assert_eq!(reservation.ends_at, hold.ends_at);
        assert_eq!(reservation.zone, hold.zone);
        assert_eq!(reservation.expires_at, hold.expires_at);
        assert!(reservation.is_live(now_unix()));
    }

    #[tokio::test]
    async fn a_hold_that_is_not_live_cannot_back_a_reservation() {
        let store = store().await;
        let hold = a_hold(store.pool()).await;
        sqlx::query("UPDATE calendar_hold SET expires_at = $2 WHERE id = $1")
            .bind(&hold.id)
            .bind(now_unix() - 1)
            .execute(store.pool())
            .await
            .unwrap();
        let error = open(store.pool(), &request(&hold.id)).await.unwrap_err();
        invalid(error, "cannot back a reservation");
    }

    #[tokio::test]
    async fn one_hold_backs_one_reservation() {
        let store = store().await;
        let hold = a_hold(store.pool()).await;
        open(store.pool(), &request(&hold.id)).await.unwrap();
        let error = open(store.pool(), &request(&hold.id)).await.unwrap_err();
        invalid(error, "already backs reservation");
    }

    #[tokio::test]
    async fn a_quote_is_checked_before_the_row_is_written() {
        let store = store().await;
        let hold = a_hold(store.pool()).await;
        let mut new = request(&hold.id);
        new.currency = "eur";
        invalid(
            open(store.pool(), &new).await.unwrap_err(),
            "three uppercase letters",
        );
        let mut new = request(&hold.id);
        new.vendor_url = "file:///etc/passwd";
        invalid(
            open(store.pool(), &new).await.unwrap_err(),
            "not an http or https address",
        );
        let mut new = request(&hold.id);
        new.total_minor = -1;
        invalid(
            open(store.pool(), &new).await.unwrap_err(),
            "cannot be negative",
        );
    }

    #[tokio::test]
    async fn the_checkout_needs_a_session_and_a_confirmation_needs_the_checkout() {
        let store = store().await;
        let reservation = a_reservation(store.pool()).await;
        let error = confirm(store.pool(), &reservation.id, "owner", "", "owner")
            .await
            .unwrap_err();
        invalid(error, "no desktop session");
        let session = desktop::open(store.pool(), "m1", "", ":99", "owner", true)
            .await
            .unwrap();
        let linked = attach_session(store.pool(), &reservation.id, &session.id, "owner")
            .await
            .unwrap();
        assert_eq!(linked.state, State::Checkout);
        let evidence = sessions(store.pool(), &reservation.id).await.unwrap();
        assert_eq!(evidence.len(), 1);
        assert_eq!(evidence[0].session_id, session.id);
        assert_eq!(evidence[0].started_at, session.started_at);
        assert_eq!(evidence[0].ended_at, None);
        desktop::close(store.pool(), &session.id, "checkout done")
            .await
            .unwrap();
        let evidence = sessions(store.pool(), &reservation.id).await.unwrap();
        assert!(evidence[0].ended_at.is_some(), "the end was not recorded");
        let confirmed = confirm(store.pool(), &reservation.id, "owner", "ABC-123", "owner")
            .await
            .unwrap();
        assert_eq!(confirmed.state, State::Confirmed);
        assert_eq!(confirmed.confirmed_by, "owner");
        assert_eq!(confirmed.confirmation, "ABC-123");
        assert!(confirmed.confirmed_at.is_some());
    }

    #[tokio::test]
    async fn an_unknown_session_is_refused() {
        let store = store().await;
        let reservation = a_reservation(store.pool()).await;
        let error = attach_session(store.pool(), &reservation.id, "no-such-session", "owner")
            .await
            .unwrap_err();
        assert!(matches!(error, AerieError::NotFound(_)), "got {error:?}");
    }

    #[tokio::test]
    async fn one_session_is_evidence_of_one_handover() {
        let store = store().await;
        let first = a_reservation(store.pool()).await;
        let second = a_reservation(store.pool()).await;
        let session = desktop::open(store.pool(), "m1", "", ":99", "owner", true)
            .await
            .unwrap();
        attach_session(store.pool(), &first.id, &session.id, "owner")
            .await
            .unwrap();
        // Linking the same session again to the same reservation is harmless.
        attach_session(store.pool(), &first.id, &session.id, "owner")
            .await
            .unwrap();
        let error = attach_session(store.pool(), &second.id, &session.id, "owner")
            .await
            .unwrap_err();
        invalid(error, "one session is one handover");
        assert_eq!(
            sessions(store.pool(), &second.id).await.unwrap().len(),
            0,
            "the refused link was written"
        );
        assert_eq!(
            get(store.pool(), &second.id).await.unwrap().state,
            State::Held,
            "the refused link moved the state"
        );
    }

    #[tokio::test]
    async fn a_checkout_with_no_linked_row_cannot_be_confirmed() {
        let store = store().await;
        let reservation = a_reservation(store.pool()).await;
        sqlx::query("UPDATE reservation SET state = 'checkout' WHERE id = $1")
            .bind(&reservation.id)
            .execute(store.pool())
            .await
            .unwrap();
        let error = confirm(store.pool(), &reservation.id, "owner", "", "owner")
            .await
            .unwrap_err();
        invalid(error, "no recorded desktop session");
    }

    #[tokio::test]
    async fn a_confirmation_after_the_deadline_leaves_an_expired_row() {
        let store = store().await;
        let reservation = a_reservation(store.pool()).await;
        let session = desktop::open(store.pool(), "m1", "", ":99", "owner", true)
            .await
            .unwrap();
        attach_session(store.pool(), &reservation.id, &session.id, "owner")
            .await
            .unwrap();
        sqlx::query("UPDATE calendar_hold SET expires_at = $2 WHERE id = $1")
            .bind(&reservation.hold_id)
            .bind(now_unix() - 1)
            .execute(store.pool())
            .await
            .unwrap();
        let error = confirm(store.pool(), &reservation.id, "owner", "", "owner")
            .await
            .unwrap_err();
        invalid(error, "expired");
        let stored = get(store.pool(), &reservation.id).await.unwrap();
        assert_eq!(stored.state, State::Expired);
        assert_eq!(stored.confirmed_at, None);
    }

    #[tokio::test]
    async fn a_cancelled_reservation_frees_the_slot_and_cannot_be_confirmed() {
        let store = store().await;
        let reservation = a_reservation(store.pool()).await;
        cancel(
            store.pool(),
            &reservation.id,
            "found a cheaper seat",
            "owner",
        )
        .await
        .unwrap();
        let stored = get(store.pool(), &reservation.id).await.unwrap();
        assert_eq!(stored.state, State::Cancelled);
        assert!(stored.released_at.is_some(), "the hold was not released");
        let error = confirm(store.pool(), &reservation.id, "owner", "", "owner")
            .await
            .unwrap_err();
        invalid(error, "cannot be confirmed");
        // The slot is free again, so a new proposal can hold it.
        let again = a_hold(store.pool()).await;
        assert_eq!(again.starts_at, reservation.starts_at);
    }

    #[tokio::test]
    async fn the_sweep_expires_open_reservations_and_leaves_finished_ones_alone() {
        let store = store().await;
        let expired = a_reservation(store.pool()).await;
        let finished = a_reservation(store.pool()).await;
        let session = desktop::open(store.pool(), "m1", "", ":99", "owner", true)
            .await
            .unwrap();
        attach_session(store.pool(), &finished.id, &session.id, "owner")
            .await
            .unwrap();
        confirm(store.pool(), &finished.id, "owner", "", "owner")
            .await
            .unwrap();
        sqlx::query("UPDATE calendar_hold SET expires_at = $2 WHERE id = $1")
            .bind(&expired.hold_id)
            .bind(now_unix() - 1)
            .execute(store.pool())
            .await
            .unwrap();
        let swept = expire(store.pool()).await.unwrap();
        assert_eq!(swept, 1);
        assert_eq!(
            get(store.pool(), &expired.id).await.unwrap().state,
            State::Expired
        );
        assert_eq!(
            get(store.pool(), &finished.id).await.unwrap().state,
            State::Confirmed
        );
        assert_eq!(expire(store.pool()).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn the_audit_rows_name_the_person_and_never_the_reference_or_the_page() {
        let store = store().await;
        let reservation = a_reservation(store.pool()).await;
        let session = desktop::open(store.pool(), "m1", "", ":99", "owner", true)
            .await
            .unwrap();
        attach_session(store.pool(), &reservation.id, &session.id, "owner")
            .await
            .unwrap();
        confirm(store.pool(), &reservation.id, "owner", "ABC-123", "owner")
            .await
            .unwrap();
        for action in [
            "reservation.opened",
            "reservation.session_linked",
            "reservation.confirmed",
        ] {
            let details = audit_details(store.pool(), action).await;
            assert_eq!(details.len(), 1, "no audit row for {action}");
            let detail = &details[0];
            assert!(
                detail.contains(&reservation.id),
                "{action} does not name the reservation: {detail}"
            );
            assert!(
                detail.contains("guest@example.invalid"),
                "{action} does not name the person: {detail}"
            );
            assert!(!detail.contains("ABC-123"), "{action} holds the reference");
            assert!(
                !detail.contains("vendor.example.invalid"),
                "{action} holds the vendor page"
            );
        }
        let confirmed = audit_details(store.pool(), "reservation.confirmed").await;
        assert!(confirmed[0].contains("\"has_reference\":true"));
    }
}
