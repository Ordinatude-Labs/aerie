# Domain packs

Status: partly built. §7.19's pack **shape**, its strict parser, its canonical hash, its signature
check, the rows it installs as, the command line, and the loopback route are built. **All seven packs
the design names ship**, each as a document compiled into the binary. This page says what each
contains and what is still not built, rather than implying a surface that does not exist.

The six domain packs are **content**: roles, task types with their evidence rules, workspace
templates, prompt fragments, checklists, a sandbox preset, and one connector preset and one example
routine that are both off. They grant nothing, they change no policy, and installing one is a
proposal. A person who disagrees with a template edits it or writes their own pack — which is why the
authority to disagree is in the document and not in a code path.

A domain pack is signed data that proposes a configuration: role templates and aliases, task types
and their evidence rules, workspace file templates, prompt fragments and checklists, connector
presets, a sandbox profile preset, and example routines. It carries no code and no capability, it
never switches anything on, and nothing it says takes effect until a person approves it.

Parent: [docs/README.md](../README.md).

## The seven packs

| Pack | Roles | Task types | What it adds |
|---|---|---|---|
| **Generic** (the default) | assistant, reviewer, coordinator | investigate, change, verify, collect, review, report, respond | nothing domain-specific; the primitives only |
| Software development | supervisor, planner, implementer, verifier | change, investigate, verify, review, report | `PLAN.md` and `REVIEW.md`, a pre-merge checklist, and a diff-review prompt |
| IT operations | change coordinator, operator, verifier | change, investigate, verify, collect | `CHANGES.md` and `SERVICES.md`, a change-window prompt, and before/after checks |
| Electrical engineering and lab | lab coordinator, bench engineer, measurement reviewer | collect, verify, change, report | `BENCH.md` and `MEASUREMENTS.md`, and a calibration-before-quoting rule |
| Security operations | triage lead, analyst, findings reviewer | investigate, verify, review, report | `FINDINGS.md` and `EXPOSURE.md`, and a cite-the-source rule |
| Support | support lead, agent, reviewer | respond, investigate, review, report | `REPLIES.md` and `POLICY.md`, and a no-unapproved-send rule |
| Research and data | research lead, researcher, citation reviewer | collect, change, verify, report | `SOURCES.md` and `SCHEMA.md`, and a cite-or-cut rule |

**What a pack does not do, in each of them.** A connector preset names `api.example.test` and a
credential name that does not exist yet — a preset is a shape, and a real host is a person's decision
about their own network. Every preset and every example routine is `enabled: false`, and the parser
**refuses** a document that sets either to true. A task type's evidence list is what a finished task
has to show; it is checked by a person, not by a machine, and the guide says so rather than implying
validation.

**Why they ship now.** An earlier slice shipped Generic alone and said the other six were content a
person would author, on the argument that shipping unverified domain content is worse than shipping
one honest pack. The owner asked for all seven. The argument that changed is narrow: these documents
are compiled into the binary and reviewed as content, they carry no capability, and nothing in them
takes effect until a person installs, approves and enables — so the risk the earlier slice named (a
guessed default somebody inherits) is now a proposal somebody may decline rather than a silent
default. What did **not** change is the rule for a pack from a **file**: it must be signed, and a
signature that does not verify fails closed.

Generic is also the setup wizard's default. The wizard's question — "What kind of work will you do
most?" — is **not built** (see [The wizard's question](#the-wizards-question)), and a missing question
that only preselects is the right thing to leave out.

## What Generic contains

| Section | Contents |
|---|---|
| Roles | `assistant`, `reviewer`, `coordinator`, each with instructions that assume no domain |
| Aliases | `helper` → assistant, `critic` → reviewer, `planner` → coordinator |
| Task types | `investigate`, `change`, `verify`, `collect`, `review`, `report`, `respond` — §7.19's seven, each with the evidence its table names |
| Workspace files | `NOTES.md`, `SOURCES.md`, `EVIDENCE.md` |
| Prompts | `cite-sources`, `say-what-you-did-not-check`, `ask-before-you-guess` |
| Checklists | `finish-a-task`, `before-you-send-anything` |
| Connector preset | one example (`a-service-you-use`), **disabled** |
| Sandbox profile | `generic`, network `hub` |
| Example routine | `what-is-waiting`, **disabled** |

The seven task types and their evidence:

| Type | Required evidence |
|---|---|
| `investigate` | the commands and their output, the log lines that matter, a summary that cites where each fact came from |
| `change` | a diff or before-and-after state, and the result of verifying the change |
| `verify` | test output, a screenshot, or a measurement, and the expectation it was checked against |
| `collect` | the artefact, and where and when it came from |
| `review` | findings each citing what they are about, and what was not looked at |
| `report` | the artefact, and the sources it is built from |
| `respond` | the draft, the approval record, and the receipt |

The connector preset and the example routine are in the document so a person can see the shape they
would write. Both are `enabled: false`, and `Pack::check` refuses a pack that sets either to true.

## Three verbs, because a pack proposes and never activates

```bash
# 1. install: a proposal, off, with the row id printed.
aerie-hub --data-dir /var/lib/aerie pack install --built-in generic

# 2. approve: the person's act. Nothing takes effect before it.
aerie-hub --data-dir /var/lib/aerie pack approve <row-id>

# 3. enable: the third act. A task's declared type now resolves to its template.
aerie-hub --data-dir /var/lib/aerie pack enable <row-id>

# and the ways back
aerie-hub --data-dir /var/lib/aerie pack disable <row-id>
aerie-hub --data-dir /var/lib/aerie pack remove <row-id>
aerie-hub --data-dir /var/lib/aerie pack list
```

There is no action that installs and approves, and no action that approves and enables. Collapsing
them is how a pack would take effect by itself. The database enforces the same thing: migration
`0125` has a `CHECK` that refuses an enabled row that is not approved, so a bug in a later function
cannot switch a proposal on either.

A third **version** is a new row and a new approval; the old row stays, so "which pack was active
when" is a question the table answers.

## Installing a pack from a file

```bash
aerie-hub --data-dir /var/lib/aerie pack install \
  --file ./lab-1.0.0.json --key <public-key-in-hex> [--sha256 <expected-hash>] [--key ...]
```

`--key` is a public key you already trust, in hex, and it may be repeated. It is the only thing that
has to arrive by a channel you already trust. The document's `key_id` must be the identifier that
key derives — the first 16 hex characters of the SHA-256 of the public key hex, the same rule
`aerie-hub key` uses for the hub's own keys — so a key id means one thing in this product.

The signature is a detached Ed25519 signature, in hex, over the **canonical JSON** of the document
with `signature` and `key_id` removed. It is verified by
`aerie_installer::signature::verify_detached`, which is the same function the plugin manifest
(`aerie_mcp::manifest`) and the release path (`SHA256SUMS.sig`) use. There is one Ed25519 verifier in
this tree and a pack goes through it.

A pack is refused, in a sentence, when:

| What is wrong | What happens |
|---|---|
| the signature does not verify | `integrity`: "the signature of the pack … does not verify against the key …", and no row is written |
| the `key_id` names a key this hub was not given | `integrity`: "… is signed by the key … and this hub holds no such key …" |
| the document carries no signature or no `key_id` | `integrity`, naming which is missing |
| `--sha256` is given and does not match | `integrity`: "the document is not the one that was pinned" |
| the document names a capability, risk class, or policy | `policy_denied`, naming the field |
| the pack enables its own preset or routine | `policy_denied` |
| the same `(pack_id, version)` is installed twice | `invalid`, naming the existing row |

The optional `--sha256` pin exists because a pack has no hash field inside its own document: the
hash is computed from the signed content, so there is nothing in the JSON to compare it to. Passed
beside the document, it lets a person say which pack they meant.

### Why the built-in pack is unsigned and the file path is not

The Generic pack is `SOURCE_BUILT_IN` and carries no signature. It is `include_str!`-ed into the
binary, so the bytes that install are the bytes the compiler compiled: there is no file to swap, no
download to intercept, and the hash recorded in the row is computed from those bytes. That is the
same reasoning the default policy bundle uses.

The moment the same bytes arrive as a file they are refused for having no signature. There is no
"trusted local file" exception, and `a_file_install_of_the_built_in_document_is_refused` is that
sentence as a test.

## The route

`GET /packs` lists every installed pack and what this build ships. `POST /packs` takes one action:

```json
{ "action": "install", "pack": "generic" }
{ "action": "approve", "id": "<row>" }
{ "action": "enable",  "id": "<row>" }
{ "action": "disable", "id": "<row>" }
{ "action": "remove",  "id": "<row>" }
```

The route is window only (loopback plus the per-launch secret, ADR 0069) — a pack is approved at the machine the hub runs on, the same rule
`/profile` follows (ADR 0069) — and it approves in the installation owner's name, because this surface has no
session. A pack **from a file** is not installed here: its key arrives on a command line, and taking
a key from a request body would make the window a trust decision.

A signature that does not verify, or an enable before approval, is answered `403 policy_denied`, not
`400 invalid_request`: the request was well formed and the answer is no.

## Not built, and said

- **The wizard's question** — see below.
- **No task resolves its type to a template.** `aerie_store::packs::task_template` returns the
  template and evidence rule a declared type names, across every enabled pack, and no board task,
  tool, or agent asks for it yet: the board has no task-type field.
- **No role template creates or changes a bot**, and no workspace file template writes a file. The
  packs sections are readable data; the surfaces that would use them are later slices.
- **No window surface.** The window has no pack panel; the route above is what a panel would call,
  and the store and route are what are tested.
- **No update action.** An update is a new version, which is a new install and a new approval.
- **No revocation list for signing keys.** A key is trusted per install, on the command line; there
  is no registry to retire one from.

## The wizard's question

§7.19: "The setup wizard asks 'What kind of work will you do most?' and defaults to Generic. The
answer only preselects a pack. Nothing is mandatory."

**Not built.** The first-run form is a `SetupForm` struct that `crates/desktop/tests/first_run.rs`
builds field by field, and adding a field breaks that test's literals at compile time. The question
is worth having — it is the one place a person could be shown a pack — but it was not worth changing
the wizard's tested contract to add a field whose value would, today, change nothing: no pack other
than Generic ships and no surface consumes a task's type. The surface is left out rather than risked.
When a second pack exists, the question belongs with it.

## The evidence

Store: nine tests in `crates/store/src/packs.rs`, including `a_pack_that_names_a_capability_a_risk_class_or_a_policy_is_refused_by_name`,
`a_pack_cannot_switch_on_its_own_preset_or_routine`, `installing_proposes_and_only_a_person_can_approve_and_enable`,
and `a_pack_from_a_file_with_no_signature_is_refused_at_the_row`.

Hub: nine tests in `crates/hub/src/packs.rs`, including
`a_signed_pack_installs_as_a_proposal_and_keeps_the_hash_it_was_verified_with`,
`a_signature_by_a_key_this_hub_does_not_hold_is_refused_in_a_sentence`,
`a_document_edited_after_signing_does_not_verify_and_is_refused`,
`a_pinned_hash_that_does_not_match_the_document_is_refused`,
`a_file_install_of_the_built_in_document_is_refused_because_it_is_unsigned`,
`the_built_in_generic_pack_is_the_one_this_build_ships_and_it_is_proposed_unsigned`, and
`the_route_lists_installs_approves_and_enables_in_three_answers`. The command line has
`the_pack_commands_parse_and_install_names_one_source`.
