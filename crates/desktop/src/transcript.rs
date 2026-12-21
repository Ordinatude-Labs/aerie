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

use crate::hub::ChatMessage;

/// The role a call's message carries. Not `user` and not `assistant`: it is what the assistant did,
/// and the send path strips it before a prompt goes out because the model already has the result.
pub const CALL_ROLE: &str = "tool";

/// How much of an action a collapsed step shows before it is cut with an ellipsis.
const CLIP: usize = 72;

/// One row of the transcript, as the surface draws it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Row {
    /// The label above the words: "You", the bot's name, or nothing for a step.
    pub role: String,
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
    let mut rows = Vec::with_capacity(messages.len());
    let mut group: i32 = -1;
    let mut index = 0;
    while index < messages.len() {
        let message = &messages[index];
        if message.role != CALL_ROLE {
            let mine = message.role == "user";
            let label = if mine {
                "You"
            } else if message.sender.trim().is_empty() {
                assistant
            } else {
                message.sender.trim()
            };
            rows.push(Row {
                role: label.to_owned(),
                text: message.content.clone(),
                mine,
                step: false,
                header: false,
                group: -1,
                index: as_index(index),
                sender: message.sender.clone(),
                thread_id: message.thread_id.clone(),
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
            text: header_text(&steps, open),
            mine: false,
            step: false,
            header: true,
            group,
            index: -1,
            sender: String::new(),
            thread_id: String::new(),
        });
        if open {
            for (at, step) in steps {
                let whole = open_steps.contains(&at);
                rows.push(Row {
                    role: String::new(),
                    text: step_text(&step, whole),
                    mine: false,
                    step: true,
                    header: false,
                    group,
                    index: as_index(at),
                    sender: String::new(),
                    thread_id: String::new(),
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
}
