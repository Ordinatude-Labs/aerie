# Aerie for RPM based distributions.
#
# Build from a staged tree, not from a source archive: the binaries come from the
# same release build as the Debian package, so the two cannot drift.
#
#   rpmbuild -bb --define "_topdir /work/rpmbuild" --define "stage /work/stage" aerie.spec

Name:           aerie
Version:        __VERSION__
Release:        1%{?dist}
Summary:        Aerie hub and agent
License:        Apache-2.0
URL:            https://github.com/Ordinatude-Labs/aerie
BuildArch:      x86_64
Requires:       glibc >= 2.36
Requires:       ca-certificates
Recommends:     tailscale

%description
Aerie runs commands on several machines from one control plane. The hub holds
the store, the policy, and the approvals; the agent runs on each machine and
applies the policy locally.

This package installs the command line tools and two systemd units. The hub
stays on loopback and is published over the tailnet with `tailscale serve`. The
agent needs enrolment with a one-time token before it can connect.

The data directory /var/lib/aerie is never removed by the package.

%prep
# The binaries are staged; nothing to unpack.
test -x %{stage}/usr/bin/aerie-hub

%build
# Nothing to build.

%install
rm -rf %{buildroot}
install -d %{buildroot}%{_bindir}
install -m 0755 %{stage}/usr/bin/aerie-hub %{buildroot}%{_bindir}/aerie-hub
install -m 0755 %{stage}/usr/bin/aerie-agent %{buildroot}%{_bindir}/aerie-agent
install -m 0755 %{stage}/usr/bin/aerie-install %{buildroot}%{_bindir}/aerie-install
install -d %{buildroot}%{_unitdir}
install -m 0644 %{stage}/usr/lib/systemd/system/aerie-hub.service %{buildroot}%{_unitdir}/aerie-hub.service
install -m 0644 %{stage}/usr/lib/systemd/system/aerie-agent.service %{buildroot}%{_unitdir}/aerie-agent.service
install -d %{buildroot}/var/lib/aerie %{buildroot}/var/lib/aerie-agent %{buildroot}/etc/aerie
install -d %{buildroot}%{_docdir}/aerie
install -m 0644 %{stage}/usr/share/doc/aerie/README.md %{buildroot}%{_docdir}/aerie/README.md
install -m 0644 %{stage}/usr/share/doc/aerie/LICENSE %{buildroot}%{_docdir}/aerie/LICENSE

%pre
getent group aerie >/dev/null 2>&1 || groupadd -r aerie
getent passwd aerie >/dev/null 2>&1 || \
    useradd -r -g aerie -d /var/lib/aerie -s /sbin/nologin -c "Aerie" aerie

%post
install -d -m 0700 -o aerie -g aerie /var/lib/aerie
install -d -m 0700 -o aerie -g aerie /var/lib/aerie-agent
install -d -m 0750 -o root -g aerie /etc/aerie
%systemd_post aerie-hub.service aerie-agent.service
cat <<'TXT'
Aerie is installed and the units are registered, not started.

  1. sudo -u aerie aerie-hub --data-dir /var/lib/aerie store init --password-stdin
  2. Store the recovery key that step prints, offline.
  3. sudo systemctl start aerie-hub
  4. sudo tailscale serve --bg http://127.0.0.1:8787
  5. sudo -u aerie aerie-hub --data-dir /var/lib/aerie machine token
     sudo -u aerie aerie-agent --config /etc/aerie/agent.json enrol \
       --hub wss://<hub>.<tailnet>.ts.net/agent --token-stdin
  6. sudo systemctl start aerie-agent

The data directory /var/lib/aerie is never removed by this package.
TXT

%preun
%systemd_preun aerie-hub.service aerie-agent.service

%postun
%systemd_postun_with_restart aerie-hub.service aerie-agent.service
if [ "$1" = 0 ]; then
    echo "The data directory /var/lib/aerie was kept. Remove it by hand if you mean it."
fi

%changelog
* Sun Oct 25 2026 Ryan Marrs <rmarrs@gmail.com> - __VERSION__-1
- First package.

%files
%{_bindir}/aerie-hub
%{_bindir}/aerie-agent
%{_bindir}/aerie-install
%{_unitdir}/aerie-hub.service
%{_unitdir}/aerie-agent.service
%dir %attr(0700, aerie, aerie) /var/lib/aerie
%dir %attr(0700, aerie, aerie) /var/lib/aerie-agent
%dir %attr(0750, root, aerie) /etc/aerie
%doc %{_docdir}/aerie/README.md
%license %{_docdir}/aerie/LICENSE
