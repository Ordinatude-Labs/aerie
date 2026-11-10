//! Standing rules: an owner's "never do this", and the matcher that answers it.
//!
//! §7.15 says a standing rule is an **explicit record** — "only publish items the human created;
//! never force-push; never comment without approval; never delete without approval". This module is
//! the record and the query. It decides nothing about which risk class an action is, what a person
//! may be asked, or what a grant covers: that is [`aerie_policy`] and the hub's gate.
//!
//! # A rule can only ever refuse
//!
//! That sentence is the whole contract, and it is enforced two ways rather than promised:
//!
//!   * the table has **no verdict column** (migration `0124`), so a rule that allows something
//!     cannot be written down; and
//!   * [`applicable`] returns the rules in scope and nothing else, so the only thing a caller can
//!     do with the answer is refuse — there is no value here that says "run it".
//!
//! A permissive rule is therefore not a rule with a permissive value; it is a rule whose pattern
//! does not match. That is why a rule can never turn a refusal into an allow: the code path from a
//! rule ends in a refusal or in the decision the gate had already made, and there is no third exit.
//!
//! # Where it is used
//!
//! The gate in `crates/hub/src/tools.rs` asks this module **after** it has decided an action may
//! run and before the action runs. The module does not know about outcomes; the hub turns a match
//! into a refusal and an audit row. Keeping the store half free of the gate's types is what lets
//! the matcher be tested with no hub and no card.

use aerie_core::{AerieError, Result};
use sqlx::{AnyPool, Row};

/// The whole hub.
pub const SCOPE_INSTALLATION: &str = "installation";
/// One squad, named in `scope_id`.
pub const SCOPE_SQUAD: &str = "squad";
/// One bot, named in `scope_id`.
pub const SCOPE_BOT: &str = "bot";

/// Every scope a rule may have, narrowest first.
///
/// The order is the order a refusal names them in: a bot's own rule is the one a person reading the
/// sentence is most likely to have written.
pub const SCOPES: [&str; 3] = [SCOPE_BOT, SCOPE_SQUAD, SCOPE_INSTALLATION];

/// One standing rule, as a row.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Rule {
    /// The identifier.
    pub id: String,
    /// The owner's name for it, unique in the installation.
    pub name: String,
    /// `installation`, `squad`, or `bot`.
    pub scope: String,
    /// The squad or bot identifier, and `None` for an installation rule.
    pub scope_id: Option<String>,
    /// A glob over the tool name.
    pub pattern: String,
    /// A glob over the action as the permission card draws it. Empty matches any action.
    pub condition: String,
    /// The account that wrote it.
    pub owner: String,
    /// When it was written, in Unix seconds.
    pub created_at: i64,
    /// Whether the gate reads it.
    pub enabled: bool,
}

/// The fields a new rule is written from.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NewRule<'a> {
    /// The owner's name for the rule.
    pub name: &'a str,
    /// `installation`, `squad`, or `bot`.
    pub scope: &'a str,
    /// The squad or bot identifier, and `None` for an installation rule.
    pub scope_id: Option<&'a str>,
    /// A glob over the tool name.
    pub pattern: &'a str,
    /// A glob over the action, or empty for any action of that tool.
    pub condition: &'a str,
    /// The account writing it.
    pub owner: &'a str,
}

/// Returns true when `text` matches `pattern`, where `*` is the only wildcard.
///
/// Both sides are compared ASCII-case-insensitively: a rule is written by a person about a tool
/// whose name they may remember in either case, and a rule that silently stopped matching because
/// of a capital letter is worse than one that matches a little more than intended. There is no
/// other metacharacter — a `?` or a `[` is a literal character, so a pattern cannot mean something
/// its author did not intend.
#[must_use]
pub fn glob(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.to_ascii_lowercase().chars().collect();
    let text: Vec<char> = text.to_ascii_lowercase().chars().collect();
    // Two pointers and a remembered star: linear, no allocation per step, and no regex engine for
    // a pattern language of exactly one symbol.
    let (mut p, mut t) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while t < text.len() {
        if p < pattern.len() && pattern[p] == text[t] {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            p += 1;
            mark = t;
        } else if let Some(star_at) = star {
            // Backtrack to the last star and let it swallow one more character.
            p = star_at + 1;
            mark += 1;
            t = mark;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == '*' {
        p += 1;
    }
    p == pattern.len()
}

/// Returns true when `rule` refuses `tool` with `action`.
///
/// The pattern answers "which tool", and the condition answers "which action of it". A condition is
/// never consulted when the pattern does not match, so a rule about `connector_write` cannot refuse
/// a `run_host` because the two happened to share a word.
#[must_use]
pub fn matches(rule: &Rule, tool: &str, action: &str) -> bool {
    if !rule.enabled || !glob(&rule.pattern, tool) {
        return false;
    }
    rule.condition.trim().is_empty() || glob(&rule.condition, action)
}

/// Checks a rule's scope and pattern before it is written.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an unknown scope, a scoped rule with no identifier, an
/// installation rule with one, or an empty name or pattern.
pub fn check(rule: &NewRule<'_>) -> Result<()> {
    let scope = rule.scope.trim();
    if !SCOPES.contains(&scope) {
        return Err(AerieError::Invalid(format!(
            "the rule scope {:?} is not one of {}",
            rule.scope,
            SCOPES.join(", ")
        )));
    }
    match (scope, rule.scope_id.map(str::trim)) {
        (SCOPE_INSTALLATION, None | Some("")) => {}
        (SCOPE_INSTALLATION, Some(id)) => {
            return Err(AerieError::Invalid(format!(
                "an installation rule covers every bot, so it cannot name {id:?}"
            )));
        }
        (_, None | Some("")) => {
            return Err(AerieError::Invalid(format!(
                "a {scope} rule needs the squad or bot it is about"
            )));
        }
        _ => {}
    }
    if rule.name.trim().is_empty() {
        return Err(AerieError::Invalid("a rule needs a name".to_owned()));
    }
    // The pattern is the tool name. A pattern with nothing in it would match every tool by
    // accident, and "never do anything" is not a rule a person means to write.
    if rule.pattern.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a rule needs a tool pattern, such as `connector_write` or `*`".to_owned(),
        ));
    }
    Ok(())
}

/// Adds one rule and returns it.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a field [`check`] refuses, and [`AerieError::Storage`] when
/// the row cannot be written — including a second rule with the same name, which the unique index
/// refuses rather than letting one shadow the other.
pub async fn add(pool: &AnyPool, rule: &NewRule<'_>) -> Result<Rule> {
    check(rule)?;
    let id = uuid::Uuid::new_v4().to_string();
    let created_at = aerie_core::now_unix();
    let scope_id = match rule.scope_id.map(str::trim) {
        Some(id) if !id.is_empty() => Some(id),
        _ => None,
    };
    sqlx::query(
        "INSERT INTO standing_rules \
         (id, name, scope, scope_id, pattern, condition, owner, created_at, enabled) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 1)",
    )
    .bind(&id)
    .bind(rule.name.trim())
    .bind(rule.scope.trim())
    .bind(scope_id)
    .bind(rule.pattern.trim())
    .bind(rule.condition.trim())
    .bind(rule.owner)
    .bind(created_at)
    .execute(pool)
    .await?;
    get(pool, rule.name.trim()).await?.ok_or_else(|| {
        AerieError::Storage("the rule was written and cannot be read back".to_owned())
    })
}

/// Returns one rule by name.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn get(pool: &AnyPool, name: &str) -> Result<Option<Rule>> {
    let row = sqlx::query(
        "SELECT id, name, scope, scope_id, pattern, condition, owner, created_at, enabled \
         FROM standing_rules WHERE name = $1",
    )
    .bind(name.trim())
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(Rule {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        scope: row.try_get("scope")?,
        scope_id: row.try_get("scope_id")?,
        pattern: row.try_get("pattern")?,
        condition: row.try_get("condition")?,
        owner: row.try_get("owner")?,
        created_at: row.try_get("created_at")?,
        enabled: row.try_get::<i64, _>("enabled")? != 0,
    }))
}

/// Lists every rule, narrowest scope first and then by name.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the query fails.
pub async fn list(pool: &AnyPool) -> Result<Vec<Rule>> {
    let rows = sqlx::query(
        "SELECT id, name, scope, scope_id, pattern, condition, owner, created_at, enabled \
         FROM standing_rules \
         ORDER BY CASE scope WHEN 'bot' THEN 0 WHEN 'squad' THEN 1 ELSE 2 END, name ASC",
    )
    .fetch_all(pool)
    .await?;
    let mut rules = Vec::with_capacity(rows.len());
    for row in rows {
        rules.push(Rule {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            scope: row.try_get("scope")?,
            scope_id: row.try_get("scope_id")?,
            pattern: row.try_get("pattern")?,
            condition: row.try_get("condition")?,
            owner: row.try_get("owner")?,
            created_at: row.try_get("created_at")?,
            enabled: row.try_get::<i64, _>("enabled")? != 0,
        });
    }
    Ok(rules)
}

/// Enables or disables one rule, and returns the row as it now is.
///
/// A rule is not deleted to switch it off: a refusal a person removed should still be readable in
/// the audit chain as the rule that made it, and a transplant of the row is what answers "who
/// turned this back on".
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when no rule has that name, and [`AerieError::Storage`] when
/// the row cannot be written.
pub async fn set_enabled(pool: &AnyPool, name: &str, enabled: bool) -> Result<Rule> {
    let changed = sqlx::query("UPDATE standing_rules SET enabled = $1 WHERE name = $2")
        .bind(i64::from(enabled))
        .bind(name.trim())
        .execute(pool)
        .await?
        .rows_affected();
    if changed == 0 {
        return Err(AerieError::NotFound(format!(
            "no standing rule called {:?}",
            name.trim()
        )));
    }
    get(pool, name).await?.ok_or_else(|| {
        AerieError::Storage(format!(
            "the rule {:?} vanished while it was being changed",
            name.trim()
        ))
    })
}

/// Removes one rule. Returns true when a row was removed.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the delete fails.
pub async fn remove(pool: &AnyPool, name: &str) -> Result<bool> {
    let changed = sqlx::query("DELETE FROM standing_rules WHERE name = $1")
        .bind(name.trim())
        .execute(pool)
        .await?
        .rows_affected();
    Ok(changed == 1)
}

/// Returns every enabled rule that applies to `bot`, narrowest scope first.
///
/// The three questions are "is it this bot's", "is it this bot's squad's", and "is it the
/// installation's". They are asked in one query rather than three so a rule cannot be missed
/// between them.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the bot does not exist, and [`AerieError::Storage`] when
/// a query fails. An unknown bot is an error rather than an empty list: a caller that cannot name
/// the bot cannot honestly say it checked the bot's rules.
pub async fn applicable(pool: &AnyPool, bot: &str) -> Result<Vec<Rule>> {
    let squad = crate::membership::squad_of(pool, bot).await?;
    let rows = sqlx::query(
        "SELECT id, name, scope, scope_id, pattern, condition, owner, created_at, enabled \
         FROM standing_rules \
         WHERE enabled = 1 AND ( \
             scope = 'installation' OR \
             (scope = 'bot' AND scope_id = $1) OR \
             (scope = 'squad' AND $2 IS NOT NULL AND scope_id = $2) \
         ) \
         ORDER BY CASE scope WHEN 'bot' THEN 0 WHEN 'squad' THEN 1 ELSE 2 END, name ASC",
    )
    .bind(bot.trim())
    .bind(squad)
    .fetch_all(pool)
    .await?;
    let mut rules = Vec::with_capacity(rows.len());
    for row in rows {
        rules.push(Rule {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            scope: row.try_get("scope")?,
            scope_id: row.try_get("scope_id")?,
            pattern: row.try_get("pattern")?,
            condition: row.try_get("condition")?,
            owner: row.try_get("owner")?,
            created_at: row.try_get("created_at")?,
            enabled: row.try_get::<i64, _>("enabled")? != 0,
        });
    }
    Ok(rules)
}

/// Returns the first rule in `rules` that refuses `tool` with `action`, or `None`.
///
/// The list is already ordered narrowest first by [`applicable`], so the rule a refusal names is
/// the most specific one that matched.
#[must_use]
pub fn first_match<'a>(rules: &'a [Rule], tool: &str, action: &str) -> Option<&'a Rule> {
    rules.iter().find(|rule| matches(rule, tool, action))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Store;

    async fn pool() -> AnyPool {
        Store::open_memory().await.unwrap().pool().clone()
    }

    fn rule<'a>(name: &'a str, scope: &'a str, scope_id: Option<&'a str>) -> NewRule<'a> {
        NewRule {
            name,
            scope,
            scope_id,
            pattern: "connector_write",
            condition: "*delete*",
            owner: "owner-1",
        }
    }

    #[test]
    fn a_glob_matches_the_whole_name_and_nothing_it_was_not_written_for() {
        assert!(glob("connector_write", "connector_write"));
        assert!(glob("connector_*", "connector_write"));
        assert!(glob("*", "run_host"));
        assert!(glob("*force*", "git push --force origin main"));
        assert!(glob("git*push", "git push"));
        // Case is not the point of a rule.
        assert!(glob("RUN_HOST", "run_host"));
        // A star in the middle is still one language, not two.
        assert!(glob("a*b*c", "axxbyyc"));
        assert!(!glob("connector_write", "connector_read"));
        // A prefix without a star is not a prefix match.
        assert!(!glob("connector", "connector_write"));
        assert!(!glob("a*b", "axx"));
        // A `?` is a literal character, not a wildcard.
        assert!(!glob("run?host", "runXhost"));
        assert!(glob("run?host", "run?host"));
    }

    #[test]
    fn a_condition_is_only_asked_when_the_pattern_matched() {
        let rule = Rule {
            id: "r".to_owned(),
            name: "no delete".to_owned(),
            scope: SCOPE_INSTALLATION.to_owned(),
            scope_id: None,
            pattern: "connector_write".to_owned(),
            condition: "*delete*".to_owned(),
            owner: "o".to_owned(),
            created_at: 0,
            enabled: true,
        };
        assert!(matches(&rule, "connector_write", "DELETE /issues/1"));
        assert!(!matches(&rule, "connector_write", "POST /issues"));
        // The condition's word cannot carry across tools.
        assert!(!matches(&rule, "run_host", "rm -rf delete"));
    }

    #[test]
    fn an_empty_condition_matches_every_action_of_the_tool() {
        let rule = Rule {
            id: "r".to_owned(),
            name: "no force push".to_owned(),
            scope: SCOPE_BOT.to_owned(),
            scope_id: Some("b".to_owned()),
            pattern: "run_host".to_owned(),
            condition: String::new(),
            owner: "o".to_owned(),
            created_at: 0,
            enabled: true,
        };
        assert!(matches(&rule, "run_host", "anything at all"));
        assert!(!matches(&rule, "connector_write", "anything at all"));
    }

    #[test]
    fn a_disabled_rule_matches_nothing() {
        let rule = Rule {
            id: "r".to_owned(),
            name: "off".to_owned(),
            scope: SCOPE_INSTALLATION.to_owned(),
            scope_id: None,
            pattern: "*".to_owned(),
            condition: String::new(),
            owner: "o".to_owned(),
            created_at: 0,
            enabled: false,
        };
        assert!(!matches(&rule, "connector_write", "delete /1"));
    }

    #[test]
    fn a_scope_that_does_not_name_its_subject_is_refused_before_the_row() {
        assert!(check(&rule("ok", SCOPE_INSTALLATION, None)).is_ok());
        assert!(check(&rule("ok", SCOPE_BOT, Some("b1"))).is_ok());
        assert!(check(&rule("no id", SCOPE_BOT, None)).is_err());
        assert!(check(&rule("bad", "everything", None)).is_err());
        assert!(check(&rule("wide", SCOPE_INSTALLATION, Some("b1"))).is_err());
        let mut empty = rule("empty", SCOPE_INSTALLATION, None);
        empty.pattern = "  ";
        assert!(check(&empty).is_err());
    }

    #[tokio::test]
    async fn a_rule_is_written_read_back_and_switched_off_without_being_deleted() {
        let pool = pool().await;
        let written = add(&pool, &rule("no delete", SCOPE_INSTALLATION, None))
            .await
            .unwrap();
        assert_eq!(written.name, "no delete");
        assert!(written.enabled);
        assert_eq!(written.owner, "owner-1");
        assert_eq!(list(&pool).await.unwrap().len(), 1);

        let off = set_enabled(&pool, "no delete", false).await.unwrap();
        assert!(!off.enabled);
        assert_eq!(
            list(&pool).await.unwrap().len(),
            1,
            "switching off keeps the row"
        );

        let on = set_enabled(&pool, "no delete", true).await.unwrap();
        assert!(on.enabled);

        assert!(remove(&pool, "no delete").await.unwrap());
        assert!(!remove(&pool, "no delete").await.unwrap());
        assert!(list(&pool).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_second_rule_with_the_same_name_is_refused_rather_than_shadowing_the_first() {
        let pool = pool().await;
        add(&pool, &rule("no delete", SCOPE_INSTALLATION, None))
            .await
            .unwrap();
        let again = add(&pool, &rule("no delete", SCOPE_BOT, Some("b1"))).await;
        assert!(again.is_err(), "the unique index refuses the second");
    }

    #[tokio::test]
    async fn only_the_rules_in_scope_answer_and_the_narrowest_is_named_first() {
        let pool = pool().await;
        add(&pool, &rule("everything", SCOPE_INSTALLATION, None))
            .await
            .unwrap();
        add(
            &pool,
            &NewRule {
                name: "no force push",
                scope: SCOPE_BOT,
                scope_id: Some("deployer"),
                pattern: "run_host",
                condition: "*--force*",
                owner: "owner-1",
            },
        )
        .await
        .unwrap();
        add(
            &pool,
            &NewRule {
                name: "another bot's",
                scope: SCOPE_BOT,
                scope_id: Some("somebody-else"),
                pattern: "*",
                condition: "",
                owner: "owner-1",
            },
        )
        .await
        .unwrap();

        // `squad_of` needs a bot row, so the scope query is proved against a bot the store has.
        crate::test_support::insert_machine(&pool, "m1").await;
        crate::bots::add(&pool, "deployer", "test-model", "")
            .await
            .unwrap();

        let rules = applicable(&pool, "deployer").await.unwrap();
        let names: Vec<&str> = rules.iter().map(|rule| rule.name.as_str()).collect();
        assert_eq!(names, vec!["no force push", "everything"], "{names:?}");

        let matched = first_match(&rules, "run_host", "git push --force origin main").unwrap();
        assert_eq!(matched.name, "no force push");
        let matched = first_match(&rules, "connector_write", "DELETE /issues/1").unwrap();
        assert_eq!(matched.name, "everything");
        assert!(
            first_match(&rules, "read_file", "notes.md").is_none(),
            "a rule about connector_write says nothing about a file read"
        );
    }

    #[tokio::test]
    async fn a_disabled_rule_is_not_returned_to_the_gate_at_all() {
        let pool = pool().await;
        add(&pool, &rule("no delete", SCOPE_INSTALLATION, None))
            .await
            .unwrap();
        set_enabled(&pool, "no delete", false).await.unwrap();
        crate::test_support::insert_machine(&pool, "m1").await;
        crate::bots::add(&pool, "worker", "test-model", "")
            .await
            .unwrap();
        assert!(applicable(&pool, "worker").await.unwrap().is_empty());
    }
}
