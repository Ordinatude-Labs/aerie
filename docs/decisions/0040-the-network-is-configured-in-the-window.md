# 0040: The network is configured in the window, and a team is isolated by a tag

Status: accepted. Supersedes the "one tailnet per team" half of ADR 0039. The "one organisation
tailnet isolated by a tag per team" decision is **superseded by [0041](0041-a-person-s-tailnet-a-team-s-tailnet-and-a-share-between-them.md)**;
the wizard, the sealed credential, the generated name, the join code and its QR stand.

Parent: [docs/README.md](../README.md).

## Context

ADR 0039 said a team lives on its own tailnet. That is not buildable, and the reason is Tailscale's
model rather than ours:

- Tailscale's **human** tailnets are created in its admin console, and are sales-gated at the higher
  tiers. The alpha tailnet API (`POST /api/v2/organizations/{org}/tailnets`) creates **API-only**
  tailnets: no human users, tagged devices only, capped at ten per organisation. A team's laptops and
  phones cannot live in one.
- The iOS and Android app cannot **scan** a QR to join a network. It *generates* one for its own login.
  So a "scan this to join" flow has to be a QR of something the camera can read as text, which the
  person then pastes.

Meanwhile the product owner asked for the network to be configured **in the window**, for a person's
name to be generated at setup, for teams to be separated automatically, for a join code in the Teams
window, and for a QR in Settings. Those are all buildable; the shape of the isolation is what has to
change.

## Decision

**One tailnet for the organisation; one tag per team, and a generated policy fragment.**

`tailnets` keeps recording which tailnet a team or a person is on, and a team gains `tailnet_tag`
(`aerie-team-<slug>`), provisioned when the team is created. `tailnet::policy_fragment` produces the
`tagOwners` and `grants` entries that let a team's machines reach **only each other**; the same bytes
are returned to the window, so a person can paste them and the hub can append them when it holds
`policy_file`. Network-level isolation is therefore real and enforced by Tailscale's policy, not by
our permission tables — and it does not need a separate network per team.

**The credential is entered in the window and sealed.** `tailnet_credentials` holds an OAuth client id
in clear and its secret sealed with the installation master key, exactly like a provider credential.
A credential that lives in the GUI is a credential that is a secret at rest, so it is treated as one:
never returned by a route, never logged, replaced rather than accumulated. `AERIE_TAILSCALE_API_KEY`
stays as an override for a server deployment.

**The name is ours; the suffix is not.** At setup the hub makes a label (`aerie-<4 hex>`) and keeps it:
the device's hostname is ours to choose and its MagicDNS suffix belongs to Tailscale, so a fully
qualified name is derived at display time (`label.suffix`) and never stored. With no suffix the label
is shown alone and the window says the network is not configured — rather than inventing a plausible
`…ts.net` name that does not exist.

**A join code is a Tailscale auth key, shown once with a QR.** The window displays the code as
selectable text *and* as a QR of the same text, with the `tailscale up --auth-key=…` line beside it.
The QR exists so a camera can read it; the text exists because a QR is not a keyboard. The hub never
applies the code: joining a machine to a network is `tailscale up` on that machine, and a hub that ran
it would be a window that changes the host's networking (ADR 0030).

**Every network step is skippable, and skipping is recorded.** An air-gapped unit is a normal
deployment. A skipped step is written as the step's own "none", so the summary and Settings say what
is missing and how to do it later, instead of showing an empty field that looks unfinished.

**The first run is a modal wizard.** Six steps — name, owner, models, network, team, summary — in one
card over the window, because a hub with no owner has nothing behind it and a dismissal would be a
shell with no way back. Escape is swallowed, there is no close button, and no step performs a network
call on entry: a remote call happens only when a person presses a button that says so.

## Consequences

- Isolation is a policy fragment rather than a network per team. It is enforced by Tailscale, it can be
  regenerated from the tag, and it costs no console step — but a person must paste it (or grant the
  hub `policy_file`) for it to take effect. The window says that.
- Adding a phone needs a code and a camera, and the app's own QR does not help. The copy says so
  rather than implying a scan will log the app in.
- The credential in the store is the blast radius: a copied data directory *and* its `master.key` can
  mint keys with our tags and rewrite the policy. The mitigation is the master key's method (ADR
  0033) and the expiry on every key, not a promise.
- A team created before this record has no tag. It is not backfilled, because a tag that appears
  without anybody asking is a policy change nobody approved; `aerie-hub tailnet` and the Teams panel
  set one.

## Alternatives considered

- **A tailnet per team anyway.** Not possible for human networks, and an API-only tailnet cannot hold
  the laptops the requirement is about.
- **Keep the credential in the environment only.** Simpler and safer, and it makes the GUI-only flow
  the owner asked for impossible.
- **Show the QR and nothing else.** A camera that will not focus, a person on a desktop, or a code
  read out loud over a phone all need the text; the QR is the convenience.
- **Run `tailscale up` from the window.** It would make Joining one click, and it makes the window a
  process that changes the host's network, which ADR 0030 exists to prevent.
- **Invent a DNS suffix when none is configured.** It would make every screen look complete and every
  peer name wrong.

## References

- [0030](0030-native-desktop-app.md): the window does not spawn processes.
- [0033](0033-the-master-key-lives-in-the-platform-store-when-one-can-hold-it.md): where the key is.
- [0037](0037-the-window-changes-the-installations-provider.md): the pattern a sealed credential
  follows.
- [0039](0039-a-team-lives-on-its-own-tailnet.md): the decision this supersedes in part.
- Tailscale: [tailnets API](https://tailscale.com/docs/features/tailnets-api),
  [auth keys](https://tailscale.com/docs/features/access-control/auth-keys),
  [QR setup](https://tailscale.com/docs/features/access-control/device-management/how-to/set-up-qr-code).
