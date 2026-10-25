# TPM 2.0 build and test container

Status: draft.

Parent: [docs/README.md](../../docs/README.md).

The TPM backend needs two things that do not belong on a developer host:

- the TSS 2.0 development libraries (`libtss2-dev`);
- a TPM 2.0 to seal against.

This container supplies both. The source comes from a bind mount, so the host
Cargo cache and target directory are reused and nothing is installed on the
host.

## Build

```bash
sudo docker build -t aerie-tpm-dev devcontainer/tpm
```

Or with the helper:

```bash
scripts/tpm-dev.sh build
```

## Run

```bash
scripts/tpm-dev.sh test
```

The helper mounts the repository at `/src/aerie`, starts a software TPM
(`swtpm`) on a TCP socket, and runs the command. The default command is:

```bash
cargo test -p aerie-store --features tpm
```

Any other command works too:

```bash
scripts/tpm-dev.sh cargo clippy -p aerie-store --features tpm --all-targets
scripts/tpm-dev.sh tpm2_getrandom 8
```

## PCR policy check

```bash
scripts/tpm-dev.sh pcr-check
```

The check seals the master key, unseals it, extends PCR 7, and unseals again.
The second unseal must fail, which proves that the policy is bound to the boot
state.

## What the container changes

| Item | Effect |
|---|---|
| Host packages | None. Everything is inside the image. |
| Host Cargo cache | Reused through `CARGO_HOME` and `target/`. |
| TPM state | A temporary directory inside the container. Each run starts clean. |
| Network | Only the loopback socket between the test and `swtpm`. |

## Notes

- `swtpm` is a software TPM. It proves the code path and the sealing logic. A
  hardware TPM also proves that the private part cannot leave the chip; a
  software TPM cannot prove that.
- The entrypoint starts the TPM with `startup-clear`, so no owner hierarchy
  password is needed for a test run.
- A hardware TPM uses `/dev/tpmrm0` and the default TCTI. Set
  `TSS2_TCTI=device:/dev/tpmrm0` to use it.
