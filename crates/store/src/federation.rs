//! Peer hubs: the other installations one team talks to.
//!
//! Federation is two stores that trust each other's signatures and nothing else. This
//! module is the trust: a peer is a row with a public key and a fingerprint, and a
//! message is read only when it is signed by that key, is recent, and has not been
//! seen before.
//!
//! # What is on the wire
//!
//! A message is `nonce`, `issued_at`, and `body`, with an Ed25519 signature over the
//! three. A peer's private key never crosses the wire in either direction: pairing
//! exchanges verifying keys, and a row that held a private key would be a row worth
//! stealing.
//!
//! # Three refusals, in the order they are cheap
//!
//! 1. **The peer.** Unknown, revoked, or paired for another team: refused before the
//!    signature is even checked.
//! 2. **The time.** A message more than [`WINDOW_SECS`] away from now in either
//!    direction is refused. The window is symmetric because a peer's clock can be
//!    behind as easily as ahead, and a one-sided window would refuse an honest peer
//!    whose clock runs slow.
//! 3. **The replay.** The nonce is written before the body is acted on, so the second
//!    copy of a signed request fails the primary key. A time window alone would let a
//!    patient sender replay inside it; the nonce makes the replay impossible rather
//!    than unlikely.
//!
//! The signature is checked last because it is the most expensive, and checking it
//! first would spend a verification on a stranger.

use aerie_core::{AerieError, Result, now_unix};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use sqlx::{AnyPool, Row};

/// How far from now a message may be dated.
///
/// Five minutes is long enough for a clock that has drifted and short enough that a
/// captured message is useless by the time an attacker has it. It is not the replay
/// defence: the nonce is.
pub const WINDOW_SECS: i64 = 300;

/// One paired peer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Peer {
    /// The peer identifier in this installation.
    pub id: String,
    /// The team it was paired for.
    pub team_id: String,
    /// Where it is reached.
    pub endpoint: String,
    /// Its Ed25519 verifying key, as hex.
    pub public_key: String,
    /// The SHA-256 of the key, as hex.
    pub fingerprint: String,
    /// True once it is revoked.
    pub revoked: bool,
    /// When a verified message last arrived.
    pub last_seen_at: Option<i64>,
    /// How long its requests may wait for an answer before somebody is told, in seconds.
    pub deadline_secs: i64,
}

/// The deadline a peer gets when it is paired and nobody says otherwise.
///
/// Fifteen minutes is what every peer had before a peer could carry its own: longer than a command
/// takes and shorter than a working afternoon.
pub const DEFAULT_DEADLINE_SECS: i64 = 900;

/// The shortest deadline a peer may carry.
///
/// A minute is the sweep's period, so a shorter deadline would report a request the next pass would
/// have reported anyway, and a zero would report every request the moment it is made.
pub const MIN_DEADLINE_SECS: i64 = 60;

/// True when the endpoint is safe to send a signed message to.
///
/// `https` anywhere, or plaintext to loopback. The same rule the secret providers and
/// the model providers follow, for the same reason: a signature is not a secret, but
/// the body it covers is.
fn transport_safe(endpoint: &str) -> bool {
    let rest = match endpoint.strip_prefix("https://") {
        Some(rest) => return !rest.is_empty(),
        None => endpoint.strip_prefix("http://").unwrap_or(""),
    };
    if rest.is_empty() {
        return false;
    }
    let host = rest
        .split(['/', ':', '?'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]")
}

/// Pairs one peer and returns it.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an endpoint that is not safe, a key that is not
/// a 32-byte hex string, or a key another peer already holds, and
/// [`AerieError::Storage`] when the insert fails.
pub async fn pair(
    pool: &AnyPool,
    team_id: &str,
    endpoint: &str,
    public_key: &str,
    paired_by: &str,
) -> Result<Peer> {
    pair_with_deadline(
        pool,
        team_id,
        endpoint,
        public_key,
        paired_by,
        DEFAULT_DEADLINE_SECS,
    )
    .await
}

/// Pairs one peer with a deadline of its own.
///
/// # Errors
///
/// As [`pair`], plus [`AerieError::Invalid`] for a deadline below [`MIN_DEADLINE_SECS`].
pub async fn pair_with_deadline(
    pool: &AnyPool,
    team_id: &str,
    endpoint: &str,
    public_key: &str,
    paired_by: &str,
    deadline_secs: i64,
) -> Result<Peer> {
    check_deadline(deadline_secs)?;
    let endpoint = endpoint.trim().trim_end_matches('/');
    if !transport_safe(endpoint) {
        return Err(AerieError::Invalid(format!(
            "the peer endpoint {endpoint:?} is not safe; use https, or http to a loopback address"
        )));
    }
    let key_hex = public_key.trim().to_ascii_lowercase();
    let key_bytes = aerie_core::hash::hex_decode(&key_hex)
        .map_err(|e| AerieError::Invalid(format!("the peer key is not hex: {e}")))?;
    let key: [u8; 32] = key_bytes.as_slice().try_into().map_err(|_| {
        AerieError::Invalid("a peer key is 32 bytes, which is one Ed25519 verifying key".to_owned())
    })?;
    // A key that does not parse is a key nobody can sign with, so pairing it would
    // create a peer that can never send a message that verifies.
    VerifyingKey::from_bytes(&key).map_err(|e| {
        AerieError::Invalid(format!("the peer key is not an Ed25519 verifying key: {e}"))
    })?;
    let fingerprint = aerie_core::hash::sha256_hex(&key);
    let existing: Option<String> =
        sqlx::query_scalar("SELECT id FROM peer_hubs WHERE fingerprint = $1")
            .bind(&fingerprint)
            .fetch_optional(pool)
            .await?;
    if existing.is_some() {
        return Err(AerieError::Invalid(format!(
            "a peer with the fingerprint {fingerprint} is already paired"
        )));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let paired_at = now_unix();
    sqlx::query(
        "INSERT INTO peer_hubs \
         (id, team_id, endpoint, public_key, fingerprint, paired_by, paired_at, state, \
          deadline_secs) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, 'active', $8)",
    )
    .bind(&id)
    .bind(team_id)
    .bind(endpoint)
    .bind(&key_hex)
    .bind(&fingerprint)
    .bind(paired_by)
    .bind(paired_at)
    .bind(deadline_secs)
    .execute(pool)
    .await?;
    Ok(Peer {
        id,
        team_id: team_id.to_owned(),
        endpoint: endpoint.to_owned(),
        public_key: key_hex,
        fingerprint,
        revoked: false,
        last_seen_at: None,
        deadline_secs,
    })
}

/// Refuses a deadline outside the bounds a peer may carry.
fn check_deadline(deadline_secs: i64) -> Result<()> {
    if deadline_secs < MIN_DEADLINE_SECS {
        return Err(AerieError::Invalid(format!(
            "a deadline of {deadline_secs} seconds is shorter than the {MIN_DEADLINE_SECS} a peer \
             may carry; the sweep runs once a minute"
        )));
    }
    Ok(())
}

/// Sets how long one peer's requests may wait, and returns the peer.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a deadline below [`MIN_DEADLINE_SECS`], and
/// [`AerieError::NotFound`] when no peer has that identifier.
pub async fn set_deadline(pool: &AnyPool, peer_id: &str, deadline_secs: i64) -> Result<Peer> {
    check_deadline(deadline_secs)?;
    let changed = sqlx::query("UPDATE peer_hubs SET deadline_secs = $2 WHERE id = $1")
        .bind(peer_id)
        .bind(deadline_secs)
        .execute(pool)
        .await?
        .rows_affected();
    if changed == 0 {
        return Err(AerieError::NotFound(format!("the peer {peer_id}")));
    }
    self::peer(pool, peer_id).await
}

/// Returns the peers of one team.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a query fails.
pub async fn peers(pool: &AnyPool, team_id: &str) -> Result<Vec<Peer>> {
    let rows = sqlx::query(
        "SELECT id, team_id, endpoint, public_key, fingerprint, state, last_seen_at, \
                deadline_secs \
         FROM peer_hubs WHERE team_id = $1 ORDER BY paired_at, id",
    )
    .bind(team_id)
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_peer).collect()
}

/// Returns every peer that is still paired, across teams, in identifier order.
///
/// The window asks this to fill the one field a person should not have to type from memory: a
/// fingerprint is long, and a typo in it is a request that reaches nobody.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn paired(pool: &AnyPool) -> Result<Vec<Peer>> {
    let rows = sqlx::query(
        "SELECT id, team_id, endpoint, public_key, fingerprint, state, last_seen_at, \
                deadline_secs \
         FROM peer_hubs WHERE state = 'active' ORDER BY id",
    )
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_peer).collect()
}

/// Returns one peer by its identifier, revoked or not.
///
/// The sender needs the endpoint and the state, and it needs them for a peer it is about
/// to talk to, so this does not filter on state: [`crate::federation::revoke`] leaves the
/// row, and a sender must be able to read the row in order to say "revoked" rather than
/// "unknown".
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no peer has that identifier, and
/// [`AerieError::Storage`] when the query fails.
pub async fn peer(pool: &AnyPool, peer_id: &str) -> Result<Peer> {
    let row = sqlx::query(
        "SELECT id, team_id, endpoint, public_key, fingerprint, state, last_seen_at, \
                deadline_secs \
         FROM peer_hubs WHERE id = $1",
    )
    .bind(peer_id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AerieError::NotFound(format!("peer {peer_id}")))?;
    row_to_peer(&row)
}

/// One piece of work this installation asked a peer to run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Outbound {
    /// The row identifier here.
    pub id: String,
    /// The peer it was asked of.
    pub peer_hub_id: String,
    /// The identifier this side minted for the request.
    pub origin_job: String,
    /// The peer's own job identifier, when the answer accepted the work.
    pub remote_job: Option<String>,
    /// The message kind, so a log does not have to parse `body_json`.
    pub kind: String,
    /// True when the peer accepted the work.
    pub accepted: bool,
    /// True when the peer has since reported what the job did.
    pub answered: bool,
    /// The peer's sentence when it refused.
    pub detail: Option<String>,
    /// When the request was answered.
    pub created_at: i64,
}

/// Records one answered delegation.
///
/// The answer is the peer's JSON. A body with `remote_job` was accepted; a body with
/// `refused` was not, and its sentence is kept. Anything else is an answer this
/// installation does not understand, and that is an error rather than a row: writing a
/// row with a state nobody decided would make an unreadable answer look like a decision.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the answer is neither an acceptance nor a
/// refusal, and [`AerieError::Storage`] when the insert fails.
pub async fn record_outbound(
    pool: &AnyPool,
    peer_hub_id: &str,
    origin_job: &str,
    kind: &str,
    body_json: &str,
    answer: &serde_json::Value,
) -> Result<Outbound> {
    let (accepted, remote_job, detail) = match answer.get("refused") {
        Some(refusal) => (
            false,
            None,
            Some(refusal.as_str().unwrap_or("the peer refused").to_owned()),
        ),
        None => match answer.get("job").and_then(serde_json::Value::as_str) {
            Some(job) => (true, Some(job.to_owned()), None),
            None => {
                return Err(AerieError::Invalid(format!(
                    "the peer's answer is neither an acceptance nor a refusal: {answer}"
                )));
            }
        },
    };
    let id = uuid::Uuid::new_v4().to_string();
    let created_at = now_unix();
    sqlx::query(
        "INSERT INTO peer_jobs \
         (id, peer_hub_id, origin_job, remote_job, kind, body_json, state, detail, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(&id)
    .bind(peer_hub_id)
    .bind(origin_job)
    .bind(remote_job.as_deref())
    .bind(kind)
    .bind(body_json)
    .bind(if accepted { "accepted" } else { "refused" })
    .bind(detail.as_deref())
    .bind(created_at)
    .execute(pool)
    .await?;
    Ok(Outbound {
        id,
        peer_hub_id: peer_hub_id.to_owned(),
        origin_job: origin_job.to_owned(),
        remote_job,
        kind: kind.to_owned(),
        accepted,
        // A request is answered when a result arrives, and that cannot have happened for a
        // request that was just written.
        answered: false,
        detail,
        created_at,
    })
}

/// Returns the peer a message named, by the fingerprint of its key.
///
/// The handler verifies a message and then acts on it, and both need the row. Looking it up
/// twice is cheap and keeps the two decisions separate: [`verify`] decides whether the
/// message may be read, and this decides who is reading.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] for a fingerprint that names no peer.
pub async fn peer_by_fingerprint(pool: &AnyPool, fingerprint: &str) -> Result<Peer> {
    let fingerprint = fingerprint.trim().to_ascii_lowercase();
    let row = sqlx::query(
        "SELECT id, team_id, endpoint, public_key, fingerprint, state, last_seen_at, \
                deadline_secs \
         FROM peer_hubs WHERE fingerprint = $1",
    )
    .bind(&fingerprint)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| {
        AerieError::NotFound(format!("a paired peer with the fingerprint {fingerprint}"))
    })?;
    row_to_peer(&row)
}

/// One job a peer asked this installation to run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Delegation {
    /// The local job.
    pub job_id: String,
    /// The row for the asking hub, when there is one.
    pub peer_hub_id: Option<String>,
    /// The key that signed the request.
    pub sender_fingerprint: String,
    /// The asking hub's identifier for the work.
    pub origin_job: String,
    /// When the answer was delivered, which is absent when it was not.
    pub answered_at: Option<i64>,
}

/// Records that one local job was delegated in, and who asked.
///
/// `peer_hub_id` is absent when this installation holds no row for the asking hub, which
/// happens when pairing went one way. The answer then has nowhere to go, and saying so in
/// the row is better than refusing the work: the work was asked for by a hub whose key is
/// paired, and the missing half is the reply.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the insert fails, including when the job already has
/// a delegation, because one job has one origin.
pub async fn record_delegation(
    pool: &AnyPool,
    job_id: &str,
    peer_hub_id: Option<&str>,
    sender_fingerprint: &str,
    origin_job: &str,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO delegated_jobs \
         (job_id, peer_hub_id, sender_fingerprint, origin_job, created_at) \
         VALUES ($1, $2, $3, $4, $5)",
    )
    .bind(job_id)
    .bind(peer_hub_id)
    .bind(sender_fingerprint.trim().to_ascii_lowercase())
    .bind(origin_job)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// Returns the delegation for one local job, when it was delegated in.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn delegation_for(pool: &AnyPool, job_id: &str) -> Result<Option<Delegation>> {
    let row = sqlx::query(
        "SELECT job_id, peer_hub_id, sender_fingerprint, origin_job, answered_at \
         FROM delegated_jobs WHERE job_id = $1",
    )
    .bind(job_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(Delegation {
        job_id: row.try_get("job_id")?,
        peer_hub_id: row.try_get("peer_hub_id")?,
        sender_fingerprint: row.try_get("sender_fingerprint")?,
        origin_job: row.try_get("origin_job")?,
        answered_at: row.try_get("answered_at")?,
    }))
}

/// Records that the answer to one delegation was delivered.
///
/// Written after the peer answered, and only then: a failed send is not an answer, and a row
/// that claimed one would stop the retry that is the only thing that can fix it.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the update fails.
pub async fn mark_answered(pool: &AnyPool, job_id: &str) -> Result<()> {
    sqlx::query("UPDATE delegated_jobs SET answered_at = $2 WHERE job_id = $1")
        .bind(job_id)
        .bind(now_unix())
        .execute(pool)
        .await?;
    Ok(())
}

/// Returns the delegations whose answer has not been delivered, oldest first.
///
/// A job that has not ended yet is not in the list: there is nothing to report. The job's
/// terminal state is the filter rather than a time, because "waiting for a job to finish" and
/// "owing an answer for a job that finished" are different things and only the second is a
/// failure to send.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn unanswered(pool: &AnyPool) -> Result<Vec<Delegation>> {
    let rows = sqlx::query(
        "SELECT d.job_id, d.peer_hub_id, d.sender_fingerprint, d.origin_job, d.answered_at \
         FROM delegated_jobs d JOIN jobs j ON j.id = d.job_id \
         WHERE d.answered_at IS NULL AND d.peer_hub_id IS NOT NULL \
           AND j.status IN ('exited', 'failed', 'cancelled') \
         ORDER BY d.created_at, d.job_id",
    )
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(Delegation {
                job_id: row.try_get("job_id")?,
                peer_hub_id: row.try_get("peer_hub_id")?,
                sender_fingerprint: row.try_get("sender_fingerprint")?,
                origin_job: row.try_get("origin_job")?,
                answered_at: row.try_get("answered_at")?,
            })
        })
        .collect()
}

/// The answer one peer gave to one request.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JobResult {
    /// The asking side's identifier.
    pub origin_job: String,
    /// The peer's identifier for the job.
    pub remote_job: Option<String>,
    /// The peer's own status word.
    pub status: String,
    /// The exit code, when the peer's status has one.
    pub exit_code: Option<i64>,
    /// The signal that ended it, when one did.
    pub signal: Option<i64>,
    /// The reason the peer gave, when it gave one.
    pub reason: Option<String>,
    /// The newest bytes of the job's standard output.
    pub output_tail: String,
    /// True when the peer cut the output to fit the message.
    pub truncated: bool,
    /// When the answer arrived, as the caller recorded it.
    pub received_at: i64,
}

/// Records the answer to one delegated request.
///
/// The request is found by the peer's own job identifier, because that is what the peer
/// knows. An answer that names no request is refused: this installation keeps one record per
/// question it asked, and a result with no question is either a mistake or a message from a
/// peer that never had work here.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no request matches,
/// [`AerieError::PolicyDenied`] when the request already has an answer, and
/// [`AerieError::Storage`] when a query fails.
pub async fn record_result(pool: &AnyPool, peer_hub_id: &str, result: &JobResult) -> Result<()> {
    let remote_job = result.remote_job.as_deref().unwrap_or_default();
    if remote_job.is_empty() {
        return Err(AerieError::Invalid(
            "an answer names the peer's job identifier".to_owned(),
        ));
    }
    let peer_job_id: Option<String> =
        sqlx::query_scalar("SELECT id FROM peer_jobs WHERE peer_hub_id = $1 AND remote_job = $2")
            .bind(peer_hub_id)
            .bind(remote_job)
            .fetch_optional(pool)
            .await?;
    let peer_job_id = peer_job_id.ok_or_else(|| {
        AerieError::NotFound(format!(
            "a request this installation made to peer {peer_hub_id} that job {remote_job} answers"
        ))
    })?;
    let inserted = sqlx::query(
        "INSERT INTO peer_job_results \
         (peer_job_id, status, exit_code, signal, reason, output_tail, truncated, received_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) \
         ON CONFLICT (peer_job_id) DO NOTHING",
    )
    .bind(&peer_job_id)
    .bind(&result.status)
    .bind(result.exit_code)
    .bind(result.signal)
    .bind(result.reason.as_deref())
    .bind(&result.output_tail)
    .bind(i64::from(result.truncated))
    .bind(result.received_at)
    .execute(pool)
    .await?;
    if inserted.rows_affected() != 1 {
        return Err(AerieError::PolicyDenied(format!(
            "the request that job {remote_job} answers already has a result, so this is a              second one"
        )));
    }
    Ok(())
}

/// One request that has waited longer than its deadline for an answer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Overdue {
    /// The request row.
    pub peer_job_id: String,
    /// The peer it was asked of.
    pub peer_hub_id: String,
    /// The identifier this side minted.
    pub origin_job: String,
    /// The peer's job identifier.
    pub remote_job: Option<String>,
    /// When the request was made.
    pub created_at: i64,
    /// The deadline the peer that owns it carries, in seconds.
    pub deadline_secs: i64,
}

/// Returns the requests that have waited past their deadline and have not been reported.
///
/// The filter is a request the peer accepted, whose answer has not arrived, and whose
/// `overdue_notified_at` is null. A refused request is not waiting for anything, and a request
/// that was already reported is not reported again: the deadline is a report to a person, not
/// a timer that fires for ever.
///
/// `deadline_secs` is a parameter rather than a constant because the value is a policy about
/// this installation and not a property of the schema.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn overdue(pool: &AnyPool, now: i64) -> Result<Vec<Overdue>> {
    // The comparison is per row, against the peer that owns the request. One clock for every peer
    // is what §7.49.151 had, and it means a peer in the same rack is reported while it is working
    // or a slow one is left silent for a quarter of an hour.
    let rows = sqlx::query(
        "SELECT j.id, j.peer_hub_id, j.origin_job, j.remote_job, j.created_at, \
                p.deadline_secs \
         FROM peer_jobs j \
         JOIN peer_hubs p ON p.id = j.peer_hub_id \
         LEFT JOIN peer_job_results r ON r.peer_job_id = j.id \
         WHERE j.state = 'accepted' AND j.remote_job IS NOT NULL AND r.peer_job_id IS NULL \
           AND j.overdue_notified_at IS NULL AND j.created_at <= $1 - p.deadline_secs \
         ORDER BY j.created_at, j.id",
    )
    .bind(now)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(Overdue {
                peer_job_id: row.try_get("id")?,
                peer_hub_id: row.try_get("peer_hub_id")?,
                origin_job: row.try_get("origin_job")?,
                remote_job: row.try_get("remote_job")?,
                created_at: row.try_get("created_at")?,
                deadline_secs: row.try_get("deadline_secs")?,
            })
        })
        .collect()
}

/// Records that one overdue request was reported, and returns whether this call wrote it.
///
/// The update is conditional on the column being null, so two sweeps that see the same request
/// cannot both report it: the loser affects no rows and returns false.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the update fails.
pub async fn mark_overdue(pool: &AnyPool, peer_job_id: &str, now: i64) -> Result<bool> {
    let changed = sqlx::query(
        "UPDATE peer_jobs SET overdue_notified_at = $2 \
         WHERE id = $1 AND overdue_notified_at IS NULL",
    )
    .bind(peer_job_id)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(changed.rows_affected() == 1)
}

/// Returns the answers one peer has given, newest first.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn results(pool: &AnyPool, peer_hub_id: &str) -> Result<Vec<JobResult>> {
    let rows = sqlx::query(
        "SELECT r.status, r.exit_code, r.signal, r.reason, r.output_tail, r.truncated, \
                r.received_at, j.origin_job, j.remote_job \
         FROM peer_job_results r JOIN peer_jobs j ON j.id = r.peer_job_id \
         WHERE j.peer_hub_id = $1 ORDER BY r.received_at DESC, r.peer_job_id DESC",
    )
    .bind(peer_hub_id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(JobResult {
                origin_job: row.try_get("origin_job")?,
                remote_job: row.try_get("remote_job")?,
                status: row.try_get("status")?,
                exit_code: row.try_get("exit_code")?,
                signal: row.try_get("signal")?,
                reason: row.try_get("reason")?,
                output_tail: row.try_get("output_tail")?,
                truncated: row.try_get::<i64, _>("truncated")? != 0,
                received_at: row.try_get("received_at")?,
            })
        })
        .collect()
}

/// Returns what this installation asked one peer, newest first.
///
/// "Newest first" is by a column that counts seconds, so two rows written in the same
/// second have no order between them. A caller that needs one must sort by something the
/// schema can provide.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn outbound(pool: &AnyPool, peer_hub_id: &str) -> Result<Vec<Outbound>> {
    let rows = sqlx::query(
        // The cast is not decoration. `r.peer_job_id IS NOT NULL` is a 0 or 1 in SQLite and a
        // BOOLEAN in Postgres, so reading the column as `i64` worked on one dialect and failed on
        // the other with a type mismatch that names the column and not the expression.
        "SELECT j.id, j.peer_hub_id, j.origin_job, j.remote_job, j.kind, j.state, j.detail, \
                j.created_at, \
                CAST(CASE WHEN r.peer_job_id IS NOT NULL THEN 1 ELSE 0 END AS BIGINT) AS answered \
         FROM peer_jobs j LEFT JOIN peer_job_results r ON r.peer_job_id = j.id \
         WHERE j.peer_hub_id = $1 ORDER BY j.created_at DESC, j.id DESC",
    )
    .bind(peer_hub_id)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let state: String = row.try_get("state")?;
            Ok(Outbound {
                id: row.try_get("id")?,
                peer_hub_id: row.try_get("peer_hub_id")?,
                origin_job: row.try_get("origin_job")?,
                remote_job: row.try_get("remote_job")?,
                kind: row.try_get("kind")?,
                accepted: state == "accepted",
                answered: row.try_get::<i64, _>("answered")? != 0,
                detail: row.try_get("detail")?,
                created_at: row.try_get("created_at")?,
            })
        })
        .collect()
}

/// Revokes one peer.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no active peer has that identifier.
pub async fn revoke(pool: &AnyPool, peer_id: &str) -> Result<()> {
    let changed =
        sqlx::query("UPDATE peer_hubs SET state = 'revoked' WHERE id = $1 AND state = 'active'")
            .bind(peer_id)
            .execute(pool)
            .await?;
    if changed.rows_affected() != 1 {
        return Err(AerieError::NotFound(format!("an active peer {peer_id}")));
    }
    Ok(())
}

/// Verifies one message from one peer and records the nonce.
///
/// # The sender is named by its fingerprint
///
/// A message says which key signed it, and the row is found by the SHA-256 of that key.
/// A row identifier would not work: it is this installation's name for the peer, and
/// the peer cannot know it. A fingerprint is computable on both sides from the keys
/// that pairing already exchanged, so a peer can address a message to an installation
/// it has never heard from, and the pairing stays a single exchange in each direction.
///
/// # The order is the point
///
/// The peer is checked before anything expensive, the time before the signature, and
/// the nonce is written only once everything else has passed. A nonce written before
/// the signature check would let an unauthenticated sender burn a nonce and deny the
/// real message that follows.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] for a fingerprint that names no peer,
/// [`AerieError::PolicyDenied`] for a revoked peer or a replayed nonce,
/// [`AerieError::Invalid`] for a stale message or a signature that does not verify.
pub async fn verify(
    pool: &AnyPool,
    fingerprint: &str,
    nonce: &str,
    issued_at: i64,
    body: &str,
    signature: &str,
    now: i64,
) -> Result<()> {
    let fingerprint = fingerprint.trim().to_ascii_lowercase();
    // The fingerprint is unique across the table, so this names at most one row.
    let row = sqlx::query("SELECT id, public_key, state FROM peer_hubs WHERE fingerprint = $1")
        .bind(&fingerprint)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| {
            AerieError::NotFound(format!("a paired peer with the fingerprint {fingerprint}"))
        })?;
    let peer_id: String = row.try_get("id")?;
    let state: String = row.try_get("state")?;
    if state != "active" {
        return Err(AerieError::PolicyDenied(format!(
            "the peer {fingerprint} is revoked"
        )));
    }
    let nonce = nonce.trim();
    if nonce.is_empty() {
        return Err(AerieError::Invalid(
            "a peer message carries a nonce".to_owned(),
        ));
    }
    let drift = issued_at.saturating_sub(now).saturating_abs();
    if drift > WINDOW_SECS {
        return Err(AerieError::Invalid(format!(
            "the message is {drift} seconds from now, and the window is {WINDOW_SECS}"
        )));
    }
    let key_hex: String = row.try_get("public_key")?;
    let key_bytes = aerie_core::hash::hex_decode(&key_hex)
        .map_err(|e| AerieError::Storage(format!("the stored peer key is not hex: {e}")))?;
    let key: [u8; 32] = key_bytes
        .as_slice()
        .try_into()
        .map_err(|_| AerieError::Storage("the stored peer key is not 32 bytes".to_owned()))?;
    let verifying = VerifyingKey::from_bytes(&key)
        .map_err(|e| AerieError::Storage(format!("the stored peer key is unusable: {e}")))?;
    let signature_bytes = aerie_core::hash::hex_decode(signature.trim())
        .map_err(|e| AerieError::Invalid(format!("the signature is not hex: {e}")))?;
    let signature_bytes: [u8; 64] = signature_bytes
        .as_slice()
        .try_into()
        .map_err(|_| AerieError::Invalid("a signature is 64 bytes".to_owned()))?;
    let signature = Signature::from_bytes(&signature_bytes);
    verifying
        .verify(signed_bytes(nonce, issued_at, body).as_slice(), &signature)
        .map_err(|_| {
            AerieError::Invalid(format!(
                "the message from {peer_id} is not signed by the key it was paired with"
            ))
        })?;
    // The nonce is written last, and the primary key is the replay defence: a second
    // message with the same nonce fails here rather than being read twice.
    let inserted = sqlx::query(
        "INSERT INTO peer_messages (peer_hub_id, nonce, received_at) VALUES ($1, $2, $3) \
         ON CONFLICT (peer_hub_id, nonce) DO NOTHING",
    )
    .bind(&peer_id)
    .bind(nonce)
    .bind(now)
    .execute(pool)
    .await?;
    if inserted.rows_affected() != 1 {
        return Err(AerieError::PolicyDenied(format!(
            "the nonce {nonce:?} was already used, so this message is a replay"
        )));
    }
    sqlx::query("UPDATE peer_hubs SET last_seen_at = $2 WHERE id = $1")
        .bind(&peer_id)
        .bind(now)
        .execute(pool)
        .await?;
    Ok(())
}

/// The bytes a peer signs.
///
/// The three fields are joined with newlines and the result is what an Ed25519
/// signature covers. The function is public so a peer implementation can produce the
/// same bytes, and it is the only place the shape is decided.
#[must_use]
pub fn signed_bytes(nonce: &str, issued_at: i64, body: &str) -> Vec<u8> {
    format!("{nonce}\n{issued_at}\n{body}").into_bytes()
}

fn row_to_peer(row: &sqlx::any::AnyRow) -> Result<Peer> {
    let state: String = row.try_get("state")?;
    Ok(Peer {
        id: row.try_get("id")?,
        team_id: row.try_get("team_id")?,
        endpoint: row.try_get("endpoint")?,
        public_key: row.try_get("public_key")?,
        fingerprint: row.try_get("fingerprint")?,
        revoked: state == "revoked",
        last_seen_at: row.try_get("last_seen_at")?,
        deadline_secs: row.try_get("deadline_secs")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    use ed25519_dalek::{Signer, SigningKey};

    /// A team, a peer's key pair, and the paired row.
    async fn fixture() -> (Store, String, SigningKey, Peer) {
        let store = Store::open_memory().await.unwrap();
        let owner = crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let actor = owner.user_id.to_string();
        let team = crate::teams::create(store.pool(), "Lab", "lab", &actor)
            .await
            .unwrap();
        let signing = SigningKey::from_bytes(&[7u8; 32]);
        let public = aerie_core::hash::hex_encode(signing.verifying_key().as_bytes());
        let peer = pair(store.pool(), &team, "https://peer.example", &public, &actor)
            .await
            .unwrap();
        (store, team, signing, peer)
    }

    /// One active machine, because a job names one.
    async fn machine_fixture(store: &Store) -> (String, String) {
        let owner = crate::users::get(store.pool(), "owner")
            .await
            .unwrap()
            .unwrap();
        let machine = uuid::Uuid::new_v4().to_string();
        crate::jobs::ensure_local_machine(store.pool(), &machine)
            .await
            .unwrap();
        (owner.id.to_string(), machine)
    }

    /// Signs one message the way a peer would.
    fn sign(signing: &SigningKey, nonce: &str, issued_at: i64, body: &str) -> String {
        let signature = signing.sign(&signed_bytes(nonce, issued_at, body));
        aerie_core::hash::hex_encode(&signature.to_bytes())
    }

    #[tokio::test]
    async fn a_signed_message_is_accepted_once_and_its_nonce_cannot_repeat() {
        let (store, _team, signing, peer) = fixture().await;
        let now = now_unix();
        let body = r#"{"kind":"ping"}"#;
        let signature = sign(&signing, "nonce-1", now, body);
        verify(
            store.pool(),
            &peer.fingerprint,
            "nonce-1",
            now,
            body,
            &signature,
            now,
        )
        .await
        .unwrap();
        // The same message again is a replay, not a second delivery.
        let refused = verify(
            store.pool(),
            &peer.fingerprint,
            "nonce-1",
            now,
            body,
            &signature,
            now,
        )
        .await;
        let error = refused.expect_err("a replayed message was accepted");
        assert_eq!(error.code(), "policy_denied", "{}", error.message());
        // And a different nonce on the same body is a new message.
        let signature = sign(&signing, "nonce-2", now, body);
        verify(
            store.pool(),
            &peer.fingerprint,
            "nonce-2",
            now,
            body,
            &signature,
            now,
        )
        .await
        .unwrap();
        let last = peers(store.pool(), &_team).await.unwrap()[0].last_seen_at;
        assert_eq!(last, Some(now), "the peer's last seen was not recorded");
        store.close().await;
    }

    #[tokio::test]
    async fn a_body_that_was_changed_after_signing_is_refused() {
        let (store, _team, signing, peer) = fixture().await;
        let now = now_unix();
        let signature = sign(&signing, "nonce-1", now, r#"{"kind":"ping"}"#);
        let refused = verify(
            store.pool(),
            &peer.fingerprint,
            "nonce-1",
            now,
            r#"{"kind":"run","argv":["rm","-rf","/"]}"#,
            &signature,
            now,
        )
        .await;
        let error = refused.expect_err("a tampered body verified");
        assert!(
            error.message().contains("not signed by the key"),
            "the refusal says something else: {}",
            error.message()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_message_from_another_key_is_refused() {
        let (store, _team, _signing, peer) = fixture().await;
        let now = now_unix();
        let impostor = SigningKey::from_bytes(&[9u8; 32]);
        let signature = sign(&impostor, "nonce-1", now, "{}");
        let refused = verify(
            store.pool(),
            &peer.fingerprint,
            "nonce-1",
            now,
            "{}",
            &signature,
            now,
        )
        .await;
        assert!(refused.is_err(), "an impostor's signature verified");
        store.close().await;
    }

    #[tokio::test]
    async fn a_message_outside_the_window_is_refused_in_either_direction() {
        let (store, _team, signing, peer) = fixture().await;
        let now = now_unix();
        for issued_at in [now - WINDOW_SECS - 1, now + WINDOW_SECS + 1] {
            let signature = sign(&signing, &format!("nonce-{issued_at}"), issued_at, "{}");
            let refused = verify(
                store.pool(),
                &peer.fingerprint,
                &format!("nonce-{issued_at}"),
                issued_at,
                "{}",
                &signature,
                now,
            )
            .await;
            assert!(
                refused.is_err(),
                "a message dated {issued_at} was accepted at {now}"
            );
        }
        store.close().await;
    }

    #[tokio::test]
    async fn a_revoked_peer_is_refused_before_its_signature_is_checked() {
        let (store, _team, signing, peer) = fixture().await;
        let now = now_unix();
        revoke(store.pool(), &peer.id).await.unwrap();
        let signature = sign(&signing, "nonce-1", now, "{}");
        let refused = verify(
            store.pool(),
            &peer.fingerprint,
            "nonce-1",
            now,
            "{}",
            &signature,
            now,
        )
        .await;
        let error = refused.expect_err("a revoked peer was read");
        assert!(
            error.message().contains("revoked"),
            "the refusal says something else: {}",
            error.message()
        );
        // The row is kept, because the audit chain points at it.
        assert!(peers(store.pool(), &_team).await.unwrap()[0].revoked);
        store.close().await;
    }

    #[tokio::test]
    async fn a_delegation_remembers_who_asked_and_whether_a_reply_is_possible() {
        let (store, _team, _signing, paired) = fixture().await;
        let (_owner, machine) = machine_fixture(&store).await;
        let job = crate::jobs::NewJob {
            machine_id: &machine,
            conversation_id: None,
            argv: &["uname".to_owned()],
            cwd: "/tmp",
            env_json: "{}",
            risk_class: "R0",
            network_policy: "none",
            requested_by: None,
            container: None,
            secrets_json: "[]",
        };
        let with_reply = uuid::Uuid::new_v4().to_string();
        crate::jobs::create_job(store.pool(), &job, &with_reply)
            .await
            .unwrap();
        record_delegation(
            store.pool(),
            &with_reply,
            Some(&paired.id),
            &paired.fingerprint,
            "origin-1",
        )
        .await
        .unwrap();
        let found = delegation_for(store.pool(), &with_reply)
            .await
            .unwrap()
            .expect("the delegation was not recorded");
        assert_eq!(found.peer_hub_id.as_deref(), Some(paired.id.as_str()));
        assert_eq!(found.origin_job, "origin-1");

        // A hub this installation never paired back has no row, and that is recorded rather
        // than invented: the work runs and the answer has no address.
        let no_reply = uuid::Uuid::new_v4().to_string();
        crate::jobs::create_job(store.pool(), &job, &no_reply)
            .await
            .unwrap();
        record_delegation(
            store.pool(),
            &no_reply,
            None,
            &aerie_core::hash::sha256_hex(&[2u8; 32]),
            "origin-2",
        )
        .await
        .unwrap();
        let found = delegation_for(store.pool(), &no_reply)
            .await
            .unwrap()
            .unwrap();
        assert!(found.peer_hub_id.is_none());
        assert_eq!(found.origin_job, "origin-2");

        // One job has one origin.
        let twice = record_delegation(
            store.pool(),
            &with_reply,
            Some(&paired.id),
            &paired.fingerprint,
            "origin-3",
        )
        .await;
        assert!(twice.is_err(), "a job was delegated twice");

        // A job nobody delegated has no delegation, and that is not an error.
        assert!(
            delegation_for(store.pool(), "no-such-job")
                .await
                .unwrap()
                .is_none()
        );
        store.close().await;
    }

    /// The actor a team needs, on a server the other `_on_postgres` tests share.
    ///
    /// Bootstrap creates the one default workspace, so a second call cannot succeed; the two
    /// tests that need an owner race each other, so a failed bootstrap reads the owner the other
    /// one wrote instead of failing on a constraint that is doing its job.
    async fn first_owner(store: &Store) -> String {
        let read = || async {
            sqlx::query_scalar("SELECT id FROM users ORDER BY created_at, id LIMIT 1")
                .fetch_optional(store.pool())
                .await
                .unwrap()
        };
        if let Some(id) = read().await {
            return id;
        }
        match crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home").await {
            Ok(owner) => owner.user_id.to_string(),
            Err(_) => read().await.expect("an owner exists and cannot be read"),
        }
    }

    /// The outbound list on a real server.
    ///
    /// `r.peer_job_id IS NOT NULL AS answered` is an integer in SQLite and a BOOLEAN in
    /// Postgres, so the row decoded on one dialect and failed on the other with a type
    /// mismatch — and the smoke run, not a test, is what found it. The query now casts
    /// the expression; this is the test that would have caught it.
    #[tokio::test]
    async fn the_outbound_list_decodes_on_postgres() {
        let Ok(url) = std::env::var("AERIE_PG_TEST") else {
            return;
        };
        let store = Store::open_url(&url, 5).await.unwrap();
        let unique = uuid::Uuid::new_v4().to_string();
        // The server is shared with the other `_on_postgres` tests and `bootstrap_owner` creates
        // the one default workspace, so a second call cannot succeed. Any owner is an actor for a
        // team, so the first one wins and the rest reuse it.
        let actor = first_owner(&store).await;
        let team = crate::teams::create(
            store.pool(),
            "Lab",
            &format!("lab-{}", &unique[..8]),
            &actor,
        )
        .await
        .unwrap();
        let signing = SigningKey::from_bytes(&[7u8; 32]);
        let public = aerie_core::hash::hex_encode(signing.verifying_key().as_bytes());
        let peer = pair(store.pool(), &team, "https://peer.example", &public, &actor)
            .await
            .unwrap();
        record_outbound(
            store.pool(),
            &peer.id,
            "origin-pg",
            "job.run",
            "{}",
            &serde_json::json!({"job": "remote-1"}),
        )
        .await
        .unwrap();
        let waiting = outbound(store.pool(), &peer.id).await.unwrap();
        assert_eq!(waiting.len(), 1);
        assert!(!waiting[0].answered, "a fresh request has no answer");

        record_result(
            store.pool(),
            &peer.id,
            &JobResult {
                origin_job: "origin-pg".to_owned(),
                remote_job: Some("remote-1".to_owned()),
                status: "exited".to_owned(),
                exit_code: Some(0),
                signal: None,
                reason: None,
                output_tail: String::new(),
                truncated: false,
                received_at: now_unix(),
            },
        )
        .await
        .unwrap();
        let answered = outbound(store.pool(), &peer.id).await.unwrap();
        assert!(
            answered[0].answered,
            "the answered flag is a number in one dialect and a boolean in the other"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_request_past_its_deadline_is_reported_once_and_a_refusal_is_never_reported() {
        let (store, _team, _signing, paired) = fixture().await;
        let answered = record_outbound(
            store.pool(),
            &paired.id,
            "origin-answered",
            "job.run",
            "{}",
            &serde_json::json!({"job": "remote-1"}),
        )
        .await
        .unwrap();
        record_result(
            store.pool(),
            &paired.id,
            &JobResult {
                origin_job: "origin-answered".to_owned(),
                remote_job: Some("remote-1".to_owned()),
                status: "exited".to_owned(),
                exit_code: Some(0),
                signal: None,
                reason: None,
                output_tail: String::new(),
                truncated: false,
                received_at: now_unix(),
            },
        )
        .await
        .unwrap();
        assert!(!answered.answered, "a fresh request claimed an answer");
        let waiting = record_outbound(
            store.pool(),
            &paired.id,
            "origin-waiting",
            "job.run",
            "{}",
            &serde_json::json!({"job": "remote-2"}),
        )
        .await
        .unwrap();
        let refused = record_outbound(
            store.pool(),
            &paired.id,
            "origin-refused",
            "job.run",
            "{}",
            &serde_json::json!({"refused": "not here"}),
        )
        .await
        .unwrap();
        assert!(!refused.accepted);

        let now = now_unix();
        // Nothing is past its deadline yet: every row was written this second.
        assert!(overdue(store.pool(), now).await.unwrap().is_empty());

        let late = overdue(store.pool(), now + 901).await.unwrap();
        assert_eq!(late.len(), 1, "the overdue list is wrong: {late:?}");
        assert_eq!(late[0].origin_job, "origin-waiting");
        assert_eq!(late[0].peer_job_id, waiting.id);

        // Two sweeps that see the same request do not both report it.
        assert!(mark_overdue(store.pool(), &waiting.id, now).await.unwrap());
        assert!(!mark_overdue(store.pool(), &waiting.id, now).await.unwrap());
        assert!(overdue(store.pool(), now + 901).await.unwrap().is_empty());

        // And the answered row is never a candidate however long it waits.
        let much_later = now + 86_400;
        let late = overdue(store.pool(), much_later).await.unwrap();
        assert!(
            late.iter().all(|row| row.origin_job != "origin-answered"),
            "an answered request was reported as overdue: {late:?}"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn one_peer_past_its_own_deadline_while_another_is_not() {
        // The whole point of a deadline per peer: a quick peer that stops answering is reported
        // while a slow one is still working, and one clock for both cannot do that.
        let (store, team, _signing, paired) = fixture().await;
        let quick_key = aerie_core::hash::hex_encode(
            SigningKey::from_bytes(&[9u8; 32])
                .verifying_key()
                .as_bytes(),
        );
        // `paired_by` is a foreign key to `users`, so it is the owner's identifier and not a name.
        let actor = crate::current_owner(store.pool())
            .await
            .unwrap()
            .user_id
            .to_string();
        let quick = pair_with_deadline(
            store.pool(),
            &team,
            "https://quick.example",
            &quick_key,
            &actor,
            120,
        )
        .await
        .unwrap();
        // The fixture peer already exists with the default; give it a long one.
        let slow = set_deadline(store.pool(), &paired.id, 3_600).await.unwrap();
        assert_eq!(slow.deadline_secs, 3_600);
        assert_eq!(quick.deadline_secs, 120);

        record_outbound(
            store.pool(),
            &quick.id,
            "origin-quick",
            "job.run",
            "{}",
            &serde_json::json!({"job": "remote-quick"}),
        )
        .await
        .unwrap();
        record_outbound(
            store.pool(),
            &slow.id,
            "origin-slow",
            "job.run",
            "{}",
            &serde_json::json!({"job": "remote-slow"}),
        )
        .await
        .unwrap();

        let now = now_unix();
        // A minute in, neither peer has passed its own clock.
        assert_eq!(
            overdue(store.pool(), now + 60).await.unwrap().len(),
            0,
            "a request inside its peer's deadline was reported"
        );
        // Two minutes in, only the quick peer has.
        let late = overdue(store.pool(), now + 121).await.unwrap();
        assert_eq!(late.len(), 1, "{late:?}");
        assert_eq!(late[0].origin_job, "origin-quick");
        assert_eq!(
            late[0].deadline_secs, 120,
            "the report names the peer's own clock"
        );

        // An hour later the slow peer has passed its own clock too, and the value reported is
        // the one that peer carries rather than the default.
        let late = overdue(store.pool(), now + 4_000).await.unwrap();
        assert_eq!(late.len(), 2, "{late:?}");
        let slow_row = late
            .iter()
            .find(|row| row.origin_job == "origin-slow")
            .expect("the slow peer is late");
        assert_eq!(slow_row.deadline_secs, 3_600);
        store.close().await;
    }

    #[tokio::test]
    async fn a_deadline_shorter_than_the_sweep_is_refused() {
        let (store, _team, _signing, paired) = fixture().await;
        assert!(set_deadline(store.pool(), &paired.id, 30).await.is_err());
        assert!(
            set_deadline(store.pool(), "no-such-peer", 600)
                .await
                .is_err()
        );
        assert_eq!(
            peer(store.pool(), &paired.id).await.unwrap().deadline_secs,
            DEFAULT_DEADLINE_SECS
        );
        store.close().await;
    }

    #[tokio::test]
    async fn only_a_delegation_whose_job_ended_and_whose_answer_never_left_is_pending() {
        let (store, _team, _signing, paired) = fixture().await;
        let (_owner, machine) = machine_fixture(&store).await;
        let argv = vec!["uname".to_owned()];
        let job = crate::jobs::NewJob {
            machine_id: &machine,
            conversation_id: None,
            argv: &argv,
            cwd: "/tmp",
            env_json: "{}",
            risk_class: "R0",
            network_policy: "none",
            requested_by: None,
            container: None,
            secrets_json: "[]",
        };

        // A job that has not ended is not owed an answer yet.
        let running = uuid::Uuid::new_v4().to_string();
        crate::jobs::create_job(store.pool(), &job, &running)
            .await
            .unwrap();
        record_delegation(
            store.pool(),
            &running,
            Some(&paired.id),
            &paired.fingerprint,
            "origin-running",
        )
        .await
        .unwrap();

        // A job that ended and whose answer was delivered is done.
        let delivered = uuid::Uuid::new_v4().to_string();
        crate::jobs::create_job(store.pool(), &job, &delivered)
            .await
            .unwrap();
        crate::jobs::finish_job(
            store.pool(),
            &delivered,
            crate::jobs::JobStatus::Exited,
            Some(0),
            None,
        )
        .await
        .unwrap();
        record_delegation(
            store.pool(),
            &delivered,
            Some(&paired.id),
            &paired.fingerprint,
            "origin-delivered",
        )
        .await
        .unwrap();
        mark_answered(store.pool(), &delivered).await.unwrap();

        // A job that ended and whose answer never left is the pending one.
        let pending = uuid::Uuid::new_v4().to_string();
        crate::jobs::create_job(store.pool(), &job, &pending)
            .await
            .unwrap();
        crate::jobs::finish_job(
            store.pool(),
            &pending,
            crate::jobs::JobStatus::Failed,
            Some(3),
            None,
        )
        .await
        .unwrap();
        record_delegation(
            store.pool(),
            &pending,
            Some(&paired.id),
            &paired.fingerprint,
            "origin-pending",
        )
        .await
        .unwrap();

        // A delegation from a hub with no row here has no address, so it is not pending: a
        // retry could not send it either.
        let nowhere = uuid::Uuid::new_v4().to_string();
        crate::jobs::create_job(store.pool(), &job, &nowhere)
            .await
            .unwrap();
        crate::jobs::finish_job(
            store.pool(),
            &nowhere,
            crate::jobs::JobStatus::Exited,
            Some(0),
            None,
        )
        .await
        .unwrap();
        record_delegation(
            store.pool(),
            &nowhere,
            None,
            &aerie_core::hash::sha256_hex(&[3u8; 32]),
            "origin-nowhere",
        )
        .await
        .unwrap();

        let waiting = unanswered(store.pool()).await.unwrap();
        assert_eq!(waiting.len(), 1, "the pending list is wrong: {waiting:?}");
        assert_eq!(waiting[0].job_id, pending);
        assert_eq!(waiting[0].origin_job, "origin-pending");
        assert!(waiting[0].answered_at.is_none());
        store.close().await;
    }

    #[tokio::test]
    async fn a_result_answers_one_request_once_and_no_other() {
        let (store, _team, _signing, paired) = fixture().await;
        let accepted = record_outbound(
            store.pool(),
            &paired.id,
            "origin-1",
            "job.run",
            "{}",
            &serde_json::json!({"job": "remote-1"}),
        )
        .await
        .unwrap();
        assert!(accepted.accepted);

        let result = JobResult {
            origin_job: "origin-1".to_owned(),
            remote_job: Some("remote-1".to_owned()),
            status: "exited".to_owned(),
            exit_code: Some(0),
            signal: None,
            reason: None,
            output_tail: "Linux host 6.1\n".to_owned(),
            truncated: false,
            received_at: now_unix(),
        };
        record_result(store.pool(), &paired.id, &result)
            .await
            .unwrap();

        let rows = results(store.pool(), &paired.id).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].origin_job, "origin-1");
        assert_eq!(rows[0].remote_job.as_deref(), Some("remote-1"));
        assert_eq!(rows[0].exit_code, Some(0));
        assert!(!rows[0].truncated);

        // A second answer to the same question is refused: a job ends once.
        let again = record_result(store.pool(), &paired.id, &result).await;
        let error = again.expect_err("a second result was recorded");
        assert_eq!(error.code(), "policy_denied", "{}", error.message());

        // An answer that names no request here is refused rather than stored loose.
        let stray = JobResult {
            remote_job: Some("remote-nobody-asked-for".to_owned()),
            ..result.clone()
        };
        let error = record_result(store.pool(), &paired.id, &stray)
            .await
            .expect_err("a result with no request was recorded");
        assert_eq!(error.code(), "not_found", "{}", error.message());

        // An answer that names no job at all is not a result.
        let empty = JobResult {
            remote_job: None,
            ..result
        };
        assert!(
            record_result(store.pool(), &paired.id, &empty)
                .await
                .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_peer_is_read_by_identifier_even_after_it_is_revoked() {
        // The sender has to read the row in order to refuse to send to it; a lookup that
        // filtered on state would answer "no such peer" and hide the reason.
        let (store, _team, _signing, paired) = fixture().await;
        assert_eq!(peer(store.pool(), &paired.id).await.unwrap(), paired);
        revoke(store.pool(), &paired.id).await.unwrap();
        assert!(peer(store.pool(), &paired.id).await.unwrap().revoked);
        assert!(peer(store.pool(), "no-such-peer").await.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn only_an_active_peer_is_offered_for_an_ask() {
        let (store, _team, _signing, active) = fixture().await;
        let offered = paired(store.pool()).await.unwrap();
        assert_eq!(offered.len(), 1);
        assert_eq!(offered[0].id, active.id);
        revoke(store.pool(), &active.id).await.unwrap();
        assert!(
            paired(store.pool()).await.unwrap().is_empty(),
            "a revoked peer was still offered"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn an_accepted_delegation_is_one_row_and_a_refusal_is_another() {
        let (store, _team, _signing, peer) = fixture().await;
        let accepted = record_outbound(
            store.pool(),
            &peer.id,
            "origin-1",
            "job.run",
            r#"{"kind":"job.run"}"#,
            &serde_json::json!({"job": "remote-1", "risk_class": "R0"}),
        )
        .await
        .unwrap();
        assert!(accepted.accepted);
        assert_eq!(accepted.remote_job.as_deref(), Some("remote-1"));
        assert!(accepted.detail.is_none());

        let refused = record_outbound(
            store.pool(),
            &peer.id,
            "origin-2",
            "job.run",
            r#"{"kind":"job.run"}"#,
            &serde_json::json!({"refused": "the command is R2"}),
        )
        .await
        .unwrap();
        assert!(!refused.accepted);
        assert!(refused.remote_job.is_none());
        assert_eq!(refused.detail.as_deref(), Some("the command is R2"));

        // An answer that is neither is not written as either.
        let unreadable = record_outbound(
            store.pool(),
            &peer.id,
            "origin-3",
            "job.run",
            r#"{"kind":"job.run"}"#,
            &serde_json::json!({"something": "else"}),
        )
        .await;
        assert!(unreadable.is_err(), "an unreadable answer became a row");

        let mut rows = outbound(store.pool(), &peer.id).await.unwrap();
        assert_eq!(rows.len(), 2, "the request rows are not two: {rows:?}");
        // Sorted here rather than asserted in order: both rows were written in the same
        // second and `created_at` counts seconds, so the schema cannot say which came
        // first. This side records what it asked, not what happened elsewhere.
        rows.sort_by(|a, b| a.origin_job.cmp(&b.origin_job));
        assert_eq!(rows[0].origin_job, "origin-1");
        assert_eq!(rows[1].origin_job, "origin-2");
        store.close().await;
    }

    #[tokio::test]
    async fn the_same_request_identifier_is_recorded_once_per_peer() {
        let (store, _team, _signing, peer) = fixture().await;
        let answer = serde_json::json!({"job": "remote-1"});
        record_outbound(store.pool(), &peer.id, "origin-1", "job.run", "{}", &answer)
            .await
            .unwrap();
        let twice =
            record_outbound(store.pool(), &peer.id, "origin-1", "job.run", "{}", &answer).await;
        assert!(
            twice.is_err(),
            "one request identifier was recorded twice, so a retry would double the log"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_peer_is_found_by_its_fingerprint_and_not_by_the_row_identifier() {
        let (store, _team, signing, peer) = fixture().await;
        let now = now_unix();
        let signature = sign(&signing, "nonce-1", now, "{}");
        // The row identifier is this installation's private name for the peer, and a
        // peer cannot know it, so it must not be what a message is addressed to.
        let by_id = verify(
            store.pool(),
            &peer.id,
            "nonce-1",
            now,
            "{}",
            &signature,
            now,
        )
        .await;
        let error = by_id.expect_err("a message addressed by row identifier was accepted");
        assert_eq!(error.code(), "not_found", "{}", error.message());
        // A fingerprint nobody paired names no row either.
        let stranger = verify(
            store.pool(),
            &aerie_core::hash::sha256_hex(&[1u8; 32]),
            "nonce-1",
            now,
            "{}",
            &signature,
            now,
        )
        .await;
        assert!(stranger.is_err(), "an unpaired fingerprint was accepted");
        // And the fingerprint the peer can compute from its own key is the one that works.
        verify(
            store.pool(),
            &peer.fingerprint,
            "nonce-1",
            now,
            "{}",
            &signature,
            now,
        )
        .await
        .unwrap();
        store.close().await;
    }

    #[tokio::test]
    async fn a_plaintext_endpoint_and_a_reused_key_are_both_refused() {
        let (store, team, signing, _peer) = fixture().await;
        let owner = crate::users::get(store.pool(), "owner")
            .await
            .unwrap()
            .unwrap();
        let actor = owner.id.to_string();
        let public = aerie_core::hash::hex_encode(signing.verifying_key().as_bytes());
        let plaintext = pair(store.pool(), &team, "http://peer.example", &public, &actor).await;
        assert!(plaintext.is_err(), "a plaintext remote endpoint was paired");
        // A loopback plaintext endpoint is fine, because it does not leave the host.
        let loopback = pair(
            store.pool(),
            &team,
            "http://127.0.0.1:8080",
            &aerie_core::hash::hex_encode(
                SigningKey::from_bytes(&[11u8; 32])
                    .verifying_key()
                    .as_bytes(),
            ),
            &actor,
        )
        .await;
        assert!(loopback.is_ok(), "a loopback endpoint was refused");
        // The same key twice is one peer wearing two names.
        let reused = pair(
            store.pool(),
            &team,
            "https://third.example",
            &public,
            &actor,
        )
        .await;
        let error = reused.expect_err("one key was paired twice");
        assert!(
            error.message().contains("already paired"),
            "the refusal says something else: {}",
            error.message()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_key_that_is_not_a_verifying_key_is_refused() {
        let (store, team, _signing, _peer) = fixture().await;
        let owner = crate::users::get(store.pool(), "owner")
            .await
            .unwrap()
            .unwrap();
        for bad in ["", "nothex", "0011"] {
            let refused = pair(
                store.pool(),
                &team,
                "https://peer.example",
                bad,
                &owner.id.to_string(),
            )
            .await;
            assert!(refused.is_err(), "the key {bad:?} was paired");
        }
        store.close().await;
    }
}
