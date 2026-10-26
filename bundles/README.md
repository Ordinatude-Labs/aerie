# Bundles

Status: draft.

A bundle is versioned data with a content hash. The hub records the name, the version, and the hash of every bundle that a run uses.

## Policy bundles

- Path: `bundles/policy/<name>-<version>.json`.
- Schema: `aerie-policy`'s `PolicyBundle`.
- A change needs a new version. Do not edit a version that a run already used.

## Prompt bundles

- Path: `bundles/prompts/<name>-<version>.md`.
- The prompt text is the instruction set for one role.
- A change needs a new version.

## Hash

Compute the hash with `sha256sum`:

```bash
sha256sum bundles/policy/default-1.1.0.json
```

Register the bundle in the database with the same hash. A mismatch between the file and the stored hash stops the run.
