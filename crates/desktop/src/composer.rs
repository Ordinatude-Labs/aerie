//! Window-local unsent work. No attachment content is written to the queue database.
use super::*;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Clone, Debug, Default)]
pub(super) struct Request {
    pub text: String,
    pub model: Option<String>,
    pub files: Vec<attach::Attachment>,
    project: String,
    error: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct Draft {
    request: Request,
    groups: BTreeSet<usize>,
    steps: BTreeSet<usize>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct State {
    pub revision: u64,
    pub model_override: Option<String>,
    paused: BTreeSet<String>,
    drafts: BTreeMap<String, Draft>,
    pending: BTreeMap<String, VecDeque<Request>>,
}

impl State {
    pub fn migrate(&mut self, from: &str, to: &str) {
        if self.paused.remove(from) {
            self.paused.insert(to.to_owned());
        }
        if let Some(items) = self.pending.remove(from) {
            self.pending.insert(to.to_owned(), items);
        }
    }
}

pub(super) fn ticket(ws: &Mutex<Workspace>) -> u64 {
    ws.lock().expect("workspace").composer.revision
}

pub(super) fn capture(w: &AppWindow, s: &Workspace, text: String) -> Request {
    Request {
        text,
        files: s.files.clone(),
        model: usize::try_from(w.get_chat_model())
            .ok()
            .and_then(|i| s.models.get(i))
            .filter(|m| m.as_str() != AUTO_LABEL)
            .cloned(),
        project: w.get_shared_folder().to_string(),
        error: None,
    }
}

fn restore(w: &AppWindow, s: &mut Workspace, r: Request) {
    let index = r
        .model
        .as_ref()
        .and_then(|m| s.models.iter().position(|v| v == m));
    s.composer.model_override = r.model.clone();
    w.set_chat_model(i32::try_from(index.unwrap_or_default()).unwrap_or_default());
    w.set_chat_prompt(r.text.into());
    s.files = r.files;
    render_files(w, s);
    s.composer.revision += 1;
}

pub(super) fn switch(w: &AppWindow, s: &mut Workspace, key: &str) {
    if !s.shown.is_empty() {
        let draft = Draft {
            request: capture(w, s, w.get_chat_prompt().to_string()),
            groups: std::mem::take(&mut s.open_groups),
            steps: std::mem::take(&mut s.open_steps),
        };
        s.composer.drafts.insert(s.shown.clone(), draft);
    }
    let draft = s.composer.drafts.remove(key).unwrap_or_default();
    s.open_groups = draft.groups;
    s.open_steps = draft.steps;
    s.shown = key.to_owned();
    w.set_pending_index(0);
    restore(w, s, draft.request);
    w.set_chat_file_message("".into());
    w.set_chat_action_message("".into());
    w.set_chat_message("".into());
}

pub(super) fn paint(w: &AppWindow, s: &Workspace) {
    let items = s.composer.pending.get(&s.shown);
    let count = items.map_or(0, VecDeque::len);
    w.set_chat_queued(i32::try_from(count).unwrap_or_default());
    let index = usize::try_from(w.get_pending_index())
        .unwrap_or_default()
        .min(count.saturating_sub(1));
    w.set_pending_index(i32::try_from(index).unwrap_or_default());
    let summary = items
        .and_then(|q| q.get(index))
        .map(|r| {
            let files = r
                .files
                .iter()
                .map(|f| f.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let status = if r.error.is_some() {
                "Failed"
            } else if w.get_chat_busy() && !s.composer.paused.contains(&s.shown) {
                "Queued"
            } else {
                "Paused"
            };
            format!(
                "{status} · {} of {count} · {} · {} · {files} · {}",
                index + 1,
                conversation_name(s),
                r.model.as_deref().unwrap_or(AUTO_LABEL),
                r.text.lines().next().unwrap_or_default()
            )
        })
        .unwrap_or_default();
    w.set_pending_summary(summary.into());
}

pub(super) fn queue(w: &AppWindow, ws: &Mutex<Workspace>, text: String) {
    let mut s = ws.lock().expect("workspace");
    let key = s.shown.clone();
    let request = capture(w, &s, text);
    if s.composer
        .pending
        .values()
        .map(VecDeque::len)
        .sum::<usize>()
        >= 32
    {
        w.set_chat_message("Queue full. Your draft is still here.".into());
        return;
    }
    s.composer
        .pending
        .entry(key)
        .or_default()
        .push_back(request);
    s.composer.revision += 1;
    s.files.clear();
    w.set_chat_prompt("".into());
    render_files(w, &s);
    paint(w, &s);
}

pub(super) fn failed(turn: &ChatTurn, reason: String) {
    let mut s = turn.workspace.lock().expect("workspace");
    s.composer
        .pending
        .entry(turn.key.clone())
        .or_default()
        .push_front(Request {
            text: turn.text.clone(),
            files: turn.files.clone(),
            model: turn.model.clone(),
            project: turn.project.clone(),
            error: Some(reason),
        });
}

pub(super) fn pause(ws: &Mutex<Workspace>, key: &str) {
    let mut s = ws.lock().expect("workspace");
    if s.composer.pending.get(key).is_some_and(|q| !q.is_empty()) {
        s.composer.paused.insert(key.to_owned());
    }
}

pub(super) fn advance(
    w: &AppWindow,
    slot: &Arc<Mutex<Embedded>>,
    ws: &Arc<Mutex<Workspace>>,
    key: &str,
) {
    let ready = {
        let s = ws.lock().expect("workspace");
        !s.composer.paused.contains(key)
            && s.shown == key
            && s.composer
                .pending
                .get(key)
                .and_then(|q| q.front())
                .is_some_and(|r| r.error.is_none())
    };
    if ready {
        action(w, slot, ws, "resume");
    }
}

fn action(w: &AppWindow, slot: &Arc<Mutex<Embedded>>, ws: &Arc<Mutex<Workspace>>, action: &str) {
    let mut s = ws.lock().expect("workspace");
    let key = s.shown.clone();
    let index = usize::try_from(w.get_pending_index()).unwrap_or_default();
    if matches!(action, "previous" | "next") {
        let next = if action == "previous" {
            index.saturating_sub(1)
        } else {
            index + 1
        };
        if s.composer.pending.get(&key).is_some_and(|q| next < q.len()) {
            s.composer.paused.insert(key);
            w.set_pending_index(i32::try_from(next).unwrap_or_default());
            paint(w, &s);
        }
        return;
    }
    if !matches!(action, "resume" | "edit" | "remove") || (action == "resume" && index != 0) {
        return;
    }
    let Some(request) = s.composer.pending.get(&key).and_then(|q| q.get(index)) else {
        return;
    };
    if action == "edit" && (!w.get_chat_prompt().is_empty() || !s.files.is_empty()) {
        w.set_chat_message("Finish the current draft before editing a queued message.".into());
        return;
    }
    if action == "resume" {
        if w.get_chat_busy() || waiting_for_project(w) {
            return;
        }
        if request.project != w.get_shared_folder().as_str()
            || request
                .model
                .as_ref()
                .is_some_and(|m| !s.models.contains(m))
        {
            w.set_chat_message(
                "Project or model changed. Edit the queued message before sending.".into(),
            );
            return;
        }
    }
    if action == "resume" {
        s.composer.paused.remove(&key);
    }
    let Some(r) = s
        .composer
        .pending
        .get_mut(&key)
        .and_then(|q| q.remove(index))
    else {
        return;
    };
    if s.composer.pending.get(&key).is_some_and(VecDeque::is_empty) {
        s.composer.pending.remove(&key);
        s.composer.paused.remove(&key);
    }
    if action == "resume" {
        let bot = conversation_name(&s);
        drop(s);
        submit(w, slot.clone(), ws.clone(), bot, r, false);
        return;
    }
    if action == "edit" {
        restore(w, &mut s, r);
    }
    paint(w, &s);
}

pub(super) fn wire(w: &AppWindow, slot: &Arc<Mutex<Embedded>>, ws: &Arc<Mutex<Workspace>>) {
    let weak = w.as_weak();
    let slot = slot.clone();
    let ws = ws.clone();
    w.on_pending_action(move |a| {
        if let Some(w) = weak.upgrade() {
            action(&w, &slot, &ws, &a);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_and_queue_keep_files_with_their_own_drafts() {
        i_slint_backend_testing::init_no_event_loop();
        let w = AppWindow::new().unwrap();
        let mut s = Workspace::default();
        switch(&w, &mut s, "A");
        s.files.push(attach::Attachment {
            png: None,
            name: "a.txt".into(),
            text: "A only".into(),
        });
        w.set_chat_prompt("draft A".into());
        s.open_groups.insert(5);
        switch(&w, &mut s, "B");
        assert!(s.files.is_empty() && w.get_chat_prompt().is_empty());
        assert!(s.open_groups.is_empty());
        w.set_chat_prompt("draft B".into());
        switch(&w, &mut s, "A");
        assert_eq!(w.get_chat_prompt(), "draft A");
        assert!(s.open_groups.contains(&5));
        let ws = Arc::new(Mutex::new(s));
        let before = ticket(&ws);
        queue(&w, &ws, "draft A".into());
        assert_ne!(ticket(&ws), before);
        assert!(w.get_chat_prompt().is_empty());
        let slot = Arc::new(Mutex::new(Embedded::default()));
        w.set_chat_prompt("new work".into());
        action(&w, &slot, &ws, "edit");
        assert_eq!(w.get_chat_prompt(), "new work");
        assert_eq!(w.get_chat_queued(), 1);
        w.set_chat_prompt("".into());
        action(&w, &slot, &ws, "edit");
        assert_eq!(w.get_chat_prompt(), "draft A");
        assert_eq!(ws.lock().unwrap().files[0].text, "A only");
        assert_eq!(w.get_chat_queued(), 0);
        switch(&w, &mut ws.lock().unwrap(), "B");
        assert_eq!(w.get_chat_prompt(), "draft B");
        assert!(ws.lock().unwrap().files.is_empty());
    }

    #[test]
    fn inspecting_a_later_item_pauses_dispatch_and_preserves_the_head() {
        i_slint_backend_testing::init_no_event_loop();
        let w = AppWindow::new().unwrap();
        let ws = Arc::new(Mutex::new(Workspace::default()));
        let slot = Arc::new(Mutex::new(Embedded::default()));
        switch(&w, &mut ws.lock().unwrap(), "A");
        queue(&w, &ws, "first".into());
        queue(&w, &ws, "second".into());
        queue(&w, &ws, "third".into());
        action(&w, &slot, &ws, "next");
        assert!(ws.lock().unwrap().composer.paused.contains("A"));
        assert!(w.get_pending_summary().contains("2 of 3"));
        action(&w, &slot, &ws, "edit");
        assert_eq!(w.get_chat_prompt(), "second");
        assert!(w.get_pending_summary().contains("third"));
        action(&w, &slot, &ws, "remove");
        assert_eq!(w.get_pending_index(), 0);
        assert!(w.get_pending_summary().contains("first"));
        assert_eq!(w.get_chat_queued(), 1);
    }

    #[test]
    fn paused_follow_ups_do_not_run_after_a_later_reply() {
        i_slint_backend_testing::init_no_event_loop();
        let w = AppWindow::new().unwrap();
        let ws = Arc::new(Mutex::new(Workspace::default()));
        let slot = Arc::new(Mutex::new(Embedded::default()));
        switch(&w, &mut ws.lock().unwrap(), "A");
        queue(&w, &ws, "one".into());
        queue(&w, &ws, "two".into());
        pause(&ws, "A");
        advance(&w, &slot, &ws, "A");
        assert_eq!(w.get_chat_queued(), 2);
        action(&w, &slot, &ws, "remove");
        assert!(w.get_pending_summary().contains("two"));
        assert_eq!(w.get_chat_queued(), 1);
    }
    #[test]
    fn migrated_queue_stays_paused_and_rechecks_the_project_before_resume() {
        i_slint_backend_testing::init_no_event_loop();
        let w = AppWindow::new().unwrap();
        let ws = Arc::new(Mutex::new(Workspace::default()));
        let slot = Arc::new(Mutex::new(Embedded::default()));
        wire(&w, &slot, &ws);
        switch(&w, &mut ws.lock().unwrap(), "new");
        w.set_shared_folder("original".into());
        w.set_chat_busy(true);
        queue(&w, &ws, "follow up".into());
        w.invoke_pending_action("resume".into());
        assert_eq!(w.get_chat_queued(), 1);
        pause(&ws, "new");
        {
            let mut s = ws.lock().unwrap();
            s.composer.migrate("new", "saved");
            assert!(!s.composer.pending.contains_key("new"));
            assert!(s.composer.paused.contains("saved"));
            switch(&w, &mut s, "saved");
        }
        w.set_chat_busy(false);
        w.set_shared_folder("".into());
        w.invoke_pending_action("resume".into());
        assert!(w.get_chat_message().contains("Project or model changed"));
        assert_eq!(w.get_chat_queued(), 1);
        w.invoke_pending_action("edit".into());
        assert_eq!(w.get_chat_prompt(), "follow up");
        assert_eq!(w.get_chat_queued(), 0);
    }

    #[test]
    fn a_full_queue_preserves_the_unaccepted_draft_and_revision() {
        i_slint_backend_testing::init_no_event_loop();
        let w = AppWindow::new().unwrap();
        let ws = Mutex::new(Workspace::default());
        switch(&w, &mut ws.lock().unwrap(), "A");
        for n in 0..32 {
            queue(&w, &ws, n.to_string());
        }
        w.set_chat_prompt("still editing".into());
        let revision = ticket(&ws);
        queue(&w, &ws, w.get_chat_prompt().to_string());
        assert_eq!(ticket(&ws), revision);
        assert_eq!(w.get_chat_prompt(), "still editing");
        assert_eq!(w.get_chat_queued(), 32);
        assert!(w.get_chat_message().contains("Queue full"));
    }
}
