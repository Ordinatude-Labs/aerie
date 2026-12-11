//! The risk class of each tool the assistant may call.
//!
//! A tool is not a command, so the argv classifier cannot answer for it: `read_file` and `run` are two
//! names with very different consequences, and a class has to be attached to the **name**. This is that
//! table, in one place, because a class that lived in the catalogue, the executor and the audit
//! separately would be three answers to one question.
//!
//! The rule behind the table is ADR 0044's: an action a **model** proposes is never self-authorising.
//!
//!   * **R0** — reading inside the bot's own container or workspace. Nothing outside it is touched.
//!   * **R1** — writing inside the workspace, or running a command in the container. The container is
//!     the boundary (ADR 0045), so these are the ordinary work and need no card.
//!   * **R2** — anything that leaves that boundary: a command on the host, a scheduled task that will
//!     run with nobody watching. These are asked about, whatever the bot's preference says about
//!     asking in general.
//!
//! A tool this table does not know is **R2**, not R0: an unknown name is a name nobody has thought
//! about, and the safe direction for a thing nobody has thought about is to ask.

use crate::risk::RiskClass;

/// Returns the risk class of one tool.
///
/// # Examples
///
/// ```
/// use aerie_policy::tools::{risk_of, Why};
/// let why = risk_of("run_host");
/// assert_eq!(why.class, aerie_policy::RiskClass::R2);
/// assert!(why.reason.contains("this machine"));
/// ```
#[must_use]
pub fn risk_of(tool: &str) -> Why {
    // A plugin tool is always R2 (ADR 0052). The host cannot see what an out-of-process server
    // does, so even a plugin that calls itself read-only is carded, and a name this table has
    // never seen must not be the only thing keeping that rule.
    if tool.starts_with("mcp__") {
        return Why {
            class: RiskClass::R2,
            reason: "calls a plugin tool the host does not control; every call is carded",
        };
    }
    match tool {
        // Inside the bot's own workspace, which is the one directory it was given.
        "read_file" | "list_files" => Why {
            class: RiskClass::R0,
            reason: "reads inside the bot's workspace",
        },
        // Inside the workspace, or inside the container: both are the bot's own box.
        "write_file" => Why {
            class: RiskClass::R1,
            reason: "writes inside the bot's workspace",
        },
        "run" => Why {
            class: RiskClass::R1,
            reason: "runs in the bot's own container",
        },
        // A subtask is one model call on a cheaper model: it touches nothing on the machine, writes no
        // file, and starts no job. It costs money like any model call, which the budget bounds, and it
        // is R1 because the design lets a bot delegate without a card when delegation is on.
        "run_subtask" => Why {
            class: RiskClass::R1,
            reason: "delegates one text task to a cheaper model",
        },
        // A proposal is a row a person answers. It moves nothing by itself, but it changes what a
        // person is asked to decide, so it is recorded like any other write inside the installation.
        "propose_project_switch" => Why {
            class: RiskClass::R1,
            reason: "asks a person to move work to another project",
        },
        // Outside the box, and work that runs with nobody watching.
        "run_host" => Why {
            class: RiskClass::R2,
            reason: "runs on this machine, outside the bot's container",
        },
        "schedule_create" => Why {
            class: RiskClass::R2,
            reason: "creates work that runs later with nobody watching",
        },
        "routine_create" => Why {
            class: RiskClass::R2,
            reason: "creates a routine that fires the assistant later with nobody watching",
        },
        // A manage call can pause, resume, or remove unattended work. The name's class is the
        // destructive one, and `cronjob_risk` lowers it to R1 only for a list, which is a read of
        // the bot's own rows. A reader must not mistake the name's floor for the list's class.
        "cronjob_manage" => cronjob_risk(""),
        // Reading the schedule list is a read of the bot's own rows.
        "schedule_list" => Why {
            class: RiskClass::R0,
            reason: "reads the bot's own scheduled tasks",
        },
        // Memory is the bot's own rows too, and a recall only reads them. It is R0 even though the
        // result reaches a model, because what leaves the box is already governed by the
        // conversation's memory switch — and a class is about what the call touches, not about where
        // its answer is later quoted.
        "recall" => Why {
            class: RiskClass::R0,
            reason: "reads the bot's own memory entries",
        },
        // Remembering and forgetting change what the bot will say in a later conversation, which is a
        // write with nobody watching that conversation. `remember` also goes through the gate: the
        // tool asks for a card even though R1 does not require one.
        "remember" => Why {
            class: RiskClass::R1,
            reason: "writes a memory entry the bot will see in later conversations",
        },
        "forget" => Why {
            class: RiskClass::R1,
            reason: "removes a memory entry from what the bot will see later",
        },
        "pin_memory" => Why {
            class: RiskClass::R1,
            reason: "changes whether a memory entry is shown first",
        },
        "edit_memory" => Why {
            class: RiskClass::R1,
            reason: "changes what a memory entry says in later conversations",
        },
        // A message another bot will act on: a write, inside the mailbox rather than the filesystem,
        // and gated because the recipient acts on it without having seen the sender.
        "send_message" => Why {
            class: RiskClass::R1,
            reason: "sends a message another bot will act on",
        },
        // The supervisor's routing choice writes the copy a target acts on, so it carries the same
        // class as sending. The tool itself refuses anyone who is not the squad's supervisor.
        "route_message" => Why {
            class: RiskClass::R1,
            reason: "routes a relay request to a bot in the squad",
        },
        // Reading the mailbox addressed to this bot is a read of its own rows.
        "read_messages" => Why {
            class: RiskClass::R0,
            reason: "reads the messages addressed to this bot",
        },
        // The board is Aerie's own state, not the machine's: a claim, an update, and an assignment
        // are writes inside the box the same way a workspace write is, so they are R1. None of them
        // leaves the machine, touches the host, or runs anything with nobody watching.
        "board_list" => Why {
            class: RiskClass::R0,
            reason: "reads the squad's task board",
        },
        "board_claim" => Why {
            class: RiskClass::R1,
            reason: "claims a task on the squad's board",
        },
        "board_update" => Why {
            class: RiskClass::R1,
            reason: "changes a board task's state, evidence, or blocker",
        },
        "board_assign" => Why {
            class: RiskClass::R1,
            reason: "moves a board task to another owner",
        },
        // The shared workspace is Aerie's own state too: a file a squad works from, inside the
        // installation, with no host command and nothing leaving the box. A read is R0 and a write
        // is R1, the same line the board draws — and like the board, neither is gated.
        "workspace_list" => Why {
            class: RiskClass::R0,
            reason: "lists the files in the squad's shared workspace",
        },
        "workspace_read" => Why {
            class: RiskClass::R0,
            reason: "reads one file from the squad's shared workspace",
        },
        "workspace_write" => Why {
            class: RiskClass::R1,
            reason: "writes one version of a file in the squad's shared workspace",
        },
        // A connector read is the **hub** making one request to one host the owner configured, inside
        // the connector's scope. The bot's box is not opened: its container still has no network, and
        // nothing runs on this machine. That is why a read is R1 and not R2 — R2 is a command on the
        // host or work that runs later, and a read is neither. §7.15: "Reads are allowed by role."
        "connector_list" => Why {
            class: RiskClass::R0,
            reason: "lists the connectors this bot is assigned to, from its own rows",
        },
        "connector_read" => Why {
            class: RiskClass::R1,
            reason: "reads one target the connector is scoped to, through the connector's allowlist",
        },
        // A write changes somebody else's system and leaves this one: exactly the R2 line, and the
        // gate raises a card bound to the request that will be sent.
        "connector_write" => Why {
            class: RiskClass::R2,
            reason: "writes to an external system, outside this installation and outside the bot's box",
        },
        _ => Why {
            class: RiskClass::R2,
            reason: "is not a tool this policy knows, and a name nobody has classified is asked about",
        },
    }
}

/// Returns the risk class of one `cronjob_manage` action.
///
/// The tool's own name is R2 because a `remove` is destructive. `list` reads the
/// bot's own rows, so it is R1 and does not raise a card. `pause` and `resume`
/// change work that will run with nobody watching, so they stay R2. Any action
/// this function does not recognise is treated as the destructive one.
#[must_use]
pub fn cronjob_risk(action: &str) -> Why {
    match action {
        "list" => Why {
            class: RiskClass::R1,
            reason: "lists the bot's own schedules and routines",
        },
        _ => Why {
            class: RiskClass::R2,
            reason: "pauses, resumes, or removes work that runs with nobody watching",
        },
    }
}

/// A risk class and the sentence that explains it.
///
/// The sentence is not decoration: a refusal that names **which argument** made an action R2 is the
/// difference between a person who can fix the request and one who gives up. It is what the card and
/// the audit row carry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Why {
    /// The class.
    pub class: RiskClass,
    /// Why, in words a person reads.
    pub reason: &'static str,
}

impl Why {
    /// Returns true when this class is asked about whatever the bot's preference says.
    ///
    /// A bot in full permissions answers its own *requests*; it does not answer for R2. The owner's mode
    /// is about the container's ordinary work, and widening it to cover the host would make the mode
    /// mean "no gate at all", which is not what it says.
    #[must_use]
    pub fn needs_a_person(self) -> bool {
        self.class >= RiskClass::R2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_the_catalogue_offers_has_a_class_and_a_sentence() {
        // The names the hub offers. A test rather than a comment, because a tool added to the catalogue
        // and left out of this table would be R2 by default — safe, and wrong in a way nobody notices
        // until a card appears for a file read.
        for (tool, class) in [
            ("read_file", RiskClass::R0),
            ("list_files", RiskClass::R0),
            ("schedule_list", RiskClass::R0),
            ("recall", RiskClass::R0),
            ("read_messages", RiskClass::R0),
            ("board_list", RiskClass::R0),
            ("write_file", RiskClass::R1),
            ("board_claim", RiskClass::R1),
            ("board_update", RiskClass::R1),
            ("board_assign", RiskClass::R1),
            ("workspace_list", RiskClass::R0),
            ("workspace_read", RiskClass::R0),
            ("workspace_write", RiskClass::R1),
            ("connector_list", RiskClass::R0),
            ("connector_read", RiskClass::R1),
            ("run", RiskClass::R1),
            ("run_subtask", RiskClass::R1),
            ("propose_project_switch", RiskClass::R1),
            ("remember", RiskClass::R1),
            ("forget", RiskClass::R1),
            ("pin_memory", RiskClass::R1),
            ("edit_memory", RiskClass::R1),
            ("send_message", RiskClass::R1),
            ("route_message", RiskClass::R1),
            ("connector_write", RiskClass::R2),
            ("run_host", RiskClass::R2),
            ("schedule_create", RiskClass::R2),
            ("routine_create", RiskClass::R2),
            ("cronjob_manage", RiskClass::R2),
        ] {
            let why = risk_of(tool);
            assert_eq!(why.class, class, "{tool}");
            assert!(!why.reason.is_empty(), "{tool} says why");
        }
    }

    #[test]
    fn a_name_nobody_classified_is_asked_about_rather_than_assumed_safe() {
        let unknown = risk_of("delete_everything");
        assert_eq!(unknown.class, RiskClass::R2);
        assert!(unknown.reason.contains("nobody has classified"));
        assert!(unknown.needs_a_person());
    }

    #[test]
    fn a_plugin_tool_is_always_r2_even_when_it_claims_to_read() {
        // ADR 0052: the host cannot see what an out-of-process plugin does with a read, so every
        // plugin tool is carded, and the namespace alone is enough to decide it.
        for tool in [
            "mcp__example__read",
            "mcp__example__list",
            "mcp__example__write",
        ] {
            let why = risk_of(tool);
            assert_eq!(why.class, RiskClass::R2, "{tool}");
            assert!(why.needs_a_person(), "{tool}");
            assert!(why.reason.contains("plugin"), "{tool}: {}", why.reason);
        }
    }

    #[test]
    fn only_the_two_that_leave_the_box_need_a_person() {
        // This is the line ADR 0045 draws: the container is the boundary, so what happens inside it is
        // ordinary work and what leaves it is a privilege.
        for tool in [
            "read_file",
            "list_files",
            "write_file",
            "run",
            "schedule_list",
            "recall",
            "remember",
            "forget",
            "read_messages",
            "send_message",
            "route_message",
            "board_list",
            "board_claim",
            "board_update",
            "board_assign",
            "workspace_list",
            "workspace_read",
            "workspace_write",
            "connector_list",
            "connector_read",
        ] {
            assert!(!risk_of(tool).needs_a_person(), "{tool} is inside the box");
        }
        for tool in [
            "connector_write",
            "run_host",
            "schedule_create",
            "routine_create",
            "cronjob_manage",
        ] {
            assert!(risk_of(tool).needs_a_person(), "{tool} leaves it");
        }
    }

    #[test]
    fn only_a_list_of_the_bots_own_unattended_work_is_not_asked_about() {
        // The manage tool's name is R2 because one of its actions is a destructive remove. A
        // list reads the bot's own rows, so it is R1. Any other action, including a misspelling
        // the model might send, takes the destructive class rather than falling to R1.
        assert_eq!(cronjob_risk("list").class, RiskClass::R1);
        assert!(!cronjob_risk("list").needs_a_person());
        for action in ["pause", "resume", "remove", "", "delete", "LIST"] {
            assert_eq!(cronjob_risk(action).class, RiskClass::R2, "{action}");
            assert!(cronjob_risk(action).needs_a_person(), "{action}");
        }
    }
}
