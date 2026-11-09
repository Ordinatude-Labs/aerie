//! The usage profile, as the window reads and changes it.
//!
//! One loopback route, for the reason `/bots` is loopback (ADR 0037): the person at the machine the
//! hub runs on already owns the installation, and the answer is the installation's, not one client's.
//!
//! - `GET /profile` answers the question's current answer, the four answers that exist, and the bots
//!   the installation has with their roles;
//! - `POST /profile` records a new answer and applies it, and says what was created and what was
//!   left in place.
//!
//! The route writes through [`aerie_store::profiles`] and [`aerie_store::squads`]. It does not
//! create a bot itself: a profile that names a bot calls the same store call a person's "new bot"
//! does, which is ADR 0028's refusal kept by ADR 0047.

use aerie_core::{AerieError, Result};
use sqlx::AnyPool;

use crate::admin_api::Answer;

/// The path that reads and changes the usage profile.
pub const PATH: &str = "/profile";

/// Answers the profile route: the current answer, or a new one.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the body is not an answer the store takes, and
/// [`AerieError::Storage`] when a row cannot be read or written.
pub async fn answer(pool: &AnyPool, body: Option<&[u8]>) -> Result<Answer> {
    let Some(body) = body else {
        return Ok(Answer {
            status: 200,
            body: serde_json::json!({
                "profile": view(&aerie_store::profiles::current(pool).await?),
                "profiles": aerie_store::profiles::PROFILES,
                "bots": bots(pool).await?,
                "cap": aerie_store::squads::cap(pool).await?,
            }),
        });
    };
    let Ok(request) = serde_json::from_slice::<Request>(body) else {
        return Err(AerieError::Invalid(
            "the body is not a usage profile: it needs a profile name".to_owned(),
        ));
    };
    let name = request.profile.trim();
    if name.is_empty() {
        return Err(AerieError::Invalid(
            "the body names no usage profile".to_owned(),
        ));
    }
    let named = aerie_store::profiles::parse(name)?;
    // Custom is the answer "keep what I chose", so it is the only one whose toggles come from the
    // request. A named profile's toggles are its template, and sending both would let a caller
    // store "solo" with squads on, which is a name that lies about what the window draws.
    let applied = if named == aerie_store::profiles::CUSTOM {
        let mut profile = aerie_store::profiles::current(pool).await?;
        profile.name = aerie_store::profiles::CUSTOM.to_owned();
        profile.squads = request.squads.unwrap_or(profile.squads);
        profile.board = request.board.unwrap_or(profile.board);
        profile.routines = request.routines.unwrap_or(profile.routines);
        profile.workspace = request.workspace.unwrap_or(profile.workspace);
        profile.lab = request.lab.unwrap_or(profile.lab);
        profile.integrations = request.integrations.unwrap_or(profile.integrations);
        let stored = aerie_store::profiles::set_toggles(pool, &profile).await?;
        aerie_store::profiles::Applied {
            profile: stored,
            created: Vec::new(),
            present: Vec::new(),
            kept: Vec::new(),
        }
    } else {
        aerie_store::profiles::apply(pool, named).await?
    };
    Ok(Answer {
        status: 200,
        body: serde_json::json!({
            "profile": view(&applied.profile),
            "created": applied.created,
            "present": applied.present,
            "kept": applied.kept,
            "message": applied.sentence(),
            "bots": bots(pool).await?,
            "cap": aerie_store::squads::cap(pool).await?,
        }),
    })
}

/// One profile as the window reads it.
fn view(profile: &aerie_store::profiles::Profile) -> serde_json::Value {
    serde_json::json!({
        "name": profile.name,
        "squads": profile.squads,
        "board": profile.board,
        "routines": profile.routines,
        "workspace": profile.workspace,
        "lab": profile.lab,
        "integrations": profile.integrations,
    })
}

/// The bots the installation has, with the role each one carries.
async fn bots(pool: &AnyPool) -> Result<serde_json::Value> {
    let bots = aerie_store::bots::list(pool).await?;
    Ok(serde_json::json!(
        bots.iter()
            .map(|bot| serde_json::json!({
                "name": bot.name,
                "role": bot.role,
                "enabled": bot.enabled,
            }))
            .collect::<Vec<_>>()
    ))
}

/// One answer as the window sends it.
#[derive(serde::Deserialize)]
struct Request {
    profile: String,
    /// The six toggles, read only for [`aerie_store::profiles::CUSTOM`]. An absent toggle keeps the
    /// stored value, so a window that knows about five surfaces cannot turn the sixth off by
    /// omission.
    #[serde(default)]
    squads: Option<bool>,
    #[serde(default)]
    board: Option<bool>,
    #[serde(default)]
    routines: Option<bool>,
    #[serde(default)]
    workspace: Option<bool>,
    #[serde(default)]
    lab: Option<bool>,
    #[serde(default)]
    integrations: Option<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn answer_json(pool: &AnyPool, body: Option<&[u8]>) -> serde_json::Value {
        let answer = answer(pool, body).await.unwrap();
        assert_eq!(answer.status, 200);
        answer.body
    }

    #[tokio::test]
    async fn a_fresh_hub_answers_solo_and_offers_the_four_profiles() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let body = answer_json(store.pool(), None).await;
        assert_eq!(body["profile"]["name"], "solo");
        assert_eq!(body["profile"]["squads"], false);
        assert_eq!(body["profiles"].as_array().unwrap().len(), 4);
        assert_eq!(body["cap"], 3);
    }

    #[tokio::test]
    async fn applying_small_team_creates_two_bots_and_says_so() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let body = answer_json(store.pool(), Some(br#"{"profile":"small_team"}"#)).await;
        assert_eq!(body["created"].as_array().unwrap().len(), 2);
        assert_eq!(body["profile"]["squads"], true);
        assert!(body["profile"]["routines"] == false);
        let said = body["message"].as_str().unwrap();
        assert!(said.contains("Implementer"), "{said}");
        assert!(said.contains("Verifier"), "{said}");
        assert!(said.contains("no bot was deleted"), "{said}");
        let bots = body["bots"].as_array().unwrap();
        let roles: Vec<&str> = bots
            .iter()
            .map(|bot| bot["role"].as_str().unwrap_or_default())
            .collect();
        assert!(roles.contains(&"worker"));
        assert!(roles.contains(&"reviewer"));
    }

    #[tokio::test]
    async fn changing_the_profile_does_not_delete_the_bots_it_does_not_name() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        answer_json(store.pool(), Some(br#"{"profile":"release_squad"}"#)).await;
        let body = answer_json(store.pool(), Some(br#"{"profile":"solo"}"#)).await;
        assert_eq!(body["created"].as_array().unwrap().len(), 0);
        assert_eq!(body["kept"].as_array().unwrap().len(), 8);
        assert_eq!(
            body["bots"].as_array().unwrap().len(),
            9,
            "nine bots exist before and after"
        );
    }

    #[tokio::test]
    async fn custom_stores_the_toggles_it_was_given_and_keeps_the_others() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        answer_json(store.pool(), Some(br#"{"profile":"release_squad"}"#)).await;
        let body = answer_json(
            store.pool(),
            Some(br#"{"profile":"custom","routines":false}"#),
        )
        .await;
        assert_eq!(body["profile"]["name"], "custom");
        assert_eq!(body["profile"]["routines"], false);
        assert_eq!(body["profile"]["board"], true, "an absent toggle is kept");
        assert_eq!(body["created"].as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn an_unknown_profile_is_refused_and_named() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let refused = answer(store.pool(), Some(br#"{"profile":"everyone"}"#))
            .await
            .unwrap_err();
        assert!(refused.message().contains("solo"));
        assert!(
            answer(store.pool(), Some(br#"{"nope":true}"#))
                .await
                .is_err()
        );
    }
}
