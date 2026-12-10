# syntax=docker/dockerfile:1
#
# The Linux packages, built on Linux.
#
# Stage 1 cross-builds nothing: it builds on the same libc the packages target,
# so a binary cannot require a newer glibc than the package claims.
# Stage 2 assembles the Debian package and the plain archive.
# Stage 3 assembles the RPM on a Fedora base, because `rpmbuild` and the
# `%systemd_*` macros live there.
#
# Usage: installer/linux/build.sh
#
# A release pins the RPM stage to a Fedora image by digest, so the RPM's %{?dist} suffix is
# stable across builds. Ordinary builds keep `latest`; installer/linux/build.sh passes
# FEDORA_IMAGE through when it is set.

ARG FEDORA_IMAGE=fedora:latest

FROM rust:1-bookworm AS build

WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
COPY bundles ./bundles
RUN cargo build --release --locked -p aerie-hub -p aerie-agent -p aerie-installer

FROM debian:bookworm-slim AS deb

ARG APP_VERSION=0.0.0

RUN apt-get update \
    && apt-get install -y --no-install-recommends dpkg-dev gzip coreutils \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /work
COPY LICENSE README.md /work/
COPY installer/linux/systemd /work/systemd/
COPY installer/linux/debian /work/debian/
COPY installer/linux/install.sh /work/install.sh
COPY --from=build /src/target/release/aerie-hub \
     /src/target/release/aerie-agent \
     /src/target/release/aerie-install \
     /work/stage/usr/bin/

# The package tree. Ownership is set in the maintainer script: the build user is
# not the `aerie` user, and a tarball cannot carry a foreign owner anyway.
RUN set -eu; \
    root=/work/pkg; \
    install -d "$root/DEBIAN" "$root/usr/bin" "$root/usr/lib/systemd/system" \
        "$root/usr/share/doc/aerie" "$root/var/lib/aerie" "$root/var/lib/aerie-agent" \
        "$root/etc/aerie"; \
    install -m 0755 /work/stage/usr/bin/aerie-hub "$root/usr/bin/aerie-hub"; \
    install -m 0755 /work/stage/usr/bin/aerie-agent "$root/usr/bin/aerie-agent"; \
    install -m 0755 /work/stage/usr/bin/aerie-install "$root/usr/bin/aerie-install"; \
    install -m 0644 /work/systemd/aerie-hub.service "$root/usr/lib/systemd/system/"; \
    install -m 0644 /work/systemd/aerie-agent.service "$root/usr/lib/systemd/system/"; \
    install -m 0644 /work/README.md "$root/usr/share/doc/aerie/README.md"; \
    install -m 0644 /work/LICENSE "$root/usr/share/doc/aerie/LICENSE"; \
    chmod 0700 "$root/var/lib/aerie" "$root/var/lib/aerie-agent"; \
    chmod 0750 "$root/etc/aerie"; \
    install -m 0755 /work/debian/postinst "$root/DEBIAN/postinst"; \
    install -m 0755 /work/debian/prerm "$root/DEBIAN/prerm"; \
    install -m 0755 /work/debian/postrm "$root/DEBIAN/postrm"; \
    size=$(du -sk "$root" | cut -f1); \
    sed -e "s/__VERSION__/${APP_VERSION}/" \
        -e "s/__ARCH__/amd64/" \
        -e "s/__SIZE__/${size}/" \
        /work/debian/control > "$root/DEBIAN/control"; \
    chmod 0644 "$root/DEBIAN/control"; \
    install -d /out; \
    dpkg-deb --root-owner-group --build "$root" \
        "/out/aerie_${APP_VERSION}_amd64.deb"

# The plain archive: the same binaries, the units, the script, and checksums.
RUN set -eu; \
    archive="/work/archive/aerie-${APP_VERSION}-linux-x86_64"; \
    install -d "$archive/bin" "$archive/systemd"; \
    install -m 0755 /work/stage/usr/bin/aerie-hub "$archive/bin/"; \
    install -m 0755 /work/stage/usr/bin/aerie-agent "$archive/bin/"; \
    install -m 0755 /work/stage/usr/bin/aerie-install "$archive/bin/"; \
    install -m 0644 /work/systemd/aerie-hub.service "$archive/systemd/"; \
    install -m 0644 /work/systemd/aerie-agent.service "$archive/systemd/"; \
    sed "s/@VERSION@/${APP_VERSION}/" /work/install.sh > "$archive/install.sh"; \
    chmod 0755 "$archive/install.sh"; \
    cp /work/README.md /work/LICENSE "$archive/"; \
    (cd "$archive" && find . -type f ! -name SHA256SUMS -exec sha256sum {} + | sort -k2 > SHA256SUMS); \
    tar -C /work/archive -czf "/out/aerie-${APP_VERSION}-linux-x86_64.tar.gz" \
        "aerie-${APP_VERSION}-linux-x86_64"

FROM ${FEDORA_IMAGE} AS rpm

ARG APP_VERSION=0.0.0

RUN dnf install -y rpm-build systemd-rpm-macros gzip tar \
    && dnf clean all

WORKDIR /work
COPY LICENSE README.md /work/
COPY installer/linux/systemd /work/systemd/
COPY installer/linux/rpm/aerie.spec /work/aerie.spec
COPY --from=build /src/target/release/aerie-hub \
     /src/target/release/aerie-agent \
     /src/target/release/aerie-install \
     /work/stage/usr/bin/

RUN set -eu; \
    install -d /work/stage/usr/lib/systemd/system /work/stage/usr/share/doc/aerie; \
    install -m 0644 /work/systemd/aerie-hub.service /work/stage/usr/lib/systemd/system/; \
    install -m 0644 /work/systemd/aerie-agent.service /work/stage/usr/lib/systemd/system/; \
    install -m 0644 /work/README.md /work/stage/usr/share/doc/aerie/README.md; \
    install -m 0644 /work/LICENSE /work/stage/usr/share/doc/aerie/LICENSE; \
    sed "s/__VERSION__/${APP_VERSION}/" /work/aerie.spec > /work/aerie-build.spec; \
    rpmbuild -bb \
        --define "_topdir /work/rpmbuild" \
        --define "stage /work/stage" \
        --define "version ${APP_VERSION}" \
        /work/aerie-build.spec; \
    install -d /out; \
    cp /work/rpmbuild/RPMS/x86_64/*.rpm /out/

FROM scratch AS artefacts
COPY --from=deb /out/ /
COPY --from=rpm /out/ /
