//! Inbound webhook triggers.
//!
//! A request to `/hooks/<name>` starts the command stored on the trigger, on its
//! machine, through the same admin channel as a job typed at the command line. A
//! trigger can start work and nothing else: it cannot approve, change policy, or
//! name an action the gate would refuse.
//!
//! Three checks happen before the work is queued, and all three are cheap:
//!
//! 1. The timestamp is within [`WINDOW_SECS`], so a captured request cannot be
//!    replayed tomorrow.
//! 2. The HMAC over `<timestamp>.<body>` matches the secret derived from the master
//!    key, in constant time.
//! 3. The event identifier was not seen inside the window, which stops a replay of a
//!    request that is still fresh.
//!
//! The body is a signal, not a command: nothing in it reaches the command line.

use std::path::Path;
use std::sync::Arc;

use aerie_core::{AerieError, Result, now_unix};

/// The path prefix of a hook.
pub const PATH_PREFIX: &str = "/hooks/";

/// How far from the clock a signed request may be.
pub const WINDOW_SECS: i64 = 300;

/// The largest body a hook accepts.
pub const MAX_BODY_BYTES: usize = 64 * 1024;

/// What the hub tells a caller.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    /// The work was queued.
    Accepted,
    /// The body was processed and the trigger's filter did not match it.
    Filtered,
    /// The request was refused, and why.
    Refused(Refusal),
}

/// Why a request was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refusal {
    /// No trigger has that name, or it is switched off.
    Unknown,
    /// The timestamp is missing, unreadable, or outside the window.
    Stale,
    /// The signature is missing or does not match.
    Signature,
    /// The body is larger than a hook accepts.
    TooLarge,
    /// This event identifier was already accepted inside the window.
    Replay,
    /// The trigger allows fewer events a minute than this caller is sending.
    RateLimited,
    /// The body does not hold the keys the trigger requires.
    Schema,
    /// The trigger was accepted and the gate refused the work.
    Gate,
    /// The hub could not be reached.
    Unavailable,
}

impl Refusal {
    /// The HTTP status that answers it.
    #[must_use]
    pub fn status(self) -> u16 {
        match self {
            Self::Unknown => 404,
            Self::Stale | Self::Signature | Self::Replay => 401,
            Self::RateLimited => 429,
            Self::Schema => 422,
            Self::TooLarge => 413,
            Self::Gate => 409,
            Self::Unavailable => 503,
        }
    }
}

/// Verifies one hook request and queues its work.
///
/// `data_dir` is the hub's, because the admin channel that queues the job lives
/// there; `master` is the key the trigger secret is derived from.
///
/// # Errors
///
/// Returns a storage error when the trigger cannot be read or the audit row cannot
/// be written. A refusal is an [`Outcome`], not an error, because every refusal is
/// a normal answer to a caller.
pub async fn handle(
    data_dir: &Path,
    pool: &sqlx::AnyPool,
    master: &aerie_store::MasterKey,
    name: &str,
    headers: &[(String, String)],
    body: &[u8],
) -> Result<Outcome> {
    if body.len() > MAX_BODY_BYTES {
        return Ok(Outcome::Refused(Refusal::TooLarge));
    }
    let trigger = match aerie_store::triggers::get_by_name(pool, name).await {
        // A trigger the hub drives has no URL. Answering a signed request for one
        // would let a caller start work that was meant to follow a machine event or a
        // poll, and its identity would be a secret nobody was ever given.
        Ok(trigger)
            if trigger.enabled && trigger.on_event.is_none() && trigger.poll_url.is_none() =>
        {
            trigger
        }
        Ok(_) => return Ok(Outcome::Refused(Refusal::Unknown)),
        Err(AerieError::NotFound(_)) => return Ok(Outcome::Refused(Refusal::Unknown)),
        Err(error) => return Err(error),
    };

    let header = |wanted: &str| {
        headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(wanted))
            .map(|(_, value)| value.as_str())
    };
    let Some(timestamp) = header("x-aerie-timestamp") else {
        return refuse(pool, &trigger, Refusal::Stale).await;
    };
    let Ok(stamp) = timestamp.parse::<i64>() else {
        return refuse(pool, &trigger, Refusal::Stale).await;
    };
    let now = now_unix();
    if (now - stamp).abs() > WINDOW_SECS {
        return refuse(pool, &trigger, Refusal::Stale).await;
    }
    let Some(signature) = header("x-aerie-signature") else {
        return refuse(pool, &trigger, Refusal::Signature).await;
    };
    let Some(signature) = signature.strip_prefix("sha256=") else {
        return refuse(pool, &trigger, Refusal::Signature).await;
    };
    // The signature covers the timestamp and the body, so a captured header cannot
    // be reused with a different body inside the window, and the secret itself never
    // travels: it is the key, not the value.
    let secret = aerie_store::triggers::secret(master, &trigger.id, trigger.secret_version);
    if !signed_by(&secret, timestamp, body, signature) {
        return refuse(pool, &trigger, Refusal::Signature).await;
    }

    // A body is untrusted input. The keys are checked before the throttle, because a
    // malformed body is a caller's mistake and not something to spend budget on, and
    // the filter decides whether the work happens at all.
    match check_body(pool, &trigger, body).await? {
        Body::Ok => {}
        Body::Filtered => return Ok(Outcome::Filtered),
        Body::Refused(refusal) => return refuse(pool, &trigger, refusal).await,
    }
    // The throttle sits after the signature: a stranger who cannot sign must not be
    // able to spend the trigger's budget.
    if trigger.per_minute > 0 {
        let recent = aerie_store::triggers::recent_events(pool, &trigger.id, now, 60).await?;
        if recent >= trigger.per_minute {
            return refuse(pool, &trigger, Refusal::RateLimited).await;
        }
    }
    // The event identifier is the caller's, so one delivery can be retried with the
    // same identifier and a second one is refused. Without a header the body is the
    // identity, which is enough to stop a replay of an identical request.
    let event_id =
        header("x-aerie-event").map_or_else(|| aerie_core::hash::sha256_hex(body), str::to_owned);
    if !aerie_store::triggers::accept_event(pool, &trigger.id, &event_id, now, WINDOW_SECS * 2)
        .await?
    {
        return refuse(pool, &trigger, Refusal::Replay).await;
    }

    act(data_dir, pool, &trigger, &event_id, now).await
}

/// Queues the trigger's command and records what happened.
///
/// Both a signed webhook and an API ping end here, so the gate, the audit rows, and
/// the answers are one implementation.
async fn act(
    data_dir: &Path,
    pool: &sqlx::AnyPool,
    trigger: &aerie_store::triggers::Trigger,
    event_id: &str,
    now: i64,
) -> Result<Outcome> {
    // A trigger may name no machine. This process may not have the session registry — a standalone
    // API listener does not — so it does not choose from the rows; an empty machine asks the admin
    // channel, which runs in the process that owns the sessions, to pick the first machine that can
    // take work. The gate and the explanation are then in one place instead of two guesses.
    let machine = trigger.machine_id.clone().unwrap_or_default();
    let request = crate::admin::Request::Run {
        machine,
        argv: trigger.argv.clone(),
        cwd: trigger.cwd.clone(),
        timeout_secs: 300,
        approval: None,
        container: trigger.container.clone(),
        secrets: Vec::new(),
        // A trigger's network comes from the machine's own configuration: it is not a bot's policy.
        network: String::new(),
        subtask: None,
        requested_by: None,
    };
    let outcome = crate::admin::call(data_dir, &request).await;

    match outcome {
        Ok(crate::admin::Response::Accepted { job_id }) => {
            aerie_store::triggers::mark_fired(pool, &trigger.id, now).await?;
            aerie_store::append_audit(
                pool,
                None,
                trigger.machine_id.as_deref(),
                "trigger.fired",
                &serde_json::json!({
                    "trigger": trigger.name,
                    "trigger_id": trigger.id,
                    "job_id": job_id,
                    "event_id": event_id,
                }),
            )
            .await?;
            tracing::info!(trigger = %trigger.name, job_id, "a trigger started work");
            Ok(Outcome::Accepted)
        }
        Ok(crate::admin::Response::Rejected { code, message }) => {
            tracing::warn!(trigger = %trigger.name, code, %message, "a trigger was refused");
            aerie_store::append_audit(
                pool,
                None,
                None,
                "trigger.refused",
                &serde_json::json!({
                    "trigger": trigger.name,
                    "trigger_id": trigger.id,
                    "code": code,
                    "reason": message,
                }),
            )
            .await?;
            Ok(Outcome::Refused(Refusal::Gate))
        }
        Ok(_) => Ok(Outcome::Refused(Refusal::Gate)),
        Err(error) => {
            // The admin socket is the serving process. A hub that is not serving
            // cannot queue work, and the caller is told to try again rather than
            // told the trigger is broken.
            tracing::warn!(trigger = %trigger.name, %error, "a trigger could not reach the hub");
            Ok(Outcome::Refused(Refusal::Unavailable))
        }
    }
}

/// Fires the triggers that watch one machine event.
///
/// This is the hub's own source: the session knows when a machine arrives and when
/// it leaves, and a trigger with `--on machine.online` or `machine.offline` runs its
/// command on **another** machine, because the machine the event is about is arriving
/// or gone. The command goes through the same gate as a request, so it cannot approve
/// anything and cannot reach a held machine.
///
/// A flapping machine must not become a storm: the event identifier is
/// `<machine>:<event>`, and the replay table refuses a second one inside
/// [`EVENT_WINDOW_SECS`]. The coalescing is durable, so a restart does not clear it.
///
/// A failure here is logged and never fails the session: a trigger that cannot run
/// must not take a machine's connection down with it.
pub async fn fire_event(
    data_dir: &Path,
    context: &Arc<crate::transport::HubContext>,
    event: &str,
    machine: &str,
) {
    let pool = context.store.pool();
    let by_event = match aerie_store::triggers::for_event(pool, event).await {
        Ok(found) => found,
        Err(error) => {
            tracing::error!(%error, event, "reading the event triggers failed");
            return;
        }
    };
    if by_event.is_empty() {
        return;
    }
    let now = now_unix();
    for trigger in by_event {
        // The event identifier carries the machine, so one machine's flapping is
        // coalesced without silencing another machine's.
        let event_id = format!("{machine}:{event}");
        match aerie_store::triggers::accept_event(
            pool,
            &trigger.id,
            &event_id,
            now,
            EVENT_WINDOW_SECS,
        )
        .await
        {
            Ok(true) => {}
            Ok(false) => {
                tracing::debug!(
                    trigger = %trigger.name,
                    machine,
                    event,
                    "an event trigger fired recently and was not repeated"
                );
                continue;
            }
            Err(error) => {
                tracing::error!(%error, trigger = %trigger.name, "recording an event failed");
                continue;
            }
        }
        let _ = aerie_store::append_audit(
            pool,
            None,
            Some(machine),
            "trigger.event",
            &serde_json::json!({
                "trigger": trigger.name,
                "trigger_id": trigger.id,
                "event": event,
                "machine": machine,
            }),
        )
        .await;
        match act(data_dir, pool, &trigger, &event_id, now).await {
            Ok(Outcome::Accepted) => {
                tracing::info!(trigger = %trigger.name, event, machine, "an event trigger started work")
            }
            Ok(outcome) => {
                tracing::warn!(trigger = %trigger.name, event, ?outcome, "an event trigger did not start work")
            }
            Err(error) => {
                tracing::error!(%error, trigger = %trigger.name, "an event trigger failed")
            }
        }
    }
}

/// Polls one connector and starts its work when the cursor moved.
///
/// The cursor is the identity of an event: a poll that returns the same cursor has
/// nothing new, and a poll that returns a different one is one event, whatever the
/// body held. That is why a connector cannot replay its own history after a restart —
/// the stored cursor is where it stopped.
///
/// # Errors
///
/// Returns the store error when the trigger or the audit row cannot be written. A
/// failed poll is recorded and returns `Ok`, because an endpoint that is down must not
/// stop the next trigger from being polled.
pub async fn poll_once(
    data_dir: &Path,
    pool: &sqlx::AnyPool,
    trigger: &aerie_store::triggers::Trigger,
    now: i64,
) -> Result<()> {
    let Some(url) = trigger.poll_url.as_deref() else {
        return Ok(());
    };
    let interval = trigger.poll_interval_secs.unwrap_or(60).max(1);
    let path = trigger.poll_cursor_path.as_deref().unwrap_or("next");
    // The stored cursor is read here rather than trusted from the caller's copy: a
    // snapshot that predates the last poll would make every poll look like an event.
    let current = aerie_store::triggers::get_by_name(pool, &trigger.name)
        .await?
        .poll_cursor;
    let Some(mut credential) = open_or_refresh(data_dir, pool, trigger, now, interval).await?
    else {
        return Ok(());
    };
    let answer = poll_with_retry(
        data_dir,
        pool,
        trigger,
        url,
        current.as_deref(),
        &mut credential,
        now,
    )
    .await;
    let (status, body) = match answer {
        Ok(answer) => answer,
        Err(error) => {
            // The endpoint is somebody else's system. Its failure is recorded and the
            // next poll waits its interval, so a broken endpoint is not hammered.
            fail_poll(pool, trigger, now + interval, &error.to_string()).await?;
            return Ok(());
        }
    };
    if status != 200 {
        fail_poll(
            pool,
            trigger,
            now + interval,
            &format!("the endpoint answered {status}"),
        )
        .await?;
        return Ok(());
    }
    let Some((body, events)) = parse_poll(pool, trigger, now, interval, &body).await? else {
        return Ok(());
    };
    let cursor = cursor_of(&body, path);
    let changed = cursor.is_some() && cursor != current;
    aerie_store::triggers::record_poll(pool, &trigger.id, cursor.as_deref(), now + interval)
        .await?;
    if events.is_empty() {
        tracing::debug!(trigger = %trigger.name, "a connector had nothing new");
        return Ok(());
    }
    for event_id in events {
        handle_event(data_dir, pool, trigger, &event_id, now).await?;
    }
    if !changed && events_seen(&body) {
        tracing::debug!(trigger = %trigger.name, "the cursor did not move and the events were already run");
    }
    Ok(())
}

/// Opens the trigger's credential, renewing it first when the stored one expired.
///
/// Returns `None` when the poll cannot go ahead, with the reason already recorded.
async fn open_or_refresh(
    data_dir: &Path,
    pool: &sqlx::AnyPool,
    trigger: &aerie_store::triggers::Trigger,
    now: i64,
    interval: i64,
) -> Result<Option<Option<(String, String)>>> {
    // A credential is opened here, used for this request, and dropped. It is never
    // logged, audited, or placed in a job.
    let credential = match open_credential_for(data_dir, pool, &trigger.id).await {
        Ok(credential) => credential,
        Err(reason) => {
            fail_poll(pool, trigger, now + interval, &reason).await?;
            return Ok(None);
        }
    };
    // An expired credential is renewed before the request rather than after a refusal.
    let expired = aerie_store::triggers::credential_state(pool, &trigger.id)
        .await
        .ok()
        .flatten()
        .is_some_and(|state| state.expires_at.is_some_and(|at| at <= now));
    if expired && let Err(reason) = refresh(data_dir, pool, &trigger.id, now).await {
        fail_poll(pool, trigger, now + interval, &reason).await?;
        return Ok(None);
    }
    Ok(Some(credential))
}

/// Sends the poll request, refreshing the credential once after a `401` or `403`.
async fn poll_with_retry(
    data_dir: &Path,
    pool: &sqlx::AnyPool,
    trigger: &aerie_store::triggers::Trigger,
    url: &str,
    current: Option<&str>,
    credential: &mut Option<(String, String)>,
    now: i64,
) -> Result<(u16, Vec<u8>)> {
    let header = trigger.poll_cursor_header.as_deref().unwrap_or("X-Cursor");
    let mut answer = poll_request(url, header, current, credential).await;
    // A `401` means the token expired before its stated time, which providers do. One
    // refresh and one retry is the whole of the recovery: a loop would hammer the
    // endpoint and the token issuer.
    if matches!(&answer, Ok((401 | 403, _)))
        && refresh(data_dir, pool, &trigger.id, now).await.is_ok()
    {
        *credential = open_credential_for(data_dir, pool, &trigger.id)
            .await
            .unwrap_or(None);
        answer = poll_request(url, header, current, credential).await;
    }
    answer
}

/// Reads the answer body and the events it carries, or records why it cannot.
async fn parse_poll(
    pool: &sqlx::AnyPool,
    trigger: &aerie_store::triggers::Trigger,
    now: i64,
    interval: i64,
    body: &[u8],
) -> Result<Option<(serde_json::Value, Vec<String>)>> {
    let path = trigger.poll_cursor_path.as_deref().unwrap_or("next");
    let body: serde_json::Value = match serde_json::from_slice(body) {
        Ok(body) => body,
        Err(error) => {
            fail_poll(
                pool,
                trigger,
                now + interval,
                &format!("the answer was not JSON: {error}"),
            )
            .await?;
            return Ok(None);
        }
    };
    let events = match events_of(&body, path) {
        Ok(events) => events,
        Err(reason) => {
            // A schema the poller cannot read is a fault of the connector or of the
            // operator's path, and it is refused rather than guessed at: work from a
            // half-read answer is worse than no work.
            fail_poll(pool, trigger, now + interval, &reason).await?;
            return Ok(None);
        }
    };
    Ok(Some((body, events)))
}

/// Records one event and starts its work.
async fn handle_event(
    data_dir: &Path,
    pool: &sqlx::AnyPool,
    trigger: &aerie_store::triggers::Trigger,
    event_id: &str,
    now: i64,
) -> Result<()> {
    // An event that this connector already reported is skipped, so a poll that
    // answers its whole window every time does not run its work twice.
    match aerie_store::triggers::accept_event(
        pool,
        &trigger.id,
        event_id,
        now,
        CONNECTOR_WINDOW_SECS,
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => {
            tracing::debug!(trigger = %trigger.name, event = %event_id, "a connector repeated an event");
            return Ok(());
        }
        Err(error) => {
            tracing::error!(%error, trigger = %trigger.name, "recording a connector event failed");
            return Ok(());
        }
    }
    aerie_store::append_audit(
        pool,
        None,
        None,
        "trigger.polled",
        &serde_json::json!({
            "trigger": trigger.name,
            "trigger_id": trigger.id,
            "cursor": event_id,
        }),
    )
    .await?;
    match act(data_dir, pool, trigger, event_id, now).await {
        Ok(Outcome::Accepted) => {
            tracing::info!(trigger = %trigger.name, event = %event_id, "a connector started work")
        }
        Ok(outcome) => {
            tracing::warn!(trigger = %trigger.name, event = %event_id, ?outcome, "a connector did not start work")
        }
        Err(error) => {
            tracing::error!(%error, trigger = %trigger.name, "a connector failed")
        }
    }
    Ok(())
}

/// How long a connector event identifier is remembered.
///
/// A connector that answers its whole window every poll repeats identifiers, so the
/// memory has to outlive a poll interval by a lot. A week is longer than any window a
/// connector this build supports would use, and the table is pruned on every poll.
pub const CONNECTOR_WINDOW_SECS: i64 = 7 * 24 * 60 * 60;

/// The most events one poll may carry.
///
/// A connector that answers thousands of events is either broken or being used to
/// flood the queue, and both are refused with the number.
pub const MAX_EVENTS_PER_POLL: usize = 50;

/// Returns true when the body uses the events schema.
///
/// The schema is additive: a body with no `events` array is the single-cursor shape
/// this build always had, and it keeps working.
fn events_seen(body: &serde_json::Value) -> bool {
    body.get("events").is_some()
}

/// Returns the identifiers one poll reported, in the order the connector gave them.
///
/// A body with an `events` array is the list shape: each entry is one event, and its
/// `id` is what dedupe and the audit row use. A body with no `events` is the cursor
/// shape, where a cursor that moved is one event.
fn events_of(body: &serde_json::Value, path: &str) -> std::result::Result<Vec<String>, String> {
    let Some(events) = body.get("events") else {
        return Ok(cursor_of(body, path).into_iter().collect());
    };
    let Some(events) = events.as_array() else {
        return Err("`events` is not an array".to_owned());
    };
    if events.len() > MAX_EVENTS_PER_POLL {
        return Err(format!(
            "the answer held {} events and a poll may carry {MAX_EVENTS_PER_POLL}",
            events.len()
        ));
    }
    let mut ids = Vec::with_capacity(events.len());
    for (index, event) in events.iter().enumerate() {
        let id = match event.get("id") {
            Some(serde_json::Value::String(text)) if !text.is_empty() && text.len() <= 200 => {
                text.clone()
            }
            Some(serde_json::Value::Number(number)) => number.to_string(),
            _ => {
                return Err(format!(
                    "event {index} of `events` has no usable `id`; a string or a number is \n\
                     what dedupe can use"
                ));
            }
        };
        ids.push(id);
    }
    Ok(ids)
}

/// Sends one poll request and returns its status and body.
async fn poll_request(
    url: &str,
    header: &str,
    cursor: Option<&str>,
    credential: &Option<(String, String)>,
) -> Result<(u16, Vec<u8>)> {
    let pair = credential
        .as_ref()
        .map(|(header, value)| (header.as_str(), value.as_str()));
    crate::poll::fetch_with_status(url, header, cursor, None, pair).await
}

/// Opens one trigger's credential, or says why it could not be opened.
async fn open_credential_for(
    data_dir: &Path,
    pool: &sqlx::AnyPool,
    id: &str,
) -> std::result::Result<Option<(String, String)>, String> {
    let state = aerie_store::triggers::credential_state(pool, id)
        .await
        .map_err(|error| error.to_string())?;
    let Some(state) = state else {
        return Ok(None);
    };
    match open_credential(data_dir, &state.sealed, &state.header) {
        Some(pair) => Ok(Some(pair)),
        None => Err("the connector credential cannot be opened".to_owned()),
    }
}

/// Exchanges a refresh token for a new credential and seals what comes back.
///
/// The exchange is a JSON `POST` to the refresh URL with `grant_type` and
/// `refresh_token`, and the answer is expected to hold `access_token` and, optionally,
/// `expires_in` and a rotated `refresh_token`. Both the new credential and the rotated
/// token are sealed; neither is logged.
async fn refresh(
    data_dir: &Path,
    pool: &sqlx::AnyPool,
    id: &str,
    now: i64,
) -> std::result::Result<(), String> {
    let state = aerie_store::triggers::credential_state(pool, id)
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "there is no credential to refresh".to_owned())?;
    let (Some(url), Some(sealed_token)) = (state.refresh_url, state.refresh_token) else {
        return Err("this connector has no refresh URL or token".to_owned());
    };
    let master =
        crate::cli::open_master_key(data_dir).map_err(|_| "the master key is not available")?;
    let store =
        aerie_store::SecretStore::new(&master).map_err(|_| "the store key is not available")?;
    let token = store
        .open(&sealed_token)
        .map_err(|_| "the refresh token cannot be opened".to_owned())?;
    let body = serde_json::json!({
        "grant_type": "refresh_token",
        "refresh_token": token.expose(),
    });
    let (status, answer) = crate::poll::post_raw(&url, &[], body.to_string().as_bytes())
        .await
        .map_err(|error| format!("the refresh endpoint could not be reached: {error}"))?;
    if status != 200 {
        return Err(format!("the refresh endpoint answered {status}"));
    }
    let answer: serde_json::Value = serde_json::from_slice(&answer)
        .map_err(|_| "the refresh endpoint did not answer JSON".to_owned())?;
    let Some(access) = answer["access_token"].as_str() else {
        return Err("the refresh answer held no access_token".to_owned());
    };
    let sealed = store
        .seal(access)
        .map_err(|_| "the new credential could not be sealed".to_owned())?;
    let rotated = match answer["refresh_token"].as_str() {
        Some(value) => Some(
            store
                .seal(value)
                .map_err(|_| "the rotated refresh token could not be sealed".to_owned())?,
        ),
        None => None,
    };
    let expires_at = answer["expires_in"]
        .as_i64()
        .map(|seconds| now + seconds.clamp(1, 30 * 24 * 60 * 60));
    aerie_store::triggers::renew_credential(pool, id, &sealed, rotated.as_deref(), expires_at)
        .await
        .map_err(|error| error.to_string())?;
    aerie_store::append_audit(
        pool,
        None,
        None,
        "trigger.refreshed",
        &serde_json::json!({
            "trigger_id": id,
            "expires_at": expires_at,
            "rotated": rotated.is_some(),
        }),
    )
    .await
    .map_err(|error| error.to_string())?;
    tracing::info!(trigger_id = %id, "a connector credential was refreshed");
    Ok(())
}

/// Records a failed poll and waits the interval.
async fn fail_poll(
    pool: &sqlx::AnyPool,
    trigger: &aerie_store::triggers::Trigger,
    next_at: i64,
    reason: &str,
) -> Result<()> {
    aerie_store::triggers::record_poll(pool, &trigger.id, None, next_at).await?;
    aerie_store::append_audit(
        pool,
        None,
        None,
        "trigger.poll_failed",
        &serde_json::json!({
            "trigger": trigger.name,
            "trigger_id": trigger.id,
            "reason": reason,
        }),
    )
    .await?;
    tracing::warn!(trigger = %trigger.name, reason, "a connector poll failed");
    Ok(())
}

/// Opens one sealed credential, returning the header and value.
///
/// The store's key comes from the master key, which the serving process holds. A hub
/// without it cannot poll a connector that needs a credential, and says so rather than
/// sending an empty header.
#[must_use]
fn open_credential(data_dir: &Path, sealed: &str, header: &str) -> Option<(String, String)> {
    let master = crate::cli::open_master_key(data_dir).ok()?;
    let store = aerie_store::SecretStore::new(&master).ok()?;
    let value = store.open(sealed).ok()?;
    Some((header.to_owned(), value.expose().to_owned()))
}

/// Reads the cursor from a JSON body at a dotted path.
///
/// A number is rendered as its digits, so an endpoint that sends `{"next": 42}` and one
/// that sends `{"next": "42"}` are the same cursor.
#[must_use]
fn cursor_of(body: &serde_json::Value, path: &str) -> Option<String> {
    let mut cursor = body;
    for part in path.split('.') {
        cursor = cursor.get(part)?;
    }
    match cursor {
        serde_json::Value::String(text) => Some(text.clone()),
        serde_json::Value::Number(number) => Some(number.to_string()),
        serde_json::Value::Bool(value) => Some(value.to_string()),
        _ => None,
    }
}

/// How long one machine event is remembered, so a flapping machine is coalesced.
pub const EVENT_WINDOW_SECS: i64 = 60;

/// The path prefix of an API ping.
pub const PING_PREFIX: &str = "/ping/";

/// Handles one API ping: a trigger started with an API key instead of a signature.
///
/// The caller has already authenticated the key and knows the trigger's name. A ping
/// carries no timestamp and no signature — the key is the credential — so it is
/// subject to the same throttle, the same body checks, and the same gate, and it
/// records the same rows. It is offered for a caller that already holds a key and
/// cannot compute an HMAC; a webhook is the stronger option and the one to prefer.
///
/// # Errors
///
/// Returns a storage error when the trigger or the audit row cannot be written.
pub async fn ping(
    data_dir: &Path,
    pool: &sqlx::AnyPool,
    name: &str,
    key_id: &str,
    body: &[u8],
) -> Result<Outcome> {
    if body.len() > MAX_BODY_BYTES {
        return Ok(Outcome::Refused(Refusal::TooLarge));
    }
    let trigger = match aerie_store::triggers::get_by_name(pool, name).await {
        Ok(trigger)
            if trigger.enabled && trigger.on_event.is_none() && trigger.poll_url.is_none() =>
        {
            trigger
        }
        Ok(_) => return Ok(Outcome::Refused(Refusal::Unknown)),
        Err(AerieError::NotFound(_)) => return Ok(Outcome::Refused(Refusal::Unknown)),
        Err(error) => return Err(error),
    };
    let now = now_unix();
    match check_body(pool, &trigger, body).await? {
        Body::Ok => {}
        Body::Filtered => return Ok(Outcome::Filtered),
        Body::Refused(refusal) => return Ok(Outcome::Refused(refusal)),
    }
    if trigger.per_minute > 0
        && aerie_store::triggers::recent_events(pool, &trigger.id, now, 60).await?
            >= trigger.per_minute
    {
        return refuse(pool, &trigger, Refusal::RateLimited).await;
    }
    // The body is the identity here, so the throttle counts this request and a
    // resend of the same body inside the window is refused as a replay.
    let event_id = aerie_core::hash::sha256_hex(body);
    if !aerie_store::triggers::accept_event(pool, &trigger.id, &event_id, now, WINDOW_SECS * 2)
        .await?
    {
        return refuse(pool, &trigger, Refusal::Replay).await;
    }
    aerie_store::append_audit(
        pool,
        None,
        None,
        "trigger.pinged",
        &serde_json::json!({
            "trigger": trigger.name,
            "trigger_id": trigger.id,
            "key_id": key_id,
            "event_id": event_id,
        }),
    )
    .await?;
    act(data_dir, pool, &trigger, &event_id, now).await
}

/// What the shared body checks decided.
enum Body {
    /// The body may start work.
    Ok,
    /// The body must not start work, and no answer is an error.
    Filtered,
    /// The body is not acceptable, and the caller is told why.
    Refused(Refusal),
}

/// Returns the signature of one request: `HMAC-SHA256(secret, "<timestamp>.<body>")`.
///
/// The separator is a literal dot, so a caller can produce the same value with
/// `openssl dgst -sha256 -hmac "$secret"` over `printf '%s.%s' "$ts" "$body"`.
/// `grant::sign` is reused with one part, which it hashes as-is: a single part has
/// no separator of its own, and the grant's NUL-joined form is not this scheme.
#[must_use]
pub fn sign(secret: &str, timestamp: &str, body: &[u8]) -> String {
    let message = format!("{timestamp}.{}", String::from_utf8_lossy(body));
    aerie_policy::grant::sign(secret.as_bytes(), &[&message])
}

/// Returns true when `signature` is this request's signature.
#[must_use]
fn signed_by(secret: &str, timestamp: &str, body: &[u8], signature: &str) -> bool {
    let message = format!("{timestamp}.{}", String::from_utf8_lossy(body));
    aerie_policy::grant::verify(secret.as_bytes(), &[&message], signature)
}

/// Applies the body checks that every entry point shares.
///
/// A filter that does not match is not a refusal: the caller sent a valid request
/// for something this trigger was not asked to act on. It is told apart from a
/// refusal so both entry points can answer `202` with `filtered` instead of a 4xx.
async fn check_body(
    pool: &sqlx::AnyPool,
    trigger: &aerie_store::triggers::Trigger,
    body: &[u8],
) -> Result<Body> {
    let parsed: Option<serde_json::Value> = serde_json::from_slice(body).ok();
    if !trigger.require_keys.is_empty() {
        let Some(object) = parsed.as_ref().and_then(serde_json::Value::as_object) else {
            return Ok(Body::Refused(Refusal::Schema));
        };
        for key in &trigger.require_keys {
            if !object.contains_key(key) {
                return Ok(Body::Refused(Refusal::Schema));
            }
        }
    }
    if let Some(filter) = trigger.filter.as_deref()
        && !matches_filter(parsed.as_ref(), filter)
    {
        aerie_store::append_audit(
            pool,
            None,
            None,
            "trigger.filtered",
            &serde_json::json!({
                "trigger": trigger.name,
                "trigger_id": trigger.id,
                "filter": filter,
            }),
        )
        .await?;
        return Ok(Body::Filtered);
    }
    Ok(Body::Ok)
}

/// Returns true when the body matches `path=value`.
///
/// The path is a dotted key path with no expression language: `ref`, or
/// `pull_request.draft`. The value is compared as text, and a JSON string is
/// compared without its quotes, so `ref=main` matches `{"ref":"main"}`. A path the
/// body does not hold does not match, which is what a filter is for.
#[must_use]
pub(crate) fn matches_filter(body: Option<&serde_json::Value>, filter: &str) -> bool {
    let Some((path, wanted)) = filter.split_once('=') else {
        return false;
    };
    let mut cursor = body;
    for part in path.split('.') {
        cursor = cursor.and_then(|value| value.get(part));
    }
    let Some(found) = cursor else {
        return false;
    };
    let found = match found {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    found == wanted.trim()
}

/// Records a refusal and answers it.
async fn refuse(
    pool: &sqlx::AnyPool,
    trigger: &aerie_store::triggers::Trigger,
    refusal: Refusal,
) -> Result<Outcome> {
    aerie_store::append_audit(
        pool,
        None,
        None,
        "trigger.refused",
        &serde_json::json!({
            "trigger": trigger.name,
            "trigger_id": trigger.id,
            "reason": format!("{refusal:?}"),
        }),
    )
    .await?;
    Ok(Outcome::Refused(refusal))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::triggers::{NewTrigger, get_by_name};

    struct Fixture {
        pool: sqlx::AnyPool,
        dir: tempfile::TempDir,
        master: aerie_store::MasterKey,
        store: aerie_store::Store,
    }

    async fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let store = aerie_store::Store::open(&dir.path().join("aerie.db"))
            .await
            .unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let master = aerie_store::MasterKey::from_bytes([7u8; 32]);
        master.write_new(&dir.path().join("master.key")).unwrap();
        let argv = vec!["date".to_owned()];
        aerie_store::triggers::create(
            store.pool(),
            &NewTrigger {
                name: "deploy",
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                container: None,
                require_keys: &[],
                filter: None,
                on_event: None,
            },
        )
        .await
        .unwrap();
        Fixture {
            pool: store.pool().clone(),
            dir,
            master,
            store,
        }
    }

    fn sign(
        master: &aerie_store::MasterKey,
        id: &str,
        version: i64,
        timestamp: i64,
        body: &[u8],
    ) -> String {
        let secret = aerie_store::triggers::secret(master, id, version);
        // What the operator's tool does, through the same function the hub uses.
        format!(
            "sha256={}",
            super::sign(&secret, &timestamp.to_string(), body)
        )
    }

    async fn headers(fixture: &Fixture, timestamp: i64, body: &[u8]) -> Vec<(String, String)> {
        headers_named(fixture, "deploy", timestamp, body).await
    }

    async fn headers_named(
        fixture: &Fixture,
        name: &str,
        timestamp: i64,
        body: &[u8],
    ) -> Vec<(String, String)> {
        let trigger = get_by_name(&fixture.pool, name).await.unwrap();
        vec![
            ("x-aerie-timestamp".to_owned(), timestamp.to_string()),
            (
                "x-aerie-signature".to_owned(),
                sign(
                    &fixture.master,
                    &trigger.id,
                    trigger.secret_version,
                    timestamp,
                    body,
                ),
            ),
        ]
    }

    #[tokio::test]
    async fn an_unknown_trigger_is_refused() {
        let fixture = fixture().await;
        let outcome = handle(
            fixture.dir.path(),
            &fixture.pool,
            &fixture.master,
            "nope",
            &[],
            b"{}",
        )
        .await
        .unwrap();
        assert_eq!(outcome, Outcome::Refused(Refusal::Unknown));
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn a_stale_timestamp_is_refused() {
        let fixture = fixture().await;
        let old = now_unix() - WINDOW_SECS - 1;
        let headers = headers(&fixture, old, b"{}").await;
        let outcome = handle(
            fixture.dir.path(),
            &fixture.pool,
            &fixture.master,
            "deploy",
            &headers,
            b"{}",
        )
        .await
        .unwrap();
        assert_eq!(outcome, Outcome::Refused(Refusal::Stale));
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn a_wrong_signature_is_refused() {
        let fixture = fixture().await;
        let now = now_unix();
        let headers = vec![
            ("x-aerie-timestamp".to_owned(), now.to_string()),
            (
                "x-aerie-signature".to_owned(),
                format!("sha256={}", "0".repeat(64)),
            ),
        ];
        let outcome = handle(
            fixture.dir.path(),
            &fixture.pool,
            &fixture.master,
            "deploy",
            &headers,
            b"{}",
        )
        .await
        .unwrap();
        assert_eq!(outcome, Outcome::Refused(Refusal::Signature));
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn a_signature_without_the_prefix_is_refused() {
        let fixture = fixture().await;
        let now = now_unix();
        let trigger = get_by_name(&fixture.pool, "deploy").await.unwrap();
        let bare =
            aerie_store::triggers::secret(&fixture.master, &trigger.id, trigger.secret_version);
        let headers = vec![
            ("x-aerie-timestamp".to_owned(), now.to_string()),
            ("x-aerie-signature".to_owned(), bare),
        ];
        let outcome = handle(
            fixture.dir.path(),
            &fixture.pool,
            &fixture.master,
            "deploy",
            &headers,
            b"{}",
        )
        .await
        .unwrap();
        assert_eq!(outcome, Outcome::Refused(Refusal::Signature));
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn a_signature_for_another_body_is_refused() {
        // The signature covers the body. Without that, a captured request could be
        // replayed with a different body inside the window.
        let fixture = fixture().await;
        let now = now_unix();
        let headers = headers(&fixture, now, b"{\"ref\":\"main\"}").await;
        let outcome = handle(
            fixture.dir.path(),
            &fixture.pool,
            &fixture.master,
            "deploy",
            &headers,
            b"{\"ref\":\"other\"}",
        )
        .await
        .unwrap();
        assert_eq!(outcome, Outcome::Refused(Refusal::Signature));
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn a_replayed_event_is_refused() {
        let fixture = fixture().await;
        let now = now_unix();
        let headers = headers(&fixture, now, b"{\"id\":1}").await;
        // The first request passes verification and then fails to reach the hub,
        // because no hub is serving in a test. The event is still recorded.
        let first = handle(
            fixture.dir.path(),
            &fixture.pool,
            &fixture.master,
            "deploy",
            &headers,
            b"{\"id\":1}",
        )
        .await
        .unwrap();
        // There is no machine and no serving process in a test, so the first
        // request passes every check and then fails at the last step. What matters
        // is that it was not refused on its signature.
        assert!(
            matches!(
                first,
                Outcome::Refused(Refusal::Gate) | Outcome::Refused(Refusal::Unavailable)
            ),
            "{first:?}"
        );
        let second = handle(
            fixture.dir.path(),
            &fixture.pool,
            &fixture.master,
            "deploy",
            &headers,
            b"{\"id\":1}",
        )
        .await
        .unwrap();
        assert_eq!(
            second,
            Outcome::Refused(Refusal::Replay),
            "the same body inside the window is a replay"
        );
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn a_body_above_the_cap_is_refused_before_any_work() {
        let fixture = fixture().await;
        let big = vec![b'x'; MAX_BODY_BYTES + 1];
        let outcome = handle(
            fixture.dir.path(),
            &fixture.pool,
            &fixture.master,
            "deploy",
            &[],
            &big,
        )
        .await
        .unwrap();
        assert_eq!(outcome, Outcome::Refused(Refusal::TooLarge));
        fixture.store.close().await;
    }

    #[test]
    fn the_documented_recipe_produces_the_signature_the_hub_checks() {
        // The known answer is what `printf '%s.%s' "$ts" "$body" | openssl dgst
        // -sha256 -hmac "$secret"` prints for this key, timestamp, and body. Pinning
        // it keeps the documentation and the code from drifting: the first version
        // joined the parts with a NUL byte, so no shell could ever produce a
        // signature the hub accepted.
        let secret = "a".repeat(64);
        let signature = super::sign(&secret, "1793000000", b"{\"ref\":\"main\"}");
        assert_eq!(
            signature,
            "e980b1418386df2e57e6282e2f745a447023e7d0598d1630148c6f3341b8b3f3"
        );
        assert!(signed_by(
            &secret,
            "1793000000",
            b"{\"ref\":\"main\"}",
            &signature
        ));
        assert!(!signed_by(
            &secret,
            "1793000000",
            b"{\"ref\":\"other\"}",
            &signature
        ));
    }

    #[tokio::test]
    async fn a_rotation_retires_the_old_secret_and_keeps_the_url() {
        let fixture = fixture().await;
        let now = now_unix();
        let old_headers = headers(&fixture, now, b"{}").await;

        let rotated = aerie_store::triggers::rotate(&fixture.pool, "deploy")
            .await
            .unwrap();
        assert_eq!(rotated.secret_version, 2);
        assert_eq!(rotated.name, "deploy", "the URL does not move");

        // The old signature is refused.
        let old = handle(
            fixture.dir.path(),
            &fixture.pool,
            &fixture.master,
            "deploy",
            &old_headers,
            b"{}",
        )
        .await
        .unwrap();
        assert_eq!(old, Outcome::Refused(Refusal::Signature));

        // The new one passes verification.
        let fresh = headers(&fixture, now, b"{}").await;
        let new = handle(
            fixture.dir.path(),
            &fixture.pool,
            &fixture.master,
            "deploy",
            &fresh,
            b"{}",
        )
        .await
        .unwrap();
        assert!(
            matches!(
                new,
                Outcome::Refused(Refusal::Gate) | Outcome::Refused(Refusal::Unavailable)
            ),
            "{new:?}"
        );
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn a_trigger_over_its_limit_is_refused_after_the_signature() {
        let fixture = fixture().await;
        aerie_store::triggers::set_per_minute(&fixture.pool, "deploy", 1)
            .await
            .unwrap();
        let now = now_unix();
        // One accepted event, then a second in the same minute.
        assert!(
            aerie_store::triggers::accept_event(&fixture.pool, "t", "e1", now, 600)
                .await
                .unwrap()
        );
        let trigger = get_by_name(&fixture.pool, "deploy").await.unwrap();
        assert!(
            aerie_store::triggers::accept_event(&fixture.pool, &trigger.id, "e1", now, 600)
                .await
                .unwrap()
        );

        let headers = headers(&fixture, now, b"{}").await;
        let outcome = handle(
            fixture.dir.path(),
            &fixture.pool,
            &fixture.master,
            "deploy",
            &headers,
            b"{}",
        )
        .await
        .unwrap();
        assert_eq!(outcome, Outcome::Refused(Refusal::RateLimited));
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn a_unsigned_request_does_not_spend_the_limit() {
        // The throttle is checked after the signature, so a stranger cannot use it
        // to lock the real caller out.
        let fixture = fixture().await;
        aerie_store::triggers::set_per_minute(&fixture.pool, "deploy", 1)
            .await
            .unwrap();
        let now = now_unix();
        let trigger = get_by_name(&fixture.pool, "deploy").await.unwrap();
        aerie_store::triggers::accept_event(&fixture.pool, &trigger.id, "e1", now, 600)
            .await
            .unwrap();
        let bad = vec![
            ("x-aerie-timestamp".to_owned(), now.to_string()),
            (
                "x-aerie-signature".to_owned(),
                format!("sha256={}", "0".repeat(64)),
            ),
        ];
        let outcome = handle(
            fixture.dir.path(),
            &fixture.pool,
            &fixture.master,
            "deploy",
            &bad,
            b"{}",
        )
        .await
        .unwrap();
        assert_eq!(
            outcome,
            Outcome::Refused(Refusal::Signature),
            "the signature is checked first"
        );
        fixture.store.close().await;
    }

    async fn event_context(fixture: &Fixture) -> Arc<crate::transport::HubContext> {
        Arc::new(crate::transport::HubContext {
            store: fixture.store.clone(),
            registry: crate::session::SessionRegistry::new(),
            approval_public_key: String::new(),
            approval_key_id: String::new(),
            heartbeat_interval_secs: 5,
            spill_root: std::path::PathBuf::new(),
            data_dir: fixture.dir.path().to_path_buf(),
            allowed_subnets: Vec::new(),
            draining: std::sync::atomic::AtomicBool::new(false),
        })
    }

    #[tokio::test]
    async fn an_event_trigger_fires_once_inside_its_window() {
        // A machine that flaps reconnects repeatedly. The event is remembered by
        // machine, so the second arrival inside the window starts nothing.
        let fixture = fixture().await;
        let argv = vec!["date".to_owned()];
        let trigger = aerie_store::triggers::create(
            &fixture.pool,
            &NewTrigger {
                name: "on-arrival",
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                container: None,
                require_keys: &[],
                filter: None,
                on_event: Some("machine.online"),
            },
        )
        .await
        .unwrap();
        let context = event_context(&fixture).await;

        fire_event(fixture.dir.path(), &context, "machine.online", "machine-1").await;
        fire_event(fixture.dir.path(), &context, "machine.online", "machine-1").await;

        let seen: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM trigger_events WHERE trigger_id = $1")
                .bind(&trigger.id)
                .fetch_one(&fixture.pool)
                .await
                .unwrap();
        assert_eq!(seen, 1, "the second arrival inside the window is coalesced");
        // Another machine's arrival is its own event.
        fire_event(fixture.dir.path(), &context, "machine.online", "machine-2").await;
        let seen: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM trigger_events WHERE trigger_id = $1")
                .bind(&trigger.id)
                .fetch_one(&fixture.pool)
                .await
                .unwrap();
        assert_eq!(seen, 2);
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn a_hub_driven_trigger_cannot_be_started_by_a_request() {
        // A trigger that follows a machine event or a poll has no URL, and its identity
        // is not a secret the operator was given. Answering a signed request for one
        // would let a caller start work that was meant to follow the fleet.
        let fixture = fixture().await;
        let argv = vec!["date".to_owned()];
        for name in ["by-event", "by-poll"] {
            aerie_store::triggers::create(
                &fixture.pool,
                &NewTrigger {
                    name,
                    machine_id: None,
                    argv: &argv,
                    cwd: "/tmp",
                    container: None,
                    require_keys: &[],
                    filter: None,
                    on_event: (name == "by-event").then_some("machine.online"),
                },
            )
            .await
            .unwrap();
        }
        aerie_store::triggers::set_poll(
            &fixture.pool,
            "by-poll",
            "http://127.0.0.1:9/items",
            60,
            "next",
            "X-Cursor",
            0,
        )
        .await
        .unwrap();

        for name in ["by-event", "by-poll"] {
            let headers = headers_named(&fixture, name, now_unix(), b"{}").await;
            let outcome = handle(
                fixture.dir.path(),
                &fixture.pool,
                &fixture.master,
                name,
                &headers,
                b"{}",
            )
            .await
            .unwrap();
            assert_eq!(
                outcome,
                Outcome::Refused(Refusal::Unknown),
                "{name} must not answer a request"
            );
        }
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn a_connector_fires_once_per_cursor() {
        // A real endpoint on loopback, answering the same cursor twice and then a new
        // one: the first poll establishes the cursor, the second has nothing new, and
        // the third is one event.
        let fixture = fixture().await;
        let argv = vec!["date".to_owned()];
        let created = aerie_store::triggers::create(
            &fixture.pool,
            &NewTrigger {
                name: "connector",
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                container: None,
                require_keys: &[],
                filter: None,
                on_event: None,
            },
        )
        .await
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for cursor in ["1", "1", "2"] {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
                let mut buffer = vec![0u8; 2048];
                let _ = stream.read(&mut buffer).await;
                let body = format!("{{\"next\":\"{cursor}\"}}");
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes()).await;
            }
        });
        let trigger = aerie_store::triggers::set_poll(
            &fixture.pool,
            "connector",
            &format!("http://127.0.0.1:{}/items", address.port()),
            60,
            "next",
            "X-Cursor",
            0,
        )
        .await
        .unwrap();

        let context = event_context(&fixture).await;
        // No machine is active, so the gate refuses every dispatch; what matters is
        // how many times the poll produced an event.
        for _ in 0..3 {
            poll_once(fixture.dir.path(), &fixture.pool, &trigger, now_unix())
                .await
                .unwrap();
        }
        let polls: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM audit_events WHERE action = 'trigger.polled'")
                .fetch_one(&fixture.pool)
                .await
                .unwrap();
        assert_eq!(
            polls, 2,
            "the first cursor and the third poll, not the middle one"
        );
        let after = get_by_name(&fixture.pool, "connector").await.unwrap();
        assert_eq!(after.poll_cursor.as_deref(), Some("2"));
        assert!(after.poll_next_at.unwrap() > 0);
        let _ = context;
        let _ = created;
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn a_connector_sends_its_credential_and_never_the_plaintext_in_the_audit() {
        let fixture = fixture().await;
        let argv = vec!["date".to_owned()];
        aerie_store::triggers::create(
            &fixture.pool,
            &NewTrigger {
                name: "guarded",
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                container: None,
                require_keys: &[],
                filter: None,
                on_event: None,
            },
        )
        .await
        .unwrap();
        // The endpoint answers a cursor only when it sees the credential header.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
            let mut buffer = vec![0u8; 4096];
            let read = stream.read(&mut buffer).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
            let body = if request.contains("Authorization: Bearer s3cret") {
                r#"{"next":"9"}"#
            } else {
                r#"{"next":""}"#
            };
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes()).await;
        });
        let trigger = aerie_store::triggers::set_poll(
            &fixture.pool,
            "guarded",
            &format!("http://127.0.0.1:{}/items", address.port()),
            60,
            "next",
            "X-Cursor",
            0,
        )
        .await
        .unwrap();
        let master = aerie_store::MasterKey::from_bytes([7u8; 32]);
        let sealed = aerie_store::SecretStore::new(&master)
            .unwrap()
            .seal("Bearer s3cret")
            .unwrap();
        aerie_store::triggers::set_credential(&fixture.pool, "guarded", "Authorization", &sealed)
            .await
            .unwrap();

        let now = now_unix();
        poll_once(fixture.dir.path(), &fixture.pool, &trigger, now)
            .await
            .unwrap();
        let after = get_by_name(&fixture.pool, "guarded").await.unwrap();
        assert_eq!(after.poll_cursor.as_deref(), Some("9"));
        // Nothing in the audit chain holds the plaintext or the sealed value.
        let rows: Vec<String> = sqlx::query_scalar("SELECT detail_json FROM audit_events")
            .fetch_all(&fixture.pool)
            .await
            .unwrap();
        for row in rows {
            assert!(
                !row.contains("s3cret"),
                "the credential reached the audit chain: {row}"
            );
            assert!(
                !row.contains("v1:"),
                "the sealed value reached the audit chain: {row}"
            );
        }
        fixture.store.close().await;
    }

    /// Creates a trigger whose command is a no-op, ready to poll.
    async fn connector(
        pool: &sqlx::AnyPool,
        name: &str,
        url: &str,
    ) -> aerie_store::triggers::Trigger {
        let argv = vec!["date".to_owned()];
        aerie_store::triggers::create(
            pool,
            &NewTrigger {
                name,
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                container: None,
                require_keys: &[],
                filter: None,
                on_event: None,
            },
        )
        .await
        .unwrap();
        aerie_store::triggers::set_poll(pool, name, url, 60, "next", "X-Cursor", 0)
            .await
            .unwrap()
    }

    /// Serves the bodies in order, one per accepted connection.
    async fn serve_bodies(bodies: Vec<String>) -> std::net::SocketAddr {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for body in bodies {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
                let mut buffer = vec![0u8; 4096];
                let _ = stream.read(&mut buffer).await;
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes()).await;
            }
        });
        address
    }

    #[tokio::test]
    async fn a_connector_runs_each_event_once_even_when_the_window_is_repeated() {
        let fixture = fixture().await;
        // The same window twice, then a new one: a real endpoint that answers its whole
        // list every poll must not run the same work twice.
        let address = serve_bodies(vec![
            r#"{"next":"2","events":[{"id":"e1"},{"id":"e2"}]}"#.to_owned(),
            r#"{"next":"2","events":[{"id":"e1"},{"id":"e2"}]}"#.to_owned(),
            r#"{"next":"3","events":[{"id":"e2"},{"id":"e3"}]}"#.to_owned(),
        ])
        .await;
        let trigger = connector(
            &fixture.pool,
            "connector",
            &format!("http://127.0.0.1:{}/items", address.port()),
        )
        .await;
        // Each poll is a minute after the one before, which is what a real interval
        // looks like: dedupe has to outlive the poll, not just the second.
        let now = now_unix();
        for index in 0..3 {
            poll_once(
                fixture.dir.path(),
                &fixture.pool,
                &trigger,
                now + index * 60,
            )
            .await
            .unwrap();
        }
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT detail_json FROM audit_events WHERE action = 'trigger.polled' ORDER BY id",
        )
        .fetch_all(&fixture.pool)
        .await
        .unwrap();
        let ids: Vec<String> = ids
            .iter()
            .map(|row| {
                let value: serde_json::Value = serde_json::from_str(row).unwrap();
                value["cursor"].as_str().unwrap_or_default().to_owned()
            })
            .collect();
        assert_eq!(ids, vec!["e1", "e2", "e3"], "each event ran once");
        let after = get_by_name(&fixture.pool, "connector").await.unwrap();
        assert_eq!(after.poll_cursor.as_deref(), Some("3"));
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn an_event_without_an_id_and_a_flood_are_both_refused() {
        let fixture = fixture().await;
        let mut flood = String::from("{\"next\":\"2\",\"events\":[");
        for index in 0..MAX_EVENTS_PER_POLL + 1 {
            if index > 0 {
                flood.push(',');
            }
            flood.push_str(&format!("{{\"id\":\"{index}\"}}"));
        }
        flood.push_str("]}");
        let address = serve_bodies(vec![
            r#"{"next":"2","events":[{"summary":"no id"}]}"#.to_owned(),
            flood,
        ])
        .await;
        let trigger = connector(
            &fixture.pool,
            "connector",
            &format!("http://127.0.0.1:{}/items", address.port()),
        )
        .await;
        for _ in 0..2 {
            poll_once(fixture.dir.path(), &fixture.pool, &trigger, now_unix())
                .await
                .unwrap();
        }
        let reasons: Vec<String> = sqlx::query_scalar(
            "SELECT detail_json FROM audit_events WHERE action = 'trigger.poll_failed' ORDER BY id",
        )
        .fetch_all(&fixture.pool)
        .await
        .unwrap();
        assert_eq!(reasons.len(), 2, "both answers were refused");
        assert!(reasons[0].contains("no usable"), "{}", reasons[0]);
        assert!(reasons[1].contains("may carry 50"), "{}", reasons[1]);
        let polls: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM audit_events WHERE action = 'trigger.polled'")
                .fetch_one(&fixture.pool)
                .await
                .unwrap();
        assert_eq!(polls, 0, "a refused schema starts nothing");
        // The cursor did not move either, so the same window is asked for again.
        let after = get_by_name(&fixture.pool, "connector").await.unwrap();
        assert_eq!(after.poll_cursor, None);
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn an_expired_credential_is_refreshed_and_the_new_one_is_used() {
        let fixture = fixture().await;
        // The poll endpoint refuses the first token and accepts the second.
        let poll_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let poll_address = poll_listener.local_addr().unwrap();
        tokio::spawn(async move {
            for answer in 0..2 {
                let Ok((mut stream, _)) = poll_listener.accept().await else {
                    return;
                };
                use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
                let mut buffer = vec![0u8; 4096];
                let read = stream.read(&mut buffer).await.unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
                let response = if answer == 0 {
                    "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n".to_owned()
                } else if request.contains("old-token") {
                    // The hub asked again with the token it already had.
                    "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n".to_owned()
                } else {
                    let body = r#"{"next":"5"}"#;
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}",
                        body.len(),
                        body
                    )
                };
                let _ = stream.write_all(response.as_bytes()).await;
            }
        });
        let refresh_address = serve_bodies(vec![
            r#"{"access_token":"new-token","expires_in":3600}"#.to_owned(),
        ])
        .await;

        let trigger = connector(
            &fixture.pool,
            "guarded",
            &format!("http://127.0.0.1:{}/items", poll_address.port()),
        )
        .await;
        let store = aerie_store::SecretStore::new(&fixture.master).unwrap();
        let sealed = store.seal("old-token").unwrap();
        aerie_store::triggers::set_credential(&fixture.pool, "guarded", "Authorization", &sealed)
            .await
            .unwrap();
        let refresh_token = store.seal("refresh-one").unwrap();
        aerie_store::triggers::set_refresh(
            &fixture.pool,
            "guarded",
            Some(&format!(
                "http://127.0.0.1:{}/token",
                refresh_address.port()
            )),
            Some(&refresh_token),
            None,
        )
        .await
        .unwrap();

        poll_once(fixture.dir.path(), &fixture.pool, &trigger, now_unix())
            .await
            .unwrap();
        let after = get_by_name(&fixture.pool, "guarded").await.unwrap();
        assert_eq!(
            after.poll_cursor.as_deref(),
            Some("5"),
            "the poll succeeded with the refreshed credential"
        );
        let refreshed: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_events WHERE action = 'trigger.refreshed'",
        )
        .fetch_one(&fixture.pool)
        .await
        .unwrap();
        assert_eq!(refreshed, 1);
        // The new credential is sealed, and neither token is anywhere in the chain.
        let state = aerie_store::triggers::credential_state(&fixture.pool, &trigger.id)
            .await
            .unwrap()
            .expect("a credential");
        assert_eq!(store.open(&state.sealed).unwrap().expose(), "new-token");
        assert!(state.expires_at.is_some(), "the expiry was recorded");
        let rows: Vec<String> = sqlx::query_scalar("SELECT detail_json FROM audit_events")
            .fetch_all(&fixture.pool)
            .await
            .unwrap();
        for row in rows {
            assert!(
                !row.contains("old-token"),
                "a token reached the chain: {row}"
            );
            assert!(
                !row.contains("new-token"),
                "a token reached the chain: {row}"
            );
            assert!(
                !row.contains("refresh-one"),
                "a token reached the chain: {row}"
            );
        }
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn a_failed_poll_is_recorded_and_waits_its_interval() {
        let fixture = fixture().await;
        let argv = vec!["date".to_owned()];
        aerie_store::triggers::create(
            &fixture.pool,
            &NewTrigger {
                name: "broken",
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                container: None,
                require_keys: &[],
                filter: None,
                on_event: None,
            },
        )
        .await
        .unwrap();
        // A port nothing listens on.
        let trigger = aerie_store::triggers::set_poll(
            &fixture.pool,
            "broken",
            "http://127.0.0.1:9/items",
            60,
            "next",
            "X-Cursor",
            0,
        )
        .await
        .unwrap();
        let now = now_unix();
        poll_once(fixture.dir.path(), &fixture.pool, &trigger, now)
            .await
            .unwrap();
        let failed: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_events WHERE action = 'trigger.poll_failed'",
        )
        .fetch_one(&fixture.pool)
        .await
        .unwrap();
        assert_eq!(failed, 1);
        let after = get_by_name(&fixture.pool, "broken").await.unwrap();
        assert_eq!(
            after.poll_next_at,
            Some(now + 60),
            "the next poll waits its interval"
        );
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn a_disabled_event_trigger_does_not_fire() {
        let fixture = fixture().await;
        let argv = vec!["date".to_owned()];
        aerie_store::triggers::create(
            &fixture.pool,
            &NewTrigger {
                name: "on-arrival",
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                container: None,
                require_keys: &[],
                filter: None,
                on_event: Some("machine.online"),
            },
        )
        .await
        .unwrap();
        aerie_store::triggers::set_enabled(&fixture.pool, "on-arrival", false)
            .await
            .unwrap();
        let context = event_context(&fixture).await;
        fire_event(fixture.dir.path(), &context, "machine.online", "m-1").await;
        let seen: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM trigger_events")
            .fetch_one(&fixture.pool)
            .await
            .unwrap();
        assert_eq!(seen, 0);
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn a_body_without_a_required_key_is_refused() {
        let fixture = fixture().await;
        let keys = vec!["ref".to_owned()];
        let argv = vec!["date".to_owned()];
        aerie_store::triggers::create(
            &fixture.pool,
            &NewTrigger {
                name: "needs-ref",
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                container: None,
                require_keys: &keys,
                filter: None,
                on_event: None,
            },
        )
        .await
        .unwrap();
        let now = now_unix();
        let trigger = get_by_name(&fixture.pool, "needs-ref").await.unwrap();
        let body = b"{\"other\":1}";
        let headers = vec![
            ("x-aerie-timestamp".to_owned(), now.to_string()),
            (
                "x-aerie-signature".to_owned(),
                sign(
                    &fixture.master,
                    &trigger.id,
                    trigger.secret_version,
                    now,
                    body,
                ),
            ),
        ];
        let outcome = handle(
            fixture.dir.path(),
            &fixture.pool,
            &fixture.master,
            "needs-ref",
            &headers,
            body,
        )
        .await
        .unwrap();
        assert_eq!(outcome, Outcome::Refused(Refusal::Schema));
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn a_filter_that_does_not_match_starts_no_work() {
        let fixture = fixture().await;
        let argv = vec!["date".to_owned()];
        aerie_store::triggers::create(
            &fixture.pool,
            &NewTrigger {
                name: "only-main",
                machine_id: None,
                argv: &argv,
                cwd: "/tmp",
                container: None,
                require_keys: &[],
                filter: Some("ref=main"),
                on_event: None,
            },
        )
        .await
        .unwrap();
        let now = now_unix();
        let trigger = get_by_name(&fixture.pool, "only-main").await.unwrap();
        let body = b"{\"ref\":\"other\"}";
        let headers = vec![
            ("x-aerie-timestamp".to_owned(), now.to_string()),
            (
                "x-aerie-signature".to_owned(),
                sign(
                    &fixture.master,
                    &trigger.id,
                    trigger.secret_version,
                    now,
                    body,
                ),
            ),
        ];
        let outcome = handle(
            fixture.dir.path(),
            &fixture.pool,
            &fixture.master,
            "only-main",
            &headers,
            body,
        )
        .await
        .unwrap();
        assert_eq!(outcome, Outcome::Filtered);
        fixture.store.close().await;
    }

    #[tokio::test]
    async fn a_disabled_trigger_is_refused() {
        let fixture = fixture().await;
        aerie_store::triggers::set_enabled(&fixture.pool, "deploy", false)
            .await
            .unwrap();
        let headers = headers(&fixture, now_unix(), b"{}").await;
        let outcome = handle(
            fixture.dir.path(),
            &fixture.pool,
            &fixture.master,
            "deploy",
            &headers,
            b"{}",
        )
        .await
        .unwrap();
        assert_eq!(outcome, Outcome::Refused(Refusal::Unknown));
        fixture.store.close().await;
    }
}
