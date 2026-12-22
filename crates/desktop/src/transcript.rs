//! The conversation as the window draws it.
//!
//! A transcript row is not a message. A tool-using turn produces several messages — the calls and the
//! answer — and what a person reads is the answer, with the work folded away behind one line until
//! they ask for it. This module is the folding, and it is a plain function over the history so it can
//! be tested without a window.
//!
//! Two states, both kept by the window and neither by the hub: which **groups** of calls are open, and
//! which individual **steps** are open. Collapsed is the default because a conversation that opens on
//! nine lines of `ls` buries the answer the person is waiting for.

use std::collections::BTreeSet;

use crate::hub::{ChatMessage, StoredMessage};

/// The role a call's message carries. Not `user` and not `assistant`: it is what the assistant did,
/// and the send path strips it before a prompt goes out because the model already has the result.
pub const CALL_ROLE: &str = "tool";

/// How much of an action a collapsed step shows before it is cut with an ellipsis.
const CLIP: usize = 72;

/// One renderable block of a said message.
///
/// The parser produces these from Markdown-shaped text. They are plain text values for the native
/// surface: no block ever carries HTML, a script URL, or a markup tree, so a model reply cannot
/// become anything but readable text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Block {
    /// Paragraph or plain line text, with inline Markdown reduced to readable words.
    Text(String),
    /// A list item, already carrying a readable bullet or number.
    List(String),
    /// A quoted line, already carrying a readable quote bar.
    Quote(String),
    /// A fenced code block and its optional language tag.
    Code {
        /// The language named after the opening fence, or empty when none was named.
        language: String,
        /// The code as it was written, without the fence lines.
        code: String,
    },
    /// A standalone link with a safe scheme, drawn as a row with Open and Copy actions.
    Link {
        /// The readable text of the link.
        label: String,
        /// The HTTP, HTTPS, or mailto URL the Open action uses.
        url: String,
    },
    /// The attachment note the composer folds into a message, drawn as file chips.
    Attachments(String),
}

impl Block {
    /// The text a row copy or a plain fallback shows for this block.
    #[must_use]
    pub fn rendered_text(&self) -> &str {
        match self {
            Self::Text(text) | Self::List(text) | Self::Quote(text) | Self::Attachments(text) => {
                text
            }
            Self::Code { code, .. } => code,
            Self::Link { label, url } => {
                if label.is_empty() {
                    url
                } else {
                    label
                }
            }
        }
    }

    /// True when this block is a fenced code block.
    #[must_use]
    pub const fn is_code(&self) -> bool {
        matches!(self, Self::Code { .. })
    }
}

/// One row of the transcript, as the surface draws it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Row {
    /// The label above the words: "You", the bot's name, or nothing for a step.
    pub role: String,
    /// The role recorded for the bot speaker, or empty when it is not known.
    pub role_detail: String,
    /// What the row says. For a step this is one line, and for an open step two.
    pub text: String,
    /// The person's own message, which is drawn on the other side of the column.
    pub mine: bool,
    /// A step: an indented line rather than a bubble.
    pub step: bool,
    /// A group's header: one line that folds or unfolds the calls under it.
    pub header: bool,
    /// The group this row belongs to or toggles.
    pub group: i32,
    /// The source message index in the history: the message a said row came from, the call a step
    /// came from, or `-1` for a group header.
    pub index: i32,
    /// The sender recorded on the source message, or empty when the row has none.
    pub sender: String,
    /// The mailbox thread recorded on the source message, or empty when it has none.
    pub thread_id: String,
    /// The source message timestamp in Unix seconds, or `0` when the row has none.
    pub created_at: i64,
    /// The source message time formatted as a short local clock, or empty when none is stored.
    pub time: String,
    /// The renderable blocks of a said message; empty for a step or group header.
    pub blocks: Vec<Block>,
}

/// One match found in a transcript or a stored conversation, with a bounded excerpt.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SearchMatch {
    /// The message index in the searched list.
    pub index: usize,
    /// The source index of the user turn that owns the match.
    pub turn_index: usize,
    /// The readable speaker label for the match.
    pub role: String,
    /// A short excerpt around the match, with ellipses when the text was clipped.
    pub excerpt: String,
}

/// One user turn in the compact conversation outline.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutlineEntry {
    /// The source message index of the user turn.
    pub index: usize,
    /// A one-line preview of the question.
    pub label: String,
    /// The turn's local clock time, or empty when no timestamp is stored.
    pub time: String,
}

/// A call as it is stored in the conversation.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Deserialize, serde::Serialize)]
pub struct Step {
    /// The tool's name.
    pub tool: String,
    /// Its arguments, drawn as a person reads them.
    pub action: String,
    /// `allowed` or `refused`.
    pub decision: String,
}

/// Turns one message body into safe renderable blocks.
///
/// The parser understands paragraphs and plain lines, fenced code blocks with an optional language,
/// list and quote lines, and headings. Inline Markdown is reduced to readable text: emphasis markers
/// are removed, inline code keeps its content without the backticks, and a link becomes
/// `label (url)`. HTML is never interpreted: a tag stays literal text in the block.
#[must_use]
pub fn parse(content: &str) -> Vec<Block> {
    let lines: Vec<&str> = content.lines().collect();
    let mut blocks = Vec::new();
    let mut text: Vec<String> = Vec::new();
    let mut quote: Vec<String> = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let line = lines[index];
        let trimmed = line.trim_start();
        if let Some((fence, fence_len, info)) = fence_open(trimmed) {
            flush_text(&mut blocks, &mut text);
            flush_quote(&mut blocks, &mut quote);
            let language = info.trim().to_owned();
            let mut code_lines = Vec::new();
            index += 1;
            while index < lines.len() {
                let candidate = lines[index].trim_start();
                if is_fence_close(candidate, fence, fence_len) {
                    index += 1;
                    break;
                }
                code_lines.push(lines[index]);
                index += 1;
            }
            blocks.push(Block::Code {
                language,
                code: code_lines.join("\n"),
            });
            continue;
        }
        if trimmed.is_empty() {
            flush_text(&mut blocks, &mut text);
            flush_quote(&mut blocks, &mut quote);
            index += 1;
            continue;
        }
        if trimmed.starts_with('>') {
            flush_text(&mut blocks, &mut text);
            let quoted = trimmed.trim_start_matches('>');
            let quoted = quoted.strip_prefix(' ').unwrap_or(quoted);
            quote.push(format!("\u{2502} {}", reduce_inline(quoted.trim_end())));
            index += 1;
            continue;
        }
        flush_quote(&mut blocks, &mut quote);
        if let Some(attached) = trimmed.strip_prefix("attached: ") {
            flush_text(&mut blocks, &mut text);
            let names = attached
                .split(',')
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .collect::<Vec<_>>()
                .join(", ");
            if !names.is_empty() {
                blocks.push(Block::Attachments(names));
                index += 1;
                continue;
            }
        }
        if let Some(item) = list_item(trimmed) {
            flush_text(&mut blocks, &mut text);
            blocks.push(Block::List(reduce_inline(&item)));
            index += 1;
            continue;
        }
        if let Some(heading) = heading(trimmed) {
            flush_text(&mut blocks, &mut text);
            blocks.push(Block::Text(reduce_inline(heading)));
            index += 1;
            continue;
        }
        if let Some((label, url)) = standalone_link(trimmed) {
            flush_text(&mut blocks, &mut text);
            blocks.push(Block::Link { label, url });
            index += 1;
            continue;
        }
        text.push(reduce_inline(line.trim_end()));
        index += 1;
    }
    flush_text(&mut blocks, &mut text);
    flush_quote(&mut blocks, &mut quote);
    blocks
}

/// The plain fallback text for a message's blocks, used where one string is needed.
#[must_use]
pub fn rendered_text(blocks: &[Block]) -> String {
    blocks
        .iter()
        .map(Block::rendered_text)
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Opens a fenced code block: three or more backticks or tildes at the start of a trimmed line.
fn fence_open(trimmed: &str) -> Option<(char, usize, &str)> {
    let fence = trimmed.chars().next()?;
    if fence != '`' && fence != '~' {
        return None;
    }
    let run = trimmed.chars().take_while(|ch| *ch == fence).count();
    if run < 3 {
        return None;
    }
    let info = trimmed.get(run..).unwrap_or_default();
    Some((fence, run, info))
}

/// True when a line closes a fence opened with `fence` repeated at least `len` times.
fn is_fence_close(trimmed: &str, fence: char, len: usize) -> bool {
    let run = trimmed.chars().take_while(|ch| *ch == fence).count();
    run >= len && trimmed.get(run..).unwrap_or_default().trim().is_empty()
}

fn flush_text(blocks: &mut Vec<Block>, text: &mut Vec<String>) {
    if text.is_empty() {
        return;
    }
    let joined = text.join("\n").trim().to_owned();
    text.clear();
    if !joined.is_empty() {
        blocks.push(Block::Text(joined));
    }
}

fn flush_quote(blocks: &mut Vec<Block>, quote: &mut Vec<String>) {
    if quote.is_empty() {
        return;
    }
    blocks.push(Block::Quote(quote.join("\n")));
    quote.clear();
}

/// Reads a Markdown list line into its readable form; a numbered list stays numbered.
fn list_item(trimmed: &str) -> Option<String> {
    for marker in ["- ", "* ", "+ "] {
        if let Some(rest) = trimmed.strip_prefix(marker) {
            let rest = rest.trim_start();
            return Some(if rest.is_empty() {
                "\u{2022}".to_owned()
            } else {
                format!("\u{2022} {rest}")
            });
        }
    }
    let digits = trimmed.chars().take_while(|ch| ch.is_ascii_digit()).count();
    if digits > 0 {
        let rest = trimmed.get(digits..).unwrap_or_default();
        if rest.starts_with(". ") || rest.starts_with(") ") {
            return Some(format!(
                "{}. {}",
                &trimmed[..digits],
                rest[2..].trim_start()
            ));
        }
    }
    None
}

/// Reads a Markdown ATX heading into its readable text.
fn heading(trimmed: &str) -> Option<&str> {
    let hashes = trimmed.chars().take_while(|ch| *ch == '#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = trimmed.get(hashes..)?;
    let rest = rest.strip_prefix(' ')?;
    Some(rest.trim())
}

/// Reduces inline Markdown to readable text, never interpreting HTML.
fn reduce_inline(text: &str) -> String {
    reduce_inline_depth(text, 0)
}

fn reduce_inline_depth(text: &str, depth: usize) -> String {
    if depth > 8 {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' => {
                if i + 1 < chars.len() && chars[i + 1].is_ascii_punctuation() {
                    out.push(chars[i + 1]);
                    i += 2;
                } else {
                    out.push('\\');
                    i += 1;
                }
            }
            '`' => {
                let run = count_run(&chars, i, '`');
                if let Some(close) = find_run(&chars, i + run, '`', run) {
                    let inner: String = chars[i + run..close].iter().collect();
                    out.push_str(&inner);
                    i = close + run;
                } else {
                    for _ in 0..run {
                        out.push('`');
                    }
                    i += run;
                }
            }
            '!' | '[' => {
                if let Some((label, url, next)) = link_at(&chars, i, depth) {
                    if label.is_empty() {
                        out.push_str(&url);
                    } else if url.is_empty() || label == url {
                        out.push_str(&label);
                    } else {
                        out.push_str(&label);
                        out.push_str(" (");
                        out.push_str(&url);
                        out.push(')');
                    }
                    i = next;
                } else {
                    out.push(chars[i]);
                    i += 1;
                }
            }
            '*' | '_' | '~' => {
                if let Some((inner, next)) = emphasis_at(&chars, i, depth) {
                    out.push_str(&inner);
                    i = next;
                } else {
                    out.push(chars[i]);
                    i += 1;
                }
            }
            ch => {
                out.push(ch);
                i += 1;
            }
        }
    }
    out
}

fn count_run(chars: &[char], start: usize, marker: char) -> usize {
    chars[start..]
        .iter()
        .take_while(|ch| **ch == marker)
        .count()
}

fn find_run(chars: &[char], from: usize, marker: char, len: usize) -> Option<usize> {
    let mut i = from;
    while i + len <= chars.len() {
        if chars[i] == marker && count_run(chars, i, marker) >= len {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// True when a link may leave the window: an HTTP, HTTPS, or mailto URL with no control characters.
#[must_use]
pub fn safe_link_url(url: &str) -> bool {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
}

/// Reads a line that is one safe Markdown or angle-bracket link and nothing else.
fn standalone_link(trimmed: &str) -> Option<(String, String)> {
    if let Some(inner) = trimmed.strip_prefix('<').and_then(|t| t.strip_suffix('>')) {
        let url = inner.trim();
        if safe_link_url(url) {
            return Some((url.to_owned(), url.to_owned()));
        }
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    let image = trimmed.starts_with("![");
    let (label, url, next) = link_at(&chars, 0, 0)?;
    if next != chars.len() || !safe_link_url(&url) {
        return None;
    }
    let label = if image {
        if label.is_empty() {
            "image".to_owned()
        } else {
            format!("image: {label}")
        }
    } else if label.is_empty() {
        url.clone()
    } else {
        label
    };
    Some((label, url))
}

fn link_at(chars: &[char], start: usize, depth: usize) -> Option<(String, String, usize)> {
    let open = if chars.get(start) == Some(&'!') {
        if chars.get(start + 1) == Some(&'[') {
            start + 1
        } else {
            return None;
        }
    } else if chars.get(start) == Some(&'[') {
        start
    } else {
        return None;
    };
    let mut label_end = open + 1;
    let mut bracket = 0usize;
    while label_end < chars.len() {
        match chars[label_end] {
            '\\' => label_end += 2,
            '[' => {
                bracket += 1;
                label_end += 1;
            }
            ']' if bracket > 0 => {
                bracket -= 1;
                label_end += 1;
            }
            ']' => break,
            _ => label_end += 1,
        }
    }
    if chars.get(label_end) != Some(&']') || chars.get(label_end + 1) != Some(&'(') {
        return None;
    }
    let url_start = label_end + 2;
    let mut url_end = url_start;
    let mut paren = 0usize;
    while url_end < chars.len() {
        match chars[url_end] {
            '\\' => url_end += 2,
            '(' => {
                paren += 1;
                url_end += 1;
            }
            ')' if paren > 0 => {
                paren -= 1;
                url_end += 1;
            }
            ')' => break,
            _ => url_end += 1,
        }
    }
    if chars.get(url_end) != Some(&')') {
        return None;
    }
    let label_raw: String = chars[open + 1..label_end].iter().collect();
    let url_raw: String = chars[url_start..url_end].iter().collect();
    let url = url_raw
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .to_owned();
    Some((reduce_inline_depth(&label_raw, depth + 1), url, url_end + 1))
}

fn emphasis_at(chars: &[char], start: usize, depth: usize) -> Option<(String, usize)> {
    let marker = chars[start];
    let len = if marker == '~' {
        if chars.get(start + 1) == Some(&'~') {
            2
        } else {
            return None;
        }
    } else if chars.get(start + 1) == Some(&marker) {
        2
    } else {
        1
    };
    if marker == '_' && len == 1 {
        let before = start.checked_sub(1).and_then(|i| chars.get(i)).copied();
        if before.is_some_and(|ch| ch.is_alphanumeric()) {
            return None;
        }
    }
    if chars.get(start + len).is_none_or(|ch| ch.is_whitespace()) {
        return None;
    }
    let mut i = start + len;
    while i + len <= chars.len() {
        if chars[i] == '\\' {
            i += 2;
            continue;
        }
        let matches_marker = chars[i..i + len].iter().all(|ch| *ch == marker);
        if matches_marker {
            let before = chars.get(i - 1).copied();
            let after = chars.get(i + len).copied();
            let closing_ok = !before.is_some_and(char::is_whitespace)
                && !(marker == '_' && len == 1 && after.is_some_and(|ch| ch.is_alphanumeric()));
            if closing_ok {
                let inner: String = chars[start + len..i].iter().collect();
                return Some((reduce_inline_depth(&inner, depth + 1), i + len));
            }
        }
        i += 1;
    }
    None
}

/// Formats a Unix timestamp as a short local clock, or empty when the row has no timestamp.
///
/// A row stored before timestamps existed has zero and draws no invented time.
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

/// Renders a conversation as a self-contained Markdown document.
///
/// The export carries what the transcript showed: the title, the bot and its role, every said
/// message with its sender and time, and tool calls as compact notes. It never includes hub
/// secrets, prompts, or hidden instructions because those are not in the history it is given.
#[must_use]
pub fn conversation_markdown(
    title: &str,
    bot: &str,
    bot_role: &str,
    history: &[ChatMessage],
) -> String {
    let mut out = String::new();
    let title = title.trim();
    out.push_str("# ");
    out.push_str(if title.is_empty() {
        "Conversation"
    } else {
        title
    });
    out.push_str("\n\n");
    if !bot.trim().is_empty() {
        out.push_str("- Bot: ");
        out.push_str(bot.trim());
        if !bot_role.trim().is_empty() {
            out.push_str(" (");
            out.push_str(bot_role.trim());
            out.push(')');
        }
        out.push('\n');
    }
    out.push('\n');
    for message in history {
        if message.role == CALL_ROLE {
            let step = decode(&message.content);
            let tool = if step.tool.trim().is_empty() {
                "tool"
            } else {
                step.tool.trim()
            };
            let action = step.action.trim();
            let decision = if step.decision.trim().is_empty() {
                "unknown"
            } else {
                step.decision.trim()
            };
            out.push_str(&format!("- `{tool}` {action} ({decision})\n"));
            continue;
        }
        if message.role != "user" && message.role != "assistant" {
            continue;
        }
        let speaker = if message.role == "user" {
            "You".to_owned()
        } else {
            let sender = message.sender.trim();
            if sender.is_empty() {
                if bot.trim().is_empty() {
                    "Assistant".to_owned()
                } else {
                    bot.trim().to_owned()
                }
            } else {
                sender.to_owned()
            }
        };
        let time = clock(message.created_at);
        out.push_str("## ");
        out.push_str(&speaker);
        if message.role == "assistant"
            && !bot_role.trim().is_empty()
            && (message.sender.trim().is_empty() || message.sender.trim() == bot.trim())
        {
            out.push_str(" (");
            out.push_str(bot_role.trim());
            out.push(')');
        }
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

/// Searches the current transcript for a case-insensitive query.
#[must_use]
pub fn search_messages(messages: &[ChatMessage], query: &str) -> Vec<SearchMatch> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut matches = Vec::new();
    let mut turn_index = 0usize;
    for (index, message) in messages.iter().enumerate() {
        if message.role == "user" {
            turn_index = index;
        }
        if message.role != "user" && message.role != "assistant" {
            continue;
        }
        if let Some(excerpt) = excerpt(&message.content, &needle) {
            let role = if message.role == "user" {
                "You".to_owned()
            } else if message.sender.trim().is_empty() {
                "Assistant".to_owned()
            } else {
                message.sender.trim().to_owned()
            };
            matches.push(SearchMatch {
                index,
                turn_index: if message.role == "user" {
                    index
                } else {
                    turn_index
                },
                role,
                excerpt,
            });
        }
    }
    matches
}

/// Searches one stored conversation's messages for a case-insensitive query.
#[must_use]
pub fn search_stored(messages: &[StoredMessage], query: &str) -> Vec<SearchMatch> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut matches = Vec::new();
    let mut turn_index = 0usize;
    for (index, message) in messages.iter().enumerate() {
        if message.role == "user" {
            turn_index = index;
        }
        if message.role != "user" && message.role != "assistant" {
            continue;
        }
        if let Some(excerpt) = excerpt(&message.content, &needle) {
            let role = if message.role == "user" {
                "You".to_owned()
            } else if message.sender.trim().is_empty() {
                "Assistant".to_owned()
            } else {
                message.sender.trim().to_owned()
            };
            matches.push(SearchMatch {
                index,
                turn_index: if message.role == "user" {
                    index
                } else {
                    turn_index
                },
                role,
                excerpt,
            });
        }
    }
    matches
}

/// A bounded excerpt around the first case-insensitive occurrence of `needle`.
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

/// Builds the compact outline of the person's turns.
#[must_use]
pub fn outline(messages: &[ChatMessage]) -> Vec<OutlineEntry> {
    messages
        .iter()
        .enumerate()
        .filter(|(_, message)| message.role == "user")
        .map(|(index, message)| {
            let blocks = parse(&message.content);
            let plain = rendered_text(&blocks);
            let joined = plain.split_whitespace().collect::<Vec<_>>().join(" ");
            OutlineEntry {
                index,
                label: if joined.is_empty() {
                    "(empty)".to_owned()
                } else {
                    clip(&joined)
                },
                time: clock(message.created_at),
            }
        })
        .collect()
}

/// The half-open source-message range of the user turn starting at `start`.
///
/// The range runs from the question through the calls and reply that follow it, stopping before the
/// next user question. `None` means `start` is not a user turn in this history.
#[must_use]
pub fn turn_range(messages: &[ChatMessage], start: usize) -> Option<(usize, usize)> {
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

/// Where the newest answer starts: the first call or reply after the last question.
///
/// A retry asks the question again and shows the new answer in place of the
/// old one. Both the request and the transcript cut here: what is re-sent is
/// the conversation up to the question, and what is replaced is everything the
/// answer added. A conversation that ends on a question with no answer has
/// nothing to replace, so this is its length.
#[must_use]
pub fn last_answer_start(messages: &[ChatMessage]) -> usize {
    let mut start = messages.len();
    while start > 0 {
        let role = messages[start - 1].role;
        if role == "assistant" || role == CALL_ROLE {
            start -= 1;
        } else {
            break;
        }
    }
    start
}

/// Turns a call into the text its message carries.
///
/// JSON rather than prose because the row can be drawn two ways — clipped and whole — and a message
/// that had already been cut to one line could not be opened again later.
#[must_use]
pub fn encode(step: &Step) -> String {
    serde_json::to_string(step).unwrap_or_default()
}

/// Reads a call back out of a message.
///
/// A message that will not parse is still shown, with its text as the action: a transcript that
/// dropped a row it did not understand would be one that loses work.
#[must_use]
pub fn decode(content: &str) -> Step {
    serde_json::from_str::<Step>(content).unwrap_or_else(|_| Step {
        tool: String::new(),
        action: content.to_owned(),
        decision: String::new(),
    })
}

/// Draws the history, with `open_groups` unfolded and `open_steps` shown whole.
///
/// This keeps the original single-assistant name for callers that predate bot identity. A window
/// that knows which bot is speaking calls [`rows_named`] instead.
#[must_use]
pub fn rows(
    messages: &[ChatMessage],
    open_groups: &BTreeSet<usize>,
    open_steps: &BTreeSet<usize>,
) -> Vec<Row> {
    rows_named(messages, "Aerie", open_groups, open_steps)
}

/// Draws the history with `assistant` as the label on every message the bot said.
///
/// A conversation is held with one bot, so the caller supplies its name. The moment a second bot
/// can speak in the same transcript, the name belongs on the message instead; this signature is the
/// smallest step that stops the window from calling every bot “Aerie”.
#[must_use]
pub fn rows_named(
    messages: &[ChatMessage],
    assistant: &str,
    open_groups: &BTreeSet<usize>,
    open_steps: &BTreeSet<usize>,
) -> Vec<Row> {
    rows_identified(messages, assistant, "", open_groups, open_steps)
}

/// Draws the history with the selected bot's role where it is known.
#[must_use]
pub fn rows_identified(
    messages: &[ChatMessage],
    assistant: &str,
    assistant_role: &str,
    open_groups: &BTreeSet<usize>,
    open_steps: &BTreeSet<usize>,
) -> Vec<Row> {
    let mut rows = Vec::with_capacity(messages.len());
    let mut group: i32 = -1;
    let mut index = 0;
    while index < messages.len() {
        let message = &messages[index];
        if message.role != CALL_ROLE {
            let mine = message.role == "user";
            let sender = message.sender.trim();
            let label = if mine {
                "You"
            } else if sender.is_empty() {
                assistant
            } else {
                sender
            };
            let role_detail = if mine {
                String::new()
            } else if sender.is_empty() || sender == assistant {
                assistant_role.to_owned()
            } else {
                String::new()
            };
            let blocks = parse(&message.content);
            rows.push(Row {
                role: label.to_owned(),
                role_detail,
                text: rendered_text(&blocks),
                mine,
                step: false,
                header: false,
                group: -1,
                index: as_index(index),
                sender: message.sender.clone(),
                thread_id: message.thread_id.clone(),
                created_at: message.created_at,
                time: clock(message.created_at),
                blocks,
            });
            index += 1;
            continue;
        }
        // One turn's calls are one group: the run of consecutive call messages is what folded.
        let end = messages[index..]
            .iter()
            .position(|message| message.role != CALL_ROLE)
            .map_or(messages.len(), |offset| index + offset);
        group += 1;
        let steps: Vec<(usize, Step)> = messages[index..end]
            .iter()
            .enumerate()
            .map(|(offset, message)| (index + offset, decode(&message.content)))
            .collect();
        let open = usize::try_from(group).is_ok_and(|index| open_groups.contains(&index));
        rows.push(Row {
            role: String::new(),
            role_detail: String::new(),
            text: header_text(&steps, open),
            mine: false,
            step: false,
            header: true,
            group,
            index: -1,
            sender: String::new(),
            thread_id: String::new(),
            created_at: 0,
            time: String::new(),
            blocks: Vec::new(),
        });
        if open {
            for (at, step) in steps {
                let whole = open_steps.contains(&at);
                rows.push(Row {
                    role: String::new(),
                    role_detail: String::new(),
                    text: step_text(&step, whole),
                    mine: false,
                    step: true,
                    header: false,
                    group,
                    index: as_index(at),
                    sender: String::new(),
                    thread_id: String::new(),
                    created_at: 0,
                    time: String::new(),
                    blocks: Vec::new(),
                });
            }
        }
        index = end;
    }
    rows
}

/// The one line a folded group shows: how many calls, how they ended, and which way to click.
fn header_text(steps: &[(usize, Step)], open: bool) -> String {
    let count = steps.len();
    let noun = if count == 1 { "step" } else { "steps" };
    let refused = steps
        .iter()
        .filter(|(_, step)| step.decision == "refused")
        .count();
    let mut text = format!(
        "{} {count} {noun}",
        if open { "\u{25be}" } else { "\u{25b8}" }
    );
    if refused > 0 {
        text.push_str(&format!(" \u{b7} {refused} refused"));
    }
    if open {
        text.push_str(" \u{b7} hide");
    }
    text
}

/// One step's line: clipped while folded, and the whole action on its own line once opened.
fn step_text(step: &Step, open: bool) -> String {
    let decision = match step.decision.as_str() {
        "refused" => "refused",
        "allowed" => "allowed",
        _ => "",
    };
    let head = [step.tool.as_str(), decision]
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" \u{b7} ");
    if open {
        if head.is_empty() {
            return step.action.clone();
        }
        if step.action.is_empty() {
            return head;
        }
        return format!("{head}\n{}", step.action);
    }
    let action = clip(&step.action);
    [head.as_str(), action.as_str()]
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join(" \u{b7} ")
}

/// Cuts an action to what fits on one line, on a character boundary.
fn clip(action: &str) -> String {
    if action.chars().count() <= CLIP {
        return action.to_owned();
    }
    let kept: String = action.chars().take(CLIP).collect();
    format!("{kept}\u{2026}")
}

/// A row index as the surface takes it, which is `int`.
fn as_index(value: usize) -> i32 {
    i32::try_from(value).unwrap_or(i32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(role: &'static str, content: &str) -> ChatMessage {
        ChatMessage {
            role,
            content: content.to_owned(),
            sender: String::new(),
            thread_id: String::new(),
            created_at: 0,
        }
    }

    fn step(tool: &str, action: &str, decision: &str) -> ChatMessage {
        said(
            CALL_ROLE,
            &encode(&Step {
                tool: tool.to_owned(),
                action: action.to_owned(),
                decision: decision.to_owned(),
            }),
        )
    }

    fn none() -> BTreeSet<usize> {
        BTreeSet::new()
    }

    fn open(indices: &[usize]) -> BTreeSet<usize> {
        indices.iter().copied().collect()
    }

    #[test]
    fn a_turn_that_called_nothing_draws_only_what_was_said() {
        let history = [said("user", "hello"), said("assistant", "hi")];
        let drawn = rows(&history, &none(), &none());
        assert_eq!(drawn.len(), 2);
        assert_eq!(drawn[0].role, "You");
        assert!(drawn[0].mine);
        assert_eq!(drawn[1].role, "Aerie");
        assert!(!drawn[1].mine);
        assert_eq!(
            drawn[0].index, 0,
            "a said row keeps its source message index"
        );
        assert_eq!(
            drawn[1].index, 1,
            "a said row keeps its source message index"
        );
        assert!(drawn.iter().all(|row| !row.header && !row.step));
    }

    #[test]
    fn a_turn_that_called_three_times_folds_into_one_line() {
        // The answer is what the person is waiting for; the steps are behind one line until asked for.
        let history = [
            said("user", "tidy up"),
            step("read_file", "notes.txt", "allowed"),
            step("run", "ls -1", "allowed"),
            step("write_file", "summary.txt", "refused"),
            said("assistant", "Two of three."),
        ];
        let drawn = rows(&history, &none(), &none());
        assert_eq!(drawn.len(), 3, "{drawn:#?}");
        assert_eq!(drawn[0].text, "tidy up");
        assert!(drawn[1].header);
        assert_eq!(drawn[1].text, "\u{25b8} 3 steps \u{b7} 1 refused");
        assert_eq!(drawn[1].group, 0);
        assert_eq!(drawn[2].text, "Two of three.");
        assert!(
            drawn.iter().all(|row| !row.step),
            "a folded group drew its steps"
        );
    }

    #[test]
    fn opening_a_group_shows_its_steps_in_the_order_they_ran() {
        let history = [
            step("read_file", "notes.txt", "allowed"),
            step("run", "ls -1", "allowed"),
            step("write_file", "summary.txt", "refused"),
            said("assistant", "done"),
        ];
        let drawn = rows(&history, &open(&[0]), &none());
        assert_eq!(drawn.len(), 5, "{drawn:#?}");
        assert!(drawn[0].header);
        assert_eq!(
            drawn[0].text,
            "\u{25be} 3 steps \u{b7} 1 refused \u{b7} hide"
        );
        assert_eq!(drawn[1].text, "read_file \u{b7} allowed \u{b7} notes.txt");
        assert_eq!(drawn[2].text, "run \u{b7} allowed \u{b7} ls -1");
        assert_eq!(
            drawn[3].text,
            "write_file \u{b7} refused \u{b7} summary.txt"
        );
        assert_eq!(drawn[0].index, -1, "a group header names no message");
        assert_eq!(drawn[3].index, 2, "a step can name its own message");
        assert_eq!(drawn[4].text, "done");
        assert_eq!(drawn[4].index, 3, "the answer names its source message");
    }

    #[test]
    fn one_step_is_one_step_and_an_open_group_is_told_so() {
        let history = [
            step("read_file", "a.txt", "allowed"),
            said("assistant", "read"),
        ];
        let folded = rows(&history, &none(), &none());
        assert_eq!(folded[0].text, "\u{25b8} 1 step");
        let opened = rows(&history, &open(&[0]), &none());
        assert_eq!(opened[0].text, "\u{25be} 1 step \u{b7} hide");
    }

    #[test]
    fn two_turns_are_two_groups_and_open_independently() {
        let history = [
            step("read_file", "a.txt", "allowed"),
            said("assistant", "one"),
            step("run", "ls", "allowed"),
            step("run", "pwd", "allowed"),
            said("assistant", "two"),
        ];
        let drawn = rows(&history, &open(&[1]), &none());
        let headers: Vec<(i32, &str)> = drawn
            .iter()
            .filter(|row| row.header)
            .map(|row| (row.group, row.text.as_str()))
            .collect();
        assert_eq!(
            headers,
            vec![(0, "\u{25b8} 1 step"), (1, "\u{25be} 2 steps \u{b7} hide")],
            "the second group opened and the first stayed shut"
        );
        // Only the open group's steps are drawn.
        let steps: Vec<&str> = drawn
            .iter()
            .filter(|row| row.step)
            .map(|row| row.text.as_str())
            .collect();
        assert_eq!(
            steps,
            vec![
                "run \u{b7} allowed \u{b7} ls",
                "run \u{b7} allowed \u{b7} pwd"
            ]
        );
    }

    #[test]
    fn a_long_action_is_clipped_until_it_is_opened() {
        // An argv can be a paragraph. Folded, it is one line; opened, it is the whole thing, because
        // a person who asked to see it asked to see it.
        let action = format!("ffmpeg {} -o out.mp4", "-i in.mkv ".repeat(20));
        let history = [step("run", &action, "allowed"), said("assistant", "done")];
        let drawn = rows(&history, &open(&[0]), &none());
        let folded = &drawn[1].text;
        assert!(
            folded.starts_with("run \u{b7} allowed \u{b7} ffmpeg"),
            "{folded}"
        );
        assert!(folded.ends_with('\u{2026}'), "{folded}");
        assert_eq!(
            folded.chars().count(),
            "run \u{b7} allowed \u{b7} ".chars().count() + CLIP + 1
        );

        let drawn = rows(&history, &open(&[0]), &open(&[0]));
        assert_eq!(drawn[1].text, format!("run \u{b7} allowed\n{action}"));
    }

    #[test]
    fn a_step_of_unknown_shape_is_shown_rather_than_dropped() {
        // A row the window cannot parse is still work that happened, and losing it would be worse
        // than drawing it plainly.
        let history = [said(CALL_ROLE, "not json at all"), said("assistant", "hm")];
        let folded = rows(&history, &none(), &none());
        assert_eq!(folded[0].text, "\u{25b8} 1 step");
        let drawn = rows(&history, &open(&[0]), &none());
        assert_eq!(drawn[1].text, "not json at all");
    }

    #[test]
    fn a_decision_the_window_does_not_know_is_left_out_rather_than_invented() {
        let history = [said(
            CALL_ROLE,
            &encode(&Step {
                tool: "run".to_owned(),
                action: "ls".to_owned(),
                decision: "pending".to_owned(),
            }),
        )];
        let drawn = rows(&history, &open(&[0]), &none());
        assert_eq!(drawn[1].text, "run \u{b7} ls");
    }

    #[test]
    fn a_call_round_trips_through_its_message() {
        let step = Step {
            tool: "write_file".to_owned(),
            action: "notes.txt".to_owned(),
            decision: "refused".to_owned(),
        };
        assert_eq!(decode(&encode(&step)), step);
    }

    #[test]
    fn a_clip_lands_on_a_character_boundary() {
        // A cut in the middle of a multi-byte character is a row that panics or prints a replacement
        // glyph; either way it is wrong.
        let action = "\u{e9}".repeat(CLIP + 10);
        let clipped = clip(&action);
        assert_eq!(clipped.chars().count(), CLIP + 1);
        assert!(clipped.ends_with('\u{2026}'));
        assert_eq!(clip("short"), "short");
    }

    #[test]
    fn a_second_bot_is_named_in_the_transcript() {
        let history = [said("assistant", "the artefact is clean")];
        let drawn = rows_named(&history, "Reviewer", &none(), &none());
        assert_eq!(drawn[0].role, "Reviewer");
    }

    #[test]
    fn a_row_keeps_the_sender_and_thread_metadata_from_its_message() {
        let message = ChatMessage {
            role: "assistant",
            content: "the artefact is clean".to_owned(),
            sender: "Reviewer".to_owned(),
            thread_id: "thread-7".to_owned(),
            created_at: 0,
        };
        let drawn = rows_named(&[message], "Aerie", &none(), &none());
        assert_eq!(drawn[0].role, "Reviewer", "the sender names the row");
        assert_eq!(drawn[0].sender, "Reviewer");
        assert_eq!(drawn[0].thread_id, "thread-7");
        let legacy = rows_named(&[said("assistant", "hi")], "Aerie", &none(), &none());
        assert!(legacy[0].sender.is_empty());
        assert!(legacy[0].thread_id.is_empty());
        assert_eq!(
            legacy[0].role, "Aerie",
            "an older row still uses the selected bot"
        );
    }

    #[test]
    fn a_retry_replaces_the_calls_and_the_answer_after_the_question() {
        let history = [
            said("user", "what failed?"),
            step("run", "cargo test", "allowed"),
            said("assistant", "two tests"),
        ];
        assert_eq!(last_answer_start(&history), 1);

        // A conversation with a second question has a second answer to replace,
        // and the first one stays where it is.
        let mut history = history.to_vec();
        history.push(said("user", "and then?"));
        history.push(said("assistant", "one test"));
        assert_eq!(last_answer_start(&history), 4);

        // A question waiting for its answer has nothing to replace.
        let waiting = [said("user", "what failed?")];
        assert_eq!(last_answer_start(&waiting), 1);
        assert_eq!(last_answer_start(&[]), 0);
    }
    #[test]
    fn a_message_parses_into_safe_blocks_and_never_interprets_html() {
        let blocks = parse(concat!(
            "Intro with **bold**, *italic*, `inline`, and [docs](https://example.com/a).\n\n",
            "```rust\n",
            "fn main() {\n",
            "    let raw = \"**not emphasis**\";\n",
            "}\n",
            "```\n\n",
            "<script>alert(1)</script> stays literal\n\n",
            "- one\n* two\n1. three\n\n",
            "> quoted\n> more\n\n",
            "# Heading",
        ));
        assert_eq!(
            blocks[0],
            Block::Text(
                "Intro with bold, italic, inline, and docs (https://example.com/a).".to_owned()
            )
        );
        assert_eq!(
            blocks[1],
            Block::Code {
                language: "rust".to_owned(),
                code: "fn main() {\n    let raw = \"**not emphasis**\";\n}".to_owned(),
            }
        );
        assert_eq!(
            blocks[2],
            Block::Text("<script>alert(1)</script> stays literal".to_owned()),
            "HTML is text, never markup"
        );
        assert_eq!(blocks[3], Block::List("\u{2022} one".to_owned()));
        assert_eq!(blocks[4], Block::List("\u{2022} two".to_owned()));
        assert_eq!(blocks[5], Block::List("1. three".to_owned()));
        assert_eq!(
            blocks[6],
            Block::Quote("\u{2502} quoted\n\u{2502} more".to_owned())
        );
        assert_eq!(blocks[7], Block::Text("Heading".to_owned()));
    }

    #[test]
    fn an_unclosed_fence_keeps_its_code_rather_than_dropping_work() {
        let blocks = parse("before\n~~~\nplain `code` **raw**");
        assert_eq!(blocks[0], Block::Text("before".to_owned()));
        assert_eq!(
            blocks[1],
            Block::Code {
                language: String::new(),
                code: "plain `code` **raw**".to_owned(),
            }
        );
    }

    #[test]
    fn snake_case_and_escaped_markers_stay_readable() {
        assert_eq!(
            parse("snake_case_name"),
            vec![Block::Text("snake_case_name".to_owned())]
        );
        assert_eq!(
            parse("\\*not emphasis\\*"),
            vec![Block::Text("*not emphasis*".to_owned())]
        );
        assert_eq!(
            parse("a \u{2022} b"),
            vec![Block::Text("a \u{2022} b".to_owned())]
        );
    }

    #[test]
    fn a_row_carries_its_timestamp_identity_and_blocks() {
        let mut message = said("assistant", "**done**\n\n```sh\nls\n```");
        message.created_at = 1_700_000_000;
        let drawn = rows_identified(&[message], "Aerie", "Planner", &none(), &none());
        assert_eq!(drawn.len(), 1);
        assert_eq!(drawn[0].role, "Aerie");
        assert_eq!(drawn[0].role_detail, "Planner");
        assert_eq!(drawn[0].created_at, 1_700_000_000);
        assert_eq!(drawn[0].time.len(), 5, "a local HH:MM clock");
        assert!(drawn[0].time.contains(':'));
        assert_eq!(
            drawn[0].blocks.len(),
            2,
            "text then code: {:#?}",
            drawn[0].blocks
        );
        assert_eq!(drawn[0].blocks[0], Block::Text("done".to_owned()));
        assert!(drawn[0].blocks[1].is_code());

        let old = said("assistant", "older row");
        let drawn = rows_named(&[old], "Aerie", &none(), &none());
        assert_eq!(drawn[0].created_at, 0);
        assert_eq!(drawn[0].time, "", "an old row gets no invented time");
    }

    #[test]
    fn a_transcript_search_finds_matches_in_real_turns_and_skips_tool_metadata() {
        let mut answer = said("assistant", "The widget is ready.");
        answer.sender = "Reviewer".to_owned();
        let history = [
            said("user", "First question?"),
            step("run", "widget --check", "allowed"),
            answer,
            said("user", "Second question?"),
            said("assistant", "Another WIDGET appeared."),
        ];
        let matches = search_messages(&history, "widget");
        assert_eq!(matches.len(), 2, "{matches:#?}");
        assert_eq!(matches[0].index, 2);
        assert_eq!(matches[0].turn_index, 0);
        assert_eq!(matches[0].role, "Reviewer");
        assert!(
            matches[0].excerpt.contains("widget"),
            "{}",
            matches[0].excerpt
        );
        assert_eq!(matches[1].index, 4);
        assert_eq!(matches[1].turn_index, 3);
        assert!(search_messages(&history, "  ").is_empty());
        assert!(search_messages(&history, "absent").is_empty());
    }

    #[test]
    fn a_stored_conversation_search_uses_its_messages_and_sender() {
        let messages = [
            StoredMessage {
                role: "user".to_owned(),
                content: "Find the release notes".to_owned(),
                sender: String::new(),
                thread_id: String::new(),
                created_at: 10,
            },
            StoredMessage {
                role: "assistant".to_owned(),
                content: "The notes mention the widget.".to_owned(),
                sender: "Planner".to_owned(),
                thread_id: "t-1".to_owned(),
                created_at: 11,
            },
        ];
        let hits = search_stored(&messages, "widget");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].index, 1);
        assert_eq!(hits[0].turn_index, 0);
        assert_eq!(hits[0].role, "Planner");
        assert!(hits[0].excerpt.contains("widget"));
    }

    #[test]
    fn the_outline_lists_user_turns_and_their_time() {
        let mut first = said("user", "First question about release notes");
        first.created_at = 1_700_000_000;
        let history = [
            first,
            said("assistant", "answer"),
            said("user", "Second question"),
        ];
        let entries = outline(&history);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].index, 0);
        assert_eq!(entries[0].label, "First question about release notes");
        assert_eq!(entries[0].time.len(), 5);
        assert_eq!(entries[1].index, 2);
        assert_eq!(entries[1].label, "Second question");
        assert_eq!(entries[1].time, "");
    }

    #[test]
    fn a_turn_range_runs_from_the_question_to_the_next_question() {
        let history = [
            said("user", "one"),
            said("assistant", "a"),
            said("user", "two"),
            step("run", "ls", "allowed"),
            said("assistant", "b"),
        ];
        assert_eq!(turn_range(&history, 0), Some((0, 2)));
        assert_eq!(turn_range(&history, 2), Some((2, 5)));
        assert_eq!(turn_range(&history, 1), None);
        assert_eq!(turn_range(&history, 99), None);
    }

    #[test]
    fn safe_links_become_blocks_and_unsafe_schemes_stay_text() {
        assert!(safe_link_url("https://example.test/a?b=1"));
        assert!(safe_link_url("mailto:ada@example.test"));
        assert!(!safe_link_url("javascript:alert(1)"));
        assert!(!safe_link_url("file:///etc/passwd"));
        assert!(!safe_link_url("data:text/html,hi"));
        assert!(!safe_link_url("https://example.test/a\nb"));

        assert_eq!(
            parse("[release notes](https://example.test/notes)"),
            vec![Block::Link {
                label: "release notes".to_owned(),
                url: "https://example.test/notes".to_owned(),
            }]
        );
        assert_eq!(
            parse("<https://example.test/guide>"),
            vec![Block::Link {
                label: "https://example.test/guide".to_owned(),
                url: "https://example.test/guide".to_owned(),
            }]
        );
        assert_eq!(
            parse("![chart](https://example.test/chart.png)"),
            vec![Block::Link {
                label: "image: chart".to_owned(),
                url: "https://example.test/chart.png".to_owned(),
            }]
        );
        let unsafe_link = parse("[run](javascript:alert(1))");
        assert!(
            !unsafe_link
                .iter()
                .any(|block| matches!(block, Block::Link { .. })),
            "an unsafe scheme never becomes a link block: {unsafe_link:#?}"
        );
        // A link inside a sentence stays readable prose, not a clickable row.
        let prose = parse("see [docs](https://example.test) for more");
        assert!(
            !prose
                .iter()
                .any(|block| matches!(block, Block::Link { .. })),
            "{prose:#?}"
        );
    }

    #[test]
    fn a_conversation_exports_as_readable_markdown_with_steps_and_roles() {
        let mut question = said("user", "Why did the build fail?");
        question.created_at = 1_700_000_000;
        let mut answer = said("assistant", "The test read one socket segment.");
        answer.created_at = 1_700_000_060;
        let history = [
            question,
            step("run", "cargo test --test settings", "allowed"),
            answer,
        ];
        let markdown = conversation_markdown("Build failure", "Reviewer", "Planner", &history);
        assert!(markdown.starts_with("# Build failure\n\n- Bot: Reviewer (Planner)\n\n"));
        assert!(markdown.contains("## You · "), "{markdown}");
        assert!(markdown.contains("Why did the build fail?"), "{markdown}");
        assert!(
            markdown.contains("- `run` cargo test --test settings (allowed)"),
            "{markdown}"
        );
        assert!(
            markdown.contains("## Reviewer (Planner) · "),
            "the bot role and time are named: {markdown}"
        );
        assert!(
            markdown.contains("The test read one socket segment."),
            "{markdown}"
        );
        assert!(markdown.ends_with('\n'));

        let unnamed = conversation_markdown("", "", "", &[]);
        assert_eq!(unnamed, "# Conversation\n");
    }

    #[test]
    fn a_streamed_answer_with_a_link_and_code_parses_into_three_blocks() {
        let blocks = parse(concat!(
            "Hello from the local mock provider. This answer streams one chunk at a time.\n\n",
            "[local docs](https://example.test/aerie)\n\n",
            "```text\n",
            "stream-ok\n",
            "```",
        ));
        assert_eq!(
            blocks,
            vec![
                Block::Text(
                    "Hello from the local mock provider. This answer streams one chunk at a time."
                        .to_owned()
                ),
                Block::Link {
                    label: "local docs".to_owned(),
                    url: "https://example.test/aerie".to_owned(),
                },
                Block::Code {
                    language: "text".to_owned(),
                    code: "stream-ok".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn the_composer_attachment_note_becomes_an_attached_block() {
        assert_eq!(
            parse("summarise this\n\nattached: notes.txt, build.log"),
            vec![
                Block::Text("summarise this".to_owned()),
                Block::Attachments("notes.txt, build.log".to_owned()),
            ]
        );
        assert_eq!(
            parse("attached: "),
            vec![Block::Text("attached:".to_owned())],
            "an empty note is not an attachment block"
        );
    }
}
