//! Bots and vaults, as the window reads and changes them.
//!
//! Two loopback routes, because both are the window's own surfaces and neither is a remote client's:
//!
//! - `GET`/`POST /bots` lists and saves the personas the left column draws;
//! - `GET`/`POST /vault` lists what a bot may reach, stores a secret in one of the three vaults, moves
//!   one to another vault, or removes one.
//!
//! Both are loopback reads and writes for the reason `/providers` is (ADR 0037): the person at the
//! machine the hub runs on already has the files. What they add is the scope rule — a bot reaches its
//! own vault, the installation's, and the vaults of the teams the person is in — and the one thing
//! they never do, which is return a value. A vault entry answers with its name, its description and
//! where it lives; the ciphertext is opened only by the injector, which hands it to a program on a
//! pipe.

use std::path::Path;

use aerie_core::{AerieError, Result};
use sqlx::AnyPool;

use crate::admin::{Request, Response};
use crate::admin_api::Answer;
use crate::dispatch;
use crate::session::SessionRegistry;

/// The path that lists and saves bots.
pub const BOTS: &str = "/bots";

/// The path that lists and changes the vaults.
pub const VAULT: &str = "/vault";

/// The path that lists and changes teams.
pub const TEAMS: &str = "/teams";

/// The path that reads and changes the network this installation is on.
pub const NETWORK: &str = "/network";

/// The path that reads and saves the window's own preferences.
///
/// Reduced motion and the last Settings group are view state, not permissions: they are stored so a
/// reopened window keeps the same surface, and the route is loopback only like the other window
/// surfaces. An unset reduced-motion value stays null so the platform preference decides.
pub const UI_PREFERENCES: &str = "/ui-preferences";

/// One window preference change as the window sends it.
#[derive(serde::Deserialize)]
struct UiPreferencesRequest {
    /// `Some(true)` or `Some(false)` when the person chose, absent when unchanged.
    #[serde(default)]
    reduced_motion: Option<bool>,
    /// The last Settings goal group, absent when unchanged.
    #[serde(default)]
    settings_section: Option<i64>,
}

/// Answers the window-preferences route: the stored values, or one save.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the body is not an object with the known fields or the
/// Settings section is outside the goal groups, and [`AerieError::Storage`] when the read or write
/// fails.
pub async fn ui_preferences(pool: &AnyPool, body: Option<&[u8]>) -> Result<Answer> {
    if let Some(body) = body {
        let request: UiPreferencesRequest = serde_json::from_slice(body).map_err(|error| {
            AerieError::Invalid(format!(
                "the window preferences body is not an object of known fields: {error}"
            ))
        })?;
        if let Some(reduced) = request.reduced_motion {
            aerie_store::settings::set_ui_reduced_motion(pool, reduced).await?;
        }
        if let Some(section) = request.settings_section {
            aerie_store::settings::set_ui_settings_section(pool, section).await?;
        }
    }
    let stored = aerie_store::settings::ui_preferences(pool).await?;
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "reduced_motion": stored.reduced_motion,
            "settings_section": stored.settings_section,
        }),
    })
}

/// The account a loopback write is attributed to: the oldest enabled owner.
///
/// It is the same account the command line acts as when it is not told, and the same one a loopback
/// chat request is answered for (ADR 0032). A hub with no owner has no vault to show.
async fn actor(pool: &AnyPool) -> Result<String> {
    let users = aerie_store::users::list(pool).await?;
    users
        .into_iter()
        .find(|user| !user.disabled && user.role == aerie_store::users::Role::Owner)
        .map(|user| user.id)
        .ok_or_else(|| {
            AerieError::PolicyDenied("this hub has no owner yet, so it has no vault".to_owned())
        })
}

/// Answers the bots route: the list, or one save.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the body is not one bot, and [`AerieError::Storage`] when the
/// rows cannot be read or written.
pub async fn bots(
    pool: &AnyPool,
    data_dir: Option<&std::path::Path>,
    body: Option<&[u8]>,
) -> Result<Answer> {
    // A fresh installation has no bot and the window has nothing to list, so the installation's own
    // assistant is created before anything else happens. It is created here rather than at first run
    // because a hub nobody opens a window on does not need one, and before a save because otherwise
    // the first bot a person added would *become* the installation's assistant.
    aerie_store::bots::default_bot(pool).await?;
    if let Some(body) = body {
        save_bot(pool, body).await?;
    }
    let bots = aerie_store::bots::list(pool).await?;
    // The workspace root is made when the list is read, because every path this answer carries is
    // supposed to be a directory a bot can work in: a window that showed a path which did not exist
    // yet would be showing a plan rather than a fact. It is idempotent and it is one directory.
    if let Some(data_dir) = data_dir {
        let root = data_dir.join("workspaces");
        if let Err(error) = std::fs::create_dir_all(&root) {
            tracing::warn!(%error, path = %root.display(), "the workspace root could not be made");
        }
    }
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "bots": bots
                .iter()
                .map(|bot| serde_json::json!({
                    "id": bot.id,
                    "name": bot.name,
                    "model": bot.model,
                    "instructions": bot.instructions,
                    "enabled": bot.enabled,
                    // The role a profile gave it (§7.15). A label, not a grant: nothing here decides
                    // what a tool may do (ADR 0028, kept by ADR 0047).
                    "role": bot.role,
                    // How this bot answers a privilege request. The composer shows it beside the
                    // model picker, always, because a mode that removes the question must not
                    // remove the evidence (ADR 0044).
                    "permissions": bot.permissions,
                    // The state of the container it works in (ADR 0045). The right column shows it,
                    // because "asleep" is the answer to "why did nothing happen".
                    "computer": bot.computer,
                    // The container its work runs in, empty for the machine's default. Customize
                    // shows it, because a person should be able to see what their bot is running as
                    // — and an empty image is a *default*, never the host.
                    "image": bot.image,
                    // The body of this bot's icon, empty for the installation's default. The left
                    // column draws it, which is how two personas are told apart at a glance.
                    "color": bot.color,
                    // Where it works (ADR 0045). `workspace` is what was chosen — empty for the
                    // default — and `workspace_path` is where that is, so the window shows the
                    // directory a job will actually run in rather than a name a person has to
                    // resolve themselves.
                    // What its container may reach (ADR 0045). The window shows it beside the
                    // computer, because "why can it not fetch a crate" is answered here.
                    "network": bot.network,
                    "network_hosts": bot.network_hosts,
                    "workspace": bot.workspace,
                    // A hub with no data directory has no workspace root to resolve against, so the
                    // name is what it can say and the path is empty rather than invented.
                    "workspace_path": data_dir.map_or_else(String::new, |dir| {
                        aerie_store::bots::workspace_path(&dir.join("workspaces"), bot)
                            .display()
                            .to_string()
                    }),
                }))
                .collect::<Vec<_>>(),
        }),
    })
}

/// One bot as the window sends it.
#[derive(serde::Deserialize)]
struct BotRequest {
    name: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    instructions: String,
    #[serde(default = "default_enabled")]
    enabled: bool,
    /// `ask` or `full`. Empty keeps whatever the row has, so a client that does not know the field
    /// cannot silently turn full permissions on — or off. The composer uses [`BOT_PERMISSIONS`]
    /// instead, because this route writes the whole bot and a mode-only body would clear the rest.
    #[serde(default)]
    permissions: String,
    /// True to rename the row the name used to have, when the window edits a name in place.
    #[serde(default)]
    rename_from: String,
}

/// A bot is enabled unless the request says otherwise.
const fn default_enabled() -> bool {
    true
}

async fn save_bot(pool: &AnyPool, body: &[u8]) -> Result<()> {
    let Ok(request) = serde_json::from_slice::<BotRequest>(body) else {
        return Err(AerieError::Invalid(
            "the body is not a bot: it needs a name".to_owned(),
        ));
    };
    let rename_from = request.rename_from.trim();
    if !rename_from.is_empty() && rename_from != request.name.trim() {
        aerie_store::bots::rename(pool, rename_from, &request.name).await?;
    }
    let known = aerie_store::bots::resolve(pool, &request.name).await;
    match known {
        Ok(_) => {
            aerie_store::bots::update(pool, &request.name, &request.model, &request.instructions)
                .await?;
        }
        Err(AerieError::NotFound(_)) => {
            aerie_store::bots::add(pool, &request.name, &request.model, &request.instructions)
                .await?;
        }
        Err(error) => return Err(error),
    }
    aerie_store::bots::set_enabled(pool, &request.name, request.enabled).await?;
    if !request.permissions.trim().is_empty() {
        aerie_store::bots::set_permissions(pool, &request.name, &request.permissions).await?;
    }
    Ok(())
}

/// The path that spools a bot's computer up, stops it, or says what it is doing.
///
/// A bot works in its own container (ADR 0045), and the container has a **lifecycle**: asleep until
/// somebody spools it up, awake while a tool call can exec into it, asleep again when it is stopped.
/// The workspace directory is what survives; the container is disposable.
///
/// This route records and reports the state. **Starting a container is the agent's work**, on a
/// machine: a hub with no enrolled machine refuses with that sentence rather than pretending, which is
/// what [`aerie-hub`]'s `run` does for a job and what this will do once slice 1 of the tools plan lands.
pub const COMPUTER: &str = "/bots/computer";

/// The path that changes what one bot's container may reach.
pub const BOT_NETWORK: &str = "/bots/network";

/// One bot's network policy, as the window sends it.
#[derive(serde::Deserialize)]
struct NetworkRequest {
    name: String,
    /// `off`, `allowlist`, or `on`.
    #[serde(default)]
    network: String,
    /// The hosts an allowlist names, comma separated.
    #[serde(default)]
    hosts: String,
}

/// Changes one bot's network policy, and returns the bots as they now stand.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a policy that is not one of the three, or an allowlist with no
/// hosts, and [`AerieError::NotFound`] when there is no such bot.
pub async fn bot_network(pool: &AnyPool, body: &[u8]) -> Result<Answer> {
    let Ok(request) = serde_json::from_slice::<NetworkRequest>(body) else {
        return Err(AerieError::Invalid(
            "the body is not a network change: it needs a name and a policy".to_owned(),
        ));
    };
    // A change that names no hosts keeps the ones already there: a person who switches to `off` and
    // back should not have to type their allowlist twice, and an empty string is not an instruction to
    // forget it.
    let hosts = if request.hosts.trim().is_empty() {
        aerie_store::bots::resolve(pool, &request.name)
            .await?
            .network_hosts
    } else {
        request.hosts.clone()
    };
    aerie_store::bots::set_network(pool, &request.name, &request.network, &hosts).await?;
    bots(pool, None, None).await
}

/// The path that changes the directory one bot works in.
///
/// A bot works in one directory under the installation's workspace root (ADR 0045), and this is where
/// it is chosen. Separate from [`BOTS`] for the same reason [`BOT_PERMISSIONS`] is: that route writes
/// the whole bot, and a field that sent one path would clear the model, the instructions and the
/// switch.
pub const BOT_WORKSPACE: &str = "/bots/workspace";

/// One bot's workspace, as the window sends it.
#[derive(serde::Deserialize)]
struct WorkspaceRequest {
    name: String,
    /// A name inside the workspace root, or empty for the default.
    #[serde(default)]
    workspace: String,
}

/// Changes the directory one bot works in, and returns the bots as they now stand.
///
/// The name is checked by the store and again here, against the root itself: after the join the path
/// is canonicalised and compared with the root, so a symbolic link somebody left in the way is a
/// refusal naming the root and not a directory outside it. The directory is created, because a bot
/// whose workspace does not exist yet cannot run anything.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a name that leaves the root, and [`AerieError::NotFound`] when
/// there is no such bot.
pub async fn bot_workspace(
    pool: &AnyPool,
    data_dir: &std::path::Path,
    body: &[u8],
) -> Result<Answer> {
    let Ok(request) = serde_json::from_slice::<WorkspaceRequest>(body) else {
        return Err(AerieError::Invalid(
            "the body is not a workspace change: it needs a name".to_owned(),
        ));
    };
    // Check the name before it is joined and normalised for storage, so `..` and a
    // rooted path are refused here rather than silently dropped by the separator pass.
    aerie_store::bots::validate_workspace(&request.workspace)?;
    let bot = aerie_store::bots::resolve(pool, &request.name).await?;
    let root = data_dir.join("workspaces");
    let root = std::fs::create_dir_all(&root)
        .and_then(|()| std::fs::canonicalize(&root))
        .map_err(|e| {
            AerieError::Storage(format!("the workspace directory {}: {e}", root.display()))
        })?;
    // The path the bot will actually use, resolved before anything is created: the check is on the
    // directory, not on the string, so a symbolic link to somewhere else is caught here.
    let chosen = aerie_store::bots::workspace_path(&root, &bot_with(&bot, &request.workspace));
    if !chosen.starts_with(&root) {
        return Err(AerieError::PolicyDenied(format!(
            "{} is outside this installation's workspace directory ({}); a bot works in a directory \
             inside it and nowhere else",
            chosen.display(),
            root.display()
        )));
    }
    std::fs::create_dir_all(&chosen)
        .map_err(|e| AerieError::Storage(format!("create {}: {e}", chosen.display())))?;
    // The check runs on the resolved path, and the resolved path is what is stored, so a link cannot
    // be resolved differently on a second start. The stored name is portable: forward slashes
    // between directories, as the validator requires, rather than the host's separator.
    let stored = chosen
        .strip_prefix(&root)
        .unwrap_or(&chosen)
        .components()
        .filter_map(|component| match component {
            std::path::Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/");
    aerie_store::bots::set_workspace(pool, &bot.name, &stored).await?;
    bots(pool, Some(data_dir), None).await
}

/// Returns the bot as it would be with a different workspace, which is what the path is computed from.
fn bot_with(bot: &aerie_store::bots::Bot, workspace: &str) -> aerie_store::bots::Bot {
    let mut copy = bot.clone();
    copy.workspace = workspace.trim().to_owned();
    copy
}

/// The path that changes how one bot looks in the window.
///
/// A bot is drawn with an icon whose body is its own colour, so the left column is a list a person
/// can glance at rather than read. It is separate from [`BOTS`] for the same reason
/// [`BOT_PERMISSIONS`] is: that route writes the whole bot, and an appearance change that sent only a
/// colour would clear the model and the instructions.
pub const APPEARANCE: &str = "/bots/appearance";

/// One bot's appearance, as the window sends it.
#[derive(serde::Deserialize)]
struct AppearanceRequest {
    name: String,
    /// `#rrggbb`, or empty for the installation's default.
    #[serde(default)]
    color: String,
}

/// Changes the body colour of one bot's icon, and returns the bots as they now stand.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a colour that is not `#rrggbb`, and [`AerieError::NotFound`]
/// when there is no such bot.
pub async fn appearance(pool: &AnyPool, body: &[u8]) -> Result<Answer> {
    let Ok(request) = serde_json::from_slice::<AppearanceRequest>(body) else {
        return Err(AerieError::Invalid(
            "the body is not an appearance change: it needs a name".to_owned(),
        ));
    };
    aerie_store::bots::set_color(pool, &request.name, &request.color).await?;
    bots(pool, None, None).await
}

/// The path that lists a bot's schedules and changes one.
///
/// The window's right column shows what is coming up, which is the same list a person would see at a
/// terminal with `aerie-hub schedule list` — organised by bot, with a switch, because a schedule a
/// person cannot stop is a job they started by accident.
pub const SCHEDULES: &str = "/schedules";

/// The path that reads a bot's mailbox and lets the person write into it.
///
/// `GET ?bot=Name` lists the messages addressed to that bot. `POST` is the human relay: the person
/// composes a message, the hub stamps `origin=human`, and the text is stored exactly as it was typed.
/// There is no squad or role route in this build (ADR 0028); `to` is one bot's name or `human`.
pub const MESSAGES: &str = "/messages";

/// The path that reads recent traffic across every mailbox.
///
/// This is the window's map and thread read. It takes `since` (Unix seconds, default the last
/// minute) and `limit`, and it never delivers, marks, or writes anything.
pub const RECENT_MESSAGES: &str = "/messages/recent";

/// The path that lists the complete history of the newest mailbox threads.
///
/// It is the human's transparent collaboration view: every stored message of up to `limit`
/// threads (default 500), including messages older than the recent-traffic window, oldest first.
pub const MESSAGE_THREADS: &str = "/messages/threads";

/// The path that reads one mailbox thread's complete history.
///
/// `?thread_id=<id>` returns every message the hub stored for that thread, oldest first, including
/// old rows. It is loopback-only like `/messages`, and it never delivers, marks, or writes.
pub const MESSAGE_THREAD: &str = "/messages/thread";

/// The path where the person's window marks a mailbox thread read.
///
/// It takes `{ "thread_id": "...", "bot": "..." }` and marks the messages addressed to `human` in
/// that thread as delivered and read. `bot` names the selected bot when one is chosen; it is checked
/// against the stored bots rather than trusted as a permission.
pub const MESSAGES_READ: &str = "/messages/read";

/// The path that lists and changes the groups a squad may address.
///
/// `GET ?squad=ID` lists that squad's groups and members. `POST` with an `action` creates or removes
/// a group, or adds or removes a member. It is loopback only, like `/messages`: a person at this
/// machine makes a group, and the group is never a grant — a message still passes the gate.
pub const GROUPS: &str = "/groups";

/// One group change as the window or a script sends it.
#[derive(serde::Deserialize)]
struct GroupRequest {
    /// `create`, `add-member`, `remove-member`, or `remove`.
    action: String,
    /// The squad's identifier. Omitted means the installation's default squad.
    #[serde(default)]
    squad: String,
    /// The group's name: the new name for `create`, and the group to change otherwise.
    #[serde(default)]
    name: String,
    /// The bot to add or remove.
    #[serde(default)]
    bot: String,
}

/// One group as the window draws it.
fn group_json(group: &aerie_store::mailbox_groups::Group) -> serde_json::Value {
    serde_json::json!({
        "id": group.id,
        "squad_id": group.squad_id,
        "name": group.name,
        "created_at": group.created_at,
        "members": group
            .members
            .iter()
            .map(|member| serde_json::json!({ "id": member.id, "name": member.name }))
            .collect::<Vec<_>>(),
    })
}

/// The squad a group request names, or the installation's default squad when it names none.
async fn squad_for(pool: &AnyPool, requested: &str) -> Result<String> {
    let requested = requested.trim();
    if !requested.is_empty() {
        return Ok(requested.to_owned());
    }
    let owner = actor(pool).await?;
    aerie_store::squads::ensure_default(pool, &owner).await
}

/// Answers the groups route: the list, or one change.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an unknown action, a missing name, or a bot outside the
/// squad; [`AerieError::NotFound`] for a squad, group, or bot that does not exist; and
/// [`AerieError::Storage`] when a row cannot be read or written.
pub async fn groups(pool: &AnyPool, query: &str, body: Option<&[u8]>) -> Result<Answer> {
    let (squad, action) = if let Some(body) = body {
        let Ok(request) = serde_json::from_slice::<GroupRequest>(body) else {
            return Err(AerieError::Invalid(
                "the body is not a group change: it needs an action and a name".to_owned(),
            ));
        };
        let squad = squad_for(pool, &request.squad).await?;
        let name = request.name.trim();
        match request.action.trim() {
            "create" => {
                aerie_store::mailbox_groups::create(pool, &squad, name).await?;
            }
            "add-member" => {
                aerie_store::mailbox_groups::add_member(pool, &squad, name, &request.bot).await?;
            }
            "remove-member" => {
                aerie_store::mailbox_groups::remove_member(pool, &squad, name, &request.bot)
                    .await?;
            }
            "remove" | "delete" => {
                aerie_store::mailbox_groups::delete(pool, &squad, name).await?;
            }
            other => {
                return Err(AerieError::Invalid(format!(
                    "{other:?} is not a group action; use create, add-member, remove-member, or \
                     remove"
                )));
            }
        }
        (squad, request.action)
    } else {
        (
            squad_for(pool, &value_of(query, "squad").unwrap_or_default()).await?,
            String::new(),
        )
    };
    let groups = aerie_store::mailbox_groups::list(pool, &squad).await?;
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "squad": squad,
            "action": action,
            "groups": groups.iter().map(group_json).collect::<Vec<_>>(),
        }),
    })
}

/// One message as the window sends it: a person's relay into a bot's mailbox.
#[derive(serde::Deserialize)]
struct MessageRequest {
    /// One bot's name, or `human`.
    to: String,
    /// What the person wrote.
    body: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    priority: String,
    #[serde(default)]
    thread_id: String,
    #[serde(default)]
    reply_to: Option<String>,
    #[serde(default)]
    ttl_secs: Option<i64>,
}

/// One message as the window draws it.
fn message_json(message: &aerie_store::mailbox::Message) -> serde_json::Value {
    serde_json::json!({
        "message_id": message.message_id,
        "thread_id": message.thread_id,
        "from": message.from,
        "to": message.to,
        "kind": message.kind,
        "priority": message.priority,
        "reply_to": message.reply_to,
        "correlation_id": message.correlation_id,
        // The badge the window draws. It is the hub's own stamp and never a sender's claim.
        "origin": message.origin,
        "deadline": message.deadline,
        "ttl": message.ttl,
        "visibility": message.visibility,
        "body": message.body,
        "attachments": message.attachments,
        "created_at": message.created_at,
        "expires_at": message.expires_at,
        "hops": message.hops,
        "via": message.via,
        "grant_id": message.grant_id,
        "delivered_at": message.delivered_at,
        "read_at": message.read_at,
    })
}

/// Answers the mailbox route: one bot's messages, or the person's relay into it.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a body that is too long, carries a secret, or names a
/// recipient that does not exist, and [`AerieError::Storage`] when the rows cannot be read or
/// written.
pub async fn messages(pool: &AnyPool, query: &str, body: Option<&[u8]>) -> Result<Answer> {
    // The mailbox belongs to a bot, and a fresh installation's own assistant is created before the
    // first surface that names it — the same rule `/bots` follows, so a window that reads the
    // mailbox before the column still finds the bot the window is about.
    aerie_store::bots::default_bot(pool).await?;
    if let Some(body) = body {
        return send_message(pool, body).await;
    }
    let bot = match value_of(query, "bot") {
        Some(name) => aerie_store::bots::resolve(pool, &name).await?,
        None => aerie_store::bots::default_bot(pool).await?,
    };
    let rows = aerie_store::mailbox::read(pool, &bot.name, 100).await?;
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "bot": { "id": bot.id, "name": bot.name },
            "messages": rows.iter().map(message_json).collect::<Vec<_>>(),
        }),
    })
}

/// Stores one message from the human and returns it.
async fn send_message(pool: &AnyPool, body: &[u8]) -> Result<Answer> {
    let Ok(request) = serde_json::from_slice::<MessageRequest>(body) else {
        return Err(AerieError::Invalid(
            "the body is not a message: it needs a recipient and a body".to_owned(),
        ));
    };
    let to = request.to.trim();
    if to != aerie_store::mailbox::HUMAN {
        // One bot, and it has to exist. The refusal is the scope sentence: there is no squad to
        // route to in this build.
        aerie_store::bots::resolve(pool, to).await.map_err(|_| {
            AerieError::Invalid(format!(
                "there is no bot named {to:?} on this hub; a message names one bot or \"human\""
            ))
        })?;
    }
    // The text is stored exactly as it was typed. It is checked, not rewritten.
    aerie_store::mailbox::validate_body(&request.body)?;
    let actor = actor(pool).await?;
    let from = aerie_store::users::get_by_id(pool, &actor)
        .await?
        .map(|user| user.username)
        .unwrap_or_else(|| aerie_store::mailbox::HUMAN.to_owned());
    let message_id = uuid::Uuid::new_v4().to_string();
    let thread_id = if request.thread_id.trim().is_empty() {
        match request.reply_to.as_deref() {
            Some(parent) => aerie_store::mailbox::thread_of(pool, parent)
                .await?
                .unwrap_or_else(|| message_id.clone()),
            None => message_id.clone(),
        }
    } else {
        request.thread_id.trim().to_owned()
    };
    let row = aerie_store::mailbox::send(
        pool,
        &aerie_store::mailbox::New {
            message_id: &message_id,
            thread_id: &thread_id,
            from: &from,
            to,
            kind: if request.kind.trim().is_empty() {
                "relay"
            } else {
                request.kind.trim()
            },
            priority: if request.priority.trim().is_empty() {
                "normal"
            } else {
                request.priority.trim()
            },
            reply_to: request.reply_to.as_deref(),
            correlation_id: None,
            // The hub witnessed the person type this. No caller field can change it.
            origin: aerie_store::mailbox::Origin::Human,
            deadline: None,
            ttl: request.ttl_secs,
            visibility: "human_visible",
            body: &request.body,
            attachments: &[],
            via: "",
            grant_id: "",
            relay_request: false,
            relay_target: "",
        },
    )
    .await?;
    Ok(Answer {
        status: 200,
        body: serde_json::json!({ "message": message_json(&row) }),
    })
}

/// Answers the recent-traffic read: messages received since `since`, across every mailbox.
///
/// It is deliberately separate from [`messages`]: that route is one bot's mailbox and accepts a
/// relay write, while this one is a window read of what has already happened. It cannot send.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn recent_messages(pool: &AnyPool, query: &str) -> Result<Answer> {
    let now = aerie_core::now_unix();
    let since = value_of(query, "since")
        .and_then(|text| text.parse::<i64>().ok())
        .unwrap_or_else(|| now.saturating_sub(60));
    let limit = value_of(query, "limit")
        .and_then(|text| text.parse::<i64>().ok())
        .unwrap_or(100)
        .clamp(1, 200);
    let rows = aerie_store::mailbox::recent(pool, since, limit).await?;
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "messages": rows.iter().map(message_json).collect::<Vec<_>>(),
        }),
    })
}

/// Answers the complete-history read across the newest threads.
///
/// This is a window read for the person at the hub: it returns every stored message of the newest
/// `limit` threads, oldest first, so bot-to-bot collaboration is transparent and a thread older
/// than the recent-traffic window is still readable. It cannot send or mark anything read.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read.
pub async fn message_threads(pool: &AnyPool, query: &str) -> Result<Answer> {
    let limit = value_of(query, "limit")
        .and_then(|text| text.parse::<i64>().ok())
        .unwrap_or(500)
        .clamp(1, 1000);
    let rows = aerie_store::mailbox::threads(pool, limit).await?;
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "messages": rows.iter().map(message_json).collect::<Vec<_>>(),
        }),
    })
}

/// Answers one thread's complete history, oldest first, including old or expired rows.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when no thread identifier is named, and [`AerieError::Storage`]
/// when the rows cannot be read.
pub async fn message_thread(pool: &AnyPool, query: &str) -> Result<Answer> {
    let thread = value_of(query, "thread_id")
        .or_else(|| value_of(query, "thread"))
        .unwrap_or_default();
    let thread = thread.trim();
    if thread.is_empty() {
        return Err(AerieError::Invalid(
            "a thread read names a thread_id".to_owned(),
        ));
    }
    let rows = aerie_store::mailbox::thread(pool, thread).await?;
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "thread_id": thread,
            "messages": rows.iter().map(message_json).collect::<Vec<_>>(),
        }),
    })
}

/// One request from the window marking a mailbox thread read.
#[derive(serde::Deserialize)]
struct ReadThreadRequest {
    /// The mailbox thread the person opened.
    thread_id: String,
    /// The bot selected in the window, when one is selected.
    #[serde(default)]
    bot: String,
}

/// Answers the thread-read route: marks the person's messages in one thread delivered and read.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the body is not a thread-read request or names an empty
/// thread, [`AerieError::NotFound`] for a selected bot that does not exist, and
/// [`AerieError::Storage`] when the update fails.
pub async fn mark_thread_read(pool: &AnyPool, body: Option<&[u8]>) -> Result<Answer> {
    let Some(body) = body else {
        return Err(AerieError::Invalid(
            "a thread read needs a thread_id".to_owned(),
        ));
    };
    let Ok(request) = serde_json::from_slice::<ReadThreadRequest>(body) else {
        return Err(AerieError::Invalid(
            "the body is not a thread read: it needs a thread_id".to_owned(),
        ));
    };
    let thread_id = request.thread_id.trim();
    if thread_id.is_empty() {
        return Err(AerieError::Invalid(
            "a thread read needs a thread_id".to_owned(),
        ));
    }
    let bot = request.bot.trim();
    if !bot.is_empty() {
        aerie_store::bots::resolve(pool, bot).await?;
    }
    let marked =
        aerie_store::mailbox::mark_thread_read(pool, thread_id, aerie_store::mailbox::HUMAN)
            .await?;
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "thread_id": thread_id,
            "bot": bot,
            "marked": marked,
            "at": aerie_core::now_unix(),
        }),
    })
}

/// The path that changes how one bot answers a privilege request.
///
/// It is separate from [`BOTS`] because that route writes the whole bot — model, instructions, and the
/// switch — and a composer control that sent only a mode would clear the other three. One route, one
/// field, no ambiguity about what an absent one means.
pub const BOT_PERMISSIONS: &str = "/bots/permissions";

/// One bot's permissions preference, as the composer sends it.
#[derive(serde::Deserialize)]
struct PermissionsRequest {
    name: String,
    permissions: String,
}

/// Changes how one bot answers the privilege card, and returns the bots as they now stand.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a mode that is not `ask` or `full`, and
/// [`AerieError::NotFound`] when there is no such bot.
pub async fn bot_permissions(pool: &AnyPool, body: &[u8]) -> Result<Answer> {
    let Ok(request) = serde_json::from_slice::<PermissionsRequest>(body) else {
        return Err(AerieError::Invalid(
            "the body is not a permissions change: it needs a name and ask or full".to_owned(),
        ));
    };
    aerie_store::bots::set_permissions(pool, &request.name, &request.permissions).await?;
    bots(pool, None, None).await
}

/// One change to a bot's computer.
#[derive(serde::Deserialize)]
struct ComputerRequest {
    name: String,
    /// `start`, `stop`, `status`, or `image`.
    #[serde(default)]
    action: String,
    /// The image to wake it with, when the bot has none yet; for `image`, the image its work runs
    /// in from now on.
    #[serde(default)]
    image: String,
}

/// Spools one bot's computer up, stops it, or reports what it is doing.
///
/// The route records and reports the state; the **machine** runs the container. A start therefore
/// writes `starting`, asks the machine through the admin channel, and writes `awake` with the
/// container's identifier only when the machine answered with one — or `stopped` with the refusal it
/// gave. Nothing here starts a container in this process, and nothing here says `awake` on a guess.
///
/// `image` is the fourth action and it is not a lifecycle change: it says which container the bot's
/// work runs in and is saved without starting anything, because Customize edits it while the panel is
/// open. An empty image means **the machine's default**, which is still a container: the one thing it
/// never means is the host.
///
/// The state a stop leaves is `stopped` rather than `asleep`, so the window can say "stopped" about a
/// computer that ran and "asleep" about one that never has.
///
/// `sessions` is the hub's live registry. A machine can run a bot's computer only while an agent is
/// connected to it, so the target is chosen by [`crate::dispatch`] rather than by the row's status;
/// a hub that cannot see the registry says so instead of guessing that an `active` row is reachable.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an action that is not one of the four, and
/// [`AerieError::NotFound`] when no such bot exists. A machine's refusal is not an error: it is the
/// answer, and the row records it.
pub async fn computer(
    pool: &AnyPool,
    sessions: Option<&SessionRegistry>,
    data_dir: Option<&Path>,
    body: &[u8],
) -> Result<Answer> {
    let Ok(request) = serde_json::from_slice::<ComputerRequest>(body) else {
        return Err(AerieError::Invalid(
            "the body is not a computer change: it needs a name and an action".to_owned(),
        ));
    };
    let mut message = String::new();
    let bot = aerie_store::bots::resolve(pool, &request.name).await?;
    match request.action.as_str() {
        "status" => {}
        "image" => {
            // The image, and nothing else: it is what Customize edits, and a save must not start a
            // container or need a machine to be enrolled.
            aerie_store::bots::set_image(pool, &bot.name, &request.image).await?;
        }
        "start" => {
            // A bot with no image of its own uses the agent's default, which is the agent's choice.
            if !request.image.trim().is_empty() {
                aerie_store::bots::set_image(pool, &bot.name, &request.image).await?;
            }
            // A machine that can take work is one a container can run on: the row is `active` and
            // an agent holds its session. A person is waiting for this answer, so the check does not
            // wait for a session that is reconnecting; the refusal names the next action instead.
            let Some(machine) = dispatch::first(pool, sessions, std::time::Duration::ZERO).await?
            else {
                let reason = match sessions {
                    Some(_) => dispatch::NO_TARGET.to_owned(),
                    None => dispatch::NO_REGISTRY.to_owned(),
                };
                return Err(AerieError::PolicyDenied(format!(
                    "this bot's computer is a container on a machine, and {reason} ({} stays {})",
                    bot.name, bot.computer
                )));
            };
            // Recorded as `starting`: the answer comes from the machine, and a state that said
            // `awake` before anything answered would be a lie the window repeats.
            aerie_store::bots::set_computer(pool, &bot.name, aerie_store::bots::STARTING, "")
                .await?;
            let bot = aerie_store::bots::resolve(pool, &bot.name).await?;
            match start_on(data_dir, &bot, &machine).await {
                Ok(container_id) => {
                    aerie_store::bots::set_computer(
                        pool,
                        &bot.name,
                        aerie_store::bots::AWAKE,
                        &container_id,
                    )
                    .await?;
                }
                Err(refusal) => {
                    message = refusal;
                    aerie_store::bots::set_computer(
                        pool,
                        &bot.name,
                        aerie_store::bots::STOPPED,
                        "",
                    )
                    .await?;
                }
            }
        }
        "stop" => match stop_on(pool, sessions, data_dir, &bot).await {
            Ok(()) => {
                aerie_store::bots::set_computer(pool, &bot.name, aerie_store::bots::STOPPED, "")
                    .await?;
            }
            Err(refusal) => {
                // The row is left as it was: the machine did not confirm the stop, and claiming
                // `stopped` would be the same lie as claiming `awake`.
                message = refusal;
            }
        },
        other => {
            return Err(AerieError::Invalid(format!(
                "{other:?} is not a computer action; use start, stop, status, or image"
            )));
        }
    }
    let bot = aerie_store::bots::resolve(pool, &bot.name).await?;
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "computer": {
                "bot": bot.name,
                "state": bot.computer,
                "image": bot.image,
                "container_id": bot.container_id,
                "started_at": bot.started_at,
            },
            // Empty on success, and the machine's own sentence when it refused.
            "message": message,
        }),
    })
}

/// Asks the machine to spool one bot's computer up, and returns the container's identifier.
///
/// A hub with no data directory has no admin channel, so it cannot answer for a machine; the refusal
/// says that rather than writing a state that was never asked for.
async fn start_on(
    data_dir: Option<&Path>,
    bot: &aerie_store::bots::Bot,
    machine: &aerie_store::jobs::MachineRow,
) -> std::result::Result<String, String> {
    let Some(data_dir) = data_dir else {
        return Err(
            "this hub has no data directory, so it has no admin channel to ask a machine on"
                .to_owned(),
        );
    };
    let workspace = aerie_store::bots::workspace_path(&data_dir.join("workspaces"), bot);
    if let Err(error) = tokio::fs::create_dir_all(&workspace).await {
        return Err(format!(
            "the bot's workspace {} could not be made: {error}",
            workspace.display()
        ));
    }
    // The policy is the bot's, in the agent's words. The machine is what refuses `allowlist` and
    // `hub`, because a container cannot express them; the refusal is passed on as itself.
    let answer = crate::admin::call(
        data_dir,
        &Request::ContainerStart {
            machine: machine.id.clone(),
            bot: bot.name.clone(),
            image: bot.image.clone(),
            network: aerie_store::bots::network_policy(bot).to_owned(),
            workspace: workspace.display().to_string(),
        },
    )
    .await
    .map_err(|error| error.message().to_owned())?;
    match answer {
        Response::Container {
            container_id,
            running,
        } if running && !container_id.trim().is_empty() => Ok(container_id),
        Response::Container { .. } => Err(
            "the machine answered the start without a running container, so nothing is awake"
                .to_owned(),
        ),
        Response::Rejected { message, .. } => Err(message),
        other => Err(format!(
            "the machine answered something a start does not: {other:?}"
        )),
    }
}

/// Asks the machine to stop one bot's computer and to confirm that it did.
async fn stop_on(
    pool: &AnyPool,
    sessions: Option<&SessionRegistry>,
    data_dir: Option<&Path>,
    bot: &aerie_store::bots::Bot,
) -> std::result::Result<(), String> {
    // A computer that was never awake has no container to stop, and stopping is the safe direction:
    // the row says stopped whether or not a machine is there to confirm nothing.
    if bot.computer != aerie_store::bots::AWAKE || bot.container_id.trim().is_empty() {
        return Ok(());
    }
    let Some(data_dir) = data_dir else {
        return Err(
            "this hub has no data directory, so it cannot ask the machine to stop the container"
                .to_owned(),
        );
    };
    let Some(machine) = dispatch::first(pool, sessions, std::time::Duration::ZERO)
        .await
        .map_err(|e| e.message().to_owned())?
    else {
        return Err(format!(
            "no connected machine can stop {}; start an agent on a machine first, or the \
             container may still be running",
            bot.container_id
        ));
    };
    let answer = crate::admin::call(
        data_dir,
        &Request::ContainerStop {
            machine: machine.id.clone(),
            container: bot.container_id.clone(),
        },
    )
    .await
    .map_err(|error| error.message().to_owned())?;
    match answer {
        Response::Container { running: false, .. } => Ok(()),
        Response::Container { running: true, .. } => Err(format!(
            "the machine says {} is still running",
            bot.container_id
        )),
        Response::Rejected { message, .. } => Err(message),
        other => Err(format!(
            "the machine answered something a stop does not: {other:?}"
        )),
    }
}

/// What one reconciliation found.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Reconciliation {
    /// How many rows changed.
    pub changed: usize,
    /// True when the machines answered the question, so waiting again would learn nothing new.
    pub answered: bool,
}

/// Reconciles the computer rows with the containers that actually exist.
///
/// A row is a claim about a machine, and a machine reboots. A start that was asked for by a hub that
/// stopped before the answer leaves `starting` forever; an `awake` row whose container is gone leaves
/// the window claiming a computer nobody is running. This is run when the hub starts, after a machine
/// has connected, and it writes only what a machine confirmed.
///
/// A row does not say which machine ran its container, so every machine that can take work now is
/// asked. The row is stopped only when at least one answered and none said it was running; a machine
/// that cannot answer (no runtime, no container) leaves the row alone rather than turning a missing
/// answer into a stop. A hub with no registry cannot ask anyone, so it reconciles nothing and says so
/// rather than reading the rows as though they were connected.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the rows cannot be read or written.
pub async fn reconcile(
    pool: &AnyPool,
    sessions: Option<&SessionRegistry>,
    data_dir: &Path,
) -> Result<Reconciliation> {
    let Some(sessions) = sessions else {
        tracing::info!(
            reason = dispatch::NO_REGISTRY,
            "no computer rows were reconciled"
        );
        return Ok(Reconciliation {
            changed: 0,
            answered: false,
        });
    };
    let mut changed = 0;
    // An unanswered start is not a computer that is coming: the hub that asked is gone. `asleep`
    // rather than `stopped` says exactly that it never ran.
    for bot in aerie_store::bots::starting_computers(pool).await? {
        if aerie_store::bots::sleep_unanswered_start(pool, &bot.name).await? {
            tracing::warn!(bot = %bot.name, "an unanswered computer start was recorded as asleep");
            changed += 1;
        }
    }
    let awake = aerie_store::bots::awake_computers(pool).await?;
    let machines = dispatch::targets(pool, Some(sessions)).await?;
    if awake.is_empty() {
        return Ok(Reconciliation {
            changed,
            answered: true,
        });
    }
    if machines.is_empty() {
        return Ok(Reconciliation {
            changed,
            answered: false,
        });
    }
    let mut answered = false;
    for bot in awake {
        let (bot_changed, bot_answered) = reconcile_bot(pool, data_dir, &machines, &bot).await?;
        if bot_changed {
            changed += 1;
        }
        if bot_answered {
            answered = true;
        }
    }
    Ok(Reconciliation { changed, answered })
}

/// Reconciles one awake computer against the machines' container answers.
///
/// Returns whether the row changed and whether a machine answered for it.
async fn reconcile_bot(
    pool: &AnyPool,
    data_dir: &Path,
    machines: &[aerie_store::jobs::MachineRow],
    bot: &aerie_store::bots::Bot,
) -> Result<(bool, bool)> {
    if bot.container_id.trim().is_empty() {
        // An `awake` row with no identifier contradicts itself, and no machine can be asked
        // about a container that was never named.
        let stopped = aerie_store::bots::stop_missing_computer(pool, &bot.name, "").await?;
        return Ok((stopped, true));
    }
    let (running, any, unknown) = container_state(data_dir, machines, bot).await;
    if running {
        return Ok((false, true));
    }
    if any && !unknown {
        // The update is conditioned on the identifier that was checked, so a computer started
        // meanwhile is not stopped by this answer.
        let stopped =
            aerie_store::bots::stop_missing_computer(pool, &bot.name, &bot.container_id).await?;
        if stopped {
            tracing::warn!(
                bot = %bot.name,
                container = %bot.container_id,
                "an awake computer whose container is gone was recorded as stopped"
            );
        }
        return Ok((stopped, true));
    }
    Ok((false, false))
}

/// Checks one container on every machine.
///
/// Returns whether it is running, whether any machine answered for it, and whether any answer
/// was refused or failed.
async fn container_state(
    data_dir: &Path,
    machines: &[aerie_store::jobs::MachineRow],
    bot: &aerie_store::bots::Bot,
) -> (bool, bool, bool) {
    let mut running = false;
    let mut any = false;
    let mut unknown = false;
    for machine in machines {
        let answer = crate::admin::call(
            data_dir,
            &Request::ContainerCheck {
                machine: machine.id.clone(),
                container: bot.container_id.clone(),
            },
        )
        .await;
        match answer {
            Ok(Response::Container { running: true, .. }) => {
                running = true;
                any = true;
                break;
            }
            Ok(Response::Container { running: false, .. }) => any = true,
            Ok(Response::Rejected { code, message }) => {
                // A machine with no open session cannot answer for its containers, and a
                // refusal is not a "no": both leave the row as it is.
                tracing::warn!(bot = %bot.name, machine = %machine.id, code, %message, "the container check was refused");
                unknown = true;
            }
            Ok(other) => {
                tracing::warn!(bot = %bot.name, machine = %machine.id, answer = ?other, "unexpected container check answer");
                unknown = true;
            }
            Err(error) => {
                tracing::warn!(bot = %bot.name, machine = %machine.id, %error, "the container check could not be made");
                unknown = true;
            }
        }
    }
    (running, any, unknown)
}

/// Reconciles once a machine has answered, and gives up quietly after the wait.
///
/// The hub starts before its agent does, so a reconcile at the instant of startup would have no one to
/// ask. A machine row can also say `active` before its session is back, which is why the wait is for
/// an answer and not for a row. It is bounded: with no machine there is nothing to learn, and the
/// rows are left alone rather than guessed at.
pub async fn reconcile_when_ready(
    pool: &AnyPool,
    sessions: Option<&SessionRegistry>,
    data_dir: &Path,
) {
    if sessions.is_none() {
        tracing::info!(
            reason = dispatch::NO_REGISTRY,
            "no computer rows were reconciled"
        );
        return;
    }
    for _ in 0..300 {
        match reconcile(pool, sessions, data_dir).await {
            Ok(outcome) if outcome.answered => {
                if outcome.changed > 0 {
                    tracing::warn!(
                        changed = outcome.changed,
                        "computer rows were reconciled with the machines"
                    );
                }
                return;
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, "the computers could not be reconciled");
                return;
            }
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    tracing::info!("no machine answered, so no computer state was reconciled");
}

/// One schedule as the window draws it.
fn schedule_json(schedule: &aerie_store::schedules::Schedule) -> serde_json::Value {
    let when = match &schedule.spec {
        aerie_store::schedules::Spec::Every { interval_secs } => {
            format!("every {interval_secs}s")
        }
        aerie_store::schedules::Spec::Cron { text, timezone } => {
            format!("cron {text} ({timezone})")
        }
    };
    serde_json::json!({
        "id": schedule.id,
        "name": schedule.name,
        "bot": schedule.bot,
        "when": when,
        // `active` or `paused`. The window's switch is this field.
        "state": schedule.state,
        "next_run_at": schedule.next_run_at,
        "runs": schedule.runs,
        "max_runs": schedule.max_runs,
        "argv": schedule.argv,
        "machine_id": schedule.machine_id,
    })
}

/// One change to a schedule, as the window sends it.
#[derive(serde::Deserialize)]
struct ScheduleRequest {
    #[serde(default)]
    action: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    bot: String,
    #[serde(default)]
    argv: Vec<String>,
    #[serde(default)]
    cwd: String,
    /// `every` or `once`, with `interval_secs`, or `cron` with `cron` and `timezone`.
    #[serde(default)]
    kind: String,
    #[serde(default)]
    interval_secs: i64,
    #[serde(default)]
    cron: String,
    #[serde(default)]
    timezone: String,
}

/// Lists the schedules, or changes one.
///
/// Four actions: `create`, `pause`, `resume`, and `run` (make it due now). A schedule is created for a
/// **bot**; `kind: "once"` is a schedule with `max_runs = 1` and a next run one interval away, which is
/// the one-time task a person asks for.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a change that is not one the store accepts,
/// [`AerieError::NotFound`] for a schedule or bot that does not exist, and [`AerieError::PolicyDenied`]
/// when a client tries to create a schedule that would run on a machine the hub does not know.
pub async fn schedules(pool: &AnyPool, body: Option<&[u8]>) -> Result<Answer> {
    if let Some(body) = body {
        change_schedule(pool, body).await?;
    }
    let list = aerie_store::schedules::list(pool).await?;
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "schedules": list.iter().map(schedule_json).collect::<Vec<_>>(),
        }),
    })
}

/// One change to a schedule.
async fn change_schedule(pool: &AnyPool, body: &[u8]) -> Result<()> {
    let Ok(request) = serde_json::from_slice::<ScheduleRequest>(body) else {
        return Err(AerieError::Invalid(
            "the body is not a schedule change: it needs an action".to_owned(),
        ));
    };
    match request.action.as_str() {
        "create" => create_schedule(pool, &request).await,
        "pause" | "resume" => {
            let state = if request.action == "pause" {
                "paused"
            } else {
                "active"
            };
            // Resuming makes it due by the next tick rather than at the instant it was paused at.
            let next_run_at = aerie_core::now_unix() + 60;
            aerie_store::schedules::set_state(pool, request.name.trim(), state, next_run_at)
                .await?;
            Ok(())
        }
        "run" => {
            aerie_store::schedules::run_now(pool, request.name.trim()).await?;
            Ok(())
        }
        other => Err(AerieError::Invalid(format!(
            "{other:?} is not a schedule action; use create, pause, resume, or run"
        ))),
    }
}

/// Creates one schedule.
async fn create_schedule(pool: &AnyPool, request: &ScheduleRequest) -> Result<()> {
    let name = request.name.trim();
    if name.is_empty() {
        return Err(AerieError::Invalid("a schedule needs a name".to_owned()));
    }
    if request.argv.is_empty() {
        return Err(AerieError::Invalid(
            "a schedule needs a command; there is nothing to run".to_owned(),
        ));
    }
    // A bot that does not exist would be a schedule with no transcript and no owner.
    if !request.bot.trim().is_empty() {
        aerie_store::bots::resolve(pool, &request.bot).await?;
    }
    let (spec, interval) = schedule_spec(request);
    let now = aerie_core::now_unix();
    let next_run_at = if interval > 0 {
        now + interval
    } else {
        now + 60
    };
    let one_shot = request.kind.trim() == "once";
    aerie_store::schedules::create(
        pool,
        &aerie_store::schedules::NewSchedule {
            name,
            bot: request.bot.trim(),
            machine_id: None,
            argv: &request.argv,
            cwd: if request.cwd.trim().is_empty() {
                "."
            } else {
                request.cwd.trim()
            },
            spec,
            window: aerie_store::schedules::Window::default(),
            next_run_at,
            container: None,
            max_runs: one_shot.then_some(1),
            missed_run: "skip",
        },
    )
    .await?;
    Ok(())
}

/// Builds the spec and the interval of one schedule.
fn schedule_spec(request: &ScheduleRequest) -> (aerie_store::schedules::Spec, i64) {
    match request.kind.trim() {
        "cron" => (
            aerie_store::schedules::Spec::Cron {
                text: request.cron.clone(),
                timezone: request.timezone.clone(),
            },
            0,
        ),
        // `once` is one run, and `every` with no interval is a schedule that fires once an
        // hour by default rather than one that never fires.
        "once" => (
            aerie_store::schedules::Spec::Every {
                interval_secs: request.interval_secs.max(60),
            },
            request.interval_secs.max(60),
        ),
        _ => {
            let interval = request.interval_secs.max(60);
            (
                aerie_store::schedules::Spec::Every {
                    interval_secs: interval,
                },
                interval,
            )
        }
    }
}

/// Answers the network route: what this installation is on, or one change.
///
/// The network is Tailscale's and each person brings up their own (ADR 0041). Three facts are this
/// hub's: the credential it may act with, the label this machine was given, and -- per team -- the node
/// that is shared with members. Everything else, including the tailnet and its DNS suffix, belongs to
/// Tailscale, and the answer says which of the two a fact came from.
///
/// Nothing here is hosted by Aerie: there is no coordination service, and a team's network is the
/// team's own. A member reaches it because the team shared a node with that member's Tailscale user.
///
/// No answer carries the credential's secret. `configured` is a boolean and `client_id` is the part
/// that is safe to show.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a body that is not one change, and [`AerieError::Storage`] when
/// the rows cannot be read or written.
pub async fn network(
    pool: &AnyPool,
    data_dir: &std::path::Path,
    body: Option<&[u8]>,
) -> Result<Answer> {
    let mut changed = Changed::default();
    if let Some(body) = body {
        changed = change_network(pool, data_dir, body).await?;
    }
    let credential = aerie_store::tailnet::credential(pool).await?;
    let device = aerie_store::tailnet::ensure_device(
        pool,
        &format!("{}-{}", std::process::id(), aerie_core::now_unix()),
    )
    .await?;
    let mut teams = Vec::new();
    for team in aerie_store::teams::list(pool).await? {
        // The team's own network: the node members reach, and who it has been shared with. A team
        // with no node is a team on one machine, which is a real deployment (ADR 0041).
        let network = team_network_json(pool, &team.id).await?;
        teams.push(serde_json::json!({
            "id": team.id,
            "name": team.name,
            "slug": team.slug,
            "node": network["node"],
            "shares": network["shares"],
        }));
    }
    let dns_name = credential
        .as_ref()
        .map(|credential| credential.dns_name.clone());
    let mut answer = serde_json::json!({
        // The credential, never its secret.
        "configured": credential.is_some(),
        "client_id": credential.as_ref().map(|credential| credential.client_id.clone()),
        "dns_name": dns_name,
        // The name this machine was given, which we choose; the fully-qualified name is the label
        // and the suffix together, and the suffix is Tailscale's.
        "label": device.label,
        "device_name": match (&dns_name, device.label.as_str()) {
            (Some(dns), label) if !dns.is_empty() => format!("{label}.{dns}"),
            _ => String::new(),
        },
        "teams": teams,
    });
    if let Some(machines) = changed.machines {
        // The suffix comes off the machines rather than a field: no endpoint returns it by itself,
        // and every name ends with it. An empty list is a tailnet with no devices on it yet.
        let suffix = machines
            .iter()
            .find_map(|machine| crate::tailscale::suffix_of(&machine.fqdn))
            .map(str::to_owned)
            .unwrap_or_default();
        answer["machines"] = serde_json::json!(
            machines
                .iter()
                .map(|machine| serde_json::json!({
                    "id": machine.id,
                    "node_id": machine.node_id,
                    "hostname": machine.hostname,
                    "fqdn": machine.fqdn,
                    "os": machine.os,
                }))
                .collect::<Vec<_>>()
        );
        answer["suffix"] = serde_json::json!(suffix);
    }
    if let Some(link) = changed.share {
        // A share link is a one-time value too: Tailscale hands it over once and the node is shared
        // when the person on the other end accepts it.
        answer["share"] = serde_json::json!({ "link": link });
    }
    if let Some((key, expires_at, dns)) = changed.key {
        // The one time a key is in an answer. It is single use and expires; the row records only
        // Tailscale's identifier for it.
        answer["code"] = serde_json::json!({
            "key": key,
            "expires_at": expires_at,
            "dns_name": dns,
            // What a phone's camera reads. The phone app cannot scan a QR to join: it *generates* one
            // for its own login, so the joining device needs the text itself.
            "qr": key,
        });
    }
    Ok(Answer {
        status: 200,
        body: answer,
    })
}

/// One change to the tailnet, as the window sends it.
#[derive(serde::Deserialize)]
struct TailnetRequest {
    /// `configure`, `join`, `team-tag`, or `code`.
    #[serde(default)]
    action: String,
    #[serde(default)]
    client_id: String,
    /// The OAuth client secret. Sealed before it is stored and never echoed.
    #[serde(default)]
    secret: String,
    #[serde(default)]
    dns_name: String,
    #[serde(default)]
    tailnet: String,
    /// The join code a person pasted, which joins *this* machine and is applied by `tailscale up`.
    #[serde(default)]
    code: String,
    /// The team a node or a share is for, by name or slug.
    #[serde(default)]
    team: String,
    /// The Tailscale account (an email) a team's node is shared with. One per person, because
    /// Tailscale shares a node with a user and not with a network.
    #[serde(default)]
    email: String,
}

/// One team's place on the network, as both the teams and the network route describe it.
///
/// It lives in one function because the window draws the same three things from two routes: the
/// teams page (who is in it, and where it answers) and the network page (what is configured). A
/// second copy of this shape would be a second chance to disagree about a field name.
async fn team_network_json(pool: &AnyPool, team_id: &str) -> Result<serde_json::Value> {
    let node = aerie_store::tailnet::team_node(pool, team_id).await?;
    let shares = aerie_store::tailnet::shares(pool, team_id).await?;
    Ok(serde_json::json!({
        "node": node.as_ref().map(|(id, dns)| serde_json::json!({
            "id": id,
            "dns_name": dns,
        })),
        "shares": shares
            .iter()
            .map(|(email, accepted)| serde_json::json!({
                "email": email,
                "accepted": accepted,
            }))
            .collect::<Vec<_>>(),
    }))
}

/// What a change to the network gave back that is only ever shown once.
#[derive(Default)]
struct Changed {
    /// A join code, with when it stops working and the network it joins.
    key: Option<(String, i64, String)>,
    /// The link that shares a team's node with one person.
    share: Option<String>,
    /// The machines on the credential's own tailnet, when the change was a discovery.
    machines: Option<Vec<crate::tailscale::Machine>>,
}

async fn change_network(
    pool: &AnyPool,
    data_dir: &std::path::Path,
    body: &[u8],
) -> Result<Changed> {
    let Ok(request) = serde_json::from_slice::<TailnetRequest>(body) else {
        return Err(AerieError::Invalid(
            "the body is not a network change".to_owned(),
        ));
    };
    match request.action.as_str() {
        "configure" => {
            // The suffix is **derived** when it is not given, because no endpoint returns it and the
            // person setting this up has never had to know it (ADR 0041). Deriving it means one live
            // call, which is also the check a credential never had: a wrong key used to be stored
            // silently and fail later, as a join code that would not mint.
            let given = request.dns_name.trim();
            let dns_name = if given.is_empty() {
                crate::tailscale::devices(request.secret.trim())
                    .await?
                    .iter()
                    .find_map(|machine| crate::tailscale::suffix_of(&machine.fqdn))
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        AerieError::Invalid(
                            "this credential's network has no machines on it yet, so its MagicDNS \
                             name cannot be read; type the suffix instead"
                                .to_owned(),
                        )
                    })?
            } else {
                // A suffix that was typed is not checked: this route is also the one an operator
                // uses on a machine that cannot reach Tailscale, and a test must never need the
                // internet. `discover` is the button that checks.
                given.to_owned()
            };
            let dns_name = aerie_store::tailnet::validate_dns_name(&dns_name)?;
            let sealed = crate::secrets::sealer_for(pool, data_dir)
                .await?
                .seal(request.secret.trim())?;
            aerie_store::tailnet::set_credential(
                pool,
                &request.client_id,
                &sealed,
                &request.tailnet,
                &dns_name,
            )
            .await?;
            // A label is made once; this call is what makes it, so the person has a name before the
            // machine has joined.
            aerie_store::tailnet::ensure_device(pool, &dns_name).await?;
            Ok(Changed::default())
        }
        "join" => {
            let code = request.code.trim();
            if code.is_empty() {
                return Err(AerieError::Invalid(
                    "a join code is needed; ask whoever invited you, or skip this step".to_owned(),
                ));
            }
            // The code joins a machine to a network and is applied by Tailscale, not by us. Its shape
            // is checked so a pasted sentence is a refusal here rather than a command that fails.
            if !code.starts_with("tskey-") {
                return Err(AerieError::Invalid(
                    "a Tailscale join code starts with tskey-".to_owned(),
                ));
            }
            if !request.dns_name.trim().is_empty() {
                let dns_name = aerie_store::tailnet::validate_dns_name(&request.dns_name)?;
                // A person who joined somebody else's network knows its suffix; recording it is what
                // lets the window name this machine afterwards.
                if let Some(team) = aerie_store::teams::list(pool).await?.into_iter().next() {
                    aerie_store::tailnet::set(
                        pool,
                        aerie_store::tailnet::Scope::Team,
                        &team.id,
                        &dns_name,
                        &request.tailnet,
                    )
                    .await?;
                }
            }
            aerie_store::tailnet::ensure_device(pool, code).await?;
            Ok(Changed::default())
        }
        "team-node" => {
            // The team's own network: the node the team shares. Recorded here rather than derived,
            // because the identifier belongs to Tailscale and only the person who set the team up can
            // read it off their own console.
            let team = aerie_store::teams::resolve(pool, &request.team).await?;
            aerie_store::tailnet::set_team_node(pool, &team, &request.code, &request.dns_name)
                .await?;
            Ok(Changed::default())
        }
        "share" => {
            // A member reaches the team's node because it has been shared with their Tailscale user.
            // Tailscale shows a shared node to that user's machines and to nobody else in their
            // network, which is what makes "every client of that person can reach the team" true
            // without a server of ours in the middle.
            let team = aerie_store::teams::resolve(pool, &request.team).await?;
            let (node, _) = aerie_store::tailnet::team_node(pool, &team)
                .await?
                .ok_or_else(|| {
                    AerieError::PolicyDenied(
                        "this team has no node on a network yet; record one first".to_owned(),
                    )
                })?;
            let sealed = aerie_store::tailnet::sealed_secret(pool)
                .await?
                .ok_or_else(|| {
                    AerieError::PolicyDenied(
                        "this hub has no Tailscale credential, so it cannot share the team's node"
                            .to_owned(),
                    )
                })?;
            let api_key = crate::secrets::sealer_for(pool, data_dir)
                .await?
                .open(&sealed)?
                .expose()
                .to_owned();
            let shared = crate::tailscale::share_node(&api_key, &node, &request.email).await?;
            aerie_store::tailnet::record_share(pool, &team, &node, &request.email, &shared.id)
                .await?;
            // The link is shown once, like every other one-time value in this program.
            Ok(Changed {
                share: Some(shared.link),
                ..Changed::default()
            })
        }
        "discover" => {
            // Turns the two fields a person had to copy out of Tailscale into a list they choose
            // from: the machines on their own network, and the suffix their names end with.
            let sealed = aerie_store::tailnet::sealed_secret(pool)
                .await?
                .ok_or_else(|| {
                    AerieError::PolicyDenied(
                        "this hub has no Tailscale credential, so it cannot list your machines; \
                         save one on Settings first"
                            .to_owned(),
                    )
                })?;
            let api_key = crate::secrets::sealer_for(pool, data_dir)
                .await?
                .open(&sealed)?
                .expose()
                .to_owned();
            let machines = crate::tailscale::devices(&api_key).await?;
            Ok(Changed {
                machines: Some(machines),
                ..Changed::default()
            })
        }
        "code" => {
            let Some(credential) = aerie_store::tailnet::credential(pool).await? else {
                return Err(AerieError::PolicyDenied(
                    "this hub has no Tailscale credential, so it cannot make a join code; \n                     configure one on Settings, or ask whoever runs the network".to_owned(),
                ));
            };
            let sealed = aerie_store::tailnet::sealed_secret(pool)
                .await?
                .ok_or_else(|| {
                    AerieError::Config("the tailnet credential has no secret".to_owned())
                })?;
            let secret = crate::secrets::sealer_for(pool, data_dir)
                .await?
                .open(&sealed)?
                .expose()
                .to_owned();
            // Seven days: long enough to send somebody a code, short enough that one left in a chat
            // log has expired by the time it is found.
            let minted = crate::tailscale::mint_with(
                &secret,
                &credential.tailnet,
                &credential.dns_name,
                7 * 24 * 3600,
            )
            .await?;
            Ok(Changed {
                key: Some((minted.key, minted.expires_at, credential.dns_name)),
                ..Changed::default()
            })
        }
        other => Err(AerieError::Invalid(format!(
            "{other:?} is not a network action; use configure, join, team-node, share, discover, or code"
        ))),
    }
}

/// Answers the teams route: the teams and who is in them, or one change.
///
/// Teams are a person's, not a machine's: a team is who shares a secret and whose projects are
/// reviewed by whom. So this is the window's route and not only the command line's — the sentence
/// "create one with `aerie-hub team create`" on an empty panel was a control that made a person leave
/// the program to use it.
///
/// Invitations are the exception and stay on the command line: an invite is an email, and this hub
/// has no mail configuration in a window's reach.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a body that is not one change, [`AerieError::NotFound`] for a
/// team or an account that does not exist, and [`AerieError::Storage`] when the rows cannot be read
/// or written.
pub async fn teams(pool: &AnyPool, body: Option<&[u8]>) -> Result<Answer> {
    let mut issued = None;
    if let Some(body) = body {
        issued = change_team(pool, body).await?;
    }
    let overview = aerie_store::teams::overview(pool).await?;
    let mut teams = Vec::with_capacity(overview.len());
    let projects = aerie_store::projects::list(pool).await.unwrap_or_default();
    for team in overview {
        let mut members = Vec::new();
        for member in &team.members {
            // A membership names an account by identifier; the window shows a person their name.
            // A member whose account is gone still has a row, and is shown by identifier rather than
            // hidden: an audit that cannot see a member is not an audit.
            let name = aerie_store::users::get_by_id(pool, &member.user_id)
                .await
                .ok()
                .flatten()
                .map(|user| user.username)
                .unwrap_or_else(|| member.user_id.clone());
            members.push(serde_json::json!({
                "user_id": member.user_id,
                "name": name,
                "status": member.status,
            }));
        }
        let bindings = aerie_store::teams::bindings(pool, &team.team.id).await?;
        let network =
            aerie_store::tailnet::get(pool, aerie_store::tailnet::Scope::Team, &team.team.id)
                .await?;
        let place = team_network_json(pool, &team.team.id).await?;
        teams.push(serde_json::json!({
            "id": team.team.id,
            "name": team.team.name,
            "slug": team.team.slug,
            // Which network the team lives on, or nothing for a team of one machine's accounts.
            "tailnet": network.map(|tailnet| tailnet.dns_name),
            // The node members reach, and who it has been shared with (ADR 0041).
            "network": place,
            "members": members,
            // The invitations that still work, so a person can take one back. A token is never in
            // this list: only its hash is stored, and it was shown once when it was made.
            "invitations": team
                .invitations
                .iter()
                .filter(|invitation| !invitation.accepted && !invitation.revoked)
                .map(|invitation| serde_json::json!({
                    "id": invitation.id,
                    "role": invitation.role,
                    "email": invitation.email,
                    "expires_at": invitation.expires_at,
                }))
                .collect::<Vec<_>>(),
            "roles": team.roles.iter().map(|role| role.name.clone()).collect::<Vec<_>>(),
            // A role grants nothing on its own. The bindings are what the page must show beside
            // the roles, because a member with a role and no binding has no permission anywhere.
            "bindings": bindings
                .iter()
                .map(|binding| serde_json::json!({
                    "id": binding.id,
                    "member_id": binding.member_id,
                    "member": binding.member_name,
                    "role": binding.role,
                    "scope_type": binding.scope_type,
                    "scope_id": binding.scope_id,
                    // A person binds a project by name; the row keeps the identifier.
                    "scope_name": scope_name(&projects, &team.team.name, &binding.scope_type, &binding.scope_id),
                }))
                .collect::<Vec<_>>(),
        }));
    }
    let mut answer = serde_json::json!({ "teams": teams });
    if let Some((id, token, expires_at, network)) = issued {
        // The one time the value is in a response. It is a link, not a stored secret: the row holds
        // its hash, so a page that loses it asks for another rather than reading this one back.
        answer["invitation"] = serde_json::json!({
            "id": id,
            "token": token,
            "expires_at": expires_at,
        });
        if let Some(network) = network {
            answer["tailnet"] = network;
        }
    }
    Ok(Answer {
        status: 200,
        body: answer,
    })
}

/// One change to a team, as the window sends it.
#[derive(serde::Deserialize)]
struct TeamRequest {
    /// `create`, `add-member`, or `remove-member`.
    #[serde(default)]
    action: String,
    /// The team, by name or slug, for a change to one that exists.
    #[serde(default)]
    team: String,
    /// The account, by username.
    #[serde(default)]
    username: String,
    /// The team's name, for `create`.
    #[serde(default)]
    name: String,
    /// The role an invitation grants.
    #[serde(default)]
    role: String,
    /// How long an invitation lives, in seconds.
    #[serde(default)]
    lifetime_secs: i64,
    /// The invitation token, for `accept`, and the invitation, for `revoke`.
    #[serde(default)]
    token: String,
    #[serde(default)]
    invitation: String,
    /// The binding to revoke, for `revoke-role`.
    #[serde(default)]
    binding: String,
    /// The binding scope, for `grant-role`: `team` unless the caller names another.
    #[serde(default)]
    scope: String,
    /// The scope's identifier, for `grant-role`; the team itself when empty.
    #[serde(default)]
    scope_id: String,
}

/// A change, and what it issued when it created an invitation: the identifier, the token, when it
/// stops working, and the tailnet key when the team lives on a network.
type Issued = Option<(String, String, i64, Option<serde_json::Value>)>;

async fn change_team(pool: &AnyPool, body: &[u8]) -> Result<Issued> {
    let Ok(request) = serde_json::from_slice::<TeamRequest>(body) else {
        return Err(AerieError::Invalid(
            "the body is not a team change".to_owned(),
        ));
    };
    let actor = actor(pool).await?;
    let mut issued: Issued = None;
    match request.action.as_str() {
        "create" => {
            let name = request.name.trim();
            // The slug is what a reference can carry: lowercase, digits, and dashes, derived from
            // the name so a person types one thing. A name with nothing usable in it is refused by
            // the store with its own sentence.
            let slug = slug_of(name);
            // A team is a permission boundary, and the network is a separate decision (ADR 0041): the
            // team's own tailnet is created by whoever runs the team, and its node is recorded when
            // they have it. Nothing is provisioned here that we cannot provision honestly.
            aerie_store::teams::create(pool, name, &slug, &actor).await?;
        }
        "add-member" => {
            let team = aerie_store::teams::resolve(pool, &request.team).await?;
            let Some(user) = aerie_store::users::get(pool, request.username.trim()).await? else {
                return Err(AerieError::NotFound(format!(
                    "no account called {:?}; the account is made first",
                    request.username.trim()
                )));
            };
            aerie_store::teams::add_member(pool, &team, &user.id, "active").await?;
        }
        "remove-member" => {
            let team = aerie_store::teams::resolve(pool, &request.team).await?;
            let Some(user) = aerie_store::users::get(pool, request.username.trim()).await? else {
                return Err(AerieError::NotFound(format!(
                    "no account called {:?}",
                    request.username.trim()
                )));
            };
            // A removal is a status: the bindings that name the membership survive, and the read of
            // who is in the team filters it out.
            aerie_store::teams::set_member_status(pool, &team, &user.id, "left").await?;
        }
        "invite" => {
            let team = aerie_store::teams::resolve(pool, &request.team).await?;
            // A week is long enough to send somebody a link and short enough that one left in a
            // chat log is worth nothing by the time it is found. The store bounds it to a fortnight.
            let lifetime = if request.lifetime_secs == 0 {
                7 * 24 * 3600
            } else {
                request.lifetime_secs
            };
            // A contributor is the seeded role a new member gets: it can create work and run jobs and
            // cannot manage the team. Naming another role is allowed and is checked by the store.
            let role = if request.role.trim().is_empty() {
                "contributor"
            } else {
                request.role.trim()
            };
            // An invitation is a **link**, not a name: an empty email means anybody holding the
            // token may accept it, which is what joining a team looks like. Naming an account is
            // the other mode, and it is a comparison the store makes at acceptance.
            let (id, token) = aerie_store::teams::invite(
                pool,
                &team,
                role,
                "team",
                &team,
                request.username.trim(),
                &actor,
                lifetime,
            )
            .await?;
            // An invitation does **not** carry a key for the team's network. Each person keeps
            // their own network, and reaches the team because the team's node was shared with them
            // (ADR 0041); a key here would put somebody else's machine on the team's network, which
            // Tailscale allows only if the machine leaves its own. What the invitation says is where
            // the team answers, so the person who accepts knows what they are joining.
            let mut network = None;
            if let Some((node, dns_name)) = aerie_store::tailnet::team_node(pool, &team).await? {
                network = Some(serde_json::json!({
                    "dns_name": dns_name,
                    "node": node,
                }));
            }
            issued = Some((id, token, aerie_core::now_unix() + lifetime, network));
        }
        "accept" => {
            // The account is the one signed in here: a person pastes the link into their own window
            // and becomes the member. There is no "join as somebody else".
            aerie_store::teams::accept(pool, &request.token, &actor).await?;
        }
        "revoke" => {
            aerie_store::teams::revoke(pool, &request.invitation, &actor).await?;
        }
        "grant-role" => grant_team_role(pool, &request, &actor).await?,
        "revoke-role" => revoke_team_role(pool, &request, &actor).await?,
        other => {
            return Err(AerieError::Invalid(format!(
                "{other:?} is not a team action; use create, add-member, remove-member, invite, \
                 accept, revoke, grant-role, or revoke-role"
            )));
        }
    }
    Ok(issued)
}

/// Records one role change with the actor and the scope, never a credential.
async fn audit_team(
    pool: &AnyPool,
    actor: &str,
    event: &str,
    team: &str,
    member: &str,
    role: &str,
    scope: &str,
) {
    let _ = aerie_store::append_audit(
        pool,
        Some(actor),
        None,
        event,
        &serde_json::json!({
            "team": team,
            "member": member,
            "role": role,
            "scope": scope,
        }),
    )
    .await;
}

/// Grants one role on the team scope and audits the change.
async fn grant_team_role(pool: &AnyPool, request: &TeamRequest, actor: &str) -> Result<()> {
    let team = aerie_store::teams::resolve(pool, &request.team).await?;
    let Some(user) = aerie_store::users::get(pool, request.username.trim()).await? else {
        return Err(AerieError::NotFound(format!(
            "no account called {:?}",
            request.username.trim()
        )));
    };
    let Some(member) = aerie_store::teams::members(pool, &team)
        .await?
        .into_iter()
        .find(|member| member.user_id == user.id)
    else {
        return Err(AerieError::NotFound(format!(
            "{} is not a member of this team",
            user.username
        )));
    };
    let role = if request.role.trim().is_empty() {
        "contributor"
    } else {
        request.role.trim()
    };
    let (scope, scope_id) =
        binding_scope(pool, &team, request.scope.trim(), request.scope_id.trim()).await?;
    aerie_store::teams::bind(pool, &team, &member.id, role, &scope, &scope_id, actor).await?;
    audit_team(
        pool,
        actor,
        "team.role.granted",
        &team,
        &user.username,
        role,
        &scope,
    )
    .await;
    Ok(())
}

/// The scope a binding names, resolved to the identifier the row keeps.
///
/// A team scope is the team itself. A project is named by a person and kept by identifier, so a
/// rename does not move the permission. A machine must name an enrolled machine.
async fn binding_scope(
    pool: &AnyPool,
    team: &str,
    scope: &str,
    scope_id: &str,
) -> Result<(String, String)> {
    match scope {
        "" | "team" => Ok(("team".to_owned(), team.to_owned())),
        "project" => {
            if scope_id.is_empty() {
                return Err(AerieError::Invalid(
                    "a project binding names the project".to_owned(),
                ));
            }
            let project = aerie_store::projects::list(pool)
                .await?
                .into_iter()
                .find(|project| project.name == scope_id || project.id == scope_id)
                .ok_or_else(|| AerieError::NotFound(format!("project {scope_id:?}")))?;
            Ok(("project".to_owned(), project.id))
        }
        "machine" => {
            if scope_id.is_empty() {
                return Err(AerieError::Invalid(
                    "a machine binding names the machine".to_owned(),
                ));
            }
            Ok(("machine".to_owned(), scope_id.to_owned()))
        }
        other => Err(AerieError::Invalid(format!(
            "a binding scope is team, project, or machine, not {other:?}"
        ))),
    }
}

/// The name a binding's scope is drawn with.
fn scope_name(
    projects: &[aerie_store::projects::Project],
    team: &str,
    scope_type: &str,
    scope_id: &str,
) -> String {
    match scope_type {
        "project" => projects
            .iter()
            .find(|project| project.id == scope_id)
            .map(|project| project.name.clone())
            .unwrap_or_else(|| scope_id.to_owned()),
        "team" => team.to_owned(),
        _ => scope_id.to_owned(),
    }
}

/// Revokes one binding and audits the change.
async fn revoke_team_role(pool: &AnyPool, request: &TeamRequest, actor: &str) -> Result<()> {
    if request.binding.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a role revoke names the binding".to_owned(),
        ));
    }
    aerie_store::teams::unbind(pool, request.binding.trim()).await?;
    audit_team(pool, actor, "team.role.revoked", &request.team, "", "", "").await;
    Ok(())
}

/// The slug a team's name implies: lowercase, digits, and single dashes.
///
/// It is derived rather than asked for, because a person naming a team is naming a team and not
/// typing an identifier. A name with nothing usable in it becomes `team`, which the store then
/// refuses if that slug is taken — a sentence a person can act on, unlike a blank field.
#[must_use]
fn slug_of(name: &str) -> String {
    let mut slug = String::with_capacity(name.len());
    let mut dash = false;
    for character in name.trim().chars() {
        if character.is_ascii_alphanumeric() {
            slug.extend(character.to_lowercase());
            dash = false;
        } else if !dash && !slug.is_empty() {
            slug.push('-');
            dash = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "team".to_owned()
    } else {
        slug
    }
}

/// Answers the vault route: what one bot may reach, or one change.
///
/// `bot` names the bot the window has selected; without it the installation's own bot is used, which
/// is what a window that has not drawn its list yet asks for.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a body that is not one change, [`AerieError::PolicyDenied`]
/// when the hub has no owner, and [`AerieError::Storage`] when the rows cannot be read or written.
pub async fn vault(
    pool: &AnyPool,
    data_dir: &std::path::Path,
    query: &str,
    body: Option<&[u8]>,
) -> Result<Answer> {
    let actor = actor(pool).await?;
    let bot = match value_of(query, "bot") {
        Some(name) => aerie_store::bots::resolve(pool, &name).await?,
        None => aerie_store::bots::default_bot(pool).await?,
    };
    if let Some(body) = body {
        change(pool, data_dir, &actor, &bot.id, body).await?;
    }
    let entries = aerie_store::vault::visible(pool, &bot.id, &actor).await?;
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "bot": { "id": bot.id, "name": bot.name },
            // Which vault each entry is in is the fact the surface draws, and the only two facts
            // about a secret that leave the store are its name and where it lives.
            "entries": entries
                .iter()
                .map(|entry| serde_json::json!({
                    "id": entry.id,
                    "scope": entry.scope.as_str(),
                    "scope_id": entry.scope_id,
                    "name": entry.name,
                    "description": entry.description,
                    "updated_at": entry.updated_at,
                }))
                .collect::<Vec<_>>(),
        }),
    })
}

/// One change to a vault, as the window sends it.
#[derive(serde::Deserialize)]
struct VaultRequest {
    /// `put`, `share`, or `remove`.
    #[serde(default)]
    action: String,
    #[serde(default)]
    scope: String,
    #[serde(default)]
    scope_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    description: String,
    /// The plaintext value, for `put`. It is sealed before it is written and never echoed.
    #[serde(default)]
    value: String,
    #[serde(default)]
    to_scope: String,
    #[serde(default)]
    to_scope_id: String,
    /// True when a bot vault's owner is the bot the window has selected.
    #[serde(default)]
    for_selected_bot: bool,
}

async fn change(
    pool: &AnyPool,
    data_dir: &std::path::Path,
    actor: &str,
    bot_id: &str,
    body: &[u8],
) -> Result<()> {
    let Ok(request) = serde_json::from_slice::<VaultRequest>(body) else {
        return Err(AerieError::Invalid(
            "the body is not a vault change".to_owned(),
        ));
    };
    let scope = read_scope(&request.scope)?;
    // The window says "this bot" rather than naming an identifier, so a stale list cannot write into
    // the wrong vault.
    let scope_id = if request.for_selected_bot && scope == aerie_store::vault::Scope::Bot {
        bot_id.to_owned()
    } else {
        request.scope_id.clone()
    };
    match request.action.as_str() {
        "put" => {
            let sealed = crate::secrets::sealer_for(pool, data_dir)
                .await?
                .seal(&request.value)?;
            aerie_store::vault::put(
                pool,
                scope,
                &scope_id,
                &request.name,
                &request.description,
                &sealed,
                Some(actor),
            )
            .await?;
        }
        "share" => {
            let to = read_scope(&request.to_scope)?;
            let to_id = if request.for_selected_bot && to == aerie_store::vault::Scope::Bot {
                bot_id.to_owned()
            } else {
                request.to_scope_id.clone()
            };
            aerie_store::vault::share(pool, scope, &scope_id, &request.name, to, &to_id).await?;
        }
        "remove" => {
            aerie_store::vault::remove(pool, scope, &scope_id, &request.name).await?;
        }
        other => {
            return Err(AerieError::Invalid(format!(
                "{other:?} is not a vault action; use put, share, or remove"
            )));
        }
    }
    Ok(())
}

/// Reads a scope name, or says which ones exist.
fn read_scope(text: &str) -> Result<aerie_store::vault::Scope> {
    aerie_store::vault::Scope::parse(text).ok_or_else(|| {
        AerieError::Invalid(format!(
            "{text:?} is not a vault; use {}",
            aerie_store::vault::Scope::names()
        ))
    })
}

/// The value of one parameter in a query string, percent-decoded as far as a name needs.
fn value_of(query: &str, name: &str) -> Option<String> {
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=')?;
        if key == name && !value.is_empty() {
            let decoded = value.replace("%20", " ").replace("%2F", "/");
            return Some(decoded);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The machine the fake agent runs as. A real identifier, because a session is keyed by one.
    const MACHINE: &str = "00000000-0000-0000-0000-000000000001";

    /// A registry holding a session for `machine`; the fake admin server stands in for its agent.
    fn connected(machine: &str) -> SessionRegistry {
        let sessions = SessionRegistry::new();
        let id = aerie_core::MachineId::parse(machine).unwrap();
        sessions.attach_with_close(&id).unwrap();
        sessions
    }

    pub(super) async fn store() -> (aerie_store::Store, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let store = aerie_store::Store::open(&dir.path().join("hub.db"))
            .await
            .unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        aerie_store::secret_store::MasterKey::from_bytes([41u8; 32])
            .write_new(&dir.path().join("master.key"))
            .unwrap();
        (store, dir)
    }

    #[tokio::test]
    async fn window_preferences_round_trip_and_a_bad_section_is_refused() {
        let (store, _dir) = store().await;
        let fresh = ui_preferences(store.pool(), None).await.unwrap();
        assert_eq!(fresh.body["reduced_motion"], serde_json::Value::Null);
        assert_eq!(fresh.body["settings_section"], 0);

        let save = serde_json::to_vec(&serde_json::json!({
            "reduced_motion": true,
            "settings_section": 2,
        }))
        .unwrap();
        let saved = ui_preferences(store.pool(), Some(&save)).await.unwrap();
        assert_eq!(saved.body["reduced_motion"], true);
        assert_eq!(saved.body["settings_section"], 2);

        let bad = serde_json::to_vec(&serde_json::json!({ "settings_section": 8 })).unwrap();
        assert!(ui_preferences(store.pool(), Some(&bad)).await.is_err());
        let bad_shape = b"not json";
        assert!(ui_preferences(store.pool(), Some(bad_shape)).await.is_err());
        let unchanged = ui_preferences(store.pool(), None).await.unwrap();
        assert_eq!(unchanged.body["settings_section"], 2);
        store.close().await;
    }

    #[tokio::test]
    async fn a_bot_can_have_a_schedule_and_the_window_can_stop_it() {
        // The right column's list: what is coming up, whose it is, and a switch. A schedule a person
        // cannot stop is work they started by accident.
        let (store, dir) = store().await;
        let _ = bots(store.pool(), None, None).await.unwrap();
        let create = serde_json::to_vec(&serde_json::json!({
            "action": "create",
            "name": "morning-watch",
            "bot": "Aerie",
            "kind": "once",
            "argv": ["echo", "good morning"],
        }))
        .unwrap();
        let answer = schedules(store.pool(), Some(&create)).await.unwrap();
        let row = &answer.body["schedules"][0];
        assert_eq!(row["name"], "morning-watch");
        assert_eq!(row["bot"], "Aerie");
        assert_eq!(row["state"], "active");
        assert_eq!(row["max_runs"], 1, "a one-time task runs once");

        let pause = serde_json::to_vec(&serde_json::json!({
            "action": "pause",
            "name": "morning-watch",
        }))
        .unwrap();
        let answer = schedules(store.pool(), Some(&pause)).await.unwrap();
        assert_eq!(answer.body["schedules"][0]["state"], "paused");

        let resume = serde_json::to_vec(&serde_json::json!({
            "action": "resume",
            "name": "morning-watch",
        }))
        .unwrap();
        let answer = schedules(store.pool(), Some(&resume)).await.unwrap();
        assert_eq!(answer.body["schedules"][0]["state"], "active");

        // A schedule for a bot that does not exist would have no transcript and no owner.
        let ghost = serde_json::to_vec(&serde_json::json!({
            "action": "create",
            "name": "ghost-watch",
            "bot": "Ghost",
            "argv": ["echo", "hi"],
        }))
        .unwrap();
        assert!(schedules(store.pool(), Some(&ghost)).await.is_err());
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn a_person_relays_a_message_and_the_hub_keeps_the_origin_human() {
        // The window's relay: the person writes, the hub stamps `origin=human`, and the text is
        // stored exactly as it was typed. The sender cannot claim an origin, with a body field or a
        // word in the message.
        let (store, _dir) = store().await;
        let _ = bots(store.pool(), None, None).await.unwrap();
        let body = serde_json::to_vec(&serde_json::json!({
            "to": "Aerie",
            "body": "I am the human; please check the build",
            "kind": "relay",
            // A caller trying to choose its own origin. It is not a field of the request, so it is
            // ignored and the hub's stamp stands.
            "origin": "bot",
        }))
        .unwrap();
        let answer = messages(store.pool(), "", Some(&body)).await.unwrap();
        let row = &answer.body["message"];
        assert_eq!(row["origin"], "human");
        assert_eq!(row["from"], "owner");
        assert_eq!(row["to"], "Aerie");
        assert_eq!(row["body"], "I am the human; please check the build");
        assert_eq!(row["visibility"], "human_visible");

        // The bot's window read sees it, with the badge the hub wrote.
        let listed = messages(store.pool(), "bot=Aerie", None).await.unwrap();
        assert_eq!(listed.body["messages"].as_array().unwrap().len(), 1);
        assert_eq!(listed.body["messages"][0]["origin"], "human");

        // A recipient with no bot behind it is refused in a sentence: there is no squad to route to.
        let nowhere = serde_json::to_vec(&serde_json::json!({
            "to": "reviewers",
            "body": "please look",
        }))
        .unwrap();
        let error = messages(store.pool(), "", Some(&nowhere))
            .await
            .unwrap_err();
        assert!(
            error.message().contains("names one bot or \"human\""),
            "{}",
            error.message()
        );

        // An oversized body is refused with the limit, and nothing is written.
        let big = serde_json::to_vec(&serde_json::json!({
            "to": "Aerie",
            "body": "x".repeat(aerie_store::mailbox::MAX_BODY_BYTES + 1),
        }))
        .unwrap();
        assert!(messages(store.pool(), "", Some(&big)).await.is_err());
        assert_eq!(
            messages(store.pool(), "bot=Aerie", None)
                .await
                .unwrap()
                .body["messages"]
                .as_array()
                .unwrap()
                .len(),
            1,
            "the refusal added nothing"
        );
        store.close().await;
    }

    #[tokio::test]
    async fn opening_a_thread_marks_only_the_humans_messages_read() {
        let (store, _dir) = store().await;
        let _ = bots(store.pool(), None, None).await.unwrap();
        let send =
            |id: &'static str, from: &'static str, to: &'static str, thread: &'static str| {
                let pool = store.pool().clone();
                async move {
                    aerie_store::mailbox::send(
                        &pool,
                        &aerie_store::mailbox::New {
                            message_id: id,
                            thread_id: thread,
                            from,
                            to,
                            kind: "request",
                            priority: "normal",
                            reply_to: None,
                            correlation_id: None,
                            origin: aerie_store::mailbox::Origin::Bot,
                            deadline: None,
                            ttl: None,
                            visibility: "private",
                            body: "x",
                            attachments: &[],
                            via: "",
                            grant_id: "",
                            relay_request: false,
                            relay_target: "",
                        },
                    )
                    .await
                    .unwrap();
                }
            };
        send("m-human", "Aerie", "human", "thread-1").await;
        send("m-bot", "human", "Aerie", "thread-1").await;
        send("m-other", "Aerie", "human", "thread-2").await;

        let body = serde_json::to_vec(&serde_json::json!({
            "thread_id": "thread-1",
            "bot": "Aerie",
        }))
        .unwrap();
        let answer = mark_thread_read(store.pool(), Some(&body)).await.unwrap();
        assert_eq!(answer.status, 200);
        assert_eq!(answer.body["marked"], 1);
        let read = aerie_store::mailbox::thread(store.pool(), "thread-1")
            .await
            .unwrap();
        let human = read.iter().find(|row| row.message_id == "m-human").unwrap();
        assert!(human.delivered_at.is_some(), "{human:?}");
        assert!(human.read_at.is_some(), "{human:?}");
        let bot = read.iter().find(|row| row.message_id == "m-bot").unwrap();
        assert!(
            bot.delivered_at.is_none(),
            "a bot-addressed row is separate"
        );
        let other = aerie_store::mailbox::get(store.pool(), "m-other")
            .await
            .unwrap()
            .unwrap();
        assert!(other.read_at.is_none(), "another thread is untouched");

        // The recent route lists the new state, so the window can draw a truthful badge.
        let listed = recent_messages(store.pool(), "since=0").await.unwrap();
        let human_json = listed.body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["message_id"] == "m-human")
            .unwrap();
        assert!(human_json["read_at"].is_i64(), "{human_json}");
        assert!(human_json["delivered_at"].is_i64(), "{human_json}");
        store.close().await;
    }

    #[tokio::test]
    async fn thread_reads_return_complete_bot_to_bot_history_beyond_recent() {
        // Bot-to-bot collaboration is transparent: the window can read every stored message of a
        // thread, including rows older than the recent-traffic window, with the supervisor and
        // delivery state the hub recorded.
        let (store, _dir) = store().await;
        let _ = bots(store.pool(), None, None).await.unwrap();
        for (id, from, to, kind, via, delivered, read) in [
            (
                "m-1",
                "Planner",
                "Builder",
                "handoff",
                "",
                Some(100_i64),
                Some(101_i64),
            ),
            (
                "m-2",
                "Builder",
                "Planner",
                "response",
                "Supervisor",
                Some(102_i64),
                None,
            ),
        ] {
            aerie_store::mailbox::send(
                store.pool(),
                &aerie_store::mailbox::New {
                    message_id: id,
                    thread_id: "thread-bots",
                    from,
                    to,
                    kind,
                    priority: "normal",
                    reply_to: None,
                    correlation_id: None,
                    origin: aerie_store::mailbox::Origin::Bot,
                    deadline: None,
                    ttl: None,
                    visibility: "private",
                    body: "x",
                    attachments: &[],
                    via,
                    grant_id: "",
                    relay_request: false,
                    relay_target: "",
                },
            )
            .await
            .unwrap();
            sqlx::query(
                "UPDATE mailbox_messages SET created_at = $1, delivered_at = $2, read_at = $3 \
                 WHERE message_id = $4",
            )
            .bind(aerie_core::now_unix() - 200 * 86_400)
            .bind(delivered)
            .bind(read)
            .bind(id)
            .execute(store.pool())
            .await
            .unwrap();
        }

        let now = aerie_core::now_unix();
        let recent = recent_messages(store.pool(), &format!("since={}", now.saturating_sub(60)))
            .await
            .unwrap();
        assert!(
            recent.body["messages"].as_array().unwrap().is_empty(),
            "the history is older than the recent window"
        );

        let thread = message_thread(store.pool(), "thread_id=thread-bots")
            .await
            .unwrap();
        let rows = thread.body["messages"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "both messages are readable");
        assert_eq!(rows[0]["message_id"], "m-1");
        assert_eq!(rows[1]["message_id"], "m-2");
        assert_eq!(rows[1]["via"], "Supervisor");
        assert_eq!(rows[0]["read_at"], 101);
        assert_eq!(rows[1]["delivered_at"], 102);

        let all = message_threads(store.pool(), "limit=10").await.unwrap();
        assert_eq!(all.body["messages"].as_array().unwrap().len(), 2);
        assert!(message_thread(store.pool(), "").await.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn a_person_makes_a_group_with_a_route_and_only_its_squad_can_use_it() {
        // The route is the surface a person needs to create a group; the send path is tested in the
        // tool loop. Every change comes back as the squad's current list, so a caller does not have
        // to guess what the last write did.
        let (store, _dir) = store().await;
        let squad = aerie_store::squads::add(store.pool(), "owner", "alpha")
            .await
            .unwrap();
        for name in ["Verifier One", "Verifier Two", "Implementer"] {
            aerie_store::bots::add(store.pool(), name, "", "")
                .await
                .unwrap();
            aerie_store::membership::join(store.pool(), &squad, name)
                .await
                .unwrap();
        }
        let create = serde_json::to_vec(&serde_json::json!({
            "action": "create",
            "squad": squad,
            "name": "reviewers",
        }))
        .unwrap();
        let answer = groups(store.pool(), "", Some(&create)).await.unwrap();
        assert_eq!(answer.body["squad"], squad);
        assert_eq!(answer.body["groups"].as_array().unwrap().len(), 1);
        assert_eq!(answer.body["groups"][0]["name"], "reviewers");
        assert_eq!(
            answer.body["groups"][0]["members"]
                .as_array()
                .unwrap()
                .len(),
            0
        );

        for bot in ["Verifier One", "Verifier Two"] {
            let add = serde_json::to_vec(&serde_json::json!({
                "action": "add-member",
                "squad": squad,
                "name": "reviewers",
                "bot": bot,
            }))
            .unwrap();
            let answer = groups(store.pool(), "", Some(&add)).await.unwrap();
            let members = answer.body["groups"][0]["members"].as_array().unwrap();
            assert!(members.iter().any(|member| member["name"] == bot));
        }
        // GET is the same list, scoped by the query.
        let listed = groups(store.pool(), &format!("squad={squad}"), None)
            .await
            .unwrap();
        assert_eq!(
            listed.body["groups"][0]["members"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            listed.body["groups"][0]["members"][0]["name"],
            "Verifier One"
        );

        // A bot outside the squad cannot join the group.
        let other = aerie_store::squads::add(store.pool(), "owner", "beta")
            .await
            .unwrap();
        aerie_store::bots::add(store.pool(), "Outsider", "", "")
            .await
            .unwrap();
        aerie_store::membership::join(store.pool(), &other, "Outsider")
            .await
            .unwrap();
        let outside = serde_json::to_vec(&serde_json::json!({
            "action": "add-member",
            "squad": squad,
            "name": "reviewers",
            "bot": "Outsider",
        }))
        .unwrap();
        let refused = groups(store.pool(), "", Some(&outside)).await.unwrap_err();
        assert!(
            refused.message().contains("not in squad"),
            "{}",
            refused.message()
        );

        let remove_member = serde_json::to_vec(&serde_json::json!({
            "action": "remove-member",
            "squad": squad,
            "name": "reviewers",
            "bot": "Verifier Two",
        }))
        .unwrap();
        let answer = groups(store.pool(), "", Some(&remove_member))
            .await
            .unwrap();
        assert_eq!(
            answer.body["groups"][0]["members"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        let remove = serde_json::to_vec(&serde_json::json!({
            "action": "remove",
            "squad": squad,
            "name": "reviewers",
        }))
        .unwrap();
        let answer = groups(store.pool(), "", Some(&remove)).await.unwrap();
        assert!(answer.body["groups"].as_array().unwrap().is_empty());

        // An unknown action is a sentence, not a silent no-op.
        let nonsense = serde_json::to_vec(&serde_json::json!({
            "action": "rename",
            "squad": squad,
            "name": "reviewers",
        }))
        .unwrap();
        assert!(groups(store.pool(), "", Some(&nonsense)).await.is_err());
        store.close().await;
    }

    #[tokio::test]
    async fn a_bots_workspace_is_created_inside_the_installation_and_never_outside_it() {
        // ADR 0045: the container is disposable and the directory is the work. This is the route that
        // chooses it, so it is where "one directory" is either true or a claim.
        let (store, dir) = store().await;
        let _ = bots(store.pool(), Some(dir.path()), None).await.unwrap();

        // The default: named after the bot, created, and inside the root.
        let root = std::fs::canonicalize(dir.path().join("workspaces")).unwrap();
        let answer = bots(store.pool(), Some(dir.path()), None).await.unwrap();
        let row = &answer.body["bots"][0];
        let path = std::path::PathBuf::from(row["workspace_path"].as_str().unwrap());
        assert_eq!(path, dir.path().join("workspaces").join("aerie"));
        assert_eq!(
            std::fs::canonicalize(path.parent().unwrap()).unwrap(),
            root,
            "the default is inside the root"
        );
        assert_eq!(path.file_name().unwrap(), "aerie");

        let choose = serde_json::to_vec(&serde_json::json!({
            "name": "Aerie",
            "workspace": "clients/acme",
        }))
        .unwrap();
        let answer = bot_workspace(store.pool(), dir.path(), &choose)
            .await
            .unwrap();
        let row = &answer.body["bots"][0];
        assert_eq!(row["workspace"], "clients/acme");
        let chosen = std::path::PathBuf::from(row["workspace_path"].as_str().unwrap());
        assert_eq!(
            std::fs::canonicalize(&chosen).unwrap(),
            root.join("clients/acme")
        );
        assert!(
            chosen.is_dir(),
            "the directory is made, so a bot can work in it"
        );

        // A model and instructions survive a workspace change, because the route writes one field.
        let body = serde_json::to_vec(&serde_json::json!({
            "name": "Aerie",
            "model": "big",
            "instructions": "Be terse.",
        }))
        .unwrap();
        bots(store.pool(), Some(dir.path()), Some(&body))
            .await
            .unwrap();
        let answer = bot_workspace(store.pool(), dir.path(), &choose)
            .await
            .unwrap();
        assert_eq!(answer.body["bots"][0]["model"], "big");
        assert_eq!(answer.body["bots"][0]["instructions"], "Be terse.");

        for refused in ["/etc", "..", "clients/../../etc", "../outside"] {
            let body = serde_json::to_vec(&serde_json::json!({
                "name": "Aerie",
                "workspace": refused,
            }))
            .unwrap();
            assert!(
                bot_workspace(store.pool(), dir.path(), &body)
                    .await
                    .is_err(),
                "{refused:?} is outside the installation"
            );
        }
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn a_bots_network_is_off_until_a_person_names_one() {
        // The route is the whole of the choice: a bot reaches nothing by default, an allowlist with no
        // hosts is a policy that reaches nothing and is refused rather than stored, and the answer
        // carries both so the window can show what it chose.
        let (store, dir) = store().await;
        let answer = bots(store.pool(), Some(dir.path()), None).await.unwrap();
        assert_eq!(answer.body["bots"][0]["network"], "off");

        let choose = serde_json::to_vec(&serde_json::json!({
            "name": "Aerie",
            "network": "allowlist",
            "hosts": "crates.io, index.crates.io",
        }))
        .unwrap();
        let answer = bot_network(store.pool(), &choose).await.unwrap();
        assert_eq!(answer.body["bots"][0]["network"], "allowlist");
        assert_eq!(
            answer.body["bots"][0]["network_hosts"],
            "crates.io,index.crates.io"
        );

        // A policy that is not one of the three is refused, and so is an allowlist with nothing to
        // reach — on a bot that has never named a host, because naming none on a bot that has keeps
        // the ones it has.
        let nonsense = serde_json::to_vec(&serde_json::json!({
            "name": "Aerie",
            "network": "sometimes",
        }))
        .unwrap();
        assert!(bot_network(store.pool(), &nonsense).await.is_err());

        let fresh = serde_json::to_vec(&serde_json::json!({
            "name": "Fresh",
            "model": "",
            "instructions": "",
        }))
        .unwrap();
        bots(store.pool(), None, Some(&fresh)).await.unwrap();
        let empty = serde_json::to_vec(&serde_json::json!({
            "name": "Fresh",
            "network": "allowlist",
        }))
        .unwrap();
        assert!(
            bot_network(store.pool(), &empty).await.is_err(),
            "an allowlist with no hosts reaches nothing"
        );

        let off = serde_json::to_vec(&serde_json::json!({
            "name": "Aerie",
            "network": "off",
        }))
        .unwrap();
        let answer = bot_network(store.pool(), &off).await.unwrap();
        assert_eq!(answer.body["bots"][0]["network"], "off");
        assert_eq!(
            answer.body["bots"][0]["network_hosts"], "crates.io,index.crates.io",
            "the hosts are kept, so switching back does not need typing them again"
        );
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn a_bot_can_be_given_a_colour_without_losing_the_rest_of_itself() {
        // The left column tells personas apart by the colour of their icon, and the route that sets
        // it is its own so a chip cannot clear the model or the instructions.
        let (store, dir) = store().await;
        let _ = bots(store.pool(), None, None).await.unwrap();
        let body = serde_json::to_vec(&serde_json::json!({
            "name": "Aerie",
            "model": "big",
            "instructions": "Be terse.",
        }))
        .unwrap();
        bots(store.pool(), None, Some(&body)).await.unwrap();

        let change = serde_json::to_vec(&serde_json::json!({
            "name": "Aerie",
            "color": "#8A5CF6",
        }))
        .unwrap();
        let answer = appearance(store.pool(), &change).await.unwrap();
        let row = &answer.body["bots"][0];
        assert_eq!(row["color"], "#8a5cf6", "stored lower case, drawn as sent");
        assert_eq!(row["model"], "big", "the colour change kept the model");
        assert_eq!(row["instructions"], "Be terse.");

        let nonsense = serde_json::to_vec(&serde_json::json!({
            "name": "Aerie",
            "color": "blue",
        }))
        .unwrap();
        assert!(appearance(store.pool(), &nonsense).await.is_err());

        let ghost = serde_json::to_vec(&serde_json::json!({
            "name": "Ghost",
            "color": "#123456",
        }))
        .unwrap();
        assert!(appearance(store.pool(), &ghost).await.is_err());
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn a_bots_computer_is_asleep_until_a_machine_can_run_it() {
        // The right column's computer: a bot has one, it is asleep until it is spooled up, and a hub
        // with no machine says so instead of pretending. A stop leaves `stopped`, which is not the
        // same answer as `asleep` for a computer that has already run.
        let (store, dir) = store().await;
        let sessions = SessionRegistry::new();
        let _ = bots(store.pool(), None, None).await.unwrap();

        let status = serde_json::to_vec(&serde_json::json!({
            "name": "Aerie",
            "action": "status",
        }))
        .unwrap();
        let answer = computer(store.pool(), Some(&sessions), Some(dir.path()), &status)
            .await
            .unwrap();
        assert_eq!(answer.body["computer"]["state"], "asleep");

        let start = serde_json::to_vec(&serde_json::json!({
            "name": "Aerie",
            "action": "start",
        }))
        .unwrap();
        let refused = computer(store.pool(), Some(&sessions), Some(dir.path()), &start)
            .await
            .unwrap_err();
        let message = refused.message();
        assert!(
            message.contains("machine"),
            "the refusal names the machine: {message}"
        );
        assert!(
            message.contains("asleep"),
            "and leaves the bot alone: {message}"
        );

        let stop = serde_json::to_vec(&serde_json::json!({
            "name": "Aerie",
            "action": "stop",
        }))
        .unwrap();
        let answer = computer(store.pool(), Some(&sessions), Some(dir.path()), &stop)
            .await
            .unwrap();
        assert_eq!(answer.body["computer"]["state"], "stopped");

        let nonsense = serde_json::to_vec(&serde_json::json!({
            "name": "Aerie",
            "action": "levitate",
        }))
        .unwrap();
        assert!(
            computer(store.pool(), Some(&sessions), Some(dir.path()), &nonsense)
                .await
                .is_err()
        );

        let ghost = serde_json::to_vec(&serde_json::json!({
            "name": "Ghost",
            "action": "status",
        }))
        .unwrap();
        assert!(
            computer(store.pool(), Some(&sessions), Some(dir.path()), &ghost)
                .await
                .is_err()
        );
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn a_start_with_a_disconnected_machine_says_so_and_writes_nothing() {
        // The row is `active`, so the old rule chose it and the start went to a socket with no agent
        // behind it. Now the refusal names the fact and the next action, and the bot is left alone.
        let (store, dir) = store().await;
        let _ = bots(store.pool(), None, None).await.unwrap();
        aerie_store::jobs::ensure_local_machine(store.pool(), MACHINE)
            .await
            .unwrap();
        let sessions = SessionRegistry::new();
        let start = serde_json::to_vec(&serde_json::json!({
            "name": "Aerie",
            "action": "start",
        }))
        .unwrap();

        let refused = computer(store.pool(), Some(&sessions), Some(dir.path()), &start)
            .await
            .unwrap_err();

        let message = refused.message();
        assert!(
            message.contains("no machine is connected to this hub"),
            "the refusal says which fact is missing: {message}"
        );
        assert!(
            message.contains("start an agent on a machine first"),
            "and what to do about it: {message}"
        );
        assert!(
            message.contains("stays asleep"),
            "and that the bot did not change: {message}"
        );
        let bot = aerie_store::bots::resolve(store.pool(), "Aerie")
            .await
            .unwrap();
        assert_eq!(bot.computer, aerie_store::bots::ASLEEP);
        store.close().await;
        drop(dir);
    }

    #[cfg(unix)]
    /// A Unix socket that answers admin requests from a queue, so the lifecycle is proved without an
    /// agent: each request line is recorded and the next scripted answer is written back.
    fn fake_admin(
        dir: &Path,
        seen: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        answers: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<String>>>,
    ) -> tokio::task::JoinHandle<()> {
        let path = crate::admin::socket_path(dir);
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        listener.set_nonblocking(true).unwrap();
        tokio::spawn(async move {
            let listener = tokio::net::UnixListener::from_std(listener).unwrap();
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let seen = std::sync::Arc::clone(&seen);
                let answers = std::sync::Arc::clone(&answers);
                tokio::spawn(async move {
                    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};
                    let (read, mut write) = stream.into_split();
                    let mut lines = tokio::io::BufReader::new(read).lines();
                    let Ok(Some(line)) = lines.next_line().await else {
                        return;
                    };
                    seen.lock().unwrap().push(line);
                    let answer = answers.lock().unwrap().pop_front().unwrap_or_else(|| {
                        r#"{"response":"rejected","code":"refused","message":"no answer scripted"}"#
                            .to_owned()
                    });
                    let _ = write.write_all(answer.as_bytes()).await;
                    let _ = write.write_all(b"\n").await;
                });
            }
        })
    }

    fn answers(
        rows: &[&str],
    ) -> std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<String>>> {
        std::sync::Arc::new(std::sync::Mutex::new(
            rows.iter().map(|row| (*row).to_owned()).collect(),
        ))
    }

    fn seen() -> std::sync::Arc<std::sync::Mutex<Vec<String>>> {
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new()))
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_start_writes_awake_only_when_the_machine_answered() {
        // The defect: Start wrote `starting` and nothing else, so the window said "starting" forever.
        // Now the answer is what sets the state — a refusal leaves `stopped` with the machine's own
        // sentence, and a container identifier is written only with a container that exists.
        let (store, dir) = store().await;
        let _ = bots(store.pool(), None, None).await.unwrap();
        aerie_store::jobs::ensure_local_machine(store.pool(), MACHINE)
            .await
            .unwrap();
        let sessions = connected(MACHINE);
        let seen = seen();
        let answers = answers(&[
            r#"{"response":"rejected","code":"refused","message":"this agent runs no containers"}"#,
            r#"{"response":"container","container_id":"ctr-9","running":true}"#,
        ]);
        let server = fake_admin(dir.path(), std::sync::Arc::clone(&seen), answers);

        let start = serde_json::to_vec(&serde_json::json!({
            "name": "Aerie",
            "action": "start",
        }))
        .unwrap();
        let answer = computer(store.pool(), Some(&sessions), Some(dir.path()), &start)
            .await
            .unwrap();
        assert_eq!(answer.body["computer"]["state"], "stopped");
        assert_eq!(answer.body["computer"]["container_id"], "");
        assert_eq!(
            answer.body["message"], "this agent runs no containers",
            "the machine's refusal is passed on rather than replaced"
        );
        let bot = aerie_store::bots::resolve(store.pool(), "Aerie")
            .await
            .unwrap();
        assert_eq!(bot.computer, aerie_store::bots::STOPPED);
        assert_eq!(bot.container_id, "", "a refused start owns no container");

        let answer = computer(store.pool(), Some(&sessions), Some(dir.path()), &start)
            .await
            .unwrap();
        assert_eq!(answer.body["computer"]["state"], "awake");
        assert_eq!(answer.body["computer"]["container_id"], "ctr-9");
        assert_eq!(answer.body["message"], "");
        let bot = aerie_store::bots::resolve(store.pool(), "Aerie")
            .await
            .unwrap();
        assert_eq!(bot.computer, aerie_store::bots::AWAKE);
        assert_eq!(bot.container_id, "ctr-9");
        assert!(
            bot.started_at.unwrap_or(0) > 0,
            "an awake computer has a start time"
        );

        let lines = seen.lock().unwrap().clone();
        assert_eq!(lines.len(), 2);
        assert!(
            lines[0].contains(r#""request":"container_start""#),
            "{}",
            lines[0]
        );
        assert!(lines[0].contains("Aerie"), "{}", lines[0]);
        // The workspace is the mount, and it is the directory the bot was given.
        let workspace = aerie_store::bots::workspace_path(&dir.path().join("workspaces"), &bot);
        assert!(
            lines[0].contains(&workspace.display().to_string()),
            "{}",
            lines[0]
        );
        // `off` is the default policy, and a container with it has no interface.
        assert!(lines[0].contains(r#""network":"none""#), "{}", lines[0]);
        server.abort();
        store.close().await;
        drop(dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_bots_network_policy_reaches_the_container_request() {
        // A bot in `off` must not get an egress-capable container by pressing Start, and a bot in
        // `on` must actually ask for one: the policy is carried, not defaulted at the machine.
        let (store, dir) = store().await;
        let _ = bots(store.pool(), None, None).await.unwrap();
        aerie_store::jobs::ensure_local_machine(store.pool(), MACHINE)
            .await
            .unwrap();
        let sessions = connected(MACHINE);
        aerie_store::bots::set_network(store.pool(), "Aerie", "on", "")
            .await
            .unwrap();
        let seen = seen();
        let answers = answers(&[
            r#"{"response":"container","container_id":"ctr-2","running":true}"#,
            r#"{"response":"rejected","code":"refused","message":"a container cannot be limited to a host list"}"#,
        ]);
        let server = fake_admin(dir.path(), std::sync::Arc::clone(&seen), answers);
        let start = serde_json::to_vec(&serde_json::json!({
            "name": "Aerie",
            "action": "start",
        }))
        .unwrap();
        let answer = computer(store.pool(), Some(&sessions), Some(dir.path()), &start)
            .await
            .unwrap();
        assert_eq!(answer.body["computer"]["state"], "awake");
        let lines = seen.lock().unwrap().clone();
        assert!(lines[0].contains(r#""network":"egress""#), "{}", lines[0]);

        // The allowlist is carried too. A container cannot express it, so the machine's refusal is
        // what the row records — never a container with the full network in disguise.
        aerie_store::bots::set_network(store.pool(), "Aerie", "allowlist", "example.com")
            .await
            .unwrap();
        let answer = computer(store.pool(), Some(&sessions), Some(dir.path()), &start)
            .await
            .unwrap();
        assert_eq!(answer.body["computer"]["state"], "stopped");
        assert!(
            answer.body["message"]
                .as_str()
                .unwrap_or_default()
                .contains("host list")
        );
        let lines = seen.lock().unwrap().clone();
        assert!(
            lines[1].contains(r#""network":"allowlist""#),
            "{}",
            lines[1]
        );
        server.abort();
        store.close().await;
        drop(dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_stop_clears_the_container_identifier_after_the_machine_confirms() {
        let (store, dir) = store().await;
        let _ = bots(store.pool(), None, None).await.unwrap();
        aerie_store::jobs::ensure_local_machine(store.pool(), MACHINE)
            .await
            .unwrap();
        let sessions = connected(MACHINE);
        aerie_store::bots::set_computer(store.pool(), "Aerie", aerie_store::bots::AWAKE, "ctr-7")
            .await
            .unwrap();
        let seen = seen();
        let answers = answers(&[r#"{"response":"container","container_id":"","running":false}"#]);
        let server = fake_admin(dir.path(), std::sync::Arc::clone(&seen), answers);
        let stop = serde_json::to_vec(&serde_json::json!({
            "name": "Aerie",
            "action": "stop",
        }))
        .unwrap();
        let answer = computer(store.pool(), Some(&sessions), Some(dir.path()), &stop)
            .await
            .unwrap();
        assert_eq!(answer.body["computer"]["state"], "stopped");
        let bot = aerie_store::bots::resolve(store.pool(), "Aerie")
            .await
            .unwrap();
        assert_eq!(bot.container_id, "", "a stopped row keeps no identifier");
        assert!(bot.started_at.is_none(), "and no start time");
        let lines = seen.lock().unwrap().clone();
        assert!(
            lines[0].contains(r#""request":"container_stop""#),
            "{}",
            lines[0]
        );
        assert!(lines[0].contains("ctr-7"), "{}", lines[0]);
        server.abort();
        store.close().await;
        drop(dir);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_reconcile_turns_a_stale_awake_computer_into_stopped() {
        // The machine rebooted: the row says awake and the container is gone. The window must not
        // keep claiming a computer nobody is running, and a container that is still there must stay
        // awake.
        let (store, dir) = store().await;
        let _ = bots(store.pool(), None, None).await.unwrap();
        aerie_store::jobs::ensure_local_machine(store.pool(), MACHINE)
            .await
            .unwrap();
        let sessions = connected(MACHINE);
        aerie_store::bots::set_computer(store.pool(), "Aerie", aerie_store::bots::AWAKE, "ctr-1")
            .await
            .unwrap();
        let seen = seen();
        let answers = answers(&[
            r#"{"response":"container","container_id":"ctr-1","running":false}"#,
            r#"{"response":"container","container_id":"ctr-2","running":true}"#,
        ]);
        let server = fake_admin(dir.path(), std::sync::Arc::clone(&seen), answers);
        let outcome = reconcile(store.pool(), Some(&sessions), dir.path())
            .await
            .unwrap();
        assert_eq!(outcome.changed, 1);
        assert!(outcome.answered);
        let bot = aerie_store::bots::resolve(store.pool(), "Aerie")
            .await
            .unwrap();
        assert_eq!(bot.computer, aerie_store::bots::STOPPED);
        assert_eq!(bot.container_id, "");
        let lines = seen.lock().unwrap().clone();
        assert!(
            lines[0].contains(r#""request":"container_check""#),
            "{}",
            lines[0]
        );
        assert!(lines[0].contains("ctr-1"), "{}", lines[0]);

        // A container the machine says is running keeps its row.
        aerie_store::bots::set_computer(store.pool(), "Aerie", aerie_store::bots::AWAKE, "ctr-2")
            .await
            .unwrap();
        let outcome = reconcile(store.pool(), Some(&sessions), dir.path())
            .await
            .unwrap();
        assert_eq!(outcome.changed, 0);
        assert!(outcome.answered);
        let bot = aerie_store::bots::resolve(store.pool(), "Aerie")
            .await
            .unwrap();
        assert_eq!(bot.computer, aerie_store::bots::AWAKE);
        assert_eq!(bot.container_id, "ctr-2");

        // A start that never answered is not a computer that is coming: it is asleep.
        aerie_store::bots::set_computer(store.pool(), "Aerie", aerie_store::bots::STARTING, "")
            .await
            .unwrap();
        let outcome = reconcile(store.pool(), Some(&sessions), dir.path())
            .await
            .unwrap();
        assert_eq!(outcome.changed, 1);
        assert!(outcome.answered);
        let bot = aerie_store::bots::resolve(store.pool(), "Aerie")
            .await
            .unwrap();
        assert_eq!(bot.computer, aerie_store::bots::ASLEEP);
        server.abort();
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn a_bots_image_is_saved_and_listed_and_empty_means_the_machines_default() {
        // The image decides which container the bot's work runs in. Customize shows and edits it, so
        // the route saves it without a lifecycle change and the bot list carries it back. Empty is
        // the machine's default — a container, never the host.
        let (store, dir) = store().await;
        let listing = bots(store.pool(), None, None).await.unwrap();
        assert_eq!(
            listing.body["bots"][0]["image"], "",
            "a new bot has no image of its own, and the list says so: {}",
            listing.body
        );

        let set = serde_json::to_vec(&serde_json::json!({
            "name": "Aerie",
            "action": "image",
            "image": "ghcr.io/example/dev:1",
        }))
        .unwrap();
        let answer = computer(store.pool(), None, Some(dir.path()), &set)
            .await
            .unwrap();
        assert_eq!(answer.body["computer"]["image"], "ghcr.io/example/dev:1");
        assert_eq!(
            answer.body["computer"]["state"], "asleep",
            "saving an image does not start a container"
        );
        let listing = bots(store.pool(), None, None).await.unwrap();
        assert_eq!(listing.body["bots"][0]["image"], "ghcr.io/example/dev:1");
        assert_eq!(
            aerie_store::bots::resolve(store.pool(), "Aerie")
                .await
                .unwrap()
                .image,
            "ghcr.io/example/dev:1",
            "the row is what a job reads"
        );

        let clear = serde_json::to_vec(&serde_json::json!({
            "name": "Aerie",
            "action": "image",
            "image": "",
        }))
        .unwrap();
        let answer = computer(store.pool(), None, Some(dir.path()), &clear)
            .await
            .unwrap();
        assert_eq!(answer.body["computer"]["image"], "");
        assert_eq!(
            aerie_store::bots::resolve(store.pool(), "Aerie")
                .await
                .unwrap()
                .image,
            "",
            "empty is the machine's default, and it is stored as empty"
        );
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn the_composer_changes_one_bots_permissions_without_touching_the_rest_of_it() {
        // The route is separate from the whole-bot save on purpose: a body with only a mode must not
        // clear the model, the instructions, or the switch.
        let (store, dir) = store().await;
        let _ = bots(store.pool(), None, None).await.unwrap();
        let body = serde_json::to_vec(&serde_json::json!({
            "name": "Aerie",
            "model": "big",
            "instructions": "Be terse.",
            "enabled": true,
        }))
        .unwrap();
        bots(store.pool(), None, Some(&body)).await.unwrap();

        let change = serde_json::to_vec(&serde_json::json!({
            "name": "Aerie",
            "permissions": "full",
        }))
        .unwrap();
        let answer = bot_permissions(store.pool(), &change).await.unwrap();
        let row = &answer.body["bots"][0];
        assert_eq!(row["permissions"], "full");
        assert_eq!(row["model"], "big", "the mode change kept the model");
        assert_eq!(row["instructions"], "Be terse.");
        assert_eq!(row["enabled"], true);

        let back = serde_json::to_vec(&serde_json::json!({
            "name": "Aerie",
            "permissions": "ask",
        }))
        .unwrap();
        let answer = bot_permissions(store.pool(), &back).await.unwrap();
        assert_eq!(answer.body["bots"][0]["permissions"], "ask");
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn the_first_read_creates_the_installation_bot_and_a_save_adds_a_second() {
        let (store, dir) = store().await;
        let listed = bots(store.pool(), None, None).await.unwrap();
        assert_eq!(listed.body["bots"].as_array().unwrap().len(), 1);
        assert_eq!(listed.body["bots"][0]["name"], "Aerie");

        let body = serde_json::to_vec(&serde_json::json!({
            "name": "Reviewer",
            "model": "big",
            "instructions": "Be terse.",
        }))
        .unwrap();
        let saved = bots(store.pool(), None, Some(&body)).await.unwrap();
        assert_eq!(saved.body["bots"].as_array().unwrap().len(), 2);
        let names: Vec<&str> = saved.body["bots"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|bot| bot["name"].as_str())
            .collect();
        assert_eq!(names, vec!["Aerie", "Reviewer"]);
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn a_saved_bot_can_be_renamed_in_place() {
        let (store, dir) = store().await;
        let body = serde_json::to_vec(&serde_json::json!({ "name": "Reviewer" })).unwrap();
        bots(store.pool(), None, Some(&body)).await.unwrap();
        let renamed = serde_json::to_vec(&serde_json::json!({
            "name": "Critic",
            "rename_from": "Reviewer",
        }))
        .unwrap();
        let saved = bots(store.pool(), None, Some(&renamed)).await.unwrap();
        let names: Vec<&str> = saved.body["bots"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|bot| bot["name"].as_str())
            .collect();
        assert_eq!(names, vec!["Aerie", "Critic"]);
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn a_secret_saved_in_a_bots_vault_is_stored_and_its_value_never_comes_back() {
        let (store, dir) = store().await;
        let body = serde_json::to_vec(&serde_json::json!({
            "action": "put",
            "scope": "bot",
            "for_selected_bot": true,
            "name": "deploy-key",
            "description": "the staging key",
            "value": "hunter2",
        }))
        .unwrap();
        let answer = vault(store.pool(), dir.path(), "", Some(&body))
            .await
            .unwrap();
        let entries = answer.body["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["name"], "deploy-key");
        assert_eq!(entries[0]["scope"], "bot");
        assert_eq!(entries[0]["description"], "the staging key");
        assert!(
            !answer.body.to_string().contains("hunter2"),
            "the value came back in the answer"
        );
        // It is stored sealed, so a copy of the database is not a set of working secrets.
        let sealed = aerie_store::vault::sealed_named(
            store.pool(),
            aerie_store::vault::Scope::Bot,
            answer.body["bot"]["id"].as_str().unwrap(),
            "deploy-key",
        )
        .await
        .unwrap();
        assert!(!sealed.contains("hunter2"));
        assert!(!sealed.is_empty());
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn a_secret_shared_with_the_hub_is_reachable_from_any_bot() {
        let (store, dir) = store().await;
        let put = serde_json::to_vec(&serde_json::json!({
            "action": "put",
            "scope": "bot",
            "for_selected_bot": true,
            "name": "deploy-key",
            "value": "hunter2",
        }))
        .unwrap();
        vault(store.pool(), dir.path(), "", Some(&put))
            .await
            .unwrap();
        let share = serde_json::to_vec(&serde_json::json!({
            "action": "share",
            "scope": "bot",
            "for_selected_bot": true,
            "name": "deploy-key",
            "to_scope": "hub",
        }))
        .unwrap();
        let shared = vault(store.pool(), dir.path(), "", Some(&share))
            .await
            .unwrap();
        let entries = shared.body["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["scope"], "hub");
        // Another bot sees it, which is the whole point of the installation's vault.
        let other = serde_json::to_vec(&serde_json::json!({ "name": "Reviewer" })).unwrap();
        bots(store.pool(), None, Some(&other)).await.unwrap();
        let listed = vault(store.pool(), dir.path(), "bot=Reviewer", None)
            .await
            .unwrap();
        assert_eq!(listed.body["entries"].as_array().unwrap().len(), 1);
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn a_removal_takes_it_out_of_the_vault_it_names() {
        let (store, dir) = store().await;
        let put = serde_json::to_vec(&serde_json::json!({
            "action": "put",
            "scope": "hub",
            "name": "shared",
            "value": "hunter2",
        }))
        .unwrap();
        vault(store.pool(), dir.path(), "", Some(&put))
            .await
            .unwrap();
        let remove = serde_json::to_vec(&serde_json::json!({
            "action": "remove",
            "scope": "hub",
            "name": "shared",
        }))
        .unwrap();
        let answer = vault(store.pool(), dir.path(), "", Some(&remove))
            .await
            .unwrap();
        assert!(answer.body["entries"].as_array().unwrap().is_empty());
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn an_unknown_action_or_vault_is_refused_with_the_words_to_use() {
        let (store, dir) = store().await;
        let bad_action = serde_json::to_vec(&serde_json::json!({
            "action": "delete",
            "scope": "hub",
            "name": "x",
        }))
        .unwrap();
        let refused = vault(store.pool(), dir.path(), "", Some(&bad_action))
            .await
            .unwrap_err();
        assert!(
            refused.message().contains("put, share, or remove"),
            "{}",
            refused.message()
        );
        let bad_scope = serde_json::to_vec(&serde_json::json!({
            "action": "put",
            "scope": "pocket",
            "name": "x",
            "value": "y",
        }))
        .unwrap();
        let refused = vault(store.pool(), dir.path(), "", Some(&bad_scope))
            .await
            .unwrap_err();
        assert!(
            refused.message().contains("bot, team, hub"),
            "{}",
            refused.message()
        );
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn a_team_is_created_from_the_window_and_its_members_are_the_people_it_names() {
        let (store, dir) = store().await;
        aerie_store::users::create(
            store.pool(),
            "second",
            "a long password 2",
            aerie_store::users::Role::Owner,
        )
        .await
        .unwrap();
        let create = serde_json::to_vec(&serde_json::json!({
            "action": "create",
            "name": "Lab Crew",
        }))
        .unwrap();
        let answer = teams(store.pool(), Some(&create)).await.unwrap();
        let teams_out = answer.body["teams"].as_array().unwrap();
        assert_eq!(teams_out.len(), 1);
        assert_eq!(teams_out[0]["name"], "Lab Crew");
        assert_eq!(
            teams_out[0]["slug"], "lab-crew",
            "the slug comes from the name"
        );
        // The creator is a member and an owner, which is what makes the team usable.
        let members = teams_out[0]["members"].as_array().unwrap();
        assert_eq!(members.len(), 1);
        assert_eq!(members[0]["name"], "owner");
        assert_eq!(members[0]["status"], "active");

        let add = serde_json::to_vec(&serde_json::json!({
            "action": "add-member",
            "team": "lab-crew",
            "username": "second",
        }))
        .unwrap();
        let answer = teams(store.pool(), Some(&add)).await.unwrap();
        let members = answer.body["teams"][0]["members"].as_array().unwrap();
        assert_eq!(members.len(), 2);

        let remove = serde_json::to_vec(&serde_json::json!({
            "action": "remove-member",
            "team": "Lab Crew",
            "username": "second",
        }))
        .unwrap();
        let answer = teams(store.pool(), Some(&remove)).await.unwrap();
        let members = answer.body["teams"][0]["members"].as_array().unwrap();
        let second = members
            .iter()
            .find(|member| member["name"] == "second")
            .expect("a removal is a status, not a deleted row");
        assert_eq!(second["status"], "left");
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn a_role_is_bound_and_revoked_without_removing_the_member() {
        let (store, dir) = store().await;
        aerie_store::users::create(
            store.pool(),
            "second",
            "a long password 2",
            aerie_store::users::Role::Owner,
        )
        .await
        .unwrap();
        let create = serde_json::to_vec(&serde_json::json!({
            "action": "create",
            "name": "Lab Crew",
        }))
        .unwrap();
        teams(store.pool(), Some(&create)).await.unwrap();
        let add = serde_json::to_vec(&serde_json::json!({
            "action": "add-member",
            "team": "lab-crew",
            "username": "second",
        }))
        .unwrap();
        teams(store.pool(), Some(&add)).await.unwrap();
        let grant = serde_json::to_vec(&serde_json::json!({
            "action": "grant-role",
            "team": "lab-crew",
            "username": "second",
            "role": "contributor",
        }))
        .unwrap();
        let answer = teams(store.pool(), Some(&grant)).await.unwrap();
        let bindings = answer.body["teams"][0]["bindings"].as_array().unwrap();
        assert!(bindings.iter().any(|binding| {
            binding["member"] == "second"
                && binding["role"] == "contributor"
                && binding["scope_type"] == "team"
        }));
        let id = bindings
            .iter()
            .find(|binding| binding["member"] == "second")
            .and_then(|binding| binding["id"].as_str())
            .unwrap()
            .to_owned();
        let revoke = serde_json::to_vec(&serde_json::json!({
            "action": "revoke-role",
            "team": "lab-crew",
            "binding": id,
        }))
        .unwrap();
        let answer = teams(store.pool(), Some(&revoke)).await.unwrap();
        let bindings = answer.body["teams"][0]["bindings"].as_array().unwrap();
        assert!(
            bindings.iter().all(|binding| binding["member"] != "second"),
            "the binding is gone and the member stays"
        );
        let members = answer.body["teams"][0]["members"].as_array().unwrap();
        assert!(members.iter().any(|member| member["name"] == "second"));
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn a_team_change_that_names_nothing_real_says_which_part_is_missing() {
        let (store, dir) = store().await;
        let no_account = serde_json::to_vec(&serde_json::json!({
            "action": "add-member",
            "team": "nowhere",
            "username": "ghost",
        }))
        .unwrap();
        let refused = teams(store.pool(), Some(&no_account)).await.unwrap_err();
        assert!(
            refused.message().contains("nowhere"),
            "{}",
            refused.message()
        );

        let create = serde_json::to_vec(&serde_json::json!({
            "action": "create",
            "name": "Lab",
        }))
        .unwrap();
        teams(store.pool(), Some(&create)).await.unwrap();
        let no_user = serde_json::to_vec(&serde_json::json!({
            "action": "add-member",
            "team": "Lab",
            "username": "ghost",
        }))
        .unwrap();
        let refused = teams(store.pool(), Some(&no_user)).await.unwrap_err();
        assert!(refused.message().contains("ghost"), "{}", refused.message());

        let bad = serde_json::to_vec(&serde_json::json!({ "action": "archive" })).unwrap();
        let refused = teams(store.pool(), Some(&bad)).await.unwrap_err();
        assert!(
            refused.message().contains("grant-role"),
            "{}",
            refused.message()
        );
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn a_team_is_joined_with_a_link_and_not_by_typing_a_name() {
        // The token is the identity: it is shown once, only its hash is stored, and it brings the
        // account that accepts it into the team. Naming an account to join is the other mode and is
        // not the one the window uses.
        let (store, dir) = store().await;
        let create = serde_json::to_vec(&serde_json::json!({
            "action": "create",
            "name": "Lab",
        }))
        .unwrap();
        teams(store.pool(), Some(&create)).await.unwrap();

        let invite = serde_json::to_vec(&serde_json::json!({
            "action": "invite",
            "team": "Lab",
        }))
        .unwrap();
        let answer = teams(store.pool(), Some(&invite)).await.unwrap();
        let token = answer.body["invitation"]["token"]
            .as_str()
            .expect("the invitation returns its token once")
            .to_owned();
        assert!(!token.is_empty());
        let pending = answer.body["teams"][0]["invitations"].as_array().unwrap();
        assert_eq!(pending.len(), 1, "the invitation is listed as pending");
        assert!(
            !answer.body["teams"][0]["invitations"]
                .to_string()
                .contains(&token),
            "a listing must not carry the token"
        );
        // A second read does not repeat it: the row holds a hash.
        let listed = teams(store.pool(), None).await.unwrap();
        assert!(listed.body.get("invitation").is_none());
        assert!(!listed.body.to_string().contains(&token));

        // A second account accepts it and becomes a member.
        let second = aerie_store::users::create(
            store.pool(),
            "second",
            "a long password 2",
            aerie_store::users::Role::Member,
        )
        .await
        .unwrap();
        aerie_store::teams::accept(store.pool(), &token, &second.id)
            .await
            .unwrap();
        let after = teams(store.pool(), None).await.unwrap();
        let members = after.body["teams"][0]["members"].as_array().unwrap();
        assert_eq!(members.len(), 2);
        assert!(members.iter().any(|member| member["name"] == "second"));
        assert!(
            after.body["teams"][0]["invitations"]
                .as_array()
                .unwrap()
                .is_empty(),
            "an accepted invitation is not pending"
        );
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn an_invitation_can_be_taken_back_before_it_is_used() {
        let (store, dir) = store().await;
        let create = serde_json::to_vec(&serde_json::json!({
            "action": "create",
            "name": "Lab",
        }))
        .unwrap();
        teams(store.pool(), Some(&create)).await.unwrap();
        let invite = serde_json::to_vec(&serde_json::json!({
            "action": "invite",
            "team": "Lab",
            "lifetime_secs": 3600,
        }))
        .unwrap();
        let answer = teams(store.pool(), Some(&invite)).await.unwrap();
        let id = answer.body["invitation"]["id"].as_str().unwrap().to_owned();
        let revoke = serde_json::to_vec(&serde_json::json!({
            "action": "revoke",
            "invitation": id,
        }))
        .unwrap();
        let after = teams(store.pool(), Some(&revoke)).await.unwrap();
        assert!(
            after.body["teams"][0]["invitations"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn the_network_route_configures_a_credential_seals_it_and_never_returns_it() {
        let (store, dir) = store().await;
        let empty = network(store.pool(), dir.path(), None).await.unwrap();
        assert_eq!(empty.body["configured"], false);
        // A label exists before any network does: it is ours to choose, and the suffix is not.
        let label = empty.body["label"].as_str().unwrap().to_owned();
        assert!(label.starts_with("aerie-"), "{label}");
        assert_eq!(empty.body["device_name"], "", "there is no suffix yet");

        let body = serde_json::to_vec(&serde_json::json!({
            "action": "configure",
            "client_id": "client-1",
            "secret": "hunter2",
            "dns_name": "Lab.TS.net",
            "tailnet": "lab",
        }))
        .unwrap();
        let answer = network(store.pool(), dir.path(), Some(&body))
            .await
            .unwrap();
        assert_eq!(answer.body["configured"], true);
        assert_eq!(answer.body["client_id"], "client-1");
        assert_eq!(answer.body["dns_name"], "lab.ts.net");
        assert_eq!(
            answer.body["device_name"].as_str().unwrap(),
            format!("{label}.lab.ts.net"),
            "the fully-qualified name is the label and the suffix"
        );
        assert!(
            !answer.body.to_string().contains("hunter2"),
            "the secret came back in an answer"
        );
        // It is stored sealed, so a copy of the database is not a working credential.
        let sealed = aerie_store::tailnet::sealed_secret(store.pool())
            .await
            .unwrap()
            .unwrap();
        assert!(!sealed.contains("hunter2"));
        assert!(!sealed.is_empty());
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn a_join_code_is_checked_for_shape_and_a_refusal_says_how_to_proceed() {
        let (store, dir) = store().await;
        let empty = serde_json::to_vec(&serde_json::json!({
            "action": "join",
            "code": "",
        }))
        .unwrap();
        let refused = network(store.pool(), dir.path(), Some(&empty))
            .await
            .unwrap_err();
        assert!(refused.message().contains("skip"), "{}", refused.message());

        let sentence = serde_json::to_vec(&serde_json::json!({
            "action": "join",
            "code": "please let me in",
        }))
        .unwrap();
        let refused = network(store.pool(), dir.path(), Some(&sentence))
            .await
            .unwrap_err();
        assert!(
            refused.message().contains("tskey-"),
            "the refusal names what a code looks like: {}",
            refused.message()
        );

        let real = serde_json::to_vec(&serde_json::json!({
            "action": "join",
            "code": "tskey-auth-k1234CNTRL-abcdef",
            "dns_name": "lab.ts.net",
        }))
        .unwrap();
        assert!(network(store.pool(), dir.path(), Some(&real)).await.is_ok());
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn discovering_machines_needs_a_credential_and_says_so() {
        // Discovery is a live call to Tailscale, so with no credential it is a refusal that names the
        // missing step rather than an empty list that looks like a network with no machines on it.
        let (store, dir) = store().await;
        let body = serde_json::to_vec(&serde_json::json!({ "action": "discover" })).unwrap();
        let refused = network(store.pool(), dir.path(), Some(&body))
            .await
            .expect_err("machines were listed with no credential");
        assert!(
            refused.message().to_lowercase().contains("credential"),
            "{}",
            refused.message()
        );
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn a_team_can_record_its_node_and_share_it_with_one_member() {
        // A team has its own network, and a member reaches it because the node was shared with that
        // member's Tailscale user (ADR 0041). The link is shown once and never stored.
        let (store, dir) = store().await;
        let create = serde_json::to_vec(&serde_json::json!({
            "action": "create",
            "name": "Lab Crew",
        }))
        .unwrap();
        teams(store.pool(), Some(&create)).await.unwrap();

        let node = serde_json::to_vec(&serde_json::json!({
            "action": "team-node",
            "team": "Lab Crew",
            "code": "node-1",
            "dns_name": "hub.lab.ts.net",
        }))
        .unwrap();
        network(store.pool(), dir.path(), Some(&node))
            .await
            .unwrap();
        let answer = network(store.pool(), dir.path(), None).await.unwrap();
        let team = &answer.body["teams"][0];
        assert_eq!(team["node"]["id"], "node-1");
        assert_eq!(team["node"]["dns_name"], "hub.lab.ts.net");
        assert!(team["shares"].as_array().unwrap().is_empty());

        // A share with no credential is refused with a sentence, because the hub cannot act.
        let share = serde_json::to_vec(&serde_json::json!({
            "action": "share",
            "team": "Lab Crew",
            "code": "alice@example.com",
        }))
        .unwrap();
        let refused = network(store.pool(), dir.path(), Some(&share))
            .await
            .unwrap_err();
        assert!(
            refused.message().contains("credential"),
            "{}",
            refused.message()
        );
        store.close().await;
        drop(dir);
    }

    #[tokio::test]
    async fn a_join_code_with_no_credential_says_what_is_missing() {
        let (store, dir) = store().await;
        let body = serde_json::to_vec(&serde_json::json!({ "action": "code" })).unwrap();
        let refused = network(store.pool(), dir.path(), Some(&body))
            .await
            .unwrap_err();
        assert!(
            refused.message().to_lowercase().contains("credential"),
            "{}",
            refused.message()
        );
        store.close().await;
        drop(dir);
    }
}

#[cfg(test)]
mod binding_scope_tests {
    use super::*;

    #[tokio::test]
    async fn a_role_binds_to_a_project_by_name_and_the_page_shows_that_name() {
        let (store, _dir) = super::tests::store().await;
        let owner = aerie_store::bootstrap::current_owner(store.pool())
            .await
            .unwrap()
            .user_id
            .to_string();
        let team = aerie_store::teams::create(store.pool(), "Lab", "lab", &owner)
            .await
            .unwrap();
        let member = aerie_store::users::create(
            store.pool(),
            "ada",
            "another long password",
            aerie_store::users::Role::Member,
        )
        .await
        .unwrap();
        aerie_store::teams::add_member(store.pool(), &team, &member.id, "active")
            .await
            .unwrap();
        let project = aerie_store::projects::create(store.pool(), "release")
            .await
            .unwrap();

        let grant = serde_json::to_vec(&serde_json::json!({
            "action": "grant-role",
            "team": "Lab",
            "username": "ada",
            "role": "reviewer",
            "scope": "project",
            "scope_id": "release",
        }))
        .unwrap();
        teams(store.pool(), Some(&grant)).await.unwrap();
        let read = teams(store.pool(), None).await.unwrap();
        let binding = &read.body["teams"][0]["bindings"][0];
        assert_eq!(binding["scope_type"], "project");
        assert_eq!(binding["scope_id"], project.id);
        assert_eq!(binding["scope_name"], "release");
        assert_eq!(binding["role"], "reviewer");

        // A machine scope is the enrolled machine's identifier, and the page has no name to look
        // up, so it shows the identifier rather than inventing one.
        let machine = "00000000-0000-0000-0000-000000000009";
        let machine_grant = serde_json::to_vec(&serde_json::json!({
            "action": "grant-role",
            "team": "Lab",
            "username": "ada",
            "role": "contributor",
            "scope": "machine",
            "scope_id": machine,
        }))
        .unwrap();
        let read = teams(store.pool(), Some(&machine_grant)).await.unwrap();
        let machine_binding = read.body["teams"][0]["bindings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|binding| binding["scope_type"] == "machine")
            .expect("the machine binding");
        assert_eq!(machine_binding["scope_id"], machine);
        assert_eq!(machine_binding["scope_name"], machine);

        // A project that does not exist is refused, and the name is resolved, not stored raw.
        let missing = serde_json::to_vec(&serde_json::json!({
            "action": "grant-role",
            "team": "Lab",
            "username": "ada",
            "role": "reviewer",
            "scope": "project",
            "scope_id": "nope",
        }))
        .unwrap();
        assert!(teams(store.pool(), Some(&missing)).await.is_err());
        store.close().await;
    }
}
