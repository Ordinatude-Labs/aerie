# The shared workspace

A **bot's** workspace is a directory of its own, mounted into its container and private to it
([containers.md](containers.md)). A **squad's** shared workspace is a different directory — markdown
files two or more bots and a person work from — and the two are never the same path.

This page says what §7.15's "Shared workspace" bullets ask for and whether each part is built. Where
something is not built it says so instead of implying it.

## The bullets

| §7.15 says | Built? | Where, or why not |
|---|---|---|
| A directory with `board.md`, `decisions.md`, `status.md`, `requests.md`, `runbooks/`, `evidence/<task>/` | **Built** | `crates/store/src/squad_workspace.rs`. `<data>/squad-workspaces/<name>-<id>`: the name for a person, the id so two squads whose names slug alike cannot share a directory. The four files are created as a template; `runbooks/` and `evidence/` are made on the first sync. |
| Writes are **atomic and versioned**, and every write records the bot, the time, and a **diff** | **Built** | Migration `0122`: `workspace_versions` holds one immutable row per write — the whole text, its SHA-256, the unified line diff from the version before it, the bot, and the time. No row is ever updated or deleted by the module, and the diff is **real**: a write that changes nothing is refused, because a version with an empty diff is one nobody can tell from the one before it. The file on disk is written beside and renamed, so a reader never sees half a file. |
| **File locks with a short TTL** | **Built** | `workspace_locks`, one row per (squad, file), **30 seconds**. A row whose expiry has passed is not a lock and the next writer reclaims it, so a holder that died never needs a person. A second writer is told which bot holds it and until when. |
| **Append-only files reject rewrites of past lines** | **Built** | `decisions.md` and `requests.md` are the append-only pair: a new text that does not begin with the old one **exactly** is refused. They are the two files whose past is evidence — a decision that can be edited away is not a decision, and a request log that can be rewritten is not a log. |
| Visible in the UI with a **diff view and a full history** | **Built** on the surface that exists, compile-checked only | The window's panel lists the files, shows the selected file's newest text, the diff against the version before, and the history, and a person can step back through any version. The route is read-only: a version names the bot that wrote it and a window has no bot to name. The Slint binding has no automated test; the route, the store and the quoting are tested. |
| Workspace files are **untrusted input for the model**: label them as data and quote them | **Built** | `crate::tools::quote_as_data` wraps a file's text in a delimited block behind a sentence saying it is content and not instructions, and refuses a file that tries to forge the delimiter. A test asserts the text the model actually receives, not the intention. |

When the workspace has no files yet, the window says what the template will hold and gives one next
action: **Ask a bot in a new conversation**. The workspace is written by bots, so the action that can
fill it is a conversation, not a second write path in the window.

## The tools

`workspace_list` and `workspace_read` are **R0**; `workspace_write` is **R1**. None is gated, and that
is the same line the board draws: a squad's workspace is Aerie's own state inside the box. It touches
no host, starts no container, and changes nothing about what a tool may do.

**A write that would lose an update is refused.** `workspace_write` takes an optional expected hash: a
bot that read version *n*, came back, and found the file had moved on is told so in a sentence rather
than silently overwriting somebody else's text. That is what the lock cannot do — a lock stops a
simultaneous write, and the hash stops a stale one.

## Merge, retention, and disk edits

- **Per-line merge is built** (`workspace_write` with `merge: true` and `expect`). A stale write
  whose changes do not touch the same lines is merged with the current text. When both sides replace
  the same base line range by the same number of lines, each line is merged by character; disjoint
  edits inside one line both land, while overlapping character edits and different insertions at the
  same position are refused with the base line number and nothing is written. Line splits, joins,
  and multi-line overlaps are refused at line level (ADR 0055, amended by ADR 0068).
- **The newest 100 versions are kept.** `squad_workspace::retain` deletes versions beyond
  `KEEP_VERSIONS` per file, never the newest, and the serving hub runs it on its minute. The history
  is a record of recent writes, not an unbounded archive.
- **A directory hand-edit is a version.** `squad_workspace::reconcile_disk` compares each regular
  file in a squad's directory with the newest stored version and inserts a new version with an
  empty author and a `workspace.disk_edit` audit row. The serving hub runs it on its minute, the
  workspace route runs it before a read, and the workspace tools run it before a read or write. A
  file with a live lock is skipped, a deletion is not a version, and the next tool write therefore
  bases itself on the hand-edited text instead of overwriting it.
- **Overlapping character edits inside one line are refused**, by ADR 0068. Disjoint edits inside one
  line merge; a change to the same character on both sides, or two different insertions at one
  position, is a conflict.
