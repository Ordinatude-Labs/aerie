# Reviewer independence

Status: current as of 2026-12-22, internal review only; no external review yet.

A review is independent when the reviewer is not an author, does not share the author's model family, and decides from the evidence rather than the author's narrative. This page records the rules for the quality gate and the scope and checklist for the external security review tracked in issue #17.

Parent: [docs/README.md](../README.md).

## Design source

- [7.39 Quality gate: deterministic verification of work](../plan/implementation-plan.md#739-quality-gate-deterministic-verification-of-work)
- [7.44 Conflict: cost routing versus reviewer independence](../plan/implementation-plan.md#744-conflict-cost-routing-versus-reviewer-independence)

## Quality gate reviewer independence

- The verifier runs on a different model family from the worker and the check author. The reviewer's model is read from a credential binding (`reviewer_bindings`, migration `0086`), not from the request (plan §7.49.186). An unknown family counts as the same family as anything, so it fails closed.
- The verifier context holds the criteria at the current hash, the diff, and the evidence bundle. It never holds the worker transcript or the pull request description, so a fluent narrative cannot persuade it. The verifier has no write tools.
- A project sets `review_independence = distinct_family | single_family_attested`. The default is `distinct_family`. If no model outside the worker family is available, the gate blocks; it never falls back to the worker family.
- `single_family_attested` is allowed only with an owner-signed acknowledgement that records the missing separation and the compensating controls. It expires after 90 days, and the autonomy ladder cannot advance past the first level while it is in force. The compensating controls are a mutation floor, adversarial variants, deterministic validators, a holdout set, and fresh context.
- Planted-defect review samples tasks (20% until a baseline exists, then 10%) and scores seeded-defect recall with a 95% lower bound over at least 30 seeds. A reviewer holdout scores four planted diffs; one miss is a failure (plan §7.49.187). Running the holdout automatically before every review is not built.
- The built checks are the family-separation refusal (plan §7.49.134), the reviewer model binding (plan §7.49.186), the holdout requirement in an approval (§7.49.128 and §7.49.141), and the reviewer holdout scorer (§7.49.187).

## External security review (#17)

Status: not performed. The owner decided on 2026-11-02 that the external review happens after 1.0, and it remains a post-1.0 release gate tracked in [issue #17](https://github.com/Ordinatude-Labs/aerie/issues/17).

An earlier external audit, the Gemini audit of 2026-10-25 ([docs/appendix/gemini-audit-2026-10-25.md](../appendix/gemini-audit-2026-10-25.md)), reviewed the plan, not the tree. It is not the #17 tree review and does not satisfy the independence criteria for the built code.

Two internal reviews have occurred and neither is the external review:

- The threat-model review of 2026-11-04, accepted by the owner. Its record is in [threat-model.md](../security/threat-model.md#review).
- The internal review of 2026-11-10. It found eleven findings (three HIGH, six MEDIUM, and two documentation corrections), all fixed. It also accepted three risks, tagged `Accepted risk (2026-11-10 internal review)` in [threat-model.md](../security/threat-model.md#controls-that-are-narrower-than-they-look). The record is [plan §7.49.296](../plan/implementation-plan.md#749296-eleven-findings-answered).

### Independence criteria

An external review satisfies #17 only when all of these hold:

- The reviewer did not write the code, the security documents, or either internal review.
- An AI reviewer uses a different model family from the authors, under the same rule as §7.44. A review by the owner, the maintainer, or a model on the same family is not independent.
- Any financial or employment relationship with the owner or project is disclosed in the report.
- The reviewer receives the repository at a named commit or tag and the package list below, without relying on an author walkthrough.
- The reviewer is read-only. Findings go to the owner; a fix is a separate change with its own test.
- The report states the commit reviewed, the tests run, the findings with severity and reproduction, and the residual risk accepted.

### Package contents

- [docs/security/threat-model.md](../security/threat-model.md): assets, adversaries, decisions, trust boundaries, the fourteen invariants, the review record, and the residual risk.
- [docs/security/approvals.md](../security/approvals.md): signed single-use grants, key holders, budget, and gaps.
- [docs/security/asset-protection.md](../security/asset-protection.md): key hierarchy, envelope encryption, unlock methods, rotation, and loss.
- [docs/security/persistence-guard.md](../security/persistence-guard.md): baseline, revert, approved change, and rollback.
- [docs/security/supply-chain.md](../security/supply-chain.md): SBOM, advisory policy, and release signing design.
- [docs/security/egress-and-sandbox.md](../security/egress-and-sandbox.md): network namespace, allowlist, and sandbox rules.
- [docs/security/capabilities.md](../security/capabilities.md) and [docs/security/screenshot-and-media.md](../security/screenshot-and-media.md).
- [docs/features/mobile.md](../features/mobile.md) and [ADR 0031](../decisions/0031-mobile-clients-are-unverified.md): the mobile remote client, Keychain, private-CA trust, local store, and exports.
- [docs/operations/dependency-security-review.md](../operations/dependency-security-review.md), `deny.toml`, and `.cargo/audit.toml`: accepted advisories and exit conditions.
- [docs/appendix/gemini-audit-2026-10-25.md](../appendix/gemini-audit-2026-10-25.md): the external audit of the plan, not the tree.
- The tree itself, including `crates/desktop/src/{remote,mobile_store,secret}.rs`, `crates/hub/src/http.rs`, `crates/store/src/approvals.rs`, `crates/agent/src/{egress,persist,persist_approval}.rs`, and the tests named in the threat model. `scripts/check-threat-model-tests.py` checks that those names still exist in the module they name.

### Checklist

1. Read the threat model against the code that exists: assets, adversaries, decisions, trust boundaries, and residual risk.
2. For each invariant, find the named test in the tree, run it, and record the result. Five invariant rows are not fully proved by a unit test: 2, 3, 9, and 12 are Partial and name their missing work, and 6 is Partial because no unit test forces the failing-probe branch that the Phase 1 gate covers on Linux. Check that each missing piece is named and tracked.
3. Check the trust boundaries for the browser, desktop app, mobile client, agent, job, and provider. Check the mobile claims (HTTPS outside loopback, Keychain or `remote.key`, `0600` files, `exchange_with_roots`, plaintext `store.json`, Markdown export, no certificate pinning, no biometric toggle) against the code and tests.
4. Check the key hierarchy: the hub holds the Ed25519 signing key with the private half sealed by the master key; an agent holds only the public half, pinned, and no `master.key`.
5. Check that approval grants are bound to the exact action, single-use, short-lived, and verified by the agent; check nonce storage, the consumed row, and `used-grants`.
6. Check the approved persistence path, kept history, rollback, and the remaining R3 step-up and hub-diff gap.
7. Check the supply-chain policy against `.cargo/audit.toml`, `deny.toml`, and `Cargo.lock`; check that no advisory ignore is stale.
8. Check the three risks tagged `Accepted risk (2026-11-10 internal review)` in the threat model and decide whether each reason holds. The mobile bullet added on 2026-12-22 is not one of those three.
9. Report every finding with severity, file or line, reproduction, and whether it violates an invariant. A code fix needs a test that fails before the fix.

### Out of scope

- A penetration test, formal verification, or compliance certification.
- Performance and load numbers at the expected machine count.
- A Windows run of the red-team sandbox corpus and a hardware TPM proof; both are listed under "Things a release must still prove" in the threat model.
- Release artefact reproducibility.
- Fixing findings inside the review. Report them; a fix is a separate change.
