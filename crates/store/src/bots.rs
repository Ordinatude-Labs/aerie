//! Bots: a persona with a model and the instructions it answers under.
//!
//! A bot is what the window's left column lists and what a conversation is held with. It is
//! deliberately three fields and a flag: a name, the model the bot asks for, and what it was told to
//! be. Everything else a persona could be — a tool set, a temperature, a budget — is a decision with
//! a schema behind it, and this row exists because the product had one assistant and nowhere to name
//! a second.
//!
//! An **empty model** is not an error and not a missing field: it means the router chooses, cheapest
//! capable first, which is what the installation's own provider is for (§7.49.239). A bot with a
//! model asks for that model, and the hub's rules still decide whether it may answer — a bot is a
//! request and not a permission, the same rule a pin follows.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row as _};

/// The name the installation's own assistant is created with.
pub const DEFAULT_NAME: &str = "Aerie";

/// The columns a [`Bot`] is built from, named once because every read has to select all of them.
///
/// They used to be spelled out in four places, and a column added to the row and forgotten in one of
/// them did not fail to compile: it panicked with `ColumnNotFound` the first time that read ran.
const COLUMNS: &str = "id, name, model, instructions, enabled, permissions, image, computer_state, \
     container_id, computer_started_at, color, workspace, network, network_hosts, role, squad_id";

/// One bot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Bot {
    /// The identifier.
    pub id: String,
    /// The name, unique across the installation.
    pub name: String,
    /// The model it asks for, or empty for the router's choice.
    pub model: String,
    /// What it was told to be.
    pub instructions: String,
    /// False once it is turned off. A disabled bot keeps its row and its conversations.
    pub enabled: bool,
    /// The container image this bot's computer runs, or empty for the agent's default.
    pub image: String,
    /// `asleep`, `starting`, `awake`, or `stopped` (ADR 0045).
    pub computer: String,
    /// The container's identifier while it is awake, so a stop can remove the right one.
    pub container_id: String,
    /// When the computer woke, in Unix seconds.
    pub started_at: Option<i64>,
    /// The body of this bot's icon, `#rrggbb`, or empty for the installation's default.
    pub color: String,
    /// The directory it works in, **inside the installation's workspace root**: empty for the
    /// default, which is named after the bot.
    ///
    /// It is a name and not a path because the root is the boundary: a bot may write to the
    /// directory it was given and nowhere else, and a stored absolute path would turn "one directory"
    /// into "anywhere the hub's user can write".
    pub workspace: String,
    /// What its container may reach: `off`, `allowlist`, or `on`.
    pub network: String,
    /// The hosts an `allowlist` bot may reach, comma separated.
    pub network_hosts: String,
    /// How it answers the privilege card: `ask` or `full` (ADR 0044, amended).
    ///
    /// It is a **preference**, not a grant: a bot in `full` still cannot do what the gate refuses, and
    /// turning it off leaves no permission behind.
    pub permissions: String,
    /// One of [`ROLES`], or empty for a bot made without one (§7.15).
    ///
    /// A role is a **label**, not a grant: nothing about the gate, the risk classes, or the
    /// container reads it. ADR 0028's sentence — a role never grants a capability — is what keeps
    /// it that way, and ADR 0047 keeps the sentence.
    pub role: String,
    /// The squad it is in, or empty for a bot in no squad (§7.15's solo case).
    ///
    /// Membership decides **who may be assigned the squad's work** and nothing else: it is never
    /// read when a tool is deciding what it may do, and a role still grants no capability. A bot in
    /// one squad is the model §7.15 writes — one role, *its* squad — so this is one column and not
    /// a table of memberships.
    pub squad: String,
}

/// Every role §7.15 names.
pub const ROLES: [&str; 7] = [
    "coordinator",
    "planner",
    "worker",
    "reviewer",
    "support",
    "security",
    "integrator",
];

/// Returns the canonical role for a name or its §7.15 alias, or an error listing the roles.
///
/// The aliases are the software-domain words the plan gives each role — supervisor, analyst,
/// implementer, verifier, connector — because those are the words a person picked from the wizard.
/// They are stored as the role, so a job and a report do not have to know two vocabularies.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the name is neither a role nor an alias.
pub fn parse_role(name: &str) -> Result<&'static str> {
    let normalised = name.trim().to_ascii_lowercase();
    let role = match normalised.as_str() {
        "coordinator" | "supervisor" => "coordinator",
        "planner" | "analyst" => "planner",
        "worker" | "implementer" => "worker",
        "reviewer" | "verifier" => "reviewer",
        "support" => "support",
        "security" => "security",
        "integrator" | "connector" => "integrator",
        _ => {
            return Err(AerieError::Invalid(format!(
                "{:?} is not a bot role; the roles are {}",
                name.trim(),
                ROLES.join(", ")
            )));
        }
    };
    Ok(role)
}

/// Checks and canonicalises a custom role name (?7.15).
///
/// A custom role is a label, never a grant: this only fixes its spelling and keeps it clear of the
/// built-in roles and their aliases. Custom names are lower-case words of letters, digits, `-` and
/// `_`, at most 64 characters.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty, too long, or malformed name, and for a name that
/// is a built-in role or alias.
pub fn validate_custom_role(name: &str) -> Result<String> {
    let lower = name.trim().to_lowercase();
    if lower.is_empty() {
        return Err(AerieError::Invalid("a custom role needs a name".to_owned()));
    }
    if lower.chars().count() > 64 {
        return Err(AerieError::Invalid(
            "a custom role name is at most 64 characters".to_owned(),
        ));
    }
    if !lower
        .chars()
        .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
    {
        return Err(AerieError::Invalid(format!(
            "{:?} is not a custom role name; use letters, digits, - and _",
            name.trim()
        )));
    }
    if parse_role(&lower).is_ok() {
        return Err(AerieError::Invalid(format!(
            "{:?} is already a built-in role or alias; choose another name",
            name.trim()
        )));
    }
    Ok(lower)
}

/// Adds a custom role name, or refuses one that is already there.
///
/// The role carries no capability: nothing about the gate, the risk classes, or the container reads
/// it. ADR 0028's sentence ? a role never grants a capability ? is unchanged.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a name [`validate_custom_role`] refuses or one that is
/// already defined.
pub async fn add_custom_role(pool: &AnyPool, name: &str) -> Result<String> {
    let role = validate_custom_role(name)?;
    let inserted = sqlx::query(
        "INSERT INTO custom_roles (name, created_at) VALUES ($1, $2) \
         ON CONFLICT (name) DO NOTHING",
    )
    .bind(&role)
    .bind(now_unix())
    .execute(pool)
    .await?
    .rows_affected();
    if inserted == 0 {
        return Err(AerieError::Invalid(format!(
            "{role:?} is already a role; choose another name"
        )));
    }
    Ok(role)
}

/// Every custom role name, ordered by name.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn custom_roles(pool: &AnyPool) -> Result<Vec<String>> {
    let roles = sqlx::query_scalar("SELECT name FROM custom_roles ORDER BY name")
        .fetch_all(pool)
        .await?;
    Ok(roles)
}

/// Every role a bot may carry: the built-ins in fixed order, then the custom names.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the custom roles cannot be read.
pub async fn all_roles(pool: &AnyPool) -> Result<Vec<String>> {
    let mut roles: Vec<String> = ROLES.iter().map(|role| (*role).to_owned()).collect();
    roles.extend(custom_roles(pool).await?);
    Ok(roles)
}

/// Resolves a role name or alias to its stored spelling, built-in or custom.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] naming the role when the name is neither a built-in role nor an
/// alias nor a defined custom role.
pub async fn resolve_role(pool: &AnyPool, name: &str) -> Result<String> {
    if let Ok(role) = parse_role(name) {
        return Ok(role.to_owned());
    }
    if let Ok(role) = validate_custom_role(name) {
        let found: Option<String> =
            sqlx::query_scalar("SELECT name FROM custom_roles WHERE name = $1")
                .bind(&role)
                .fetch_optional(pool)
                .await?;
        if let Some(found) = found {
            return Ok(found);
        }
    }
    let mut roles: Vec<String> = ROLES.iter().map(|role| (*role).to_owned()).collect();
    roles.extend(custom_roles(pool).await?);
    Err(AerieError::Invalid(format!(
        "{:?} is not a bot role; the roles are {}",
        name.trim(),
        roles.join(", ")
    )))
}

/// Checks the parts of a bot that do not need the database.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty name and a name holding a character a person cannot
/// type back. The rule is the same one provider names follow, because both are words a reference
/// can carry.
pub fn validate(name: &str, model: &str) -> Result<()> {
    let name = name.trim();
    if name.is_empty() {
        return Err(AerieError::Invalid("a bot needs a name".to_owned()));
    }
    if name.chars().count() > 64 {
        return Err(AerieError::Invalid(
            "a bot name is at most 64 characters".to_owned(),
        ));
    }
    if name.chars().any(char::is_control) {
        return Err(AerieError::Invalid(
            "a bot name holds a control character".to_owned(),
        ));
    }
    if model.chars().any(char::is_control) {
        return Err(AerieError::Invalid(
            "a model name holds a control character".to_owned(),
        ));
    }
    Ok(())
}

/// Adds one bot, and returns its identifier.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a name the store will not take, including a name another bot
/// already has, and [`AerieError::Storage`] when the row cannot be written.
pub async fn add(pool: &AnyPool, name: &str, model: &str, instructions: &str) -> Result<String> {
    validate(name, model)?;
    let name = name.trim();
    let existing: Option<String> = sqlx::query_scalar("SELECT id FROM bots WHERE name = $1")
        .bind(name)
        .fetch_optional(pool)
        .await?;
    if existing.is_some() {
        return Err(AerieError::Invalid(format!(
            "a bot named {name:?} already exists"
        )));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let now = now_unix();
    sqlx::query(
        "INSERT INTO bots (id, name, model, instructions, enabled, created_at, updated_at) \
         VALUES ($1, $2, $3, $4, 1, $5, $5)",
    )
    .bind(&id)
    .bind(name)
    .bind(model.trim())
    .bind(instructions)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(id)
}

/// Returns every bot, in name order.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn list(pool: &AnyPool) -> Result<Vec<Bot>> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM bots ORDER BY name, id"
    )))
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(row_to_bot).collect())
}

/// Returns one bot by name or identifier.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no such bot exists.
pub async fn resolve(pool: &AnyPool, name_or_id: &str) -> Result<Bot> {
    let name_or_id = name_or_id.trim();
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM bots WHERE name = $1 OR id = $1"
    )))
    .bind(name_or_id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AerieError::NotFound(format!("no bot called {name_or_id:?}")))?;
    Ok(row_to_bot(&row))
}

/// Changes a bot's model and instructions. The name is what a conversation names it by, so it is
/// not changed here; a rename is [`rename`].
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no such bot exists.
pub async fn update(pool: &AnyPool, name: &str, model: &str, instructions: &str) -> Result<()> {
    validate(name, model)?;
    let changed = sqlx::query(
        "UPDATE bots SET model = $2, instructions = $3, updated_at = $4 WHERE name = $1",
    )
    .bind(name.trim())
    .bind(model.trim())
    .bind(instructions)
    .bind(now_unix())
    .execute(pool)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(AerieError::NotFound(format!(
            "no bot called {:?}",
            name.trim()
        )));
    }
    Ok(())
}

/// Renames one bot.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the new name is one the store will not take, and
/// [`AerieError::NotFound`] when no such bot exists.
pub async fn rename(pool: &AnyPool, from: &str, to: &str) -> Result<()> {
    validate(to, "")?;
    let changed =
        sqlx::query("UPDATE bots SET name = $2, updated_at = $3 WHERE name = $1 OR id = $1")
            .bind(from.trim())
            .bind(to.trim())
            .bind(now_unix())
            .execute(pool)
            .await?
            .rows_affected();
    if changed == 0 {
        return Err(AerieError::NotFound(format!(
            "no bot called {:?}",
            from.trim()
        )));
    }
    Ok(())
}

/// Turns a bot on or off.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no such bot exists.
impl Bot {
    /// True when this bot answers its own privilege requests.
    #[must_use]
    pub fn is_full(&self) -> bool {
        self.permissions == FULL
    }
}

/// The preference that answers every privilege request for this bot.
pub const FULL: &str = "full";

/// The preference that asks.
pub const ASK: &str = "ask";

/// Reads a permissions preference, or `None` when the text is not one.
#[must_use]
pub fn parse_permissions(text: &str) -> Option<&'static str> {
    match text.trim() {
        "ask" | "normal" => Some(ASK),
        "full" | "full-permissions" | "allow-all" => Some(FULL),
        _ => None,
    }
}

/// Stores how one bot answers its privilege requests.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a mode that is not one of the two, and [`AerieError::NotFound`]
/// when no such bot exists.
pub async fn set_permissions(pool: &AnyPool, name: &str, mode: &str) -> Result<()> {
    let Some(mode) = parse_permissions(mode) else {
        return Err(AerieError::Invalid(format!(
            "{mode:?} is not a permissions preference; use ask or full"
        )));
    };
    let changed =
        sqlx::query("UPDATE bots SET permissions = $2, updated_at = $3 WHERE name = $1 OR id = $1")
            .bind(name.trim())
            .bind(mode)
            .bind(now_unix())
            .execute(pool)
            .await?
            .rows_affected();
    if changed == 0 {
        return Err(AerieError::NotFound(format!(
            "no bot called {:?}",
            name.trim()
        )));
    }
    Ok(())
}

impl Bot {
    /// True when a tool call can exec into its computer.
    #[must_use]
    pub fn is_awake(&self) -> bool {
        self.computer == AWAKE
    }
}

/// Changes one bot's role.
///
/// The role is stored as the role and not as the alias: a supervisor is a coordinator, and one
/// spelling is what lets a report and a job name the same thing. An empty role clears it.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a name that is not a role, and [`AerieError::NotFound`] when
/// no such bot exists.
pub async fn set_role(pool: &AnyPool, name: &str, role: &str) -> Result<()> {
    let role = if role.trim().is_empty() {
        String::new()
    } else {
        resolve_role(pool, role).await?
    };
    let changed =
        sqlx::query("UPDATE bots SET role = $2, updated_at = $3 WHERE name = $1 OR id = $1")
            .bind(name.trim())
            .bind(role)
            .bind(now_unix())
            .execute(pool)
            .await?
            .rows_affected();
    if changed == 0 {
        return Err(AerieError::NotFound(format!(
            "no bot called {:?}",
            name.trim()
        )));
    }
    Ok(())
}

/// The computer is running, and a tool call can exec into it.
pub const AWAKE: &str = "awake";

/// The computer is not running.
pub const ASLEEP: &str = "asleep";

/// A start has been asked for and has not answered yet.
pub const STARTING: &str = "starting";

/// It was stopped rather than never started.
pub const STOPPED: &str = "stopped";

/// Reads a computer state, or `None` when the text is not one.
#[must_use]
pub fn parse_computer(text: &str) -> Option<&'static str> {
    match text.trim() {
        "asleep" => Some(ASLEEP),
        "starting" => Some(STARTING),
        "awake" => Some(AWAKE),
        "stopped" => Some(STOPPED),
        _ => None,
    }
}

/// Stores the image one bot's computer runs.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no such bot exists.
pub async fn set_image(pool: &AnyPool, name: &str, image: &str) -> Result<()> {
    let changed =
        sqlx::query("UPDATE bots SET image = $2, updated_at = $3 WHERE name = $1 OR id = $1")
            .bind(name.trim())
            .bind(image.trim())
            .bind(now_unix())
            .execute(pool)
            .await?
            .rows_affected();
    if changed == 0 {
        return Err(AerieError::NotFound(format!(
            "no bot called {:?}",
            name.trim()
        )));
    }
    Ok(())
}

/// Stores the state of one bot's computer.
///
/// `container_id` and `started_at` are written with `awake` and cleared with sleeps: a stale
/// identifier would make a stop remove a container that no longer exists, and a stale start time would
/// say a computer had been awake since a run that ended.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a state that is not one of the four, and
/// [`AerieError::NotFound`] when no such bot exists.
pub async fn set_computer(
    pool: &AnyPool,
    name: &str,
    state: &str,
    container_id: &str,
) -> Result<()> {
    let Some(state) = parse_computer(state) else {
        return Err(AerieError::Invalid(format!(
            "{state:?} is not a computer state; use asleep, starting, awake, or stopped"
        )));
    };
    let now = now_unix();
    let started = (state == AWAKE).then_some(now);
    let changed = sqlx::query(
        "UPDATE bots SET computer_state = $2, container_id = $3, computer_started_at = $4, \
         updated_at = $5 WHERE name = $1 OR id = $1",
    )
    .bind(name.trim())
    .bind(state)
    .bind(if state == AWAKE {
        container_id.trim()
    } else {
        ""
    })
    .bind(started)
    .bind(now)
    .execute(pool)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(AerieError::NotFound(format!(
            "no bot called {:?}",
            name.trim()
        )));
    }
    Ok(())
}

/// The network policies a bot may have.
pub const NETWORK_MODES: [&str; 3] = ["off", "allowlist", "on"];

/// Checks a network policy and the hosts that go with it.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] naming the reason, in the words the window shows.
pub fn validate_network(network: &str, hosts: &str) -> Result<()> {
    let network = network.trim();
    if !NETWORK_MODES.contains(&network) {
        return Err(AerieError::Invalid(format!(
            "{network:?} is not a network policy; use off, allowlist, or on"
        )));
    }
    if network != "allowlist" {
        return Ok(());
    }
    let hosts = hosts.trim();
    if hosts.is_empty() {
        return Err(AerieError::Invalid(
            "an allowlist with no hosts reaches nothing; name at least one host, or choose off"
                .to_owned(),
        ));
    }
    for host in hosts.split(',') {
        let host = host.trim();
        if host.is_empty() {
            return Err(AerieError::Invalid(
                "an allowlist holds a host and nothing empty between the commas".to_owned(),
            ));
        }
        if host.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(AerieError::Invalid(format!(
                "{host:?} is not a host name: an allowlist is hosts, comma separated, with no spaces"
            )));
        }
        if host.contains('/') {
            return Err(AerieError::Invalid(format!(
                "{host:?} has a path in it; an allowlist names hosts, and a host is a name"
            )));
        }
    }
    Ok(())
}

/// Sets one bot's network policy and the hosts an allowlist names.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a policy that is not one of the three or an allowlist with no
/// hosts, and [`AerieError::NotFound`] when no such bot exists.
pub async fn set_network(pool: &AnyPool, name: &str, network: &str, hosts: &str) -> Result<()> {
    validate_network(network, hosts)?;
    let changed = sqlx::query(
        "UPDATE bots SET network = $2, network_hosts = $3, updated_at = $4 \
         WHERE name = $1 OR id = $1",
    )
    .bind(name.trim())
    .bind(network.trim())
    // The hosts are stored trimmed and joined without spaces, so two spellings of one list are one
    // list and the agent is handed something it can split.
    .bind(
        hosts
            .split(',')
            .map(str::trim)
            .filter(|host| !host.is_empty())
            .collect::<Vec<_>>()
            .join(","),
    )
    .bind(now_unix())
    .execute(pool)
    .await?
    .rows_affected();
    if changed == 0 {
        return Err(AerieError::NotFound(format!(
            "no bot called {:?}",
            name.trim()
        )));
    }
    Ok(())
}

/// Returns the policy name a job is dispatched with.
///
/// The agent's word for "no network" is `none`, and the window's is `off`: one is what a machine is
/// told and the other is what a person chose, and this is the one place they meet.
#[must_use]
pub fn network_policy(bot: &Bot) -> &'static str {
    match bot.network.trim() {
        "allowlist" => "allowlist",
        // `on` is the machine's own egress, which is `egress` on the wire. It is not `hub`: "the hub
        // and nothing else" is a rule a container cannot be given.
        "on" => "egress",
        _ => "none",
    }
}

/// Checks a workspace is a name a bot may be given: relative, inside the root, and not a way out.
///
/// This is the whole of a bot's reach, so it is checked rather than trusted. `.`, `..`, an absolute
/// path, a drive letter, a backslash and a control character are all refused, because every one of
/// them is a way to name something outside the root (`..`), or a second spelling of the same
/// directory that the root check would then have to know about (`.`, a backslash on a host that
/// treats it as a separator).
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] naming the reason, in the words the window shows.
pub fn validate_workspace(workspace: &str) -> Result<()> {
    let workspace = workspace.trim();
    if workspace.is_empty() {
        return Ok(());
    }
    if workspace.chars().count() > 128 {
        return Err(AerieError::Invalid(
            "a workspace name is at most 128 characters".to_owned(),
        ));
    }
    if workspace.starts_with('/') || workspace.starts_with('\\') {
        return Err(AerieError::Invalid(
            "a workspace is named inside the installation's workspace directory, not by an absolute \
             path"
                .to_owned(),
        ));
    }
    if workspace.contains('\\') {
        return Err(AerieError::Invalid(
            "a workspace uses / between directories".to_owned(),
        ));
    }
    if workspace.contains(':') {
        return Err(AerieError::Invalid(
            "a workspace name holds no colon".to_owned(),
        ));
    }
    if workspace.chars().any(char::is_control) {
        return Err(AerieError::Invalid(
            "a workspace name holds a control character".to_owned(),
        ));
    }
    for part in workspace.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(AerieError::Invalid(format!(
                "{workspace:?} is not a workspace: each part has to be a name, and `.` and `..` are \
                 the way out of the installation's directory"
            )));
        }
    }
    Ok(())
}

/// Sets the directory one bot works in. Empty means the default, named after the bot.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a name that leaves the installation's workspace root, and
/// [`AerieError::NotFound`] when no such bot exists.
pub async fn set_workspace(pool: &AnyPool, name: &str, workspace: &str) -> Result<()> {
    validate_workspace(workspace)?;
    let changed =
        sqlx::query("UPDATE bots SET workspace = $2, updated_at = $3 WHERE name = $1 OR id = $1")
            .bind(name.trim())
            .bind(workspace.trim())
            .bind(now_unix())
            .execute(pool)
            .await?
            .rows_affected();
    if changed == 0 {
        return Err(AerieError::NotFound(format!(
            "no bot called {:?}",
            name.trim()
        )));
    }
    Ok(())
}

/// Returns the directory a bot works in, below the installation's workspace root.
///
/// `root` is the installation's directory; the answer is always inside it. A bot with no name of its
/// own gets one derived from its own name, so a fresh bot has somewhere to work without anybody
/// choosing anything, and two bots never share a directory by accident.
#[must_use]
pub fn workspace_path(root: &std::path::Path, bot: &Bot) -> std::path::PathBuf {
    let stored = bot.workspace.trim();
    if !stored.is_empty() {
        return root.join(stored);
    }
    root.join(slug(&bot.name))
}

/// Turns a bot's name into a directory name: lower case, and anything that is not a letter, a digit,
/// `-` or `_` becomes `-`.
///
/// Two names can collide this way, which is why the default is a starting point and not a promise:
/// a person who wants two bots in one directory can say so, and the store does not pretend to have
/// guessed which one they meant.
#[must_use]
pub fn slug(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for character in name.chars() {
        if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
            out.push(character.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-').to_owned();
    if trimmed.is_empty() {
        "bot".to_owned()
    } else {
        trimmed
    }
}

/// Checks a colour is one the window can draw: `#rrggbb`, or empty for the default.
///
/// The narrowness is the point. A colour is used as a cache key and written into an SVG, so a free
/// string would be a string a person could put a `"` or a `<` in and a document that does not parse.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] naming the shape a colour has to have.
pub fn validate_color(color: &str) -> Result<()> {
    let color = color.trim();
    if color.is_empty() {
        return Ok(());
    }
    let hex = color.strip_prefix('#').unwrap_or_default();
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(AerieError::Invalid(format!(
            "{color:?} is not a colour; use #rrggbb, or nothing for the default"
        )));
    }
    Ok(())
}

/// Sets the body colour of one bot's icon. An empty colour means the installation's default.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a colour that is not `#rrggbb`, and [`AerieError::NotFound`]
/// when no such bot exists.
pub async fn set_color(pool: &AnyPool, name: &str, color: &str) -> Result<()> {
    validate_color(color)?;
    // Stored lower case: the window caches icons by this string, so `#3B6EA5` and `#3b6ea5` have to
    // be one colour and not two.
    let color = color.trim().to_lowercase();
    let changed =
        sqlx::query("UPDATE bots SET color = $2, updated_at = $3 WHERE name = $1 OR id = $1")
            .bind(name.trim())
            .bind(&color)
            .bind(now_unix())
            .execute(pool)
            .await?
            .rows_affected();
    if changed == 0 {
        return Err(AerieError::NotFound(format!(
            "no bot called {:?}",
            name.trim()
        )));
    }
    Ok(())
}

/// Every bot whose computer is awake, for the reconciliation a hub does when it starts.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn awake_computers(pool: &AnyPool) -> Result<Vec<Bot>> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM bots WHERE computer_state = 'awake' ORDER BY name"
    )))
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(row_to_bot).collect())
}

/// Every bot whose computer is between a start and its answer.
///
/// A row in this state at hub startup is one whose start was asked for by a hub that stopped before
/// the machine answered. Nothing will ever answer it, so reconciliation moves it to `asleep`: the row
/// must not claim a start that has no end.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn starting_computers(pool: &AnyPool) -> Result<Vec<Bot>> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM bots WHERE computer_state = 'starting' ORDER BY name"
    )))
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(row_to_bot).collect())
}

/// Moves an unanswered `starting` row to `asleep`, and returns whether it changed.
///
/// The condition is the state, not the name: reconciliation can run while a person presses Start, and
/// a write that is not conditional would clobber the answer that arrived in between.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be written.
pub async fn sleep_unanswered_start(pool: &AnyPool, name: &str) -> Result<bool> {
    let changed = sqlx::query(
        "UPDATE bots SET computer_state = $2, container_id = '', computer_started_at = NULL, \
         updated_at = $3 WHERE name = $1 AND computer_state = 'starting'",
    )
    .bind(name.trim())
    .bind(ASLEEP)
    .bind(now_unix())
    .execute(pool)
    .await?
    .rows_affected();
    Ok(changed > 0)
}

/// Moves an `awake` row whose container is gone to `stopped`, and returns whether it changed.
///
/// The container identifier is part of the condition: a row that was stopped and started again
/// between the check and this write has a different container, and reconciliation must not stop the
/// new one on a stale answer.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be written.
pub async fn stop_missing_computer(pool: &AnyPool, name: &str, container_id: &str) -> Result<bool> {
    let changed = sqlx::query(
        "UPDATE bots SET computer_state = $3, container_id = '', computer_started_at = NULL, \
         updated_at = $4 WHERE name = $1 AND computer_state = 'awake' AND container_id = $2",
    )
    .bind(name.trim())
    .bind(container_id.trim())
    .bind(STOPPED)
    .bind(now_unix())
    .execute(pool)
    .await?
    .rows_affected();
    Ok(changed > 0)
}

/// Every bot whose preference answers its own requests, for the footer and the composer.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn full_permissions(pool: &AnyPool) -> Result<Vec<String>> {
    let rows: Vec<String> =
        sqlx::query_scalar("SELECT name FROM bots WHERE permissions = 'full' ORDER BY name")
            .fetch_all(pool)
            .await?;
    Ok(rows)
}

/// Turns one bot on or off. A disabled bot keeps its row and its conversations.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no such bot exists.
pub async fn set_enabled(pool: &AnyPool, name: &str, enabled: bool) -> Result<()> {
    let changed =
        sqlx::query("UPDATE bots SET enabled = $2, updated_at = $3 WHERE name = $1 OR id = $1")
            .bind(name.trim())
            .bind(i64::from(u8::from(enabled)))
            .bind(now_unix())
            .execute(pool)
            .await?
            .rows_affected();
    if changed == 0 {
        return Err(AerieError::NotFound(format!(
            "no bot called {:?}",
            name.trim()
        )));
    }
    Ok(())
}

/// Returns the installation's own bot, creating it when the installation has none.
///
/// The window has to open with something in its left column on a fresh install, and a person who has
/// just finished the first run has not been asked to name a persona. So the default is created here
/// rather than at setup: a hub that never opens a window never has one, and a hub whose bots were all
/// deleted gets this one back instead of an empty screen with no way forward.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read or written.
pub async fn default_bot(pool: &AnyPool) -> Result<Bot> {
    let existing = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM bots ORDER BY created_at, id LIMIT 1"
    )))
    .fetch_optional(pool)
    .await?;
    if let Some(row) = existing {
        return Ok(row_to_bot(&row));
    }
    // No bot at all. The installation's assistant is created with the default name, and an empty
    // model, which means the router decides.
    add(pool, DEFAULT_NAME, "", "").await?;
    resolve(pool, DEFAULT_NAME).await
}

fn row_to_bot(row: &sqlx::any::AnyRow) -> Bot {
    Bot {
        id: row.get::<String, _>("id"),
        name: row.get::<String, _>("name"),
        model: row.get::<String, _>("model"),
        instructions: row.get::<String, _>("instructions"),
        enabled: row.get::<i64, _>("enabled") != 0,
        permissions: row.get::<String, _>("permissions"),
        image: row.get::<String, _>("image"),
        computer: row.get::<String, _>("computer_state"),
        container_id: row.get::<String, _>("container_id"),
        started_at: row.get::<Option<i64>, _>("computer_started_at"),
        color: row.get::<String, _>("color"),
        workspace: row.get::<String, _>("workspace"),
        network: row.get::<String, _>("network"),
        network_hosts: row.get::<String, _>("network_hosts"),
        role: row.get::<String, _>("role"),
        squad: row.get::<String, _>("squad_id"),
    }
}

#[cfg(test)]
mod network_tests {
    use super::*;

    #[tokio::test]
    async fn a_bot_reaches_nothing_until_somebody_says_otherwise() {
        // ADR 0045: the container is the boundary, and a boundary with no network is a boundary with
        // one useful direction. A fresh bot reaches nothing, and every other answer is one a person
        // gave.
        let store = crate::Store::open_memory().await.unwrap();
        let bot = default_bot(store.pool()).await.unwrap();
        assert_eq!(bot.network, "off");
        assert_eq!(network_policy(&bot), "none", "the agent's word for off");

        set_network(
            store.pool(),
            &bot.name,
            "allowlist",
            " crates.io , index.crates.io ",
        )
        .await
        .unwrap();
        let listed = resolve(store.pool(), &bot.name).await.unwrap();
        assert_eq!(listed.network, "allowlist");
        assert_eq!(
            listed.network_hosts, "crates.io,index.crates.io",
            "one spelling of one list, so the agent can split it"
        );
        assert_eq!(network_policy(&listed), "allowlist");
        assert_eq!(list(store.pool()).await.unwrap()[0].network, "allowlist");

        set_network(store.pool(), &bot.name, "on", "")
            .await
            .unwrap();
        assert_eq!(
            network_policy(&resolve(store.pool(), &bot.name).await.unwrap()),
            "egress",
            "`on` is the machine's own egress, which a container can have; `hub` is a rule it cannot"
        );

        // Every refusal names the reason.
        for (mode, hosts) in [
            ("sometimes", ""),
            ("allowlist", ""),
            ("allowlist", ","),
            ("allowlist", "crates .io"),
            ("allowlist", "crates.io/path"),
        ] {
            assert!(
                set_network(store.pool(), &bot.name, mode, hosts)
                    .await
                    .is_err(),
                "{mode:?} with {hosts:?} is not a policy"
            );
        }
        // A refusal leaves the row as it was.
        assert_eq!(
            resolve(store.pool(), &bot.name).await.unwrap().network,
            "on"
        );
        store.close().await;
    }
}

#[cfg(test)]
mod workspace_tests {
    use super::*;

    #[tokio::test]
    async fn a_bot_works_in_one_directory_inside_the_installations() {
        // ADR 0045: the container is disposable and the directory is the work. The directory is
        // named inside the installation's root, so the root is the whole of a bot's reach — which is
        // why every way out of it is refused here rather than trusted to a later check.
        let store = crate::Store::open_memory().await.unwrap();
        let bot = default_bot(store.pool()).await.unwrap();
        let root = std::path::Path::new("/data/workspaces");
        assert_eq!(
            workspace_path(root, &bot),
            root.join("aerie"),
            "a bot with no name of its own gets one from its own name"
        );

        set_workspace(store.pool(), &bot.name, "clients/acme")
            .await
            .unwrap();
        let named = resolve(store.pool(), &bot.name).await.unwrap();
        assert_eq!(named.workspace, "clients/acme");
        assert_eq!(workspace_path(root, &named), root.join("clients/acme"));
        assert_eq!(
            list(store.pool()).await.unwrap()[0].workspace,
            "clients/acme"
        );

        for refused in [
            "/etc",          // an absolute path
            "..",            // the way up and out
            "clients/../..", // the same, spelled longer
            "./acme",        // a second spelling of a name
            "clients//acme", // an empty part
            "c:\\work",      // a drive and a separator from another operating system
            "clients\\acme", // a separator the root check would have to know about
            "a\u{7}b",       // a control character, which a terminal would act on
        ] {
            assert!(
                set_workspace(store.pool(), &bot.name, refused)
                    .await
                    .is_err(),
                "{refused:?} leaves the installation's directory"
            );
        }
        // A refusal leaves the row as it was.
        assert_eq!(
            resolve(store.pool(), &bot.name).await.unwrap().workspace,
            "clients/acme"
        );

        set_workspace(store.pool(), &bot.name, "").await.unwrap();
        assert!(
            resolve(store.pool(), &bot.name)
                .await
                .unwrap()
                .workspace
                .is_empty()
        );
        store.close().await;
    }

    #[test]
    fn a_name_becomes_a_directory_that_a_second_bot_could_share() {
        // The default is a starting point, not a promise: two names can slug to one directory, and
        // saying so is better than pretending to have guessed which one a person meant.
        assert_eq!(slug("Aerie"), "aerie");
        assert_eq!(slug("Code Reviewer"), "code-reviewer");
        assert_eq!(slug("  ...  "), "bot");
        assert_eq!(slug("Ünïcode"), "n-code");
    }
}

#[cfg(test)]
mod appearance_tests {
    use super::*;

    #[tokio::test]
    async fn a_bot_has_the_default_colour_until_it_is_given_one() {
        // The left column draws one icon per bot, and the colour is what tells them apart. It is
        // stored lower case because the window caches icons by that string, and it is refused when
        // it is not `#rrggbb` because it is written into a document.
        let store = crate::Store::open_memory().await.unwrap();
        let bot = default_bot(store.pool()).await.unwrap();
        assert!(bot.color.is_empty(), "empty is the installation's blue");

        set_color(store.pool(), &bot.name, "#3B6EA5").await.unwrap();
        let coloured = resolve(store.pool(), &bot.name).await.unwrap();
        assert_eq!(coloured.color, "#3b6ea5");

        // The whole list carries it too, which is the read the window uses.
        assert_eq!(list(store.pool()).await.unwrap()[0].color, "#3b6ea5");

        for refused in ["blue", "#fff", "#gggggg", "#1234567", "#", "12ab34"] {
            assert!(
                set_color(store.pool(), &bot.name, refused).await.is_err(),
                "{refused:?} is not a colour"
            );
        }

        set_color(store.pool(), &bot.name, "").await.unwrap();
        assert!(
            resolve(store.pool(), &bot.name)
                .await
                .unwrap()
                .color
                .is_empty()
        );
        store.close().await;
    }
}

#[cfg(test)]
mod computer_tests {
    use super::*;

    #[tokio::test]
    async fn a_computer_is_asleep_until_it_is_spooled_up_and_stops_cleanly() {
        // ADR 0045: the window shows which state the bot's computer is in, because "asleep" is the
        // answer to half of "why did nothing happen".
        let store = crate::Store::open_memory().await.unwrap();
        let bot = default_bot(store.pool()).await.unwrap();
        assert_eq!(bot.computer, ASLEEP);
        assert!(!bot.is_awake());
        assert!(
            bot.image.is_empty(),
            "the agent's default image until one is chosen"
        );

        set_image(store.pool(), &bot.name, "ghcr.io/example/dev:1")
            .await
            .unwrap();
        set_computer(store.pool(), &bot.name, STARTING, "")
            .await
            .unwrap();
        set_computer(store.pool(), &bot.name, AWAKE, "ctr-1")
            .await
            .unwrap();
        let awake = resolve(store.pool(), &bot.name).await.unwrap();
        assert!(awake.is_awake());
        assert_eq!(awake.container_id, "ctr-1");
        assert_eq!(awake.image, "ghcr.io/example/dev:1");

        // The window reads the whole list, so every column the row needs has to be in that SELECT.
        let listed = list(store.pool()).await.unwrap();
        assert_eq!(listed[0].computer, AWAKE);
        assert!(
            awake.started_at.is_some(),
            "an awake computer has a start time"
        );
        assert_eq!(awake_computers(store.pool()).await.unwrap().len(), 1);

        // Stopping clears the identifier and the start time: a stale one would make the next stop
        // remove a container that is already gone, and would say it had been awake since a run that
        // ended.
        set_computer(store.pool(), &bot.name, STOPPED, "")
            .await
            .unwrap();
        let stopped = resolve(store.pool(), &bot.name).await.unwrap();
        assert!(!stopped.is_awake());
        assert_eq!(stopped.container_id, "");
        assert!(stopped.started_at.is_none());
        assert!(awake_computers(store.pool()).await.unwrap().is_empty());

        assert!(
            set_computer(store.pool(), &bot.name, "dreaming", "")
                .await
                .is_err(),
            "four states, no more"
        );
        assert!(
            set_computer(store.pool(), "ghost", AWAKE, "ctr-2")
                .await
                .is_err(),
            "a computer names a bot that exists"
        );
        store.close().await;
    }
}

#[cfg(test)]
mod permissions_tests {
    use super::*;

    #[tokio::test]
    async fn a_bot_asks_until_somebody_says_otherwise_and_the_answer_is_kept() {
        // ADR 0044 as amended by the owner: the mode is a saved preference, changeable in the chat
        // and always shown — and it is not a grant.
        let store = crate::Store::open_memory().await.unwrap();
        let bot = default_bot(store.pool()).await.unwrap();
        assert_eq!(bot.permissions, ASK, "a new bot asks");
        assert!(!bot.is_full());

        set_permissions(store.pool(), &bot.name, "full")
            .await
            .unwrap();
        let stored = resolve(store.pool(), &bot.name).await.unwrap();
        assert!(stored.is_full());
        assert_eq!(
            full_permissions(store.pool()).await.unwrap(),
            vec![stored.name.clone()]
        );

        set_permissions(store.pool(), &bot.name, "allow-all")
            .await
            .unwrap();
        assert!(resolve(store.pool(), &bot.name).await.unwrap().is_full());

        set_permissions(store.pool(), &bot.name, "ask")
            .await
            .unwrap();
        assert!(!resolve(store.pool(), &bot.name).await.unwrap().is_full());
        assert!(full_permissions(store.pool()).await.unwrap().is_empty());

        assert!(
            set_permissions(store.pool(), &bot.name, "sometimes")
                .await
                .is_err(),
            "two modes, no more"
        );
        assert!(
            set_permissions(store.pool(), "ghost", "full")
                .await
                .is_err(),
            "a mode names a bot that exists"
        );
        store.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store() -> crate::Store {
        crate::Store::open_memory().await.unwrap()
    }

    #[tokio::test]
    async fn a_bot_is_a_name_a_model_and_what_it_was_told() {
        let store = store().await;
        let id = add(store.pool(), "Reviewer", "big-model", "Be terse.")
            .await
            .unwrap();
        let bots = list(store.pool()).await.unwrap();
        assert_eq!(bots.len(), 1);
        assert_eq!(bots[0].id, id);
        assert_eq!(bots[0].name, "Reviewer");
        assert_eq!(bots[0].model, "big-model");
        assert_eq!(bots[0].instructions, "Be terse.");
        assert!(bots[0].enabled);
        store.close().await;
    }

    #[tokio::test]
    async fn a_second_bot_with_one_name_is_refused() {
        let store = store().await;
        add(store.pool(), "Reviewer", "", "").await.unwrap();
        let refused = add(store.pool(), "reviewer", "", "").await;
        // Names are compared exactly: `reviewer` and `Reviewer` are different words, and a person
        // who typed the second one meant it.
        assert!(refused.is_ok(), "names are case-sensitive");
        let refused = add(store.pool(), "Reviewer", "", "").await;
        assert!(refused.is_err(), "the same name twice was accepted");
        store.close().await;
    }

    #[tokio::test]
    async fn the_default_bot_is_created_once_and_come_back_when_it_is_the_last_one() {
        let store = store().await;
        let first = default_bot(store.pool()).await.unwrap();
        assert_eq!(first.name, DEFAULT_NAME);
        let again = default_bot(store.pool()).await.unwrap();
        assert_eq!(again.id, first.id, "a second read created a second bot");
        assert_eq!(list(store.pool()).await.unwrap().len(), 1);
        store.close().await;
    }

    #[tokio::test]
    async fn a_bot_can_be_renamed_retuned_and_turned_off() {
        let store = store().await;
        add(store.pool(), "Reviewer", "", "").await.unwrap();
        rename(store.pool(), "Reviewer", "Critic").await.unwrap();
        update(store.pool(), "Critic", "small-model", "Say less.")
            .await
            .unwrap();
        set_enabled(store.pool(), "Critic", false).await.unwrap();
        let bot = resolve(store.pool(), "Critic").await.unwrap();
        assert_eq!(bot.model, "small-model");
        assert_eq!(bot.instructions, "Say less.");
        assert!(!bot.enabled);
        assert!(
            resolve(store.pool(), "Reviewer").await.is_err(),
            "the old name still resolves"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn an_empty_name_is_refused_with_a_sentence() {
        let store = store().await;
        let refused = add(store.pool(), "   ", "", "").await.unwrap_err();
        assert!(
            refused.message().contains("needs a name"),
            "{}",
            refused.message()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_custom_role_is_defined_listed_and_assigned_as_a_label() {
        let store = store().await;
        add(store.pool(), "Auditor", "", "").await.unwrap();
        assert!(set_role(store.pool(), "Auditor", "auditor").await.is_err());
        assert!(
            validate_custom_role("wizard").is_ok(),
            "a custom role can be any name the seven roles do not hold"
        );
        let created = add_custom_role(store.pool(), " Auditor ").await.unwrap();
        assert_eq!(created, "auditor");
        assert!(
            add_custom_role(store.pool(), "AUDITOR").await.is_err(),
            "a duplicate in another case is refused"
        );
        assert!(add_custom_role(store.pool(), "reviewer").await.is_err());
        assert!(add_custom_role(store.pool(), "supervisor").await.is_err());
        assert!(add_custom_role(store.pool(), "two words").await.is_err());
        set_role(store.pool(), "Auditor", "auditor").await.unwrap();
        let bot = resolve(store.pool(), "Auditor").await.unwrap();
        assert_eq!(bot.role, "auditor");
        add_custom_role(store.pool(), "wizard").await.unwrap();
        let roles = all_roles(store.pool()).await.unwrap();
        assert_eq!(roles.len(), 9);
        assert_eq!(roles[7], "auditor");
        assert_eq!(roles[8], "wizard");
        assert_eq!(
            resolve_role(store.pool(), "verifier").await.unwrap(),
            "reviewer",
            "built-in aliases still resolve to the built-in role"
        );
        assert_eq!(
            resolve_role(store.pool(), "Auditor").await.unwrap(),
            "auditor"
        );
        set_role(store.pool(), "Auditor", "wizard").await.unwrap();
        assert_eq!(
            resolve(store.pool(), "Auditor").await.unwrap().role,
            "wizard"
        );
        store.close().await;
    }
}
