//! Mailbox threads for the Context panel.
//!
//! The mailbox is an envelope list; a thread is that list grouped by `thread_id` and ordered as a
//! conversation. This module is deliberately free of Slint: a test can group messages, check the
//! sender's identity, and know which side a bubble belongs on without a window.
//!
//! The rules are the product's, not an invention here:
//!
//! - A person is on the right and a bot is on the left. The side is decided by the hub's `origin`
//!   stamp, never by what the body says about itself.
//! - A `handoff` is a centred capsule, because it is a transition between two bots rather than a
//!   turn by either one.
//! - `kind`, `origin`, `from`, `to`, and the time are words in the bubble. Colour only reinforces.

use crate::hub::MessageInfo;

/// The recipient name that means the person in front of the hub.
const HUMAN: &str = aerie_store::mailbox::HUMAN;

/// How many messages a mailbox thread may hold before Context → Messages folds it to one line.
pub const LONG_THREAD_MESSAGES: usize = 6;

/// Who wrote a message, as the hub witnessed it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Author {
    /// The person in the window.
    Human,
    /// A bot's tool call.
    Bot,
    /// The hub or a trigger.
    System,
}

impl Author {
    /// Parses a sender from the sender name and the hub's origin stamp.
    ///
    /// The origin wins: a body that claims to be the human is still a bot message when the hub
    /// stamped it `bot`, and an older row with no origin falls back to the sender's name.
    #[must_use]
    pub fn parse(from: &str, origin: &str) -> Self {
        match origin {
            "human" => Self::Human,
            "system" | "trigger" => Self::System,
            "bot" => Self::Bot,
            _ if from == HUMAN => Self::Human,
            _ => Self::Bot,
        }
    }

    /// The word a bubble shows for this author.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Human => "you",
            Self::Bot => "bot",
            Self::System => "system",
        }
    }
}

/// Where a message's bubble sits in the thread.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Side {
    /// A bot speaks on the left.
    Left,
    /// The person speaks on the right.
    Right,
    /// A handoff is a capsule between the two ends.
    Centre,
}

impl Side {
    /// The value the Slint model carries.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Centre => "centre",
        }
    }
}

/// The side a message belongs on: handoff centred, person right, a bot left.
#[must_use]
pub fn side(message: &MessageInfo) -> Side {
    if message.kind == "handoff" {
        return Side::Centre;
    }
    match Author::parse(&message.from, &message.origin) {
        Author::Human => Side::Right,
        Author::Bot | Author::System => Side::Left,
    }
}

/// True when a message asks for a human decision rather than only informing.
#[must_use]
pub fn needs_decision(message: &MessageInfo) -> bool {
    message.kind == "escalation"
}

/// A relative time, because the thread sits beside a conversation and a wall clock without a date
/// would be ambiguous across days.
#[must_use]
pub fn age(created_at: i64, now: i64) -> String {
    let seconds = now.saturating_sub(created_at).max(0);
    match seconds {
        0..=59 => "just now".to_owned(),
        60..=3599 => format!("{} min ago", seconds / 60),
        3600..=86_399 => format!("{} h ago", seconds / 3600),
        _ => format!("{} d ago", seconds / 86_400),
    }
}

/// One thread: its identifier, the names in it, and its messages oldest first.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Thread {
    /// The mailbox's `thread_id`.
    pub id: String,
    /// Every distinct sender and recipient, in first-seen order.
    pub participants: Vec<String>,
    /// The most recent message's time.
    pub latest: i64,
    /// The messages, oldest first.
    pub messages: Vec<MessageInfo>,
}

impl Thread {
    /// The names in the thread, with the person drawn as `you` and the ends joined by an arrow.
    #[must_use]
    pub fn title(&self) -> String {
        let names: Vec<&str> = self
            .participants
            .iter()
            .map(|name| if name == HUMAN { "you" } else { name.as_str() })
            .collect();
        match names.as_slice() {
            [] => "thread".to_owned(),
            [one] => (*one).to_owned(),
            _ => names.join(" \u{2194} "),
        }
    }

    /// A compact line for the thread picker: how many messages, and how long ago the last one was.
    #[must_use]
    pub fn detail(&self, now: i64) -> String {
        let count = self.messages.len();
        let noun = if count == 1 { "message" } else { "messages" };
        format!("{count} {noun} \u{b7} {}", age(self.latest, now))
    }

    /// True when the thread is long enough to start folded in Context → Messages.
    #[must_use]
    pub fn is_long(&self) -> bool {
        self.messages.len() > LONG_THREAD_MESSAGES
    }

    /// The one-line summary of a folded thread, naming the real parties.
    #[must_use]
    pub fn summary_line(&self) -> String {
        let count = self.messages.len();
        let noun = if count == 1 { "message" } else { "messages" };
        let names: Vec<&str> = self
            .participants
            .iter()
            .map(|name| if name == HUMAN { "you" } else { name.as_str() })
            .collect();
        let parties = match names.as_slice() {
            [] => String::new(),
            [one] => format!(" with {one}"),
            [left, right] => format!(" between {left} and {right}"),
            many => {
                let (last, rest) = many.split_last().expect("two or more names");
                format!(" between {}, and {last}", rest.join(", "))
            }
        };
        format!("{count} {noun}{parties}")
    }
}

/// Groups a mailbox by `thread_id` and orders the groups by their latest message.
///
/// Messages inside a group are oldest first, so a thread reads as a conversation. A thread's order
/// is `created_at` and then `message_id`, which is stable when two messages share a second.
#[must_use]
pub fn groups(messages: &[MessageInfo]) -> Vec<Thread> {
    let mut grouped: Vec<Thread> = Vec::new();
    for message in messages {
        let index = grouped
            .iter()
            .position(|thread| thread.id == message.thread_id);
        let index = match index {
            Some(index) => index,
            None => {
                grouped.push(Thread {
                    id: message.thread_id.clone(),
                    ..Thread::default()
                });
                grouped.len() - 1
            }
        };
        let thread = &mut grouped[index];
        thread.latest = thread.latest.max(message.created_at);
        thread.messages.push(message.clone());
    }
    for thread in &mut grouped {
        sort_messages(&mut thread.messages);
        // The participants are named in the order the conversation first mentions them, not the
        // order the mailbox happened to return (which is newest first).
        thread.participants = participants(&thread.messages);
        if let Some(last) = thread.messages.last() {
            thread.latest = last.created_at.max(thread.latest);
        }
    }
    grouped.sort_by(|left, right| (right.latest, &right.id).cmp(&(left.latest, &left.id)));
    grouped
}

/// Orders one thread's messages oldest first, breaking a shared second by message identifier.
fn sort_messages(messages: &mut [MessageInfo]) {
    messages.sort_by(|left, right| {
        (left.created_at, &left.message_id).cmp(&(right.created_at, &right.message_id))
    });
}

/// Names the people in a thread once each, in the order the conversation first mentions them.
fn participants(messages: &[MessageInfo]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for message in messages {
        for name in [&message.from, &message.to] {
            if !name.is_empty() && !names.iter().any(|seen| seen == name) {
                names.push(name.clone());
            }
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(id: &str, thread: &str, from: &str, to: &str, at: i64) -> MessageInfo {
        MessageInfo {
            message_id: id.to_owned(),
            thread_id: thread.to_owned(),
            from: from.to_owned(),
            to: to.to_owned(),
            kind: "request".to_owned(),
            priority: "normal".to_owned(),
            origin: if from == HUMAN || to == HUMAN {
                "human".to_owned()
            } else {
                "bot".to_owned()
            },
            body: format!("body of {id}"),
            reply_to: String::new(),
            via: String::new(),
            visibility: "private".to_owned(),
            created_at: at,
            delivered_at: 0,
            read_at: 0,
        }
    }

    #[test]
    fn a_thread_groups_by_identifier_and_reads_oldest_first() {
        let rows = vec![
            message("m-2", "t-1", "Builder", "Planner", 20),
            message("m-1", "t-1", "Planner", "Builder", 10),
            message("m-3", "t-2", "Aerie", "human", 30),
        ];
        let grouped = groups(&rows);
        assert_eq!(grouped.len(), 2);
        assert_eq!(grouped[0].id, "t-2", "the newest thread is first");
        assert_eq!(grouped[1].id, "t-1");
        let ids: Vec<&str> = grouped[1]
            .messages
            .iter()
            .map(|row| row.message_id.as_str())
            .collect();
        assert_eq!(ids, ["m-1", "m-2"], "a conversation reads forwards");
        assert_eq!(grouped[1].title(), "Planner \u{2194} Builder");
        assert_eq!(grouped[0].title(), "Aerie \u{2194} you");
    }

    #[test]
    fn a_thread_keeps_one_participant_once_in_first_seen_order() {
        let rows = vec![
            message("m-1", "t-1", "Planner", "Builder", 1),
            message("m-2", "t-1", "Builder", "Planner", 2),
            message("m-3", "t-1", "Planner", "Builder", 3),
        ];
        let thread = groups(&rows).remove(0);
        assert_eq!(thread.participants, ["Planner", "Builder"]);
    }

    #[test]
    fn the_sender_is_parsed_from_the_hubs_origin_not_the_body() {
        assert_eq!(Author::parse("Aerie", "human"), Author::Human);
        assert_eq!(Author::parse("Aerie", "bot"), Author::Bot);
        assert_eq!(Author::parse("hub", "system"), Author::System);
        assert_eq!(Author::parse("cron", "trigger"), Author::System);
        // An old row without an origin falls back to the sender name.
        assert_eq!(Author::parse(HUMAN, ""), Author::Human);
        assert_eq!(Author::parse("Builder", ""), Author::Bot);
    }

    #[test]
    fn a_handoff_is_centred_and_a_person_is_on_the_right() {
        let mut handoff = message("m-1", "t-1", "Planner", "Builder", 1);
        handoff.kind = "handoff".to_owned();
        assert_eq!(side(&handoff), Side::Centre);
        assert_eq!(side(&message("m-2", "t-1", "Aerie", HUMAN, 2)), Side::Right);
        assert_eq!(
            side(&message("m-3", "t-1", "Aerie", "Builder", 3)),
            Side::Left
        );
    }

    #[test]
    fn only_an_escalation_asks_for_a_decision() {
        let mut escalation = message("m-1", "t-1", "Builder", HUMAN, 1);
        escalation.kind = "escalation".to_owned();
        assert!(needs_decision(&escalation));
        assert!(!needs_decision(&message("m-2", "t-1", "Builder", HUMAN, 2)));
    }

    #[test]
    fn a_long_thread_folds_to_a_summary_naming_its_parties() {
        let mut rows = Vec::new();
        for index in 0..7 {
            rows.push(message(
                &format!("m-{index}"),
                "t-1",
                if index % 2 == 0 { "Planner" } else { "Builder" },
                if index % 2 == 0 { "Builder" } else { "Planner" },
                10 + index,
            ));
        }
        let thread = groups(&rows).remove(0);
        assert!(thread.is_long(), "seven messages are folded");
        assert_eq!(
            thread.summary_line(),
            "7 messages between Planner and Builder"
        );

        let short = groups(&[message("m-1", "t-2", "Aerie", HUMAN, 1)]).remove(0);
        assert!(!short.is_long());
        assert_eq!(short.summary_line(), "1 message between Aerie and you");

        let one = groups(&[message("m-2", "t-3", "Builder", "Builder", 2)]).remove(0);
        assert_eq!(one.summary_line(), "1 message with Builder");
    }

    #[test]
    fn an_age_is_a_word_relative_to_now() {
        assert_eq!(age(1_000, 1_000), "just now");
        assert_eq!(age(1_000, 1_060), "1 min ago");
        assert_eq!(age(1_000, 1_000 + 7_200), "2 h ago");
        assert_eq!(age(1_000, 1_000 + 172_800), "2 d ago");
        // A clock that is behind still reads as now rather than a negative age.
        assert_eq!(age(2_000, 1_000), "just now");
    }
}
