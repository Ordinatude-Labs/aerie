//! A squad's members, as the window reads them and a person changes them.
//!
//! One loopback route, for the reason `/board` and `/profile` are loopback (ADR 0037): the squad
//! belongs to the installation, and the person at the machine the hub runs on is the one who owns
//! it.
//!
//! - `GET /squad` answers the squads a person can pick, the selected squad's bots with the role each
//!   one carries and which one is the supervisor, and the roles §7.15 names. `?squad=<id>` names the
//!   squad; absent, the installation's first squad is used — the same one the board route draws.
//! - `POST /squad` reports one membership action: `join` (put a bot in the squad, moving it when it
//!   was in another), `role` (change a member's role), `role-create` (define a custom role name),
//!   `supervisor` (make a member the squad's one supervisor), or `remove` (take a bot out, and say
//!   what happened to the squad).
//!
//! **The profile's `squads` toggle bounds the surface.** With it off a read answers the toggle, no
//! squads, and a sentence saying the profile hides squads; a write is refused in the same words.
//! The toggle hides and deletes nothing: the rows stay, and the solo planner keeps working.
//!
//! **No role is read to decide anything here.** The store's membership calls decide who is a member
//! and who supervises; a role is shown, stored, and never consulted when a tool is deciding what it
//! may do (ADR 0028, kept by ADR 0047).

use aerie_core::{AerieError, Result};
use sqlx::AnyPool;

use crate::admin_api::Answer;

/// The path that reads and changes a squad's members.
pub const PATH: &str = "/squad";

/// The sentence a hidden squad surface answers with, so a read and a write say the same thing.
pub const HIDDEN: &str = "The usage profile hides squads; Settings → How you work turns them back on. \
                          Nothing was deleted.";

/// Answers the squad route: a read, or one membership action.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the body is not an action this route has, when a write names
/// no bot, or when the named squad does not exist; [`AerieError::PolicyDenied`] when the profile
/// hides squads or the store refuses the change in its own sentence; and [`AerieError::Storage`]
/// when a row cannot be read or written.
pub async fn answer(pool: &AnyPool, target: &str, body: Option<&[u8]>) -> Result<Answer> {
    let on = aerie_store::profiles::current(pool).await?.squads;
    if !on {
        return hidden(pool, body).await;
    }
    let named = named_squad(target);
    let Some(body) = body else {
        let squad = match named.as_deref() {
            Some(named) => Some(exists(pool, named).await?),
            None => aerie_store::squads::first(pool).await?,
        };
        return read(pool, squad.as_deref(), "", on).await;
    };
    let Ok(request) = serde_json::from_slice::<Request>(body) else {
        return Err(AerieError::Invalid(
            "the body is not a squad action: it needs an `action`".to_owned(),
        ));
    };
    let action = request.action.trim();
    // A squad that does not exist yet cannot be resolved, so create comes before the resolvers.
    if action == "create" {
        return create(pool, &request, on).await;
    }
    // A role is installation-wide and needs no squad to exist first.
    if action == "role-create" {
        return create_role(pool, &request, named.as_deref(), on).await;
    }
    let squad = selected_squad(pool, &request, named.as_deref()).await?;
    let said = apply(pool, &squad, action, &request).await?;
    read(pool, Some(&squad), &said, on).await
}

/// Answers a read or write while the profile hides squads.
async fn hidden(pool: &AnyPool, body: Option<&[u8]>) -> Result<Answer> {
    if body.is_some() {
        return Err(AerieError::PolicyDenied(HIDDEN.to_owned()));
    }
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "on": false,
            "hidden": true,
            "squads": Vec::<serde_json::Value>::new(),
            "squad": serde_json::Value::Null,
            "members": Vec::<serde_json::Value>::new(),
            "roles": aerie_store::bots::all_roles(pool).await?,
            "message": HIDDEN,
        }),
    })
}

/// The `squad` query value, when the route target carries one.
fn named_squad(target: &str) -> Option<String> {
    let query = target.split_once('?').map_or("", |(_, query)| query);
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| *key == "squad")
        .map(|(_, value)| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// The squad named by the request body or query, or the installation's first squad.
async fn chosen_squad(
    pool: &AnyPool,
    request: &Request,
    named: Option<&str>,
) -> Result<Option<String>> {
    match request.squad.as_deref().map(str::trim) {
        Some(named) if !named.is_empty() => Ok(Some(exists(pool, named).await?)),
        _ => match named {
            Some(named) if !named.is_empty() => Ok(Some(exists(pool, named).await?)),
            _ => aerie_store::squads::first(pool).await,
        },
    }
}

/// The resolved squad for an action, or the refusal when no squad exists yet.
async fn selected_squad(pool: &AnyPool, request: &Request, named: Option<&str>) -> Result<String> {
    chosen_squad(pool, request, named).await?.ok_or_else(|| {
        AerieError::Invalid(
            "there is no squad yet; create one, or a profile with squads on makes one".to_owned(),
        )
    })
}

/// The `name` field one action needs.
fn required_name<'a>(request: &'a Request, action: &str) -> Result<&'a str> {
    request
        .name
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| AerieError::Invalid(format!("{action} needs `name`")))
}

/// The role name a `role-create` request carries, from `name` or the older `role` key.
fn role_create_name(request: &Request) -> Result<&str> {
    request
        .name
        .as_deref()
        .or(request.role.as_deref())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| AerieError::Invalid("role-create needs `name`".to_owned()))
}

/// Creates a squad and its board from the window.
async fn create(pool: &AnyPool, request: &Request, on: bool) -> Result<Answer> {
    let name = required_name(request, "create")?;
    let owner = aerie_store::current_owner(pool).await?.user_id.to_string();
    let created = aerie_store::squads::add(pool, &owner, name).await?;
    // A squad made in the window gets the board it is for, through the same store call the
    // empty board's add action and the command line use. A squad from the command line keeps
    // the board it already has, and no second writer is introduced.
    aerie_store::board::create_board(pool, &created, "Board").await?;
    read(pool, Some(&created), &format!("{name:?} is a squad."), on).await
}

/// Defines a custom role and answers the squad surface.
async fn create_role(
    pool: &AnyPool,
    request: &Request,
    named: Option<&str>,
    on: bool,
) -> Result<Answer> {
    let name = role_create_name(request)?;
    let role = aerie_store::bots::add_custom_role(pool, name).await?;
    let selected = chosen_squad(pool, request, named).await?;
    read(
        pool,
        selected.as_deref(),
        &format!("{role:?} is a role."),
        on,
    )
    .await
}

/// Applies one membership action to the squad and returns the sentence for the surface.
async fn apply(pool: &AnyPool, squad: &str, action: &str, request: &Request) -> Result<String> {
    match action {
        "join" => {
            let bot = required(&request.bot, "join")?;
            let member = aerie_store::membership::join(pool, squad, bot).await?;
            Ok(format!("{} is in the squad.", member.name))
        }
        "role" => set_role(pool, squad, request).await,
        "supervisor" => {
            let bot = required(&request.bot, "supervisor")?;
            let member = aerie_store::membership::set_supervisor(pool, squad, bot).await?;
            Ok(format!("{} supervises the squad.", member.name))
        }
        "remove" => {
            let bot = required(&request.bot, "remove")?;
            Ok(aerie_store::membership::remove(pool, squad, bot).await?)
        }
        other => Err(AerieError::Invalid(format!(
            "{other:?} is not a squad action; the actions are create, join, role, role-create, \
             supervisor, and remove"
        ))),
    }
}

/// Changes one member's role and names the result.
async fn set_role(pool: &AnyPool, squad: &str, request: &Request) -> Result<String> {
    let bot = required(&request.bot, "role")?;
    let role = required_role(&request.role)?;
    aerie_store::membership::set_role(pool, squad, bot, role).await?;
    let member = aerie_store::membership::members(pool, squad)
        .await?
        .into_iter()
        .find(|member| member.name == bot.trim() || member.id == bot.trim());
    Ok(match member {
        Some(member) => format!(
            "{} is the squad's {}.",
            member.name,
            role_name(&member.role)
        ),
        None => "The role was changed.".to_owned(),
    })
}

/// The role's name in a sentence, or the stored value when it is empty.
fn role_name(role: &str) -> String {
    if role.trim().is_empty() {
        "bot with no role".to_owned()
    } else {
        role.to_owned()
    }
}

/// Answers the read: the squads, the selected one, and its bots.
async fn read(pool: &AnyPool, squad: Option<&str>, said: &str, on: bool) -> Result<Answer> {
    let squads = aerie_store::squads::every(pool).await?;
    let selected = match squad {
        Some(squad) => squads.iter().find(|known| known.id == squad),
        None => squads.first(),
    };
    let Some(selected) = selected else {
        return Ok(Answer {
            status: 200,
            body: serde_json::json!({
                "on": on,
                "hidden": !on,
                "squads": Vec::<serde_json::Value>::new(),
                "squad": serde_json::Value::Null,
                "members": Vec::<serde_json::Value>::new(),
                "roles": aerie_store::bots::all_roles(pool).await?,
                "message": if said.is_empty() {
                    "There is no squad yet; a profile with squads on makes one.".to_owned()
                } else {
                    said.to_owned()
                },
            }),
        });
    };
    let members = aerie_store::membership::members(pool, &selected.id).await?;
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "on": on,
            "hidden": false,
            "squads": squads
                .iter()
                .map(|squad| serde_json::json!({"id": squad.id, "name": squad.name}))
                .collect::<Vec<_>>(),
            "squad": {"id": selected.id, "name": selected.name},
            "members": members
                .iter()
                .map(|member| serde_json::json!({
                    "id": member.id,
                    "name": member.name,
                    "role": member.role,
                    "supervisor": member.supervisor,
                }))
                .collect::<Vec<_>>(),
            "roles": aerie_store::bots::all_roles(pool).await?,
            "message": if said.is_empty() {
                if members.is_empty() {
                    "This squad has no bots; add one.".to_owned()
                } else {
                    String::new()
                }
            } else {
                said.to_owned()
            },
        }),
    })
}

/// The squad with this identifier, or a refusal naming it.
async fn exists(pool: &AnyPool, squad: &str) -> Result<String> {
    let found: Option<String> = sqlx::query_scalar("SELECT id FROM squads WHERE id = $1")
        .bind(squad)
        .fetch_optional(pool)
        .await?;
    found.ok_or_else(|| AerieError::Invalid(format!("there is no squad with identifier {squad:?}")))
}

/// One named field, or the sentence saying the action needs it.
fn required<'a>(field: &'a Option<String>, action: &str) -> Result<&'a str> {
    field
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| AerieError::Invalid(format!("{action} needs `bot`")))
}

/// The role an action names, or the sentence saying the action needs one.
fn required_role(role: &Option<String>) -> Result<&str> {
    role.as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| AerieError::Invalid("role needs `role`".to_owned()))
}

/// One membership action as the window sends it.
#[derive(serde::Deserialize)]
struct Request {
    action: String,
    #[serde(default)]
    squad: Option<String>,
    #[serde(default)]
    bot: Option<String>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn setup() -> (aerie_store::Store, String) {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let squad = aerie_store::squads::add(store.pool(), "owner", "alpha")
            .await
            .unwrap();
        aerie_store::profiles::apply(store.pool(), aerie_store::profiles::SMALL_TEAM)
            .await
            .unwrap();
        (store, squad)
    }

    async fn json(pool: &AnyPool, target: &str, body: Option<&[u8]>) -> serde_json::Value {
        let answer = answer(pool, target, body).await.unwrap();
        assert_eq!(answer.status, 200);
        answer.body
    }

    #[tokio::test]
    async fn a_squad_is_created_and_named_from_the_window() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        aerie_store::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        aerie_store::profiles::apply(store.pool(), aerie_store::profiles::SMALL_TEAM)
            .await
            .unwrap();
        // A profile with squads on gives the installation its default squad; a person adds named
        // ones beside it.
        let initial = json(store.pool(), "", None).await;
        assert_eq!(initial["squad"]["name"], "Default");
        let first = json(
            store.pool(),
            "",
            Some(br#"{"action":"create","name":"alpha"}"#),
        )
        .await;
        assert_eq!(first["squad"]["name"], "alpha");
        assert_eq!(first["squads"].as_array().unwrap().len(), 2);
        let second = json(
            store.pool(),
            "",
            Some(br#"{"action":"create","name":"beta"}"#),
        )
        .await;
        assert_eq!(second["squads"].as_array().unwrap().len(), 3);
        assert_eq!(second["squad"]["name"], "beta", "the new squad is selected");
        // The store's own sentence names the duplicate, and the cap is still the store's.
        let refused = answer(
            store.pool(),
            "",
            Some(br#"{"action":"create","name":"alpha"}"#),
        )
        .await
        .unwrap_err();
        assert!(
            refused.message().contains("already have a squad called"),
            "{}",
            refused.message()
        );
    }

    #[tokio::test]
    async fn the_read_names_the_members_their_roles_and_the_supervisor() {
        let (store, squad) = setup().await;
        let body = json(store.pool(), &format!("?squad={squad}"), None).await;
        assert_eq!(body["on"], true);
        assert_eq!(body["squad"]["id"], squad.as_str());
        let names: Vec<&str> = body["members"]
            .as_array()
            .unwrap()
            .iter()
            .map(|member| member["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["Coordinator", "Implementer", "Verifier"]);
        assert_eq!(body["members"][0]["role"], "coordinator");
        assert_eq!(body["members"][0]["supervisor"], true);
        assert_eq!(body["members"][1]["role"], "worker");
        assert_eq!(body["roles"].as_array().unwrap().len(), 7);
    }

    #[tokio::test]
    async fn an_action_joins_changes_the_role_and_sets_the_supervisor() {
        let (store, squad) = setup().await;
        aerie_store::bots::add(store.pool(), "Extra", "", "")
            .await
            .unwrap();
        let joined = json(
            store.pool(),
            &format!("?squad={squad}"),
            Some(br#"{"action":"join","bot":"Extra"}"#),
        )
        .await;
        assert_eq!(joined["members"].as_array().unwrap().len(), 4);
        assert!(joined["message"].as_str().unwrap().contains("in the squad"));
        let roled = json(
            store.pool(),
            &format!("?squad={squad}"),
            Some(br#"{"action":"role","bot":"Extra","role":"coordinator"}"#),
        )
        .await;
        let extra = roled["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|member| member["name"] == "Extra")
            .unwrap();
        assert_eq!(extra["role"], "coordinator");
        // The small team profile named Coordinator its supervisor, so the route refuses a second
        // one until the first leaves. Removing it clears the field, and Extra can then take it.
        let refused = answer(
            store.pool(),
            &format!("?squad={squad}"),
            Some(br#"{"action":"supervisor","bot":"Extra"}"#),
        )
        .await
        .unwrap_err();
        assert!(
            refused.message().contains("Coordinator"),
            "{}",
            refused.message()
        );
        let left = json(
            store.pool(),
            &format!("?squad={squad}"),
            Some(br#"{"action":"remove","bot":"Coordinator"}"#),
        )
        .await;
        assert!(
            left["message"].as_str().unwrap().contains("no supervisor"),
            "{}",
            left["message"]
        );
        let supervised = json(
            store.pool(),
            &format!("?squad={squad}"),
            Some(br#"{"action":"supervisor","bot":"Extra"}"#),
        )
        .await;
        let extra = supervised["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|member| member["name"] == "Extra")
            .unwrap();
        assert_eq!(extra["supervisor"], true);
        // A second supervisor is refused in the store's sentence, naming the first.
        let refused = answer(
            store.pool(),
            &format!("?squad={squad}"),
            Some(br#"{"action":"supervisor","bot":"Implementer"}"#),
        )
        .await
        .unwrap_err();
        assert!(refused.message().contains("Extra"), "{}", refused.message());
        assert!(refused.message().contains("exactly one"));
    }

    #[tokio::test]
    async fn removing_the_last_member_says_the_squad_went_with_it() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let squad = aerie_store::squads::add(store.pool(), "owner", "alpha")
            .await
            .unwrap();
        // Squads on, and no profile bots: Worker is the squad's only member.
        let mut profile = aerie_store::profiles::current(store.pool()).await.unwrap();
        profile.name = aerie_store::profiles::CUSTOM.to_owned();
        profile.squads = true;
        aerie_store::profiles::set_toggles(store.pool(), &profile)
            .await
            .unwrap();
        aerie_store::bots::add(store.pool(), "Worker", "", "")
            .await
            .unwrap();
        json(
            store.pool(),
            &format!("?squad={squad}"),
            Some(br#"{"action":"join","bot":"Worker"}"#),
        )
        .await;
        let removed = json(
            store.pool(),
            &format!("?squad={squad}"),
            Some(br#"{"action":"remove","bot":"Worker"}"#),
        )
        .await;
        let said = removed["message"].as_str().unwrap();
        assert!(said.contains("last bot"), "{said}");
        assert_eq!(removed["squads"].as_array().unwrap().len(), 0);
        assert!(removed["squad"].is_null());
    }

    #[tokio::test]
    async fn the_profile_toggle_hides_squads_and_refuses_a_write() {
        let (store, _squad) = setup().await;
        // Solo is the default and has squads off.
        let body = json(store.pool(), "", None).await;
        assert_eq!(body["on"], true, "small team has squads on");
        aerie_store::profiles::set_toggles(
            store.pool(),
            &aerie_store::profiles::Profile {
                name: aerie_store::profiles::CUSTOM.to_owned(),
                squads: false,
                ..aerie_store::profiles::current(store.pool()).await.unwrap()
            },
        )
        .await
        .unwrap();
        let hidden = json(store.pool(), "", None).await;
        assert_eq!(hidden["on"], false);
        assert!(hidden["message"].as_str().unwrap().contains("hides squads"));
        assert_eq!(hidden["members"].as_array().unwrap().len(), 0);
        let refused = answer(
            store.pool(),
            "",
            Some(br#"{"action":"join","bot":"Aerie"}"#),
        )
        .await
        .unwrap_err();
        assert!(refused.message().contains("hides squads"));
    }

    #[tokio::test]
    async fn an_unknown_action_and_an_unknown_squad_are_refused_by_name() {
        let (store, squad) = setup().await;
        let refused = answer(
            store.pool(),
            &format!("?squad={squad}"),
            Some(br#"{"action":"promote"}"#),
        )
        .await
        .unwrap_err();
        assert!(refused.message().contains("is not a squad action"));
        let unnamed = answer(
            store.pool(),
            &format!("?squad={squad}"),
            Some(br#"{"action":"join"}"#),
        )
        .await
        .unwrap_err();
        assert!(unnamed.message().contains("needs `bot`"));
        let squad_refused = answer(store.pool(), "?squad=nowhere", None)
            .await
            .unwrap_err();
        assert!(squad_refused.message().contains("no squad with identifier"));
    }

    #[tokio::test]
    async fn a_custom_role_is_created_and_assigned_from_the_window() {
        let (store, squad) = setup().await;
        let target = format!("?squad={squad}");
        // A custom role does not exist until it is defined.
        let before = answer(
            store.pool(),
            &target,
            Some(br#"{"action":"role","bot":"Implementer","role":"auditor"}"#),
        )
        .await;
        assert!(before.is_err());
        let created = json(
            store.pool(),
            &target,
            Some(br#"{"action":"role-create","name":"Auditor"}"#),
        )
        .await;
        let roles = created["roles"].as_array().unwrap();
        assert!(roles.iter().any(|role| role == "auditor"), "{created}");
        assert!(
            created["message"]
                .as_str()
                .unwrap()
                .contains("\"auditor\" is a role"),
            "{created}"
        );
        let assigned = json(
            store.pool(),
            &target,
            Some(br#"{"action":"role","bot":"Implementer","role":"auditor"}"#),
        )
        .await;
        let member = assigned["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|member| member["name"] == "Implementer")
            .unwrap();
        assert_eq!(member["role"], "auditor");
        let reserved = answer(
            store.pool(),
            &target,
            Some(br#"{"action":"role-create","name":"reviewer"}"#),
        )
        .await;
        assert!(reserved.is_err());
        store.close().await;
    }
}
