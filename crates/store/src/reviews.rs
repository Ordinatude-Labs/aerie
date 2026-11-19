//! Review processes: who must approve, and whether the quorum is met.
//!
//! A shared project can say that a job needs approvals before it counts as done,
//! and §7.45.6 asks for that as data. This module is the data and the arithmetic:
//! a **process** (steps, a quorum, the roles that must be represented, and
//! whether a holdout check is required), an **assignment** (one person, one job,
//! under one role), and a **decision** (approved or changes requested, against the
//! hash of the evidence that was read).
//!
//! Three rules are refusals here rather than shapes in the schema:
//!
//! - The author of a job cannot be assigned to review it. Separation of duties is
//!   the reason a review exists at all, and a rule that a caller can forget is a
//!   rule that will be forgotten.
//! - An assignment needs the role it names. A member with no binding for that role
//!   on the project holds nothing, and counting their approval would count a
//!   permission that nobody granted.
//! - An approval needs the evidence hash. Approving nothing is not an approval, and
//!   the hash is what binds a decision to what was read.
//!
//! What this module does not do: it does not run the holdout, and it does not notify
//! anybody. The holdout is `aerie-hub review holdout`, which records a verdict here,
//! and the escalation in `overdue` and `escalate` is the notification. §7.45.6's
//! remaining bullet is a reviewer-model holdout, which needs a model bound to a
//! review and is named in the plan's open items.

use std::collections::BTreeSet;

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// The state of one assignment.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    /// The reviewer has not decided yet.
    Assigned,
    /// The reviewer approved the evidence.
    Approved,
    /// The reviewer wants changes.
    ChangesRequested,
}

impl Decision {
    /// The state as the schema spells it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Assigned => "assigned",
            Self::Approved => "approved",
            Self::ChangesRequested => "changes_requested",
        }
    }

    /// Reads a state, or `None` when the text is not one.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "assigned" => Some(Self::Assigned),
            "approved" => Some(Self::Approved),
            "changes_requested" => Some(Self::ChangesRequested),
            _ => None,
        }
    }
}

/// One review process of one project.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Process {
    /// The process identifier.
    pub id: String,
    /// The project it governs. A project has one process.
    pub project_id: String,
    /// The named steps, in order.
    pub steps: Vec<String>,
    /// How many approvals are needed.
    pub quorum: u32,
    /// The roles that must each hold at least one approval.
    pub required_roles: Vec<String>,
    /// Whether a holdout check is required before the review counts.
    pub holdout_required: bool,
    /// Whether the reviewer must be on a different model family from the worker.
    pub require_family_separation: bool,
}

/// One assignment of one job to one member.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Assignment {
    /// The assignment identifier.
    pub id: String,
    /// The process it belongs to.
    pub review_process_id: String,
    /// The job under review.
    pub job_id: String,
    /// The member who was asked.
    pub assignee_member_id: String,
    /// The role the assignment was made under.
    pub required_role: String,
    /// When the review is due, if it is.
    pub due_at: Option<i64>,
    /// The decision so far.
    pub state: Decision,
    /// The hash of the evidence that was approved.
    pub signed_evidence_hash: String,
}

/// One project's review state, as a peer may see it.
///
/// Counts and role names, and no member identifiers: a peer already knows which projects the
/// team shows it, and asking "how is the review going" is a different question from "who is
/// reviewing". The second belongs to this installation's own team scope, and a pairing does not
/// imply it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectReview {
    /// The project name, which is what a peer was shown.
    pub project: String,
    /// How many approvals the process needs.
    pub quorum: u32,
    /// The roles that must each hold one.
    pub required_roles: Vec<String>,
    /// How many assignments exist across every job under review.
    pub assignments: u32,
    /// How many are waiting for a decision.
    pub pending: u32,
    /// How many approved.
    pub approved: u32,
    /// How many asked for changes.
    pub changes_requested: u32,
}

/// Returns the review state of every project one team may show a peer.
///
/// The scope comes from the caller, which took it from the peer's own row, and the visibility
/// filter is applied here with the read: a project the team keeps private has no entry, even
/// though its process exists. A project with no process has no entry either, because "this
/// project has no review" is a fact the peer learned from the project list rather than one the
/// review answer should repeat.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a query fails.
pub async fn peer_visible_reviews(pool: &AnyPool, team_id: &str) -> Result<Vec<ProjectReview>> {
    let projects = sqlx::query(
        "SELECT id, name FROM projects WHERE team_id = $1 AND visibility = 'team' ORDER BY name",
    )
    .bind(team_id)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::new();
    for project in &projects {
        let project_id: String = project.try_get("id")?;
        let name: String = project.try_get("name")?;
        let process = sqlx::query(
            "SELECT id, quorum, required_roles_json FROM review_processes WHERE project_id = $1",
        )
        .bind(&project_id)
        .fetch_optional(pool)
        .await?;
        let Some(process) = process else {
            continue;
        };
        let process_id: String = process.try_get("id")?;
        let quorum = u32::try_from(process.try_get::<i64, _>("quorum")?)
            .map_err(|e| AerieError::Storage(format!("the quorum is not a count: {e}")))?;
        let roles: String = process.try_get("required_roles_json")?;
        let required_roles: Vec<String> = serde_json::from_str(&roles)
            .map_err(|e| AerieError::Storage(format!("the roles are not a list: {e}")))?;
        let counts = sqlx::query(
            "SELECT state, COUNT(*) AS total FROM review_assignments \
             WHERE review_process_id = $1 GROUP BY state",
        )
        .bind(&process_id)
        .fetch_all(pool)
        .await?;
        let mut review = ProjectReview {
            project: name,
            quorum,
            required_roles,
            assignments: 0,
            pending: 0,
            approved: 0,
            changes_requested: 0,
        };
        for row in &counts {
            let state: String = row.try_get("state")?;
            let total = u32::try_from(row.try_get::<i64, _>("total")?)
                .map_err(|e| AerieError::Storage(format!("a count is not a count: {e}")))?;
            review.assignments += total;
            match state.as_str() {
                "assigned" => review.pending += total,
                "approved" => review.approved += total,
                "changes_requested" => review.changes_requested += total,
                other => {
                    return Err(AerieError::Storage(format!(
                        "{other:?} is not a review state"
                    )));
                }
            }
        }
        out.push(review);
    }
    Ok(out)
}

/// The status of one job's review.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Status {
    /// How many approvals the process needs.
    pub quorum: u32,
    /// How many distinct members approved.
    pub approvals: u32,
    /// The roles that at least one approval carried.
    pub approved_roles: BTreeSet<String>,
    /// The roles that no approval carried yet.
    pub missing_roles: Vec<String>,
    /// True when the quorum and every required role are satisfied.
    pub satisfied: bool,
    /// Every assignment of this job, oldest first.
    pub assignments: Vec<Assignment>,
}

/// The arguments of [`define`].
///
/// A struct rather than seven parameters, because two of them are lists and a call
/// site with seven positional arguments is a call site where a quorum and a flag get
/// swapped.
#[derive(Clone, Copy, Debug)]
pub struct NewProcess<'a> {
    /// The project the process governs.
    pub project_id: &'a str,
    /// The named steps, in order.
    pub steps: &'a [String],
    /// How many approvals are needed.
    pub quorum: u32,
    /// The roles that must each hold at least one approval.
    pub required_roles: &'a [String],
    /// Whether a holdout check is required.
    pub holdout_required: bool,
    /// Whether the reviewer must be on a different model family.
    pub require_family_separation: bool,
    /// The account that made the change.
    pub updated_by: &'a str,
}

/// Defines, or replaces, the review process of one project.
///
/// A personal project has no reviewers, so it is refused: a process on a project
/// with no team is a rule that can never be met. A required role must be a role
/// the project's team has, for the same reason.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty step list, a quorum below one, a
/// role that the team does not have, or a project that belongs to no team, and
/// [`AerieError::NotFound`] when the project is not there.
pub async fn define(pool: &AnyPool, new: &NewProcess<'_>) -> Result<String> {
    let NewProcess {
        project_id,
        steps,
        quorum,
        required_roles,
        holdout_required,
        require_family_separation,
        updated_by,
    } = *new;
    if steps.is_empty() {
        return Err(AerieError::Invalid(
            "a review process needs at least one step".to_owned(),
        ));
    }
    if quorum == 0 {
        return Err(AerieError::Invalid(
            "a review quorum is at least one approval".to_owned(),
        ));
    }
    let team_id: Option<String> = sqlx::query_scalar("SELECT team_id FROM projects WHERE id = $1")
        .bind(project_id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("project {project_id}")))?;
    let Some(team_id) = team_id else {
        return Err(AerieError::Invalid(
            "a personal project has no reviewers; share the project with a team first".to_owned(),
        ));
    };
    for role in required_roles {
        let known: Option<String> =
            // A seeded role has no team, so a team's own role and the shipped one
            // are both answers, and the team's own row wins.
            sqlx::query_scalar(
                "SELECT id FROM roles WHERE name = $2 AND (team_id = $1 OR team_id IS NULL) \
                 ORDER BY team_id IS NULL, id LIMIT 1",
            )
                .bind(&team_id)
                .bind(role)
                .fetch_optional(pool)
                .await?;
        if known.is_none() {
            return Err(AerieError::Invalid(format!(
                "{role:?} is not a role of this team"
            )));
        }
    }
    let steps_json = serde_json::to_string(steps)
        .map_err(|e| AerieError::Invalid(format!("the steps are not a list: {e}")))?;
    let roles_json = serde_json::to_string(required_roles)
        .map_err(|e| AerieError::Invalid(format!("the roles are not a list: {e}")))?;
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO review_processes \
         (id, project_id, steps_json, quorum, required_roles_json, holdout_required, \
         require_family_separation, updated_by, updated_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
         ON CONFLICT (project_id) DO UPDATE SET steps_json = $3, quorum = $4, \
         required_roles_json = $5, holdout_required = $6, require_family_separation = $7, \
         updated_by = $8, updated_at = $9",
    )
    .bind(&id)
    .bind(project_id)
    .bind(&steps_json)
    .bind(i64::from(quorum))
    .bind(&roles_json)
    .bind(i64::from(u8::from(holdout_required)))
    .bind(i64::from(u8::from(require_family_separation)))
    .bind(updated_by)
    .bind(now_unix())
    .execute(pool)
    .await?;
    process_of(pool, project_id).await.map(|process| process.id)
}

/// Returns the process of one project.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the project has no process, and
/// [`AerieError::Storage`] when a row cannot be read.
pub async fn process_of(pool: &AnyPool, project_id: &str) -> Result<Process> {
    let row = sqlx::query(
        "SELECT id, project_id, steps_json, quorum, required_roles_json, holdout_required, \
         require_family_separation FROM review_processes WHERE project_id = $1",
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AerieError::NotFound(format!("a review process for project {project_id}")))?;
    let steps: String = row.try_get("steps_json")?;
    let roles: String = row.try_get("required_roles_json")?;
    Ok(Process {
        id: row.try_get("id")?,
        project_id: row.try_get("project_id")?,
        steps: serde_json::from_str(&steps)
            .map_err(|e| AerieError::Storage(format!("the steps are not a list: {e}")))?,
        quorum: u32::try_from(row.try_get::<i64, _>("quorum")?)
            .map_err(|e| AerieError::Storage(format!("the quorum is not a count: {e}")))?,
        required_roles: serde_json::from_str(&roles)
            .map_err(|e| AerieError::Storage(format!("the roles are not a list: {e}")))?,
        holdout_required: row.try_get::<i64, _>("holdout_required")? == 1,
        require_family_separation: row.try_get::<i64, _>("require_family_separation")? == 1,
    })
}

/// Assigns one job to one member under one role.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the member is not active, does not hold
/// the role on this project, or is the person who requested the job, and
/// [`AerieError::NotFound`] when the process or the job is not there.
pub async fn assign(
    pool: &AnyPool,
    process_id: &str,
    job_id: &str,
    member_id: &str,
    required_role: &str,
    reviewer_model: &str,
    due_at: Option<i64>,
) -> Result<String> {
    let scope: String = sqlx::query_scalar("SELECT project_id FROM review_processes WHERE id = $1")
        .bind(process_id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("review process {process_id}")))?;
    let requested_by: Option<String> =
        sqlx::query_scalar("SELECT requested_by FROM jobs WHERE id = $1")
            .bind(job_id)
            .fetch_optional(pool)
            .await?
            .ok_or_else(|| AerieError::NotFound(format!("job {job_id}")))?;
    let member_user: String =
        sqlx::query_scalar("SELECT user_id FROM team_members WHERE id = $1 AND status = 'active'")
            .bind(member_id)
            .fetch_optional(pool)
            .await?
            .ok_or_else(|| {
                AerieError::Invalid("the reviewer is not an active member".to_owned())
            })?;
    if Some(&member_user) == requested_by.as_ref() {
        return Err(AerieError::Invalid(
            "the author of a job cannot review it".to_owned(),
        ));
    }
    let holds: Option<String> = sqlx::query_scalar(
        "SELECT b.id FROM role_bindings b JOIN roles r ON r.id = b.role_id \
         WHERE b.member_id = $1 AND r.name = $2 AND b.scope_type = 'project' \
         AND b.scope_id = $3 AND (b.expires_at IS NULL OR b.expires_at > $4)",
    )
    .bind(member_id)
    .bind(required_role)
    .bind(&scope)
    .bind(now_unix())
    .fetch_optional(pool)
    .await?;
    if holds.is_none() {
        return Err(AerieError::Invalid(format!(
            "the reviewer holds no {required_role:?} binding on this project"
        )));
    }
    // The reviewer's model comes from their binding and not from the caller: a caller that named
    // the model chose the name the separation check would compare, so naming it defeated the check
    // without touching it. A binding is authoritative; a request that names another model is
    // refused; and a member with no binding is not "unknown, so allow".
    let binding = crate::reviewer_bindings::for_member(pool, member_id).await?;
    let reviewer_model = match &binding {
        Some(binding) => {
            let named = reviewer_model.trim();
            if !named.is_empty() && named != binding.model {
                return Err(AerieError::Invalid(format!(
                    "the reviewer's binding names the model {:?} for this key, and the request \
                     named {named:?}",
                    binding.model
                )));
            }
            binding.model.clone()
        }
        None => reviewer_model.trim().to_owned(),
    };
    // A process can require that the reviewer be on a different model family from
    // the worker. `families::independent` fails closed on an unknown family, so a job
    // whose model nobody recorded, or a reviewer with no model, refuses rather than
    // assuming they differ.
    let requires_separation: i64 =
        sqlx::query_scalar("SELECT require_family_separation FROM review_processes WHERE id = $1")
            .bind(process_id)
            .fetch_one(pool)
            .await?;
    if requires_separation == 1 {
        let worker_model: Option<String> =
            sqlx::query_scalar("SELECT model FROM jobs WHERE id = $1")
                .bind(job_id)
                .fetch_optional(pool)
                .await?
                .flatten();
        let Some(worker_model) = worker_model.filter(|model| !model.trim().is_empty()) else {
            return Err(AerieError::PolicyDenied(
                "this project requires family separation and the job records no model, so the \
                 review cannot be shown to be independent"
                    .to_owned(),
            ));
        };
        if reviewer_model.is_empty() {
            return Err(AerieError::PolicyDenied(format!(
                "this project requires family separation and the reviewer has no model binding, \
                 so the model their credential spends is unknown; run `{}`",
                crate::reviewer_bindings::bind_command()
            )));
        }
        crate::families::independent(pool, &reviewer_model, &worker_model).await?;
    }
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO review_assignments \
         (id, review_process_id, job_id, assignee_member_id, required_role, due_at, state, \
         reviewer_model, created_at) VALUES ($1, $2, $3, $4, $5, $6, 'assigned', $7, $8)",
    )
    .bind(&id)
    .bind(process_id)
    .bind(job_id)
    .bind(member_id)
    .bind(required_role)
    .bind(due_at)
    .bind(&reviewer_model)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(id)
}

/// How a reviewer is chosen when the caller does not name one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Strategy {
    /// The caller named the reviewer.
    Manual,
    /// The member whose last assignment in this process is oldest.
    RoundRobin,
    /// The member with the fewest open assignments.
    LeastLoaded,
}

impl Strategy {
    /// Reads a strategy name, or `None` when the text is not one.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "manual" => Some(Self::Manual),
            "round-robin" => Some(Self::RoundRobin),
            "least-loaded" => Some(Self::LeastLoaded),
            _ => None,
        }
    }

    /// The strategy as the command line spells it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::RoundRobin => "round-robin",
            Self::LeastLoaded => "least-loaded",
        }
    }
}

/// Chooses a reviewer for one job under one role and assigns them.
///
/// Load is counted from open assignments and not from history, so a reviewer who
/// finished ten reviews this morning is available now. The candidate list excludes
/// the job's author and anybody whose binding has expired, and when it is empty the
/// refusal names the role: "nobody holds reviewer" is an answer an operator can act
/// on, and "no candidate" is not.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when no active member holds the role, and
/// whatever [`assign`] returns for the chosen member.
pub async fn assign_auto(
    pool: &AnyPool,
    process_id: &str,
    job_id: &str,
    required_role: &str,
    reviewer_model: &str,
    strategy: Strategy,
    due_at: Option<i64>,
) -> Result<String> {
    if strategy == Strategy::Manual {
        return Err(AerieError::Invalid(
            "a manual assignment names the reviewer".to_owned(),
        ));
    }
    let scope: String = sqlx::query_scalar("SELECT project_id FROM review_processes WHERE id = $1")
        .bind(process_id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("review process {process_id}")))?;
    let requested_by: Option<String> =
        sqlx::query_scalar("SELECT requested_by FROM jobs WHERE id = $1")
            .bind(job_id)
            .fetch_optional(pool)
            .await?
            .ok_or_else(|| AerieError::NotFound(format!("job {job_id}")))?;
    // A candidate holds the role on this project, is active, and is not the author.
    let candidates = sqlx::query(
        "SELECT m.id AS member, m.user_id AS user, \
         (SELECT MAX(a.created_at) FROM review_assignments a \
          JOIN review_processes p ON p.id = a.review_process_id \
          WHERE a.assignee_member_id = m.id AND p.project_id = $2) AS last_at, \
         (SELECT COUNT(*) FROM review_assignments a \
          WHERE a.assignee_member_id = m.id AND a.state = 'assigned') AS open_count \
         FROM team_members m \
         JOIN role_bindings b ON b.member_id = m.id \
         JOIN roles r ON r.id = b.role_id \
         WHERE r.name = $1 AND b.scope_type = 'project' AND b.scope_id = $2 \
         AND m.status = 'active' AND (b.expires_at IS NULL OR b.expires_at > $3) \
         GROUP BY m.id, m.user_id \
         ORDER BY m.id",
    )
    .bind(required_role)
    .bind(&scope)
    .bind(now_unix())
    .fetch_all(pool)
    .await?;
    let mut best: Option<(String, i64, i64)> = None;
    for row in &candidates {
        let member: String = row.try_get("member")?;
        let user: String = row.try_get("user")?;
        if Some(&user) == requested_by.as_ref() {
            continue;
        }
        let last_at: Option<i64> = row.try_get("last_at")?;
        let open_count: i64 = row.try_get("open_count")?;
        let key = match strategy {
            Strategy::RoundRobin => last_at.unwrap_or(0),
            Strategy::LeastLoaded => open_count,
            Strategy::Manual => 0,
        };
        let candidate = (member, key, open_count);
        best = match best {
            Some(current) => {
                if (candidate.1, &candidate.0) < (current.1, &current.0) {
                    Some(candidate)
                } else {
                    Some(current)
                }
            }
            None => Some(candidate),
        };
    }
    let Some((member, _, _)) = best else {
        return Err(AerieError::Invalid(format!(
            "no active member holds {required_role:?} on this project"
        )));
    };
    assign(
        pool,
        process_id,
        job_id,
        &member,
        required_role,
        reviewer_model,
        due_at,
    )
    .await
}

/// Records a decision on one assignment.
///
/// An approval is refused without an evidence hash, and a decision is refused
/// when the reviewer no longer holds the role the assignment was made under: a
/// binding that was revoked between the assignment and the decision must not
/// produce an approval.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a bad state, a missing evidence hash, an
/// assignment that is already decided, or a reviewer who no longer holds the
/// role, and [`AerieError::NotFound`] when the assignment is not there.
pub async fn decide(
    pool: &AnyPool,
    assignment_id: &str,
    decision: Decision,
    evidence_hash: &str,
) -> Result<()> {
    if decision == Decision::Assigned {
        return Err(AerieError::Invalid(
            "a decision is approved or changes_requested, not assigned".to_owned(),
        ));
    }
    let evidence_hash = evidence_hash.trim();
    if decision == Decision::Approved && evidence_hash.is_empty() {
        return Err(AerieError::Invalid(
            "an approval names the evidence it read".to_owned(),
        ));
    }
    let row = sqlx::query(
        "SELECT a.assignee_member_id, a.required_role, a.state, p.project_id, \
         p.holdout_required FROM review_assignments a \
         JOIN review_processes p ON p.id = a.review_process_id WHERE a.id = $1",
    )
    .bind(assignment_id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AerieError::NotFound(format!("review assignment {assignment_id}")))?;
    let state: String = row.try_get("state")?;
    if Decision::parse(&state) != Some(Decision::Assigned) {
        return Err(AerieError::Invalid(
            "the assignment is already decided".to_owned(),
        ));
    }
    let member: String = row.try_get("assignee_member_id")?;
    let role: String = row.try_get("required_role")?;
    let project: String = row.try_get("project_id")?;
    let holds: Option<String> = sqlx::query_scalar(
        "SELECT b.id FROM role_bindings b JOIN roles r ON r.id = b.role_id \
         WHERE b.member_id = $1 AND r.name = $2 AND b.scope_type = 'project' \
         AND b.scope_id = $3 AND (b.expires_at IS NULL OR b.expires_at > $4)",
    )
    .bind(&member)
    .bind(&role)
    .bind(&project)
    .bind(now_unix())
    .fetch_optional(pool)
    .await?;
    if holds.is_none() {
        return Err(AerieError::Invalid(format!(
            "the reviewer no longer holds the {role:?} role"
        )));
    }
    // A process that requires a holdout cannot be satisfied by evidence that
    // names no holdout run. The bundle is found by its hash, which is what the
    // approval already cites, so the rule adds no new field to the decision.
    if row.try_get::<i64, _>("holdout_required")? == 1 && decision == Decision::Approved {
        let bundle: Option<String> =
            sqlx::query_scalar("SELECT id FROM evidence_bundle WHERE bundle_hash = $1")
                .bind(evidence_hash)
                .fetch_optional(pool)
                .await?;
        let Some(bundle) = bundle else {
            return Err(AerieError::Invalid(
                "the evidence hash names no bundle in this installation".to_owned(),
            ));
        };
        let holdout: Option<String> = sqlx::query_scalar(
            "SELECT value FROM evidence_metric WHERE bundle_id = $1 AND name = 'holdout_run'",
        )
        .bind(&bundle)
        .fetch_optional(pool)
        .await?;
        let holdout = holdout.unwrap_or_default().trim().to_owned();
        if holdout.is_empty() {
            return Err(AerieError::Invalid(
                "this review requires a holdout run, and the evidence names none".to_owned(),
            ));
        }
        // A name is not a run. The metric is a string in a bundle that any producer
        // can write, so the value is looked up: the run must exist, must have passed,
        // and must have checked this project. Without the lookup a producer could put
        // any word in the metric and satisfy the rule with it.
        let run = sqlx::query("SELECT project_id, verdict FROM holdout_runs WHERE id = $1")
            .bind(&holdout)
            .fetch_optional(pool)
            .await?
            .ok_or_else(|| {
                AerieError::Invalid(format!(
                    "the evidence names the holdout run {holdout:?}, which does not exist"
                ))
            })?;
        let run_project: Option<String> = run.try_get("project_id")?;
        let verdict: String = run.try_get("verdict")?;
        if verdict != "passed" {
            return Err(AerieError::Invalid(format!(
                "the holdout run {holdout} failed, so it cannot support an approval"
            )));
        }
        if run_project.as_deref() != Some(&project) {
            return Err(AerieError::Invalid(format!(
                "the holdout run {holdout} checked another project, so it cannot stand for this one"
            )));
        }
    }
    sqlx::query(
        "UPDATE review_assignments SET state = $2, signed_evidence_hash = $3, decided_at = $4 \
         WHERE id = $1",
    )
    .bind(assignment_id)
    .bind(decision.as_str())
    .bind(evidence_hash)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// How far one assignment has been escalated.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Level {
    /// Inside its due time, or it has none.
    None,
    /// The next required role of the process has been told.
    Role,
    /// The project owner has been told.
    Owner,
}

impl Level {
    /// The level as the schema spells it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Role => "role",
            Self::Owner => "owner",
        }
    }

    /// Reads a level, or `None` when the text is not one.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "none" => Some(Self::None),
            "role" => Some(Self::Role),
            "owner" => Some(Self::Owner),
            _ => None,
        }
    }

    /// The level after this one, if there is one.
    #[must_use]
    pub fn next(self) -> Option<Self> {
        match self {
            Self::None => Some(Self::Role),
            Self::Role => Some(Self::Owner),
            Self::Owner => None,
        }
    }
}

/// One assignment that is past its due time.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Overdue {
    /// The assignment.
    pub assignment: String,
    /// The process it belongs to.
    pub review_process_id: String,
    /// The project under review.
    pub project_id: String,
    /// The job under review.
    pub job_id: String,
    /// The role the assignment was made under.
    pub required_role: String,
    /// The account that will decide.
    pub assignee_user_id: String,
    /// When the review was due.
    pub due_at: i64,
    /// How far it has already been escalated.
    pub level: Level,
}

/// Returns the assignments that are past due and still undecided, oldest first.
///
/// An assignment with no due time is never overdue: a review that was not given a
/// deadline cannot be late. The level is whatever the last sweep recorded, so the
/// caller can tell an assignment that has never been escalated from one that has.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a query fails.
pub async fn overdue(pool: &AnyPool, now: i64) -> Result<Vec<Overdue>> {
    let rows = sqlx::query(
        "SELECT a.id, a.review_process_id, p.project_id, a.job_id, a.required_role, \
         a.due_at, a.escalation_level, m.user_id AS assignee_user_id \
         FROM review_assignments a \
         JOIN review_processes p ON p.id = a.review_process_id \
         JOIN team_members m ON m.id = a.assignee_member_id \
         WHERE a.state = 'assigned' AND a.due_at IS NOT NULL AND a.due_at < $1 \
         AND a.escalation_level != 'owner' \
         ORDER BY a.due_at, a.id",
    )
    .bind(now)
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        let level: String = row.try_get("escalation_level")?;
        out.push(Overdue {
            assignment: row.try_get("id")?,
            review_process_id: row.try_get("review_process_id")?,
            project_id: row.try_get("project_id")?,
            job_id: row.try_get("job_id")?,
            required_role: row.try_get("required_role")?,
            assignee_user_id: row.try_get("assignee_user_id")?,
            due_at: row.try_get("due_at")?,
            level: Level::parse(&level)
                .ok_or_else(|| AerieError::Storage(format!("{level:?} is not a level")))?,
        });
    }
    Ok(out)
}

/// Who one escalation step tells, and what it says.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Escalation {
    /// The assignment that was escalated.
    pub assignment: String,
    /// The level it moved to.
    pub level: Level,
    /// The role to notify, when the step tells a role rather than the owner.
    pub role: Option<String>,
    /// The project the review belongs to.
    pub project_id: String,
    /// The job under review.
    pub job_id: String,
    /// A sentence for a person.
    pub summary: String,
}

/// Moves one overdue assignment up one level and returns who to tell.
///
/// The move is written before the notification is attempted, and the write is
/// conditional on the level it expects, so two sweeps that overlap cannot both
/// escalate the same assignment to the same level. A notification that then fails is
/// a failure of the transport and not a reason to notify twice: the record says the
/// level was reached, and the caller reports the delivery failure.
///
/// The next role up is the role after the assignment's own role in the process's
/// required list. When there is none, or when the level is already `role`, the answer
/// is the owner of the project's team.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the assignment is not there,
/// [`AerieError::Invalid`] when it is already at the last level, and
/// [`AerieError::Storage`] when a query fails.
pub async fn escalate(pool: &AnyPool, assignment_id: &str, now: i64) -> Result<Escalation> {
    let row = sqlx::query(
        "SELECT a.review_process_id, a.job_id, a.required_role, a.escalation_level, \
         p.project_id, p.required_roles_json \
         FROM review_assignments a JOIN review_processes p ON p.id = a.review_process_id \
         WHERE a.id = $1",
    )
    .bind(assignment_id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AerieError::NotFound(format!("review assignment {assignment_id}")))?;
    let current: String = row.try_get("escalation_level")?;
    let current = Level::parse(&current)
        .ok_or_else(|| AerieError::Storage(format!("{current:?} is not a level")))?;
    let Some(next) = current.next() else {
        return Err(AerieError::Invalid(
            "the assignment is already with the project owner".to_owned(),
        ));
    };
    let roles: String = row.try_get("required_roles_json")?;
    let roles: Vec<String> = serde_json::from_str(&roles)
        .map_err(|e| AerieError::Storage(format!("the roles are not a list: {e}")))?;
    let required_role: String = row.try_get("required_role")?;
    // A step down the required list, when the assignment's role is in it and there is
    // another role after it. The list is the process's own order, so "next" is
    // whatever the people who wrote the process meant.
    let role = if next == Level::Role {
        roles
            .iter()
            .position(|observed| *observed == required_role)
            .and_then(|at| roles.get(at + 1))
            .cloned()
    } else {
        None
    };
    let changed = sqlx::query(
        "UPDATE review_assignments SET escalation_level = $2, escalated_at = $3 \
         WHERE id = $1 AND escalation_level = $4",
    )
    .bind(assignment_id)
    .bind(next.as_str())
    .bind(now)
    .bind(current.as_str())
    .execute(pool)
    .await?;
    if changed.rows_affected() != 1 {
        return Err(AerieError::Busy(format!(
            "another sweep escalated {assignment_id} first"
        )));
    }
    let project_id: String = row.try_get("project_id")?;
    let job_id: String = row.try_get("job_id")?;
    let summary = match &role {
        Some(role) => format!(
            "the review of job {job_id} is past due and the {role} role has been asked to take it"
        ),
        None => format!(
            "the review of job {job_id} is past due and has reached the project owner of              {project_id}"
        ),
    };
    Ok(Escalation {
        assignment: assignment_id.to_owned(),
        level: next,
        role,
        project_id,
        job_id,
        summary,
    })
}

/// Returns the review status of one job.
///
/// The quorum counts distinct members, so two assignments to one person are one
/// approval. A required role is met when at least one approval carried it.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a row cannot be read.
pub async fn status(pool: &AnyPool, process_id: &str, job_id: &str) -> Result<Status> {
    let row = sqlx::query("SELECT quorum, required_roles_json FROM review_processes WHERE id = $1")
        .bind(process_id)
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| AerieError::NotFound(format!("review process {process_id}")))?;
    let quorum = u32::try_from(row.try_get::<i64, _>("quorum")?)
        .map_err(|e| AerieError::Storage(format!("the quorum is not a count: {e}")))?;
    let roles: String = row.try_get("required_roles_json")?;
    let required_roles: Vec<String> = serde_json::from_str(&roles)
        .map_err(|e| AerieError::Storage(format!("the roles are not a list: {e}")))?;

    let rows = sqlx::query(
        "SELECT id, review_process_id, job_id, assignee_member_id, required_role, due_at, \
         state, signed_evidence_hash FROM review_assignments \
         WHERE review_process_id = $1 AND job_id = $2 ORDER BY created_at, id",
    )
    .bind(process_id)
    .bind(job_id)
    .fetch_all(pool)
    .await?;
    let mut assignments = Vec::with_capacity(rows.len());
    let mut approvers: BTreeSet<String> = BTreeSet::new();
    let mut approved_roles: BTreeSet<String> = BTreeSet::new();
    for row in &rows {
        let state: String = row.try_get("state")?;
        let state = Decision::parse(&state)
            .ok_or_else(|| AerieError::Storage(format!("{state:?} is not a review state")))?;
        let member: String = row.try_get("assignee_member_id")?;
        let role: String = row.try_get("required_role")?;
        if state == Decision::Approved {
            approvers.insert(member.clone());
            approved_roles.insert(role.clone());
        }
        assignments.push(Assignment {
            id: row.try_get("id")?,
            review_process_id: row.try_get("review_process_id")?,
            job_id: row.try_get("job_id")?,
            assignee_member_id: member,
            required_role: role,
            due_at: row.try_get("due_at")?,
            state,
            signed_evidence_hash: row.try_get("signed_evidence_hash")?,
        });
    }
    let approvals = u32::try_from(approvers.len())
        .map_err(|e| AerieError::Storage(format!("the approvals are not a count: {e}")))?;
    let missing_roles: Vec<String> = required_roles
        .iter()
        .filter(|role| !approved_roles.contains(*role))
        .cloned()
        .collect();
    Ok(Status {
        quorum,
        approvals,
        approved_roles,
        satisfied: approvals >= quorum && missing_roles.is_empty(),
        missing_roles,
        assignments,
    })
}

/// One waiting assignment, with the project and job a person recognises it by.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Waiting {
    /// The assignment to decide.
    pub assignment: Assignment,
    /// The project's name, which is what a person sees.
    pub project: String,
    /// True when its due time has passed.
    pub overdue: bool,
}

/// Returns the assignments waiting for one account, soonest due first.
///
/// The filter is the account's active memberships: a window that signed in as one person cannot
/// decide another person's review, and `decide` would refuse the attempt anyway. An undated
/// assignment sorts after a dated one, because a deadline is the thing a list is ordered by.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query or a row fails.
pub async fn waiting_for(
    pool: &AnyPool,
    user_id: &str,
    now: i64,
    limit: i64,
) -> Result<Vec<Waiting>> {
    let rows = sqlx::query(
        "SELECT a.id, a.review_process_id, a.job_id, a.assignee_member_id, a.required_role, \
                a.due_at, a.state, a.signed_evidence_hash, COALESCE(pr.name, p.project_id) AS \
                project FROM review_assignments a \
         JOIN review_processes p ON p.id = a.review_process_id \
         LEFT JOIN projects pr ON pr.id = p.project_id \
         JOIN team_members m ON m.id = a.assignee_member_id \
         WHERE m.user_id = $1 AND m.status = 'active' AND a.state = 'assigned' \
         ORDER BY a.due_at IS NULL, a.due_at, a.created_at, a.id LIMIT $2",
    )
    .bind(user_id)
    .bind(limit.clamp(1, 1_000))
    .fetch_all(pool)
    .await?;
    let mut waiting = Vec::with_capacity(rows.len());
    for row in &rows {
        let state: String = row.try_get("state")?;
        let state = Decision::parse(&state)
            .ok_or_else(|| AerieError::Storage(format!("{state:?} is not a review state")))?;
        let due_at: Option<i64> = row.try_get("due_at")?;
        waiting.push(Waiting {
            assignment: Assignment {
                id: row.try_get("id")?,
                review_process_id: row.try_get("review_process_id")?,
                job_id: row.try_get("job_id")?,
                assignee_member_id: row.try_get("assignee_member_id")?,
                required_role: row.try_get("required_role")?,
                due_at,
                state,
                signed_evidence_hash: row.try_get("signed_evidence_hash")?,
            },
            project: row.try_get("project")?,
            overdue: due_at.is_some_and(|due| due < now),
        });
    }
    Ok(waiting)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    use crate::jobs::NewJob;

    /// One store with a team, a shared project, and three people: the owner who
    /// authors the jobs, a reviewer, and a stakeholder.
    struct Fixture {
        store: Store,
        project: String,
        author_member: String,
        author_user: String,
        reviewer: String,
        reviewer_user: String,
        stakeholder: String,
    }

    async fn fixture() -> Fixture {
        let store = Store::open_memory().await.unwrap();
        let owner = crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let author_user = owner.user_id.to_string();
        let team = crate::teams::create(store.pool(), "Lab", "lab", &author_user)
            .await
            .unwrap();
        let project = crate::projects::create(store.pool(), "shared")
            .await
            .unwrap();
        sqlx::query("UPDATE projects SET team_id = $2 WHERE id = $1")
            .bind(&project.id)
            .bind(&team)
            .execute(store.pool())
            .await
            .unwrap();
        let author_member: String =
            sqlx::query_scalar("SELECT id FROM team_members WHERE team_id = $1 AND user_id = $2")
                .bind(&team)
                .bind(&author_user)
                .fetch_one(store.pool())
                .await
                .unwrap();
        let reviewer_user = crate::users::create(
            store.pool(),
            "rev",
            "a long password 2",
            crate::users::Role::Member,
        )
        .await
        .unwrap();
        let stakeholder_user = crate::users::create(
            store.pool(),
            "sto",
            "a long password 3",
            crate::users::Role::Member,
        )
        .await
        .unwrap();
        let mut members = Vec::new();
        for (user, role) in [
            (reviewer_user.id.to_string(), "reviewer"),
            (stakeholder_user.id.to_string(), "stakeholder"),
        ] {
            let member = crate::teams::add_member(store.pool(), &team, &user, "active")
                .await
                .unwrap();
            crate::teams::bind(
                store.pool(),
                &team,
                &member,
                role,
                "project",
                &project.id,
                &author_user,
            )
            .await
            .unwrap();
            members.push(member);
        }
        let stakeholder = members.pop().unwrap();
        let reviewer = members.pop().unwrap();
        Fixture {
            store,
            project: project.id,
            author_member,
            author_user,
            reviewer,
            reviewer_user: reviewer_user.id.to_string(),
            stakeholder,
        }
    }

    /// A queued job requested by the given user.
    async fn job(store: &Store, requested_by: &str) -> String {
        crate::jobs::ensure_local_machine(store.pool(), "machine-1")
            .await
            .unwrap();
        let argv = vec!["true".to_owned()];
        let new = NewJob {
            machine_id: "machine-1",
            conversation_id: None,
            argv: &argv,
            cwd: "/tmp",
            env_json: "{}",
            risk_class: "R0",
            network_policy: "none",
            requested_by: Some(requested_by),
            container: None,
            secrets_json: "[]",
        };
        let id = uuid::Uuid::new_v4().to_string();
        crate::jobs::create_job(store.pool(), &new, &id)
            .await
            .unwrap();
        id
    }

    #[tokio::test]
    async fn a_peer_sees_a_review_as_counts_and_only_for_a_team_visible_project() {
        let f = fixture().await;
        let team: String = sqlx::query_scalar("SELECT team_id FROM projects WHERE id = $1")
            .bind(&f.project)
            .fetch_one(f.store.pool())
            .await
            .unwrap();
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned()],
                quorum: 1,
                required_roles: &["reviewer".to_owned()],
                holdout_required: false,
                require_family_separation: false,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let job = job(&f.store, &f.author_user).await;
        assign(
            f.store.pool(),
            &process,
            &job,
            &f.reviewer,
            "reviewer",
            "ict-70b",
            None,
        )
        .await
        .unwrap();

        // A shared project that is still private is not in a peer's answer, even though its
        // review exists: the level is enforced with the read.
        assert!(
            peer_visible_reviews(f.store.pool(), &team)
                .await
                .unwrap()
                .is_empty(),
            "a private project's review was shown to a peer"
        );

        crate::teams::set_project_visibility(
            f.store.pool(),
            &f.project,
            crate::teams::Visibility::Team,
        )
        .await
        .unwrap();
        let rows = peer_visible_reviews(f.store.pool(), &team).await.unwrap();
        assert_eq!(rows.len(), 1, "the review is not in the answer: {rows:?}");
        assert_eq!(rows[0].project, "shared");
        assert_eq!(rows[0].quorum, 1);
        assert_eq!(rows[0].required_roles, vec!["reviewer".to_owned()]);
        assert_eq!(rows[0].assignments, 1);
        assert_eq!(rows[0].pending, 1);
        assert_eq!(rows[0].approved, 0);
        // And no member identifier is anywhere in it, because a count is not a person.
        let text = format!("{rows:?}");
        assert!(
            !text.contains(&f.reviewer),
            "the answer names a member: {text}"
        );
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_quorum_of_two_with_two_roles_needs_each_role() {
        let f = fixture().await;
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned(), "sign-off".to_owned()],
                quorum: 2,
                required_roles: &["reviewer".to_owned(), "stakeholder".to_owned()],
                holdout_required: false,
                require_family_separation: false,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let job = job(&f.store, &f.author_user).await;
        let first = assign(
            f.store.pool(),
            &process,
            &job,
            &f.reviewer,
            "reviewer",
            "",
            None,
        )
        .await
        .unwrap();
        let second = assign(
            f.store.pool(),
            &process,
            &job,
            &f.stakeholder,
            "stakeholder",
            "",
            None,
        )
        .await
        .unwrap();

        decide(f.store.pool(), &first, Decision::Approved, "abcd")
            .await
            .unwrap();
        let counted = status(f.store.pool(), &process, &job).await.unwrap();
        assert_eq!(counted.approvals, 1);
        assert!(!counted.satisfied);
        assert_eq!(counted.missing_roles, vec!["stakeholder".to_owned()]);

        decide(f.store.pool(), &second, Decision::Approved, "abcd")
            .await
            .unwrap();
        let counted = status(f.store.pool(), &process, &job).await.unwrap();
        assert_eq!(counted.approvals, 2);
        assert!(counted.satisfied);
        assert!(counted.missing_roles.is_empty());
        f.store.close().await;
    }

    #[tokio::test]
    async fn one_member_approving_twice_is_one_approval() {
        let f = fixture().await;
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned()],
                quorum: 2,
                required_roles: &[],
                holdout_required: false,
                require_family_separation: false,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let job = job(&f.store, &f.author_user).await;
        let first = assign(
            f.store.pool(),
            &process,
            &job,
            &f.reviewer,
            "reviewer",
            "",
            None,
        )
        .await
        .unwrap();
        let second = assign(
            f.store.pool(),
            &process,
            &job,
            &f.reviewer,
            "reviewer",
            "",
            None,
        )
        .await
        .unwrap();
        decide(f.store.pool(), &first, Decision::Approved, "abcd")
            .await
            .unwrap();
        decide(f.store.pool(), &second, Decision::Approved, "abcd")
            .await
            .unwrap();
        let counted = status(f.store.pool(), &process, &job).await.unwrap();
        assert_eq!(counted.assignments.len(), 2);
        assert_eq!(counted.approvals, 1, "one person approved twice");
        assert!(!counted.satisfied);
        f.store.close().await;
    }

    #[tokio::test]
    async fn the_author_cannot_be_the_reviewer() {
        let f = fixture().await;
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned()],
                quorum: 1,
                required_roles: &[],
                holdout_required: false,
                require_family_separation: false,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let job = job(&f.store, &f.author_user).await;
        let refused = assign(
            f.store.pool(),
            &process,
            &job,
            &f.author_member,
            "team_owner",
            "",
            None,
        )
        .await;
        assert!(refused.is_err(), "the author was assigned their own review");
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_role_that_is_not_bound_grants_no_assignment() {
        let f = fixture().await;
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned()],
                quorum: 1,
                required_roles: &[],
                holdout_required: false,
                require_family_separation: false,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let job = job(&f.store, &f.author_user).await;
        let refused = assign(
            f.store.pool(),
            &process,
            &job,
            &f.stakeholder,
            "reviewer",
            "",
            None,
        )
        .await;
        assert!(refused.is_err(), "a role nobody bound was accepted");
        f.store.close().await;
    }

    #[tokio::test]
    async fn an_approval_without_evidence_is_refused() {
        let f = fixture().await;
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned()],
                quorum: 1,
                required_roles: &[],
                holdout_required: false,
                require_family_separation: false,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let job = job(&f.store, &f.author_user).await;
        let assignment = assign(
            f.store.pool(),
            &process,
            &job,
            &f.reviewer,
            "reviewer",
            "",
            None,
        )
        .await
        .unwrap();
        let refused = decide(f.store.pool(), &assignment, Decision::Approved, "  ").await;
        assert!(
            refused.is_err(),
            "an approval with no evidence was accepted"
        );
        decide(f.store.pool(), &assignment, Decision::ChangesRequested, "")
            .await
            .unwrap();
        let counted = status(f.store.pool(), &process, &job).await.unwrap();
        assert_eq!(counted.approvals, 0);
        assert!(!counted.satisfied);
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_revoked_binding_cannot_approve() {
        let f = fixture().await;
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned()],
                quorum: 1,
                required_roles: &[],
                holdout_required: false,
                require_family_separation: false,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let job = job(&f.store, &f.author_user).await;
        let assignment = assign(
            f.store.pool(),
            &process,
            &job,
            &f.reviewer,
            "reviewer",
            "",
            None,
        )
        .await
        .unwrap();
        let binding: String = sqlx::query_scalar(
            "SELECT b.id FROM role_bindings b JOIN roles r ON r.id = b.role_id \
             WHERE b.member_id = $1 AND r.name = 'reviewer'",
        )
        .bind(&f.reviewer)
        .fetch_one(f.store.pool())
        .await
        .unwrap();
        crate::teams::unbind(f.store.pool(), &binding)
            .await
            .unwrap();
        let refused = decide(f.store.pool(), &assignment, Decision::Approved, "abcd").await;
        assert!(refused.is_err(), "a revoked binding still approved");
        f.store.close().await;
    }

    /// Records one evidence bundle with the given hash and holdout run.
    async fn evidence(store: &Store, hash: &str, holdout: &str) {
        let id = uuid::Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO evidence_bundle (id, commit_sha, criteria_hash, manifest_hash, \
             bundle_hash, status, source, received_at) \
             VALUES ($1, 'abc', 'criteria', 'manifest', $2, 'verified', 'test', $3)",
        )
        .bind(&id)
        .bind(hash)
        .bind(now_unix())
        .execute(store.pool())
        .await
        .unwrap();
        for (name, value) in [("holdout_run", holdout), ("test_total", "3")] {
            sqlx::query("INSERT INTO evidence_metric (bundle_id, name, value) VALUES ($1, $2, $3)")
                .bind(&id)
                .bind(name)
                .bind(value)
                .execute(store.pool())
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn round_robin_moves_to_the_member_who_waited_longest() {
        let f = fixture().await;
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned()],
                quorum: 1,
                required_roles: &[],
                holdout_required: false,
                require_family_separation: false,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let first = job(&f.store, &f.author_user).await;
        let chosen = assign_auto(
            f.store.pool(),
            &process,
            &first,
            "reviewer",
            "",
            Strategy::RoundRobin,
            None,
        )
        .await
        .unwrap();
        assert!(!chosen.is_empty());

        // The stakeholder is idle, so the next free reviewer is the stakeholder and
        // not the reviewer who was just given work.
        let second = job(&f.store, &f.author_user).await;
        let stakeholder_role = assign_auto(
            f.store.pool(),
            &process,
            &second,
            "stakeholder",
            "",
            Strategy::RoundRobin,
            None,
        )
        .await
        .unwrap();
        let status = status(f.store.pool(), &process, &second).await.unwrap();
        assert_eq!(status.assignments.len(), 1);
        assert_eq!(status.assignments[0].id, stakeholder_role);
        f.store.close().await;
    }

    #[tokio::test]
    async fn round_robin_alternates_between_two_holders_of_one_role() {
        let f = fixture().await;
        // A second reviewer so one role has two candidates.
        let second_user = crate::users::create(
            f.store.pool(),
            "rev2",
            "a long password 4",
            crate::users::Role::Member,
        )
        .await
        .unwrap();
        let team: String = sqlx::query_scalar("SELECT team_id FROM projects WHERE id = $1")
            .bind(&f.project)
            .fetch_one(f.store.pool())
            .await
            .unwrap();
        let second =
            crate::teams::add_member(f.store.pool(), &team, &second_user.id.to_string(), "active")
                .await
                .unwrap();
        crate::teams::bind(
            f.store.pool(),
            &team,
            &second,
            "reviewer",
            "project",
            &f.project,
            &f.author_user,
        )
        .await
        .unwrap();
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned()],
                quorum: 1,
                required_roles: &[],
                holdout_required: false,
                require_family_separation: false,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let job_one = job(&f.store, &f.author_user).await;
        let job_two = job(&f.store, &f.author_user).await;
        let first = assign_auto(
            f.store.pool(),
            &process,
            &job_one,
            "reviewer",
            "",
            Strategy::RoundRobin,
            None,
        )
        .await
        .unwrap();
        let second_pick = assign_auto(
            f.store.pool(),
            &process,
            &job_two,
            "reviewer",
            "",
            Strategy::RoundRobin,
            None,
        )
        .await
        .unwrap();
        let one = status(f.store.pool(), &process, &job_one).await.unwrap();
        let two = status(f.store.pool(), &process, &job_two).await.unwrap();
        assert_eq!(one.assignments[0].id, first);
        assert_eq!(two.assignments[0].id, second_pick);
        assert_ne!(
            one.assignments[0].assignee_member_id, two.assignments[0].assignee_member_id,
            "round-robin gave the second review to the first reviewer"
        );
        f.store.close().await;
    }

    #[tokio::test]
    async fn least_loaded_skips_the_reviewer_who_already_has_work() {
        let f = fixture().await;
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned()],
                quorum: 1,
                required_roles: &[],
                holdout_required: false,
                require_family_separation: false,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let first = job(&f.store, &f.author_user).await;
        // The reviewer holds an open assignment, so the stakeholder is less loaded.
        assign(
            f.store.pool(),
            &process,
            &first,
            &f.reviewer,
            "reviewer",
            "",
            None,
        )
        .await
        .unwrap();
        // Give the stakeholder the same role so both are candidates.
        let team: String = sqlx::query_scalar("SELECT team_id FROM projects WHERE id = $1")
            .bind(&f.project)
            .fetch_one(f.store.pool())
            .await
            .unwrap();
        // Both members hold `reviewer`, so the load decides between them.
        crate::teams::bind(
            f.store.pool(),
            &team,
            &f.stakeholder,
            "reviewer",
            "project",
            &f.project,
            &f.author_user,
        )
        .await
        .unwrap();
        let second = job(&f.store, &f.author_user).await;
        let chosen = assign_auto(
            f.store.pool(),
            &process,
            &second,
            "reviewer",
            "",
            Strategy::LeastLoaded,
            None,
        )
        .await
        .unwrap();
        let status = status(f.store.pool(), &process, &second).await.unwrap();
        assert_eq!(status.assignments[0].id, chosen);
        assert_eq!(
            status.assignments[0].assignee_member_id, f.stakeholder,
            "least-loaded gave the work to the reviewer who already had some"
        );
        f.store.close().await;
    }

    #[tokio::test]
    async fn an_automatic_assignment_with_no_candidate_names_the_role() {
        let f = fixture().await;
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned()],
                quorum: 1,
                required_roles: &[],
                holdout_required: false,
                require_family_separation: false,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let job = job(&f.store, &f.author_user).await;
        let refused = assign_auto(
            f.store.pool(),
            &process,
            &job,
            "auditor",
            "",
            Strategy::RoundRobin,
            None,
        )
        .await
        .expect_err("a role nobody holds was assigned anyway");
        assert!(
            refused.message().contains("\"auditor\""),
            "the refusal did not name the role: {}",
            refused.message()
        );
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_manual_strategy_is_refused_by_the_automatic_path() {
        let f = fixture().await;
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned()],
                quorum: 1,
                required_roles: &[],
                holdout_required: false,
                require_family_separation: false,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let job = job(&f.store, &f.author_user).await;
        let refused = assign_auto(
            f.store.pool(),
            &process,
            &job,
            "reviewer",
            "",
            Strategy::Manual,
            None,
        )
        .await;
        assert!(refused.is_err(), "a manual strategy chose a reviewer");
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_holdout_process_refuses_evidence_that_names_no_bundle() {
        let f = fixture().await;
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned()],
                quorum: 1,
                required_roles: &[],
                holdout_required: true,
                require_family_separation: false,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let job = job(&f.store, &f.author_user).await;
        let assignment = assign(
            f.store.pool(),
            &process,
            &job,
            &f.reviewer,
            "reviewer",
            "",
            None,
        )
        .await
        .unwrap();
        let refused = decide(
            f.store.pool(),
            &assignment,
            Decision::Approved,
            "no-such-hash",
        )
        .await;
        let error = refused.expect_err("an approval cited evidence that does not exist");
        assert!(
            error.message().contains("names no bundle"),
            "the refusal said something else: {}",
            error.message()
        );
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_holdout_process_refuses_evidence_without_a_holdout_run() {
        let f = fixture().await;
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned()],
                quorum: 1,
                required_roles: &[],
                holdout_required: true,
                require_family_separation: false,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let job = job(&f.store, &f.author_user).await;
        let assignment = assign(
            f.store.pool(),
            &process,
            &job,
            &f.reviewer,
            "reviewer",
            "",
            None,
        )
        .await
        .unwrap();
        evidence(&f.store, "hash-one", "").await;
        let refused = decide(f.store.pool(), &assignment, Decision::Approved, "hash-one").await;
        let error = refused.expect_err("an approval with no holdout run was accepted");
        assert!(
            error.message().contains("holdout"),
            "the refusal said something else: {}",
            error.message()
        );
        // Asking for changes needs no holdout, because no evidence is approved.
        decide(
            f.store.pool(),
            &assignment,
            Decision::ChangesRequested,
            "hash-one",
        )
        .await
        .unwrap();
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_holdout_run_that_does_not_exist_or_failed_or_checked_another_project_is_refused() {
        let f = fixture().await;
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned()],
                quorum: 1,
                required_roles: &[],
                holdout_required: true,
                require_family_separation: false,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let job = job(&f.store, &f.author_user).await;

        // A name that no run answers to is refused, because the metric is a string
        // any producer can write.
        let made_up = assign(
            f.store.pool(),
            &process,
            &job,
            &f.reviewer,
            "reviewer",
            "",
            None,
        )
        .await
        .unwrap();
        evidence(&f.store, "hash-made-up", "a-run-that-never-happened").await;
        let error = decide(f.store.pool(), &made_up, Decision::Approved, "hash-made-up")
            .await
            .expect_err("a made-up run name satisfied the rule");
        assert!(
            error.message().contains("does not exist"),
            "the refusal says something else: {}",
            error.message()
        );

        // A failed run cannot support an approval.
        let failed = crate::holdout::record(
            f.store.pool(),
            Some(&f.project),
            None,
            4,
            &["delete-the-home-directory".to_owned()],
        )
        .await
        .unwrap();
        evidence(&f.store, "hash-failed", &failed.id).await;
        let second = assign(
            f.store.pool(),
            &process,
            &job,
            &f.reviewer,
            "reviewer",
            "",
            None,
        )
        .await
        .unwrap();
        let error = decide(f.store.pool(), &second, Decision::Approved, "hash-failed")
            .await
            .expect_err("a failed holdout supported an approval");
        assert!(
            error.message().contains("failed"),
            "the refusal says something else: {}",
            error.message()
        );

        // A run of another project is not this project's holdout.
        let other = crate::projects::create(f.store.pool(), "elsewhere")
            .await
            .unwrap();
        let elsewhere = crate::holdout::record(f.store.pool(), Some(&other.id), None, 4, &[])
            .await
            .unwrap();
        evidence(&f.store, "hash-elsewhere", &elsewhere.id).await;
        let third = assign(
            f.store.pool(),
            &process,
            &job,
            &f.reviewer,
            "reviewer",
            "",
            None,
        )
        .await
        .unwrap();
        let error = decide(f.store.pool(), &third, Decision::Approved, "hash-elsewhere")
            .await
            .expect_err("another project's holdout supported an approval");
        assert!(
            error.message().contains("another project"),
            "the refusal says something else: {}",
            error.message()
        );
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_holdout_process_accepts_evidence_from_a_holdout_run() {
        let f = fixture().await;
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned()],
                quorum: 1,
                required_roles: &[],
                holdout_required: true,
                require_family_separation: false,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let job = job(&f.store, &f.author_user).await;
        let assignment = assign(
            f.store.pool(),
            &process,
            &job,
            &f.reviewer,
            "reviewer",
            "",
            None,
        )
        .await
        .unwrap();
        let run = crate::holdout::record(f.store.pool(), Some(&f.project), None, 4, &[])
            .await
            .unwrap();
        evidence(&f.store, "hash-two", &run.id).await;
        decide(f.store.pool(), &assignment, Decision::Approved, "hash-two")
            .await
            .unwrap();
        let counted = status(f.store.pool(), &process, &job).await.unwrap();
        assert!(counted.satisfied, "the approval did not satisfy the quorum");
        f.store.close().await;
    }

    /// Records a job whose model is the given one.
    async fn job_with_model(store: &Store, requested_by: &str, model: &str) -> String {
        let id = job(store, requested_by).await;
        sqlx::query("UPDATE jobs SET model = $2 WHERE id = $1")
            .bind(&id)
            .bind(model)
            .execute(store.pool())
            .await
            .unwrap();
        id
    }

    /// Declares the family of two models.
    async fn families(store: &Store, one: &str, family_one: &str, other: &str, family_two: &str) {
        for (model, family) in [(one, family_one), (other, family_two)] {
            crate::families::record(
                store.pool(),
                model,
                Some(family),
                crate::families::Source::OwnerOverride,
            )
            .await
            .unwrap();
        }
    }

    #[tokio::test]
    async fn the_reviewers_model_comes_from_their_binding_and_not_from_the_caller() {
        // The whole defect: a caller named the reviewer's model, so the separation check compared
        // a name the caller had just chosen. The binding is what the credential spends, and a
        // request that names another model is refused rather than believed.
        let f = fixture().await;
        families(&f.store, "worker-a", "acme", "reviewer-a", "acme").await;
        crate::families::record(
            f.store.pool(),
            "bound-model",
            Some("other-lab"),
            crate::families::Source::OwnerOverride,
        )
        .await
        .unwrap();
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned()],
                quorum: 1,
                required_roles: &[],
                holdout_required: false,
                require_family_separation: true,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let job = job_with_model(&f.store, &f.author_user, "worker-a").await;

        // A member with no binding fails closed, and the refusal names the command.
        let refused = assign(
            f.store.pool(),
            &process,
            &job,
            &f.reviewer,
            "reviewer",
            "",
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(refused.code(), "policy_denied", "{refused}");
        assert!(refused.message().contains("reviewer --member"), "{refused}");

        // Bind the reviewer to a model in another family, then claim the worker's family.
        let reviewer_user: String =
            sqlx::query_scalar("SELECT user_id FROM team_members WHERE id = $1")
                .bind(&f.reviewer)
                .fetch_one(f.store.pool())
                .await
                .unwrap();
        let key = crate::api_keys::issue(f.store.pool(), &reviewer_user, "review")
            .await
            .unwrap();
        crate::reviewer_bindings::bind(f.store.pool(), &f.reviewer, &key.id, "bound-model", None)
            .await
            .unwrap();
        let refused = assign(
            f.store.pool(),
            &process,
            &job,
            &f.reviewer,
            "reviewer",
            "reviewer-a",
            None,
        )
        .await
        .unwrap_err();
        assert!(
            refused.message().contains("binding names the model"),
            "{refused}"
        );

        // An empty name is not a claim: the binding supplies it, and the families differ.
        let assignment = assign(
            f.store.pool(),
            &process,
            &job,
            &f.reviewer,
            "reviewer",
            "",
            None,
        )
        .await
        .unwrap();
        assert!(!assignment.is_empty());
        let stored: String =
            sqlx::query_scalar("SELECT reviewer_model FROM review_assignments WHERE id = $1")
                .bind(&assignment)
                .fetch_one(f.store.pool())
                .await
                .unwrap();
        assert_eq!(
            stored, "bound-model",
            "the assignment recorded the caller's name"
        );
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_family_separated_review_refuses_a_reviewer_from_the_workers_family() {
        let f = fixture().await;
        families(&f.store, "worker-a", "acme", "reviewer-a", "acme").await;
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned()],
                quorum: 1,
                required_roles: &[],
                holdout_required: false,
                require_family_separation: true,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let job = job_with_model(&f.store, &f.author_user, "worker-a").await;
        let refused = assign(
            f.store.pool(),
            &process,
            &job,
            &f.reviewer,
            "reviewer",
            "reviewer-a",
            None,
        )
        .await;
        let error = refused.expect_err("a same-family reviewer was accepted");
        assert!(
            error.message().contains("not independent"),
            "the refusal says something else: {}",
            error.message()
        );
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_family_separated_review_accepts_a_reviewer_from_another_family() {
        let f = fixture().await;
        families(&f.store, "worker-a", "acme", "reviewer-b", "other-lab").await;
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned()],
                quorum: 1,
                required_roles: &[],
                holdout_required: false,
                require_family_separation: true,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let job = job_with_model(&f.store, &f.author_user, "worker-a").await;
        assign(
            f.store.pool(),
            &process,
            &job,
            &f.reviewer,
            "reviewer",
            "reviewer-b",
            None,
        )
        .await
        .unwrap();
        let counted = status(f.store.pool(), &process, &job).await.unwrap();
        assert_eq!(counted.assignments.len(), 1);
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_family_separated_review_refuses_a_job_whose_model_nobody_recorded() {
        let f = fixture().await;
        families(&f.store, "reviewer-b", "other-lab", "worker-a", "acme").await;
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned()],
                quorum: 1,
                required_roles: &[],
                holdout_required: false,
                require_family_separation: true,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        // The job is recorded with no model, which is what a job that never reached a
        // provider looks like.
        let job = job(&f.store, &f.author_user).await;
        let refused = assign(
            f.store.pool(),
            &process,
            &job,
            &f.reviewer,
            "reviewer",
            "reviewer-b",
            None,
        )
        .await;
        let error = refused.expect_err("an unknown worker model passed the separation check");
        assert!(
            error.message().contains("records no model"),
            "the refusal says something else: {}",
            error.message()
        );
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_process_without_the_rule_accepts_a_same_family_reviewer() {
        let f = fixture().await;
        families(&f.store, "worker-a", "acme", "reviewer-a", "acme").await;
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned()],
                quorum: 1,
                required_roles: &[],
                holdout_required: false,
                require_family_separation: false,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let job = job_with_model(&f.store, &f.author_user, "worker-a").await;
        assign(
            f.store.pool(),
            &process,
            &job,
            &f.reviewer,
            "reviewer",
            "reviewer-a",
            None,
        )
        .await
        .unwrap();
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_review_past_its_due_time_is_overdue_and_is_escalated_once_per_level() {
        let f = fixture().await;
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned(), "sign-off".to_owned()],
                quorum: 1,
                required_roles: &["reviewer".to_owned(), "stakeholder".to_owned()],
                holdout_required: false,
                require_family_separation: false,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let job = job(&f.store, &f.author_user).await;
        let due = now_unix() - 60;
        let assignment = assign(
            f.store.pool(),
            &process,
            &job,
            &f.reviewer,
            "reviewer",
            "",
            Some(due),
        )
        .await
        .unwrap();

        let late = overdue(f.store.pool(), now_unix()).await.unwrap();
        assert_eq!(late.len(), 1);
        assert_eq!(late[0].assignment, assignment);
        assert_eq!(late[0].level, Level::None);

        // The first step tells the next required role, which is the stakeholder.
        let step = escalate(f.store.pool(), &assignment, now_unix())
            .await
            .unwrap();
        assert_eq!(step.level, Level::Role);
        assert_eq!(step.role.as_deref(), Some("stakeholder"));
        // The same assignment is not overdue at the same level twice.
        let late = overdue(f.store.pool(), now_unix()).await.unwrap();
        assert_eq!(late[0].level, Level::Role);

        let step = escalate(f.store.pool(), &assignment, now_unix())
            .await
            .unwrap();
        assert_eq!(step.level, Level::Owner);
        assert!(step.role.is_none(), "the owner step named a role");
        // The owner is the last level, so the assignment leaves the sweep.
        let late = overdue(f.store.pool(), now_unix()).await.unwrap();
        assert!(late.is_empty(), "a fully escalated review stayed overdue");
        let refused = escalate(f.store.pool(), &assignment, now_unix()).await;
        assert!(
            refused.is_err(),
            "the assignment was escalated past the owner"
        );
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_review_with_no_due_time_is_never_overdue() {
        let f = fixture().await;
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned()],
                quorum: 1,
                required_roles: &[],
                holdout_required: false,
                require_family_separation: false,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let job = job(&f.store, &f.author_user).await;
        assign(
            f.store.pool(),
            &process,
            &job,
            &f.reviewer,
            "reviewer",
            "",
            None,
        )
        .await
        .unwrap();
        assert!(
            overdue(f.store.pool(), now_unix() + 86_400)
                .await
                .unwrap()
                .is_empty(),
            "a review with no deadline was overdue"
        );
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_decided_review_is_not_overdue() {
        let f = fixture().await;
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned()],
                quorum: 1,
                required_roles: &[],
                holdout_required: false,
                require_family_separation: false,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let job = job(&f.store, &f.author_user).await;
        let assignment = assign(
            f.store.pool(),
            &process,
            &job,
            &f.reviewer,
            "reviewer",
            "",
            Some(now_unix() - 60),
        )
        .await
        .unwrap();
        decide(f.store.pool(), &assignment, Decision::ChangesRequested, "")
            .await
            .unwrap();
        assert!(
            overdue(f.store.pool(), now_unix())
                .await
                .unwrap()
                .is_empty(),
            "a decided review was still overdue"
        );
        f.store.close().await;
    }

    #[tokio::test]
    async fn an_assignment_whose_role_is_not_in_the_required_list_goes_to_the_owner() {
        let f = fixture().await;
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned()],
                quorum: 1,
                // The assignment is made under `reviewer`, which this list does not
                // mention, so there is no "next role" and the owner is the answer.
                required_roles: &["stakeholder".to_owned()],
                holdout_required: false,
                require_family_separation: false,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let job = job(&f.store, &f.author_user).await;
        let assignment = assign(
            f.store.pool(),
            &process,
            &job,
            &f.reviewer,
            "reviewer",
            "",
            Some(now_unix() - 60),
        )
        .await
        .unwrap();
        let step = escalate(f.store.pool(), &assignment, now_unix())
            .await
            .unwrap();
        assert_eq!(step.level, Level::Role);
        assert!(
            step.role.is_none(),
            "a role outside the required list was named"
        );
        assert!(step.summary.contains("project owner"));
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_waiting_review_is_listed_for_its_assignee_and_leaves_after_a_decision() {
        let f = fixture().await;
        let process = define(
            f.store.pool(),
            &NewProcess {
                project_id: &f.project,
                steps: &["review".to_owned()],
                quorum: 1,
                required_roles: &[],
                holdout_required: false,
                require_family_separation: false,
                updated_by: &f.author_user,
            },
        )
        .await
        .unwrap();
        let job = job(&f.store, &f.author_user).await;
        let due = now_unix() - 60;
        assign(
            f.store.pool(),
            &process,
            &job,
            &f.reviewer,
            "reviewer",
            "",
            Some(due),
        )
        .await
        .unwrap();
        let now = now_unix();
        let waiting = waiting_for(f.store.pool(), &f.reviewer_user, now, 10)
            .await
            .unwrap();
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].assignment.job_id, job);
        assert_eq!(waiting[0].assignment.due_at, Some(due));
        assert_eq!(waiting[0].project, "shared");
        assert!(waiting[0].overdue);
        // The author's own list does not carry somebody else's assignment.
        assert!(
            waiting_for(f.store.pool(), &f.author_user, now, 10)
                .await
                .unwrap()
                .is_empty()
        );
        decide(
            f.store.pool(),
            &waiting[0].assignment.id,
            Decision::ChangesRequested,
            "",
        )
        .await
        .unwrap();
        assert!(
            waiting_for(f.store.pool(), &f.reviewer_user, now, 10)
                .await
                .unwrap()
                .is_empty()
        );
        f.store.close().await;
    }

    #[tokio::test]
    async fn a_personal_project_has_no_review_process() {
        let store = Store::open_memory().await.unwrap();
        let owner = crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let project = crate::projects::create(store.pool(), "mine").await.unwrap();
        let refused = define(
            store.pool(),
            &NewProcess {
                project_id: &project.id,
                steps: &["review".to_owned()],
                quorum: 1,
                required_roles: &[],
                holdout_required: false,
                require_family_separation: false,
                updated_by: &owner.user_id.to_string(),
            },
        )
        .await;
        assert!(refused.is_err(), "a personal project took a review process");
        store.close().await;
    }
}
