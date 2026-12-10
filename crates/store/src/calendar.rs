//! Calendar events, short-lived holds, and slot proposals.
//!
//! The module refuses to double-book. Every write path runs a conflict check
//! before it stores a slot, and a conflict is a refusal and not a warning.
//! The check covers an event and a live hold in the same calendar, and it
//! applies the buffer on both sides of the requested slot.
//!
//! # Time zones
//!
//! Every row holds an instant in Unix seconds and a zone label. The label is
//! stored and shown as it was written. A read never infers a zone and never
//! converts a time. This build has no time zone database, and a guessed
//! conversion is worse than a label that the caller can see.
//!
//! # Working hours and the buffer
//!
//! A [`Window`] holds the working hours as minutes from the start of a day. A
//! slot outside the window is never proposed. A [`Buffer`] is a number of
//! seconds that must stay free between two events, and the default is 600.
//!
//! # The hold deadline
//!
//! A hold blocks a slot for a short time. [`HOLD_TTL_SECS`] is 900 seconds,
//! and [`Hold::expires_at`] makes the end explicit in the type. This deadline
//! is the one place in the store where a deadline is correct: a hold is a
//! promise with a known cost when it is broken, and an expired hold must free
//! the slot without a person. Every other time in the store is a fact and not
//! a deadline. [`expire`] releases the holds whose time has passed.
//!
//! # A proposal is a snapshot
//!
//! [`propose`] reads the calendar and returns up to [`MAX_SLOTS`] free slots.
//! Another writer can take a slot after the read, so a proposal is not a
//! reservation. [`hold`] checks again and refuses when a clash appeared.

use aerie_core::{AerieError, Result, now_unix};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{AnyConnection, AnyPool, Row};

use crate::audit::append_audit;

/// A number of seconds that must stay free between two events.
pub type Buffer = i64;

/// The lifetime of a hold, in seconds.
pub const HOLD_TTL_SECS: i64 = 900;

/// The largest number of slots that a proposal returns.
pub const MAX_SLOTS: usize = 3;

/// The buffer that a caller gets when it gives none.
pub const DEFAULT_BUFFER_SECS: i64 = 600;

/// The working hours that a caller gets when it gives none.
pub const DEFAULT_WINDOW: Window = Window {
    start_minute: 9 * 60,
    end_minute: 17 * 60,
};

/// The step between two candidate slots, in seconds.
const SLOT_STEP_SECS: i64 = 15 * 60;

/// The reason for the first slot of a proposal.
const REASON_EARLIEST: &str = "earliest in the window";

/// The reason for a slot that a buffer moved.
const REASON_BUFFER: &str = "avoids the 10 minute buffer";

/// The reason for the last slot of a proposal.
const REASON_LATEST: &str = "latest in the working hours";

/// Working hours as minutes from the start of a day.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Window {
    /// The first minute of the window, from 0 to 1440.
    pub start_minute: u32,
    /// The minute after the window, from 0 to 1440.
    pub end_minute: u32,
}

impl Window {
    /// Returns the length of the window in minutes.
    ///
    /// The result is zero when the window is empty or inverted.
    #[must_use]
    pub fn span_minutes(self) -> u32 {
        self.end_minute.saturating_sub(self.start_minute)
    }

    /// Returns true when the window holds no minute.
    #[must_use]
    pub fn is_empty(self) -> bool {
        self.start_minute >= self.end_minute
    }
}

/// One stored event.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Event {
    /// The event identifier.
    pub id: String,
    /// The calendar that owns the event.
    pub calendar: String,
    /// The short title.
    pub title: String,
    /// The start, in Unix seconds.
    pub starts_at: i64,
    /// The end, in Unix seconds.
    pub ends_at: i64,
    /// The zone label that the event is shown in.
    pub zone: String,
    /// The attendee addresses.
    pub attendees: Vec<String>,
    /// The user or tool that created the event.
    pub created_by: String,
    /// True when at least one attendee is outside the owner's domain.
    pub external: bool,
    /// The recurring series, when the event belongs to one.
    pub series_id: Option<String>,
    /// When the event was stored, in Unix seconds.
    pub created_at: i64,
    /// When the event was last changed, in Unix seconds.
    pub updated_at: i64,
}

/// One proposed slot.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Slot {
    /// The start, in Unix seconds.
    pub starts_at: i64,
    /// The end, in Unix seconds.
    pub ends_at: i64,
    /// The zone label that the slot is shown in.
    pub zone: String,
    /// The short reason for the slot.
    pub reason: String,
}

/// One short-lived hold on a slot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Hold {
    /// The hold identifier.
    pub id: String,
    /// The calendar that owns the hold.
    pub calendar: String,
    /// The start, in Unix seconds.
    pub starts_at: i64,
    /// The end, in Unix seconds.
    pub ends_at: i64,
    /// The zone label that the hold is shown in.
    pub zone: String,
    /// When the hold stops blocking the slot, in Unix seconds.
    pub expires_at: i64,
    /// When the hold was released, in Unix seconds, or null while it blocks.
    pub released_at: Option<i64>,
    /// Why the hold exists.
    pub reason: String,
}

impl Hold {
    /// Returns true when the hold still blocks its slot.
    #[must_use]
    pub fn is_live(&self, now: i64) -> bool {
        self.released_at.is_none() && self.expires_at > now
    }
}

/// One recorded proposal.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Proposal {
    /// The proposal identifier.
    pub id: String,
    /// The calendar that the proposal covers.
    pub calendar: String,
    /// The slots, at most [`MAX_SLOTS`].
    pub slots: Vec<Slot>,
    /// When the proposal was recorded, in Unix seconds.
    pub created_at: i64,
    /// The hold that the owner took, when one exists.
    pub chosen_hold: Option<String>,
}

/// The request that produced a proposal, as stored in `request_json`.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
    calendar: String,
    zone: String,
    day_start: i64,
    day_end: i64,
    duration_secs: i64,
    buffer_secs: i64,
    window: Window,
}

/// One interval that blocks a slot.
#[derive(Debug)]
struct Busy {
    id: String,
    label: String,
    starts_at: i64,
    ends_at: i64,
    zone: String,
    hold: bool,
}

impl Busy {
    /// Returns true when the request must include this interval.
    ///
    /// Both intervals are half-open. With a zero buffer, two events that touch
    /// at an edge do not clash.
    fn clashes(&self, starts_at: i64, ends_at: i64, buffer_secs: i64) -> bool {
        self.starts_at < ends_at.saturating_add(buffer_secs)
            && starts_at < self.ends_at.saturating_add(buffer_secs)
    }

    /// Builds the refusal for a clash.
    fn refusal(
        &self,
        calendar: &str,
        starts_at: i64,
        ends_at: i64,
        buffer_secs: i64,
    ) -> AerieError {
        let kind = if self.hold { "live hold" } else { "event" };
        let edge = if buffer_secs == 0 {
            "overlaps".to_owned()
        } else {
            format!("is inside the {buffer_secs} second buffer of")
        };
        AerieError::Invalid(format!(
            "calendar {calendar} already has {kind} {} \"{}\" from {} to {} in {}, and the \
             requested slot {starts_at} to {ends_at} {edge} it",
            self.id, self.label, self.starts_at, self.ends_at, self.zone
        ))
    }
}

/// Refuses an empty value with a field name.
fn require(value: &str, name: &str) -> Result<()> {
    if value.trim().is_empty() {
        return Err(AerieError::Invalid(format!(
            "a calendar action needs a {name}"
        )));
    }
    Ok(())
}

/// Returns the intervals that block a slot in one calendar.
///
/// Only an event and a live hold block. A hold whose `expires_at` has passed
/// does not block, even when [`expire`] has not marked it yet.
async fn busy(conn: &mut AnyConnection, calendar: &str, now: i64) -> Result<Vec<Busy>> {
    let mut rows = Vec::new();
    let events = sqlx::query(
        "SELECT id, title, starts_at, ends_at, zone FROM calendar_event \
         WHERE calendar = $1 ORDER BY starts_at ASC",
    )
    .bind(calendar)
    .fetch_all(&mut *conn)
    .await?;
    for row in events {
        rows.push(Busy {
            id: row.try_get("id")?,
            label: row.try_get("title")?,
            starts_at: row.try_get("starts_at")?,
            ends_at: row.try_get("ends_at")?,
            zone: row.try_get("zone")?,
            hold: false,
        });
    }
    let holds = sqlx::query(
        "SELECT id, reason, starts_at, ends_at, zone FROM calendar_hold \
         WHERE calendar = $1 AND released_at IS NULL AND expires_at > $2 \
         ORDER BY starts_at ASC",
    )
    .bind(calendar)
    .bind(now)
    .fetch_all(&mut *conn)
    .await?;
    for row in holds {
        rows.push(Busy {
            id: row.try_get("id")?,
            label: row.try_get("reason")?,
            starts_at: row.try_get("starts_at")?,
            ends_at: row.try_get("ends_at")?,
            zone: row.try_get("zone")?,
            hold: true,
        });
    }
    Ok(rows)
}

/// Returns the first interval that clashes with a requested slot.
async fn find_clash(
    conn: &mut AnyConnection,
    calendar: &str,
    starts_at: i64,
    ends_at: i64,
    buffer_secs: i64,
) -> Result<Option<Busy>> {
    let now = now_unix();
    Ok(busy(conn, calendar, now)
        .await?
        .into_iter()
        .find(|busy| busy.clashes(starts_at, ends_at, buffer_secs)))
}

/// Refuses a slot that clashes with an event or a live hold.
///
/// The check covers the same calendar only. The buffer applies on both sides:
/// a requested slot must start at least `buffer_secs` after an existing end
/// and must end at least `buffer_secs` before an existing start.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the buffer is negative, when the
/// calendar is empty, or when a clash exists. The message names the clashing
/// event or hold. Returns [`AerieError::Storage`] when a query fails.
pub async fn check(
    pool: &AnyPool,
    calendar: &str,
    starts_at: i64,
    ends_at: i64,
    buffer_secs: Buffer,
) -> Result<()> {
    require(calendar, "calendar")?;
    if buffer_secs < 0 {
        return Err(AerieError::Invalid(
            "a buffer cannot be negative".to_owned(),
        ));
    }
    let mut conn = pool.acquire().await?;
    match find_clash(&mut conn, calendar.trim(), starts_at, ends_at, buffer_secs).await? {
        Some(busy) => Err(busy.refusal(calendar.trim(), starts_at, ends_at, buffer_secs)),
        None => Ok(()),
    }
}

/// Reads the columns that [`Event`] needs.
fn event_from_row(row: &sqlx::any::AnyRow) -> Result<Event> {
    let attendees_json: String = row.try_get("attendees_json")?;
    let attendees = serde_json::from_str(&attendees_json).map_err(|e| {
        AerieError::Integrity(format!("the stored attendee list is not valid JSON: {e}"))
    })?;
    let external: i64 = row.try_get("external")?;
    Ok(Event {
        id: row.try_get("id")?,
        calendar: row.try_get("calendar")?,
        title: row.try_get("title")?,
        starts_at: row.try_get("starts_at")?,
        ends_at: row.try_get("ends_at")?,
        zone: row.try_get("zone")?,
        attendees,
        created_by: row.try_get("created_by")?,
        external: external != 0,
        series_id: row.try_get("series_id")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

/// Reads the events of one calendar, oldest start first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails, and
/// [`AerieError::Integrity`] when a stored attendee list is not valid JSON.
/// Returns true when the calendar already holds the remote event.
///
/// An import asks this before it adds anything, so a re-import of a mailbox or
/// calendar reports what it skipped instead of failing on the unique index.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn has_uid(pool: &AnyPool, calendar: &str, uid: &str) -> Result<bool> {
    let found: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM calendar_event WHERE calendar = $1 AND uid = $2")
            .bind(calendar.trim())
            .bind(uid.trim())
            .fetch_optional(pool)
            .await?;
    Ok(found.is_some())
}

/// Lists the events of one calendar, earliest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails, and
/// [`AerieError::Integrity`] when a stored attendee list is not JSON.
pub async fn events(pool: &AnyPool, calendar: &str) -> Result<Vec<Event>> {
    let rows = sqlx::query(
        "SELECT id, calendar, title, starts_at, ends_at, zone, attendees_json, created_by, \
                external, series_id, created_at, updated_at \
         FROM calendar_event WHERE calendar = $1 ORDER BY starts_at ASC, id ASC",
    )
    .bind(calendar)
    .fetch_all(pool)
    .await?;
    rows.iter().map(event_from_row).collect()
}

/// Stores one event.
///
/// The call refuses an empty calendar, title, or zone. It refuses a duration
/// that is zero or negative. It refuses a slot that clashes with an event or a
/// live hold inside [`DEFAULT_BUFFER_SECS`], unless `allow_overlap` is true.
/// The audit row holds the event identifier, the calendar, the start, the end,
/// the zone, and the `allow_overlap` flag.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a refusal, and
/// [`AerieError::Storage`] when a query or a write fails.
#[allow(clippy::too_many_arguments)]
pub async fn add_event(
    pool: &AnyPool,
    calendar: &str,
    title: &str,
    starts_at: i64,
    ends_at: i64,
    zone: &str,
    attendees: &[String],
    created_by: &str,
    external: bool,
    series_id: Option<&str>,
    allow_overlap: bool,
) -> Result<Event> {
    add_event_from(
        pool,
        calendar,
        title,
        starts_at,
        ends_at,
        zone,
        attendees,
        created_by,
        external,
        series_id,
        allow_overlap,
        None,
    )
    .await
}

/// Adds one event with the identifier that a remote server gave it.
///
/// An import passes the `uid` so a second import of the same remote event is
/// refused rather than stored again. An event that this hub created passes
/// `None`, because it has no remote identifier.
///
/// # Errors
///
/// Returns every error that [`add_event`] returns, and
/// [`AerieError::Invalid`] when the calendar already holds an event with the
/// same `uid`.
#[allow(clippy::too_many_arguments)]
pub async fn add_event_from(
    pool: &AnyPool,
    calendar: &str,
    title: &str,
    starts_at: i64,
    ends_at: i64,
    zone: &str,
    attendees: &[String],
    created_by: &str,
    external: bool,
    series_id: Option<&str>,
    allow_overlap: bool,
    uid: Option<&str>,
) -> Result<Event> {
    require(calendar, "calendar")?;
    require(title, "title")?;
    require(zone, "zone")?;
    if ends_at <= starts_at {
        return Err(AerieError::Invalid(format!(
            "an event needs a positive duration; the start {starts_at} is not before the end \
             {ends_at}"
        )));
    }
    let calendar = calendar.trim();
    let title = title.trim();
    let zone = zone.trim();
    let attendees: Vec<String> = attendees
        .iter()
        .map(|address| address.trim().to_owned())
        .filter(|address| !address.is_empty())
        .collect();
    let attendees_json = serde_json::to_string(&attendees)
        .map_err(|e| AerieError::Invalid(format!("attendee list: {e}")))?;
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_unix();
    let mut tx = pool.begin().await?;
    if !allow_overlap
        && let Some(busy) =
            find_clash(&mut tx, calendar, starts_at, ends_at, DEFAULT_BUFFER_SECS).await?
    {
        tx.rollback().await?;
        return Err(busy.refusal(calendar, starts_at, ends_at, DEFAULT_BUFFER_SECS));
    }
    let inserted = sqlx::query(
        "INSERT INTO calendar_event \
             (id, calendar, title, starts_at, ends_at, zone, attendees_json, created_by, \
              external, series_id, uid, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13) \
         ON CONFLICT DO NOTHING",
    )
    .bind(&id)
    .bind(calendar)
    .bind(title)
    .bind(starts_at)
    .bind(ends_at)
    .bind(zone)
    .bind(&attendees_json)
    .bind(created_by)
    .bind(if external { 1 } else { 0 })
    .bind(series_id)
    .bind(uid)
    .bind(now)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    // The unique index over (calendar, uid) refuses a second row for one remote
    // event, and a conflict here means the event is already held.
    if inserted.rows_affected() == 0 {
        tx.rollback().await?;
        return Err(AerieError::Invalid(format!(
            "the calendar {calendar} already holds an event with the remote identifier {}",
            uid.unwrap_or("")
        )));
    }
    tx.commit().await?;
    append_audit(
        pool,
        None,
        None,
        "calendar.event_added",
        &json!({
            "id": &id,
            "calendar": calendar,
            "starts_at": starts_at,
            "ends_at": ends_at,
            "zone": zone,
            "allow_overlap": allow_overlap,
        }),
    )
    .await?;
    Ok(Event {
        id,
        calendar: calendar.to_owned(),
        title: title.to_owned(),
        starts_at,
        ends_at,
        zone: zone.to_owned(),
        attendees,
        created_by: created_by.to_owned(),
        external,
        series_id: series_id.map(ToOwned::to_owned),
        created_at: now,
        updated_at: now,
    })
}

/// Proposes up to [`MAX_SLOTS`] free slots in a working window.
///
/// The call walks the window from `day_start` in fifteen-minute steps. A slot
/// that clashes with an event or a live hold is skipped. The first slot holds
/// [`REASON_EARLIEST`], the last holds [`REASON_LATEST`], and a slot between
/// them holds [`REASON_BUFFER`].
///
/// `window` is measured in minutes from `day_start`. `day_end` caps the
/// window, so a caller can stop the walk before the next day.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty calendar or zone, a duration
/// or buffer that is not positive, an empty window, a window that is shorter
/// than the duration, a day that does not move forward, or a window with no
/// free slot. Returns [`AerieError::Storage`] when a query or a write fails.
#[allow(clippy::too_many_arguments)]
pub async fn propose(
    pool: &AnyPool,
    calendar: &str,
    day_start: i64,
    day_end: i64,
    duration_secs: i64,
    buffer_secs: Buffer,
    window: Window,
    zone: &str,
) -> Result<Proposal> {
    let (first, last) = check_bounds(
        calendar,
        day_start,
        day_end,
        duration_secs,
        buffer_secs,
        window,
        zone,
    )?;
    let calendar = calendar.trim();
    let zone = zone.trim();
    let now = now_unix();
    let mut conn = pool.acquire().await?;
    let busy = busy(&mut conn, calendar, now).await?;
    let free = free_slots(&busy, first, last, duration_secs, buffer_secs);
    if free.is_empty() {
        return Err(AerieError::Invalid(format!(
            "calendar {calendar} has no free slot of {duration_secs} seconds in the working \
             window from minute {} to minute {}",
            window.start_minute, window.end_minute
        )));
    }
    let slots = chosen_slots(&free, zone);
    let request = Request {
        calendar: calendar.to_owned(),
        zone: zone.to_owned(),
        day_start,
        day_end,
        duration_secs,
        buffer_secs,
        window,
    };
    let request_json = serde_json::to_string(&request)
        .map_err(|e| AerieError::Invalid(format!("proposal request: {e}")))?;
    let slots_json = serde_json::to_string(&slots)
        .map_err(|e| AerieError::Invalid(format!("proposal slots: {e}")))?;
    let id = uuid::Uuid::new_v4().to_string();
    let created_at = now_unix();
    sqlx::query(
        "INSERT INTO calendar_proposal (id, request_json, slots_json, created_at, chosen_hold) \
         VALUES ($1, $2, $3, $4, NULL)",
    )
    .bind(&id)
    .bind(&request_json)
    .bind(&slots_json)
    .bind(created_at)
    .execute(&mut *conn)
    .await?;
    Ok(Proposal {
        id,
        calendar: calendar.to_owned(),
        slots,
        created_at,
        chosen_hold: None,
    })
}

/// Checks the proposal's arguments and returns the first and last second it may use.
#[allow(clippy::too_many_arguments)]
fn check_bounds(
    calendar: &str,
    day_start: i64,
    day_end: i64,
    duration_secs: i64,
    buffer_secs: Buffer,
    window: Window,
    zone: &str,
) -> Result<(i64, i64)> {
    require(calendar, "calendar")?;
    require(zone, "zone")?;
    if duration_secs <= 0 {
        return Err(AerieError::Invalid(
            "a proposal needs a positive duration".to_owned(),
        ));
    }
    if buffer_secs < 0 {
        return Err(AerieError::Invalid(
            "a buffer cannot be negative".to_owned(),
        ));
    }
    if day_end <= day_start {
        return Err(AerieError::Invalid(format!(
            "the day end {day_end} is not after the day start {day_start}"
        )));
    }
    if window.is_empty() {
        return Err(AerieError::Invalid(format!(
            "the working window is empty: it starts at minute {} and ends at minute {}",
            window.start_minute, window.end_minute
        )));
    }
    let window_secs = i64::from(window.span_minutes()) * 60;
    if duration_secs > window_secs {
        return Err(AerieError::Invalid(format!(
            "a duration of {duration_secs} seconds does not fit the working window from minute \
             {} to minute {}, which holds {window_secs} seconds",
            window.start_minute, window.end_minute
        )));
    }
    let first = day_start.saturating_add(i64::from(window.start_minute) * 60);
    let last = day_start
        .saturating_add(i64::from(window.end_minute) * 60)
        .min(day_end);
    if first >= last {
        return Err(AerieError::Invalid(format!(
            "the working window falls outside the day: it starts at {first} and ends at {last}, \
             and the day ends at {day_end}. The window is measured from the day start, so the \
             day start is midnight in the zone that the slots are shown in"
        )));
    }
    Ok((first, last))
}

/// Walks the window in slot steps and returns every free slot.
fn free_slots(
    busy: &[Busy],
    first: i64,
    last: i64,
    duration_secs: i64,
    buffer_secs: Buffer,
) -> Vec<(i64, i64)> {
    let mut free = Vec::new();
    let mut candidate = first;
    while candidate.saturating_add(duration_secs) <= last {
        let ends_at = candidate + duration_secs;
        if !busy
            .iter()
            .any(|block| block.clashes(candidate, ends_at, buffer_secs))
        {
            free.push((candidate, ends_at));
        }
        candidate += SLOT_STEP_SECS;
    }
    free
}

/// Chooses the earliest, middle, and latest free slots.
fn chosen_slots(free: &[(i64, i64)], zone: &str) -> Vec<Slot> {
    let mut chosen = Vec::new();
    if free.len() <= MAX_SLOTS {
        chosen.extend(0..free.len());
    } else {
        chosen.push(0);
        chosen.push(free.len() / 2);
        chosen.push(free.len() - 1);
    }
    let last_index = chosen.len() - 1;
    chosen
        .into_iter()
        .enumerate()
        .map(|(position, index)| {
            let (starts_at, ends_at) = free[index];
            let reason = if position == 0 {
                REASON_EARLIEST
            } else if position == last_index {
                REASON_LATEST
            } else {
                REASON_BUFFER
            };
            Slot {
                starts_at,
                ends_at,
                zone: zone.to_owned(),
                reason: reason.to_owned(),
            }
        })
        .collect::<Vec<_>>()
}

/// Takes a short hold on one slot of a proposal.
///
/// The hold runs for [`HOLD_TTL_SECS`] seconds from now. The call refuses a
/// slot index that the proposal does not hold. It also refuses a slot that
/// clashes now, because a proposal is a snapshot and another writer can take
/// a slot after the read.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the proposal does not exist, and
/// [`AerieError::Invalid`] for an empty reason, an index out of range, a
/// proposal that already holds a slot, or a clash. Returns
/// [`AerieError::Storage`] when a query or a write fails.
pub async fn hold(
    pool: &AnyPool,
    proposal_id: &str,
    slot_index: usize,
    reason: &str,
) -> Result<Hold> {
    require(reason, "reason")?;
    let reason = reason.trim();
    let mut tx = pool.begin().await?;
    let row = sqlx::query(
        "SELECT request_json, slots_json, chosen_hold FROM calendar_proposal WHERE id = $1",
    )
    .bind(proposal_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| AerieError::NotFound(format!("calendar proposal {proposal_id}")))?;
    let request_json: String = row.try_get("request_json")?;
    let slots_json: String = row.try_get("slots_json")?;
    let chosen_hold: Option<String> = row.try_get("chosen_hold")?;
    if let Some(existing) = chosen_hold {
        tx.rollback().await?;
        return Err(AerieError::Invalid(format!(
            "calendar proposal {proposal_id} already holds a slot with hold {existing}"
        )));
    }
    let request: Request = serde_json::from_str(&request_json).map_err(|e| {
        AerieError::Integrity(format!(
            "the stored proposal request is not valid JSON: {e}"
        ))
    })?;
    let slots: Vec<Slot> = serde_json::from_str(&slots_json).map_err(|e| {
        AerieError::Integrity(format!("the stored proposal slots are not valid JSON: {e}"))
    })?;
    let Some(slot) = slots.get(slot_index) else {
        tx.rollback().await?;
        return Err(AerieError::Invalid(format!(
            "calendar proposal {proposal_id} has {} slots; slot {slot_index} is out of range",
            slots.len()
        )));
    };
    if let Some(busy) = find_clash(
        &mut tx,
        &request.calendar,
        slot.starts_at,
        slot.ends_at,
        request.buffer_secs,
    )
    .await?
    {
        tx.rollback().await?;
        return Err(busy.refusal(
            &request.calendar,
            slot.starts_at,
            slot.ends_at,
            request.buffer_secs,
        ));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_unix();
    let expires_at = now.saturating_add(HOLD_TTL_SECS);
    sqlx::query(
        "INSERT INTO calendar_hold \
             (id, calendar, starts_at, ends_at, zone, expires_at, released_at, reason) \
         VALUES ($1, $2, $3, $4, $5, $6, NULL, $7)",
    )
    .bind(&id)
    .bind(&request.calendar)
    .bind(slot.starts_at)
    .bind(slot.ends_at)
    .bind(&slot.zone)
    .bind(expires_at)
    .bind(reason)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE calendar_proposal SET chosen_hold = $1 WHERE id = $2")
        .bind(&id)
        .bind(proposal_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Hold {
        id,
        calendar: request.calendar,
        starts_at: slot.starts_at,
        ends_at: slot.ends_at,
        zone: slot.zone.clone(),
        expires_at,
        released_at: None,
        reason: reason.to_owned(),
    })
}

/// Releases the holds whose time has passed and returns how many it released.
///
/// This is the only deadline in the store. A hold blocks a real slot, so it
/// must stop blocking without a person and without a second write path. The
/// `expires_at` column holds the deadline, and the release is recorded in
/// `released_at`.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the update fails.
pub async fn expire(pool: &AnyPool) -> Result<u64> {
    let now = now_unix();
    let changed = sqlx::query(
        "UPDATE calendar_hold SET released_at = $1 WHERE released_at IS NULL AND expires_at <= $2",
    )
    .bind(now)
    .bind(now)
    .execute(pool)
    .await?
    .rows_affected();
    Ok(changed)
}

/// Releases one hold inside a transaction and reports whether this call did it.
///
/// A reservation that a person cancels must free its slot in the same
/// transaction that cancels it, so the release takes the caller's transaction
/// and not the pool. The first release wins, because a second one has nothing
/// left to release.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the update fails.
pub(crate) async fn release_hold(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    hold_id: &str,
) -> Result<bool> {
    let changed = sqlx::query(
        "UPDATE calendar_hold SET released_at = $1 WHERE id = $2 AND released_at IS NULL",
    )
    .bind(now_unix())
    .bind(hold_id)
    .execute(&mut **tx)
    .await?
    .rows_affected();
    Ok(changed == 1)
}

/// Reads the holds that still block a slot in one calendar.
///
/// A hold blocks while `released_at` is null and `expires_at` is in the future.
/// The order is by start.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn live_holds(pool: &AnyPool, calendar: &str) -> Result<Vec<Hold>> {
    let now = now_unix();
    let rows = sqlx::query(
        "SELECT id, calendar, starts_at, ends_at, zone, expires_at, released_at, reason \
         FROM calendar_hold \
         WHERE calendar = $1 AND released_at IS NULL AND expires_at > $2 \
         ORDER BY starts_at ASC",
    )
    .bind(calendar)
    .bind(now)
    .fetch_all(pool)
    .await?;
    rows.iter().map(hold_from_row).collect()
}

/// Reads the columns that [`Hold`] needs.
fn hold_from_row(row: &sqlx::any::AnyRow) -> Result<Hold> {
    Ok(Hold {
        id: row.try_get("id")?,
        calendar: row.try_get("calendar")?,
        starts_at: row.try_get("starts_at")?,
        ends_at: row.try_get("ends_at")?,
        zone: row.try_get("zone")?,
        expires_at: row.try_get("expires_at")?,
        released_at: row.try_get("released_at")?,
        reason: row.try_get("reason")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    const CALENDAR: &str = "example-calendar";
    const OTHER: &str = "example-calendar-two";
    const ZONE: &str = "Europe/Amsterdam";
    const AUTHOR: &str = "owner@example.invalid";
    const DAY: i64 = 1_700_000_000;
    const HOUR: i64 = 3_600;

    async fn store() -> Store {
        Store::open_memory().await.unwrap()
    }

    async fn add(pool: &AnyPool, title: &str, starts_at: i64, ends_at: i64) -> Event {
        add_event(
            pool,
            CALENDAR,
            title,
            starts_at,
            ends_at,
            ZONE,
            &["guest@example.invalid".to_owned()],
            AUTHOR,
            true,
            None,
            false,
        )
        .await
        .unwrap()
    }

    fn invalid(error: AerieError, needle: &str) {
        match error {
            AerieError::Invalid(message) => {
                assert!(message.contains(needle), "expected {needle} in {message}");
            }
            other => panic!("expected an invalid error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn an_empty_field_and_a_bad_duration_are_refused() {
        let store = store().await;
        let pool = store.pool();
        invalid(
            add_event(
                pool,
                "",
                "Dentist",
                DAY,
                DAY + HOUR,
                ZONE,
                &[],
                AUTHOR,
                false,
                None,
                false,
            )
            .await
            .unwrap_err(),
            "calendar",
        );
        invalid(
            add_event(
                pool,
                CALENDAR,
                " ",
                DAY,
                DAY + HOUR,
                ZONE,
                &[],
                AUTHOR,
                false,
                None,
                false,
            )
            .await
            .unwrap_err(),
            "title",
        );
        invalid(
            add_event(
                pool,
                CALENDAR,
                "Dentist",
                DAY,
                DAY + HOUR,
                "",
                &[],
                AUTHOR,
                false,
                None,
                false,
            )
            .await
            .unwrap_err(),
            "zone",
        );
        invalid(
            add_event(
                pool,
                CALENDAR,
                "Dentist",
                DAY + HOUR,
                DAY + HOUR,
                ZONE,
                &[],
                AUTHOR,
                false,
                None,
                false,
            )
            .await
            .unwrap_err(),
            "positive duration",
        );
    }

    #[tokio::test]
    async fn an_overlap_is_refused_and_the_message_names_the_event() {
        let store = store().await;
        let pool = store.pool();
        let clash = add(pool, "Standup", DAY + HOUR, DAY + 2 * HOUR).await;

        let error = add_event(
            pool,
            CALENDAR,
            "Retro",
            DAY + HOUR + 600,
            DAY + 3 * HOUR,
            ZONE,
            &[],
            AUTHOR,
            false,
            None,
            false,
        )
        .await
        .unwrap_err();

        match error {
            AerieError::Invalid(message) => {
                assert!(message.contains(&clash.id), "no id in {message}");
                assert!(message.contains("Standup"), "no title in {message}");
            }
            other => panic!("expected an invalid error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_buffer_clash_is_refused_on_both_sides() {
        let store = store().await;
        let pool = store.pool();
        add(pool, "Standup", DAY + HOUR, DAY + 2 * HOUR).await;

        invalid(
            check(pool, CALENDAR, DAY + 2 * HOUR + 599, DAY + 3 * HOUR, 600)
                .await
                .unwrap_err(),
            "Standup",
        );
        invalid(
            check(pool, CALENDAR, DAY + 599, DAY + HOUR, 600)
                .await
                .unwrap_err(),
            "Standup",
        );
        check(pool, CALENDAR, DAY + 2 * HOUR + 600, DAY + 3 * HOUR, 600)
            .await
            .unwrap();
        check(pool, CALENDAR, DAY - 600, DAY, 600).await.unwrap();
    }

    #[tokio::test]
    async fn an_expired_hold_does_not_clash_and_a_live_one_does() {
        let store = store().await;
        let pool = store.pool();
        let now = now_unix();
        sqlx::query(
            "INSERT INTO calendar_hold \
                 (id, calendar, starts_at, ends_at, zone, expires_at, released_at, reason) \
             VALUES ('expired', $1, $2, $3, $4, $5, NULL, 'stale')",
        )
        .bind(CALENDAR)
        .bind(DAY)
        .bind(DAY + HOUR)
        .bind(ZONE)
        .bind(now - 1)
        .execute(pool)
        .await
        .unwrap();
        check(pool, CALENDAR, DAY, DAY + 1_800, 0).await.unwrap();

        sqlx::query(
            "INSERT INTO calendar_hold \
                 (id, calendar, starts_at, ends_at, zone, expires_at, released_at, reason) \
             VALUES ('live', $1, $2, $3, $4, $5, NULL, 'team slot')",
        )
        .bind(CALENDAR)
        .bind(DAY + HOUR)
        .bind(DAY + 2 * HOUR)
        .bind(ZONE)
        .bind(now + HOLD_TTL_SECS)
        .execute(pool)
        .await
        .unwrap();

        match check(pool, CALENDAR, DAY + HOUR, DAY + 2 * HOUR, 0)
            .await
            .unwrap_err()
        {
            AerieError::Invalid(message) => {
                assert!(message.contains("live hold"), "no kind in {message}");
                assert!(message.contains("team slot"), "no reason in {message}");
            }
            other => panic!("expected an invalid error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_hold_in_another_calendar_does_not_clash() {
        let store = store().await;
        let pool = store.pool();
        add_event(
            pool,
            OTHER,
            "Other standup",
            DAY,
            DAY + HOUR,
            ZONE,
            &[],
            AUTHOR,
            false,
            None,
            false,
        )
        .await
        .unwrap();
        check(pool, CALENDAR, DAY, DAY + HOUR, 0).await.unwrap();
    }

    #[tokio::test]
    async fn a_proposal_returns_at_most_three_free_slots() {
        let store = store().await;
        let pool = store.pool();
        add(pool, "Standup", DAY + HOUR, DAY + 2 * HOUR).await;

        let proposal = propose(
            pool,
            CALENDAR,
            DAY,
            DAY + 86_400,
            1_800,
            DEFAULT_BUFFER_SECS,
            Window {
                start_minute: 9 * 60,
                end_minute: 17 * 60,
            },
            ZONE,
        )
        .await
        .unwrap();

        assert!(!proposal.slots.is_empty());
        assert!(proposal.slots.len() <= MAX_SLOTS);
        assert_eq!(proposal.slots[0].reason, REASON_EARLIEST);
        assert_eq!(
            proposal.slots.last().unwrap().reason,
            REASON_LATEST,
            "the last slot is the latest"
        );
        for slot in &proposal.slots {
            assert_eq!(slot.zone, ZONE);
            check(
                pool,
                CALENDAR,
                slot.starts_at,
                slot.ends_at,
                DEFAULT_BUFFER_SECS,
            )
            .await
            .unwrap();
        }
    }

    #[tokio::test]
    async fn a_slot_outside_the_window_is_not_proposed() {
        let store = store().await;
        let pool = store.pool();

        let proposal = propose(
            pool,
            CALENDAR,
            DAY,
            DAY + 86_400,
            1_800,
            0,
            Window {
                start_minute: 9 * 60,
                end_minute: 17 * 60,
            },
            ZONE,
        )
        .await
        .unwrap();

        let first = DAY + 9 * 60 * 60;
        let last = DAY + 17 * 60 * 60;
        for slot in &proposal.slots {
            assert!(
                slot.starts_at >= first,
                "slot {} starts before the window",
                slot.starts_at
            );
            assert!(
                slot.ends_at <= last,
                "slot {} ends after the window",
                slot.ends_at
            );
        }
    }

    #[tokio::test]
    async fn an_empty_or_short_window_is_refused() {
        let store = store().await;
        let pool = store.pool();
        invalid(
            propose(
                pool,
                CALENDAR,
                DAY,
                DAY + 86_400,
                1_800,
                0,
                Window {
                    start_minute: 600,
                    end_minute: 600,
                },
                ZONE,
            )
            .await
            .unwrap_err(),
            "window is empty",
        );
        invalid(
            propose(
                pool,
                CALENDAR,
                DAY,
                DAY + 86_400,
                9 * 60 * 60,
                0,
                Window {
                    start_minute: 9 * 60,
                    end_minute: 17 * 60,
                },
                ZONE,
            )
            .await
            .unwrap_err(),
            "does not fit",
        );
    }

    #[tokio::test]
    async fn a_hold_on_a_stale_proposal_is_refused() {
        let store = store().await;
        let pool = store.pool();
        let proposal = propose(
            pool,
            CALENDAR,
            DAY,
            DAY + 86_400,
            1_800,
            DEFAULT_BUFFER_SECS,
            Window {
                start_minute: 9 * 60,
                end_minute: 17 * 60,
            },
            ZONE,
        )
        .await
        .unwrap();
        let slot = proposal.slots[0].clone();
        add(pool, "Late meeting", slot.starts_at, slot.ends_at).await;

        match hold(pool, &proposal.id, 0, "owner asked")
            .await
            .unwrap_err()
        {
            AerieError::Invalid(message) => {
                assert!(message.contains("Late meeting"), "no title in {message}");
            }
            other => panic!("expected an invalid error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_hold_blocks_the_slot_and_an_index_out_of_range_is_refused() {
        let store = store().await;
        let pool = store.pool();
        let proposal = propose(
            pool,
            CALENDAR,
            DAY,
            DAY + 86_400,
            1_800,
            0,
            Window {
                start_minute: 9 * 60,
                end_minute: 17 * 60,
            },
            ZONE,
        )
        .await
        .unwrap();

        invalid(
            hold(pool, &proposal.id, 99, "owner asked")
                .await
                .unwrap_err(),
            "out of range",
        );

        let held = hold(pool, &proposal.id, 0, "owner asked").await.unwrap();
        assert!(held.expires_at > now_unix());
        assert!(held.released_at.is_none());
        assert!(held.is_live(now_unix()));
        assert_eq!(live_holds(pool, CALENDAR).await.unwrap().len(), 1);
        invalid(
            check(pool, CALENDAR, held.starts_at, held.ends_at, 0)
                .await
                .unwrap_err(),
            "live hold",
        );
    }

    #[tokio::test]
    async fn expire_releases_only_the_holds_past_their_time() {
        let store = store().await;
        let pool = store.pool();
        let now = now_unix();
        for (id, expires_at) in [("past", now - 10), ("future", now + HOLD_TTL_SECS)] {
            sqlx::query(
                "INSERT INTO calendar_hold \
                     (id, calendar, starts_at, ends_at, zone, expires_at, released_at, reason) \
                 VALUES ($1, $2, $3, $4, $5, $6, NULL, 'test')",
            )
            .bind(id)
            .bind(CALENDAR)
            .bind(DAY)
            .bind(DAY + HOUR)
            .bind(ZONE)
            .bind(expires_at)
            .execute(pool)
            .await
            .unwrap();
        }

        assert_eq!(expire(pool).await.unwrap(), 1);
        assert_eq!(expire(pool).await.unwrap(), 0);
        let released: Option<i64> =
            sqlx::query_scalar("SELECT released_at FROM calendar_hold WHERE id = 'past'")
                .fetch_one(pool)
                .await
                .unwrap();
        assert!(released.is_some());
        assert_eq!(live_holds(pool, CALENDAR).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_remote_event_is_stored_once() {
        let store = store().await;
        let pool = store.pool();
        add_event_from(
            pool,
            "work",
            "Standup",
            1_000,
            1_600,
            "UTC",
            &[],
            "caldav",
            false,
            None,
            true,
            Some("remote-uid-1"),
        )
        .await
        .unwrap();
        assert!(has_uid(pool, "work", "remote-uid-1").await.unwrap());
        assert!(!has_uid(pool, "work", "remote-uid-2").await.unwrap());

        let error = add_event_from(
            pool,
            "work",
            "Standup renamed",
            1_000,
            1_600,
            "UTC",
            &[],
            "caldav",
            false,
            None,
            true,
            Some("remote-uid-1"),
        )
        .await
        .unwrap_err();
        assert!(error.message().contains("remote-uid-1"), "{error}");
        assert_eq!(events(pool, "work").await.unwrap().len(), 1);

        // Two calendars may hold the same remote identifier.
        add_event_from(
            pool,
            "home",
            "Standup",
            1_000,
            1_600,
            "UTC",
            &[],
            "caldav",
            false,
            None,
            true,
            Some("remote-uid-1"),
        )
        .await
        .unwrap();
        assert_eq!(events(pool, "home").await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn an_overlap_with_allow_overlap_is_allowed_and_recorded() {
        let store = store().await;
        let pool = store.pool();
        add(pool, "Standup", DAY, DAY + HOUR).await;

        add_event(
            pool,
            CALENDAR,
            "Overlap",
            DAY + 600,
            DAY + 2 * HOUR,
            ZONE,
            &[],
            AUTHOR,
            false,
            None,
            true,
        )
        .await
        .unwrap();

        let detail: String = sqlx::query_scalar(
            "SELECT detail_json FROM audit_events WHERE action = 'calendar.event_added' \
             ORDER BY id DESC LIMIT 1",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        assert!(
            detail.contains("\"allow_overlap\":true"),
            "no flag in {detail}"
        );
        assert!(detail.contains(CALENDAR), "no calendar in {detail}");
    }
}
