//! A provider that returns a canned reply instead of a model answer.

use std::collections::BTreeMap;

use crate::Case;

/// A fake provider that maps a goal to a canned reply.
///
/// The harness never calls a network service. One case supplies one reply, so
/// a run is deterministic.
#[derive(Clone, Debug, Default)]
pub struct FakeProvider {
    replies: BTreeMap<String, String>,
}

impl FakeProvider {
    /// Creates a provider with no replies.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a provider from the reply of each case.
    ///
    /// When two cases hold the same goal, the reply of the later case wins.
    #[must_use]
    pub fn from_cases(cases: &[Case]) -> Self {
        let mut provider = Self::new();
        for case in cases {
            provider
                .replies
                .insert(case.goal.clone(), case.reply.clone());
        }
        provider
    }

    /// Adds one reply.
    pub fn set_reply(&mut self, goal: &str, reply: &str) {
        self.replies.insert(goal.to_owned(), reply.to_owned());
    }

    /// Returns the reply for a goal, or `None` when the goal has no reply.
    #[must_use]
    pub fn reply(&self, goal: &str) -> Option<&str> {
        self.replies.get(goal).map(String::as_str)
    }
}
