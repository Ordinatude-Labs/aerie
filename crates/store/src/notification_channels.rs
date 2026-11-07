//! Notification channels: where a notification goes, as a row.
//!
//! A rule decides *what* to tell somebody and a channel decides *how* to reach them. The
//! two were one row until plan §7.49.158, which meant changing a URL meant changing every
//! rule that used it, and a Slack webhook URL — which is itself the secret — had to be
//! sealed once per rule.
//!
//! # The kinds are a closed set
//!
//! `local`, `desktop`, `webhook`, `slack`, `teams`, and `email`. Push is absent on purpose: it
//! needs a device, which is Phase 11, so a command that asks for it is refused by name and the
//! absence is a sentence rather than a row nothing reads.
//!
//! `desktop` was refused the same way while the desktop application was out of scope. It is in
//! scope now ([ADR 0030](../decisions/0030-native-desktop-app.md)), so the kind is a row the
//! window draws ([ADR 0034](../decisions/0034-a-desktop-notification-is-a-row-the-window-reads.md)).
//!
//! # A target is checked against its kind
//!
//! A URL over TLS, or plaintext to loopback, for the three HTTP kinds — the same rule the
//! secret providers, the model providers, and the peers follow. `smtp://` or `smtps://`
//! for email, with plaintext allowed only to loopback. `local` and `desktop` take no target at
//! all.

use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row};

/// The kinds of channel this build can deliver to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    /// One line on standard error and one audit row.
    Local,
    /// A signed JSON body posted to a URL.
    Webhook,
    /// A message posted to a Slack incoming webhook.
    Slack,
    /// A message card posted to a Teams incoming webhook.
    Teams,
    /// One message submitted over SMTP.
    Email,
    /// A row the window on this machine draws (ADR 0034).
    Desktop,
}

impl Kind {
    /// Returns the stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::Webhook => "webhook",
            Self::Slack => "slack",
            Self::Teams => "teams",
            Self::Email => "email",
            Self::Desktop => "desktop",
        }
    }

    /// Reads a kind.
    ///
    /// A kind this build cannot deliver to is refused with the phase that supplies it,
    /// because "unknown kind" would send an operator looking for a typo.
    ///
    /// # Errors
    ///
    /// Returns [`AerieError::Invalid`] for anything not in the set.
    pub fn parse(text: &str) -> Result<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "local" => Ok(Self::Local),
            "webhook" => Ok(Self::Webhook),
            "slack" => Ok(Self::Slack),
            "teams" => Ok(Self::Teams),
            "email" => Ok(Self::Email),
            "desktop" => Ok(Self::Desktop),
            "push" => Err(AerieError::Invalid(
                "a push channel needs a device, and the mobile track is dropped for this version (ADR 0029)".to_owned(),
            )),
            other => Err(AerieError::Invalid(format!(
                "{other:?} is not a channel kind; use local, desktop, webhook, slack, teams, or email"
            ))),
        }
    }

    /// True when this kind delivers over HTTP.
    #[must_use]
    pub const fn is_http(self) -> bool {
        matches!(self, Self::Webhook | Self::Slack | Self::Teams)
    }
}

/// One channel.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Channel {
    /// The identifier.
    pub id: String,
    /// The name a rule types.
    pub name: String,
    /// How it delivers.
    pub kind: String,
    /// Where it delivers, masked for a kind whose URL is a secret.
    pub target: String,
    /// The SMTP account name, when the kind is email.
    pub username: Option<String>,
    /// Where an email is sent, when the kind is email.
    pub recipient: Option<String>,
    /// Whether a delivery may use it.
    pub enabled: bool,
}

/// What one `add` needs.
#[derive(Clone, Debug)]
pub struct NewChannel<'a> {
    /// The name, with no spaces.
    pub name: &'a str,
    /// The kind, as text so the caller can refuse one it cannot deliver to.
    pub kind: Kind,
    /// `local` for the local kind, a URL for an HTTP kind, `smtp://host:port` for email.
    pub target: &'a str,
    /// The SMTP account name.
    pub username: Option<&'a str>,
    /// Where an email is sent. Required for the email kind and refused for the others.
    pub recipient: Option<&'a str>,
    /// The secret, already sealed with the master key.
    pub secret_encrypted: Option<&'a str>,
}

/// True when an HTTP target is one this workspace will send to.
fn http_target_safe(target: &str) -> bool {
    let rest = match target.strip_prefix("https://") {
        Some(rest) => return !rest.is_empty(),
        None => target.strip_prefix("http://").unwrap_or(""),
    };
    if rest.is_empty() {
        return false;
    }
    let host = rest
        .split(['/', ':', '?'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]")
}

/// Returns true when an SMTP target is one this workspace will send to.
fn mail_target_safe(target: &str) -> bool {
    let (secure, rest) = if let Some(rest) = target.strip_prefix("smtps://") {
        (true, rest)
    } else if let Some(rest) = target.strip_prefix("smtp://") {
        (false, rest)
    } else {
        return false;
    };
    let Some((host, port)) = rest.rsplit_once(':') else {
        return false;
    };
    if host.is_empty() || port.parse::<u16>().map(|p| p == 0).unwrap_or(true) {
        return false;
    }
    if secure {
        return true;
    }
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    matches!(bare, "127.0.0.1" | "localhost" | "::1")
}

/// True when a target is the one its kind requires.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] with the sentence that says what the kind takes.
fn check_target(kind: Kind, target: &str) -> Result<()> {
    match kind {
        Kind::Local | Kind::Desktop => {
            if target == "local" {
                Ok(())
            } else {
                Err(AerieError::Invalid(format!(
                    "a {} channel has no target; write `local`",
                    kind.as_str()
                )))
            }
        }
        Kind::Email => {
            if mail_target_safe(target) {
                Ok(())
            } else {
                Err(AerieError::Invalid(format!(
                    "the email target {target:?} is not `smtp://host:port` or `smtps://host:port`; \
                     plaintext to anything but loopback is refused"
                )))
            }
        }
        _ => {
            if http_target_safe(target) {
                Ok(())
            } else {
                Err(AerieError::Invalid(format!(
                    "the target {target:?} is not safe; use https, or http to a loopback address"
                )))
            }
        }
    }
}

/// Adds one channel and returns its identifier.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a name with a space, a target that its kind will not
/// take, or a name another channel already has.
pub async fn add(pool: &AnyPool, channel: &NewChannel<'_>) -> Result<String> {
    let name = channel.name.trim();
    if name.is_empty() || name.chars().any(char::is_whitespace) {
        return Err(AerieError::Invalid(
            "a channel needs a name with no spaces".to_owned(),
        ));
    }
    let target = channel.target.trim();
    check_target(channel.kind, target)?;
    if channel.kind == Kind::Email {
        // An email needs somewhere to go, and a recipient that is not an address is a row
        // that will fail at the first send.
        let recipient = channel.recipient.unwrap_or_default().trim();
        if !recipient.contains('@') || recipient.chars().any(char::is_whitespace) {
            return Err(AerieError::Invalid(
                "an email channel needs --recipient with one address".to_owned(),
            ));
        }
    } else if channel.recipient.is_some() {
        return Err(AerieError::Invalid(
            "only an email channel takes a recipient".to_owned(),
        ));
    }
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO notification_channels \
         (id, name, kind, target, username, recipient, secret_encrypted, enabled, created_at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, 1, $8)",
    )
    .bind(&id)
    .bind(name)
    .bind(channel.kind.as_str())
    .bind(target)
    .bind(channel.username)
    .bind(channel.recipient)
    .bind(channel.secret_encrypted)
    .bind(now_unix())
    .execute(pool)
    .await
    .map_err(|error| match error {
        sqlx::Error::Database(database) if database.is_unique_violation() => {
            AerieError::Invalid(format!("a channel called {name:?} already exists"))
        }
        other => AerieError::Storage(format!("add a notification channel: {other}")),
    })?;
    crate::append_audit(
        pool,
        None,
        None,
        "notification_channel.added",
        &serde_json::json!({
            "channel_id": id,
            "name": name,
            "kind": channel.kind.as_str(),
            // The host and never the path: a Slack URL is a secret and the audit chain is
            // read by more people than the store is.
            "target": mask(target),
        }),
    )
    .await?;
    Ok(id)
}

/// Returns the target with everything after the host hidden.
///
/// A Slack or Teams webhook URL carries its own credential in the path, so a listing that
/// printed it would publish the channel to anybody who reads the log or the audit chain.
#[must_use]
pub fn mask(target: &str) -> String {
    let Some((scheme, rest)) = target.split_once("://") else {
        return target.to_owned();
    };
    match rest.split_once('/') {
        Some((authority, _path)) => format!("{scheme}://{authority}/…"),
        None => target.to_owned(),
    }
}

/// Lists the channels, newest last.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn list(pool: &AnyPool) -> Result<Vec<Channel>> {
    let rows = sqlx::query(
        "SELECT id, name, kind, target, username, recipient, enabled FROM notification_channels \
         ORDER BY created_at, name",
    )
    .fetch_all(pool)
    .await?;
    rows.iter().map(row_to_channel).collect()
}

/// Returns one channel by name.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no channel has that name.
pub async fn get(pool: &AnyPool, name: &str) -> Result<Channel> {
    let row = sqlx::query(
        "SELECT id, name, kind, target, username, recipient, enabled FROM notification_channels \
         WHERE name = $1",
    )
    .bind(name.trim())
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| AerieError::NotFound(format!("a notification channel called {name:?}")))?;
    row_to_channel(&row)
}

/// Returns one channel by identifier, when it exists.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn by_id(pool: &AnyPool, id: &str) -> Result<Option<Channel>> {
    let row = sqlx::query(
        "SELECT id, name, kind, target, username, recipient, enabled FROM notification_channels \
         WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(pool)
    .await?;
    row.as_ref().map(row_to_channel).transpose()
}

/// Returns the target of one channel as it was stored.
///
/// A listing masks the path, because a Slack or Teams webhook URL is the credential. A
/// delivery needs the whole URL, so it reads it here and never from a listing.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn target_of(pool: &AnyPool, id: &str) -> Result<Option<String>> {
    let row = sqlx::query("SELECT target FROM notification_channels WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(row.try_get("target")?))
}

/// Returns the sealed secret of one channel.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn secret_of(pool: &AnyPool, id: &str) -> Result<Option<String>> {
    let row = sqlx::query("SELECT secret_encrypted FROM notification_channels WHERE id = $1")
        .bind(id)
        .fetch_optional(pool)
        .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(row.try_get("secret_encrypted")?)
}

/// Enables or disables one channel.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no channel has that name.
pub async fn set_enabled(pool: &AnyPool, name: &str, enabled: bool) -> Result<()> {
    let changed = sqlx::query("UPDATE notification_channels SET enabled = $2 WHERE name = $1")
        .bind(name.trim())
        .bind(i64::from(enabled))
        .execute(pool)
        .await?;
    if changed.rows_affected() != 1 {
        return Err(AerieError::NotFound(format!(
            "a notification channel called {name:?}"
        )));
    }
    Ok(())
}

/// Removes one channel.
///
/// A rule that named it keeps its row and loses the reference, because a rule is a decision
/// about what to tell somebody and removing a way to reach them does not undo it.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no channel has that name.
pub async fn remove(pool: &AnyPool, name: &str) -> Result<()> {
    let changed = sqlx::query("DELETE FROM notification_channels WHERE name = $1")
        .bind(name.trim())
        .execute(pool)
        .await?;
    if changed.rows_affected() != 1 {
        return Err(AerieError::NotFound(format!(
            "a notification channel called {name:?}"
        )));
    }
    Ok(())
}

fn row_to_channel(row: &sqlx::any::AnyRow) -> Result<Channel> {
    let target: String = row.try_get("target")?;
    Ok(Channel {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        kind: row.try_get("kind")?,
        target: mask(&target),
        username: row.try_get("username")?,
        recipient: row.try_get("recipient")?,
        enabled: row.try_get::<i64, _>("enabled")? != 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    async fn store() -> Store {
        let store = Store::open_memory().await.unwrap();
        crate::bootstrap_owner(store.pool(), "owner", "a long password 1", "Home")
            .await
            .unwrap();
        store
    }

    #[tokio::test]
    async fn a_channel_is_added_listed_and_masked() {
        let store = store().await;
        let id = add(
            store.pool(),
            &NewChannel {
                name: "ops-slack",
                kind: Kind::Slack,
                target: "https://hooks.slack.example/services/T0/B0/abcd1234",
                username: None,
                recipient: None,
                secret_encrypted: None,
            },
        )
        .await
        .unwrap();
        assert!(!id.is_empty());

        let channels = list(store.pool()).await.unwrap();
        assert_eq!(channels.len(), 1);
        assert_eq!(channels[0].name, "ops-slack");
        assert_eq!(channels[0].kind, "slack");
        assert!(channels[0].enabled);
        // The path of a Slack URL is the credential, so a listing must not carry it.
        assert_eq!(channels[0].target, "https://hooks.slack.example/…");
        assert!(
            !channels[0].target.contains("abcd1234"),
            "the listing published the webhook path"
        );

        // A second channel with the same name is refused by name.
        let again = add(
            store.pool(),
            &NewChannel {
                name: "ops-slack",
                kind: Kind::Webhook,
                target: "https://peer.example/hook",
                username: None,
                recipient: None,
                secret_encrypted: None,
            },
        )
        .await;
        assert!(again.is_err(), "one name became two channels");

        set_enabled(store.pool(), "ops-slack", false).await.unwrap();
        assert!(!get(store.pool(), "ops-slack").await.unwrap().enabled);
        remove(store.pool(), "ops-slack").await.unwrap();
        assert!(list(store.pool()).await.unwrap().is_empty());
        store.close().await;
    }

    #[tokio::test]
    async fn a_target_must_be_one_its_kind_can_reach() {
        let store = store().await;
        let bad = [
            (Kind::Local, "https://peer.example/hook"),
            (Kind::Webhook, "http://peer.example/hook"),
            (Kind::Slack, "ftp://peer.example/hook"),
            (Kind::Email, "https://peer.example/smtp"),
        ];
        for (kind, target) in bad {
            let refused = add(
                store.pool(),
                &NewChannel {
                    name: "refused",
                    kind,
                    target,
                    username: None,
                    recipient: None,
                    secret_encrypted: None,
                },
            )
            .await;
            assert!(refused.is_err(), "{kind:?} accepted the target {target:?}");
        }
        // What each kind does take.
        for (kind, target) in [
            (Kind::Local, "local"),
            (Kind::Webhook, "http://127.0.0.1:9100/hook"),
            (Kind::Slack, "https://hooks.slack.example/services/x"),
            (Kind::Teams, "https://teams.example/webhook"),
            (Kind::Email, "smtps://mail.example:465"),
            (Kind::Email, "smtp://127.0.0.1:2525"),
        ] {
            let ok = add(
                store.pool(),
                &NewChannel {
                    name: "ok",
                    kind,
                    target,
                    username: None,
                    recipient: if kind == Kind::Email {
                        Some("ops@example.test")
                    } else {
                        None
                    },
                    secret_encrypted: None,
                },
            )
            .await;
            assert!(ok.is_ok(), "{kind:?} refused the target {target:?}: {ok:?}");
            remove(store.pool(), "ok").await.unwrap();
        }
        store.close().await;
    }

    #[test]
    fn a_kind_this_build_cannot_reach_is_refused_by_name() {
        for (text, expected) in [
            ("push", "ADR 0029"),
            ("carrier-pigeon", "not a channel kind"),
        ] {
            let refused = Kind::parse(text).expect_err("an unknown kind was accepted");
            assert!(
                refused.message().contains(expected),
                "{text:?} was refused with {:?}",
                refused.message()
            );
        }
    }
}
