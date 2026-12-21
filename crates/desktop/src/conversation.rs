//! The window's conversation keys and labels, without a window.
//!
//! A bot can hold more than one conversation, so the transcript map is keyed by
//! the bot **and** the stored conversation. Two conversations of one bot must
//! never share a key: the reply to one would be drawn in the other. These are
//! the pure parts of that rule, so a test can state it without a display.

/// The separator between a bot name and a conversation identifier.
///
/// A unit separator is not a character a bot name or an identifier contains, so
/// the two parts cannot run together into a third bot's key.
const SEPARATOR: char = '\u{1f}';

/// Returns the transcript key for one bot's conversation.
///
/// `None` is the unsaved conversation: the window has a transcript for a bot
/// before it has stored one, and that transcript still needs a key.
#[must_use]
pub fn key(bot: &str, conversation: Option<&str>) -> String {
    match conversation.filter(|id| !id.is_empty()) {
        Some(id) => format!("{bot}{SEPARATOR}{id}"),
        None => bot.to_owned(),
    }
}

/// Returns the subject of a stored title, without its bot prefix.
///
/// The hub stores `"<bot> · <subject>"`; a title without the separator is its
/// own subject, which is what an older conversation or a hand-written row
/// looks like.
#[must_use]
pub fn subject(title: &str) -> &str {
    title
        .split_once(" · ")
        .map_or(title.trim(), |(_, subject)| subject.trim())
}

/// A short line for one conversation in the history panel.
///
/// The count is a fact the store answered. The time is relative to `now`: a
/// date formatter would need a timezone and a dependency this window does not
/// have, and "2h ago" is the question a person asks of a recent list.
#[must_use]
pub fn detail(message_count: i64, updated_at: i64, now: i64) -> String {
    let count = message_count.max(0);
    let noun = if count == 1 { "message" } else { "messages" };
    format!("{count} {noun} · {}", ago(updated_at, now))
}

/// How long ago a Unix time was, in the shortest useful words.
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_conversations_of_one_bot_do_not_share_a_key() {
        let first = key("Aerie", Some("one"));
        let second = key("Aerie", Some("two"));
        assert_ne!(first, second);
        assert_ne!(first, key("Aerie", None));
        assert_ne!(first, key("Reviewer", Some("one")));
        // The unsaved transcript keeps the bot's own name, which is what the
        // queue and the first send already used.
        assert_eq!(key("Aerie", None), "Aerie");
        assert_eq!(key("Aerie", Some("")), "Aerie");
    }

    #[test]
    fn a_title_is_shown_without_its_bot_prefix() {
        assert_eq!(subject("Aerie · Release notes"), "Release notes");
        assert_eq!(subject("Aerie · a · b"), "a · b");
        assert_eq!(subject("Release notes"), "Release notes");
        assert_eq!(subject(" Aerie · spaced "), "spaced");
    }

    #[test]
    fn a_detail_names_the_count_and_the_time() {
        assert_eq!(detail(0, 100, 100), "0 messages · just now");
        assert_eq!(detail(1, 100, 160), "1 message · 1m ago");
        assert_eq!(detail(4, 100, 100 + 2 * 3_600), "4 messages · 2h ago");
        assert_eq!(detail(4, 100, 100 + 3 * 86_400), "4 messages · 3d ago");
        // A clock that moved backwards is not a negative age.
        assert_eq!(detail(2, 200, 100), "2 messages · just now");
    }
}
