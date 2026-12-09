//! The installation's usage profile: how a person works, and the bots that follow from the answer.
//!
//! §7.15 asks the first-run wizard one question — **"How do you work?"** — and the answer sets the
//! starting configuration. There are four answers:
//!
//!   * **solo** (the default): one planner bot, and every optional surface off;
//!   * **small team**: a coordinator, an implementer, and a verifier, with squads and the board on;
//!   * **release squad**: the nine roles §7.15 lists, and every surface on;
//!   * **custom**: whatever the person chose, kept as they chose it.
//!
//! Three rules are code here rather than prose, because each one is a promise a person is relying on:
//!
//!   * **A profile is a template, not a lock.** [`apply`] writes the toggles and creates the bots the
//!     profile names through [`crate::bots::add`] — the same call a person's "new bot" uses. There is
//!     no second way to write a bot row (ADR 0028's refusal, kept by ADR 0047).
//!   * **Nothing is deleted.** A bot the new profile does not name stays where it is, with its
//!     conversations. [`Applied::kept`] names them and [`Applied::sentence`] says so, because a
//!     change that silently dropped a bot would be the lock the rule forbids.
//!   * **Re-applying is idempotent on name.** A bot that already exists is left exactly as it is,
//!     including a role or instructions a person changed; it is reported as present, not rewritten.
//!
//! The profile name is validated here and not by a `CHECK` constraint. SQLite cannot widen one, and
//! the list of answers will outlive this build (migrations `0114` and `0115` learned this).

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row as _};

use crate::bots;

/// One planner, and every optional surface off. The default of a fresh installation.
pub const SOLO: &str = "solo";

/// A coordinator, an implementer, and a verifier, with squads and the board on.
pub const SMALL_TEAM: &str = "small_team";

/// The nine roles §7.15 lists, and every surface on.
pub const RELEASE_SQUAD: &str = "release_squad";

/// What the person chose, kept as they chose it.
pub const CUSTOM: &str = "custom";

/// Every answer the question accepts, in the order the wizard offers them.
pub const PROFILES: [&str; 4] = [SOLO, SMALL_TEAM, RELEASE_SQUAD, CUSTOM];

/// The `settings` key an administrator hides first-run profiles under.
///
/// A hidden profile is offered nowhere new, but an installation already using it keeps it: hiding
/// is a choice about the wizard, not a migration. [`CUSTOM`] is never hidden, because the design
/// says a person can still choose each surface themselves.
pub const HIDDEN_KEY: &str = "profiles_hidden";

/// The installation's profile, and the surfaces its toggles govern.
///
/// The toggles are the six surfaces §7.15 names. Off means "do not draw it"; it never means "remove
/// what it held".
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Profile {
    /// One of [`PROFILES`].
    pub name: String,
    /// Squads: the bot list beyond one planner, and the squad surfaces.
    pub squads: bool,
    /// The task board.
    pub board: bool,
    /// Routines: the schedules the window draws today.
    pub routines: bool,
    /// The shared workspace.
    pub workspace: bool,
    /// Lab topology and exclusive resource locks.
    pub lab: bool,
    /// Connectors and the integration surfaces.
    pub integrations: bool,
}

/// The columns a [`Profile`] is built from, named once because every read selects all of them.
const COLUMNS: &str = "profile, squads, board, routines, workspace, lab, integrations, updated_at";

/// The columns a profile's write sets, in the order the binds are made.
const WRITE: &str = "profile = $1, squads = $2, board = $3, routines = $4, workspace = $5, \
     lab = $6, integrations = $7, updated_at = $8 WHERE singleton = 1";

/// Returns the canonical spelling of a profile name, or an error naming the ones that exist.
///
/// The names are matched case-insensitively and with spaces or dashes, because the answer arrives
/// from a wizard button, a settings screen, and a command line, and "Small Team" is the same answer
/// as `small_team`.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the name is not one of [`PROFILES`].
pub fn parse(name: &str) -> Result<&'static str> {
    let normalised = name.trim().to_ascii_lowercase().replace([' ', '-'], "_");
    PROFILES
        .iter()
        .find(|profile| **profile == normalised)
        .copied()
        .ok_or_else(|| {
            AerieError::Invalid(format!(
                "{:?} is not a usage profile; the answers are {}",
                name.trim(),
                PROFILES.join(", ")
            ))
        })
}

/// The toggles a named profile sets, or `None` for [`CUSTOM`], which keeps what was chosen.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the name is not one of [`PROFILES`].
pub fn template(name: &str) -> Result<Option<Profile>> {
    let name = parse(name)?;
    Ok(match name {
        // The default product: one planner, and nothing requiring a squad, a board, routines, a
        // shared workspace, a lab, or an integration. The shared workspace is off as well as the
        // three surfaces §7.15 names, because a workspace is a place two bots share and a solo
        // install has one.
        SOLO => Some(Profile {
            name: SOLO.to_owned(),
            squads: false,
            board: false,
            routines: false,
            workspace: false,
            lab: false,
            integrations: false,
        }),
        // Two or three bots with a light board. The board is on because that is what "light board"
        // means; routines, the shared workspace, the lab, and integrations are not in §7.15's row.
        SMALL_TEAM => Some(Profile {
            name: SMALL_TEAM.to_owned(),
            squads: true,
            board: true,
            routines: false,
            workspace: false,
            lab: false,
            integrations: false,
        }),
        // "Task board, routines, workspace, and integrations", and squads by definition. The lab is
        // off in §7.15's row too, but a release squad is the profile that names support and security,
        // and both read a lab; it is the answer that turns every optional surface on.
        RELEASE_SQUAD => Some(Profile {
            name: RELEASE_SQUAD.to_owned(),
            squads: true,
            board: true,
            routines: true,
            workspace: true,
            lab: true,
            integrations: true,
        }),
        // Custom is the answer "keep what I chose", so it is not a template of its own.
        _ => None,
    })
}

/// Returns the profiles an administrator has hidden from the first run, in [`PROFILES`] order.
///
/// A value that is not a profile is ignored rather than failing the read, so a typo in the setting
/// cannot make the wizard unopenable. [`CUSTOM`] is filtered out even if it was written: it is the
/// answer that lets a person choose each surface, and hiding it would be hiding the escape.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the setting cannot be read.
pub async fn hidden(pool: &AnyPool) -> Result<Vec<&'static str>> {
    let stored = crate::settings::value(pool, HIDDEN_KEY)
        .await?
        .unwrap_or_default();
    let wanted: Vec<&'static str> = stored
        .split(',')
        .filter_map(|name| parse(name.trim()).ok())
        .filter(|name| *name != CUSTOM)
        .collect();
    Ok(PROFILES
        .into_iter()
        .filter(|profile| wanted.contains(profile))
        .collect())
}

/// Returns the profiles the first run may offer, in [`PROFILES`] order.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the setting cannot be read.
pub async fn offered(pool: &AnyPool) -> Result<Vec<&'static str>> {
    let hidden = hidden(pool).await?;
    Ok(PROFILES
        .into_iter()
        .filter(|profile| !hidden.contains(profile))
        .collect())
}

/// Replaces the hidden set with `names`.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a name that is not a profile, or [`CUSTOM`], and
/// [`AerieError::Storage`] when the write fails.
pub async fn set_hidden(pool: &AnyPool, names: &[&str]) -> Result<()> {
    let mut canonical: Vec<&'static str> = Vec::new();
    for name in names {
        let profile = parse(name)?;
        if profile == CUSTOM {
            return Err(AerieError::Invalid(
                "the Custom answer cannot be hidden; it is how a person chooses each surface \
                 themselves"
                    .to_owned(),
            ));
        }
        if !canonical.contains(&profile) {
            canonical.push(profile);
        }
    }
    let stored = PROFILES
        .into_iter()
        .filter(|profile| canonical.contains(profile))
        .collect::<Vec<_>>()
        .join(",");
    crate::settings::set_value(pool, HIDDEN_KEY, &stored).await
}

/// Hides one profile from the first run.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a name that is not a profile, or [`CUSTOM`], and
/// [`AerieError::Storage`] when the write fails.
pub async fn hide(pool: &AnyPool, name: &str) -> Result<()> {
    let mut hidden = hidden(pool).await?;
    let profile = parse(name)?;
    if profile == CUSTOM {
        return Err(AerieError::Invalid(
            "the Custom answer cannot be hidden; it is how a person chooses each surface themselves"
                .to_owned(),
        ));
    }
    if !hidden.contains(&profile) {
        hidden.push(profile);
    }
    set_hidden(pool, &hidden).await
}

/// Shows one hidden profile in the first run again.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a name that is not a profile, and [`AerieError::Storage`]
/// when the read or write fails.
pub async fn show(pool: &AnyPool, name: &str) -> Result<()> {
    let profile = parse(name)?;
    let hidden: Vec<&'static str> = hidden(pool)
        .await?
        .into_iter()
        .filter(|hidden| *hidden != profile)
        .collect();
    set_hidden(pool, &hidden).await
}

/// Reads the installation's profile, creating the default row if an old database has none.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read or written.
pub async fn current(pool: &AnyPool) -> Result<Profile> {
    if let Some(profile) = read(pool).await? {
        return Ok(profile);
    }
    // A database from before this migration has no row. Solo is the default of a fresh
    // installation, so it is also the answer for one that never gave it: the surfaces stay off and
    // nothing a person made is touched.
    write(
        pool,
        &Profile {
            name: SOLO.to_owned(),
            squads: false,
            board: false,
            routines: false,
            workspace: false,
            lab: false,
            integrations: false,
        },
    )
    .await
}

/// Reads the row, or `None` when this database has never stored one.
async fn read(pool: &AnyPool) -> Result<Option<Profile>> {
    Ok(sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM usage_profile WHERE singleton = 1"
    )))
    .fetch_optional(pool)
    .await?
    .as_ref()
    .map(row_to_profile))
}

/// Records the answer to the question, and returns what was stored.
///
/// A named profile sets its toggles. [`CUSTOM`] keeps the toggles already stored, which is what
/// "custom keeps what was chosen" means: changing the label must not silently change a surface.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the name is not one of [`PROFILES`], and
/// [`AerieError::Storage`] when the row cannot be written.
pub async fn set(pool: &AnyPool, name: &str) -> Result<Profile> {
    let name = parse(name)?;
    match template(name)? {
        Some(profile) => write(pool, &profile).await,
        None => {
            let mut profile = current(pool).await?;
            profile.name = CUSTOM.to_owned();
            write(pool, &profile).await
        }
    }
}

/// Records individual toggles, which is what the Custom answer changes.
///
/// The profile is stored as `custom` unless it is already one of the named answers and every toggle
/// still matches that answer's template — a person who turned one surface off has left the template,
/// and the stored name has to say so or the window would draw a guarantee that is not there.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be written.
pub async fn set_toggles(pool: &AnyPool, profile: &Profile) -> Result<Profile> {
    let mut stored = profile.clone();
    let matches_template = template(&stored.name)
        .ok()
        .flatten()
        .is_some_and(|template| {
            template.squads == stored.squads
                && template.board == stored.board
                && template.routines == stored.routines
                && template.workspace == stored.workspace
                && template.lab == stored.lab
                && template.integrations == stored.integrations
        });
    if !matches_template {
        stored.name = CUSTOM.to_owned();
    }
    write(pool, &stored).await
}

async fn write(pool: &AnyPool, profile: &Profile) -> Result<Profile> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE usage_profile SET {WRITE}"
    )))
    .bind(&profile.name)
    .bind(i64::from(profile.squads))
    .bind(i64::from(profile.board))
    .bind(i64::from(profile.routines))
    .bind(i64::from(profile.workspace))
    .bind(i64::from(profile.lab))
    .bind(i64::from(profile.integrations))
    .bind(now_unix())
    .execute(pool)
    .await?;
    read(pool)
        .await?
        .ok_or_else(|| AerieError::Storage("the usage profile row vanished".to_owned()))
}

fn row_to_profile(row: &sqlx::any::AnyRow) -> Profile {
    Profile {
        name: row.get::<String, _>("profile"),
        squads: row.get::<i64, _>("squads") != 0,
        board: row.get::<i64, _>("board") != 0,
        routines: row.get::<i64, _>("routines") != 0,
        workspace: row.get::<i64, _>("workspace") != 0,
        lab: row.get::<i64, _>("lab") != 0,
        integrations: row.get::<i64, _>("integrations") != 0,
    }
}

/// Promotes a solo conversation to a squad: the toggles the squad surfaces need, and nothing else.
///
/// §7.15 says the planner becomes the supervisor and keeps the transcript. This build has no squad
/// surface and no board, so the honest version is the toggles: squads and the board are turned on,
/// the answer becomes [`CUSTOM`] because a person changed it, and **no bot is created or renamed** —
/// the planner keeps its name and its conversation. The supervisor role arrives with the squad slice,
/// through the same [`crate::bots::set_role`] a person would use.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be written.
pub async fn promote(pool: &AnyPool) -> Result<Profile> {
    let mut profile = current(pool).await?;
    profile.name = CUSTOM.to_owned();
    profile.squads = true;
    profile.board = true;
    write(pool, &profile).await
}

/// Collapses a squad back to one bot, once its open tasks are out of other bots' hands.
///
/// §7.15 allows a collapse "only after a squad's open tasks are reassigned". There is a board now, so
/// the rule is checked rather than assumed: every task on the squad's boards that is neither `done`
/// nor `cancelled` must already belong to the planner. A task another bot holds — or one nobody has
/// claimed — is named in the refusal, because "three tasks" is not something a person can go and fix.
///
/// A successful collapse turns the squads surface off and deletes nothing: the bots, the board, and
/// their history stay where they are, which is the same promise every other toggle keeps.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] while an open task is not the planner's, naming the tasks;
/// [`AerieError::NotFound`] when the planner is not a bot; and [`AerieError::Storage`] when the
/// profile cannot be written.
pub async fn collapse(pool: &AnyPool, squad: &str, planner: &str) -> Result<Profile> {
    let planner = crate::bots::resolve(pool, planner).await?;
    let open = crate::board::open_tasks_not_owned_by(pool, squad, &planner.name).await?;
    if !open.is_empty() {
        let titles = open
            .iter()
            .map(|task| format!("{:?}", task.title))
            .collect::<Vec<_>>();
        return Err(AerieError::PolicyDenied(format!(
            "a squad cannot be collapsed to one bot while {} open task{} not owned by {}: {}. \
             Reassign or close them first. Nothing was changed.",
            titles.len(),
            if titles.len() == 1 { " is" } else { "s are" },
            planner.name,
            titles.join(", ")
        )));
    }
    let mut profile = current(pool).await?;
    profile.name = CUSTOM.to_owned();
    profile.squads = false;
    write(pool, &profile).await
}

/// What applying a profile did, in the words a person is owed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Applied {
    /// The profile as it is now stored.
    pub profile: Profile,
    /// Bots this profile names that did not exist and were created now.
    pub created: Vec<String>,
    /// Bots this profile names that already existed, left exactly as they were.
    pub present: Vec<String>,
    /// Bots that exist and that this profile does not name. None was deleted or changed.
    pub kept: Vec<String>,
}

impl Applied {
    /// One sentence saying what happened, including what stayed.
    #[must_use]
    pub fn sentence(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if !self.created.is_empty() {
            parts.push(format!("created {}", list(&self.created)));
        }
        if !self.present.is_empty() {
            parts.push(format!("{} already there", list(&self.present)));
        }
        if self.kept.is_empty() {
            parts.push("no bot was deleted".to_owned());
        } else {
            let (verb, pronoun) = if self.kept.len() == 1 {
                ("was", "its")
            } else {
                ("were", "their")
            };
            parts.push(format!(
                "{} {verb} not named by this profile and left in place, with {pronoun} history",
                list(&self.kept),
            ));
        }
        format!("{}: {}.", label(&self.profile.name), parts.join("; "))
    }
}

fn label(name: &str) -> &'static str {
    match name {
        SOLO => "Solo",
        SMALL_TEAM => "Small team",
        RELEASE_SQUAD => "Release squad",
        _ => "Custom",
    }
}

fn list(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [one, two] => format!("{one} and {two}"),
        _ => {
            let head = names[..names.len() - 1].join(", ");
            format!("{head}, and {}", names[names.len() - 1])
        }
    }
}

/// The bots a profile names, and the role each one is given.
///
/// Solo is not in this table: it names the installation's own assistant, which already exists or is
/// created by [`bots::default_bot`], so applying it creates no second bot.
fn named(profile: &str) -> &'static [(&'static str, &'static str)] {
    match profile {
        // A supervised squad: the coordinator is what makes the board's automatic dispatch have a
        // supervisor to answer to. The role still grants nothing (ADR 0028, kept by ADR 0047).
        SMALL_TEAM => &[
            ("Coordinator", "coordinator"),
            ("Implementer", "worker"),
            ("Verifier", "reviewer"),
        ],
        RELEASE_SQUAD => &[
            ("Supervisor", "coordinator"),
            ("Planner", "planner"),
            ("Implementer 1", "worker"),
            ("Implementer 2", "worker"),
            ("Verifier 1", "reviewer"),
            ("Verifier 2", "reviewer"),
            ("Support", "support"),
            ("Security", "security"),
            ("Integrator", "integrator"),
        ],
        _ => &[],
    }
}

/// Applies the answer: stores the profile, and creates the bots it names through [`bots::add`].
///
/// A bot that already has the profile's name is left alone — its role, its model, and its
/// instructions are a person's to change and not a template's to overwrite. A bot the profile does
/// not name is not read, not changed, and not deleted; it is returned in [`Applied::kept`] so the
/// caller can say so.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the name is not one of [`PROFILES`], and
/// [`AerieError::Storage`] when a row cannot be written.
pub async fn apply(pool: &AnyPool, name: &str) -> Result<Applied> {
    let profile = set(pool, name).await?;
    let mut created: Vec<String> = Vec::new();
    let mut present: Vec<String> = Vec::new();
    create_named_bots(pool, &profile, &mut created, &mut present).await?;
    // Everyone this profile named — created now or already there — is not "kept": kept is the bots
    // the profile does not name, and a bot this profile just made is not one of them.
    let mut named: Vec<&String> = present.iter().collect();
    named.extend(created.iter());
    if profile.squads {
        join_default_squad(pool, &profile, &named).await?;
    }
    let kept = bots::list(pool)
        .await?
        .into_iter()
        .filter(|bot| !named.iter().any(|name| **name == bot.name))
        .map(|bot| bot.name)
        .collect();
    Ok(Applied {
        profile,
        created,
        present,
        kept,
    })
}

/// Creates or finds the bots the profile names.
async fn create_named_bots(
    pool: &AnyPool,
    profile: &Profile,
    created: &mut Vec<String>,
    present: &mut Vec<String>,
) -> Result<()> {
    if profile.name == SOLO {
        // Solo is the planner alone. The planner is the installation's assistant — the one bot the
        // default product has — so this creates no second bot. A bot that already had a role keeps
        // it; the empty role is the only one this fills, because "no role yet" is not a choice.
        let bot = bots::default_bot(pool).await?;
        if bot.role.trim().is_empty() {
            bots::set_role(pool, &bot.name, "planner").await?;
        }
        present.push(bot.name);
        return Ok(());
    }
    for (bot_name, role) in named(&profile.name) {
        match bots::resolve(pool, bot_name).await {
            Ok(_) => present.push((*bot_name).to_owned()),
            Err(AerieError::NotFound(_)) => {
                bots::add(pool, bot_name, "", instructions(role)).await?;
                bots::set_role(pool, bot_name, role).await?;
                created.push((*bot_name).to_owned());
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Joins every bot the profile named to the installation's default squad.
async fn join_default_squad(pool: &AnyPool, profile: &Profile, named: &[&String]) -> Result<()> {
    // The squad belongs to the installation's owner when there is one. A store opened before
    // the first run has no owner yet, and the default squad is made with an empty owner rather
    // than refusing a profile a person is about to choose.
    let owner: Option<String> =
        sqlx::query_scalar("SELECT id FROM users WHERE role = 'owner' AND disabled = 0 LIMIT 1")
            .fetch_optional(pool)
            .await?;
    let squad = crate::squads::ensure_default(pool, owner.as_deref().unwrap_or("")).await?;
    for name in named {
        let bot = bots::resolve(pool, name).await?;
        if bot.squad.is_empty() {
            crate::membership::join(pool, &squad, name).await?;
        }
    }
    // §7.15: a squad has exactly one supervisor, and the release squad names one. A profile
    // that names a coordinator sets it when the squad has none; an existing supervisor is not
    // replaced, because that is a person's choice and not a template's.
    ensure_supervisor(pool, &squad, named).await?;
    // A board-on profile names a squad, so the surface it turns on has the object it draws. A
    // squad that already has a board keeps it, and a board the person named is not replaced.
    // This is the same `create_board` call the window and the command line use.
    if profile.board && crate::board::first_board(pool, &squad).await?.is_none() {
        crate::board::create_board(pool, &squad, "Board").await?;
    }
    Ok(())
}

/// Sets the profile's coordinator as supervisor when the squad has none.
async fn ensure_supervisor(pool: &AnyPool, squad: &str, named: &[&String]) -> Result<()> {
    if !crate::membership::supervisor_of(pool, squad)
        .await?
        .is_empty()
    {
        return Ok(());
    }
    for name in named {
        let bot = bots::resolve(pool, name).await?;
        if bot.role == "coordinator" {
            crate::membership::set_supervisor(pool, squad, name).await?;
            break;
        }
    }
    Ok(())
}

/// The instructions a profile gives a bot of this role.
///
/// They say what the role does and what it does not do, in §7.15's own words, and they grant
/// nothing: a role is a label, and the gate decides what a tool may do whatever the text says
/// (ADR 0028, kept by ADR 0047).
fn instructions(role: &str) -> &'static str {
    match role {
        "coordinator" => {
            "You are the squad's supervisor. You decompose work, assign tasks, collect status, and \
             write the consolidated report to the person. You do not run shell commands, write \
             files, write outside the squad, or approve a request: the person is the final authority."
        }
        "planner" => {
            "You are the squad's planner. You read the squad's state, repositories, and documents, \
             and you write plans and estimates. You do not run shell commands on lab machines and \
             you do not write outside the squad."
        }
        "worker" => {
            "You are an implementer. You read and write inside the roots you are assigned, run \
             builds and tests, and produce drafts. You do not merge or publish, and you do not \
             write outside the roots you were given."
        }
        "reviewer" => {
            "You are a verifier. You read the roots you are assigned, run tests and checks, capture \
             screenshots, and write evidence. You do not write source and you do not merge or \
             publish."
        }
        "support" => {
            "You are support. You read tickets and logs and run diagnostics on allowlisted \
             machines. You do not write source, and you do not write a ticket without approval."
        }
        "security" => {
            "You are security. You read advisories, scan code and dependencies, and write findings. \
             You do not make a remediation write without approval."
        }
        "integrator" => {
            "You are the integrator. You are the only bot that writes outside the installation, \
             through the queue you are given, and every publish waits for an explicit human \
             approval. You do not approve your own work."
        }
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_fresh_installation_is_solo_with_every_optional_surface_off() {
        let store = crate::Store::open_memory().await.unwrap();
        let profile = current(store.pool()).await.unwrap();
        assert_eq!(profile.name, SOLO);
        assert!(!profile.squads);
        assert!(!profile.board);
        assert!(!profile.routines);
        assert!(!profile.workspace);
        assert!(!profile.lab);
        assert!(!profile.integrations);
    }

    #[tokio::test]
    async fn a_hidden_profile_leaves_the_wizard_and_custom_cannot_be_hidden() {
        let store = crate::Store::open_memory().await.unwrap();
        assert_eq!(offered(store.pool()).await.unwrap(), PROFILES.to_vec());
        hide(store.pool(), SMALL_TEAM).await.unwrap();
        assert_eq!(hidden(store.pool()).await.unwrap(), vec![SMALL_TEAM]);
        assert!(!offered(store.pool()).await.unwrap().contains(&SMALL_TEAM));
        // Hiding does not change what is stored, so an installation already on it keeps it.
        set(store.pool(), SMALL_TEAM).await.unwrap();
        assert_eq!(current(store.pool()).await.unwrap().name, SMALL_TEAM);
        show(store.pool(), "Small team").await.unwrap();
        assert_eq!(offered(store.pool()).await.unwrap(), PROFILES.to_vec());
        assert!(
            hide(store.pool(), CUSTOM).await.is_err(),
            "the Custom answer is the escape and cannot be hidden"
        );
        assert!(hide(store.pool(), "everyone").await.is_err());
    }

    #[tokio::test]
    async fn a_named_profile_sets_its_toggles_and_custom_keeps_them() {
        let store = crate::Store::open_memory().await.unwrap();
        let small = set(store.pool(), "Small Team").await.unwrap();
        assert_eq!(small.name, SMALL_TEAM, "the answer is stored canonically");
        assert!(small.squads && small.board);
        assert!(!small.routines && !small.workspace && !small.lab && !small.integrations);

        let release = set(store.pool(), "release-squad").await.unwrap();
        assert_eq!(release.name, RELEASE_SQUAD);
        assert!(release.squads && release.board && release.routines);
        assert!(release.workspace && release.lab && release.integrations);

        // Custom keeps what was chosen rather than replacing it with a template.
        let mut chosen = release.clone();
        chosen.routines = false;
        let custom = set_toggles(store.pool(), &chosen).await.unwrap();
        assert_eq!(custom.name, CUSTOM, "a toggle off the template is custom");
        assert!(!custom.routines, "custom keeps the choice");
        assert!(custom.board);

        let relabelled = set(store.pool(), CUSTOM).await.unwrap();
        assert_eq!(relabelled.name, CUSTOM);
        assert!(!relabelled.routines, "re-applying custom changes no toggle");
        assert!(relabelled.squads);
    }

    #[tokio::test]
    async fn a_toggle_set_that_matches_a_template_keeps_that_profiles_name() {
        let store = crate::Store::open_memory().await.unwrap();
        let solo = current(store.pool()).await.unwrap();
        let same = set_toggles(store.pool(), &solo).await.unwrap();
        assert_eq!(
            same.name, SOLO,
            "turning everything off is exactly what solo is"
        );
    }

    #[tokio::test]
    async fn an_unknown_profile_is_refused_and_names_the_answers() {
        let store = crate::Store::open_memory().await.unwrap();
        let refused = set(store.pool(), "eight people").await.unwrap_err();
        let text = refused.message();
        assert!(text.contains("solo"), "{text}");
        assert!(text.contains("custom"), "{text}");
        assert_eq!(current(store.pool()).await.unwrap().name, SOLO);
    }

    #[tokio::test]
    async fn solo_is_one_planner_and_creates_no_second_bot() {
        let store = crate::Store::open_memory().await.unwrap();
        let applied = apply(store.pool(), SOLO).await.unwrap();
        assert!(applied.created.is_empty());
        assert_eq!(applied.present, vec![bots::DEFAULT_NAME.to_owned()]);
        let bots = bots::list(store.pool()).await.unwrap();
        assert_eq!(bots.len(), 1, "solo is the planner alone");
        assert_eq!(bots[0].role, "planner");
        assert!(applied.sentence().contains("no bot was deleted"));
    }

    #[tokio::test]
    async fn a_squad_profile_puts_its_bots_in_the_squad_and_names_one_supervisor() {
        let store = crate::Store::open_memory().await.unwrap();
        let applied = apply(store.pool(), RELEASE_SQUAD).await.unwrap();
        let squad = crate::squads::first(store.pool())
            .await
            .unwrap()
            .expect("a squad profile makes the installation's squad");
        let members = crate::membership::members(store.pool(), &squad)
            .await
            .unwrap();
        assert_eq!(
            members.len(),
            applied.created.len(),
            "every bot the profile named is in the squad"
        );
        assert!(members.iter().all(|member| !member.role.is_empty()));
        let supervisors: Vec<&crate::membership::Member> =
            members.iter().filter(|member| member.supervisor).collect();
        assert_eq!(supervisors.len(), 1, "§7.15: exactly one supervisor");
        assert_eq!(supervisors[0].name, "Supervisor");
        assert_eq!(supervisors[0].role, "coordinator");
    }

    #[tokio::test]
    async fn solo_joins_no_squad_and_a_bot_in_a_squad_is_not_moved_by_a_template() {
        let store = crate::Store::open_memory().await.unwrap();
        apply(store.pool(), SMALL_TEAM).await.unwrap();
        let squad = crate::squads::first(store.pool()).await.unwrap().unwrap();
        // A person moves Implementer to a squad of their own.
        let mine = crate::squads::add(store.pool(), "owner", "mine")
            .await
            .unwrap();
        crate::membership::join(store.pool(), &mine, "Implementer")
            .await
            .unwrap();
        // Re-applying the template does not move it back: a profile is not a lock.
        apply(store.pool(), SMALL_TEAM).await.unwrap();
        assert_eq!(
            crate::membership::squad_of(store.pool(), "Implementer")
                .await
                .unwrap()
                .as_deref(),
            Some(mine.as_str())
        );
        assert!(
            crate::membership::is_member(store.pool(), &squad, "Verifier")
                .await
                .unwrap()
        );
        // Solo names no squad's bots, so it moves nobody.
        apply(store.pool(), SOLO).await.unwrap();
        assert_eq!(
            crate::membership::squad_of(store.pool(), "Verifier")
                .await
                .unwrap()
                .as_deref(),
            Some(squad.as_str())
        );
    }

    #[tokio::test]
    async fn a_small_team_creates_a_supervised_squad_once() {
        let store = crate::Store::open_memory().await.unwrap();
        let first = apply(store.pool(), SMALL_TEAM).await.unwrap();
        assert_eq!(
            first.created,
            vec!["Coordinator", "Implementer", "Verifier"],
            "a small team has a supervisor, so its board can be dispatched"
        );
        let bots = bots::list(store.pool()).await.unwrap();
        assert_eq!(bots.len(), 3);
        let coordinator = bots::resolve(store.pool(), "Coordinator").await.unwrap();
        assert_eq!(coordinator.role, "coordinator");
        let implementer = bots::resolve(store.pool(), "Implementer").await.unwrap();
        assert_eq!(implementer.role, "worker");
        assert!(implementer.instructions.contains("implementer"));
        let verifier = bots::resolve(store.pool(), "Verifier").await.unwrap();
        assert_eq!(verifier.role, "reviewer");

        // The squad names the coordinator as its one supervisor, so the board has a dispatcher.
        let squad = crate::squads::first(store.pool()).await.unwrap().unwrap();
        let members = crate::membership::members(store.pool(), &squad)
            .await
            .unwrap();
        let supervisors: Vec<&crate::membership::Member> =
            members.iter().filter(|member| member.supervisor).collect();
        assert_eq!(supervisors.len(), 1, "§7.15: exactly one supervisor");
        assert_eq!(supervisors[0].name, "Coordinator");
        assert_eq!(supervisors[0].role, "coordinator");
        assert!(
            crate::board::first_board(store.pool(), &squad)
                .await
                .unwrap()
                .is_some(),
            "a board-on profile makes the board its surface draws"
        );

        // Applying again does not duplicate either bot.
        let second = apply(store.pool(), SMALL_TEAM).await.unwrap();
        assert!(second.created.is_empty(), "{:?}", second.created);
        assert_eq!(
            second.present,
            vec!["Coordinator", "Implementer", "Verifier"]
        );
        assert_eq!(
            bots::list(store.pool()).await.unwrap().len(),
            3,
            "re-applying duplicates nothing"
        );
    }

    #[tokio::test]
    async fn a_release_squad_creates_the_roles_seven_fifteen_lists() {
        let store = crate::Store::open_memory().await.unwrap();
        let applied = apply(store.pool(), RELEASE_SQUAD).await.unwrap();
        assert_eq!(applied.created.len(), 9);
        let bots = bots::list(store.pool()).await.unwrap();
        let roles: Vec<&str> = bots.iter().map(|bot| bot.role.as_str()).collect();
        for role in [
            "coordinator",
            "planner",
            "worker",
            "reviewer",
            "support",
            "security",
            "integrator",
        ] {
            assert!(roles.contains(&role), "no bot with role {role}");
        }
        assert_eq!(roles.iter().filter(|role| **role == "worker").count(), 2);
        assert_eq!(roles.iter().filter(|role| **role == "reviewer").count(), 2);
    }

    #[tokio::test]
    async fn changing_the_profile_keeps_the_bots_it_does_not_name() {
        let store = crate::Store::open_memory().await.unwrap();
        apply(store.pool(), RELEASE_SQUAD).await.unwrap();
        let kept = apply(store.pool(), SOLO).await.unwrap();
        assert_eq!(kept.created, Vec::<String>::new());
        // Solo adopts the installation's own assistant as its planner — the bot `default_bot`
        // returns, which is the same rule the window's left column already uses — so one bot of the
        // nine is "present" and the other eight are kept.
        assert_eq!(
            kept.present.len(),
            1,
            "solo names the installation's own assistant"
        );
        assert_eq!(
            kept.kept.len(),
            8,
            "every bot the release squad made stays: {:?}",
            kept.kept
        );
        assert!(
            !kept.kept.contains(&kept.present[0]),
            "a bot is not both present and kept"
        );
        assert_eq!(bots::list(store.pool()).await.unwrap().len(), 9);
        let said = kept.sentence();
        assert!(said.contains("left in place"), "{said}");
        assert!(said.contains("their history"), "{said}");
    }

    #[tokio::test]
    async fn a_bots_own_role_and_instructions_are_not_overwritten_by_the_profile() {
        let store = crate::Store::open_memory().await.unwrap();
        apply(store.pool(), SMALL_TEAM).await.unwrap();
        bots::set_role(store.pool(), "Implementer", "reviewer")
            .await
            .unwrap();
        bots::update(store.pool(), "Implementer", "", "mine")
            .await
            .unwrap();
        let again = apply(store.pool(), SMALL_TEAM).await.unwrap();
        assert!(again.created.is_empty());
        let bot = bots::resolve(store.pool(), "Implementer").await.unwrap();
        assert_eq!(bot.role, "reviewer", "the template does not relock a bot");
        assert_eq!(bot.instructions, "mine");
    }

    #[tokio::test]
    async fn promoting_turns_the_squad_surfaces_on_and_renames_nothing() {
        let store = crate::Store::open_memory().await.unwrap();
        apply(store.pool(), SOLO).await.unwrap();
        let before = bots::list(store.pool()).await.unwrap();
        let promoted = promote(store.pool()).await.unwrap();
        assert_eq!(promoted.name, CUSTOM, "a person changed the answer");
        assert!(promoted.squads && promoted.board);
        let after = bots::list(store.pool()).await.unwrap();
        assert_eq!(before.len(), after.len(), "no bot was created");
        assert_eq!(before[0].name, after[0].name, "no bot was renamed");
        assert_eq!(
            before[0].id, after[0].id,
            "the transcript's bot is the same row"
        );
    }

    #[tokio::test]
    async fn collapsing_refuses_while_an_open_task_is_not_the_planners() {
        let store = crate::Store::open_memory().await.unwrap();
        let squad = crate::squads::add(store.pool(), "owner", "alpha")
            .await
            .unwrap();
        let board = crate::board::create_board(store.pool(), &squad, "board")
            .await
            .unwrap();
        bots::add(store.pool(), "Planner", "", "").await.unwrap();
        bots::add(store.pool(), "Worker", "", "").await.unwrap();
        crate::membership::join(store.pool(), &squad, "Planner")
            .await
            .unwrap();
        crate::membership::join(store.pool(), &squad, "Worker")
            .await
            .unwrap();
        let task = crate::board::add_task(store.pool(), &board, "Sort the logs", "", "normal")
            .await
            .unwrap();
        crate::board::claim(store.pool(), &task, "Worker")
            .await
            .unwrap();
        let refused = collapse(store.pool(), &squad, "Planner").await.unwrap_err();
        let said = refused.message();
        assert!(
            said.contains("Sort the logs"),
            "the sentence names the task: {said}"
        );
        assert!(said.contains("Reassign or close them"), "{said}");
        assert!(said.contains("Nothing was changed"), "{said}");
        // Reassigning it to the planner is what the rule asks for.
        crate::board::assign(store.pool(), &task, "Planner", "Worker", "squad is closing")
            .await
            .unwrap();
        let collapsed = collapse(store.pool(), &squad, "Planner").await.unwrap();
        assert!(!collapsed.squads, "squads are off");
        assert_eq!(
            bots::list(store.pool()).await.unwrap().len(),
            2,
            "no bot was deleted"
        );
    }

    #[tokio::test]
    async fn a_role_is_a_label_and_an_unknown_one_is_refused() {
        let store = crate::Store::open_memory().await.unwrap();
        bots::default_bot(store.pool()).await.unwrap();
        bots::set_role(store.pool(), bots::DEFAULT_NAME, "supervisor")
            .await
            .unwrap();
        let bot = bots::resolve(store.pool(), bots::DEFAULT_NAME)
            .await
            .unwrap();
        assert_eq!(bot.role, "coordinator", "the alias is stored as the role");
        assert!(
            bots::set_role(store.pool(), bots::DEFAULT_NAME, "wizard")
                .await
                .is_err()
        );
    }
}
