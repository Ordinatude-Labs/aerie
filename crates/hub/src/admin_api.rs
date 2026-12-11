//! The admin read surface the user interface calls.
//!
//! Every route here is a `GET` that reads. Nothing changes state: a pause, a kill
//! switch, or a revocation stays on the command line, because a browser tab is the
//! easiest thing in this system to leave open.
//!
//! Authentication is an API key with the admin role. A read key is not enough: the
//! surface names machines, jobs, and audit rows, so it is a separate role on the same
//! row rather than a scope on the chat keys.

use aerie_core::Result;
use serde_json::json;
use sqlx::AnyPool;

/// The path of the status route.
pub const STATUS: &str = "/admin/status";

/// The path of the machine route.
pub const MACHINES: &str = "/admin/machines";

/// The path of the desktop route.
pub const DESKTOPS: &str = "/admin/desktops";

/// The path of the team route.
pub const TEAMS: &str = "/admin/teams";

/// The path of the job route.
pub const JOBS: &str = "/admin/jobs";

/// The path of the audit route.
pub const AUDIT: &str = "/admin/audit";

/// The path of the secrets route.
pub const SECRETS: &str = "/admin/secrets";

/// The path of the capture route.
pub const CAPTURES: &str = "/admin/captures";

/// The path that adds one provider. It is the only write on this surface.
pub const PROVIDERS: &str = "/admin/providers";

/// The path of the command requests waiting for a person. A model may propose a
/// command; it may not approve one, and this is the read that makes the queue visible.
pub const APPROVALS: &str = "/admin/approvals";

/// The path of the notifications a rule delivered to the window (ADR 0034).
pub const NOTIFICATIONS: &str = "/admin/notifications";

/// The path of the changes to protected files that a machine reported and nobody has decided.
pub const PERSIST: &str = "/admin/persist";

/// The header that carries the setup token.
pub const SETUP_TOKEN_HEADER: &str = "x-aerie-setup-token";

/// How many rows a list route returns at most.
pub const MAX_ROWS: i64 = 100;

/// The provider the running hub answers with, when it has one.
///
/// This is the process's own state and not the store's: the chat path takes its endpoint once at
/// startup, so a provider written afterwards is not in use until a restart. Naming both is what
/// lets the page say which of the two it means.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Running {
    /// The base URL the running hub sends to.
    pub base_url: String,
    /// The model it asks for.
    pub model: String,
}

impl Running {
    /// Builds one from a `(base_url, model)` pair.
    #[must_use]
    pub fn new(base_url: &str, model: &str) -> Self {
        Self {
            base_url: base_url.to_owned(),
            model: model.to_owned(),
        }
    }
}

/// The answer to one admin request: a status and a body.
///
/// `Debug` so a test can report what an unexpected answer was, and so a caller holding one can put it
/// in a log line without unwrapping the body by hand.
#[derive(Debug)]
pub struct Answer {
    /// The HTTP status.
    pub status: u16,
    /// The JSON body.
    pub body: serde_json::Value,
}

/// Answers one admin read, or reports that this path is not one.
///
/// Returns `None` for a path this module does not serve, so the caller can answer with
/// its own not-found.
///
/// # Errors
///
/// Returns a storage error when a query fails. A refusal is an [`Answer`], not an error.
pub async fn route(
    pool: &AnyPool,
    path: &str,
    running: Option<&Running>,
) -> Result<Option<Answer>> {
    match path {
        STATUS => Ok(Some(status(pool, running).await?)),
        MACHINES => Ok(Some(machines(pool).await?)),
        DESKTOPS => Ok(Some(desktops(pool).await?)),
        TEAMS => Ok(Some(teams(pool).await?)),
        JOBS => Ok(Some(jobs(pool).await?)),
        AUDIT => Ok(Some(audit(pool).await?)),
        SECRETS => Ok(Some(secrets(pool).await?)),
        CAPTURES => Ok(Some(captures(pool).await?)),
        APPROVALS => Ok(Some(approvals(pool).await?)),
        NOTIFICATIONS => Ok(Some(notifications(pool).await?)),
        PERSIST => Ok(Some(persist(pool).await?)),
        _ => Ok(None),
    }
}

/// Adds one secret provider, which is the only write this surface accepts.
///
/// A browser tab is not trusted with this decision on its own. The caller must hold an admin key
/// **and** present a setup token issued at the hub's own terminal
/// ([`aerie_store::setup_tokens`]), and the token names the provider and the kind it may
/// create. So a tab left open, or one somebody else is looking at, can add nothing: a person where
/// the hub runs has to have typed the command a moment before.
///
/// The credential in the body is the one thing here that must not outlive the call. It is sealed
/// with this hub's master key before the row is written, and the response carries the provider's
/// public fields and never the credential — not even its size.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the body is not one object with the fields a provider
/// needs, and [`AerieError::Storage`] when the row cannot be written. A refusal is an [`Answer`].
pub async fn create_provider(
    pool: &AnyPool,
    data_dir: &std::path::Path,
    headers: &[&str],
    body: &[u8],
    actor: &str,
) -> Result<Answer> {
    #[derive(serde::Deserialize)]
    struct Request {
        name: String,
        kind: String,
        #[serde(default)]
        auth_mode: String,
        #[serde(default)]
        path: String,
        #[serde(default)]
        host: String,
        #[serde(default)]
        allowed_vaults: Vec<String>,
        #[serde(default)]
        allowed_items: Vec<String>,
        #[serde(default = "default_rate_limit")]
        rate_limit_per_min: i64,
        #[serde(default)]
        credential: String,
    }
    fn default_rate_limit() -> i64 {
        30
    }
    let refused = |message: &str| Answer {
        status: 403,
        body: json!({
            "error": {
                "message": message,
                "type": "aerie_error",
                "code": "setup_token",
            }
        }),
    };
    let token = headers
        .iter()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case(SETUP_TOKEN_HEADER)
                .then(|| value.trim().to_owned())
        })
        .unwrap_or_default();
    if token.is_empty() {
        return Ok(refused(
            "a provider added from the interface needs a setup token: run `aerie-hub secret \
             setup-token <name> --kind <kind>` on the hub and paste what it prints",
        ));
    }
    let request: Request = match serde_json::from_slice(body) {
        Ok(request) => request,
        Err(error) => {
            return Ok(Answer {
                status: 400,
                body: json!({
                    "error": {
                        "message": format!("the body is not a provider: {error}"),
                        "type": "aerie_error",
                        "code": "invalid_request",
                    }
                }),
            });
        }
    };
    let kind = match aerie_store::secrets::Kind::parse(&request.kind) {
        Ok(kind) => kind,
        Err(error) => {
            return Ok(Answer {
                status: 400,
                body: json!({
                    "error": {
                        "message": error.message(),
                        "type": "aerie_error",
                        "code": "invalid_request",
                    }
                }),
            });
        }
    };
    let now = aerie_core::now_unix();
    // The token is spent before the row is written, and the spend is the check: one conditional
    // update, so two tabs submitting at the same moment cannot both add a provider.
    let spent = aerie_store::setup_tokens::consume(
        pool,
        &aerie_store::enrolment::hash_secret(&token),
        aerie_store::setup_tokens::Purpose::Provider,
        &request.name,
        kind.as_str(),
        now,
    )
    .await?;
    if !spent {
        return Ok(refused(
            "that setup token is not usable: it has expired, it was already spent, or it names \
             another provider or kind",
        ));
    }
    let sealed = if request.credential.is_empty() {
        String::new()
    } else {
        crate::secrets::sealer_for(pool, data_dir)
            .await?
            .seal(&request.credential)?
    };
    let provider = aerie_store::secrets::create(
        pool,
        &aerie_store::secrets::NewProvider {
            name: &request.name,
            kind,
            auth_mode: &request.auth_mode,
            sealed_credential: &sealed,
            path: &request.path,
            host: &request.host,
            allowed_vaults: &request.allowed_vaults,
            allowed_items: &request.allowed_items,
            rate_limit_per_min: request.rate_limit_per_min,
            created_by: Some(actor),
        },
    )
    .await?;
    Ok(Answer {
        status: 201,
        body: json!({
            "name": provider.name,
            "kind": provider.kind.as_str(),
            "enabled": provider.enabled,
            "host": provider.host,
            "path": provider.path,
            "allowed_vaults": provider.allowed_vaults,
            "allowed_items": provider.allowed_items,
            "rate_limit_per_min": provider.rate_limit_per_min,
        }),
    })
}

/// The captures that machines report as running, with the machine's hostname.
///
/// The hub holds these in memory and only while the reporting session is open
/// ([`crate::captures`]), so a machine whose agent is not connected cannot appear here: the banner
/// is a statement about a live process, and a stored row would outlive both the process and the
/// session.
///
/// The body is the kind, the account the consent names, and two times. It is not a frame, a path,
/// or anything the capture read, and there is no route that would add one: this surface is read
/// only.
async fn captures(pool: &AnyPool) -> Result<Answer> {
    let names: std::collections::BTreeMap<String, String> = aerie_store::jobs::list_machines(pool)
        .await?
        .into_iter()
        .map(|row| (row.id, row.hostname))
        .collect();
    let now = aerie_core::now_unix();
    let captures: Vec<serde_json::Value> = crate::captures::list(now)
        .into_iter()
        .map(|capture| {
            let hostname = names
                .get(&capture.machine)
                .cloned()
                .unwrap_or_else(|| capture.machine.clone());
            json!({
                "machine": capture.machine,
                "hostname": hostname,
                "kind": capture.kind,
                "account": capture.account,
                "started": capture.started,
                "ends": capture.ends,
                "seconds_left": (capture.ends - now).max(0),
            })
        })
        .collect();
    Ok(Answer {
        status: 200,
        body: json!({ "captures": captures }),
    })
}

/// The secret providers and the requests that are waiting for an answer.
///
/// The page that reads this exists so an owner can see what a machine is asking for without
/// logging into the machine. Two things are deliberately absent.
///
/// The answer is not a route. This surface is read only, and a form that typed a secret into a
/// browser tab would be the one write on it: a tab left open would then be able to allow a
/// request, and a route that stored a provider credential would be able to add a provider whose
/// host is somebody else's. The command to answer is printed instead, and the operator runs it
/// where the value never touches a page.
///
/// Nothing here holds a value. A provider is named by its kind, its host or path, its allowlist,
/// and its last health status; its sealed credential is not read. A pending request is named by
/// its purpose, its machine, its job, and its scope; the value does not exist yet, which is what
/// `pending` means.
async fn secrets(pool: &AnyPool) -> Result<Answer> {
    let mut providers = Vec::new();
    for provider in aerie_store::secrets::list(pool).await? {
        let health = aerie_store::secrets::latest_health(pool, &provider.name).await?;
        providers.push(json!({
            "name": provider.name,
            "kind": provider.kind.as_str(),
            "enabled": provider.enabled,
            "host": provider.host,
            "path": provider.path,
            "allowed_vaults": provider.allowed_vaults,
            "allowed_items": provider.allowed_items,
            "rate_limit_per_min": provider.rate_limit_per_min,
            "health": health.map(|health| json!({
                "status": health.status.as_str(),
                "at": health.checked_at,
                "error_class": health.error_class,
                "latency_ms": health.latency_ms,
            })),
        }));
    }
    let now = aerie_core::now_unix();
    let mut requests = Vec::new();
    for lease in
        aerie_store::secret_leases::in_state(pool, aerie_store::secret_leases::State::Pending)
            .await?
    {
        // A subtask's lease names the subtask and its kind, so the card says which one asks
        // instead of only which job. A lease without a subtask keeps the empty values.
        let subtask_kind = match &lease.subtask_id {
            Some(id) => aerie_store::subtasks::get(pool, id)
                .await
                .ok()
                .map(|subtask| subtask.kind),
            None => None,
        };
        requests.push(json!({
            "lease": lease.id,
            "machine": lease.machine_id,
            "job": lease.job_id,
            "subtask": lease.subtask_id,
            "subtask_kind": subtask_kind,
            "reference": lease.reference,
            "scope": lease.scope.as_str(),
            "field": lease.field,
            "purpose": lease.purpose,
            "requested_at": lease.requested_at,
            "waiting_secs": now.saturating_sub(lease.requested_at),
        }));
    }
    Ok(Answer {
        status: 200,
        body: json!({ "providers": providers, "requests": requests }),
    })
}

/// Every team with its members, its invitations, and its roles.
///
/// An invitation is shown by state, role, scope, and expiry. Its token and its
/// hash are not here: a hash is not a secret, but a list of them is a list of
/// things to try offline, and nothing in this interface needs either.
async fn teams(pool: &AnyPool) -> Result<Answer> {
    let overview = aerie_store::teams::overview(pool).await?;
    let teams: Vec<serde_json::Value> = overview
        .into_iter()
        .map(|row| {
            let members: Vec<serde_json::Value> = row
                .members
                .into_iter()
                .map(|member| {
                    json!({
                        "member": member.id,
                        "user": member.user_id,
                        "name": member.display_name,
                        "status": member.status,
                        "joined_at": member.joined_at,
                    })
                })
                .collect();
            let invitations: Vec<serde_json::Value> = row
                .invitations
                .into_iter()
                .map(|invitation| {
                    json!({
                        "invitation": invitation.id,
                        "role": invitation.role,
                        "scope_type": invitation.scope_type,
                        "scope_id": invitation.scope_id,
                        "expires_at": invitation.expires_at,
                        "accepted": invitation.accepted,
                        "revoked": invitation.revoked,
                    })
                })
                .collect();
            let roles: Vec<serde_json::Value> = row
                .roles
                .into_iter()
                .map(|role| {
                    json!({
                        "role": role.id,
                        "name": role.name,
                        "builtin": role.is_builtin,
                        "permissions": role.permissions,
                    })
                })
                .collect();
            json!({
                "id": row.team.id,
                "name": row.team.name,
                "slug": row.team.slug,
                "members": members,
                "invitations": invitations,
                "roles": roles,
            })
        })
        .collect();
    Ok(Answer {
        status: 200,
        body: json!({ "teams": teams }),
    })
}

/// Returns the refusal that a caller without the admin role receives.
#[must_use]
pub fn refused() -> Answer {
    Answer {
        status: 403,
        body: json!({
            "error": {
                "message": "this API key is not an admin key",
                "type": "aerie_error",
                "code": "invalid_api_key",
            }
        }),
    }
}

/// The command requests that are waiting for a person.
///
/// A model may propose a command; it may not approve one. This is the queue that
/// makes that visible: each row names the machine, the argument vector, and the
/// hash the approval will be bound to, and nothing here can approve anything. The
/// answer is a read, so a page — or the window — can show the request and leave the
/// decision where it belongs.
async fn approvals(pool: &AnyPool) -> Result<Answer> {
    let now = aerie_core::now_unix();
    let waiting = aerie_store::api_approvals::pending(pool).await?;
    let rows: Vec<serde_json::Value> = waiting
        .into_iter()
        .map(|approval| {
            json!({
                "id": approval.id,
                "machine": approval.machine_id,
                "argv": approval.argv,
                "action_hash": approval.action_hash,
                "requested_at": approval.created_at,
                "expires_at": approval.expires_at,
                "waiting_secs": now.saturating_sub(approval.created_at),
            })
        })
        .collect();
    Ok(Answer {
        status: 200,
        body: json!({ "approvals": rows }),
    })
}

/// The notifications a `desktop` channel delivered, ready for the window to draw.
///
/// The row is the delivery, so this is the transport's other half: the window asks from the last
/// identifier it announced and raises one notification per row (ADR 0034). The answer holds the
/// fixed payload and nothing else — no argv, no output, no prompt, no reply, no secret — because
/// the table has no column for one.
///
/// The table prunes itself by age when a notification is written, so this is a read and only a
/// read: a route that deleted rows would contradict what the window's prefix promises (ADR 0032).
async fn notifications(pool: &AnyPool) -> Result<Answer> {
    let rows = aerie_store::desktop_notifications::recent(pool, 0, MAX_ROWS).await?;
    Ok(Answer {
        status: 200,
        body: json!({ "notifications": rows }),
    })
}

/// The changes to protected files that are waiting for a decision.
///
/// This is the read half of the persistence approval flow. `aerie-hub persist approve` writes the
/// grant and the agent applies it; this names what that command would act on, with the summary the
/// agent reported and never a line of the file ([ADR 0035](../decisions/0035-the-content-of-a-protected-file-is-read-where-the-file-is.md)).
/// The content is read where the file is, with `aerie-agent persist diff`.
///
/// There is no approve and no revert here, and that is the decision rather than an omission: an
/// approval is a person's act with a signed grant, and a route that could write one would be a
/// second way to grant a change.
async fn persist(pool: &AnyPool) -> Result<Answer> {
    let now = aerie_core::now_unix();
    let rows: Vec<serde_json::Value> = aerie_store::persist_approvals::all_pending(pool)
        .await?
        .into_iter()
        .map(|(machine, change)| {
            json!({
                "machine": machine,
                "path": change.path,
                "live_hash": change.live_hash,
                "baseline_hash": change.baseline_hash,
                // The summary is the agent's own JSON, passed through unchanged: a summary this
                // build cannot read is absent rather than an error, because the hash is what an
                // approval binds to.
                "summary": change.summary,
                "reported_at": change.reported_at,
                "reported_age_secs": now.saturating_sub(change.reported_at),
            })
        })
        .collect();
    // The versions a machine kept when it replaced a baseline, so the surface can say what a
    // rollback would restore and how to ask for it. Each names the exact command, because this
    // route cannot issue the grant: an approval is a person's act with a signed grant, and a
    // button that minted one would be a second way to write a protected file.
    let versions: Vec<serde_json::Value> = aerie_store::persist_approvals::all_versions(pool)
        .await?
        .into_iter()
        .map(|(machine, version)| {
            json!({
                "machine": machine,
                "path": version.path,
                "version_hash": version.version_hash,
                "replaced_at": version.replaced_at,
                "replaced_age_secs": now.saturating_sub(version.replaced_at),
                "replaced_by": version.replaced_by,
                "rollback": format!(
                    "aerie-hub persist rollback --machine {machine} --path {} --version {} \
                     --reason '<why>'",
                    version.path, version.version_hash
                ),
            })
        })
        .collect();
    Ok(Answer {
        status: 200,
        body: json!({ "changes": rows, "versions": versions }),
    })
}

/// The hub's state in one answer.
async fn status(pool: &AnyPool, running: Option<&Running>) -> Result<Answer> {
    let machines: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM machines")
        .fetch_one(pool)
        .await?;
    let active: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM machines WHERE status = 'active'")
        .fetch_one(pool)
        .await?;
    let jobs: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM jobs WHERE status IN ('queued', 'running')")
            .fetch_one(pool)
            .await?;
    let audit: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM audit_events")
        .fetch_one(pool)
        .await?;
    let head: Option<String> =
        sqlx::query_scalar("SELECT hash FROM audit_events ORDER BY id DESC LIMIT 1")
            .fetch_optional(pool)
            .await?;
    let hold = aerie_store::fleet::hold(pool).await?;
    // Which hub serves, and for how long, is the question two hubs raise: an
    // operator needs to know that one is answering and the other is waiting, and
    // a stale epoch on the page is the first sign of a takeover.
    // A provider added after startup is stored and not in use, and nothing said so: the chat path
    // takes its endpoint once, so the hub keeps answering with the old one — or with none — until
    // it is restarted. Naming the stored provider beside the running one turns that from a mystery
    // into a sentence on the page.
    // The one the installation chose, not the one whose name sorts first: the page compares what is
    // stored with what is running, so it has to ask the same question the hub asks.
    let stored = aerie_store::providers::active(pool).await?;
    let restart_needed = match (&stored, running) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(provider), Some(running)) => {
            running.base_url != provider.base_url
                || provider.models.first().map(String::as_str) != Some(running.model.as_str())
        }
    };
    // The jobs the holder is running are the second question two hubs raise: a
    // draining hub stops taking new work and this number falls to zero, so the page
    // shows a handover in progress and not only a term that moved.
    let lease = match aerie_store::leases::current(pool, aerie_store::leases::HUB).await? {
        Some((holder, epoch, expires_at)) => {
            let jobs_held = aerie_store::jobs::held_by(pool, &holder).await?;
            Some(json!({
                "holder": holder,
                "epoch": epoch,
                "expires_at": expires_at,
                "jobs_held": jobs_held,
            }))
        }
        None => None,
    };
    Ok(Answer {
        status: 200,
        body: json!({
            "version": env!("CARGO_PKG_VERSION"),
            "protocol": aerie_protocol::PROTOCOL_VERSION.to_string(),
            "machines": { "total": machines, "active": active },
            "jobs": { "open": jobs },
            "audit": { "rows": audit, "head_hash": head },
            "fleet_hold": hold.map(|hold| json!({"reason": hold.reason, "since": hold.since})),
            "hub_lease": lease,
            "database": aerie_store::pool::dialect().name(),
            "provider": {
                "running": running.map(|running| json!({
                    "base_url": running.base_url,
                    "model": running.model,
                })),
                "stored": stored.map(|provider| json!({
                    "name": provider.name,
                    "base_url": provider.base_url,
                    "model": provider.models.first(),
                })),
                "restart_needed": restart_needed,
            },
        }),
    })
}

/// The fleet, one row per machine.
///
/// The row carries the two facts the security view needs to draw a machine as a
/// control surface: whether it is held, and the binary integrity hash the hub
/// recorded. Both are reads; stopping the machine stays on the command line.
async fn machines(pool: &AnyPool) -> Result<Answer> {
    let rows = aerie_store::jobs::list_machines(pool).await?;
    let holds: std::collections::BTreeMap<String, aerie_store::fleet::Hold> =
        aerie_store::fleet::machine_holds(pool)
            .await?
            .into_iter()
            .collect();
    let machines: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|row| {
            let hold = holds
                .get(&row.id)
                .map(|hold| json!({ "reason": hold.reason.clone(), "since": hold.since }));
            json!({
                "id": row.id,
                "name": row.name,
                "hostname": row.hostname,
                "os": row.os,
                "arch": row.arch,
                "status": row.status,
                "last_seen": row.last_seen,
                "held": hold,
                "integrity": row.integrity_hash,
            })
        })
        .collect();
    Ok(Answer {
        status: 200,
        body: json!({ "machines": machines }),
    })
}

/// The machine on this computer, in the terms a tool call uses.
///
/// The row is the hub's, and the statuses are the row's; the one thing the row cannot say is whether
/// anything is **listening** on that machine now. So the answer separates the two: `status` is what
/// was written (pending, active, quarantined, revoked) and `state` is what a tool call would find —
/// `active` only when a live session holds the slot, `absent` when the row is enrolled and nothing
/// answers, `pending` before the first session. A row that was revoked is reported as revoked: that
/// is a decision, not an absence.
///
/// The machine is the one whose host name is this host's, because the window reads over loopback and
/// therefore runs on the same computer as this hub. When several rows name it — a re-enrolment after
/// a reset — the one that is not revoked and was last heard from wins, so the footer shows the
/// machine a tool call would actually land on.
///
/// # Errors
///
/// Returns [`aerie_core::AerieError::Storage`] when the machine rows cannot be read.
pub async fn local_machine(
    pool: &AnyPool,
    sessions: Option<&crate::session::SessionRegistry>,
) -> Result<Answer> {
    let here = aerie_core::host::host_name_or_unknown();
    let rows = aerie_store::jobs::list_machines(pool).await?;
    let row = rows
        .into_iter()
        .filter(|row| row.hostname == here)
        .max_by_key(|row| (row.status != "revoked", row.last_seen.unwrap_or(0)));
    let Some(row) = row else {
        return Ok(Answer {
            status: 200,
            body: json!({ "machine": null }),
        });
    };
    let connected = match sessions {
        // A hub with no registry keeps no sessions, so nothing is connected. That is the honest
        // answer for the API-only listener: this process cannot reach an agent.
        Some(sessions) => sessions.connected()?.iter().any(|id| id == &row.id),
        None => false,
    };
    let state = match row.status.as_str() {
        "pending" => "pending",
        "quarantined" => "quarantined",
        "revoked" => "revoked",
        _ if connected => "active",
        _ => "absent",
    };
    Ok(Answer {
        status: 200,
        body: json!({
            "machine": {
                "id": row.id,
                "name": row.name,
                "hostname": row.hostname,
                "status": row.status,
                "state": state,
                "last_seen": row.last_seen,
                // The window reads this over loopback, so the row for this host is this window's
                // machine. It is stated rather than assumed by the reader of the answer.
                "local": true,
            },
        }),
    })
}

/// The live desktop sessions, one row per machine.
async fn desktops(pool: &AnyPool) -> Result<Answer> {
    let rows = aerie_store::desktop::live_all(pool).await?;
    let desktops: Vec<serde_json::Value> = rows
        .into_iter()
        .map(|row| {
            json!({
                "session": row.id,
                "machine": row.machine_id,
                "image": row.image,
                "display": row.display,
                "viewer": row.viewer,
                "input": row.input,
                "started_at": row.started_at,
            })
        })
        .collect();
    Ok(Answer {
        status: 200,
        body: json!({ "desktops": desktops }),
    })
}

/// The recent jobs.
async fn jobs(pool: &AnyPool) -> Result<Answer> {
    let rows = sqlx::query(
        "SELECT id, machine_id, status, risk_class, network_policy, started_at, finished_at, failure_reason \
         FROM jobs ORDER BY created_at DESC LIMIT $1",
    )
    .bind(MAX_ROWS)
    .fetch_all(pool)
    .await?;
    let mut jobs = Vec::with_capacity(rows.len());
    for row in rows {
        use sqlx::Row as _;
        jobs.push(json!({
            "id": row.try_get::<String, _>("id")?,
            "machine": row.try_get::<String, _>("machine_id")?,
            "status": row.try_get::<String, _>("status")?,
            "risk_class": row.try_get::<String, _>("risk_class")?,
            // The policy the job ran under is the egress monitor's fact: a job
            // that may reach the network is a different row from one that may not.
            "network_policy": row.try_get::<String, _>("network_policy")?,
            "started_at": row.try_get::<Option<i64>, _>("started_at")?,
            "finished_at": row.try_get::<Option<i64>, _>("finished_at")?,
            // The argv is deliberately absent: it can hold a secret.
            "reason": row.try_get::<Option<String>, _>("failure_reason")?,
        }));
    }
    Ok(Answer {
        status: 200,
        body: json!({ "jobs": jobs }),
    })
}

/// The recent audit rows.
///
/// The detail is included, and the detail is written by code that never puts a secret in
/// it — a rule the audit module enforces by convention and the tests check by search.
async fn audit(pool: &AnyPool) -> Result<Answer> {
    let rows = sqlx::query(
        "SELECT id, ts, action, actor_user_id, machine_id, detail_json FROM audit_events \
         ORDER BY id DESC LIMIT $1",
    )
    .bind(MAX_ROWS)
    .fetch_all(pool)
    .await?;
    let mut events = Vec::with_capacity(rows.len());
    for row in rows {
        use sqlx::Row as _;
        let detail: String = row.try_get("detail_json")?;
        events.push(json!({
            "id": row.try_get::<i64, _>("id")?,
            "ts": row.try_get::<i64, _>("ts")?,
            "action": row.try_get::<String, _>("action")?,
            "actor": row.try_get::<Option<String>, _>("actor_user_id")?,
            "machine": row.try_get::<Option<String>, _>("machine_id")?,
            "detail": serde_json::from_str::<serde_json::Value>(&detail).unwrap_or(json!({})),
        }));
    }
    Ok(Answer {
        status: 200,
        body: json!({ "events": events }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aerie_store::Store;

    #[tokio::test]
    async fn the_local_machine_read_counts_the_live_session() {
        // The row and the session are two facts, and the window needs both: a machine that is
        // enrolled and not connected has a status of `active` and a state of `absent`, which is the
        // distinction the footer's old line got wrong.
        let store = Store::open_memory().await.unwrap();
        let machine = aerie_core::MachineId::new();
        let id = machine.to_string();
        aerie_store::jobs::ensure_local_machine(store.pool(), &id)
            .await
            .unwrap();

        let answer = local_machine(store.pool(), None).await.unwrap();
        assert_eq!(answer.body["machine"]["status"], "active");
        assert_eq!(
            answer.body["machine"]["state"], "absent",
            "nothing is connected: {}",
            answer.body
        );
        assert!(answer.body["machine"]["last_seen"].is_null());
        assert_eq!(answer.body["machine"]["id"], id.as_str());
        assert_eq!(answer.body["machine"]["local"], true);

        let registry = crate::session::SessionRegistry::new();
        let handle = registry.attach_with_close(&machine).unwrap().0;
        let answer = local_machine(store.pool(), Some(&registry)).await.unwrap();
        assert_eq!(
            answer.body["machine"]["state"], "active",
            "a live session is what makes the machine reachable: {}",
            answer.body
        );

        registry.detach(&handle).unwrap();
        let answer = local_machine(store.pool(), Some(&registry)).await.unwrap();
        assert_eq!(answer.body["machine"]["state"], "absent");

        // A hub with no machine is not an error and not an empty object: it is `null`, which is the
        // one answer that lets the window say "no machine" rather than draw a blank line.
        let empty = Store::open_memory().await.unwrap();
        let answer = local_machine(empty.pool(), None).await.unwrap();
        assert!(answer.body["machine"].is_null(), "{}", answer.body);
        store.close().await;
        empty.close().await;
    }

    #[tokio::test]
    async fn the_status_names_the_lease_and_the_dialect() {
        // Two hubs make "which one is answering" a question an operator has to be
        // able to ask without a shell, so the status carries the term.
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let epoch = aerie_store::leases::take(
            store.pool(),
            aerie_store::leases::HUB,
            "hub-test",
            aerie_core::now_unix(),
            15,
        )
        .await
        .unwrap()
        .unwrap();
        // A job this holder dispatched, which is what a drain waits for and what
        // the page has to show falling to zero.
        sqlx::query(
            "INSERT INTO machines (id, name, hostname, os, arch, agent_version, status, created_at) \
             VALUES ('machine-1', 'm', 'h', 'linux', 'x86_64', '0', 'active', 0)",
        )
        .execute(store.pool())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO jobs (id, machine_id, conversation_id, kind, argv_json, cwd, env_json, \
             risk_class, network_policy, status, requested_by, created_at, container, \
             container_image, epoch, secrets_json, served_by) \
             VALUES ('job-1', 'machine-1', NULL, 'exec', '[]', '/tmp', '{}', 'R0', 'none', \
             'running', NULL, 0, 0, '', NULL, '[]', 'hub-test')",
        )
        .execute(store.pool())
        .await
        .unwrap();

        let answer = route(store.pool(), STATUS, None).await.unwrap().unwrap();
        assert_eq!(answer.status, 200);
        assert_eq!(answer.body["hub_lease"]["holder"], "hub-test");
        assert_eq!(answer.body["hub_lease"]["epoch"], epoch);
        assert_eq!(answer.body["hub_lease"]["jobs_held"], 1);
        assert_eq!(answer.body["database"], "sqlite");
        store.close().await;
    }

    /// A data directory with a master key, which the write route seals a credential with.
    fn sealed_dir() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        aerie_store::MasterKey::load_or_create(&dir.path().join("master.key")).unwrap();
        dir
    }

    /// One token header line, as the router passes it.
    fn token_header(token: &str) -> String {
        format!("{SETUP_TOKEN_HEADER}: {token}")
    }

    #[tokio::test]
    async fn a_provider_needs_a_setup_token_that_names_it() {
        // The tab is not trusted with this decision: no token adds nothing, and a token for
        // another provider or another kind adds nothing either.
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let dir = sealed_dir();
        let body = serde_json::json!({
            "name": "vault",
            "kind": "vault",
            "host": "127.0.0.1:8200",
            "allowed_vaults": ["db"],
        })
        .to_string();

        let answer = create_provider(store.pool(), dir.path(), &[], body.as_bytes(), "owner")
            .await
            .unwrap();
        assert_eq!(answer.status, 403, "{}", answer.body);
        assert!(
            answer.body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("setup token")
        );

        let token = "the-token";
        aerie_store::setup_tokens::issue(
            store.pool(),
            aerie_store::setup_tokens::Purpose::Provider,
            "other",
            "vault",
            &aerie_store::enrolment::hash_secret(token),
            "owner",
            aerie_core::now_unix(),
        )
        .await
        .unwrap();
        let header = token_header(token);
        let headers = [header.as_str()];
        let answer = create_provider(store.pool(), dir.path(), &headers, body.as_bytes(), "owner")
            .await
            .unwrap();
        assert_eq!(
            answer.status, 403,
            "a token for another provider was accepted"
        );
        assert!(
            aerie_store::secrets::get(store.pool(), "vault")
                .await
                .is_err()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_setup_token_adds_one_provider_once_and_the_answer_holds_no_credential() {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let dir = sealed_dir();
        let token = "a-token-for-one-provider";
        let now = aerie_core::now_unix();
        aerie_store::setup_tokens::issue(
            store.pool(),
            aerie_store::setup_tokens::Purpose::Provider,
            "vault",
            "vault",
            &aerie_store::enrolment::hash_secret(token),
            "owner",
            now,
        )
        .await
        .unwrap();
        let header = token_header(token);
        let headers = [header.as_str()];
        let body = serde_json::json!({
            "name": "vault",
            "kind": "vault",
            "host": "127.0.0.1:8200",
            "allowed_vaults": ["db"],
            "rate_limit_per_min": 12,
            "credential": "s.a-token-value",
        })
        .to_string();
        // `created_by` is a user identifier and not a name: the row is a foreign key, and an
        // actor that is not in `users` fails at the write rather than in the audit.
        let actor = aerie_store::users::get(store.pool(), "owner")
            .await
            .unwrap()
            .unwrap()
            .id
            .to_string();
        let answer = create_provider(store.pool(), dir.path(), &headers, body.as_bytes(), &actor)
            .await
            .unwrap();
        assert_eq!(answer.status, 201, "{}", answer.body);
        assert_eq!(answer.body["name"], "vault");
        assert_eq!(answer.body["host"], "127.0.0.1:8200");
        assert_eq!(answer.body["rate_limit_per_min"], 12);
        let text = answer.body.to_string();
        assert!(
            !text.contains("s.a-token-value") && !text.contains("credential"),
            "the answer held the credential: {text}"
        );

        // The credential was sealed with this hub's key, which is the same one the resolver
        // opens, so a provider added here resolves like any other.
        let sealed = aerie_store::secrets::sealed_credential(store.pool(), "vault")
            .await
            .unwrap()
            .unwrap();
        assert_ne!(sealed, "s.a-token-value");
        let opened = crate::secrets::sealer(dir.path())
            .unwrap()
            .open(&sealed)
            .unwrap();
        assert_eq!(opened.expose(), "s.a-token-value");

        // The same token cannot add a second provider, which is what makes it a token and not a
        // password.
        let again = create_provider(store.pool(), dir.path(), &headers, body.as_bytes(), &actor)
            .await
            .unwrap();
        assert_eq!(again.status, 403, "{}", again.body);
        store.close().await;
    }

    #[tokio::test]
    async fn a_body_that_is_not_a_provider_is_refused_with_400() {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let dir = sealed_dir();
        let token = "a-token";
        aerie_store::setup_tokens::issue(
            store.pool(),
            aerie_store::setup_tokens::Purpose::Provider,
            "vault",
            "vault",
            &aerie_store::enrolment::hash_secret(token),
            "owner",
            aerie_core::now_unix(),
        )
        .await
        .unwrap();
        let header = token_header(token);
        let headers = [header.as_str()];
        let answer = create_provider(store.pool(), dir.path(), &headers, b"{}", "owner")
            .await
            .unwrap();
        assert_eq!(answer.status, 400, "{}", answer.body);
        let bad_kind = serde_json::json!({"name": "x", "kind": "nonsense"}).to_string();
        let answer = create_provider(
            store.pool(),
            dir.path(),
            &headers,
            bad_kind.as_bytes(),
            "owner",
        )
        .await
        .unwrap();
        assert_eq!(answer.status, 400, "{}", answer.body);
        store.close().await;
    }

    #[tokio::test]
    async fn the_capture_route_names_the_machine_and_never_what_was_read() {
        // A banner is useful only if it appears while the capture runs and disappears when it
        // stops, so the route reads a registry that a closed session empties. The body is the
        // kind, the account, and two times: a frame, a path, or a window title must not be in it.
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        aerie_store::jobs::ensure_local_machine(store.pool(), "m1")
            .await
            .unwrap();
        let now = aerie_core::now_unix();
        let row = aerie_store::jobs::list_machines(store.pool())
            .await
            .unwrap()
            .into_iter()
            .next()
            .unwrap();
        let (machine, hostname) = (row.id, row.hostname);
        crate::captures::announce(
            &machine,
            aerie_protocol::messages::CaptureState {
                kind: "screen".to_owned(),
                account: "ryan".to_owned(),
                active: true,
                started: now - 5,
                ends: now + 60,
            },
        );
        let answer = route(store.pool(), CAPTURES, None).await.unwrap().unwrap();
        assert_eq!(answer.status, 200);
        let captures = answer.body["captures"].as_array().unwrap();
        assert_eq!(captures.len(), 1, "{}", answer.body);
        assert_eq!(captures[0]["machine"], machine.as_str());
        assert_eq!(captures[0]["hostname"], hostname.as_str());
        assert_eq!(captures[0]["kind"], "screen");
        assert_eq!(captures[0]["account"], "ryan");
        // The time left is what the consent has, less whatever the clock did between the two
        // reads, and never a negative number once it has passed.
        let left = captures[0]["seconds_left"].as_i64().unwrap();
        assert!((55..=60).contains(&left), "{left}");
        assert!(
            captures[0].get("path").is_none() && captures[0].get("sha256").is_none(),
            "a banner holds no content: {}",
            answer.body
        );
        crate::captures::forget(&machine);
        let answer = route(store.pool(), CAPTURES, None).await.unwrap().unwrap();
        assert!(
            answer.body["captures"].as_array().unwrap().is_empty(),
            "a session that closed leaves no banner: {}",
            answer.body
        );
        store.close().await;
    }

    #[tokio::test]
    async fn the_status_says_when_a_provider_was_added_and_is_not_in_use() {
        // The chat path takes its endpoint once at startup, so a provider written afterwards is
        // stored and not used. The route names both, and says whether they are the same one.
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        aerie_store::MasterKey::load_or_create(&dir.path().join("master.key")).unwrap();
        let sealer = crate::secrets::sealer(dir.path()).unwrap();
        aerie_store::providers::add(
            store.pool(),
            None,
            "neuralwatt",
            aerie_store::providers::Kind::OpenAICompatible,
            aerie_store::providers::ReasoningDialect::OpenAi,
            "https://api.example.test/v1",
            &sealer.seal("sk-the-key").unwrap(),
            &["a-model".to_owned()],
        )
        .await
        .unwrap();

        // Nothing is running, so a stored provider is stored and not used.
        let answer = route(store.pool(), STATUS, None).await.unwrap().unwrap();
        assert_eq!(
            answer.body["provider"]["restart_needed"], true,
            "{}",
            answer.body
        );
        assert_eq!(answer.body["provider"]["stored"]["name"], "neuralwatt");
        assert!(answer.body["provider"]["running"].is_null());

        // The running hub answers with the stored provider: no restart is needed.
        let running = Running::new("https://api.example.test/v1", "a-model");
        let answer = route(store.pool(), STATUS, Some(&running))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            answer.body["provider"]["restart_needed"], false,
            "{}",
            answer.body
        );
        assert_eq!(answer.body["provider"]["running"]["model"], "a-model");

        // A hub that is answering with something else says so.
        let stale = Running::new("https://old.example.test/v1", "old-model");
        let answer = route(store.pool(), STATUS, Some(&stale))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            answer.body["provider"]["restart_needed"], true,
            "{}",
            answer.body
        );
        store.close().await;
    }

    #[tokio::test]
    async fn the_machine_route_carries_the_hold_and_the_integrity_baseline() {
        // The security view draws one row per machine as a control surface. A
        // hold and the recorded hash are the two facts it needs, and both must
        // survive the read without a second request.
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        aerie_store::jobs::ensure_local_machine(store.pool(), "m1")
            .await
            .unwrap();
        aerie_store::fleet::hold_machine(store.pool(), "m1", "drill")
            .await
            .unwrap();
        aerie_store::jobs::record_integrity(store.pool(), "m1", "ab12")
            .await
            .unwrap();

        let answer = route(store.pool(), MACHINES, None).await.unwrap().unwrap();
        assert_eq!(answer.status, 200);
        let row = &answer.body["machines"][0];
        assert_eq!(row["id"], "m1");
        assert_eq!(row["held"]["reason"], "drill");
        assert_eq!(row["integrity"], "ab12");
        store.close().await;
    }

    #[tokio::test]
    async fn the_secret_route_names_the_queue_and_never_a_credential() {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        aerie_store::test_support::insert_machine(store.pool(), "m-1").await;
        let sealer =
            aerie_store::SecretStore::new(&aerie_store::MasterKey::from_bytes([3u8; 32])).unwrap();
        let sealed = sealer.seal("provider-credential").unwrap();
        aerie_store::secrets::create(
            store.pool(),
            &aerie_store::secrets::NewProvider {
                name: "vault",
                kind: aerie_store::secrets::Kind::Vault,
                auth_mode: "",
                sealed_credential: &sealed,
                path: "",
                host: "127.0.0.1:8200",
                allowed_vaults: &["db".to_owned()],
                allowed_items: &[],
                rate_limit_per_min: 30,
                created_by: None,
            },
        )
        .await
        .unwrap();
        let sub = aerie_store::subtasks::start(
            store.pool(),
            &aerie_store::subtasks::New {
                kind: "summarize",
                input: "summarise the build",
                output_schema: None,
                parent_conversation: Some("conv-1"),
                parent_subtask: None,
                parent_model: None,
                budget_micros: 0,
            },
        )
        .await
        .unwrap();
        aerie_store::secret_leases::request(
            store.pool(),
            &aerie_store::secret_leases::NewLease {
                machine_id: "m-1",
                job_id: "job-1",
                subtask_id: Some(&sub.id),
                reference: "secret://vault/db#password",
                scope: aerie_store::secret_leases::Scope::Fd,
                field: "AERIE_SECRET_FD",
                purpose: "the migration needs the database password",
                requested_by: None,
            },
        )
        .await
        .unwrap();

        let answer = route(store.pool(), SECRETS, None).await.unwrap().unwrap();
        assert_eq!(answer.status, 200);
        let providers = answer.body["providers"].as_array().unwrap();
        assert_eq!(providers.len(), 1);
        assert_eq!(providers[0]["name"], "vault");
        assert_eq!(providers[0]["kind"], "vault");
        assert_eq!(providers[0]["allowed_vaults"][0], "db");
        let requests = answer.body["requests"].as_array().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["scope"], "fd");
        assert_eq!(requests[0]["field"], "AERIE_SECRET_FD");
        assert_eq!(requests[0]["subtask"], sub.id);
        assert_eq!(requests[0]["subtask_kind"], "summarize");
        assert!(
            requests[0]["purpose"]
                .as_str()
                .unwrap()
                .contains("database password")
        );

        // What a page must never carry: the sealed credential, and any value at all.
        let text = answer.body.to_string();
        assert!(!text.contains("provider-credential"), "{text}");
        assert!(!text.contains(&sealed), "{text}");
        store.close().await;
    }

    #[tokio::test]
    async fn the_team_route_names_members_and_never_a_token() {
        let store = Store::open_memory().await.unwrap();
        let owner =
            aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
                .await
                .unwrap();
        let owner_id = owner.user_id.to_string();
        let team = aerie_store::teams::create(store.pool(), "Lab", "lab", &owner_id)
            .await
            .unwrap();
        let (_invitation, token) = aerie_store::teams::invite(
            store.pool(),
            &team,
            "reviewer",
            "project",
            "p-1",
            "",
            &owner_id,
            3600,
        )
        .await
        .unwrap();
        let answer = route(store.pool(), TEAMS, None).await.unwrap().unwrap();
        assert_eq!(answer.status, 200);
        let rows = answer.body["teams"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["slug"], "lab");
        let members = rows[0]["members"].as_array().unwrap();
        assert_eq!(members.len(), 1, "the creator is the first member");
        assert_eq!(members[0]["status"], "active");
        let invitations = rows[0]["invitations"].as_array().unwrap();
        assert_eq!(invitations.len(), 1);
        assert_eq!(invitations[0]["role"], "reviewer");
        assert_eq!(invitations[0]["accepted"], false);

        // The overview is a list a person reads. Neither the token nor its hash
        // belongs in it, and this is the assertion that keeps it that way.
        let body = serde_json::to_string(&answer.body).unwrap();
        assert!(!body.contains(&token), "the team route held the token");
        let hash = aerie_core::hash::sha256_hex(token.as_bytes());
        assert!(!body.contains(&hash), "the team route held the token hash");
        store.close().await;
    }

    #[tokio::test]
    async fn the_desktop_route_names_a_live_session_and_omits_a_closed_one() {
        let store = Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let live =
            aerie_store::desktop::open(store.pool(), "m1", "debian-xfce", ":99", "owner", true)
                .await
                .unwrap();
        let closed =
            aerie_store::desktop::open(store.pool(), "m2", "debian-xfce", ":99", "owner", false)
                .await
                .unwrap();
        aerie_store::desktop::close(store.pool(), &closed.id, "done")
            .await
            .unwrap();
        let answer = route(store.pool(), DESKTOPS, None).await.unwrap().unwrap();
        assert_eq!(answer.status, 200);
        let rows = answer.body["desktops"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["session"], live.id);
        assert_eq!(rows[0]["machine"], "m1");
        assert_eq!(rows[0]["image"], "debian-xfce");
        assert_eq!(rows[0]["display"], ":99");
        assert_eq!(rows[0]["viewer"], "owner");
        assert_eq!(rows[0]["input"], true);
        assert!(rows[0]["started_at"].is_number());
        store.close().await;
    }

    #[tokio::test]
    async fn the_persist_route_names_the_kept_versions_and_their_command() {
        let store = Store::open_memory().await.unwrap();
        let version = aerie_core::hash::sha256_hex(b"ssh-ed25519 AAAA owner\n");
        aerie_store::persist_approvals::record_history(
            store.pool(),
            "m-1",
            &[aerie_store::persist_approvals::Kept {
                path: "/home/owner/.ssh/authorized_keys".to_owned(),
                version_hash: version.clone(),
                replaced_at: aerie_core::now_unix() - 30,
                replaced_by: "approval-1".to_owned(),
            }],
        )
        .await
        .unwrap();
        let answer = route(store.pool(), PERSIST, None).await.unwrap().unwrap();
        assert_eq!(answer.status, 200);
        let versions = answer.body["versions"].as_array().unwrap();
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0]["version_hash"], version.as_str());
        assert_eq!(versions[0]["replaced_by"], "approval-1");
        assert_eq!(versions[0]["machine"], "m-1");
        // The surface can say exactly how to ask for it, because this route cannot issue the
        // grant: an approval is a person's act with a signed grant.
        let command = versions[0]["rollback"].as_str().unwrap();
        assert!(
            command.starts_with("aerie-hub persist rollback"),
            "{command}"
        );
        assert!(command.contains(&version), "{command}");
        // Nothing here is a line of the file.
        let body = answer.body.to_string();
        assert!(!body.contains("ssh-ed25519"), "{body}");
        assert!(!body.contains("AAAA"), "{body}");
        store.close().await;
    }
}
