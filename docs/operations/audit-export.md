# Audit export

Status: draft.

The audit log lives in the hub database and its chain is checked locally. This
page describes how to get a copy off the machine in a form that a reader can
prove has not changed.

Parent: [docs/README.md](../README.md).
Design source: [7.37 Governance and evidence](../plan/implementation-plan.md#737-governance-and-evidence).

## What an export is

Two files:

| File | Contents |
|---|---|
| The body, `--out` | One JSON object per line, one line per audit row, in identifier order. |
| The manifest, `<body>.manifest.json` | The range, the count, the hash that the first row links to, the head hash, the SHA-256 of the body, and an HMAC-SHA256 over those fields. |

The manifest key is derived from `master.key` with HKDF-SHA256, salt
`aerie audit export`, info `audit-export-manifest-v1`. It is a different
derivation from the approval key, so a signature from one never verifies under
the other.

## Writing an export

```console
$ aerie-hub audit export --out /srv/audit/2026-10-27.jsonl
42 rows 1001 to 1042 written to /srv/audit/2026-10-27.jsonl; head 9f2c...
```

The cursor is the identifier of the last exported row. A scheduled export passes
it as `--after`, so no row is written twice:

```console
$ aerie-hub audit export --after 1042 --out /srv/audit/2026-10-28.jsonl
```

Rules that the command enforces:

- An existing body is refused. An export is evidence, and replacing one destroys
  the fact that it existed.
- The rows are chain-checked before anything is written, so a broken chain is a
  refusal rather than a file that a reader has to notice.
- A hub with no `master.key` refuses. Signing with a key that no earlier export
  used and no reader holds would be worse than no export.
- No new rows is not an error. It prints `no audit rows after <id>` and writes
  nothing, so a scheduled export does not fail on a quiet day.

## Checking an export

```console
$ aerie-hub audit verify-export --body /srv/audit/2026-10-27.jsonl \
    --manifest /srv/audit/2026-10-27.jsonl.manifest.json
42 rows 1001 to 1042 verified; head 9f2c...
```

The check fails when:

- the manifest signature does not match its own fields;
- the body hash does not match the manifest;
- the count, or the first and last identifiers, disagree with the manifest;
- the last row hash is not the head that the manifest names — this is how a
  trimmed export fails even though its remaining rows still link to each other;
- any row does not link to the row before it, or does not match its own hash.

## Where to put the files

The command writes to the paths it is given and does not talk to a network. Put
the body and the manifest on storage that the hub cannot rewrite: a write-once
bucket, an append-only volume, or the SIEM's own ingest directory. A copy on the
same disk as the database protects against a lost row and not against a lost
machine.

## What the export does not do

- It does not push to a SIEM. There is no egress path from the hub for this in
  this build, and adding one is a separate decision with its own threat model.
- It does not rotate the manifest key. The key is the master key's, so rotating
  the master key means an export signed before the rotation needs the old key to
  verify.
- It does not delete rows from the database. Retention is not implemented, so the
  hub's copy grows and the export is the only bounded copy.
