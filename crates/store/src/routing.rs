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
    /// What the grant that admits this model has left of its cost cap, in millionths of a dollar,
    /// or `None` when the grant has no cost cap.
    ///
    /// It lives on the candidate rather than on [`Limits`] because two candidates are paid for by
    /// two grants, and one budget for the whole list would exclude a call against somebody else's
    /// headroom.
    pub remaining_micros: Option<i64>,
}

impl Candidate {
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
            .map(|price| price.cost_micros(input_tokens, output_tokens))
    }
}

/// The size of the call the route is for.
#[derive(Clone, Copy, Debug, Default)]
pub struct Limits {
    /// Tokens in, for the estimate.
    pub input_tokens: i64,
    /// Tokens out, for the estimate.
    pub output_tokens: i64,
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
}

impl Reason {
    /// The reason as the audit row and the command line spell it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OnlyCandidate => "only-candidate",
            Self::Cheapest => "cheapest",
            Self::Unpriced => "unpriced",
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
        if disabled.iter().any(|id| id == &candidate.provider_id) {
            excluded.push(format!(
                "{}/{}: the provider is disabled",
                candidate.provider, candidate.model
            ));
            continue;
        }
        let estimate = candidate.estimate(limits.input_tokens, limits.output_tokens);
        if let (Some(estimated), Some(remaining)) = (estimate, candidate.remaining_micros)
            && estimated > remaining
        {
            excluded.push(format!(
                "{}/{}: an estimated {estimated} exceeds the {remaining} the grant has left",
                candidate.provider, candidate.model
            ));
            continue;
        }
        open.push((candidate, estimate));
    }
    if open.is_empty() {
        return Err(AerieError::PolicyDenied(format!(
            "no model can answer this call: {}",
            excluded.join("; ")
        )));
    }
    // A priced model always beats an unpriced one, and cost then decides. The local providers are
    // already `Some(0)`, so they win on the same rule rather than by a special case.
    open.sort_by(|(left, left_cost), (right, right_cost)| {
        match (left_cost, right_cost) {
            (Some(a), Some(b)) => a.cmp(b),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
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

/// What one account may route to, split into the three answers a caller has to tell apart.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Admitted {
    /// The models the account may use, with each one's remaining budget.
    pub candidates: Vec<Candidate>,
    /// The identifiers of the providers whose rows say they are disabled.
    pub disabled: Vec<String>,
    /// The models that were listed and refused, each as `provider/model: why`.
    pub refused: Vec<String>,
}

/// Builds the candidates one account may route to for a purpose on a day.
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
                Err(error) => admitted.refused.push(format!(
                    "{}/{}: {}",
                    candidate.provider,
                    candidate.model,
                    error.message()
                )),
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
            price: Some(Price {
                input_micros_per_million: input,
                output_micros_per_million: output,
                discount_percent: 0,
            }),
            local: false,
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
            Price {
                input_micros_per_million: 10_000_000,
                output_micros_per_million: 10_000_000,
                discount_percent: 0,
            },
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
