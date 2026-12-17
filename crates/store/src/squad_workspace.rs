//! The squad's shared workspace: markdown files two or more bots work from, every write a version.
//!
//! §7.15 gives a squad a workspace beside its board. It is **not** a bot's own workspace: a bot's
//! directory is `<data>/workspaces/<name>` ([`crate::bots::workspace_path`]), mounted into that
//! bot's container and private to it. A squad's is `<data>/squad-workspaces/<name>-<id>`, and the
//! two must never be the same path.
//!
//! # The rules are code here
//!
//!   * **A write is atomic and versioned.** [`write`] inserts one row: the file's whole text, its
//!     SHA-256, the unified line diff from the version before it, the bot, and the time. The row is
//!     the version; a caller cannot write a file without one. A row is never updated, and
//!     [`retain`] deletes only versions beyond [`KEEP_VERSIONS`] per file, never the newest.
//!   * **A short lock stops two writers.** [`acquire`] takes one row per (squad, file) with a
//!     [`LOCK_TTL`] expiry; [`release`] removes it, and [`write`] takes and releases one itself. A
//!     row whose expiry has passed is not a lock and the next writer reclaims it, so a holder that
//!     died never needs a person. A second writer is told which bot holds it, and until when.
//!   * **A write that would lose an update is refused.** [`write`] takes an optional expected hash;
//!     a caller that read version *n* and found the file had moved on is told so, in a sentence,
//!     instead of silently overwriting the newer text.
//!   * **Append-only files reject a rewrite of a past line.** [`APPEND_ONLY`] names them and
//!     [`check_append`] refuses a new text that does not begin with the old one exactly.
//!   * **A write that changes nothing is refused.** A version with an empty diff would be a version
//!     nobody can tell from the one before it.
//!
//! # Where a diff comes from
//!
//! [`line_diff`] is a hand-written line diff — no crate, no `git` binary. It trims the common prefix
//! and suffix, runs a Myers diff over the middle, and prints unified hunks with three lines of
//! context. Past [`DIFF_LINES`] changed lines the middle is printed as a whole-block replacement: a
//! correct diff that is not the smallest one, which is cheaper than a matrix nobody can afford.
//!
//! # The directory
//!
//! The table is the history and the directory is the current state. [`sync`] writes one file into
//! the squad's directory atomically — a temporary name beside it and a rename — and makes
//! `runbooks/` and `evidence/` so a squad has the shape §7.15 names. The hub calls it after a
//! successful write, because a filesystem error there is a warning and not a lost version: the row
//! is already committed, and the next write puts the directory right.

use std::path::{Path, PathBuf};

use aerie_core::hash::sha256_hex;
use aerie_core::{AerieError, Result, now_unix};
use sqlx::{AnyPool, Row as _};

/// `board.md`: the task board and owners, as markdown.
pub const BOARD_FILE: &str = "board.md";

/// `decisions.md`: dated human decisions with the exact wording. Append-only.
pub const DECISIONS_FILE: &str = "decisions.md";

/// `status.md`: current state and next actions.
pub const STATUS_FILE: &str = "status.md";

/// `requests.md`: the append-only log of external API calls.
pub const REQUESTS_FILE: &str = "requests.md";

/// The files a squad's workspace is expected to hold.
pub const TEMPLATE: [&str; 4] = [BOARD_FILE, DECISIONS_FILE, STATUS_FILE, REQUESTS_FILE];

/// The files that may only grow.
///
/// `decisions.md` holds the human's exact words; rewriting a past line changes what was decided, and
/// the point of the file is that it cannot. `requests.md` is the log of external calls; rewriting a
/// past line hides what was sent, which is the one record an external write has.
///
/// The board, the status, a runbook, and an evidence file are the workspace's **current** state:
/// they are meant to be corrected, so they are writable. A file whose path matches one of these two
/// exactly, at the top of the workspace, is append-only; `runbooks/decisions.md` is a runbook and
/// not the decision log.
pub const APPEND_ONLY: [&str; 2] = [DECISIONS_FILE, REQUESTS_FILE];

/// The longest a workspace file may be, in bytes. A store row holds the whole text.
pub const MAX_BYTES: usize = 512 * 1024;

/// How many versions of one file the workspace keeps.
///
/// A version is the record of a write, and a record that grows forever is a workspace that fills a
/// disk with history nobody reads. The newest [`KEEP_VERSIONS`] are kept, and the newest is always
/// one of them, so a file always has its current text and the version before it.
pub const KEEP_VERSIONS: i64 = 100;

/// How long a lock is good for, in seconds.
///
/// It is short on purpose: a lock is held for the length of one write, and a holder that is gone
/// must not block the workspace for longer than a person would wait for a save.
pub const LOCK_TTL: i64 = 30;

/// How many lines may change before the diff prints a block replacement rather than a Myers diff.
///
/// Myers' trace is quadratic in the number of edits; 2,000 lines is where the memory stops being
/// worth the smaller diff. A block replacement is correct, just not minimal.
pub const DIFF_LINES: usize = 2000;

/// The largest combined character count for one intra-line merge.
///
/// The character diff uses the same Myers trace as the line diff, so a line far beyond this is
/// refused as a conflict rather than allocating a large trace inside a line.
pub const INTRA_LINE_CHARS: usize = 4000;

/// One file in the workspace: its newest version, as the window lists it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    /// The path inside the squad's workspace.
    pub path: String,
    /// The newest version's number, one-based.
    pub version: i64,
    /// The newest version's hash.
    pub hash: String,
    /// The newest version's length, in characters as the store counts them.
    pub chars: i64,
    /// The bot that wrote it, or `None` for the empty template the hub made.
    pub author: Option<String>,
    /// The author's name, or empty.
    pub author_name: String,
    /// When this version was written, in Unix seconds.
    pub at: i64,
}

/// One version of one file, with the text and the diff it carries.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Version {
    /// The path inside the squad's workspace.
    pub path: String,
    /// One-based, and increasing per file.
    pub version: i64,
    /// The whole file at this version.
    pub content: String,
    /// The lowercase hex SHA-256 of `content`.
    pub hash: String,
    /// The unified line diff from the version before it.
    pub diff: String,
    /// The bot that wrote it, or `None` for the template the hub made.
    pub author: Option<String>,
    /// The author's name, or empty.
    pub author_name: String,
    /// When it was written, in Unix seconds.
    pub at: i64,
}

/// One lock on one file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Lock {
    /// The file.
    pub path: String,
    /// The bot holding it, as an identifier.
    pub holder: String,
    /// The holder's name, as a sentence needs it.
    pub holder_name: String,
    /// The token the holder presents to release it.
    pub token: String,
    /// When it stops being a lock, in Unix seconds.
    pub expires_at: i64,
}

/// Checks a path inside a squad's workspace.
///
/// It is [`crate::bots::validate_workspace`] and not a second rule: a bot workspace and a squad
/// workspace are named by the same kind of string, and two spellings of "inside" would let one of
/// them drift. What it adds is only that a path is required — a file, not the directory.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for an empty path or one the bot rule refuses.
pub fn validate_path(path: &str) -> Result<()> {
    if path.trim().is_empty() {
        return Err(AerieError::Invalid(
            "a workspace file needs a path, for example `status.md`".to_owned(),
        ));
    }
    crate::bots::validate_workspace(path)
}

/// Returns the directory name of one squad's workspace.
///
/// The name is the squad's slug plus its whole identifier. The identifier is a UUID, so two squads
/// that chose the same name — which the cap allows, since names are unique per person — cannot
/// share a directory by accident. [`crate::bots::slug`] is reused for the readable half, and it
/// cannot produce `.` or `..`, so the result is one name and not a path.
#[must_use]
pub fn directory_name(squad_name: &str, squad_id: &str) -> String {
    format!("{}-{squad_id}", crate::bots::slug(squad_name))
}

/// Returns the directory of one squad's workspace below the installation's data directory.
///
/// It is beside `workspaces/` and never inside it: a bot's own directory is that bot's box, and a
/// squad directory under it would be a directory one bot's container could reach by a path its
/// workspace already contains.
#[must_use]
pub fn directory(root: &Path, squad_name: &str, squad_id: &str) -> PathBuf {
    root.join("squad-workspaces")
        .join(directory_name(squad_name, squad_id))
}

/// Returns one squad's workspace directory below the installation's data directory.
///
/// It is the same answer as [`directory`], read from the squad row rather than from arguments, so a
/// caller cannot name a directory a squad does not have.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the squad does not exist, and [`AerieError::Storage`] when
/// the row cannot be read.
pub async fn directory_of(pool: &AnyPool, root: &Path, squad: &str) -> Result<PathBuf> {
    let (id, name) = squad_row(pool, squad).await?;
    Ok(directory(root, &name, &id))
}

/// Reads a squad's name and identifier, or says the squad is gone.
async fn squad_row(pool: &AnyPool, squad: &str) -> Result<(String, String)> {
    let row = sqlx::query("SELECT id, name FROM squads WHERE id = $1")
        .bind(squad.trim())
        .fetch_optional(pool)
        .await?
        .ok_or_else(|| {
            AerieError::NotFound(format!("there is no squad with identifier {squad:?}"))
        })?;
    Ok((row.get::<String, _>("id"), row.get::<String, _>("name")))
}

/// Returns the newest version of every file, in path order.
///
/// A file with no version yet is not listed; [`TEMPLATE`] names the files a workspace is expected
/// to hold so the window can show the missing ones.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the squad does not exist, and [`AerieError::Storage`] when
/// the rows cannot be read.
pub async fn list(pool: &AnyPool, squad: &str) -> Result<Vec<Entry>> {
    let (squad_id, _name) = squad_row(pool, squad).await?;
    let rows = sqlx::query(
        "SELECT v.path, v.version, v.hash, LENGTH(v.content) AS chars, v.author, \
                COALESCE(b.name, '') AS author_name, v.at \
         FROM workspace_versions v LEFT JOIN bots b ON b.id = v.author \
         WHERE v.squad_id = $1 \
           AND v.version = (SELECT MAX(w.version) FROM workspace_versions w \
                            WHERE w.squad_id = v.squad_id AND w.path = v.path) \
         ORDER BY v.path",
    )
    .bind(&squad_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| Entry {
            path: row.get::<String, _>("path"),
            version: row.get::<i64, _>("version"),
            hash: row.get::<String, _>("hash"),
            chars: row.get::<i64, _>("chars"),
            author: row.get::<Option<String>, _>("author"),
            author_name: row.get::<String, _>("author_name"),
            at: row.get::<i64, _>("at"),
        })
        .collect())
}

/// Reads the newest text of one file.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the file has no version, and [`AerieError::Storage`] when
/// the row cannot be read.
pub async fn read(pool: &AnyPool, squad: &str, path: &str) -> Result<String> {
    validate_path(path)?;
    let (squad_id, _name) = squad_row(pool, squad).await?;
    sqlx::query_scalar(
        "SELECT content FROM workspace_versions WHERE squad_id = $1 AND path = $2 \
         ORDER BY version DESC LIMIT 1",
    )
    .bind(&squad_id)
    .bind(path.trim())
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| {
        AerieError::NotFound(format!(
            "{:?} has not been written in this squad's workspace yet",
            path.trim()
        ))
    })
}

/// Reads one version of one file, with its diff.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a path the rule refuses, [`AerieError::NotFound`] when that
/// version does not exist, and [`AerieError::Storage`] when the row cannot be read.
pub async fn version(pool: &AnyPool, squad: &str, path: &str, version: i64) -> Result<Version> {
    validate_path(path)?;
    let (squad_id, _name) = squad_row(pool, squad).await?;
    let row = sqlx::query(
        "SELECT v.path, v.version, v.content, v.hash, v.diff, v.author, \
                COALESCE(b.name, '') AS author_name, v.at \
         FROM workspace_versions v LEFT JOIN bots b ON b.id = v.author \
         WHERE v.squad_id = $1 AND v.path = $2 AND v.version = $3",
    )
    .bind(&squad_id)
    .bind(path.trim())
    .bind(version)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| {
        AerieError::NotFound(format!(
            "{:?} has no version {version} in this squad's workspace",
            path.trim()
        ))
    })?;
    Ok(from_row(&row))
}

/// Reads a file's versions, newest first, up to `limit`.
///
/// The limit is a caller's choice because a history can be long and the window draws a list: the
/// store does not pretend a short answer is the whole history, and [`version`] reads any one of
/// them by number.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a path the rule refuses or a limit below one, and
/// [`AerieError::Storage`] when the rows cannot be read.
pub async fn history(pool: &AnyPool, squad: &str, path: &str, limit: i64) -> Result<Vec<Version>> {
    validate_path(path)?;
    if limit < 1 {
        return Err(AerieError::Invalid(
            "a history needs a limit of at least one version".to_owned(),
        ));
    }
    let (squad_id, _name) = squad_row(pool, squad).await?;
    let rows = sqlx::query(
        "SELECT v.path, v.version, v.content, v.hash, v.diff, v.author, \
                COALESCE(b.name, '') AS author_name, v.at \
         FROM workspace_versions v LEFT JOIN bots b ON b.id = v.author \
         WHERE v.squad_id = $1 AND v.path = $2 ORDER BY v.version DESC LIMIT $3",
    )
    .bind(&squad_id)
    .bind(path.trim())
    .bind(limit)
    .fetch_all(pool)
    .await?;
    Ok(rows.iter().map(from_row).collect())
}

/// Deletes versions beyond [`KEEP_VERSIONS`] per file and returns how many went.
///
/// The newest version is never deleted, so the file's current text and the version before it always
/// survive. A version row is otherwise never updated; this is the one write in this module that
/// removes history, and it exists because a record that grows forever is a disk that fills with
/// history nobody reads.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the files, their newest version, or the delete cannot be
/// read or written.
pub async fn retain(pool: &AnyPool) -> Result<u64> {
    let files = sqlx::query("SELECT DISTINCT squad_id, path FROM workspace_versions")
        .fetch_all(pool)
        .await?;
    let mut gone = 0;
    for row in files {
        let squad: String = row.get("squad_id");
        let path: String = row.get("path");
        let newest: Option<i64> = sqlx::query_scalar(
            "SELECT MAX(version) FROM workspace_versions WHERE squad_id = $1 AND path = $2",
        )
        .bind(&squad)
        .bind(&path)
        .fetch_one(pool)
        .await?;
        let Some(newest) = newest else {
            continue;
        };
        let cutoff = newest.saturating_sub(KEEP_VERSIONS);
        if cutoff <= 0 {
            continue;
        }
        gone += sqlx::query(
            "DELETE FROM workspace_versions WHERE squad_id = $1 AND path = $2 AND version <= $3",
        )
        .bind(&squad)
        .bind(&path)
        .bind(cutoff)
        .execute(pool)
        .await?
        .rows_affected();
    }
    Ok(gone)
}

/// One hunk of a variant against its base: replace `base[start..end]` with `lines`.
struct Hunk {
    start: usize,
    end: usize,
    lines: Vec<String>,
}

/// Merges a stale write with the current text, line by line, then inside a shared line, or names
/// the lines that conflict.
///
/// `base` is the version the caller read, `ours` is the text it wants to write, and `theirs` is what
/// another bot wrote after it. A hunk changes one side only applies. A hunk both sides changed is one
/// change when the resulting lines are identical, and a conflict when they are not. When both sides
/// replace the same base line range by the same number of lines, each line is merged at character
/// level with [`merge_line`]. An insertion inside another side's replaced range is a conflict; an
/// insertion at its boundary is not.
///
/// The return is the merged text, or one-based line numbers in `base` where the two versions
/// disagree. A caller that gets a conflict writes nothing: a guessed merge is a silent loss.
///
/// # Errors
///
/// This is a pure function and has none; the `Result` carries the conflict list.
pub fn merge_text(base: &str, ours: &str, theirs: &str) -> std::result::Result<String, Vec<usize>> {
    if ours == theirs || theirs == base {
        return Ok(ours.to_owned());
    }
    if ours == base {
        return Ok(theirs.to_owned());
    }
    let base_lines = split(base);
    let ours_lines = split(ours);
    let theirs_lines = split(theirs);
    let accepted = merged_hunks(&base_lines, &ours_lines, &theirs_lines)?;
    splice(&base_lines, &accepted)
}

/// Combines the hunks both sides made, or names the lines they disagree on.
fn merged_hunks(
    base_lines: &[&str],
    ours_lines: &[&str],
    theirs_lines: &[&str],
) -> std::result::Result<Vec<Hunk>, Vec<usize>> {
    let mut conflicts = Vec::new();
    let mut accepted: Vec<Hunk> = hunks(base_lines, ours_lines);
    for hunk in hunks(base_lines, theirs_lines) {
        let (duplicate, clash) = clashes(&accepted, &hunk);
        if duplicate {
            continue;
        }
        if clash.is_empty() {
            accepted.push(hunk);
            continue;
        }
        if let Some(index) = inline_candidate(&accepted, &hunk)
            && let Some(merged) = merge_inline_hunk(&accepted[index], &hunk, base_lines)
        {
            accepted[index] = merged;
            continue;
        }
        for line in clash {
            if !conflicts.contains(&line) {
                conflicts.push(line);
            }
        }
    }
    if !conflicts.is_empty() {
        conflicts.sort_unstable();
        return Err(conflicts);
    }
    accepted.sort_by_key(|hunk| (hunk.start, hunk.end));
    Ok(accepted)
}

/// The one accepted hunk a hunk clashes with, when both replace the same non-empty range by the
/// same number of lines and are candidates for a character-level merge.
fn inline_candidate(accepted: &[Hunk], hunk: &Hunk) -> Option<usize> {
    let overlapping: Vec<usize> = accepted
        .iter()
        .enumerate()
        .filter(|(_, other)| overlaps(other, hunk))
        .map(|(index, _)| index)
        .collect();
    (overlapping.len() == 1).then_some(overlapping[0])
}

/// Merges two hunks that replace the same base lines line by line at character level.
fn merge_inline_hunk(accepted: &Hunk, hunk: &Hunk, base_lines: &[&str]) -> Option<Hunk> {
    if accepted.start != hunk.start || accepted.end != hunk.end || accepted.start == accepted.end {
        return None;
    }
    let count = accepted.end - accepted.start;
    if accepted.lines.len() != count || hunk.lines.len() != count {
        return None;
    }
    let mut lines = Vec::with_capacity(count);
    for index in 0..count {
        lines.push(merge_line(
            base_lines[accepted.start + index],
            &accepted.lines[index],
            &hunk.lines[index],
        )?);
    }
    Some(Hunk {
        start: accepted.start,
        end: accepted.end,
        lines,
    })
}

/// Merges disjoint edits inside one line, or returns `None` when the edits overlap.
///
/// The same three-way rule the line merge applies, applied to Unicode scalar values. A side that
/// did not change the line adopts the other side; two edits that overlap, including two different
/// insertions at one position, are a conflict and write nothing.
#[must_use]
pub fn merge_line(base: &str, ours: &str, theirs: &str) -> Option<String> {
    if ours == theirs || theirs == base {
        return Some(ours.to_owned());
    }
    if ours == base {
        return Some(theirs.to_owned());
    }
    let base_chars: Vec<char> = base.chars().collect();
    let ours_chars: Vec<char> = ours.chars().collect();
    let theirs_chars: Vec<char> = theirs.chars().collect();
    if base_chars.len() + ours_chars.len() > INTRA_LINE_CHARS
        || base_chars.len() + theirs_chars.len() > INTRA_LINE_CHARS
    {
        return None;
    }
    let mut accepted = char_hunks(&base_chars, &ours_chars);
    for hunk in char_hunks(&base_chars, &theirs_chars) {
        let duplicate = accepted.iter().any(|other| {
            other.start == hunk.start && other.end == hunk.end && other.chars == hunk.chars
        });
        if duplicate {
            continue;
        }
        if accepted
            .iter()
            .any(|other| ranges_overlap(other.start, other.end, hunk.start, hunk.end))
        {
            return None;
        }
        accepted.push(hunk);
    }
    accepted.sort_by_key(|hunk| (hunk.start, hunk.end));
    let mut out = String::new();
    let mut cursor = 0usize;
    for hunk in accepted {
        out.extend(&base_chars[cursor..hunk.start]);
        out.extend(&hunk.chars);
        cursor = hunk.end;
    }
    out.extend(&base_chars[cursor..]);
    Some(out)
}

/// One changed character range over the base line.
struct CharHunk {
    start: usize,
    end: usize,
    chars: Vec<char>,
}

/// Groups the non-equal operations of a character diff into hunks over the base's char indices.
fn char_hunks(base: &[char], variant: &[char]) -> Vec<CharHunk> {
    let base_tokens: Vec<String> = base.iter().map(char::to_string).collect();
    let variant_tokens: Vec<String> = variant.iter().map(char::to_string).collect();
    let base_refs: Vec<&str> = base_tokens.iter().map(String::as_str).collect();
    let variant_refs: Vec<&str> = variant_tokens.iter().map(String::as_str).collect();
    let ops = myers(&base_refs, &variant_refs, 0);
    let mut hunks = Vec::new();
    let mut base_pos = 0usize;
    let mut index = 0usize;
    while index < ops.len() {
        if matches!(ops[index], Op::Equal(_)) {
            base_pos += 1;
            index += 1;
            continue;
        }
        let start = base_pos;
        let mut deleted = 0usize;
        let mut chars = Vec::new();
        while index < ops.len() && !matches!(ops[index], Op::Equal(_)) {
            match ops[index] {
                Op::Delete(_) => {
                    deleted += 1;
                    base_pos += 1;
                }
                Op::Insert(new) => chars.push(variant[new]),
                Op::Equal(_) => unreachable!("the loop stops at an equal character"),
            }
            index += 1;
        }
        hunks.push(CharHunk {
            start,
            end: start + deleted,
            chars,
        });
    }
    hunks
}

/// Whether one hunk repeats an accepted change, and the one-based lines it conflicts on.
fn clashes(accepted: &[Hunk], hunk: &Hunk) -> (bool, Vec<usize>) {
    let mut duplicate = false;
    let mut conflicts = Vec::new();
    for other in accepted {
        if !overlaps(other, hunk) {
            continue;
        }
        if other.start == hunk.start && other.end == hunk.end && other.lines == hunk.lines {
            duplicate = true;
            break;
        }
        let line = other.start.max(hunk.start) + 1;
        if !conflicts.contains(&line) {
            conflicts.push(line);
        }
    }
    (duplicate, conflicts)
}

/// Writes the base around the accepted hunks, or names a hunk that would overwrite another.
fn splice(base_lines: &[&str], accepted: &[Hunk]) -> std::result::Result<String, Vec<usize>> {
    let mut out = String::new();
    let mut cursor = 0usize;
    for hunk in accepted {
        if hunk.start < cursor {
            // A hunk that starts before the last one ended was not detected as a conflict above;
            // refusing is safer than losing a line.
            return Err(vec![hunk.start + 1]);
        }
        for line in &base_lines[cursor..hunk.start] {
            out.push_str(line);
        }
        for line in &hunk.lines {
            out.push_str(line);
        }
        cursor = hunk.end;
    }
    for line in &base_lines[cursor..] {
        out.push_str(line);
    }
    Ok(out)
}

/// Groups the non-equal operations of a diff into hunks over the base's line indices.
fn hunks(base: &[&str], variant: &[&str]) -> Vec<Hunk> {
    let ops = myers(base, variant, 0);
    let mut hunks = Vec::new();
    let mut base_pos = 0usize;
    let mut index = 0usize;
    while index < ops.len() {
        if matches!(ops[index], Op::Equal(_)) {
            base_pos += 1;
            index += 1;
            continue;
        }
        let start = base_pos;
        let mut deleted = 0usize;
        let mut lines = Vec::new();
        while index < ops.len() && !matches!(ops[index], Op::Equal(_)) {
            match ops[index] {
                Op::Delete(_) => {
                    deleted += 1;
                    base_pos += 1;
                }
                Op::Insert(new) => lines.push(variant[new].to_owned()),
                Op::Equal(_) => unreachable!("the loop stops at an equal line"),
            }
            index += 1;
        }
        hunks.push(Hunk {
            start,
            end: start + deleted,
            lines,
        });
    }
    hunks
}

/// Whether two hunks change the same part of the base.
fn overlaps(a: &Hunk, b: &Hunk) -> bool {
    ranges_overlap(a.start, a.end, b.start, b.end)
}

/// Whether two half-open base ranges touch the same changed region.
fn ranges_overlap(a_start: usize, a_end: usize, b_start: usize, b_end: usize) -> bool {
    match (a_start == a_end, b_start == b_end) {
        (true, true) => a_start == b_start,
        (true, false) => b_start < a_start && a_start < b_end,
        (false, true) => a_start < b_start && b_start < a_end,
        (false, false) => a_start < b_end && b_start < a_end,
    }
}

/// Writes a stale change by merging it with the current text, or refuses with the conflicting lines.
///
/// This is [`write`] with `expect` naming an older version: the caller has read version *n*, another
/// bot has written *n+1*, and the two texts change different lines. The base is read by its hash, the
/// merge is [`merge_text`], and the result is written through [`write`] under the **current** hash, so
/// a third writer still refuses the write rather than being overwritten.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] when `expect` names no version of the file, or when the two
/// changes conflict, naming the base lines; and the errors [`write`] returns.
pub async fn write_merged(
    pool: &AnyPool,
    squad: &str,
    path: &str,
    content: &str,
    by: &str,
    expect: &str,
) -> Result<Version> {
    validate_path(path)?;
    let path = path.trim();
    let (squad_id, _name) = squad_row(pool, squad).await?;
    let current = newest(pool, &squad_id, path).await?;
    let Some((_, current_text)) = current.as_ref() else {
        return write(pool, squad, path, content, by, None).await;
    };
    let current_hash = sha256_hex(current_text.as_bytes());
    if current_hash == expect.trim() {
        return write(pool, squad, path, content, by, Some(&current_hash)).await;
    }
    let base: Option<String> = sqlx::query_scalar(
        "SELECT content FROM workspace_versions WHERE squad_id = $1 AND path = $2 AND hash = $3 \
         ORDER BY version DESC LIMIT 1",
    )
    .bind(&squad_id)
    .bind(path)
    .bind(expect.trim())
    .fetch_optional(pool)
    .await?;
    let Some(base) = base else {
        return Err(AerieError::PolicyDenied(format!(
            "{path:?} has moved on and the hash you read is not a version of it; read it again. \
             Nothing was written."
        )));
    };
    let merged = match merge_text(&base, content, current_text) {
        Ok(merged) => merged,
        Err(lines) => {
            let lines = lines
                .iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            return Err(AerieError::PolicyDenied(format!(
                "{path:?} has changes on both sides at line{} {lines}; nothing was written. Read \
                 the current version and decide which text to keep.",
                if lines.contains(',') { "s" } else { "" }
            )));
        }
    };
    write(pool, squad, path, &merged, by, Some(&current_hash)).await
}

/// Builds a [`Version`] from one joined row.
fn from_row(row: &sqlx::any::AnyRow) -> Version {
    Version {
        path: row.get::<String, _>("path"),
        version: row.get::<i64, _>("version"),
        content: row.get::<String, _>("content"),
        hash: row.get::<String, _>("hash"),
        diff: row.get::<String, _>("diff"),
        author: row.get::<Option<String>, _>("author"),
        author_name: row.get::<String, _>("author_name"),
        at: row.get::<i64, _>("at"),
    }
}

/// Returns the newest version number and text of one file, if it has any.
async fn newest(pool: &AnyPool, squad: &str, path: &str) -> Result<Option<(i64, String)>> {
    let row = sqlx::query(
        "SELECT version, content FROM workspace_versions WHERE squad_id = $1 AND path = $2 \
         ORDER BY version DESC LIMIT 1",
    )
    .bind(squad)
    .bind(path)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|row| {
        (
            row.get::<i64, _>("version"),
            row.get::<String, _>("content"),
        )
    }))
}

/// Refuses a new text that rewrites a past line of an append-only file.
///
/// The rule is exact prefix, byte for byte: an append is the old text with something after it. A
/// caller that says "the same file, tidied" is refused by name, because the tidying is the thing the
/// rule exists to prevent.
///
/// # Errors
///
/// Returns [`AerieError::PolicyDenied`] naming the file and the rule when `new` does not begin with
/// `old`.
pub fn check_append(path: &str, old: &str, new: &str) -> Result<()> {
    if !is_append_only(path) || new.starts_with(old) {
        return Ok(());
    }
    Err(AerieError::PolicyDenied(format!(
        "{path:?} is append-only: a write may add lines after the ones already there, and may not \
         change or remove an earlier line. Nothing was written."
    )))
}

/// Returns true when a path is one of [`APPEND_ONLY`].
#[must_use]
pub fn is_append_only(path: &str) -> bool {
    APPEND_ONLY.contains(&path.trim())
}

/// Writes one version of one file, as one bot.
///
/// `expect` is the hash the caller read before it decided what to write. When it is given and the
/// newest version's hash is different, the write is refused in a sentence naming the bot that got
/// there first: that is a lost update caught before it happens, not after.
///
/// A squad's workspace is shared by its members, so the writer must be in the squad. The write
/// records the bot's identifier — a rename must not orphan a version — and the bot's name is joined
/// when a caller reads it.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a path, a text, or a squad the rules refuse;
/// [`AerieError::PolicyDenied`] when the bot is not in the squad, when the file is append-only and
/// the write rewrites it, or when `expect` does not match; [`AerieError::Busy`] when another bot
/// holds the file's lock; and [`AerieError::Storage`] when the row cannot be written.
pub async fn write(
    pool: &AnyPool,
    squad: &str,
    path: &str,
    content: &str,
    by: &str,
    expect: Option<&str>,
) -> Result<Version> {
    validate_path(path)?;
    let path = path.trim();
    if content.len() > MAX_BYTES {
        return Err(AerieError::Invalid(format!(
            "a workspace file is at most {MAX_BYTES} bytes; this write is {}",
            content.len()
        )));
    }
    let (squad_id, _name) = squad_row(pool, squad).await?;
    let bot = crate::bots::resolve(pool, by).await?;
    if !crate::membership::is_member(pool, &squad_id, &bot.id).await? {
        return Err(AerieError::PolicyDenied(format!(
            "{} is not in this squad, so it cannot write the squad's workspace; a squad's files \
             are shared by its members",
            bot.name
        )));
    }
    let current = newest(pool, &squad_id, path).await?;
    let old = current
        .as_ref()
        .map(|(_, content)| content.as_str())
        .unwrap_or_default();
    if let (Some(expected), Some((_, _))) = (expect, current.as_ref()) {
        let now_hash = sha256_hex(old.as_bytes());
        if expected.trim() != now_hash {
            let writer: String = sqlx::query_scalar(
                "SELECT COALESCE(b.name, 'someone else') FROM workspace_versions v \
                 LEFT JOIN bots b ON b.id = v.author \
                 WHERE v.squad_id = $1 AND v.path = $2 ORDER BY v.version DESC LIMIT 1",
            )
            .bind(&squad_id)
            .bind(path)
            .fetch_one(pool)
            .await?;
            return Err(AerieError::PolicyDenied(format!(
                "{path:?} has moved on: you read version {} and {writer} wrote a newer one. Read \
                 it again. Nothing was written.",
                current.as_ref().map_or(0, |(version, _)| *version)
            )));
        }
    }
    check_append(path, old, content)?;
    if old == content && current.is_some() {
        return Err(AerieError::Invalid(format!(
            "{path:?} already holds exactly this text; nothing was written"
        )));
    }
    let number = current.as_ref().map_or(1, |(version, _)| version + 1);
    let hash = sha256_hex(content.as_bytes());
    let diff = line_diff(old, content);
    let lock = acquire(pool, &squad_id, path, &bot.id).await?;
    let written = insert_version(
        pool,
        &squad_id,
        path,
        number,
        content,
        &hash,
        &diff,
        Some(&bot.id),
    )
    .await;
    // The lock is released on the way out whether the write landed or not: a failed write must not
    // hold the file for the TTL, and a holder that dies leaves the row to expire instead.
    let _ = release(pool, &squad_id, path, &lock.token).await;
    written?;
    version(pool, &squad_id, path, number).await
}

/// Inserts one version row.
#[allow(clippy::too_many_arguments)]
async fn insert_version(
    pool: &AnyPool,
    squad: &str,
    path: &str,
    version: i64,
    content: &str,
    hash: &str,
    diff: &str,
    author: Option<&str>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO workspace_versions \
         (id, squad_id, path, version, content, hash, diff, author, at) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(uuid::Uuid::new_v4().to_string())
    .bind(squad)
    .bind(path)
    .bind(version)
    .bind(content)
    .bind(hash)
    .bind(diff)
    .bind(author)
    .bind(now_unix())
    .execute(pool)
    .await?;
    Ok(())
}

/// Takes the lock on one file for one bot, or says who has it.
///
/// A row whose expiry has passed is reclaimed and the caller gets the lock; that is the whole of the
/// recovery for a holder that died, and it needs no person and no tool.
///
/// # Errors
///
/// Returns [`AerieError::Busy`] naming the holder and the seconds it has left, and
/// [`AerieError::Storage`] when the row cannot be read or written.
pub async fn acquire(pool: &AnyPool, squad: &str, path: &str, holder: &str) -> Result<Lock> {
    validate_path(path)?;
    let (squad_id, _name) = squad_row(pool, squad).await?;
    let bot = crate::bots::resolve(pool, holder).await?;
    let now = now_unix();
    if let Some(lock) = holder_of(pool, &squad_id, path).await? {
        if lock.expires_at > now {
            return Err(AerieError::Busy(format!(
                "{:?} is being written by {}; the lock has {} seconds left. Nothing was written.",
                path.trim(),
                lock.holder_name,
                lock.expires_at - now
            )));
        }
        // Expired: the holder is gone, and the row is not a lock any more.
        sqlx::query("DELETE FROM workspace_locks WHERE squad_id = $1 AND path = $2")
            .bind(&squad_id)
            .bind(path.trim())
            .execute(pool)
            .await?;
    }
    let token = uuid::Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO workspace_locks (squad_id, path, holder, token, acquired_at, expires_at) \
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(&squad_id)
    .bind(path.trim())
    .bind(&bot.id)
    .bind(&token)
    .bind(now)
    .bind(now + LOCK_TTL)
    .execute(pool)
    .await?;
    Ok(Lock {
        path: path.trim().to_owned(),
        holder: bot.id,
        holder_name: bot.name,
        token,
        expires_at: now + LOCK_TTL,
    })
}

/// Releases one file's lock, if the token is the one that took it.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be deleted.
pub async fn release(pool: &AnyPool, squad: &str, path: &str, token: &str) -> Result<()> {
    let (squad_id, _name) = squad_row(pool, squad).await?;
    sqlx::query("DELETE FROM workspace_locks WHERE squad_id = $1 AND path = $2 AND token = $3")
        .bind(&squad_id)
        .bind(path.trim())
        .bind(token)
        .execute(pool)
        .await?;
    Ok(())
}

/// Returns the lock on one file, even one whose expiry has passed.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the row cannot be read.
pub async fn holder(pool: &AnyPool, squad: &str, path: &str) -> Result<Option<Lock>> {
    validate_path(path)?;
    let (squad_id, _name) = squad_row(pool, squad).await?;
    holder_of(pool, &squad_id, path).await
}

/// The lock row, by squad identifier.
async fn holder_of(pool: &AnyPool, squad: &str, path: &str) -> Result<Option<Lock>> {
    let row = sqlx::query(
        "SELECT l.path, l.holder, COALESCE(b.name, '') AS holder_name, l.token, l.expires_at \
         FROM workspace_locks l LEFT JOIN bots b ON b.id = l.holder \
         WHERE l.squad_id = $1 AND l.path = $2",
    )
    .bind(squad)
    .bind(path.trim())
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|row| Lock {
        path: row.get::<String, _>("path"),
        holder: row.get::<String, _>("holder"),
        holder_name: row.get::<String, _>("holder_name"),
        token: row.get::<String, _>("token"),
        expires_at: row.get::<i64, _>("expires_at"),
    }))
}

/// Makes a squad's workspace directory, and writes one file into it atomically.
///
/// The directory gets `runbooks/` and `evidence/` as §7.15 names them; `evidence/<task>/` is made
/// when a task's evidence is written there, because a directory per task is a directory per task.
/// The file is written to a temporary name in the same directory and renamed over the old one, so a
/// reader either sees the old file or the new one and never half of each.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a path the rule refuses, and [`AerieError::Storage`] when the
/// directory or the file cannot be written.
pub fn sync(
    root: &Path,
    squad_name: &str,
    squad_id: &str,
    path: &str,
    content: &str,
) -> Result<()> {
    validate_path(path)?;
    let base = directory(root, squad_name, squad_id);
    for directory in ["", "runbooks", "evidence"] {
        let made = if directory.is_empty() {
            base.clone()
        } else {
            base.join(directory)
        };
        std::fs::create_dir_all(&made)
            .map_err(|error| AerieError::Storage(format!("make {}: {error}", made.display())))?;
    }
    let target = base.join(path.trim());
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| AerieError::Storage(format!("make {}: {error}", parent.display())))?;
    }
    let temporary = target.with_extension(format!("tmp-{}", uuid::Uuid::new_v4()));
    std::fs::write(&temporary, content)
        .map_err(|error| AerieError::Storage(format!("write {}: {error}", temporary.display())))?;
    std::fs::rename(&temporary, &target).map_err(|error| {
        let _ = std::fs::remove_file(&temporary);
        AerieError::Storage(format!("rename onto {}: {error}", target.display()))
    })?;
    Ok(())
}

/// Writes one file into one squad's workspace directory, resolving the directory from its row.
///
/// It is [`sync`] with the squad named by identifier, which is what a caller has after a write.
///
/// # Errors
///
/// Returns [`AerieError::NotFound`] when the squad does not exist, [`AerieError::Invalid`] for a
/// path the rule refuses, and [`AerieError::Storage`] when the directory or the file cannot be
/// written.
pub async fn sync_squad(
    pool: &AnyPool,
    root: &Path,
    squad: &str,
    path: &str,
    content: &str,
) -> Result<()> {
    let (id, name) = squad_row(pool, squad).await?;
    sync(root, &name, &id, path, content)
}

/// Records files a person changed on disk as versions, and returns how many went in.
///
/// The table is the history and the directory is the current state, and a hand edit to the
/// directory used to be invisible: the next bot write took the previous *stored* text as the base
/// and overwrote the hand edit. This compares every regular file in each squad's directory with
/// the newest version, and inserts a version whose `author` is `NULL` — the same absence a hub
/// template uses — with an audit row `workspace.disk_edit`. A file with a live lock is skipped so
/// the reconciler never races a write in progress. Deletions are not versions; a deleted file
/// stays in the history and is not recreated.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when a squad or its newest version cannot be read or a version
/// cannot be written.
pub async fn reconcile_disk(pool: &AnyPool, root: &Path) -> Result<u64> {
    let mut changed = 0u64;
    for squad in crate::squads::every(pool).await? {
        changed += reconcile_squad(pool, root, &squad.name, &squad.id).await?;
    }
    Ok(changed)
}

/// Records changed files for one squad and returns how many versions were inserted.
async fn reconcile_squad(pool: &AnyPool, root: &Path, name: &str, squad_id: &str) -> Result<u64> {
    let base = directory(root, name, squad_id);
    if !base.is_dir() {
        return Ok(0);
    }
    let mut files = Vec::new();
    collect_disk_files(&base, &base, &mut files);
    files.sort();
    let mut changed = 0u64;
    for rel in files {
        if is_ignored_disk_path(&rel) {
            continue;
        }
        if reconcile_disk_file(pool, squad_id, &base, &rel).await? {
            changed += 1;
        }
    }
    Ok(changed)
}

/// True for temp files left by an atomic write and dotfiles an editor keeps beside the workspace.
fn is_ignored_disk_path(rel: &str) -> bool {
    rel.split('/')
        .any(|part| part.contains(".tmp-") || part.starts_with('.'))
}

/// Records one changed file as a version, or leaves it alone when it is unchanged or locked.
async fn reconcile_disk_file(
    pool: &AnyPool,
    squad_id: &str,
    base: &Path,
    rel: &str,
) -> Result<bool> {
    let Some(content) = read_disk_file(base, rel) else {
        return Ok(false);
    };
    let Some((old, number)) = next_disk_version(pool, squad_id, rel, &content).await? else {
        return Ok(false);
    };
    if has_live_lock(pool, squad_id, rel).await? {
        return Ok(false);
    }
    let hash = sha256_hex(content.as_bytes());
    let diff = line_diff(&old, &content);
    insert_version(pool, squad_id, rel, number, &content, &hash, &diff, None).await?;
    let _ = crate::append_audit(
        pool,
        None,
        None,
        "workspace.disk_edit",
        &serde_json::json!({
            "squad": squad_id,
            "path": rel,
            "version": number,
            "hash": hash,
        }),
    )
    .await;
    Ok(true)
}

/// Reads a disk file when it is text within the workspace size cap.
fn read_disk_file(base: &Path, rel: &str) -> Option<String> {
    let content = std::fs::read_to_string(base.join(rel)).ok()?;
    (content.len() <= MAX_BYTES).then_some(content)
}

/// Reads what the new disk text should build on, or `None` when it adds nothing.
async fn next_disk_version(
    pool: &AnyPool,
    squad_id: &str,
    rel: &str,
    content: &str,
) -> Result<Option<(String, i64)>> {
    let newest_row = newest(pool, squad_id, rel).await?;
    let (old, number) = match &newest_row {
        Some((version, old)) => (old.clone(), version + 1),
        None => (String::new(), 1),
    };
    if old == content || (newest_row.is_none() && content.is_empty()) {
        return Ok(None);
    }
    Ok(Some((old, number)))
}

/// True while a bot holds an unexpired lock on a file.
async fn has_live_lock(pool: &AnyPool, squad_id: &str, rel: &str) -> Result<bool> {
    Ok(holder_of(pool, squad_id, rel)
        .await?
        .is_some_and(|lock| lock.expires_at > now_unix()))
}

/// Collects regular files under a squad's workspace as validated forward-slash relative paths.
fn collect_disk_files(base: &Path, directory: &Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_disk_files(base, &path, out);
            continue;
        }
        let Ok(relative) = path.strip_prefix(base) else {
            continue;
        };
        let rel = relative.to_string_lossy().replace('\\', "/");
        if validate_path(&rel).is_ok() {
            out.push(rel);
        }
    }
}

/// One line of a diff, or a hunk header.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Op {
    /// The line is in both texts.
    Equal(usize),
    /// The line is only in the old text.
    Delete(usize),
    /// The line is only in the new text.
    Insert(usize),
}

/// Returns the unified line diff between two texts.
///
/// An empty answer means the texts are equal. A line keeps its terminator, so a text whose last line
/// has no newline is different from the same text with one, and the diff says so. A line that has no
/// terminator is followed by `\ No newline at end of file`, as a unified diff prints it.
#[must_use]
pub fn line_diff(old: &str, new: &str) -> String {
    let old_lines = split(old);
    let new_lines = split(new);
    // The common prefix and suffix are equal lines; only the middle can change, and trimming it
    // first is what keeps a small edit in a long file cheap.
    let mut prefix = 0;
    while prefix < old_lines.len()
        && prefix < new_lines.len()
        && old_lines[prefix] == new_lines[prefix]
    {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old_lines.len() - prefix
        && suffix < new_lines.len() - prefix
        && old_lines[old_lines.len() - 1 - suffix] == new_lines[new_lines.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let middle_old = &old_lines[prefix..old_lines.len() - suffix];
    let middle_new = &new_lines[prefix..new_lines.len() - suffix];
    // A block replacement when the middle is too big for Myers, and a real diff otherwise.
    let mut middle: Vec<Op> = if middle_old.len() + middle_new.len() > DIFF_LINES {
        let mut block = Vec::with_capacity(middle_old.len() + middle_new.len());
        block.extend((0..middle_old.len()).map(|index| Op::Delete(prefix + index)));
        block.extend((0..middle_new.len()).map(|index| Op::Insert(prefix + index)));
        block
    } else {
        myers(middle_old, middle_new, prefix)
    };
    // The equal prefix and suffix are context, printed only near a change.
    let mut all = Vec::with_capacity(prefix + middle.len() + suffix);
    all.extend((0..prefix).map(Op::Equal));
    all.append(&mut middle);
    all.extend((0..suffix).map(|index| Op::Equal(prefix + middle_old.len() + index)));
    render(&all, &old_lines, &new_lines)
}

/// Splits text into lines, each keeping its terminator.
fn split(text: &str) -> Vec<&str> {
    if text.is_empty() {
        return Vec::new();
    }
    text.split_inclusive('\n').collect()
}

/// The Myers diff of the middle of two files, as operations on their own lines.
fn myers(old: &[&str], new: &[&str], offset: usize) -> Vec<Op> {
    let n = old.len() as isize;
    let m = new.len() as isize;
    if n == 0 && m == 0 {
        return Vec::new();
    }
    let (trace, shift, final_d) = myers_forward(old, new, n, m);
    myers_backtrack(n, m, &trace, shift, final_d, offset)
}

/// Walks forward through the edit graph, recording the state each step starts from.
fn myers_forward(
    old: &[&str],
    new: &[&str],
    n: isize,
    m: isize,
) -> (Vec<Vec<isize>>, isize, isize) {
    let max = (n + m) as usize;
    let shift = max as isize + 1;
    let size = 2 * max + 3;
    let mut v = vec![0isize; size];
    let mut trace: Vec<Vec<isize>> = Vec::new();
    for d in 0..=max as isize {
        // The state before this step is what backtracking reads.
        trace.push(v.clone());
        let mut k = -d;
        while k <= d {
            let index = (k + shift) as usize;
            let x = next_x(&v, index, k, d);
            let (x, y) = snake(old, new, n, m, x, x - k);
            v[index] = x;
            if x >= n && y >= m {
                return (trace, shift, d);
            }
            k += 2;
        }
    }
    // The loop above always returns on the last step; this keeps the type honest.
    (trace, shift, max as isize)
}

/// The x a forward step reaches before the snake, from the two neighbours on that diagonal.
fn next_x(v: &[isize], index: usize, k: isize, d: isize) -> isize {
    if k == -d || (k != d && v[index - 1] < v[index + 1]) {
        v[index + 1]
    } else {
        v[index - 1] + 1
    }
}

/// Follows equal lines from `(x, y)` to the end of the snake.
fn snake(
    old: &[&str],
    new: &[&str],
    n: isize,
    m: isize,
    mut x: isize,
    mut y: isize,
) -> (isize, isize) {
    while x < n && y < m && old[x as usize] == new[y as usize] {
        x += 1;
        y += 1;
    }
    (x, y)
}

/// Walks back through the recorded trace, one edit per step, and the snakes in between.
fn myers_backtrack(
    n: isize,
    m: isize,
    trace: &[Vec<isize>],
    shift: isize,
    final_d: isize,
    offset: usize,
) -> Vec<Op> {
    let mut ops = Vec::new();
    let mut x = n;
    let mut y = m;
    let mut d = final_d;
    while d > 0 {
        let previous = &trace[d as usize];
        let k = x - y;
        let index = (k + shift) as usize;
        let down = k == -d || (k != d && previous[index - 1] < previous[index + 1]);
        let previous_k = if down { k + 1 } else { k - 1 };
        let previous_x = previous[(previous_k + shift) as usize];
        let previous_y = previous_x - previous_k;
        while x > previous_x && y > previous_y {
            x -= 1;
            y -= 1;
            ops.push(Op::Equal(offset + x as usize));
        }
        if down {
            y -= 1;
            ops.push(Op::Insert(offset + y as usize));
        } else {
            x -= 1;
            ops.push(Op::Delete(offset + x as usize));
        }
        d -= 1;
    }
    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        ops.push(Op::Equal(offset + x as usize));
    }
    ops.reverse();
    ops
}

/// Groups operations into unified hunks with three lines of context and prints them.
fn render(ops: &[Op], old_lines: &[&str], new_lines: &[&str]) -> String {
    let ranges = hunk_ranges(ops);
    // Line numbers walk the whole script, so a hunk's header counts what came before it.
    let mut old_line = 0usize;
    let mut new_line = 0usize;
    let mut out = String::new();
    for (start, end) in ranges {
        advance_lines(&ops[..start], &mut old_line, &mut new_line);
        let (old_count, new_count) = hunk_counts(&ops[start..end]);
        // A hunk with no lines on one side starts at that side's previous line, which is how a
        // unified diff spells "from nothing": `@@ -0,0 +1,3 @@`.
        let old_start = if old_count == 0 {
            old_line
        } else {
            old_line + 1
        };
        let new_start = if new_count == 0 {
            new_line
        } else {
            new_line + 1
        };
        out.push_str(&format!(
            "@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"
        ));
        write_hunk(&mut out, &ops[start..end], old_lines, new_lines);
        advance_lines(&ops[start..end], &mut old_line, &mut new_line);
    }
    out
}

/// The ranges of `ops` a hunk prints: each changed line plus the context around it, merged when
/// two ranges touch or overlap.
fn hunk_ranges(ops: &[Op]) -> Vec<(usize, usize)> {
    const CONTEXT: usize = 3;
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for index in ops
        .iter()
        .enumerate()
        .filter(|(_, op)| !matches!(op, Op::Equal(_)))
        .map(|(index, _)| index)
    {
        let start = index.saturating_sub(CONTEXT);
        let end = (index + CONTEXT + 1).min(ops.len());
        match ranges.last_mut() {
            Some((_, last_end)) if start <= *last_end => *last_end = end,
            _ => ranges.push((start, end)),
        }
    }
    ranges
}

/// How many lines one hunk prints on each side, counting a line present in both sides twice.
fn hunk_counts(ops: &[Op]) -> (usize, usize) {
    let old_count = ops.iter().filter(|op| !matches!(op, Op::Insert(_))).count();
    let new_count = ops.iter().filter(|op| !matches!(op, Op::Delete(_))).count();
    (old_count, new_count)
}

/// Moves the two line cursors past the operations a hunk prints.
fn advance_lines(ops: &[Op], old_line: &mut usize, new_line: &mut usize) {
    for op in ops {
        match op {
            Op::Equal(_) => {
                *old_line += 1;
                *new_line += 1;
            }
            Op::Delete(_) => *old_line += 1,
            Op::Insert(_) => *new_line += 1,
        }
    }
}

/// Prints one hunk's body lines with their signs.
fn write_hunk(out: &mut String, ops: &[Op], old_lines: &[&str], new_lines: &[&str]) {
    for op in ops {
        match op {
            Op::Equal(index) => push_line(out, ' ', old_lines[*index]),
            Op::Delete(index) => push_line(out, '-', old_lines[*index]),
            Op::Insert(index) => push_line(out, '+', new_lines[*index]),
        }
    }
}

/// Prints one diff line with its sign, and the no-newline marker a terminator-less line needs.
fn push_line(out: &mut String, sign: char, line: &str) {
    out.push(sign);
    out.push_str(line);
    if !line.ends_with('\n') {
        out.push('\n');
        out.push_str("\\ No newline at end of file\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Applies the diff to the old text and checks that the result is exactly the new text.
    fn applies(old: &str, new: &str) {
        let diff = line_diff(old, new);
        if old == new {
            assert!(diff.is_empty(), "{diff:?}");
            return;
        }
        assert!(!diff.is_empty(), "a change has a diff");
        let old_lines = split(old);
        let new_lines = split(new);
        let (built, saw_header) = rebuild(&diff, &old_lines);
        assert!(saw_header, "a diff has a hunk header: {diff:?}");
        assert_eq!(built, new, "applying the diff gives the new text");
        assert_eq!(split(new).len(), new_lines.len());
    }

    /// Applies a unified diff to the old lines, and says whether it held a hunk header.
    fn rebuild(diff: &str, old_lines: &[&str]) -> (String, bool) {
        let mut built = String::new();
        let mut cursor = 0usize;
        let mut saw_header = false;
        let mut lines = diff.lines().peekable();
        while let Some(line) = lines.next() {
            if let Some(rest) = line.strip_prefix("@@ ") {
                saw_header = true;
                let start = hunk_start(rest);
                // The lines between the last hunk and this one are untouched.
                for line in old_lines.iter().take(start).skip(cursor) {
                    built.push_str(line);
                }
                cursor = start;
                continue;
            }
            if line.starts_with('\\') {
                continue;
            }
            let sign = line.chars().next().unwrap();
            let mut body = line[1..].to_owned();
            if lines
                .peek()
                .is_some_and(|next| next.starts_with("\\ No newline"))
            {
                lines.next();
            } else {
                body.push('\n');
            }
            apply_line(&mut built, old_lines, &mut cursor, sign, &body, diff);
        }
        for line in old_lines.iter().skip(cursor) {
            built.push_str(line);
        }
        (built, saw_header)
    }

    /// The zero-based line a `@@ -start,count +start,count @@` header starts at.
    fn hunk_start(rest: &str) -> usize {
        let old_start: usize = rest
            .split(' ')
            .next()
            .and_then(|part| part.strip_prefix('-'))
            .and_then(|part| part.split(',').next())
            .unwrap()
            .parse()
            .unwrap();
        if old_start == 0 { 0 } else { old_start - 1 }
    }

    /// Applies one diff line to the rebuilt text, checking it against the old line it names.
    fn apply_line(
        built: &mut String,
        old_lines: &[&str],
        cursor: &mut usize,
        sign: char,
        body: &str,
        diff: &str,
    ) {
        match sign {
            ' ' => {
                assert_eq!(old_lines[*cursor], body, "an equal line is the old line");
                *cursor += 1;
                built.push_str(body);
            }
            '-' => {
                assert_eq!(old_lines[*cursor], body, "a removed line is the old line");
                *cursor += 1;
            }
            '+' => built.push_str(body),
            other => panic!("unknown diff marker {other:?} in {diff:?}"),
        }
    }

    #[test]
    fn a_diff_applies_and_is_empty_only_for_equal_texts() {
        let cases = [
            ("", ""),
            ("", "one\n"),
            ("one\n", ""),
            ("a\nb\nc\n", "a\nb\nc\n"),
            ("a\nb\nc\n", "a\nx\nc\n"),
            ("a\nb\nc\n", "a\nb\nc\nd\n"),
            ("a\nb\nc\nd\n", "a\nb\nc\n"),
            ("a\nb\nc\n", "a\nc\n"),
            ("a\nc\n", "a\nb\nc\n"),
            ("a\nb\nc\nd\ne\nf\ng\n", "a\nB\nc\nd\ne\nF\ng\n"),
            ("one two three\n", "one 2 three\n"),
            ("a\nb\n", "b\na\n"),
            ("a\n", "a"),
            ("a", "a\n"),
        ];
        for (old, new) in cases {
            applies(old, new);
        }
    }

    #[test]
    fn a_one_line_change_is_one_hunk_with_one_removed_and_one_added_line() {
        let diff = line_diff("a\nb\nc\n", "a\nB\nc\n");
        assert_eq!(
            diff, "@@ -1,3 +1,3 @@\n a\n-b\n+B\n c\n",
            "one line changed, three of context, one hunk"
        );
    }

    #[test]
    fn a_change_far_down_a_file_names_the_line_it_starts_at() {
        let old = (1..=40).map(|n| format!("line {n}\n")).collect::<String>();
        let new = old.replace("line 30\n", "line thirty\n");
        let diff = line_diff(&old, &new);
        let header = diff.lines().next().unwrap();
        assert!(
            header.starts_with("@@ -27,7 +27,7 @@"),
            "three lines of context put the hunk at 27: {header}"
        );
        applies(&old, &new);
    }

    #[test]
    fn the_last_line_without_a_newline_is_a_different_text() {
        let diff = line_diff("a\nb", "a\nb\n");
        assert!(
            diff.contains("\\ No newline at end of file"),
            "the difference is the terminator and the diff says so: {diff:?}"
        );
        applies("a\nb", "a\nb\n");
    }

    #[test]
    fn a_change_too_big_for_the_matrix_is_a_block_and_still_applies() {
        let old = (0..(DIFF_LINES + 50))
            .map(|n| format!("old {n}\n"))
            .collect::<String>();
        let new = (0..(DIFF_LINES + 50))
            .map(|n| format!("new {n}\n"))
            .collect::<String>();
        let diff = line_diff(&old, &new);
        assert!(diff.lines().count() > DIFF_LINES);
        applies(&old, &new);
    }

    #[test]
    fn a_squad_directory_is_named_by_its_slug_and_whole_identifier() {
        let name = directory_name("Release Squad", "0b6f3c1e-0000-4000-8000-000000000000");
        assert_eq!(name, "release-squad-0b6f3c1e-0000-4000-8000-000000000000");
        assert!(!name.contains('/') && name != "." && name != "..");
        let root = directory(Path::new("/data"), "Release Squad", "id");
        assert_eq!(
            root,
            Path::new("/data/squad-workspaces/release-squad-id"),
            "a squad workspace is beside the bot workspaces, never inside one"
        );
        assert_ne!(
            root,
            Path::new("/data/workspaces/release-squad-id"),
            "a bot workspace is a different directory"
        );
    }

    #[test]
    fn a_path_outside_the_workspace_is_refused_by_the_bot_rule() {
        for refused in [
            "/etc/passwd",
            "..",
            "../board.md",
            "runbooks/../../board.md",
            "c:\\work\\board.md",
            "runbooks\\x.md",
            "a\u{7}b.md",
            "",
        ] {
            assert!(validate_path(refused).is_err(), "{refused:?} was accepted");
        }
        for allowed in ["board.md", "runbooks/deploy.md", "evidence/t1/log.txt"] {
            assert!(validate_path(allowed).is_ok(), "{allowed:?} was refused");
        }
    }

    /// A store with a squad, its two bots, and a way to make more.
    async fn setup() -> (crate::Store, String) {
        let store = crate::Store::open_memory().await.unwrap();
        let squad = crate::squads::add(store.pool(), "owner", "alpha")
            .await
            .unwrap();
        (store, squad)
    }

    async fn bot(store: &crate::Store, squad: &str, name: &str) {
        crate::bots::add(store.pool(), name, "", "").await.unwrap();
        crate::membership::join(store.pool(), squad, name)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn retention_keeps_the_newest_versions_and_never_the_current_one() {
        let (store, squad) = setup().await;
        bot(&store, &squad, "worker-a").await;
        for index in 1..=KEEP_VERSIONS + 2 {
            write(
                store.pool(),
                &squad,
                "status.md",
                &format!("version {index}\n"),
                "worker-a",
                None,
            )
            .await
            .unwrap();
        }
        assert_eq!(
            history(store.pool(), &squad, "status.md", 200)
                .await
                .unwrap()
                .len() as i64,
            KEEP_VERSIONS + 2
        );
        assert_eq!(retain(store.pool()).await.unwrap(), 2);
        let kept = history(store.pool(), &squad, "status.md", 200)
            .await
            .unwrap();
        assert_eq!(kept.len() as i64, KEEP_VERSIONS);
        assert_eq!(kept[0].version, KEEP_VERSIONS + 2, "the newest survives");
        assert_eq!(kept.last().unwrap().version, 3);
        // A second pass finds nothing to delete, and the current text is still readable.
        assert_eq!(retain(store.pool()).await.unwrap(), 0);
        assert_eq!(
            read(store.pool(), &squad, "status.md").await.unwrap(),
            format!("version {}\n", KEEP_VERSIONS + 2)
        );
    }

    #[tokio::test]
    async fn a_disk_hand_edit_is_recorded_as_a_version_and_kept() {
        let (store, squad) = setup().await;
        bot(&store, &squad, "worker-a").await;
        let root = tempfile::tempdir().unwrap();
        write(store.pool(), &squad, "status.md", "one\n", "worker-a", None)
            .await
            .unwrap();
        sync_squad(store.pool(), root.path(), &squad, "status.md", "one\n")
            .await
            .unwrap();
        let dir = directory(root.path(), "alpha", &squad);
        std::fs::write(dir.join("status.md"), "one\nedited by hand\n").unwrap();
        let first = reconcile_disk(store.pool(), root.path()).await.unwrap();
        assert_eq!(first, 1, "the hand edit became one version");
        assert_eq!(
            read(store.pool(), &squad, "status.md").await.unwrap(),
            "one\nedited by hand\n"
        );
        let versions = history(store.pool(), &squad, "status.md", 10)
            .await
            .unwrap();
        assert_eq!(versions.len(), 2);
        assert_eq!(versions[0].version, 2);
        assert_eq!(versions[0].author, None, "a disk edit has no bot author");
        assert!(versions[0].diff.contains("+edited by hand"));
        assert_eq!(reconcile_disk(store.pool(), root.path()).await.unwrap(), 0);
        // A new file on disk is also recorded, and a stale tool write cannot erase it because the
        // newest hash now includes the hand edit.
        std::fs::create_dir_all(dir.join("runbooks")).unwrap();
        std::fs::write(dir.join("runbooks/deploy.md"), "deploy notes\n").unwrap();
        assert_eq!(reconcile_disk(store.pool(), root.path()).await.unwrap(), 1);
        assert_eq!(
            read(store.pool(), &squad, "runbooks/deploy.md")
                .await
                .unwrap(),
            "deploy notes\n"
        );
        let refused = write(
            store.pool(),
            &squad,
            "status.md",
            "stale overwrite\n",
            "worker-a",
            Some(&sha256_hex(b"one\n")),
        )
        .await;
        assert!(refused.is_err(), "the old hash is no longer current");
        store.close().await;
    }

    #[tokio::test]
    async fn reconcile_disk_skips_hidden_temp_empty_oversized_and_locked_files() {
        let (store, squad) = setup().await;
        bot(&store, &squad, "worker-a").await;
        let root = tempfile::tempdir().unwrap();
        let dir = directory(root.path(), "alpha", &squad);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("status.md"), "locked\n").unwrap();
        std::fs::write(dir.join("runbooks.tmp-123"), "temp\n").unwrap();
        std::fs::write(dir.join(".hidden"), "hidden\n").unwrap();
        std::fs::write(dir.join("empty.md"), "").unwrap();
        std::fs::write(dir.join("huge.md"), vec![b'a'; MAX_BYTES + 1]).unwrap();
        let lock = acquire(store.pool(), &squad, "status.md", "worker-a")
            .await
            .unwrap();
        assert_eq!(reconcile_disk(store.pool(), root.path()).await.unwrap(), 0);
        release(store.pool(), &squad, "status.md", &lock.token)
            .await
            .unwrap();
        assert_eq!(reconcile_disk(store.pool(), root.path()).await.unwrap(), 1);
        assert_eq!(
            read(store.pool(), &squad, "status.md").await.unwrap(),
            "locked\n"
        );
        assert!(
            history(store.pool(), &squad, "huge.md", 5)
                .await
                .unwrap()
                .is_empty()
        );
        assert!(
            history(store.pool(), &squad, "empty.md", 5)
                .await
                .unwrap()
                .is_empty()
        );
        store.close().await;
    }

    #[tokio::test]
    async fn a_stale_write_merges_disjoint_changes_and_refuses_overlapping_ones() {
        let base = "one\ntwo\nthree\n";
        assert_eq!(
            merge_text(base, "one\nTWO\nthree\n", "one\ntwo\nTHREE\n").unwrap(),
            "one\nTWO\nTHREE\n"
        );
        assert_eq!(
            merge_text(base, "one\nTWO\nthree\n", "one\ntwo\nthree\n").unwrap(),
            "one\nTWO\nthree\n"
        );
        assert_eq!(
            merge_text(base, base, "one\ntwo\nTHREE\n").unwrap(),
            "one\ntwo\nTHREE\n"
        );
        let conflict = merge_text(base, "one\nOURS\nthree\n", "one\nTHEIRS\nthree\n").unwrap_err();
        assert_eq!(conflict, vec![2]);
        // The whole-file case: an insertion on one side and a replacement on the other.
        assert_eq!(
            merge_text("a\nb\n", "a\ninserted\nb\n", "a\nB\n").unwrap(),
            "a\ninserted\nB\n"
        );

        let (store, squad) = setup().await;
        bot(&store, &squad, "worker-a").await;
        bot(&store, &squad, "worker-b").await;
        let first = write(store.pool(), &squad, "status.md", base, "worker-a", None)
            .await
            .unwrap();
        // Worker A changes line two.
        write(
            store.pool(),
            &squad,
            "status.md",
            "one\nTWO\nthree\n",
            "worker-a",
            Some(&first.hash),
        )
        .await
        .unwrap();
        // Worker B read version one and changed line three; the stale write merges instead of
        // being refused, and the version names the merge's author.
        let merged = write_merged(
            store.pool(),
            &squad,
            "status.md",
            "one\ntwo\nTHREE\n",
            "worker-b",
            &first.hash,
        )
        .await
        .unwrap();
        assert_eq!(merged.version, 3);
        assert_eq!(merged.content, "one\nTWO\nTHREE\n");
        assert_eq!(merged.author_name, "worker-b");
        // The same shape with both sides changing line two is a conflict and writes nothing.
        let before = history(store.pool(), &squad, "status.md", 10)
            .await
            .unwrap();
        let refused = write_merged(
            store.pool(),
            &squad,
            "status.md",
            "one\nMINE\nthree\n",
            "worker-b",
            &first.hash,
        )
        .await
        .unwrap_err();
        assert!(
            refused.message().contains("line 2"),
            "{}",
            refused.message()
        );
        assert_eq!(
            history(store.pool(), &squad, "status.md", 10)
                .await
                .unwrap()
                .len(),
            before.len(),
            "a conflict writes no version"
        );
    }

    #[test]
    fn disjoint_edits_inside_one_line_merge_and_overlapping_ones_conflict() {
        assert_eq!(
            merge_line("hello world\n", "HELLO world\n", "hello THERE\n"),
            Some("HELLO THERE\n".to_owned())
        );
        assert_eq!(
            merge_text(
                "alpha beta gamma\n",
                "ALPHA beta gamma\n",
                "alpha beta GAMMA\n"
            )
            .unwrap(),
            "ALPHA beta GAMMA\n"
        );
        assert_eq!(
            merge_line("café world\n", "CAFÉ world\n", "café WORLD\n"),
            Some("CAFÉ WORLD\n".to_owned())
        );
        assert_eq!(
            merge_text("one\r\ntwo\r\n", "ONE\r\ntwo\r\n", "one\r\nTWO!\r\n").unwrap(),
            "ONE\r\nTWO!\r\n"
        );
        // Overlapping character changes and two insertions at the same point are conflicts.
        assert_eq!(merge_line("hello\n", "HELLO\n", "HELLo\n"), None);
        assert_eq!(merge_line("ab\n", "aXb\n", "aYb\n"), None);
        assert_eq!(
            merge_text("one\ntwo\n", "one\nTWO\n", "one\nTWO\nmore\n").unwrap_err(),
            vec![2]
        );
    }

    #[tokio::test]
    async fn a_write_records_the_bot_the_time_the_hash_and_a_real_diff() {
        let (store, squad) = setup().await;
        bot(&store, &squad, "worker-a").await;
        let written = write(
            store.pool(),
            &squad,
            "status.md",
            "# Status\n\n- one\n",
            "worker-a",
            None,
        )
        .await
        .unwrap();
        assert_eq!(written.version, 1);
        assert_eq!(written.author_name, "worker-a");
        assert_eq!(written.hash, sha256_hex(b"# Status\n\n- one\n"));
        assert!(written.at > 0);
        assert_eq!(
            written.diff, "@@ -0,0 +1,3 @@\n+# Status\n+\n+- one\n",
            "a first write diffs from an empty file"
        );

        let second = write(
            store.pool(),
            &squad,
            "status.md",
            "# Status\n\n- one\n- two\n",
            "worker-a",
            Some(&written.hash),
        )
        .await
        .unwrap();
        assert_eq!(second.version, 2);
        assert_eq!(
            second.diff, "@@ -1,3 +1,4 @@\n # Status\n \n - one\n+- two\n",
            "the second version's diff is against the first, not against nothing"
        );
    }

    #[tokio::test]
    async fn history_returns_every_version_newest_first_with_its_own_diff() {
        let (store, squad) = setup().await;
        bot(&store, &squad, "worker-a").await;
        write(
            store.pool(),
            &squad,
            "board.md",
            "# Board\n",
            "worker-a",
            None,
        )
        .await
        .unwrap();
        write(
            store.pool(),
            &squad,
            "board.md",
            "# Board\n\n- task one\n",
            "worker-a",
            None,
        )
        .await
        .unwrap();
        let versions = history(store.pool(), &squad, "board.md", 10).await.unwrap();
        assert_eq!(versions.len(), 2);
        assert_eq!(versions[0].version, 2);
        assert_eq!(versions[1].version, 1);
        assert!(versions[0].diff.contains("+- task one"));
        assert_eq!(
            version(store.pool(), &squad, "board.md", 1)
                .await
                .unwrap()
                .content,
            "# Board\n",
            "an old version's text is readable, which is what full history means"
        );
        assert_eq!(
            read(store.pool(), &squad, "board.md").await.unwrap(),
            "# Board\n\n- task one\n"
        );
    }

    #[tokio::test]
    async fn list_reports_the_newest_version_of_every_file() {
        let (store, squad) = setup().await;
        bot(&store, &squad, "worker-a").await;
        write(store.pool(), &squad, "board.md", "one\n", "worker-a", None)
            .await
            .unwrap();
        write(store.pool(), &squad, "board.md", "two\n", "worker-a", None)
            .await
            .unwrap();
        write(
            store.pool(),
            &squad,
            "runbooks/deploy.md",
            "steps\n",
            "worker-a",
            None,
        )
        .await
        .unwrap();
        let entries = list(store.pool(), &squad).await.unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].path, "board.md");
        assert_eq!(entries[0].version, 2);
        assert_eq!(entries[0].chars, 4);
        assert_eq!(entries[1].path, "runbooks/deploy.md");
    }

    #[tokio::test]
    async fn a_bot_outside_the_squad_cannot_write_its_workspace() {
        let (store, squad) = setup().await;
        bot(&store, &squad, "worker-a").await;
        crate::bots::add(store.pool(), "outsider", "", "")
            .await
            .unwrap();
        let refused = write(
            store.pool(),
            &squad,
            "status.md",
            "text\n",
            "outsider",
            None,
        )
        .await
        .unwrap_err();
        assert!(
            refused.message().contains("is not in this squad"),
            "{}",
            refused.message()
        );
    }

    #[tokio::test]
    async fn decisions_and_requests_are_append_only_and_the_board_is_not() {
        let (store, squad) = setup().await;
        bot(&store, &squad, "worker-a").await;
        write(
            store.pool(),
            &squad,
            "decisions.md",
            "- 2026-11-09: ship it\n",
            "worker-a",
            None,
        )
        .await
        .unwrap();
        // Appending is the point of the file and is allowed.
        write(
            store.pool(),
            &squad,
            "decisions.md",
            "- 2026-11-09: ship it\n- 2026-11-10: and again\n",
            "worker-a",
            None,
        )
        .await
        .unwrap();
        // Rewriting a past line is not.
        let refused = write(
            store.pool(),
            &squad,
            "decisions.md",
            "- 2026-11-09: ship it quietly\n",
            "worker-a",
            None,
        )
        .await
        .unwrap_err();
        assert!(
            refused.message().contains("append-only"),
            "{}",
            refused.message()
        );
        assert!(refused.message().contains("Nothing was written"));
        // requests.md follows the same rule.
        write(
            store.pool(),
            &squad,
            "requests.md",
            "GET /\n",
            "worker-a",
            None,
        )
        .await
        .unwrap();
        assert!(
            write(
                store.pool(),
                &squad,
                "requests.md",
                "POST /\n",
                "worker-a",
                None
            )
            .await
            .is_err(),
            "a request log's past line cannot be replaced"
        );
        // The board and the status are current state, and are corrected in place.
        write(
            store.pool(),
            &squad,
            "board.md",
            "# Board\n",
            "worker-a",
            None,
        )
        .await
        .unwrap();
        let corrected = write(
            store.pool(),
            &squad,
            "board.md",
            "# Board\n\n- a task\n",
            "worker-a",
            None,
        )
        .await
        .unwrap();
        assert_eq!(corrected.version, 2);
        assert!(is_append_only("decisions.md") && is_append_only("requests.md"));
        assert!(!is_append_only("runbooks/decisions.md"));
    }

    #[tokio::test]
    async fn a_write_that_changes_nothing_is_refused() {
        let (store, squad) = setup().await;
        bot(&store, &squad, "worker-a").await;
        write(
            store.pool(),
            &squad,
            "status.md",
            "same\n",
            "worker-a",
            None,
        )
        .await
        .unwrap();
        let refused = write(
            store.pool(),
            &squad,
            "status.md",
            "same\n",
            "worker-a",
            None,
        )
        .await
        .unwrap_err();
        assert!(
            refused
                .message()
                .contains("already holds exactly this text"),
            "{}",
            refused.message()
        );
        assert_eq!(
            history(store.pool(), &squad, "status.md", 10)
                .await
                .unwrap()
                .len(),
            1,
            "a version with an empty diff was not written"
        );
    }

    #[tokio::test]
    async fn a_stale_expect_is_refused_and_names_the_writer() {
        let (store, squad) = setup().await;
        bot(&store, &squad, "worker-a").await;
        bot(&store, &squad, "worker-b").await;
        let first = write(store.pool(), &squad, "board.md", "one\n", "worker-a", None)
            .await
            .unwrap();
        write(store.pool(), &squad, "board.md", "two\n", "worker-b", None)
            .await
            .unwrap();
        let refused = write(
            store.pool(),
            &squad,
            "board.md",
            "one and a half\n",
            "worker-a",
            Some(&first.hash),
        )
        .await
        .unwrap_err();
        assert!(
            refused.message().contains("has moved on"),
            "{}",
            refused.message()
        );
        assert!(
            refused.message().contains("worker-b"),
            "the sentence names who got there first: {}",
            refused.message()
        );
        assert_eq!(
            read(store.pool(), &squad, "board.md").await.unwrap(),
            "two\n",
            "the newer text was not overwritten"
        );
    }

    #[tokio::test]
    async fn a_lock_is_short_released_and_reclaims_an_expired_holder() {
        let (store, squad) = setup().await;
        bot(&store, &squad, "worker-a").await;
        bot(&store, &squad, "worker-b").await;
        let lock = acquire(store.pool(), &squad, "status.md", "worker-a")
            .await
            .unwrap();
        assert_eq!(lock.holder_name, "worker-a");
        assert!(lock.expires_at > now_unix(), "a fresh lock has time left");
        assert!(lock.expires_at <= now_unix() + LOCK_TTL, "the TTL is short");
        let refused = acquire(store.pool(), &squad, "status.md", "worker-b")
            .await
            .unwrap_err();
        assert!(
            refused.message().contains("worker-a"),
            "the second writer is told who holds it: {}",
            refused.message()
        );
        assert!(refused.message().contains("seconds left"));
        // A locked file refuses a write, and the refusal names the holder.
        let refused = write(store.pool(), &squad, "status.md", "x\n", "worker-b", None)
            .await
            .unwrap_err();
        assert!(refused.message().contains("worker-a"));
        // The holder's token releases it; a different token does not.
        release(store.pool(), &squad, "status.md", "not-the-token")
            .await
            .unwrap();
        assert!(
            holder(store.pool(), &squad, "status.md")
                .await
                .unwrap()
                .is_some()
        );
        release(store.pool(), &squad, "status.md", &lock.token)
            .await
            .unwrap();
        assert!(
            holder(store.pool(), &squad, "status.md")
                .await
                .unwrap()
                .is_none()
        );
        // A holder that died leaves an expiry, and the next writer reclaims it.
        let dead = acquire(store.pool(), &squad, "status.md", "worker-a")
            .await
            .unwrap();
        sqlx::query("UPDATE workspace_locks SET expires_at = $3 WHERE squad_id = $1 AND path = $2")
            .bind(&squad)
            .bind("status.md")
            .bind(now_unix() - 1)
            .execute(store.pool())
            .await
            .unwrap();
        let reclaimed = acquire(store.pool(), &squad, "status.md", "worker-b")
            .await
            .unwrap();
        assert_eq!(reclaimed.holder_name, "worker-b");
        assert_ne!(reclaimed.token, dead.token);
        release(store.pool(), &squad, "status.md", &reclaimed.token)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn the_directory_gets_the_workspace_shape_and_a_file_atomically() {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/squad-workspace-tests");
        let root = base.join(uuid::Uuid::new_v4().to_string());
        sync(&root, "Release Squad", "id-1", "board.md", "# Board\n").unwrap();
        sync(
            &root,
            "Release Squad",
            "id-1",
            "board.md",
            "# Board\n\n- one\n",
        )
        .unwrap();
        let directory = directory(&root, "Release Squad", "id-1");
        assert_eq!(
            std::fs::read_to_string(directory.join("board.md")).unwrap(),
            "# Board\n\n- one\n"
        );
        assert!(directory.join("runbooks").is_dir());
        assert!(directory.join("evidence").is_dir());
        // A temporary name is not left behind by the rename.
        let names = std::fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert!(
            !names.iter().any(|name| name.contains("tmp-")),
            "no temporary file is left: {names:?}"
        );
        assert!(validate_path("../../etc/passwd").is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_template_names_the_files_the_spec_lists() {
        assert_eq!(
            TEMPLATE,
            ["board.md", "decisions.md", "status.md", "requests.md"]
        );
        assert_eq!(APPEND_ONLY, ["decisions.md", "requests.md"]);
    }
}
