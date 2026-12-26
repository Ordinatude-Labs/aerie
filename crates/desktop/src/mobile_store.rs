//! The phone client's local conversation store, search, export, attachments, and offline queue.
//!
//! The hub's OpenAI-compatible API is stateless per request: it answers the latest user message.
//! The phone therefore keeps the transcript, the list of conversations, and unsent prompts in its
//! own app data directory (`store.json`, mode `0600`). Nothing here talks to the network; the
//! functions are plain and unit-tested on the host.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use aerie_core::{AerieError, Result};

use crate::remote::Message;

/// How many files one message may carry.
pub const MAX_ATTACHMENTS: usize = 8;
/// How many bytes of one file are read as text.
pub const MAX_ATTACHMENT_BYTES: u64 = 64 * 1024;

/// One attached text file, as the composer holds it.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Attachment {
    /// The file's own name, never its path.
    pub name: String,
    /// The UTF-8 contents.
    pub text: String,
}

impl Attachment {
    /// The number of bytes the text takes.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.text.len()
    }
}

/// One prompt waiting for the hub to be reachable again.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct QueuedTurn {
    #[serde(default)]
    request: String,
    #[serde(default)]
    ordinal: Option<usize>,
    /// The conversation the reply belongs to.
    pub conversation: String,
    /// The prompt text sent to the hub.
    pub sent: String,
    /// Unix time the prompt was queued.
    pub created_at: i64,
}

/// One local conversation.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Conversation {
    /// Local identifier.
    pub id: String,
    /// Short title derived from the first question.
    pub title: String,
    /// Unix time of the last change.
    pub updated_at: i64,
    /// Messages in order.
    pub messages: Vec<Message>,
}

/// The complete local phone state that survives a restart.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Store {
    #[serde(skip)]
    active: Option<String>,
    #[serde(skip)]
    dispatched: std::collections::HashSet<String>,
    /// Conversations, newest first.
    pub conversations: Vec<Conversation>,
    /// The conversation open in the window, when one is.
    pub current: Option<String>,
    /// Prompts waiting for a connection.
    pub queue: Vec<QueuedTurn>,
    /// The user turn being isolated in the transcript (not persisted).
    #[serde(skip)]
    pub filter: Option<usize>,
}

/// One search result row for the window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    /// Conversation title.
    pub title: String,
    /// Where the match is.
    pub detail: String,
    /// A bounded excerpt.
    pub excerpt: String,
    /// Empty for a match in the open conversation; otherwise the conversation identifier.
    pub conversation: String,
    /// The user turn index to filter to, or `-1`.
    pub index: i32,
}

/// One user turn in the outline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutlineEntry {
    /// One-line preview.
    pub label: String,
    /// Local clock time or empty.
    pub time: String,
    /// Message index.
    pub index: usize,
}

/// The local store path.
#[must_use]
pub fn store_path(data_dir: &Path) -> PathBuf {
    data_dir.join("store.json")
}

/// Loads the local store, or an empty store when none exists.
#[must_use]
pub fn load(data_dir: &Path) -> Store {
    let mut store: Store = ::std::fs::read(store_path(data_dir))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    // Legacy queues contain the unanswered suffix of each conversation.
    let mut counts = std::collections::HashMap::new();
    for turn in store.queue.iter_mut().rev() {
        let offset = counts.entry(&turn.conversation).or_insert(0usize);
        *offset += 1;
        if turn.request.is_empty() {
            turn.request = next_id(turn.created_at);
            turn.ordinal = store
                .conversations
                .iter()
                .find(|c| c.id == turn.conversation)
                .and_then(|c| {
                    c.messages
                        .iter()
                        .filter(|m| m.role == "user")
                        .count()
                        .checked_sub(*offset)
                });
        }
    }
    store
}

/// Saves the local store with mode `0600`.
///
/// # Errors
///
/// Returns [`AerieError::Storage`] when the directory or the file cannot be written.
pub fn save(data_dir: &Path, store: &Store) -> Result<()> {
    ::std::fs::create_dir_all(data_dir)
        .map_err(|e| AerieError::Storage(format!("create {}: {e}", data_dir.display())))?;
    let bytes = serde_json::to_vec_pretty(store)
        .map_err(|e| AerieError::Storage(format!("encode the phone store: {e}")))?;
    let path = store_path(data_dir);
    // Keep the previous transcript intact if writing the replacement is interrupted.
    let temporary = path.with_extension("json.tmp");
    let mut options = ::std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options
        .open(&temporary)
        .map_err(|e| AerieError::Storage(format!("write {}: {e}", path.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        file.set_permissions(::std::fs::Permissions::from_mode(0o600))
            .map_err(|e| AerieError::Storage(format!("protect {}: {e}", path.display())))?;
    }
    use std::io::Write as _;
    file.write_all(&bytes)
        .map_err(|e| AerieError::Storage(format!("write {}: {e}", path.display())))?;
    file.sync_all()
        .map_err(|e| AerieError::Storage(format!("sync {}: {e}", path.display())))?;
    drop(file);
    ::std::fs::rename(&temporary, &path)
        .map_err(|e| AerieError::Storage(format!("replace {}: {e}", path.display())))?;
    Ok(())
}

/// Returns the open conversation, or `None` when the window is on a blank new conversation.
#[must_use]
pub fn current(store: &Store) -> Option<&Conversation> {
    store
        .current
        .as_deref()
        .and_then(|id| store.conversations.iter().find(|row| row.id == id))
}

/// The messages of the open conversation.
#[must_use]
pub fn current_messages(store: &Store) -> Vec<Message> {
    current(store)
        .map(|conversation| conversation.messages.clone())
        .unwrap_or_default()
}

/// Creates a new empty current conversation identifier without adding an empty row.
fn next_id(now: i64) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("c{now:x}-{count:x}-{:x}", nanos & 0xffff_ffff)
}

/// Ensures the open conversation exists in the store and returns its identifier.
pub fn ensure_current(store: &mut Store, now: i64) -> String {
    if let Some(id) = store.current.clone()
        && store.conversations.iter().any(|row| row.id == id)
    {
        return id;
    }
    let id = next_id(now);
    store.conversations.insert(
        0,
        Conversation {
            id: id.clone(),
            title: "Aerie".to_owned(),
            updated_at: now,
            messages: Vec::new(),
        },
    );
    store.current = Some(id.clone());
    id
}

/// Starts a blank new conversation in the window. The next send creates its stored row.
pub fn start_new(store: &mut Store) {
    store.current = None;
    store.filter = None;
}

/// Switches to an existing conversation.
pub fn open(store: &mut Store, id: &str) -> bool {
    if !store.conversations.iter().any(|row| row.id == id) {
        return false;
    }
    store.current = Some(id.to_owned());
    store.filter = None;
    true
}

/// Adds one user prompt to a conversation and returns its message index.
pub fn record_user(
    store: &mut Store,
    conversation: &str,
    sent: String,
    shown: String,
    attachments: Vec<String>,
    now: i64,
) -> Option<usize> {
    let row = store
        .conversations
        .iter_mut()
        .find(|row| row.id == conversation)?;
    let index = row.messages.len();
    row.messages.push(Message {
        role: "user".to_owned(),
        content: shown,
        sent,
        created_at: now,
        attachments,
    });
    row.updated_at = now;
    if row.title == "Aerie" || row.title.is_empty() {
        let line = row
            .messages
            .iter()
            .find(|message| message.role == "user")
            .map(|message| {
                message
                    .content
                    .lines()
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_owned()
            })
            .unwrap_or_default();
        let mut title: String = line.chars().take(48).collect();
        if line.chars().count() > 48 {
            title.push('…');
        }
        if !title.is_empty() {
            row.title = title;
        }
    }
    sort(&mut store.conversations);
    Some(index)
}

/// Adds one assistant reply to a conversation.
#[cfg(test)]
pub fn record_assistant(store: &mut Store, conversation: &str, reply: String, now: i64) {
    if let Some(row) = store
        .conversations
        .iter_mut()
        .find(|row| row.id == conversation)
    {
        row.messages.push(Message {
            role: "assistant".to_owned(),
            content: reply,
            sent: String::new(),
            created_at: now,
            attachments: Vec::new(),
        });
        row.updated_at = now;
        sort(&mut store.conversations);
    }
}

/// Persist removal before transport starts. A restart cannot replay an uncertain send.
pub fn dispatch(store: &mut Store, dir: &Path) -> Result<Option<QueuedTurn>> {
    let Some(turn) = peek(store) else {
        return Ok(None);
    };
    dequeue(store);
    if let Err(error) = save(dir, store) {
        store.queue.insert(0, turn);
        return Err(error);
    }
    store.active = Some(turn.request.clone());
    store.dispatched.insert(turn.request.clone());
    Ok(Some(turn))
}

/// New detaches the UI. Stop also invalidates this request's settlement.
pub fn detach(store: &mut Store, cancel: bool) {
    if let Some(id) = store.active.take()
        && cancel
    {
        store.dispatched.remove(&id);
    }
}

/// Returns whether this callback owns the busy indicator.
pub fn settle(
    store: &mut Store,
    turn: QueuedTurn,
    reply: Option<String>,
    offline: bool,
    now: i64,
) -> bool {
    if !store.dispatched.remove(&turn.request) {
        return false;
    }
    let active = store.active.as_ref() == Some(&turn.request);
    if active {
        store.active = None;
    }
    if offline {
        store.queue.insert(0, turn);
    } else if let Some(content) = reply
        && let Some(row) = store
            .conversations
            .iter_mut()
            .find(|c| c.id == turn.conversation)
        && let Some(index) = turn.ordinal.and_then(|n| {
            row.messages
                .iter()
                .enumerate()
                .filter(|(_, m)| m.role == "user")
                .nth(n)
                .map(|(i, _)| i + 1)
        })
    {
        let message = Message {
            role: "assistant".into(),
            content,
            sent: String::new(),
            created_at: now,
            attachments: Vec::new(),
        };
        if row
            .messages
            .get(index)
            .is_some_and(|m| m.role == "assistant")
        {
            row.messages[index] = message;
        } else {
            row.messages.insert(index, message);
            if store.current.as_ref() == Some(&turn.conversation)
                && let Some(filter) = &mut store.filter
                && *filter >= index
            {
                *filter += 1;
            }
        }
        row.updated_at = now;
        sort(&mut store.conversations);
    }
    active
}

/// Keeps conversations newest first.
fn sort(conversations: &mut [Conversation]) {
    conversations.sort_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then_with(|| b.id.cmp(&a.id))
    });
}

/// The non-empty conversations, newest first.
#[must_use]
pub fn history(store: &Store, now: i64) -> Vec<(String, String, String)> {
    let mut rows: Vec<&Conversation> = store
        .conversations
        .iter()
        .filter(|row| !row.messages.is_empty())
        .collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.updated_at));
    rows.into_iter()
        .map(|row| {
            (
                row.id.clone(),
                row.title.clone(),
                format!(
                    "{} · {}",
                    count_label(row.messages.len()),
                    ago(row.updated_at, now)
                ),
            )
        })
        .collect()
}

/// Adds a queued prompt.
pub fn enqueue(store: &mut Store, conversation: &str, sent: String, now: i64) {
    let ordinal = store
        .conversations
        .iter()
        .find(|c| c.id == conversation)
        .and_then(|c| {
            c.messages
                .iter()
                .filter(|m| m.role == "user")
                .count()
                .checked_sub(1)
        });
    store.queue.push(QueuedTurn {
        request: next_id(now),
        ordinal,
        conversation: conversation.to_owned(),
        sent,
        created_at: now,
    });
}

/// Removes the oldest queued prompt.
pub fn dequeue(store: &mut Store) {
    if !store.queue.is_empty() {
        store.queue.remove(0);
    }
}

/// Returns the oldest queued prompt without removing it.
#[must_use]
pub fn peek(store: &Store) -> Option<QueuedTurn> {
    store.queue.first().cloned()
}

/// Counts the prompts waiting for the hub.
#[must_use]
pub fn queued(store: &Store) -> usize {
    store.queue.len()
}

/// Builds the request body for one user prompt with attached files folded in.
///
/// The markers match the desktop client's `hub::compose`: a file may contain fences, so plain
/// `<<<FILE name>>>` blocks are used instead of a Markdown fence.
#[must_use]
pub fn compose(text: &str, files: &[Attachment]) -> String {
    if files.is_empty() {
        return text.to_owned();
    }
    let mut out = format!(
        "The person attached {} file{}. Their contents follow.\n",
        files.len(),
        if files.len() == 1 { "" } else { "s" }
    );
    for file in files {
        out.push_str(&format!(
            "\n<<<FILE {}>>>\n{}\n<<<END {}>>>\n",
            file.name,
            file.text.trim_end_matches('\n'),
            file.name
        ));
    }
    out.push('\n');
    out.push_str(text);
    out
}

/// Builds the transcript view of a prompt: the text plus a line naming the files.
#[must_use]
pub fn shown(text: &str, files: &[Attachment]) -> String {
    if files.is_empty() {
        return text.to_owned();
    }
    format!(
        "{text}\n\n{}",
        files
            .iter()
            .map(|file| format!("attached: {}", file.name))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// Reads one text file as an attachment, bounded by size and UTF-8.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] for a directory, an oversized file, a non-text file, or an
/// unreadable path.
pub fn read_attachment(path: &Path) -> Result<Attachment> {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let meta = std::fs::metadata(path)
        .map_err(|e| AerieError::Invalid(format!("cannot read {name}: {e}")))?;
    if meta.is_dir() {
        return Err(AerieError::Invalid(format!(
            "{name} is a directory; attach a file"
        )));
    }
    if meta.len() > MAX_ATTACHMENT_BYTES {
        return Err(AerieError::Invalid(format!(
            "{name} is {} bytes, and one attachment may be at most {} bytes",
            meta.len(),
            MAX_ATTACHMENT_BYTES
        )));
    }
    let bytes =
        std::fs::read(path).map_err(|e| AerieError::Invalid(format!("cannot read {name}: {e}")))?;
    let text = String::from_utf8(bytes).map_err(|_| {
        AerieError::Invalid(format!(
            "{name} is not text; this client attaches text files only"
        ))
    })?;
    Ok(Attachment { name, text })
}

/// Formats a readable file size for an attachment chip.
#[must_use]
pub fn format_bytes(bytes: usize) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let kb = bytes as f64 / 1024.0;
    if kb < 1024.0 {
        return format!("{kb:.1} KB");
    }
    format!("{:.1} MB", kb / 1024.0)
}

/// Searches every local conversation for a case-insensitive query.
#[must_use]
pub fn search(store: &Store, query: &str) -> Vec<SearchHit> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let current_id = store.current.as_deref();
    let mut hits = Vec::new();
    for conversation in &store.conversations {
        if conversation.messages.is_empty() {
            continue;
        }
        let is_current = current_id == Some(conversation.id.as_str());
        let title_hit = conversation.title.to_lowercase().contains(&needle);
        let mut conversation_hits = 0usize;
        let mut turn_index = 0usize;
        for (index, message) in conversation.messages.iter().enumerate() {
            if message.role == "user" {
                turn_index = index;
            }
            if message.role != "user" && message.role != "assistant" {
                continue;
            }
            let Some(excerpt) = excerpt(&message.content, &needle) else {
                continue;
            };
            if hits.len() >= 20 {
                break;
            }
            let role = if message.role == "user" {
                "You"
            } else {
                "Assistant"
            };
            hits.push(SearchHit {
                title: if is_current {
                    "This conversation".to_owned()
                } else {
                    conversation.title.clone()
                },
                detail: format!("{role} · {}", if is_current { "current" } else { "stored" }),
                excerpt,
                conversation: if is_current {
                    String::new()
                } else {
                    conversation.id.clone()
                },
                index: if is_current && message.role == "user" {
                    i32::try_from(index).unwrap_or(i32::MAX)
                } else if is_current {
                    i32::try_from(turn_index).unwrap_or(i32::MAX)
                } else {
                    -1
                },
            });
            conversation_hits += 1;
        }
        if conversation_hits == 0 && title_hit && !is_current && hits.len() < 20 {
            hits.push(SearchHit {
                title: conversation.title.clone(),
                detail: "Stored conversation · title".to_owned(),
                excerpt: format!(
                    "{} · {}",
                    count_label(conversation.messages.len()),
                    ago(conversation.updated_at, aerie_core::now_unix())
                ),
                conversation: conversation.id.clone(),
                index: -1,
            });
        }
    }
    hits
}

/// Builds the outline of the open conversation's user turns.
#[must_use]
pub fn outline(messages: &[Message]) -> Vec<OutlineEntry> {
    messages
        .iter()
        .enumerate()
        .filter(|(_, message)| message.role == "user")
        .map(|(index, message)| {
            let plain = message
                .content
                .split("\n\nattached:")
                .next()
                .unwrap_or(&message.content)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            let label = if plain.is_empty() {
                "(empty)".to_owned()
            } else if plain.chars().count() > 72 {
                let mut cut: String = plain.chars().take(72).collect();
                cut.push('…');
                cut
            } else {
                plain
            };
            OutlineEntry {
                label,
                time: clock(message.created_at),
                index,
            }
        })
        .collect()
}

/// The half-open message range of a user turn starting at `start`.
#[must_use]
pub fn turn_range(messages: &[Message], start: usize) -> Option<(usize, usize)> {
    let message = messages.get(start)?;
    if message.role != "user" {
        return None;
    }
    let end = messages[start + 1..]
        .iter()
        .position(|later| later.role == "user")
        .map_or(messages.len(), |offset| start + 1 + offset);
    Some((start, end))
}

/// Renders the open conversation as Markdown.
#[must_use]
pub fn markdown(conversation: &Conversation) -> String {
    let mut out = String::new();
    let title = conversation.title.trim();
    out.push_str("# ");
    out.push_str(if title.is_empty() {
        "Conversation"
    } else {
        title
    });
    out.push_str("\n\n- Bot: Aerie (Assistant)\n\n");
    for message in &conversation.messages {
        if message.role != "user" && message.role != "assistant" {
            continue;
        }
        let speaker = if message.role == "user" {
            "You"
        } else {
            "Aerie"
        };
        out.push_str("## ");
        out.push_str(speaker);
        let time = clock(message.created_at);
        if !time.is_empty() {
            out.push_str(" · ");
            out.push_str(&time);
        }
        out.push_str("\n\n");
        out.push_str(message.content.trim_end());
        out.push_str("\n\n");
    }
    out.trim_end().to_owned() + "\n"
}

/// Resolves the export file path. A bare name goes under `data_dir/exports`; an absolute path is
/// kept when it stays inside `HOME` or the temporary directory.
///
/// # Errors
///
/// Returns [`AerieError::Invalid`] when the name is empty or escapes the sandbox.
pub fn export_path(data_dir: &Path, raw: &str) -> Result<PathBuf> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(AerieError::Invalid(
            "name a file to write the Markdown export to".to_owned(),
        ));
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        let allowed = std::env::var_os("HOME")
            .map(PathBuf::from)
            .into_iter()
            .chain(std::iter::once(std::env::temp_dir()))
            .any(|root| path.starts_with(&root));
        if !allowed {
            return Err(AerieError::Invalid(
                "export inside the app's own directories or Documents".to_owned(),
            ));
        }
        return Ok(path.to_path_buf());
    }
    if path.components().count() != 1 {
        return Err(AerieError::Invalid(
            "use a file name such as aerie-conversation.md".to_owned(),
        ));
    }
    Ok(data_dir.join("exports").join(path))
}

/// Formats a Unix timestamp as a short local clock, or empty when unset.
#[must_use]
pub fn clock(created_at: i64) -> String {
    if created_at <= 0 {
        return String::new();
    }
    chrono::DateTime::from_timestamp(created_at, 0).map_or_else(String::new, |stamp| {
        stamp
            .with_timezone(&chrono::Local)
            .format("%H:%M")
            .to_string()
    })
}

fn count_label(count: usize) -> String {
    format!(
        "{count} {}",
        if count == 1 { "message" } else { "messages" }
    )
}

/// How long ago a Unix time is, in short words.
#[must_use]
pub fn ago(updated_at: i64, now: i64) -> String {
    let seconds = now.saturating_sub(updated_at).max(0);
    if seconds < 60 {
        return "just now".to_owned();
    }
    if seconds < 3_600 {
        return format!("{}m ago", seconds / 60);
    }
    if seconds < 86_400 {
        return format!("{}h ago", seconds / 3_600);
    }
    if seconds < 86_400 * 30 {
        return format!("{}d ago", seconds / 86_400);
    }
    format!("{}mo ago", seconds / (86_400 * 30))
}

fn excerpt(content: &str, needle: &str) -> Option<String> {
    let lowered = content.to_lowercase();
    let byte = lowered.find(needle)?;
    let chars: Vec<char> = content.chars().collect();
    let at = lowered[..byte].chars().count().min(chars.len());
    let needle_len = needle.chars().count();
    let start = at.saturating_sub(24);
    let end = (at + needle_len + 48).min(chars.len());
    let mut out = String::new();
    if start > 0 {
        out.push('\u{2026}');
    }
    for ch in &chars[start..end] {
        out.push(if *ch == '\n' || *ch == '\r' { ' ' } else { *ch });
    }
    if end < chars.len() {
        out.push('\u{2026}');
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(role: &str, content: &str) -> Message {
        Message {
            role: role.to_owned(),
            content: content.to_owned(),
            sent: String::new(),
            created_at: 10,
            attachments: Vec::new(),
        }
    }

    #[test]
    fn dispatch_survives_stop_new_retry_and_reordering() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::default();
        let id = ensure_current(&mut store, 1);
        for text in ["A", "B"] {
            record_user(&mut store, &id, text.into(), text.into(), vec![], 1);
            enqueue(&mut store, &id, text.into(), 1);
        }
        let take = |s: &mut Store| dispatch(s, dir.path()).unwrap().unwrap();
        store.filter = Some(1);
        let a = take(&mut store);
        assert_eq!(peek(&load(dir.path())).unwrap().sent, "B");
        detach(&mut store, false);
        let b = take(&mut store);
        assert!(!settle(&mut store, a, Some("first".into()), false, 2));
        assert!(settle(&mut store, b, Some("second".into()), false, 3));
        assert_eq!(current_messages(&store)[1].content, "first");
        assert_eq!(store.filter, Some(2));
        save(dir.path(), &store).unwrap();
        store = load(dir.path());
        assert_eq!(search(&store, "first")[0].index, 0);
        assert_eq!(search(&store, "second")[0].index, 2);
        let text = markdown(current(&store).unwrap());
        assert!(text.find("first").unwrap() < text.find("second").unwrap());
        for cancel in [true, false] {
            enqueue(&mut store, &id, "B".into(), 4);
            let retry = take(&mut store);
            if cancel {
                detach(&mut store, true);
            }
            let loaded = load(dir.path());
            assert_eq!(queued(&loaded), 0);
            assert_eq!(current_messages(&loaded)[3].content, "second");
            settle(&mut store, retry, cancel.then(|| "late".into()), false, 5);
            assert_eq!(current_messages(&store)[3].content, "second");
        }
    }

    #[test]
    fn conversations_persist_and_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::default();
        let id = ensure_current(&mut store, 100);
        record_user(
            &mut store,
            &id,
            "hello".to_owned(),
            "hello".to_owned(),
            Vec::new(),
            100,
        );
        record_assistant(&mut store, &id, "hello back".to_owned(), 101);
        save(dir.path(), &store).unwrap();
        let loaded = load(dir.path());
        assert_eq!(loaded.conversations.len(), 1);
        assert_eq!(loaded.current.as_deref(), Some(id.as_str()));
        assert_eq!(loaded.conversations[0].messages.len(), 2);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(store_path(dir.path()))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn history_lists_newest_first_and_search_finds_both_conversations() {
        let mut store = Store::default();
        let first = ensure_current(&mut store, 100);
        record_user(
            &mut store,
            &first,
            "first question".to_owned(),
            "first question".to_owned(),
            Vec::new(),
            100,
        );
        start_new(&mut store);
        let second = ensure_current(&mut store, 200);
        record_user(
            &mut store,
            &second,
            "second question about widgets".to_owned(),
            "second question about widgets".to_owned(),
            Vec::new(),
            200,
        );
        let rows = history(&store, 300);
        assert_eq!(rows[0].0, second);
        assert_eq!(rows[1].0, first);
        let hits = search(&store, "widgets");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].conversation, "");
        let hits = search(&store, "first");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].conversation, first);
    }

    #[test]
    fn markdown_and_attachments_carry_what_the_person_typed() {
        let mut store = Store::default();
        let id = ensure_current(&mut store, 100);
        let file = Attachment {
            name: "notes.md".to_owned(),
            text: "# hello\n".to_owned(),
        };
        let sent = compose("summarize", std::slice::from_ref(&file));
        let shown_text = shown("summarize", std::slice::from_ref(&file));
        record_user(
            &mut store,
            &id,
            sent,
            shown_text,
            vec![file.name.clone()],
            100,
        );
        record_assistant(&mut store, &id, "done".to_owned(), 101);
        let markdown = markdown(&store.conversations[0]);
        assert!(markdown.contains("# summarize"));
        assert!(markdown.contains("notes.md"));
        assert_eq!(compose("hi", &[]), "hi");
        assert_eq!(shown("hi", &[]), "hi");
    }

    #[test]
    fn attachments_are_bounded_and_text_only() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("notes.txt");
        std::fs::write(&good, b"hello").unwrap();
        let file = read_attachment(&good).unwrap();
        assert_eq!(file.name, "notes.txt");
        assert_eq!(file.text, "hello");
        let binary = dir.path().join("shot.png");
        std::fs::write(&binary, [0x89, 0x50, 0x4e, 0x47, 0xff]).unwrap();
        assert!(read_attachment(&binary).is_err());
        let large = dir.path().join("large.log");
        std::fs::write(
            &large,
            vec![b'a'; usize::try_from(MAX_ATTACHMENT_BYTES).unwrap() + 1],
        )
        .unwrap();
        assert!(read_attachment(&large).is_err());
        assert!(read_attachment(dir.path()).is_err());
    }

    #[test]
    fn export_paths_stay_inside_the_app_directory() {
        let dir = tempfile::tempdir().unwrap();
        let path = export_path(dir.path(), "aerie.md").unwrap();
        assert_eq!(path, dir.path().join("exports").join("aerie.md"));
        assert!(export_path(dir.path(), "").is_err());
        assert!(export_path(dir.path(), "../escape.md").is_err());
        assert!(export_path(dir.path(), "/etc/passwd").is_err());
    }

    #[test]
    fn queue_is_fifo_and_survives_reload() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::default();
        let id = ensure_current(&mut store, 100);
        enqueue(&mut store, &id, "one".to_owned(), 1);
        enqueue(&mut store, &id, "two".to_owned(), 2);
        save(dir.path(), &store).unwrap();
        let mut store = load(dir.path());
        assert_eq!(queued(&store), 2);
        assert_eq!(peek(&store).unwrap().sent, "one");
        dequeue(&mut store);
        assert_eq!(peek(&store).unwrap().sent, "two");
    }

    #[test]
    fn outline_lists_user_turns_only() {
        let messages = vec![
            message("user", "first question"),
            message("assistant", "answer"),
            message("user", "second question"),
        ];
        let rows = outline(&messages);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].index, 0);
        assert_eq!(rows[1].index, 2);
        assert_eq!(turn_range(&messages, 0), Some((0, 2)));
        assert_eq!(turn_range(&messages, 2), Some((2, 3)));
    }
}
