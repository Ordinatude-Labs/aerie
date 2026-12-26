//! The live run-event feed that the hub view and the trace draw.
//!
//! The feed is **one normalized event stream**, not a second transcript. A turn appends events —
//! `run.started`, `model.asked`, `model.delta`, `tool.started`, `tool.finished`, `run.finished`,
//! `run.failed`, and `run.cancelled` — to a bounded ring buffer. Each event carries a monotonically
//! increasing id, the run it belongs to, a timestamp, the actor, the tool, a clipped action, the
//! decision, the risk class, a state word, and the bounded text of a model delta.
//!
//! A hub built with a store also persists each event to `run_events` through a single background
//! writer, so a finished run can be replayed after the ring moves on or the hub restarts. Writes
//! never block the tool loop, and replay reads rows only: it never runs a tool or asks an approval.
//!
//! What is deliberately **not** here:
//!
//! - **No tool output and no credentials.** A tool's result is what the model already has; an event
//!   carries only the action the card would draw, redacted and clipped. Model deltas are redacted and
//!   bounded too, and no tool result is ever copied into the feed.
//! - **No cancel in the feed itself.** The feed stays read-only. A stop arrives by
//!   `POST /window/cancel`, and its one effect on this log is a `run.cancelled` event when the
//!   loop reaches a boundary.
//! - **No second source of truth.** The transcript still stores the conversation. This feed is what
//!   the window polls with `since=<id>`, and the stored rows are its durable replay copy.
//!
//! The in-memory buffer is bounded per process: a restart starts the live ids again and an event
//! older than the ring is gone from memory, but a persistent log keeps unique run ids and its stored
//! rows remain replayable. A reader sees an in-memory gap through [`Page::truncated`].

use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex};

/// The default number of events a process keeps.
///
/// A busy turn writes a handful of events, and a window polls every 400 ms. Sixteen turns of history
/// is enough to redraw a trace after a brief stall without making the feed a log.
pub const DEFAULT_CAPACITY: usize = 256;

/// The number of characters an action keeps in an event.
///
/// A command is shown, not dumped: the card and the trace both need one line, and a model that put a
/// whole file in an argument must not turn the feed into a copy of that file.
pub const ACTION_CAP: usize = 180;

/// The number of characters a model delta keeps in an event.
pub const DELTA_CAP: usize = 2_000;

/// The eight things that happen in a run.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
pub enum EventKind {
    /// A turn began.
    #[serde(rename = "run.started")]
    RunStarted,
    /// The model was asked, before the provider call.
    #[serde(rename = "model.asked")]
    ModelAsked,
    /// The model streamed a piece of its answer.
    #[serde(rename = "model.delta")]
    ModelDelta,
    /// A tool call was about to run.
    #[serde(rename = "tool.started")]
    ToolStarted,
    /// A tool call returned a decision.
    #[serde(rename = "tool.finished")]
    ToolFinished,
    /// The turn answered in words.
    #[serde(rename = "run.finished")]
    RunFinished,
    /// The turn stopped with an error.
    #[serde(rename = "run.failed")]
    RunFailed,
    /// The turn stopped because the window asked it to.
    #[serde(rename = "run.cancelled")]
    RunCancelled,
}

impl EventKind {
    /// The wire word for this event, the same string the JSON carries.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RunStarted => "run.started",
            Self::ModelAsked => "model.asked",
            Self::ModelDelta => "model.delta",
            Self::ToolStarted => "tool.started",
            Self::ToolFinished => "tool.finished",
            Self::RunFinished => "run.finished",
            Self::RunFailed => "run.failed",
            Self::RunCancelled => "run.cancelled",
        }
    }

    /// Reads the wire word back, or `None` when it is not a known kind.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "run.started" => Some(Self::RunStarted),
            "model.asked" => Some(Self::ModelAsked),
            "model.delta" => Some(Self::ModelDelta),
            "tool.started" => Some(Self::ToolStarted),
            "tool.finished" => Some(Self::ToolFinished),
            "run.finished" => Some(Self::RunFinished),
            "run.failed" => Some(Self::RunFailed),
            "run.cancelled" => Some(Self::RunCancelled),
            _ => None,
        }
    }
}

/// One event in the feed.
///
/// Every field is present on every event so a reader never has to branch on the kind before reading
/// the run, the state, or the risk. The ones that do not apply are empty strings rather than nulls.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct Event {
    /// Monotonically increasing within this process, starting at 1.
    pub id: u64,
    /// The run this event belongs to, `run-<n>`, with a short suffix when the log is persistent so
    /// a restarted hub cannot reuse an older stored run id.
    pub run_id: String,
    /// What happened.
    pub kind: EventKind,
    /// Unix seconds.
    pub ts: i64,
    /// The bot or actor that caused it.
    pub actor: String,
    /// The tool's name, on a tool event; empty otherwise.
    pub tool: String,
    /// The action the card would draw, redacted and clipped; empty otherwise.
    pub action: String,
    /// `allowed` or `refused` on a finished tool; empty otherwise.
    pub decision: String,
    /// The risk class on a tool event, or empty when the executor named none.
    pub risk: String,
    /// A state word from the live flow contract: `running`, `done`, `blocked`, `failed`, or
    /// `cancelled`.
    pub state: String,
    /// The bounded, redacted content of a `model.delta`; empty for every other kind.
    pub text: String,
}

/// What a reader gets for `since=<id>`.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct Page {
    /// The events with an id greater than the one asked for, oldest first.
    pub events: Vec<Event>,
    /// The run that is still in flight, or `None` when no turn is running.
    pub run_id: Option<String>,
    /// True when the ring dropped events the reader asked for, so the gap is visible.
    pub truncated: bool,
}

/// One event before the log has given it an id and a time.
struct Pending<'a> {
    run_id: &'a str,
    actor: &'a str,
    kind: EventKind,
    tool: &'a str,
    action: &'a str,
    decision: &'a str,
    risk: &'a str,
    state: &'a str,
    text: &'a str,
}

#[derive(Debug)]
struct Inner {
    next_id: u64,
    next_run: u64,
    capacity: usize,
    events: VecDeque<Event>,
    /// The highest id the ring has discarded, or 0 when nothing was discarded.
    dropped_through: u64,
    current_run: Option<String>,
}

enum PersistMessage {
    Event(Box<aerie_store::run_events::Record>),
    Flush(tokio::sync::oneshot::Sender<()>),
}

struct Persist {
    tx: tokio::sync::mpsc::UnboundedSender<PersistMessage>,
}

impl fmt::Debug for TraceLog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TraceLog")
            .field("persistent", &self.persist.is_some())
            .finish_non_exhaustive()
    }
}

/// Starts the one ordered writer for a TraceLog's persisted events.
fn start_persister(pool: sqlx::AnyPool) -> Persist {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<PersistMessage>();
    let write = async move {
        while let Some(message) = rx.recv().await {
            match message {
                PersistMessage::Event(record) => {
                    if let Err(error) = aerie_store::run_events::append(&pool, &record).await {
                        tracing::warn!(%error, "cannot persist a run event");
                    }
                }
                PersistMessage::Flush(done) => {
                    let _ = done.send(());
                }
            }
        }
    };
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => {
            handle.spawn(write);
        }
        Err(_) => {
            std::thread::spawn(move || {
                if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    runtime.block_on(write);
                }
            });
        }
    }
    Persist { tx }
}

/// A clonable run-event feed, in memory and optionally persisted.
///
/// Cloning shares the same buffer and writer. The log is safe to hand to a request task, a loop, and
/// the window route at once; every method takes the lock for the one mutation it makes and never
/// panics on a poisoned lock.
#[derive(Clone)]
pub struct TraceLog {
    inner: Arc<Mutex<Inner>>,
    persist: Option<Arc<Persist>>,
}

impl Default for TraceLog {
    fn default() -> Self {
        Self::new()
    }
}

impl TraceLog {
    /// A log that keeps [`DEFAULT_CAPACITY`] events.
    #[must_use]
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_CAPACITY)
    }

    /// A log that keeps `capacity` events, at least one.
    #[must_use]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                next_id: 1,
                next_run: 1,
                capacity: capacity.max(1),
                events: VecDeque::new(),
                dropped_through: 0,
                current_run: None,
            })),
            persist: None,
        }
    }

    /// A log that keeps [`DEFAULT_CAPACITY`] events and persists each one.
    #[must_use]
    pub fn persistent(pool: sqlx::AnyPool) -> Self {
        Self::persistent_with_capacity(pool, DEFAULT_CAPACITY)
    }

    /// A log that keeps `capacity` events and persists each one.
    #[must_use]
    pub fn persistent_with_capacity(pool: sqlx::AnyPool, capacity: usize) -> Self {
        let mut log = Self::with_capacity(capacity);
        log.persist = Some(Arc::new(start_persister(pool)));
        log
    }

    /// Starts a run and makes it the current one.
    ///
    /// The returned id is the string every later event for this run carries.
    pub fn start_run(&self, actor: &str) -> String {
        let mut inner = self.lock();
        // A run id and an event id are separate counters: two runs starting at the same moment
        // must not be given the same name just because neither has appended an event yet.
        let seq = inner.next_run;
        inner.next_run += 1;
        // A persisted log must not reuse `run-1` after a restart: stored rows from the old process
        // would otherwise be mixed into the new run's replay. The in-memory log keeps the plain
        // sequential name its tests and callers already know.
        let run_id = if self.persist.is_some() {
            let suffix = uuid::Uuid::new_v4().simple().to_string();
            format!("run-{seq}-{}", &suffix[..8])
        } else {
            format!("run-{seq}")
        };
        inner.current_run = Some(run_id.clone());
        drop(inner);
        self.start_run_event(&run_id, actor);
        run_id
    }

    fn start_run_event(&self, run_id: &str, actor: &str) {
        self.append(Pending {
            run_id,
            actor,
            kind: EventKind::RunStarted,
            tool: "",
            action: "",
            decision: "",
            risk: "",
            state: "running",
            text: "",
        });
    }

    /// Records that the model is about to be asked.
    pub fn model_asked(&self, run_id: &str, actor: &str) {
        self.append(Pending {
            run_id,
            actor,
            kind: EventKind::ModelAsked,
            tool: "",
            action: "",
            decision: "",
            risk: "",
            state: "running",
            text: "",
        });
    }

    /// Records one bounded content delta from a streamed model answer.
    pub fn model_delta(&self, run_id: &str, actor: &str, delta: &str) {
        if delta.is_empty() {
            return;
        }
        self.append(Pending {
            run_id,
            actor,
            kind: EventKind::ModelDelta,
            tool: "",
            action: "",
            decision: "",
            risk: "",
            state: "running",
            text: &clip_delta(delta),
        });
    }

    /// Records that a tool is about to run.
    pub fn tool_started(&self, run_id: &str, actor: &str, tool: &str, action: &str) {
        self.append(Pending {
            run_id,
            actor,
            kind: EventKind::ToolStarted,
            tool,
            action: &clip_action(action),
            decision: "",
            risk: "",
            state: "running",
            text: "",
        });
    }

    /// Records that a tool returned, with the same action its start carried.
    pub fn tool_finished(
        &self,
        run_id: &str,
        actor: &str,
        tool: &str,
        action: &str,
        decision: &str,
        risk: &str,
    ) {
        let state = if decision == "refused" {
            "blocked"
        } else {
            "done"
        };
        self.append(Pending {
            run_id,
            actor,
            kind: EventKind::ToolFinished,
            tool,
            action: &clip_action(action),
            decision,
            risk,
            state,
            text: "",
        });
    }

    /// Records that a turn answered, and clears the current run when it is this one.
    pub fn finish_run(&self, run_id: &str, actor: &str) {
        self.end_run_event(run_id, actor, EventKind::RunFinished, "done");
    }

    /// Records that a turn stopped with an error, and clears the current run when it is this one.
    pub fn fail_run(&self, run_id: &str, actor: &str) {
        self.end_run_event(run_id, actor, EventKind::RunFailed, "failed");
    }

    /// Records that a turn stopped because it was asked to, and clears the current run when it is
    /// this one.
    pub fn cancel_run(&self, run_id: &str, actor: &str) {
        self.end_run_event(run_id, actor, EventKind::RunCancelled, "cancelled");
    }

    fn end_run_event(&self, run_id: &str, actor: &str, kind: EventKind, state: &str) {
        self.append(Pending {
            run_id,
            actor,
            kind,
            tool: "",
            action: "",
            decision: "",
            risk: "",
            state,
            text: "",
        });
        let mut inner = self.lock();
        if inner.current_run.as_deref() == Some(run_id) {
            inner.current_run = None;
        }
    }

    /// Returns the events after `since`, the current run, and whether the ring lost the gap.
    ///
    /// `truncated` is true only when an event the caller has not seen was discarded: a reader at
    /// `since=0` on a log that never overflowed gets everything and `false`.
    #[must_use]
    pub fn since(&self, since: u64) -> Page {
        let inner = self.lock();
        let events = inner
            .events
            .iter()
            .filter(|event| event.id > since)
            .cloned()
            .collect();
        Page {
            events,
            run_id: inner.current_run.clone(),
            truncated: since < inner.dropped_through,
        }
    }

    /// Returns the in-memory events of one run, oldest first.
    #[must_use]
    pub fn for_run(&self, run_id: &str) -> Vec<Event> {
        let inner = self.lock();
        inner
            .events
            .iter()
            .filter(|event| event.run_id == run_id)
            .cloned()
            .collect()
    }

    /// Waits until every event already queued for persistence has been written.
    ///
    /// A log with no store returns at once. Replay routes call this before reading rows, so an event
    /// from a turn that just finished is never missing because the background writer was behind.
    pub async fn flush(&self) {
        let Some(persist) = &self.persist else {
            return;
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        if persist.tx.send(PersistMessage::Flush(tx)).is_ok() {
            let _ = rx.await;
        }
    }

    fn append(&self, pending: Pending<'_>) -> u64 {
        let mut inner = self.lock();
        let id = inner.next_id;
        inner.next_id += 1;
        let ts = aerie_core::now_unix();
        let record = self
            .persist
            .as_ref()
            .map(|_| aerie_store::run_events::Record {
                event_id: i64::try_from(id).unwrap_or(i64::MAX),
                run_id: pending.run_id.to_owned(),
                kind: pending.kind.as_str().to_owned(),
                ts,
                actor: pending.actor.to_owned(),
                tool: pending.tool.to_owned(),
                action: pending.action.to_owned(),
                decision: pending.decision.to_owned(),
                risk: pending.risk.to_owned(),
                state: pending.state.to_owned(),
                text: pending.text.to_owned(),
            });
        let event = Event {
            id,
            run_id: pending.run_id.to_owned(),
            kind: pending.kind,
            ts,
            actor: pending.actor.to_owned(),
            tool: pending.tool.to_owned(),
            action: pending.action.to_owned(),
            decision: pending.decision.to_owned(),
            risk: pending.risk.to_owned(),
            state: pending.state.to_owned(),
            text: pending.text.to_owned(),
        };
        inner.events.push_back(event);
        while inner.events.len() > inner.capacity {
            if let Some(dropped) = inner.events.pop_front() {
                inner.dropped_through = dropped.id;
            }
        }
        if let (Some(persist), Some(record)) = (&self.persist, record) {
            // Unbounded send: the lock is held for the moment it takes to queue the owned record and
            // never for the database write, so the tool loop is not blocked.
            let _ = persist.tx.send(PersistMessage::Event(Box::new(record)));
        }
        id
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        // A trace is a view, not a decision: a poisoned lock must not turn a turn into a failure.
        // The buffer is still readable, so recovery is better than a panic.
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The per-loop handle: one log and the actor every event it writes names.
///
/// A [`Loop`](crate::tools::Loop) has one sink, so the bot's name is not repeated at every call site
/// and a loop with no sink keeps its old behaviour.
#[derive(Clone, Copy, Debug)]
pub struct TraceSink<'a> {
    log: &'a TraceLog,
    actor: &'a str,
}

impl<'a> TraceSink<'a> {
    /// A sink that writes to `log` as `actor`.
    #[must_use]
    pub const fn new(log: &'a TraceLog, actor: &'a str) -> Self {
        Self { log, actor }
    }

    /// Starts a run on this sink's log.
    #[must_use]
    pub fn start_run(self) -> String {
        self.log.start_run(self.actor)
    }

    /// Records a provider call.
    pub fn model_asked(self, run_id: &str) {
        self.log.model_asked(run_id, self.actor);
    }

    /// Records one streamed piece of the model's answer.
    pub fn model_delta(self, run_id: &str, delta: &str) {
        self.log.model_delta(run_id, self.actor, delta);
    }

    /// Records a tool call about to run.
    pub fn tool_started(self, run_id: &str, tool: &str, action: &str) {
        self.log.tool_started(run_id, self.actor, tool, action);
    }

    /// Records a tool call that returned.
    pub fn tool_finished(self, run_id: &str, tool: &str, action: &str, decision: &str, risk: &str) {
        self.log
            .tool_finished(run_id, self.actor, tool, action, decision, risk);
    }

    /// Records that the run answered.
    pub fn finish_run(self, run_id: &str) {
        self.log.finish_run(run_id, self.actor);
    }

    /// Records that the run failed.
    pub fn fail_run(self, run_id: &str) {
        self.log.fail_run(run_id, self.actor);
    }

    /// Records that the run was stopped by the window.
    pub fn cancel_run(self, run_id: &str) {
        self.log.cancel_run(run_id, self.actor);
    }
}

/// Redacts and clips an action for the feed.
///
/// The redactor is the same one the hub applies before it stores a memory entry or a mailbox body.
/// It is a safety net, not a permission: the action is the model's argument text, so a value the
/// patterns do not know can still be present. Tool results are never passed here at all.
#[must_use]
pub fn clip_action(action: &str) -> String {
    let redacted = aerie_core::Redactor::new().redact(action);
    let text = redacted.trim();
    let mut clipped: String = text.chars().take(ACTION_CAP).collect();
    if text.chars().count() > ACTION_CAP {
        clipped.push('…');
    }
    clipped
}

/// Redacts and clips one model delta for the feed.
///
/// Whitespace is kept because a delta can be a single space between two words. The text is bounded
/// and redacted as a safety net; a tool result is never passed here.
#[must_use]
pub fn clip_delta(delta: &str) -> String {
    let redacted = aerie_core::Redactor::new().redact(delta);
    let mut clipped: String = redacted.chars().take(DELTA_CAP).collect();
    if redacted.chars().count() > DELTA_CAP {
        clipped.push('…');
    }
    clipped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_events_are_ordered_and_share_an_id_and_a_run_id() {
        let log = TraceLog::new();
        let run = log.start_run("bot-1");
        log.model_asked(&run, "bot-1");
        log.tool_started(&run, "bot-1", "read_file", "notes.txt");
        log.tool_finished(&run, "bot-1", "read_file", "notes.txt", "allowed", "R0");
        log.finish_run(&run, "bot-1");

        let page = log.since(0);
        let kinds: Vec<&str> = page
            .events
            .iter()
            .map(|event| event.kind.as_str())
            .collect();
        assert_eq!(
            kinds,
            [
                "run.started",
                "model.asked",
                "tool.started",
                "tool.finished",
                "run.finished"
            ]
        );
        // Ids increase by one and never repeat.
        let ids: Vec<u64> = page.events.iter().map(|event| event.id).collect();
        assert_eq!(ids, [1, 2, 3, 4, 5]);
        // Every event names the same run and the bot.
        assert!(page.events.iter().all(|event| event.run_id == run));
        assert!(page.events.iter().all(|event| event.actor == "bot-1"));
        assert!(page.events.iter().all(|event| event.ts > 0));
        assert_eq!(page.events[3].decision, "allowed");
        assert_eq!(page.events[3].risk, "R0");
        assert_eq!(page.events[3].state, "done");
        assert_eq!(page.events[3].action, "notes.txt");
        assert_eq!(page.events[2].action, "notes.txt");
        // The run is over, so nothing is current.
        assert_eq!(page.run_id, None);
    }

    #[test]
    fn a_second_run_gets_its_own_id_and_becomes_current_until_it_ends() {
        let log = TraceLog::new();
        let first = log.start_run("bot-1");
        log.finish_run(&first, "bot-1");
        let second = log.start_run("bot-2");
        assert_ne!(first, second);

        let page = log.since(0);
        assert_eq!(page.run_id.as_deref(), Some(second.as_str()));
        let started: Vec<&str> = page
            .events
            .iter()
            .filter(|event| event.kind == EventKind::RunStarted)
            .map(|event| event.run_id.as_str())
            .collect();
        assert_eq!(started, [first.as_str(), second.as_str()]);
        // A failed run also stops being current.
        log.fail_run(&second, "bot-2");
        assert_eq!(log.since(0).run_id, None);
    }

    #[test]
    fn a_cancelled_run_ends_with_its_own_event_and_stops_being_current() {
        let log = TraceLog::new();
        let run = log.start_run("bot-1");
        log.model_asked(&run, "bot-1");
        log.cancel_run(&run, "bot-1");

        let page = log.since(0);
        let last = page.events.last().expect("an event");
        assert_eq!(last.kind, EventKind::RunCancelled);
        assert_eq!(last.kind.as_str(), "run.cancelled");
        assert_eq!(last.state, "cancelled");
        assert_eq!(last.run_id, run);
        assert_eq!(page.run_id, None);
    }

    #[test]
    fn the_ring_keeps_the_newest_events_and_marks_the_gap_it_lost() {
        let log = TraceLog::with_capacity(3);
        let run = log.start_run("bot-1");
        log.model_asked(&run, "bot-1");
        log.tool_started(&run, "bot-1", "read_file", "a.txt");
        log.tool_finished(&run, "bot-1", "read_file", "a.txt", "allowed", "R0");
        log.finish_run(&run, "bot-1");

        // Five events written, three kept: ids 1 and 2 are gone.
        let page = log.since(0);
        let ids: Vec<u64> = page.events.iter().map(|event| event.id).collect();
        assert_eq!(ids, [3, 4, 5]);
        assert!(page.truncated, "a reader at 0 missed events 1 and 2");

        // A reader that already saw up to the last dropped event is not missing anything.
        let page = log.since(2);
        assert!(!page.truncated);
        assert_eq!(page.events.len(), 3);

        // A reader that saw 4 is only owed 5.
        let page = log.since(4);
        assert!(!page.truncated);
        assert_eq!(page.events.len(), 1);
        assert_eq!(page.events[0].id, 5);
    }

    #[test]
    fn an_action_is_clipped_redacted_and_never_a_result() {
        let long = "ls ".repeat(200);
        let clipped = clip_action(&long);
        assert!(clipped.chars().count() <= ACTION_CAP + 1);
        assert!(clipped.ends_with('…'), "{clipped}");
        assert!(!clipped.contains(&long));

        let leaked = "curl -H Authorization: Bearer sk-abcdefghijklmnop1234";
        let clipped = clip_action(leaked);
        assert!(!clipped.contains("sk-abcdefghijklmnop1234"), "{clipped}");
        assert!(
            clipped.contains(aerie_core::redact::PLACEHOLDER),
            "{clipped}"
        );

        // A short clean action is left alone.
        assert_eq!(clip_action("  notes.txt  "), "notes.txt");
    }

    #[test]
    fn a_model_delta_keeps_spacing_and_is_bounded_and_redacted() {
        let log = TraceLog::new();
        let run = log.start_run("bot-1");
        log.model_asked(&run, "bot-1");
        log.model_delta(&run, "bot-1", "Hel");
        log.model_delta(&run, "bot-1", " ");
        log.model_delta(&run, "bot-1", "lo");
        log.model_delta(&run, "bot-1", &"x".repeat(DELTA_CAP + 50));
        log.model_delta(&run, "bot-1", "key sk-abcdefghijklmnop1234");
        log.model_delta(&run, "bot-1", "");
        log.finish_run(&run, "bot-1");

        let events = log.for_run(&run);
        let deltas: Vec<&Event> = events
            .iter()
            .filter(|event| event.kind == EventKind::ModelDelta)
            .collect();
        // The empty delta wrote no event, and spacing was preserved.
        assert_eq!(deltas.len(), 5);
        assert_eq!(deltas[0].text, "Hel");
        assert_eq!(deltas[1].text, " ");
        assert_eq!(deltas[2].text, "lo");
        assert!(deltas[3].text.chars().count() <= DELTA_CAP + 1);
        assert!(!deltas[4].text.contains("sk-abcdefghijklmnop1234"));
        assert!(deltas[4].text.contains(aerie_core::redact::PLACEHOLDER));
        assert!(
            events
                .iter()
                .filter(|event| event.kind != EventKind::ModelDelta)
                .all(|event| event.text.is_empty())
        );
    }

    #[tokio::test]
    async fn a_persistent_log_stores_every_event_and_flushes_before_replay_reads() {
        let store = aerie_store::Store::open_memory().await.unwrap();
        let log = TraceLog::persistent(store.pool().clone());
        let run = log.start_run("bot-1");
        log.model_asked(&run, "bot-1");
        log.model_delta(&run, "bot-1", "Hel");
        log.model_delta(&run, "bot-1", "lo");
        log.tool_started(&run, "bot-1", "read_file", "notes.txt");
        log.tool_finished(&run, "bot-1", "read_file", "notes.txt", "allowed", "R0");
        log.finish_run(&run, "bot-1");
        log.flush().await;

        let rows = aerie_store::run_events::for_run(store.pool(), &run)
            .await
            .unwrap();
        let kinds: Vec<&str> = rows.iter().map(|row| row.kind.as_str()).collect();
        assert_eq!(
            kinds,
            [
                "run.started",
                "model.asked",
                "model.delta",
                "model.delta",
                "tool.started",
                "tool.finished",
                "run.finished"
            ]
        );
        assert_eq!(rows[2].text, "Hel");
        assert_eq!(rows[3].text, "lo");
        assert!(rows.iter().all(|row| row.run_id == run));
        assert!(
            rows.iter()
                .all(|row| row.kind != "model.delta" || !row.text.is_empty())
        );
        store.close().await;
    }
}
