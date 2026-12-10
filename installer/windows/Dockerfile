# syntax=docker/dockerfile:1
#
# The Windows installer, built on Linux.
#
# Stage 1 cross-compiles the three Windows binaries with the GNU toolchain, which
# needs no Windows host and no MSVC licence. Stage 2 runs Inno Setup under Wine
# and compiles the script. The final stage holds only the setup executable, so
# `docker build --output` writes one artefact to the host.
#
# Usage: installer/windows/build.sh

FROM rust:1-bookworm AS build

RUN apt-get update \
    && apt-get install -y --no-install-recommends gcc-mingw-w64-x86-64 \
    && rm -rf /var/lib/apt/lists/*
RUN rustup target add x86_64-pc-windows-gnu

WORKDIR /src
# Only what the build needs, so a change to the docs does not rebuild the world.
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY bundles ./bundles
RUN cargo build --release --locked --target x86_64-pc-windows-gnu \
    -p aerie-hub -p aerie-agent -p aerie-installer

# A release pins the Inno Setup image by digest (the registry publishes no numbered tags).
# Ordinary builds keep `latest`; installer/windows/build.sh passes INNOSETUP_IMAGE through.
ARG INNOSETUP_IMAGE=amake/innosetup:latest

FROM ${INNOSETUP_IMAGE} AS package

ARG APP_VERSION=0.0.0

WORKDIR /work
COPY --from=build /src/target/x86_64-pc-windows-gnu/release/aerie-hub.exe \
     /src/target/x86_64-pc-windows-gnu/release/aerie-agent.exe \
     /src/target/x86_64-pc-windows-gnu/release/aerie-install.exe \
     /work/target/x86_64-pc-windows-gnu/release/
COPY LICENSE README.md /work/
COPY installer/windows/aerie.iss /work/installer/windows/

# The relative paths in the script resolve from the script's own directory.
RUN cd /work/installer/windows && iscc "/DAppVersion=${APP_VERSION}" aerie.iss

# For a volume-based build such as Dokploy, which runs a service rather than
# exporting a directory.
FROM alpine:3 AS artefacts
COPY --from=package /work/dist/windows/ /out/
CMD ["sh", "-c", "ls -l /out"]

# The default stage holds only the artefact, so `--output type=local` writes one
# file and nothing else.
FROM scratch
COPY --from=package /work/dist/windows/ /
