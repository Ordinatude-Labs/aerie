# Evidence bundles

Status: draft.

The gate collects hashes and artifacts in a bundle. A claim must match the evidence. A contradiction sets the result to `S0`. Bundles support audit export.

Parent: [docs/README.md](../README.md).

## Design source

- [7.39 Quality gate: deterministic verification of work](../plan/implementation-plan.md#739-quality-gate-deterministic-verification-of-work)
- [7.37 Governance and evidence](../plan/implementation-plan.md#737-governance-and-evidence)

## Where the expected hash comes from

A bundle verifies only against a hash the receiver did not type. There are two ways to give it, and
they are different claims:

- `aerie-hub evidence receive --file bundle.json --manifest-hash <hex>` takes the caller's word. It is
  safe against a bot, because a bot cannot run the hub command, and weak against the owner's own
  mistake: a hash pasted from the wrong commit verifies the artefact against itself.
- `aerie-hub evidence receive --file bundle.json --from-status <source>` reads it from the commit
  status the build posted under that commit, using a source added with `aerie-hub evidence status
  add`. The answer is a fact about the commit, recorded in the audit chain as `commit-status:<name>`.

A source is one Git host, one repository, one status context, and a token. The token is read from
standard input and sealed with the master key before it is written: `commit_status_sources` never
holds a plaintext credential, `evidence status list` never prints one, and the only place it is sent
is the request the transport already builds. Nothing here opens a new egress path — a remote host
must be TLS, and the client is the same one the calendar and mail integrations use.

Four refusals, each naming what the caller has to fix:

- the commit has no status under that context, and the answer names the contexts it does have;
- the status is not `success`, and the answer names the state it is in instead;
- the status's description is not a bundle hash (sixty-four lowercase hex characters), and the
  answer quotes the words it carries;
- the host answered something other than `200`, and the answer names the code and the commit.

When the status and the artefact disagree, `--from-status` refuses the command with both hashes
named and writes an `evidence.refused` audit row. It does not record a quarantine: the artefact is
not the bundle for that commit, and a quarantine row is the record for a hash the caller vouched
for. `--manifest-hash` keeps its quarantine behaviour unchanged.

## Open items

- This document is a stub beyond the section above. Fill it from the design source at the phase gate
  that implements the rest of the area.
