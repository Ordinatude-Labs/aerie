# 0009. A high-entropy secret is hashed with SHA-256, a password with Argon2id

Status: draft. 2026-10-25.

Parent: [docs/README.md](../README.md).

## Context

Aerie stores two kinds of verifier:

- a machine secret and an enrolment token, both 32 random bytes from the
  operating system;
- the owner password, typed by a person.

The plan said "Argon2id" for the machine secret, in the same table as the owner
password. Two properties make that a mistake.

A stored verifier is attacked by guessing the plaintext. Guessing a 256-bit
random value is not possible, so the only useful properties of the hash are that
it is one way and cheap. Argon2id is deliberately expensive: 64 MiB and three
iterations for the recovery key, 19 MiB and two for the password.

The cost is paid on every agent connect, and a fleet reconnects after a hub
restart. The hub would spend memory and CPU to defend a value that needs no
defence.

## Decision

- A plaintext that came from the operating system is hashed with SHA-256.
- A plaintext that a person typed is hashed with Argon2id, with the parameters
  stored with the hash.
- A comparison uses a constant-time equality, so a timing difference does not
  leak a prefix.

## Consequences

- The hub verifies a machine secret with one SHA-256, so a reconnect storm is
  cheap.
- A leak of the database does not yield a machine secret, because SHA-256 is one
  way and the value is 256 random bits.
- The rule is written down so that a later phase does not "strengthen" the
  machine secret path to Argon2id and pay the cost for nothing, and does not
  weaken a password path to SHA-256 and break it.

## Alternatives

- Argon2id for both: correct but slow, and the cost is paid on every connect.
- HMAC with a hub key for the machine secret: sound, but it adds a key to the
  boot path for no gain over a plain SHA-256 of a random value.

## References

- Plan 7.2, 7.49.5.
