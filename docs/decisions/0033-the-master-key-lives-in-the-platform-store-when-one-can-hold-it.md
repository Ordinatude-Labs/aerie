# 0033: The master key lives in the platform store when one can hold it

Status: accepted. Builds on the `keystore` backend in [ADR 0007](0007-envelope-encryption-and-key-classes.md)
and the fail-closed rule [ADR 0022](0022-first-run-setup.md) left in place.

Parent: [docs/README.md](../README.md).

## Context

The desktop application keeps its master key in `~/.local/share/aerie/master.key`, mode `0600`
([ADR 0030](0030-native-desktop-app.md)). That file is the only thing standing between a copy of the
data directory and every credential the hub holds: `hub.db` travels freely and the key does not.

The store has had a platform-store backend since ADR 0007 — `crates/store/src/keystore.rs`, behind the
`keystore` feature — and it is already what the CLI's `key enrol keystore` writes: the key goes into
the Secret Service (Linux), the Keychain (macOS), or Credential Manager (Windows), and a row in
`key_envelopes` records that this machine uses it. What was missing was a reason, and the desktop is
the reason: it is the one installation where a login session exists and a keyring daemon usually
does.

Two facts made this a decision rather than an edit. The key is created by the desktop on first run and
read by the hub's sealer, so both have to agree on where it is. And the rule that a missing key beside
sealed credentials is a refusal — never a new key — has to survive the second location.

## Decision

**The method is chosen once, when the key is created, and recorded by where the key is.**

- Creation prefers the platform store when it works on this machine, and falls back to the `0600`
  file when it does not. The probe is a write-read-delete of a random entry, so "works" means it
  really worked on this machine a moment ago, not that the crate compiled.
- `AERIE_KEY_METHOD` still overrides the choice, and an unusable method is refused rather than
  swapped for a weaker one — the behaviour `select_from_env` already had.
- After creation, the presence of a key *is* the choice. A `master.key` file means the file method;
  an unrevoked `keystore` envelope means the platform store. The desktop never creates the second
  one, and a machine that has both is not a case worth inventing behaviour for: the file wins, and
  the envelope is left alone rather than revoked.
- There is **no fallback at unlock time**. An envelope with no readable store entry is a refusal
  naming the reason. Falling back to a file that does not exist would invent a key, and falling back
  to one that does exist would hide which key is actually in use.
- The fail-closed rule is unchanged and covers both locations: with no file, no envelope, and at
  least one sealed credential, the desktop refuses to start and says to restore the key.
- The window says which method holds the key, beside the hub address. Two installations that behave
  differently should not look the same.

## Consequences

- On a desktop with a keyring daemon, the key is unlocked by the login session rather than by file
  mode, and copying the data directory no longer copies the means to read it.
- On a machine with no keyring — a container, a bare X session, a server without a Secret Service
  provider — the file is created exactly as before. Nothing about that path changed.
- The key is now in two possible places, and the operator has to be able to tell which. The status
  line answers it, and a move between machines is a documented step rather than a guess: a data
  directory without its key refuses, as it already did.
- The `keystore` backend is Linux-tested here. macOS and Windows use the same crate with their own
  native stores, and neither has been run on this host — the same limitation ADR 0031 states for the
  mobile clients.
- The desktop crate now needs the feature, and a mobile build must not carry it: the Secret Service
  backend links D-Bus, which does not exist on Android or iOS. The desktop's `keystore` feature is
  therefore a default feature, and the two mobile build commands pass `--no-default-features`.
- The packaged binary's library closure grew: `libdbus-1` and what it links (systemd, cap, gcrypt,
  lz4, lzma, zstd, gpg-error) are now in `ldd` and in both package dependency lists. ADR 0030's
  claim is unchanged — no GTK, WebKit, GL, or EGL — but "X11 and the font stack" is no longer the
  whole list, and `installer/desktop/README.md` says so.

## Alternatives considered

- **Always the platform store.** Rejected: the crate has to build and run where no keyring exists,
  and a first run that fails on a headless machine is a worse outcome than a `0600` file.
- **Always the file, with the keyring as an optional extra the CLI enrols.** Rejected as the
  default: it leaves the desktop on the weaker method for no reason, and the CLI path already
  exists for anybody who wants to enrol deliberately.
- **Store the key in the keyring and keep writing the file as a copy.** Rejected: two copies of one
  secret is two things to lose, and the file would silently become the weaker link.
- **Migrate an existing file into the store on first start.** Rejected for this version: it changes
  where an existing installation's key lives without the operator asking, and the CLI's `key enrol`
  is already the explicit way to do it.

## References

- [ADR 0007](0007-envelope-encryption-and-key-classes.md), [ADR 0022](0022-first-run-setup.md),
  [ADR 0030](0030-native-desktop-app.md), [ADR 0031](0031-mobile-clients-are-unverified.md)
- `crates/store/src/keystore.rs`, `crates/hub/src/secrets.rs`, `crates/desktop/src/hub.rs`
- Plan [§7.49.198](../plan/implementation-plan.md#749198-the-key-that-was-only-a-file)
