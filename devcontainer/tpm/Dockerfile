# Build and test environment for the TPM 2.0 key backend.
#
# Why a container: the TPM backend needs the TSS 2.0 development libraries and
# a TPM simulator. Neither belongs on a developer host, and neither is present
# on a typical CI runner.
#
# Build:
#   sudo docker build -t aerie-tpm-dev devcontainer/tpm
#
# The image holds the toolchain and the libraries. The source comes from a bind
# mount, so the host Cargo cache and the host target directory are reused.

FROM rust:1-bookworm

ARG DEBIAN_FRONTEND=noninteractive

# tpm2-tss: the TSS 2.0 libraries and headers.
# swtpm: a software TPM 2.0 for tests.
# tpm2-tools: the command line tools, for diagnosis inside the container.
RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      build-essential \
      ca-certificates \
      clang \
      cmake \
      libclang-dev \
      libssl-dev \
      libtss2-dev \
      pkg-config \
      swtpm \
      tpm2-tools \
 && rm -rf /var/lib/apt/lists/*

# Rust formatting, linting, and the fuzz toolchain are not needed here.
RUN rustup component add rustfmt clippy

# The workspace is mounted here.
WORKDIR /src/aerie

# The TSS TCTI that points at the swtpm socket.
ENV TPM2TOOLS_TCTI=swtpm:host=127.0.0.1,port=2321
ENV TSS2_TCTI=swtpm:host=127.0.0.1,port=2321

COPY devcontainer/tpm/entrypoint.sh /usr/local/bin/aerie-tpm-entrypoint
RUN chmod +x /usr/local/bin/aerie-tpm-entrypoint

ENTRYPOINT ["/usr/local/bin/aerie-tpm-entrypoint"]
CMD ["cargo", "test", "-p", "aerie-store", "--features", "tpm"]
