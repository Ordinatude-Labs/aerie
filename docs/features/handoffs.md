# Handoffs and the task timeline

Status: built. A handoff is a structured record between two bots on one squad's board, and a task's
timeline is that record read beside the moves the board already kept.

Parent: [docs/README.md](../README.md).

## The record

`bot_handoffs` (migration `0150`) holds the task, the bot that handed it over, the bot that received
it, the scope, the state as a JSON object, the files it touched, the commands it ran, the open
questions, the blockers, the one next action, the transcript reference, and when it was recorded.
Every required field is checked in `crates/store/src/handoffs.rs`: a handoff without a scope, a next
action, a transcript reference, or a state object is refused with the field named.

Recording a handoff **moves the task** through `board::assign` in the same act. The board's own rule
decides the receiver: it must be in the task's squad. If the board refuses — a bot outside the squad,
a task already closed — the handoff row is deleted, so a record that says the work moved somewhere it
did not cannot survive.

## The timeline

`handoffs::timeline` merges the task's making, every reassignment, every handoff, and its current
state, in time order. It is assembled on read from the task row, `board_reassignments`, and
`bot_handoffs`; there is no second event table to fall out of step.

## The surfaces

- `GET /handoffs?task=<id>` answers the records and the timeline; `POST /handoffs` records one. The
  route is the window's (loopback plus the per-launch secret, ADR 0069), like the board it moves.
- `aerie-hub handoff add|list|timeline` is the command line.
- The window's board row has a **history** button: it draws the timeline and the handoff form, and a
  recorded handoff redraws the board because the owner changed.

## What it does not do

A handoff does not create a conversation, does not copy the transcript, and does not start the
receiving bot. It is the record a person or a supervisor hands over; starting work from it is the
board's claim, not this record's side effect.
