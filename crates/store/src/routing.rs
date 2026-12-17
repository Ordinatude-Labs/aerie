//! Which model answers a call, and why.
//!
//! The design asks for cost-aware routing: pick the cheapest model that can do the work, record
//! the reason, and never let a cheaper model buy more capability or fewer approvals. That last rule
//! is why this module decides *which* model, and nothing else: the risk class, the capabilities,
//! and the approval are decided before a model is chosen and are not a function of it.
//!
//! # The rules, in order
//!
//! 1. **The grant is the gate, and [`crate::grants::permits`] is the grant.** A model the grant does
//!    not name, or whose grant is expired, revoked, or capped, is not a candidate, and this module
//!    never widens a grant to find a cheaper model. The gate is asked, not re-implemented: a second
//!    copy of "who may use this" is a second place for it to be wrong.
//! 2. **A disabled provider is not a candidate.** It is kept rather than deleted, so it has to be
//!    skipped by name.
//! 3. **An estimated cost that exceeds what the grant has left is not a candidate**, rather than
//!    being chosen and refused at the charge. A route that spends a cap is a route the operator
//!    cannot see coming.
//! 4. **Cheapest wins, and an unpriced model is never cheapest.** A model with no price row is
//!    *unknown*, not free: it sorts after every priced model and the reason says so, because the
//!    alternative is a missing price row quietly becoming the cheapest route (§7.49.133 made the
//!    same point about the audit row).
//! 5. **A local provider costs nothing, and says so.** Loopback is the one case where zero is a
//!    fact rather than an absence, and the reason distinguishes it from unpriced.
//! 6. **Ties are broken by name and model**, so the same installation makes the same choice twice.
//!
//! The decision is a pure function over the candidates ([`choose`]) and a query that builds them by
//! asking the grants ([`admitted`]). A caller records the answer; this module does not write.

use aerie_core::{AerieError, Result};
use sqlx::AnyPool;

use crate::prices::Price;

/// One model that could answer the call.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Candidate {
    /// The provider's identifier.
    pub provider_id: String,
    /// The provider's name, for the record.
    pub provider: String,
    /// The model.
    pub model: String,
    /// The price, or `None` when nobody has priced this model.
    pub price: Option<Price>,
    /// True when the provider is on loopback, where a call costs the operator nothing.
    pub local: bool,
    /// What the model claims it can do, or `None` when it claims nothing.
    pub traits: Option<crate::model_fit::Traits>,
    /// What the provider says about where it processes a call, or `None` when it says nothing.
    ///
    /// It travels with the candidate because the requirement is a filter over candidates, and a
    /// second query inside the pure decision would make the decision a function of the database.
    pub residency: Option<crate::residency::Record>,
    /// What the grant that admits this model has left of its cost cap, in millionths of a dollar,
    /// or `None` when the grant has no cost cap.
    ///
    /// It lives on the candidate rather than on [`Limits`] because two candidates are paid for by
    /// two grants, and one budget for the whole list would exclude a call against somebody else's
    /// headroom.
    pub remaining_micros: Option<i64>,
}

impl Candidate {
    /// How well evidenced this candidate's price is.
    ///
    /// An unpriced candidate is the worst evidenced of all: nobody has said what it costs, so it
    /// never wins a tie against a model with a number, even a stale one.
    #[must_use]
    pub fn confidence(&self) -> crate::prices::Confidence {
        self.price
            .as_ref()
            .map_or(crate::prices::Confidence::Unknown, |price| price.confidence)
    }

    /// Returns the estimated cost of one call, and whether the number is a fact.
    ///
    /// A local provider is `Some(0)` because loopback really is free. An unpriced remote model is
    /// `None`, and the caller must not read that as zero.
    #[must_use]
    pub fn estimate(&self, input_tokens: i64, output_tokens: i64) -> Option<i64> {
        if self.local {
            return Some(0);
        }
        self.price
            .as_ref()
            .map(|price| price.cost_micros(input_tokens, output_tokens))
    }
}

/// The size of the call the route is for, and what it requires of the provider.
#[derive(Clone, Debug, Default)]
pub struct Limits {
    /// Tokens in, for the estimate.
    pub input_tokens: i64,
    /// Tokens out, for the estimate.
    pub output_tokens: i64,
    /// Where the work may be processed, and on what terms. Empty admits every provider.
    pub requirement: crate::residency::Requirement,
    /// Capabilities the model must claim. A model with no claims satisfies none of them.
    pub capabilities: Vec<String>,
    /// The lowest quality score a model may have. Zero admits every recorded score, and a model
    /// with no traits is still admitted unless a capability is required — a quality bar is about
    /// the number, and a missing number is asked about only when capabilities are.
    pub min_quality: i64,
    /// The slowest answer class the caller will accept, or `None` for no limit.
    ///
    /// A model with no recorded class is treated as `standard`: "nobody recorded it" is not "it is
    /// fast". A caller that needs an answer now sets `Fast` and the slow models are excluded with a
    /// sentence, not left to answer late.
    pub max_latency: Option<crate::model_fit::Latency>,
    /// A provider and model a person pinned, which wins over price when it is admissible.
    pub pin: Option<crate::model_fit::Pin>,
}

/// The reply length a route is estimated at, because the reply has not happened yet.
///
/// A cost comparison needs both sides of a call and only the prompt is known. A thousand tokens is
/// a short answer, and the assumption is stated rather than hidden: for the linear prices this
/// table holds, a larger assumed reply moves cost but only reorders two models whose output price
/// differs more than their input price does.
pub const ASSUMED_REPLY_TOKENS: i64 = 1_024;

/// Estimates a call's size from its prompt.
///
/// Four bytes to a token is the usual rule of thumb for English, rounded up so an empty prompt is
/// still one token. It is an estimate and the audit row is where the number actually spent lands.
#[must_use]
pub fn limits_for(prompt: &str) -> Limits {
    let bytes = i64::try_from(prompt.len()).unwrap_or(i64::MAX);
    Limits {
        input_tokens: (bytes / 4).max(1),
        output_tokens: ASSUMED_REPLY_TOKENS,
        ..Limits::default()
    }
}

/// Why the chosen model was chosen.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reason {
    /// It was the only model a call could use.
    OnlyCandidate,
    /// It was the cheapest priced model.
    Cheapest,
    /// It was the cheapest, and nothing priced could answer, so an unpriced model was used.
    Unpriced,
    /// A person pinned this model for the scope, and it was admissible.
    Pinned,
}

impl Reason {
    /// The reason as the audit row and the command line spell it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OnlyCandidate => "only-candidate",
            Self::Cheapest => "cheapest",
            Self::Unpriced => "unpriced",
            Self::Pinned => "pinned",
        }
    }
}

/// The route.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Choice {
    /// The provider's identifier.
    pub provider_id: String,
    /// The provider's name.
    pub provider: String,
    /// The model.
    pub model: String,
    /// The estimate, or `None` when the model is unpriced.
    pub estimate_micros: Option<i64>,
    /// Why this one.
    pub reason: Reason,
}

/// Chooses among candidates, or explains why nothing can answer.
///
/// `disabled` names the providers whose rows say they are disabled; it is passed rather than set on
/// each candidate so a caller cannot forget one and so the pure function stays a function of the
/// list it is given.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when the limit admits nothing, and the message names every
/// candidate with the reason it was excluded. A refusal that says "no model" and stops is the one
/// an operator cannot act on.
pub fn choose(candidates: &[Candidate], limits: &Limits, disabled: &[String]) -> Result<Choice> {
    if candidates.is_empty() {
        return Err(AerieError::PolicyDenied(
            "no model provider is enabled, so no model can answer".to_owned(),
        ));
    }
    let mut open: Vec<(&Candidate, Option<i64>)> = Vec::new();
    let mut excluded: Vec<String> = Vec::new();
    for candidate in candidates {
        match exclusion(candidate, limits, disabled) {
            Some(reason) => excluded.push(reason),
            None => open.push((
                candidate,
                candidate.estimate(limits.input_tokens, limits.output_tokens),
            )),
        }
    }
    if open.is_empty() {
        return Err(AerieError::PolicyDenied(format!(
            "no model can answer this call: {}",
            excluded.join("; ")
        )));
    }
    // A pin is a request, not a permission: every rule above has already been applied, so what is
    // left is a model the caller may use. If the pinned model is among those, it wins without a
    // price comparison, and the reason says a person chose it.
    if let Some(choice) = pinned_choice(&open, limits.pin.as_ref()) {
        return Ok(choice);
    }
    // A priced model always beats an unpriced one, and cost then decides. The local providers are
    // already `Some(0)`, so they win on the same rule rather than by a special case.
    //
    // Two models at the same cost are not the same bet: one price may have been reported by the
    // provider and the other typed by an operator from a page last month. The better-evidenced one
    // wins the tie, and only then does the name decide (§7.49.233).
    open.sort_by(|(left, left_cost), (right, right_cost)| {
        match (left_cost, right_cost) {
            (Some(a), Some(b)) => a.cmp(b),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
        .then_with(|| right.confidence().rank().cmp(&left.confidence().rank()))
        .then_with(|| left.provider.cmp(&right.provider))
        .then_with(|| left.model.cmp(&right.model))
    });
    let (chosen, estimate) = open[0];
    let priced = open.iter().any(|(_, cost)| cost.is_some());
    let reason = if open.len() == 1 {
        Reason::OnlyCandidate
    } else if estimate.is_some() && priced {
        Reason::Cheapest
    } else {
        Reason::Unpriced
    };
    Ok(Choice {
        provider_id: chosen.provider_id.clone(),
        provider: chosen.provider.clone(),
        model: chosen.model.clone(),
        estimate_micros: estimate,
        reason,
    })
}

/// Returns the pinned choice when the pin names one of the open candidates.
fn pinned_choice(
    open: &[(&Candidate, Option<i64>)],
    pin: Option<&crate::model_fit::Pin>,
) -> Option<Choice> {
    let pin = pin?;
    let (pinned, estimate) = open
        .iter()
        .find(|(candidate, _)| candidate.provider == pin.provider && candidate.model == pin.model)
        .copied()?;
    Some(Choice {
        provider_id: pinned.provider_id.clone(),
        provider: pinned.provider.clone(),
        model: pinned.model.clone(),
        estimate_micros: estimate,
        reason: Reason::Pinned,
    })
}

/// Returns the reason a candidate is excluded, or `None` when it may answer.
fn exclusion(candidate: &Candidate, limits: &Limits, disabled: &[String]) -> Option<String> {
    disabled_reason(candidate, disabled)
        .or_else(|| fit_reason(candidate, limits))
        .or_else(|| budget_reason(candidate, limits))
}

/// Returns the reason a disabled provider excludes its candidate.
fn disabled_reason(candidate: &Candidate, disabled: &[String]) -> Option<String> {
    disabled
        .iter()
        .any(|id| id == &candidate.provider_id)
        .then(|| {
            format!(
                "{}/{}: the provider is disabled",
                candidate.provider, candidate.model
            )
        })
}

/// Returns the reason a candidate fails the residency, capability, quality, or latency bar.
fn fit_reason(candidate: &Candidate, limits: &Limits) -> Option<String> {
    // Residency is asked before price: a model the work may not be sent to is not a candidate,
    // and the cheapest one in the wrong region is not a saving.
    if let Some(reason) = limits.requirement.fails(
        &format!("{}/{}", candidate.provider, candidate.model),
        candidate.residency.as_ref(),
    ) {
        return Some(reason);
    }
    // Capabilities and the quality bar are asked after residency and before price: a model that
    // cannot do the work is not cheaper, it is wrong. A model with no recorded traits satisfies
    // no capability, because "nobody recorded it" is not "it has it".
    if !limits.capabilities.is_empty() {
        let satisfies = candidate
            .traits
            .as_ref()
            .is_some_and(|traits| traits.satisfies(&limits.capabilities));
        if !satisfies {
            return Some(format!(
                "{}/{}: cannot do {}",
                candidate.provider,
                candidate.model,
                limits.capabilities.join(", ")
            ));
        }
    }
    if limits.min_quality > 0 {
        let quality = candidate.traits.as_ref().map_or(0, |traits| traits.quality);
        if quality < limits.min_quality {
            return Some(format!(
                "{}/{}: quality {quality} is below the bar of {}",
                candidate.provider, candidate.model, limits.min_quality
            ));
        }
    }
    if let Some(maximum) = limits.max_latency {
        let latency = candidate
            .traits
            .as_ref()
            .map_or(crate::model_fit::Latency::Standard, |traits| traits.latency);
        if latency > maximum {
            return Some(format!(
                "{}/{}: {} is slower than {}",
                candidate.provider,
                candidate.model,
                latency.as_str(),
                maximum.as_str()
            ));
        }
    }
    None
}

/// Returns the reason the grant's remaining budget excludes the candidate.
fn budget_reason(candidate: &Candidate, limits: &Limits) -> Option<String> {
    let estimate = candidate.estimate(limits.input_tokens, limits.output_tokens);
    if let (Some(estimated), Some(remaining)) = (estimate, candidate.remaining_micros)
        && estimated > remaining
    {
        return Some(format!(
            "{}/{}: an estimated {estimated} exceeds the {remaining} the grant has left",
            candidate.provider, candidate.model
        ));
    }
    None
}

/// What one account may route to, split into the three answers a caller has to tell apart.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Admitted {
    /// The models the account may use, with each one's remaining budget.
    pub candidates: Vec<Candidate>,
    /// The identifiers of the providers whose rows say they are disabled.
    pub disabled: Vec<String>,
    /// The models that were listed and refused, each as `provider/model: why`.
    pub refused: Vec<String>,
    /// The candidates another account owns and the grant gate refused, with enough to ask
    /// that account. This is what turns a refusal into an access request (§7.45.8).
    pub blocked: Vec<Blocked>,
}

/// One model a grant gate refused, and the account that could allow it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Blocked {
    /// The provider's identifier.
    pub provider_id: String,
    /// The provider's name.
    pub provider: String,
    /// The model the call needed.
    pub model: String,
    /// The account that owns the provider and pays for it, when a person owns it.
    pub owner_user_id: Option<String>,
    /// The gate's sentence.
    pub reason: String,
}

/// A cheaper model that could have done the same work.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Suggestion {
    /// The provider of the cheaper model.
    pub provider: String,
    /// The cheaper model.
    pub model: String,
    /// What it would cost, in millionths of a dollar.
    pub estimate_micros: Option<i64>,
    /// What the current model would cost, or `None` when it is unpriced.
    pub current_micros: Option<i64>,
    /// Why the cheaper one is admissible, which is the route's own reason.
    pub reason: Reason,
}

impl Suggestion {
    /// What the model would save, or `None` when either side has no price.
    #[must_use]
    pub fn saving_micros(&self) -> Option<i64> {
        match (self.current_micros, self.estimate_micros) {
            (Some(current), Some(cheaper)) => Some(current.saturating_sub(cheaper)),
            _ => None,
        }
    }
}

/// Returns a cheaper admissible model than `current`, when one exists.
///
/// A right-sizing suggestion is the same decision as a route, asked with the current model already
/// chosen: the candidates are filtered by the same rules — grant, residency, capabilities, quality,
/// budget — and the answer is the cheapest one that is not the current model and costs less. When
/// the current model is unpriced, nothing is suggested: a suggestion needs two numbers to compare.
#[must_use]
pub fn suggest(
    candidates: &[Candidate],
    limits: &Limits,
    disabled: &[String],
    current: (&str, &str),
) -> Option<Suggestion> {
    let current_estimate = candidates
        .iter()
        .find(|candidate| candidate.provider == current.0 && candidate.model == current.1)
        .and_then(|candidate| candidate.estimate(limits.input_tokens, limits.output_tokens));
    let current_estimate = current_estimate?;
    // The pin is the current model in this question, so it must not decide the answer.
    let unpinned = Limits {
        pin: None,
        ..limits.clone()
    };
    let choice = choose(candidates, &unpinned, disabled).ok()?;
    if choice.provider == current.0 && choice.model == current.1 {
        return None;
    }
    let cheaper = choice.estimate_micros?;
    if cheaper >= current_estimate {
        return None;
    }
    Some(Suggestion {
        provider: choice.provider,
        model: choice.model,
        estimate_micros: Some(cheaper),
        current_micros: Some(current_estimate),
        reason: choice.reason,
    })
}

/// Fills `limits` from the installation's policy and the caller's pin.
///
/// Every route the product makes goes through this, so the policy is stated once: the installation
/// says where the work may go and what a model must be able to do (`settings::RequirementPolicy`),
/// and a person says which model they want for a scope. Leaving either to a command-line flag is
/// how the CLI came to obey a policy the chat path did not (plan §7.49.239).
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the policy or the pin cannot be read.
pub async fn apply_policy(
    pool: &AnyPool,
    user: &str,
    project: Option<&str>,
    limits: &mut Limits,
) -> Result<()> {
    let policy = crate::settings::requirement(pool).await?;
    limits.requirement = crate::residency::Requirement {
        region: policy.region,
        no_training: policy.no_training,
    };
    limits.capabilities = policy.capabilities;
    limits.min_quality = policy.min_quality;
    // A latency cap only narrows: an explicit tighter cap from the caller stays, and the stored
    // policy cannot widen it.
    limits.max_latency = match (limits.max_latency, policy.max_latency) {
        (Some(caller), Some(stored)) => Some(caller.min(stored)),
        (caller, stored) => caller.or(stored),
    };
    limits.pin = crate::model_fit::pin_for(pool, user, project).await?;
    Ok(())
}

/// Builds the candidates one account may route to for a purpose on a day./// Builds the candidates one account may route to for a purpose on a day./// Builds the candidates one account may route to for a purpose on a day.
///
/// The gate is [`crate::grants::permits`], not a copy of its rules: expiry, revocation, caps, team
/// membership, and the owner's own rows are all answered there, and a router that re-implemented
/// them would be a second place for "who may use this" to be wrong.
///
/// A refusal is kept rather than dropped. A caller whose every model was refused needs the
/// sentences, because "no model can answer" is not something an operator can act on.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a query fails. A refusal is not an error here.
pub async fn admitted(
    pool: &AnyPool,
    user_id: &str,
    purpose: crate::grants::Purpose,
    day: &str,
) -> Result<Admitted> {
    let mut admitted = Admitted::default();
    for provider in crate::providers::all(pool).await? {
        if !provider.enabled {
            admitted.disabled.push(provider.id.clone());
            continue;
        }
        for model in &provider.models {
            let mut candidate = Candidate {
                provider_id: provider.id.clone(),
                provider: provider.name.clone(),
                model: model.clone(),
                price: crate::prices::price_of(pool, &provider.id, model).await?,
                local: is_loopback(&provider.base_url),
                traits: crate::model_fit::traits_of(pool, &provider.id, model).await?,
                residency: crate::residency::get(pool, &provider.id).await?,
                remaining_micros: None,
            };
            match crate::grants::remaining_micros(
                pool,
                user_id,
                &candidate.provider,
                &candidate.model,
                purpose,
                day,
            )
            .await
            {
                Ok(remaining) => {
                    candidate.remaining_micros = remaining;
                    admitted.candidates.push(candidate);
                }
                Err(error) => {
                    admitted.refused.push(format!(
                        "{}/{}: {}",
                        candidate.provider,
                        candidate.model,
                        error.message()
                    ));
                    // The owner is what a request needs. A provider with no owner is the
                    // installation's own row, and there is nobody to ask.
                    if provider
                        .owner_user_id
                        .as_deref()
                        .is_some_and(|owner| owner != user_id)
                    {
                        admitted.blocked.push(Blocked {
                            provider_id: candidate.provider_id.clone(),
                            provider: candidate.provider.clone(),
                            model: candidate.model.clone(),
                            owner_user_id: provider.owner_user_id.clone(),
                            reason: error.message().to_owned(),
                        });
                    }
                }
            }
        }
    }
    Ok(admitted)
}

/// True when the provider answers on this machine, where a call costs nothing.
///
/// The check is lexical and small on purpose: a URL that names loopback by name or address is local,
/// and anything else is remote. It does not resolve a DNS name that might point at loopback, because
/// a price of zero is a claim about cost and a guess is not a fact.
#[must_use]
pub fn is_loopback(base_url: &str) -> bool {
    let rest = base_url
        .trim()
        .strip_prefix("https://")
        .or_else(|| base_url.trim().strip_prefix("http://"))
        .unwrap_or(base_url.trim());
    let authority = rest.split(['/', '?']).next().unwrap_or_default();
    let host = match authority.rsplit_once(':') {
        // A bracketed IPv6 literal keeps its brackets, and a port is stripped from either form.
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) => host,
        _ => authority,
    };
    matches!(
        host.to_ascii_lowercase().as_str(),
        "127.0.0.1" | "localhost" | "[::1]" | "::1"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn priced(provider: &str, model: &str, input: i64, output: i64) -> Candidate {
        Candidate {
            provider_id: format!("id-{provider}"),
            provider: provider.to_owned(),
            model: model.to_owned(),
            price: Some(Price::per_million(input, output)),
            local: false,
            traits: None,
            residency: None,
            remaining_micros: None,
        }
    }

    fn unpriced(provider: &str, model: &str) -> Candidate {
        Candidate {
            provider_id: format!("id-{provider}"),
            provider: provider.to_owned(),
            model: model.to_owned(),
            price: None,
            local: false,
            traits: None,
            residency: None,
            remaining_micros: None,
        }
    }

    fn local(provider: &str, model: &str) -> Candidate {
        Candidate {
            provider_id: format!("id-{provider}"),
            provider: provider.to_owned(),
            model: model.to_owned(),
            price: None,
            local: true,
            traits: None,
            residency: None,
            remaining_micros: None,
        }
    }

    #[test]
    fn the_cheapest_capable_model_wins_and_the_reason_says_so() {
        let candidates = [
            priced("dear", "big", 10_000_000, 30_000_000),
            priced("cheap", "small", 1_000_000, 2_000_000),
        ];
        let limits = Limits {
            input_tokens: 1_000,
            output_tokens: 500,
            requirement: crate::residency::Requirement::default(),
            ..Limits::default()
        };
        let choice = choose(&candidates, &limits, &[]).unwrap();
        assert_eq!(choice.model, "small");
        assert_eq!(choice.provider, "cheap");
        assert_eq!(choice.reason, Reason::Cheapest);
        assert_eq!(choice.estimate_micros, Some(2000));
    }

    #[test]
    fn an_unpriced_model_is_never_cheaper_than_a_priced_one() {
        // The defect this rule exists to prevent: a missing price row reading as a free model.
        let candidates = [unpriced("mystery", "unknown"), priced("dear", "big", 5, 5)];
        let choice = choose(&candidates, &Limits::default(), &[]).unwrap();
        assert_eq!(choice.model, "big");
        assert_eq!(choice.reason, Reason::Cheapest);

        // With nothing priced, an unpriced model is the only answer, and the reason is honest.
        let choice = choose(&[unpriced("mystery", "unknown")], &Limits::default(), &[]).unwrap();
        assert_eq!(choice.reason, Reason::OnlyCandidate);
        assert_eq!(choice.estimate_micros, None);

        let choice = choose(
            &[unpriced("mystery", "unknown"), unpriced("other", "also")],
            &Limits::default(),
            &[],
        )
        .unwrap();
        assert_eq!(choice.reason, Reason::Unpriced);
        assert_eq!(choice.estimate_micros, None);
    }

    #[test]
    fn a_local_provider_costs_zero_and_beats_a_remote_one() {
        // At real token counts the remote model costs something and the local one still costs
        // nothing, so the local provider wins on the same rule rather than a special case.
        let candidates = [
            priced("cloud", "big", 10_000_000, 10_000_000),
            local("ollama", "llama"),
        ];
        let limits = Limits {
            input_tokens: 1_000,
            output_tokens: 1_000,
            requirement: crate::residency::Requirement::default(),
            ..Limits::default()
        };
        let choice = choose(&candidates, &limits, &[]).unwrap();
        assert_eq!(choice.provider, "ollama");
        assert_eq!(choice.estimate_micros, Some(0));
        assert_eq!(choice.reason, Reason::Cheapest);

        // With no tokens to spend, every model is free, and the name breaks the tie.
        let choice = choose(&candidates, &Limits::default(), &[]).unwrap();
        assert_eq!(choice.provider, "cloud");
    }

    #[test]
    fn a_grant_with_no_headroom_left_does_not_route_a_call_it_could_not_pay_for() {
        // The headroom is per candidate, because two candidates are paid for by two grants.
        let mut rich = priced("rich", "small", 1_000_000, 1_000_000);
        rich.remaining_micros = Some(10_000);
        let mut spent = priced("spent", "tiny", 1_000, 1_000);
        spent.remaining_micros = Some(0);
        let limits = Limits {
            input_tokens: 1_000,
            output_tokens: 1_000,
            requirement: crate::residency::Requirement::default(),
            ..Limits::default()
        };
        let choice = choose(&[rich.clone(), spent], &limits, &[]).unwrap();
        assert_eq!(choice.provider, "rich");

        // With the rich grant spent too, the answer names what it excluded.
        rich.remaining_micros = Some(0);
        let refused = choose(&[rich], &limits, &[]).unwrap_err();
        assert!(
            refused.message().contains("exceeds"),
            "{}",
            refused.message()
        );
        assert!(
            refused.message().contains("rich/small"),
            "{}",
            refused.message()
        );
    }

    #[test]
    fn a_disabled_provider_is_skipped_by_id() {
        let candidates = [priced("off", "tiny", 1, 1), priced("on", "big", 9, 9)];
        let choice = choose(&candidates, &Limits::default(), &["id-off".to_owned()]).unwrap();
        assert_eq!(choice.provider, "on");
    }

    #[test]
    fn an_estimate_over_the_remaining_budget_is_not_a_candidate() {
        let mut cheap = priced("cheap", "small", 1_000_000, 1_000_000);
        cheap.remaining_micros = Some(2_500);
        let mut dear = priced("dear", "big", 2_000_000, 2_000_000);
        dear.remaining_micros = Some(2_500);
        let candidates = [cheap.clone(), dear];
        let limits = Limits {
            input_tokens: 1000,
            output_tokens: 1000,
            requirement: crate::residency::Requirement::default(),
            ..Limits::default()
        };
        let choice = choose(&candidates, &limits, &[]).unwrap();
        assert_eq!(choice.model, "small", "the route ignored the cap");
        assert!(choice.estimate_micros.unwrap() <= 2_500);

        // Nothing left is a refusal that names what it excluded, not an empty answer.
        let mut broke = cheap;
        broke.remaining_micros = Some(0);
        let refused = choose(&[broke], &limits, &[]).unwrap_err();
        assert!(
            refused.message().contains("exceeds"),
            "{}",
            refused.message()
        );
        assert!(
            refused.message().contains("cheap/small"),
            "{}",
            refused.message()
        );
    }

    #[test]
    fn two_models_at_the_same_price_are_broken_by_how_well_the_price_is_known() {
        // The same cost is not the same bet. A price the provider reported beats one an operator
        // typed, which beats an unpriced model that only looks free because nobody said otherwise.
        let reported = Candidate {
            price: Some(crate::prices::Price {
                confidence: crate::prices::Confidence::Reported,
                ..crate::prices::Price::per_million(5, 5)
            }),
            ..priced("zulu", "same", 5, 5)
        };
        let typed = Candidate {
            price: Some(crate::prices::Price {
                confidence: crate::prices::Confidence::Unknown,
                ..crate::prices::Price::per_million(5, 5)
            }),
            ..priced("alpha", "same", 5, 5)
        };
        for _ in 0..5 {
            let choice =
                choose(&[typed.clone(), reported.clone()], &Limits::default(), &[]).unwrap();
            assert_eq!(
                choice.provider, "zulu",
                "the better-evidenced price lost the tie"
            );
        }
    }

    #[test]
    fn two_equal_prices_are_broken_the_same_way_every_time() {
        let candidates = [priced("beta", "same", 5, 5), priced("alpha", "same", 5, 5)];
        for _ in 0..5 {
            let choice = choose(&candidates, &Limits::default(), &[]).unwrap();
            assert_eq!(choice.provider, "alpha", "the tie-break is not stable");
        }
    }

    #[test]
    fn a_policy_denial_names_every_excluded_candidate() {
        let mut broke = priced("spent", "tiny", 1_000_000, 1_000_000);
        broke.remaining_micros = Some(0);
        let candidates = [priced("off", "big", 1, 1), broke];
        let limits = Limits {
            input_tokens: 1_000,
            output_tokens: 0,
            requirement: crate::residency::Requirement::default(),
            ..Limits::default()
        };
        let refused = choose(&candidates, &limits, &["id-off".to_owned()]).unwrap_err();
        let message = refused.message();
        assert!(
            message.contains("off/big: the provider is disabled"),
            "{message}"
        );
        assert!(message.contains("spent/tiny: an estimated"), "{message}");
    }

    #[tokio::test]
    async fn the_route_reads_the_grants_and_the_prices_rather_than_a_copy_of_either() {
        use crate::grants::{Caps, Grantee, NewGrant, Purpose};

        let store = crate::Store::open_memory().await.unwrap();
        let pool = store.pool();
        let owner = crate::bootstrap_owner(pool, "owner", "a long password 1", "Home")
            .await
            .unwrap();
        let grantor = owner.user_id.to_string();
        let team = crate::teams::create(pool, "Lab", "lab", &grantor)
            .await
            .unwrap();
        let member =
            crate::users::create(pool, "rev", "a long password 2", crate::users::Role::Member)
                .await
                .unwrap();
        let member = member.id.to_string();
        crate::teams::add_member(pool, &team, &member, "active")
            .await
            .unwrap();
        for (name, base_url, model) in [
            ("cloud", "https://api.example/v1", "big"),
            ("local", "http://127.0.0.1:11434", "llama"),
            ("ungranted", "https://other.example/v1", "other"),
        ] {
            crate::providers::add(
                pool,
                Some(&grantor),
                name,
                crate::providers::Kind::OpenAICompatible,
                crate::providers::ReasoningDialect::OpenAi,
                base_url,
                "sealed",
                &[model.to_owned()],
            )
            .await
            .unwrap();
        }
        crate::prices::set(
            pool,
            &crate::providers::resolve(pool, Some(&grantor), "cloud")
                .await
                .unwrap()
                .id,
            "big",
            Price::per_million(10_000_000, 10_000_000),
        )
        .await
        .unwrap();
        for (provider, model) in [("cloud", "big"), ("local", "llama")] {
            crate::grants::grant(
                pool,
                &NewGrant {
                    grantor: &grantor,
                    provider_name: provider,
                    grantee: Grantee::Team(&team),
                    models: &[model.to_owned()],
                    purposes: &[Purpose::General],
                    caps: Caps {
                        tokens_per_day: None,
                        tokens_per_month: None,
                        micros_per_month: Some(1_000_000),
                    },
                    expires_at: aerie_core::now_unix() + 3_600,
                },
            )
            .await
            .unwrap();
        }

        let admitted = admitted(pool, &member, Purpose::General, "2026-11-03")
            .await
            .unwrap();
        assert!(
            admitted
                .refused
                .iter()
                .any(|line| line.starts_with("ungranted/other: ")),
            "the ungranted model was not refused: {:?}",
            admitted.refused
        );
        assert_eq!(admitted.candidates.len(), 2);
        assert!(
            admitted
                .candidates
                .iter()
                .all(|candidate| candidate.remaining_micros == Some(1_000_000)),
            "a candidate did not carry its grant's headroom"
        );

        let limits = Limits {
            input_tokens: 1_000,
            output_tokens: 1_000,
            requirement: crate::residency::Requirement::default(),
            ..Limits::default()
        };
        let choice = choose(&admitted.candidates, &limits, &admitted.disabled).unwrap();
        assert_eq!(choice.provider, "local", "the paid route beat the free one");
        assert_eq!(choice.estimate_micros, Some(0));
    }

    #[test]
    fn a_prompt_gives_the_estimate_and_an_empty_one_is_still_a_token() {
        assert_eq!(limits_for("").input_tokens, 1);
        assert_eq!(limits_for("hold").input_tokens, 1);
        assert_eq!(limits_for(&"a".repeat(4_000)).input_tokens, 1_000);
        assert_eq!(limits_for("hold").output_tokens, ASSUMED_REPLY_TOKENS);
    }

    #[test]
    fn a_call_that_may_not_leave_a_region_never_routes_to_the_cheaper_one() {
        // The cheapest model is in the wrong region. Price is checked after residency, so the
        // cheaper one is not a candidate at all and the refusal names why.
        let mut cheap = priced("cheap", "small", 1, 1);
        cheap.residency = Some(crate::residency::Record {
            region: "us".to_owned(),
            no_training: true,
            ..crate::residency::Record::default()
        });
        let mut dear = priced("dear", "big", 9, 9);
        dear.residency = Some(crate::residency::Record {
            region: "eu".to_owned(),
            no_training: true,
            ..crate::residency::Record::default()
        });
        let limits = Limits {
            requirement: crate::residency::Requirement {
                region: Some("eu".to_owned()),
                no_training: true,
            },
            ..Limits::default()
        };
        let choice = choose(&[cheap.clone(), dear], &limits, &[]).unwrap();
        assert_eq!(choice.provider, "dear");

        // With the region requirement alone, the same provider is still excluded.
        let refused = choose(
            &[cheap],
            &Limits {
                requirement: crate::residency::Requirement {
                    region: Some("eu".to_owned()),
                    no_training: false,
                },
                ..Limits::default()
            },
            &[],
        )
        .unwrap_err();
        assert!(
            refused.message().contains("cheap/small") && refused.message().contains("\"us\""),
            "{}",
            refused.message()
        );
    }

    #[test]
    fn a_latency_limit_excludes_the_slower_model_and_an_unrecorded_one_is_standard() {
        let mut cheap = priced("cheap", "slow", 1, 1);
        cheap.traits = Some(crate::model_fit::Traits {
            latency: crate::model_fit::Latency::Slow,
            ..Default::default()
        });
        let mut dear = priced("dear", "fast", 9, 9);
        dear.traits = Some(crate::model_fit::Traits {
            latency: crate::model_fit::Latency::Fast,
            ..Default::default()
        });
        let limits = Limits {
            max_latency: Some(crate::model_fit::Latency::Fast),
            ..Limits::default()
        };
        let choice = choose(&[cheap.clone(), dear.clone()], &limits, &[]).unwrap();
        assert_eq!(choice.model, "fast", "the cheap model answers too slowly");

        // A model with no recorded class is standard, not fast: nobody recorded it is not a claim
        // that it is quick.
        let unknown = priced("unknown", "mystery", 1, 1);
        let refused = choose(&[unknown], &limits, &[]).unwrap_err();
        assert!(
            refused.message().contains("standard is slower than fast"),
            "{}",
            refused.message()
        );

        // No limit admits both, and the cheap one wins on price as it always did.
        let choice = choose(&[cheap, dear], &Limits::default(), &[]).unwrap();
        assert_eq!(choice.model, "slow");
    }

    #[test]
    fn a_model_that_cannot_do_the_work_is_not_a_cheaper_option() {
        // The cheapest model cannot call tools. Capability is asked before price, so it is not a
        // candidate at all — a model that cannot do the work is not cheaper, it is wrong.
        let mut cheap = priced("cheap", "small", 1, 1);
        cheap.traits = Some(crate::model_fit::Traits {
            capabilities: vec!["vision".to_owned()],
            quality: 9,
            ..Default::default()
        });
        let mut dear = priced("dear", "big", 9, 9);
        dear.traits = Some(crate::model_fit::Traits {
            capabilities: vec!["tools".to_owned()],
            quality: 7,
            ..Default::default()
        });
        let limits = Limits {
            capabilities: vec!["tools".to_owned()],
            ..Limits::default()
        };
        let choice = choose(&[cheap.clone(), dear.clone()], &limits, &[]).unwrap();
        assert_eq!(choice.provider, "dear");

        // A quality bar excludes the model below it, and names the number it read.
        let refused = choose(
            &[dear],
            &Limits {
                min_quality: 9,
                ..Limits::default()
            },
            &[],
        )
        .unwrap_err();
        assert!(
            refused
                .message()
                .contains("quality 7 is below the bar of 9"),
            "{}",
            refused.message()
        );
        // A model with no traits satisfies no capability: a missing record is not a yes.
        let mut bare = priced("bare", "plain", 1, 1);
        bare.traits = None;
        let refused = choose(&[bare], &limits, &[]).unwrap_err();
        assert!(
            refused.message().contains("cannot do tools"),
            "{}",
            refused.message()
        );
    }

    #[test]
    fn a_pin_wins_over_price_and_still_has_to_be_admissible() {
        let candidates = [priced("cheap", "small", 1, 1), priced("dear", "big", 9, 9)];
        let limits = Limits {
            pin: Some(crate::model_fit::Pin {
                provider: "dear".to_owned(),
                model: "big".to_owned(),
            }),
            ..Limits::default()
        };
        let choice = choose(&candidates, &limits, &[]).unwrap();
        assert_eq!(choice.provider, "dear");
        assert_eq!(choice.reason, Reason::Pinned);
        assert_eq!(choice.reason.as_str(), "pinned");

        // A pin the grant or the budget does not admit is not a route: the pin is a request, and
        // the ordinary rules still answer it.
        let mut broke = priced("dear", "big", 10_000_000, 10_000_000);
        broke.remaining_micros = Some(0);
        let refused = choose(
            &[broke],
            &Limits {
                input_tokens: 1_000,
                pin: limits.pin.clone(),
                ..Limits::default()
            },
            &[],
        )
        .unwrap_err();
        assert!(
            refused.message().contains("exceeds"),
            "{}",
            refused.message()
        );
    }

    #[test]
    fn a_suggestion_is_the_cheapest_admissible_model_that_costs_less_than_the_current_one() {
        let candidates = [
            priced("cheap", "small", 1_000_000, 1_000_000),
            priced("dear", "big", 10_000_000, 10_000_000),
            priced("middle", "mid", 5_000_000, 5_000_000),
        ];
        let limits = Limits {
            input_tokens: 1_000,
            ..Limits::default()
        };
        let suggestion = suggest(&candidates, &limits, &[], ("dear", "big")).expect("a suggestion");
        assert_eq!(suggestion.provider, "cheap");
        assert!(suggestion.saving_micros().unwrap() > 0, "{suggestion:?}");
        // The cheapest model itself has nothing cheaper to suggest.
        assert!(suggest(&candidates, &limits, &[], ("cheap", "small")).is_none());
        // An unpriced current model has no number to compare, so nothing is suggested.
        assert!(suggest(&candidates, &limits, &[], ("mystery", "unknown")).is_none());
        // The pin is the current model in this question, so it cannot decide it.
        let pinned = Limits {
            pin: Some(crate::model_fit::Pin {
                provider: "dear".to_owned(),
                model: "big".to_owned(),
            }),
            ..limits
        };
        let suggestion = suggest(&candidates, &pinned, &[], ("dear", "big")).expect("a suggestion");
        assert_eq!(suggestion.provider, "cheap");
    }

    #[test]
    fn loopback_is_recognised_in_every_spelling_and_nothing_else_is() {
        for local in [
            "http://127.0.0.1:11434",
            "http://127.0.0.1",
            "https://localhost/v1",
            "http://[::1]:8080",
            "http://localhost:8080/v1",
        ] {
            assert!(is_loopback(local), "{local} was not local");
        }
        for remote in [
            "https://api.example.com/v1",
            "http://10.0.0.5:8080",
            "https://localhost.example.com/v1",
        ] {
            assert!(!is_loopback(remote), "{remote} was described as local");
        }
    }
}
