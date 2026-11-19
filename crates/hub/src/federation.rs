//! The sending half of federation: one signed message to one paired peer.
//!
//! §7.49.145 left this open. The listener could read a signed message and nothing could
//! send one, so the bodies were reachable only by anything that could sign, which is a
//! description of a test and not of a product.
//!
//! # What the sender needs and what it must not need
//!
//! It needs the peer's endpoint and its own signing key. It must not need anything that
//! only the peer holds: the envelope names the sender by the fingerprint of the key that
//! signed it, so a peer can address an installation it has never heard from. That is why
//! [`aerie_store::federation::verify`] resolves a fingerprint and not a row identifier.
//!
//! # The endpoint is checked twice
//!
//! `pair` refuses an endpoint that is not `https` or loopback plaintext, and this module
//! refuses it again when it parses the endpoint into a [`Target`]. The second check is not
//! redundant: a row can be edited by something that is not this code, and the parse is
//! where a scheme actually becomes a connection.
//!
//! # A refusal is an answer
//!
//! A peer answers a delegation it will not accept with HTTP 200 and `refused` inside the
//! body, because the message was authentic and the answer is no. This module keeps that
//! shape: the refusal is a value, recorded as a row, and never an error. Only a transport
//! failure, a malformed answer, or a peer that cannot be reached is an error.

use aerie_core::{AerieError, Result};
use aerie_store::secret_store::MasterKey;
use sqlx::AnyPool;

use crate::api::FEDERATION_PATH;
use crate::http::{self, Limits, Target};

/// The endpoint as a target, and the path the message goes to.
///
/// A hub that sits behind a reverse proxy at a subpath keeps working, because the path in
/// the endpoint is kept and the message path is appended to it. The scheme decides TLS and
/// is not inferred from the host: `http` to anything but loopback is refused here as it is
/// at pairing.
///
/// # Errors
///
/// Returns [`AerieError::Config`] when the endpoint is not a URL this installation may
/// send to.
pub(crate) fn split_endpoint(endpoint: &str) -> Result<(Target, String)> {
    let endpoint = endpoint.trim().trim_end_matches('/');
    let (scheme, rest) = endpoint.split_once("://").ok_or_else(|| {
        AerieError::Config(format!("the peer endpoint {endpoint:?} names no scheme"))
    })?;
    let (authority, path) = match rest.split_once('/') {
        Some((authority, path)) => (authority, format!("/{path}")),
        None => (rest, String::new()),
    };
    if authority.is_empty() {
        return Err(AerieError::Config(format!(
            "the peer endpoint {endpoint:?} names no host"
        )));
    }
    let default_port = match scheme {
        "https" => 443,
        "http" => 80,
        other => {
            return Err(AerieError::Config(format!(
                "the peer endpoint {endpoint:?} uses {other}, and a peer is reached over \
                 https or over http to a loopback address"
            )));
        }
    };
    // An IPv6 literal is bracketed, so a colon inside the brackets is part of the host
    // and not a port separator.
    let (host, port) = match authority.strip_prefix('[') {
        Some(rest) => {
            let (inside, after) = rest.split_once(']').ok_or_else(|| {
                AerieError::Config(format!("the peer endpoint {endpoint:?} has an unclosed ["))
            })?;
            (
                inside.to_owned(),
                after.strip_prefix(':').map(str::to_owned),
            )
        }
        None => match authority.rsplit_once(':') {
            Some((host, port)) => (host.to_owned(), Some(port.to_owned())),
            None => (authority.to_owned(), None),
        },
    };
    let port: u16 = match port {
        Some(port) => port.parse().map_err(|_| {
            AerieError::Config(format!(
                "the peer endpoint {endpoint:?} has a port that is not a number"
            ))
        })?,
        None => default_port,
    };
    if port == 0 {
        return Err(AerieError::Config(format!(
            "the peer endpoint {endpoint:?} has port zero"
        )));
    }
    let tls = scheme == "https";
    if !tls && !http::is_loopback_host(&host) {
        return Err(AerieError::Config(format!(
            "the peer endpoint {endpoint:?} is plaintext and not loopback, so a message \
             would travel in the clear"
        )));
    }
    Ok((
        Target { host, port, tls },
        format!("{path}{FEDERATION_PATH}"),
    ))
}

/// The body of a message that asks a peer whether it is there.
#[must_use]
pub fn ping_body() -> String {
    r#"{"kind":"ping"}"#.to_owned()
}

/// The body of a message that asks a peer for its counts.
#[must_use]
pub fn status_body() -> String {
    r#"{"kind":"status"}"#.to_owned()
}

/// The artifacts a pairing does not carry, and why each is refused.
///
/// A pairing says that two installations may coordinate work: a job, its result, and a count of
/// what is running. Every other thing one hub holds is somebody else's, and a peer that asked for
/// it would be asking for a decision this installation has not made. The list is here rather than
/// in a document because the refusal has to name the artifact and the reason, and a refusal that
/// said only "not accepted" would send a peer looking for a typo.
///
/// §7.49.152 and §7.49.153 added the two that are carried — a project name and a review count —
/// and each has its own row. This is the rest, refused by name (plan §7.49.185).
pub const NOT_IMPLIED: &[(&str, &str)] = &[
    (
        "evidence",
        "an evidence bundle names the people who produced it, and a pairing is between two \
         installations rather than between those people",
    ),
    (
        "review.decisions",
        "a review decision carries a reason written for one team, and a peer has no grant that \
         lets it read what a reviewer said about somebody else's work",
    ),
    (
        "job.history",
        "job history is every command this installation ran and its output, which is the whole of \
         what a team does rather than a count of what is open",
    ),
    (
        "machines",
        "a machine list names hosts a peer could address, and the status message answered with a \
         count for exactly that reason",
    ),
    (
        "members",
        "a member list names people, and a pairing names a team; identifying individuals across an \
         installation boundary needs their consent and not a pairing",
    ),
];

/// The operations a peer may not ask this installation to perform.
///
/// A pairing says two installations may coordinate work. It does not make one of them able to
/// change state in the other, because every state change here is attributable to a person and a
/// peer is not one. Each entry is the operation and the reason, and the reason is the decision
/// [ADR 0023](../docs/decisions/0023-no-peer-actions.md) took (plan §7.49.189).
pub const NOT_DELEGATED: &[(&str, &str)] = &[
    (
        "review.assign",
        "an assignment claims that a particular member here will do the work, and a peer cannot \
         know who is available or ask them to answer for another installation's request",
    ),
    (
        "review.decide",
        "an approval is signed evidence, and a decision across the boundary would be evidence \
         signed by this installation for a reviewer it never had",
    ),
    (
        "review.escalate",
        "escalation names the next role and then the owner, and both are people here",
    ),
    (
        "job.cancel",
        "a peer that could cancel work here could end a job a member started and was approved \
         for, and the audit row would name a peer where it must name a person",
    ),
    (
        "machine.evict",
        "eviction closes a session and settles its jobs, and a paired installation is not a party \
         to the relationship between this hub and its own machines",
    ),
    (
        "persist.approve",
        "an approved persistence change is bound to a live hash and is single use, and a peer that \
         could approve one could pin content on a host it does not administer",
    ),
];

/// Returns the sentence that refuses one operation, or `None` when it is not on the list.
#[must_use]
pub fn not_delegated(kind: &str) -> Option<&'static str> {
    NOT_DELEGATED
        .iter()
        .find(|(name, _)| *name == kind)
        .map(|(_, reason)| *reason)
}

/// Returns the sentence that refuses one artifact, or `None` when the artifact is not on the list.
#[must_use]
pub fn not_implied(kind: &str) -> Option<&'static str> {
    NOT_IMPLIED
        .iter()
        .find(|(name, _)| *name == kind)
        .map(|(_, reason)| *reason)
}

/// The body of a message that asks a peer which of its team's projects it may show.
///
/// It carries nothing, and that is the design: the team comes from the pairing, so a peer asks
/// about the team it was paired for and cannot name another.
#[must_use]
pub fn projects_body() -> String {
    r#"{"kind":"team.projects"}"#.to_owned()
}

/// The body of a message that asks a peer how the reviews of its shared projects stand.
#[must_use]
pub fn reviews_body() -> String {
    r#"{"kind":"team.reviews"}"#.to_owned()
}

/// The body of a message that asks a peer to run one command.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the argv is empty or the cwd is blank, so a
/// message that cannot be acted on is refused here rather than at the peer.
pub fn run_body(machine: &str, cwd: &str, argv: &[String], origin_job: &str) -> Result<String> {
    if argv.is_empty() {
        return Err(AerieError::Invalid(
            "a delegated job names an argument vector".to_owned(),
        ));
    }
    if cwd.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a delegated job names a working directory".to_owned(),
        ));
    }
    serde_json::to_string(&serde_json::json!({
        "kind": "job.run",
        "machine": machine,
        "cwd": cwd,
        "argv": argv,
        "origin_job": origin_job,
    }))
    .map_err(|e| AerieError::Internal(format!("the job.run body cannot be serialised: {e}")))
}

/// What one peer owes the installation that asked it to run something.
pub struct Outcome<'a> {
    /// The asking hub's identifier for the request, echoed back so it can be joined.
    pub origin_job: &'a str,
    /// This installation's job identifier.
    pub remote_job: &'a str,
    /// The status the job ended in.
    pub status: &'a str,
    /// The exit code, when there is one.
    pub exit_code: Option<i32>,
    /// The signal that ended it, when one did.
    pub signal: Option<i32>,
    /// The reason this installation gave, when it gave one.
    pub reason: Option<&'a str>,
    /// The newest bytes of the job's standard output, already cut.
    pub output_tail: &'a str,
    /// True when the output was cut to fit.
    pub truncated: bool,
}

/// The most output one answer carries.
///
/// The receiving side refuses more than this, so the cut happens here where the sender can
/// say it happened. The value is half the receiver's limit, which leaves room for the rest of
/// the body and keeps the message well inside the envelope cap.
pub const MAX_RESULT_TAIL: usize = 8 * 1024;

/// The body of a message that reports what a delegated job did.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the status is not one a job can end in, so a message
/// the peer would refuse is not sent.
pub fn result_body(outcome: &Outcome<'_>) -> Result<String> {
    if !matches!(outcome.status, "exited" | "failed" | "cancelled") {
        return Err(AerieError::Invalid(format!(
            "{:?} is not a status a job can end in",
            outcome.status
        )));
    }
    serde_json::to_string(&serde_json::json!({
        "kind": "job.result",
        "origin_job": outcome.origin_job,
        "remote_job": outcome.remote_job,
        "status": outcome.status,
        "exit_code": outcome.exit_code,
        "signal": outcome.signal,
        "reason": outcome.reason,
        "output_tail": outcome.output_tail,
        "truncated": outcome.truncated,
    }))
    .map_err(|e| AerieError::Internal(format!("the job.result body cannot be serialised: {e}")))
}

/// The answer to one message.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Answer {
    /// The body the peer sent back, as JSON.
    pub body: serde_json::Value,
}

/// Signs one body and sends it to one paired peer.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no peer has that identifier,
/// [`AerieError::PolicyDenied`] for a revoked peer, [`AerieError::Config`] for an endpoint
/// that is not safe, and [`AerieError::Protocol`] for a transport failure or an answer
/// that is not JSON.
pub async fn send(pool: &AnyPool, master: &MasterKey, peer_id: &str, body: &str) -> Result<Answer> {
    let peer = aerie_store::federation::peer(pool, peer_id).await?;
    if peer.revoked {
        return Err(AerieError::PolicyDenied(format!(
            "the peer {peer_id} is revoked, so nothing may be sent to it"
        )));
    }
    let (target, path) = split_endpoint(&peer.endpoint)?;
    let nonce = uuid::Uuid::new_v4().to_string();
    let issued_at = aerie_core::now_unix();
    let signed = aerie_store::federation::signed_bytes(&nonce, issued_at, body);
    let (key, signature) = aerie_store::hub_keys::sign_bytes_for(
        pool,
        master,
        aerie_store::hub_keys::FEDERATION_ROLE,
        &signed,
    )
    .await?;
    let envelope = serde_json::to_vec(&serde_json::json!({
        "fingerprint": key_fingerprint(&key)?,
        "nonce": nonce,
        "issued_at": issued_at,
        "body": body,
        "signature": signature,
    }))
    .map_err(|e| AerieError::Internal(format!("the envelope cannot be serialised: {e}")))?;
    let request = http::post_request(
        &target,
        &path,
        &[("X-Aerie-Peer", &peer.fingerprint)],
        "application/json",
        &envelope,
    )?;
    let response = http::exchange(&target, &Limits::default(), &request).await?;
    if response.status != 200 {
        let text = String::from_utf8_lossy(&response.body);
        return Err(AerieError::Protocol(format!(
            "the peer answered {}: {}",
            response.status,
            text.chars().take(512).collect::<String>()
        )));
    }
    let body = serde_json::from_slice(&response.body)
        .map_err(|e| AerieError::Protocol(format!("the peer's answer is not JSON: {e}")))?;
    Ok(Answer { body })
}

/// Builds the answer to one delegation from the job's own row and output.
///
/// The first send and a retry both come through here, so they cannot disagree about a job that
/// was read in a different order or an output tail that was cut twice.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the job row cannot be read, and
/// [`AerieError::Invalid`] when the status is not one a job can end in.
async fn answer_body(
    pool: &AnyPool,
    origin_job: &str,
    job_id: &str,
    status: &str,
    exit_code: Option<i32>,
    signal: Option<i32>,
    reason: Option<&str>,
) -> Result<(String, bool)> {
    let tail = match aerie_store::jobs::read_tail(
        pool,
        job_id,
        aerie_store::jobs::Stream::Stdout,
        MAX_RESULT_TAIL + 1,
    )
    .await
    {
        Ok(tail) => tail,
        Err(error) => {
            // An unreadable output is worth a loud line and still an answer: the status is
            // the part the asking installation cannot get anywhere else.
            tracing::warn!(job_id = %job_id, %error, "cannot read the output of a finished job");
            String::new()
        }
    };
    let truncated = tail.len() > MAX_RESULT_TAIL;
    let tail = if truncated {
        // Cut on a character boundary, because the body is JSON and half a character is not
        // a string.
        let mut cut = MAX_RESULT_TAIL;
        while cut > 0 && !tail.is_char_boundary(cut) {
            cut -= 1;
        }
        tail[..cut].to_owned()
    } else {
        tail
    };
    let body = result_body(&Outcome {
        origin_job,
        remote_job: job_id,
        status,
        exit_code,
        signal,
        reason,
        output_tail: &tail,
        truncated,
    })?;
    Ok((body, truncated))
}

/// Sends the answers that never arrived, and returns how many did.
///
/// The first answer is sent from a task when a job ends, and a peer that is offline at that
/// moment is told nothing. This is the other end of that: every delegation whose job has ended
/// and whose answer was never delivered is answered now, from the job's own row, so the answer
/// describes what happened rather than what this hub remembers of it.
///
/// It is synchronous on purpose. A retry is a command somebody ran, and its output is the
/// report of what it managed; a task per request would answer a question nobody waits for.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the pending list cannot be read. A send that fails is
/// counted and printed, not returned: one peer being offline must not stop the others.
pub async fn resend(pool: &AnyPool, master: &MasterKey) -> Result<(usize, usize, Vec<String>)> {
    use sqlx::Row as _;
    let pending = aerie_store::federation::unanswered(pool).await?;
    let mut sent = 0;
    let mut refused = 0;
    let mut failures = Vec::new();
    for delegation in pending {
        let Some(peer) = delegation.peer_hub_id.as_deref() else {
            continue;
        };
        let row =
            sqlx::query("SELECT status, exit_code, signal, failure_reason FROM jobs WHERE id = $1")
                .bind(&delegation.job_id)
                .fetch_optional(pool)
                .await?;
        let Some(row) = row else {
            failures.push(format!(
                "{} has no job row any more, so there is nothing to report",
                delegation.job_id
            ));
            continue;
        };
        let status: String = row.try_get("status")?;
        let exit_code: Option<i64> = row.try_get("exit_code")?;
        let signal: Option<i64> = row.try_get("signal")?;
        let reason: Option<String> = row.try_get("failure_reason")?;
        let body = match answer_body(
            pool,
            &delegation.origin_job,
            &delegation.job_id,
            &status,
            exit_code.and_then(|code| i32::try_from(code).ok()),
            signal.and_then(|signal| i32::try_from(signal).ok()),
            reason.as_deref(),
        )
        .await
        {
            Ok((body, _truncated)) => body,
            Err(error) => {
                failures.push(format!("{}: {}", delegation.job_id, error.message()));
                continue;
            }
        };
        match send(pool, master, peer, &body).await {
            Ok(answer) => {
                if let Some(refusal) = answer.body.get("refused").and_then(|v| v.as_str()) {
                    // The peer answered and would not take the result. Counting that as a
                    // failure and keeping the row unanswered is the honest reading: this
                    // installation still has not delivered an answer.
                    refused += 1;
                    failures.push(format!(
                        "{}: the peer refused it: {refusal}",
                        delegation.job_id
                    ));
                    continue;
                }
                aerie_store::federation::mark_answered(pool, &delegation.job_id).await?;
                sent += 1;
            }
            Err(error) => failures.push(format!("{}: {}", delegation.job_id, error.message())),
        }
    }
    Ok((sent, refused, failures))
}

/// Answers the installation that delegated one job, if this job was delegated in.
///
/// Called when a job ends. It does nothing for the jobs this installation started itself,
/// and it does nothing when the asking hub has no row here: pairing is an exchange, and a hub
/// that paired an installation which never paired back can be given work and not an answer.
/// The row records which of those two happened, so an operator can see why no reply was sent.
///
/// The answer is sent from a task of its own. A peer that is slow, or that has been switched
/// off since the request arrived, must not hold the agent session that ended the job, and a
/// failure to answer is a line in the log rather than a job that ends in the wrong state.
pub async fn announce(
    pool: &AnyPool,
    data_dir: &std::path::Path,
    job_id: &str,
    status: &str,
    exit_code: Option<i32>,
    signal: Option<i32>,
    reason: Option<&str>,
) {
    let delegation = match aerie_store::federation::delegation_for(pool, job_id).await {
        Ok(Some(delegation)) => delegation,
        Ok(None) => return,
        Err(error) => {
            tracing::warn!(job_id = %job_id, %error, "cannot read the delegation of a finished job");
            return;
        }
    };
    let Some(peer) = delegation.peer_hub_id.clone() else {
        tracing::info!(
            job_id = %job_id,
            requester = %delegation.sender_fingerprint,
            "the job was delegated by a hub this installation has no row for, so no answer is sent"
        );
        return;
    };
    let (body, truncated) = match answer_body(
        pool,
        &delegation.origin_job,
        job_id,
        status,
        exit_code,
        signal,
        reason,
    )
    .await
    {
        Ok(answer) => answer,
        Err(error) => {
            tracing::error!(job_id = %job_id, %error, "the answer to a delegation cannot be built");
            return;
        }
    };
    let pool = pool.clone();
    let data_dir = data_dir.to_path_buf();
    let job_id = delegation.job_id.clone();
    let origin_job = delegation.origin_job.clone();
    let status = status.to_owned();
    tokio::spawn(async move {
        let master = match crate::cli::open_master_key(&data_dir) {
            Ok(master) => master,
            Err(error) => {
                tracing::warn!(job_id = %job_id, %error, "no master key, so the answer is not sent");
                return;
            }
        };
        let outcome = match send(&pool, &master, &peer, &body).await {
            Ok(answer) => answer.body,
            Err(error) => {
                tracing::warn!(job_id = %job_id, peer = %peer, %error, "the answer to a delegation did not arrive");
                return;
            }
        };
        if let Err(error) = aerie_store::federation::mark_answered(&pool, &job_id).await {
            tracing::warn!(job_id = %job_id, %error, "the answer arrived and could not be recorded");
        }
        tracing::info!(job_id = %job_id, peer = %peer, "the answer to a delegation was delivered");
        if let Err(error) = aerie_store::append_audit(
            &pool,
            None,
            None,
            "job.result_sent",
            &serde_json::json!({
                "job_id": job_id,
                "origin_job": origin_job,
                "peer": peer,
                "status": status,
                "truncated": truncated,
                "answer": outcome,
            }),
        )
        .await
        {
            tracing::warn!(%error, "the audit row for job.result_sent failed");
        }
    });
}

/// How often the serving hub looks for a request past its deadline.
pub const PERIOD: std::time::Duration = std::time::Duration::from_secs(60);

/// Reports every request that has waited past its deadline, and returns how many.
///
/// A request the peer accepted and never answered is invisible otherwise: the retry in
/// §7.49.150 fixes the answer that could not be delivered, and this reports the one that never
/// came. The two go together — a person who is told "this peer has not answered for fifteen
/// minutes" runs the retry.
///
/// Writing the mark and the notification is one pass: the conditional update decides which
/// sweep reports, so two processes cannot both do it, and a failed audit write leaves the mark
/// set and the notification missing rather than repeating it for ever.
///
/// # Errors
///
/// Returns the store error when the query or a write fails. One request that loses a race to
/// another sweep is skipped rather than failing the pass.
pub async fn sweep(pool: &AnyPool, now: i64) -> Result<usize> {
    let late = aerie_store::federation::overdue(pool, now).await?;
    let mut reported = 0;
    for request in late {
        if !aerie_store::federation::mark_overdue(pool, &request.peer_job_id, now).await? {
            continue;
        }
        let summary = format!(
            "peer {} has not answered the request {} in {} minutes",
            request.peer_hub_id,
            request.origin_job,
            request.deadline_secs / 60
        );
        let note = crate::notify::Notification::new(
            "peer_job.overdue",
            crate::notify::Severity::Warning,
            &summary,
            None,
        )?;
        eprintln!("{}", note.line());
        // No actor: nobody did this, the hub did.
        aerie_store::append_audit(
            pool,
            None,
            None,
            "notification",
            &serde_json::json!({
                "event": note.event,
                "severity": note.severity.as_str(),
                "summary": note.summary,
                "transport": "local",
                "peer": request.peer_hub_id,
                "origin_job": request.origin_job,
                "remote_job": request.remote_job,
                "waiting_since": request.created_at,
                "deadline_secs": request.deadline_secs,
            }),
        )
        .await?;
        reported += 1;
    }
    Ok(reported)
}

/// Runs [`sweep`] every `period` for as long as the process serves.
///
/// A failed pass is logged and the loop continues: the next pass sees the same requests, and
/// stopping would turn a database blip into a request nobody is ever told about.
pub async fn run(pool: AnyPool, period: std::time::Duration) {
    let mut ticker = tokio::time::interval(period);
    loop {
        ticker.tick().await;
        match sweep(&pool, aerie_core::now_unix()).await {
            Ok(0) => {}
            Ok(count) => tracing::info!(count, "the federation sweep reported overdue requests"),
            Err(error) => {
                tracing::warn!(%error, "the federation sweep failed; the next pass retries")
            }
        }
    }
}

/// The fingerprint of one signing key, computed where pairing computes it.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the stored key is not hex, which is a row no
/// signature could have been made with either.
fn key_fingerprint(key: &aerie_store::hub_keys::HubKey) -> Result<String> {
    aerie_store::hub_keys::fingerprint(&key.public_key)
        .map_err(|e| AerieError::Storage(format!("the signing key is unusable: {e}")))
}

#[cfg(test)]
mod tests {

    #[test]
    fn every_artifact_a_pairing_does_not_carry_names_its_reason() {
        // The refusal is the answer a peer gets, so a name without a reason would send it looking
        // for a typo — and a duplicate would make one of the two unreachable.
        let mut seen = std::collections::BTreeSet::new();
        for (artifact, reason) in NOT_IMPLIED {
            assert!(seen.insert(*artifact), "{artifact} is listed twice");
            assert!(!reason.trim().is_empty(), "{artifact} has no reason");
            assert_eq!(not_implied(artifact), Some(*reason));
        }
        // The two that are carried are not on the list, and an unknown kind is not either: the
        // dispatcher answers that one separately.
        for carried in ["ping", "status", "team.projects", "team.reviews", "job.run"] {
            assert_eq!(
                not_implied(carried),
                None,
                "{carried} is refused as if it were not carried"
            );
        }
        assert_eq!(not_implied("nonsense"), None);
    }
    #[test]
    fn every_operation_a_peer_may_not_ask_for_names_its_reason() {
        // The reason is the whole answer: a peer that reads "refused" and nothing else will try
        // again, and one that reads a reason knows which local call to make instead.
        let mut seen = std::collections::BTreeSet::new();
        for (operation, reason) in NOT_DELEGATED {
            assert!(seen.insert(*operation), "{operation} is listed twice");
            assert!(!reason.trim().is_empty(), "{operation} has no reason");
            assert_eq!(not_delegated(operation), Some(*reason));
        }
        // An operation is not an artifact: the two lists answer different questions, so nothing
        // delegated is also refused as a read, and nothing carried is refused as an operation.
        for (operation, _) in NOT_DELEGATED {
            assert_eq!(
                not_implied(operation),
                None,
                "{operation} is refused as an artifact as well as an operation"
            );
        }
        for carried in [
            "ping",
            "status",
            "team.projects",
            "team.reviews",
            "job.run",
            "job.result",
        ] {
            assert_eq!(
                not_delegated(carried),
                None,
                "{carried} is carried but refused as an operation"
            );
        }
        assert_eq!(not_delegated("nonsense"), None);
    }

    use super::*;

    /// A store with one peer and one request that the peer accepted and never answered.
    async fn awaiting_peer() -> (aerie_store::Store, String) {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let owner =
            aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
                .await
                .unwrap();
        let actor = owner.user_id.to_string();
        let team = aerie_store::teams::create(store.pool(), "Lab", "lab", &actor)
            .await
            .unwrap();
        let key = aerie_core::hash::hex_encode(
            ed25519_dalek::SigningKey::from_bytes(&[4u8; 32])
                .verifying_key()
                .as_bytes(),
        );
        let peer = aerie_store::federation::pair(
            store.pool(),
            &team,
            "https://peer.example",
            &key,
            &actor,
        )
        .await
        .unwrap();
        let request = aerie_store::federation::record_outbound(
            store.pool(),
            &peer.id,
            "origin-1",
            "job.run",
            "{}",
            &serde_json::json!({"job": "remote-1"}),
        )
        .await
        .unwrap();
        // Backdated, because the deadline is about waiting and no test waits fifteen minutes.
        sqlx::query("UPDATE peer_jobs SET created_at = $2 WHERE id = $1")
            .bind(&request.id)
            .bind(aerie_core::now_unix() - aerie_store::federation::DEFAULT_DEADLINE_SECS - 1)
            .execute(store.pool())
            .await
            .unwrap();
        (store, request.id)
    }

    #[tokio::test]
    async fn a_request_that_waits_past_its_deadline_is_reported_once() {
        let (store, _request) = awaiting_peer().await;
        let now = aerie_core::now_unix();
        assert_eq!(sweep(store.pool(), now).await.unwrap(), 1);
        // The second pass sees the same request and reports nothing: the mark is what stops it.
        assert_eq!(sweep(store.pool(), now).await.unwrap(), 0);
        let rows: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_events WHERE action = 'notification' \
             AND detail_json LIKE '%peer_job.overdue%'",
        )
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert_eq!(rows, 1, "the deadline was reported {rows} times");
        store.close().await;
    }

    #[tokio::test]
    async fn a_request_that_has_not_waited_long_enough_is_not_reported() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let owner =
            aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
                .await
                .unwrap();
        let actor = owner.user_id.to_string();
        let team = aerie_store::teams::create(store.pool(), "Lab", "lab", &actor)
            .await
            .unwrap();
        let key = aerie_core::hash::hex_encode(
            ed25519_dalek::SigningKey::from_bytes(&[5u8; 32])
                .verifying_key()
                .as_bytes(),
        );
        let peer = aerie_store::federation::pair(
            store.pool(),
            &team,
            "https://peer.example",
            &key,
            &actor,
        )
        .await
        .unwrap();
        aerie_store::federation::record_outbound(
            store.pool(),
            &peer.id,
            "origin-1",
            "job.run",
            "{}",
            &serde_json::json!({"job": "remote-1"}),
        )
        .await
        .unwrap();
        assert_eq!(
            sweep(store.pool(), aerie_core::now_unix()).await.unwrap(),
            0
        );
        store.close().await;
    }

    #[test]
    fn a_remote_peer_is_reached_over_tls_on_the_default_port() {
        let (target, path) = split_endpoint("https://peer.example").unwrap();
        assert_eq!(target.host, "peer.example");
        assert_eq!(target.port, 443);
        assert!(target.tls);
        assert_eq!(path, FEDERATION_PATH);
    }

    #[test]
    fn a_loopback_peer_is_reached_in_plaintext_and_an_ipv6_literal_keeps_its_colons() {
        let (target, _path) = split_endpoint("http://127.0.0.1:9000").unwrap();
        assert!(!target.tls);
        assert_eq!(target.port, 9000);
        let (v6, _path) = split_endpoint("http://[::1]:9001").unwrap();
        assert_eq!(v6.host, "::1");
        assert_eq!(v6.port, 9001);
    }

    #[test]
    fn a_subpath_is_kept_because_a_hub_can_sit_behind_a_proxy() {
        let (_target, path) = split_endpoint("https://peer.example/aerie").unwrap();
        assert_eq!(path, format!("/aerie{FEDERATION_PATH}"));
    }

    #[test]
    fn a_plaintext_remote_endpoint_and_a_scheme_that_is_not_http_are_both_refused() {
        let plaintext = split_endpoint("http://peer.example");
        let error = plaintext.expect_err("a plaintext remote peer was accepted");
        assert!(
            error.message().contains("travel in the clear"),
            "the refusal says something else: {}",
            error.message()
        );
        assert!(split_endpoint("ftp://peer.example").is_err());
        assert!(split_endpoint("peer.example").is_err());
        assert!(split_endpoint("https://peer.example:0").is_err());
        assert!(split_endpoint("https://peer.example:port").is_err());
        assert!(split_endpoint("https://").is_err());
    }

    #[test]
    fn a_body_that_cannot_be_acted_on_is_refused_here_and_not_at_the_peer() {
        let argv = vec!["uname".to_owned()];
        assert!(run_body("machine-1", " ", &argv, "origin").is_err());
        assert!(run_body("machine-1", "/tmp", &[], "origin").is_err());
        let body = run_body("machine-1", "/tmp", &argv, "origin").unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(parsed["kind"], "job.run");
        assert_eq!(parsed["origin_job"], "origin");
    }
}
