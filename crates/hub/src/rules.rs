//! Standing rules, applied where an action is about to run.
//!
//! §7.15: "Standing rules are explicit records, for example: only publish items the human created;
//! never force-push; never comment without approval; never delete without approval." The record is
//! in [`aerie_store::rules`]. This module is the half that meets the gate.
//!
//! # A rule sits below the gate and can only ever refuse
//!
//! The order is the contract, and it is deliberate:
//!
//! 1. [`Gate`](crate::tools::Gate) decides whether a person may be asked and what a grant covers.
//!    It answers `Allowed` or `Refused`.
//! 2. **Only on `Allowed`** does this module look at the owner's rules.
//! 3. A matching rule turns that `Allowed` into a `Refused`, with a sentence that names the rule
//!    and quotes it.
//!
//! There is no step 4. [`settle`] takes an outcome and a matched rule and returns an outcome; the
//! only branch that changes anything is the one that turns `Allowed` into `Refused`. A rule cannot
//! make an action run that the gate refused — not because a caller is careful, but because there is
//! no code here that produces [`Decision::Allowed`]. `a_rule_cannot_turn_a_refusal_into_an_allow`
//! is that sentence as a test.
//!
//! # Why the gate and not the executor
//!
//! The brief names two honest places: inside the gate, or in the executor before and after it. It
//! is inside the gate for one reason and against one cost.
//!
//! The reason is that the gate is the **one** point that is both after the gate's own answer and
//! before the action runs. The tool executor's `run` calls `dispatch`, and by the time `dispatch`
//! returns, the command has already run — a rule checked there would refuse after the fact. The
//! action handlers each call the gate and then act, so applying rules in the executor would mean one
//! check per handler, and a handler added later would silently have none.
//!
//! The cost is real and it is named rather than hidden: the gate now answers two questions, "may
//! this be asked about" and "does an owner's rule forbid it". Two things, but one decision, and the
//! second is a pure function of the owner's records — [`aerie_store::rules`] has no idea what a gate
//! is, and [`settle`] is forty lines with no I/O.
//!
//! # What is not covered, and said
//!
//! A rule is evaluated for actions that go **through the gate**. A tool the gate never asks about —
//! a file read, a workspace write, a board update — has no card and no rule surface, and a rule
//! about one is a rule that never fires. That is recorded in `docs/operations/rules.md` rather than
//! papered over: the examples §7.15 gives are all gated, and widening the gate to cover ordinary
//! work would make the gate a second policy engine.

use aerie_core::Result;
use aerie_store::rules::{Rule, first_match};
use sqlx::AnyPool;

use crate::tools::{Decision, Outcome};

/// The text a rule's condition is matched against.
///
/// It is the action as the permission card draws it — an argv joined with spaces, a path, or
/// compact JSON — with one addition: a connector write also carries the connector's name and the
/// operation, because "DELETE /issues/1" and "POST /issues/1" are the same path and very different
/// actions, and a condition that cannot tell them apart would be a rule that refused a comment.
#[must_use]
pub fn action_text(action: &serde_json::Value) -> String {
    if let Some(argv) = action["argv"].as_array() {
        let words: Vec<&str> = argv.iter().filter_map(serde_json::Value::as_str).collect();
        if !words.is_empty() {
            return words.join(" ");
        }
    }
    if let (Some(connector), Some(op)) = (action["connector"].as_str(), action["op"].as_str()) {
        let path = action["path"].as_str().unwrap_or_default();
        return format!("{connector} {op} {path}");
    }
    if let Some(path) = action["path"].as_str() {
        return path.to_owned();
    }
    action.to_string()
}

/// The longest action preview an audit row keeps, in characters.
///
/// ADR 0044: no audit row holds content, and never a secret. A preview is enough to see which
/// action a decision was about; a whole message body or memory entry is not, and is exactly what
/// the chain must not become.
pub const MAX_AUDIT_CHARS: usize = 256;

/// The action as the **audit chain** records it: redacted, truncated, and never the raw text.
///
/// [`action_text`] is what a rule matches and what a refusal quotes back, and both are fine: the
/// rule needs the real words to decide, and the model that asked already knows them. The chain is
/// different — it is read by people who never saw the request, and `remember` and `send_message`
/// put a memory entry and a message body in the action. The same [`aerie_core::Redactor`] the hub
/// runs over job output is applied here, and the result is cut at [`MAX_AUDIT_CHARS`].
#[must_use]
pub fn audited_action_text(action: &serde_json::Value) -> String {
    let text = action_text(action);
    let redacted = aerie_core::Redactor::new().redact(&text);
    let mut preview: String = redacted.chars().take(MAX_AUDIT_CHARS).collect();
    if redacted.chars().count() > MAX_AUDIT_CHARS {
        preview.push('…');
    }
    preview
}

/// What a refusal says: the rule's name, its scope, and the rule quoted back.
///
/// The model reads this sentence as a tool result, and the person reads the same words in the
/// transcript. "Refused" alone teaches neither of them which record to change, so the sentence
/// names the rule and repeats its pattern and condition exactly as the owner wrote them.
#[must_use]
pub fn sentence(rule: &Rule, action: &str) -> String {
    let scope = match rule.scope_id.as_deref() {
        Some(id) => format!("{} {}", rule.scope, id),
        None => rule.scope.clone(),
    };
    let condition = if rule.condition.trim().is_empty() {
        "every action of that tool".to_owned()
    } else {
        format!("the action matches {:?}", rule.condition)
    };
    format!(
        "a standing rule refuses this: the rule {:?} ({} scope, written by {}) forbids {:?} when \
         {}; the action that was stopped was {:?}, and the rule is quoted here as it was written, \
         so the person can change it",
        rule.name, scope, rule.owner, rule.pattern, condition, action
    )
}

/// Returns the first standing rule that refuses `tool` with `action` for `subject`.
///
/// # Errors
///
/// Returns the store's error when the rules or the bot cannot be read. The caller refuses on an
/// error: a rule engine that could not read its records has not decided that the action is fine.
pub async fn blocking(
    pool: &AnyPool,
    subject: &str,
    tool: &str,
    action: &serde_json::Value,
) -> Result<Option<Rule>> {
    let rules = aerie_store::rules::applicable(pool, subject).await?;
    let text = action_text(action);
    Ok(first_match(&rules, tool, &text).cloned())
}

/// Turns a decision the gate has already made into the decision that stands, given a matched rule.
///
/// **The only change this function can make is `Allowed` to `Refused`.** A refused outcome is
/// returned untouched whatever the rule says, and `None` returns the outcome untouched. That is why
/// a standing rule can never widen: there is no argument to this function that produces a run.
#[must_use]
pub fn settle(outcome: Outcome, matched: Option<&Rule>, action: &str) -> Outcome {
    match (outcome.decision, matched) {
        (Decision::Allowed, Some(rule)) => {
            // The class the gate decided is kept, so the audit row still says how serious the
            // action was even though the rule was the thing that stopped it.
            let risk = outcome.risk;
            Outcome::refused(sentence(rule, action)).with_risk(risk)
        }
        _ => outcome,
    }
}

/// Records one rule decision in the audit chain: the action, the decision, and the rule that made it.
///
/// Every action the gate **allowed** writes one row when the installation has a rule in scope for it,
/// allow or refuse: a rule that refused something is a row a person can find, and a rule that the
/// gate then ran past is a row that says the rule was consulted and did not match — which is the
/// difference between "no rule applied" and "nobody looked".
///
/// An action the gate itself refused writes **no** row here. [`Gate::apply_rules`] returns before the
/// rules are read, because the class of the action is already decided and a rule can only narrow;
/// writing a row would mean reading the rule table for every refusal only to record that it changed
/// nothing, and the refusal is already in the privilege events. This doc used to claim otherwise.
///
/// A failure to audit is logged rather than returned, for the reason the tool loop gives: the
/// decision has already been made and the action's fate is not the bookkeeping's business.
pub async fn audit(
    pool: &AnyPool,
    subject: &str,
    tool: &str,
    action: &serde_json::Value,
    decision: Decision,
    matched: Option<&Rule>,
) {
    let detail = serde_json::json!({
        "bot": subject,
        "tool": tool,
        // Redacted and truncated: a rule decision is a record of the question, and the action can
        // be a message body or a memory entry (ADR 0044). The rule matched on the raw text above.
        "action": audited_action_text(action),
        "decision": decision.as_str(),
        "rule": matched.map(|rule| rule.name.clone()),
        "scope": matched.map(|rule| rule.scope.clone()),
    });
    if let Err(error) =
        aerie_store::audit::append_audit(pool, None, None, "rule.decision", &detail).await
    {
        tracing::error!(%error, tool, "a rule decision could not be audited");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(name: &str, pattern: &str, condition: &str) -> Rule {
        Rule {
            id: "r1".to_owned(),
            name: name.to_owned(),
            scope: "installation".to_owned(),
            scope_id: None,
            pattern: pattern.to_owned(),
            condition: condition.to_owned(),
            owner: "owner-1".to_owned(),
            created_at: 0,
            enabled: true,
        }
    }

    #[test]
    fn a_rule_cannot_turn_a_refusal_into_an_allow() {
        // The brief's sentence, as a test. A rule that matches everything is the most permissive
        // rule that can be written, and it still cannot make a refused action run.
        let permissive = rule("allow everything", "*", "");
        let refused = Outcome::refused("the person at this machine said no").with_risk("R2");
        let settled = settle(refused.clone(), Some(&permissive), "rm -rf /");
        assert_eq!(settled.decision, Decision::Refused);
        assert_eq!(
            settled.content, refused.content,
            "the refusal is reported as it was"
        );
        assert_eq!(settled.risk, "R2");
    }

    #[test]
    fn a_matching_rule_turns_an_allow_into_a_refusal_that_names_and_quotes_it() {
        let no_delete = rule("no delete", "connector_write", "*delete*");
        let allowed = Outcome::ran("wrote 12 bytes").with_risk("R2");
        let settled = settle(allowed, Some(&no_delete), "tracker delete /issues/7");
        assert_eq!(settled.decision, Decision::Refused);
        assert!(
            settled.content.starts_with("refused: "),
            "{}",
            settled.content
        );
        assert!(settled.content.contains("no delete"), "{}", settled.content);
        assert!(
            settled.content.contains("connector_write"),
            "the rule is quoted: {}",
            settled.content
        );
        assert!(settled.content.contains("*delete*"), "{}", settled.content);
        assert!(settled.content.contains("owner-1"), "{}", settled.content);
        assert_eq!(settled.risk, "R2", "the class the gate decided is kept");
    }

    #[test]
    fn no_rule_leaves_the_gate_s_decision_exactly_as_it_was() {
        let allowed = Outcome::ran("ok").with_risk("R1");
        assert_eq!(settle(allowed.clone(), None, "anything"), allowed);
        let refused = Outcome::refused("no").with_risk("R3");
        assert_eq!(settle(refused.clone(), None, "anything"), refused);
    }

    #[test]
    fn the_condition_is_matched_against_the_card_s_text_and_the_connector_s_operation() {
        let action =
            serde_json::json!({"connector": "tracker", "op": "delete", "path": "/issues/7"});
        assert_eq!(action_text(&action), "tracker delete /issues/7");
        let argv = serde_json::json!({"argv": ["git", "push", "--force"]});
        assert_eq!(action_text(&argv), "git push --force");
        let path = serde_json::json!({"path": "notes/plan.md"});
        assert_eq!(action_text(&path), "notes/plan.md");
        // A connector's delete and its comment take the same path, so the operation is in the text.
        let comment =
            serde_json::json!({"connector": "tracker", "op": "create", "path": "/issues/7"});
        assert_ne!(action_text(&action), action_text(&comment));
    }

    #[test]
    fn an_installation_rule_says_so_and_a_scoped_one_names_its_subject() {
        let installation = rule("no force push", "run_host", "*--force*");
        let said = sentence(&installation, "git push --force");
        assert!(said.contains("installation scope"), "{said}");
        let mut scoped = installation.clone();
        scoped.scope = "squad".to_owned();
        scoped.scope_id = Some("release".to_owned());
        assert!(sentence(&scoped, "x").contains("squad release scope"));
        // An empty condition is said in words rather than shown as an empty pair of quotes.
        let mut any = installation.clone();
        any.condition = String::new();
        assert!(sentence(&any, "x").contains("every action of that tool"));
    }
}
