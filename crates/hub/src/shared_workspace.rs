//! The squad's shared workspace, as the window reads it: the files, one file's text, its diff, and
//! its whole history.
//!
//! One loopback route, for the reason `/board` and `/squad` are loopback (ADR 0037): the workspace
//! belongs to the installation, and the person at the machine the hub runs on is the one who owns
//! it. It is **read only**. A version names the bot that wrote it, and a window has no bot to name,
//! so the window does not write; the tools do, and every one of them records its bot.
//!
//! - `GET /shared-workspace` answers the selected squad's files, the selected file's newest text,
//!   and the file's versions newest first, each with the diff it recorded. `?squad=<id>` names the
//!   squad, `?path=<file>` the file, and `?version=<n>` a past version instead of the newest.
//!
//! **The profile's `workspace` toggle bounds the surface.** With it off a read answers no files and
//! a sentence saying the profile hides the workspace. The toggle hides and deletes nothing: every
//! version stays in the store, and turning the toggle on brings the history back.
//!
//! The text is returned to the window as the store holds it. It is *not* labelled as data here: the
//! label belongs on the path into a model's context, and `crate::tools::quote_as_data` is where
//! that happens.

use aerie_core::{AerieError, Result};
use sqlx::AnyPool;

use crate::admin_api::Answer;

/// The path that reads a squad's shared workspace.
pub const PATH: &str = "/shared-workspace";

/// The sentence a hidden workspace answers with, so a read says what happened.
pub const HIDDEN: &str = "The usage profile hides the shared workspace; Settings → How you work \
                          turns it back on. Nothing was deleted.";

/// How many versions the window is offered at once.
///
/// A history is not truncated by this: the window shows the newest hundred and the store keeps
/// every one, which is the difference between a page and a record.
pub const HISTORY: i64 = 100;

/// Answers the workspace route.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the named squad does not exist, when the named file is not
/// a path inside the workspace, or when the named version is not a number; and
/// [`AerieError::Storage`] when a row cannot be read.
pub async fn answer(pool: &AnyPool, target: &str) -> Result<Answer> {
    let profile = aerie_store::profiles::current(pool).await?;
    let query = target.split_once('?').map_or("", |(_, query)| query);
    let named = value_of(query, "squad");
    let squads = aerie_store::squads::every(pool).await?;
    let selected = match named {
        Some(named) => squads.iter().find(|squad| squad.id == named),
        None => squads.first(),
    };
    let Some(selected) = selected else {
        return Ok(Answer {
            status: 200,
            body: serde_json::json!({
                "on": profile.workspace,
                "hidden": !profile.workspace,
                "squads": Vec::<serde_json::Value>::new(),
                "squad": serde_json::Value::Null,
                "files": Vec::<serde_json::Value>::new(),
                "template": aerie_store::squad_workspace::TEMPLATE,
                "path": "",
                "content": "",
                "version": 0,
                "hash": "",
                "diff": "",
                "versions": Vec::<serde_json::Value>::new(),
                "message": if profile.workspace {
                    "There is no squad yet, so there is no shared workspace.".to_owned()
                } else {
                    HIDDEN.to_owned()
                },
            }),
        });
    };
    if !profile.workspace {
        return Ok(Answer {
            status: 200,
            body: serde_json::json!({
                "on": false,
                "hidden": true,
                "squads": squads
                    .iter()
                    .map(|squad| serde_json::json!({"id": squad.id, "name": squad.name}))
                    .collect::<Vec<_>>(),
                "squad": {"id": selected.id, "name": selected.name},
                "files": Vec::<serde_json::Value>::new(),
                "template": aerie_store::squad_workspace::TEMPLATE,
                "path": "",
                "content": "",
                "version": 0,
                "hash": "",
                "diff": "",
                "versions": Vec::<serde_json::Value>::new(),
                "message": HIDDEN,
            }),
        });
    }
    let files = aerie_store::squad_workspace::list(pool, &selected.id).await?;
    // The file the window draws: the one it named, or the first that exists, or the file the
    // template puts first — a workspace with no version yet still has a shape to show.
    let path = value_of(query, "path")
        .or_else(|| files.first().map(|file| file.path.clone()))
        .unwrap_or_else(|| aerie_store::squad_workspace::BOARD_FILE.to_owned());
    let wanted = match value_of(query, "version") {
        Some(named) => Some(named.trim().parse::<i64>().map_err(|_| {
            AerieError::Invalid(format!(
                "{named:?} is not a version number; a version is a whole number from one"
            ))
        })?),
        None => None,
    };
    let versions =
        aerie_store::squad_workspace::history(pool, &selected.id, &path, HISTORY).await?;
    let shown = match wanted {
        Some(named) => versions.iter().find(|version| version.version == named),
        None => versions.first(),
    };
    let message = if files.is_empty() {
        format!(
            "The squad's workspace has no files yet. It will hold {} when a bot writes one.",
            aerie_store::squad_workspace::TEMPLATE.join(", ")
        )
    } else if shown.is_none() && wanted.is_some() {
        format!("{path:?} has no version {}.", wanted.unwrap_or_default())
    } else {
        String::new()
    };
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "on": true,
            "hidden": false,
            "squads": squads
                .iter()
                .map(|squad| serde_json::json!({"id": squad.id, "name": squad.name}))
                .collect::<Vec<_>>(),
            "squad": {"id": selected.id, "name": selected.name},
            "files": files
                .iter()
                .map(|file| serde_json::json!({
                    "path": file.path,
                    "version": file.version,
                    "hash": file.hash,
                    "chars": file.chars,
                    "author": file.author_name,
                    "at": file.at,
                    "when": when(file.at),
                }))
                .collect::<Vec<_>>(),
            "template": aerie_store::squad_workspace::TEMPLATE,
            "path": path,
            "content": shown.map(|version| version.content.clone()).unwrap_or_default(),
            "version": shown.map(|version| version.version).unwrap_or(0),
            "hash": shown.map(|version| version.hash.clone()).unwrap_or_default(),
            "diff": shown.map(|version| version.diff.clone()).unwrap_or_default(),
            "versions": versions
                .iter()
                .map(|version| serde_json::json!({
                    "version": version.version,
                    "hash": version.hash,
                    "author": version.author_name,
                    "at": version.at,
                    "when": when(version.at),
                    "diff": version.diff,
                }))
                .collect::<Vec<_>>(),
            "message": message,
        }),
    })
}

/// A Unix timestamp as a person reads it, in UTC.
///
/// The window draws the string; it does not do date arithmetic, and a time a person cannot read is
/// a time they cannot check against the decision they remember making.
#[must_use]
pub fn when(unix: i64) -> String {
    chrono::DateTime::from_timestamp(unix, 0).map_or_else(
        || format!("{unix} (Unix seconds)"),
        |moment| moment.format("%Y-%m-%d %H:%M UTC").to_string(),
    )
}

/// One query value, decoded enough for an identifier, a file name, or a number.
fn value_of(query: &str, name: &str) -> Option<String> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| {
            value
                .replace("%20", " ")
                .replace("%2F", "/")
                .trim()
                .to_owned()
        })
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A store with a squad and one member bot, and two versions of one file.
    async fn setup() -> (aerie_store::Store, String) {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let squad = aerie_store::squads::add(store.pool(), "owner", "alpha")
            .await
            .unwrap();
        aerie_store::bots::add(store.pool(), "Worker", "", "")
            .await
            .unwrap();
        aerie_store::membership::join(store.pool(), &squad, "Worker")
            .await
            .unwrap();
        let mut profile = aerie_store::profiles::current(store.pool()).await.unwrap();
        profile.workspace = true;
        aerie_store::profiles::set_toggles(store.pool(), &profile)
            .await
            .unwrap();
        for content in ["# Status\n", "# Status\n\n- one\n"] {
            aerie_store::squad_workspace::write(
                store.pool(),
                &squad,
                "status.md",
                content,
                "Worker",
                None,
            )
            .await
            .unwrap();
        }
        aerie_store::squad_workspace::write(
            store.pool(),
            &squad,
            "runbooks/deploy.md",
            "steps\n",
            "Worker",
            None,
        )
        .await
        .unwrap();
        (store, squad)
    }

    /// Calls the route and parses its answer.
    async fn route(store: &aerie_store::Store, target: &str) -> serde_json::Value {
        let response = answer(store.pool(), target).await.unwrap();
        assert_eq!(response.status, 200);
        response.body
    }

    #[tokio::test]
    async fn the_route_lists_files_and_shows_a_diff_and_the_whole_history() {
        let (store, squad) = setup().await;
        let data = route(&store, &format!("?squad={squad}")).await;
        assert_eq!(data["on"], true);
        assert_eq!(data["hidden"], false);
        assert_eq!(data["squad"]["name"], "alpha");
        assert_eq!(data["files"].as_array().unwrap().len(), 2);
        assert_eq!(
            data["path"], "runbooks/deploy.md",
            "the first file in path order is drawn when none is named"
        );

        let named = route(&store, &format!("?squad={squad}&path=status.md")).await;
        assert_eq!(named["path"], "status.md");
        assert_eq!(named["version"], 2);
        assert_eq!(named["content"], "# Status\n\n- one\n");
        assert_eq!(
            named["diff"], "@@ -1,1 +1,3 @@\n # Status\n+\n+- one\n",
            "the diff is the one the version recorded"
        );
        let versions = named["versions"].as_array().unwrap();
        assert_eq!(versions.len(), 2);
        assert_eq!(versions[0]["version"], 2);
        assert_eq!(versions[1]["version"], 1);
        assert!(versions[1]["diff"].as_str().unwrap().contains("+# Status"));
        assert_eq!(versions[0]["author"], "Worker");
        store.close().await;
    }

    #[tokio::test]
    async fn the_route_reads_a_past_version_by_number() {
        let (store, squad) = setup().await;
        let past = route(&store, &format!("?squad={squad}&path=status.md&version=1")).await;
        assert_eq!(past["version"], 1);
        assert_eq!(past["content"], "# Status\n");
        assert_eq!(past["versions"].as_array().unwrap().len(), 2);

        let missing = route(&store, &format!("?squad={squad}&path=status.md&version=9")).await;
        assert_eq!(missing["version"], 0);
        assert!(
            missing["message"]
                .as_str()
                .unwrap()
                .contains("has no version 9"),
            "{}",
            missing["message"]
        );
        store.close().await;
    }

    #[tokio::test]
    async fn the_profile_toggle_hides_the_workspace_and_deletes_nothing() {
        let (store, squad) = setup().await;
        let mut profile = aerie_store::profiles::current(store.pool()).await.unwrap();
        profile.workspace = false;
        aerie_store::profiles::set_toggles(store.pool(), &profile)
            .await
            .unwrap();
        let hidden = route(&store, &format!("?squad={squad}")).await;
        assert_eq!(hidden["on"], false);
        assert_eq!(hidden["hidden"], true);
        assert_eq!(hidden["files"].as_array().unwrap().len(), 0);
        assert!(
            hidden["message"]
                .as_str()
                .unwrap()
                .contains("Nothing was deleted"),
            "{}",
            hidden["message"]
        );
        // The versions are still there, and turning the toggle back on brings them back.
        assert_eq!(
            aerie_store::squad_workspace::history(store.pool(), &squad, "status.md", 10)
                .await
                .unwrap()
                .len(),
            2
        );
        profile.workspace = true;
        aerie_store::profiles::set_toggles(store.pool(), &profile)
            .await
            .unwrap();
        let shown = route(&store, &format!("?squad={squad}")).await;
        assert_eq!(shown["on"], true);
        assert_eq!(shown["files"].as_array().unwrap().len(), 2);
        store.close().await;
    }

    #[tokio::test]
    async fn the_route_refuses_a_path_outside_the_workspace() {
        let (store, squad) = setup().await;
        for path in ["..%2F..%2Fetc%2Fpasswd", "../../etc/passwd", "/etc/passwd"] {
            let refused = answer(store.pool(), &format!("?squad={squad}&path={path}")).await;
            assert!(refused.is_err(), "{path} was accepted");
        }
        store.close().await;
    }

    #[tokio::test]
    async fn an_unknown_squad_is_answered_with_no_workspace_rather_than_a_guess() {
        let (store, _squad) = setup().await;
        let data = route(&store, "?squad=no-such-squad").await;
        assert_eq!(data["squad"], serde_json::Value::Null);
        assert_eq!(data["files"].as_array().unwrap().len(), 0);
        store.close().await;
    }
}
