//! Shortcuts call existing handlers, which retain the normal policy checks.
use super::AppWindow;
use slint::{ComponentHandle, Model, SharedString};

#[derive(Clone, Debug, PartialEq)]
enum Action {
    Quick,
    Image,
    New,
    Search,
    History,
    Activity,
    Hub,
    Settings,
    Bot(usize),
}

pub(super) fn chat_visible(w: &AppWindow) -> bool {
    !w.get_activity_open()
        && !w.get_wizard_open()
        && !w.get_customize_open()
        && !w.get_hub_open()
        && !w.get_manage_open()
        && !w.get_settings_open()
        && !w.get_commands_open()
}

pub(super) fn available(w: &AppWindow) -> bool {
    !w.get_activity_open()
        && !w.get_wizard_open()
        && !w.get_customize_open()
        && !w.get_hub_open()
        && !w.get_manage_open()
}

fn matches(w: &AppWindow, query: &str) -> Vec<(String, Action)> {
    let mut rows = vec![
        ("Paste image", "clipboard screenshot capture", Action::Image),
        ("Quick entry", "compact compose", Action::Quick),
        ("New conversation", "chat start", Action::New),
        ("Search conversations", "find messages", Action::Search),
        ("Recent conversations", "history", Action::History),
        ("Show activity", "tasks files messages", Action::Activity),
        ("Hub View", "machines running approvals", Action::Hub),
        ("Settings", "models provider", Action::Settings),
    ]
    .into_iter()
    .map(|(name, aliases, action)| (name.to_owned(), aliases, action))
    .collect::<Vec<_>>();
    if w.get_squads_on() {
        rows.extend(
            w.get_bot_names()
                .iter()
                .enumerate()
                .map(|(i, name)| (format!("Switch to {name}"), "agent bot", Action::Bot(i))),
        );
    }
    let query = query.trim().to_lowercase();
    let mut results: Vec<_> = rows
        .into_iter()
        .filter(|(name, aliases, _)| {
            query
                .split_whitespace()
                .all(|word| name.to_lowercase().contains(word) || aliases.contains(word))
        })
        .map(|(name, _, action)| (name, action))
        .collect();
    results.sort_by_key(|(name, _)| !name.to_lowercase().starts_with(&query));
    results
}

fn filter(w: &AppWindow, query: &str) {
    let labels = matches(w, query)
        .into_iter()
        .map(|(name, _)| SharedString::from(name))
        .collect::<Vec<_>>();
    w.set_command_labels(slint::ModelRc::new(slint::VecModel::from(labels)));
    w.set_command_index(0);
}

fn execute(w: &AppWindow, index: i32) {
    if !available(w) || !w.get_commands_open() {
        return;
    }
    let Ok(index) = usize::try_from(index) else {
        return;
    };
    let rows = matches(w, &w.get_command_query());
    let Some((label, action)) = rows.get(index) else {
        return;
    };
    if w.get_command_labels().row_data(index).as_deref() != Some(label.as_str()) {
        filter(w, &w.get_command_query());
        return;
    }
    w.set_commands_open(false);
    if w.get_settings_open() {
        w.invoke_settings_toggle();
    }
    match action {
        Action::Image => w.invoke_paste_image(),
        Action::Quick => w.invoke_quick_open(),
        Action::New => w.invoke_chat_new(),
        Action::Search => {
            w.set_chat_history_open(false);
            w.set_chat_outline_open(false);
            w.set_find_open(true);
        }
        Action::History => {
            w.set_find_open(false);
            if !w.get_chat_history_open() {
                w.invoke_chat_history_toggle();
            }
        }
        Action::Activity => {
            w.set_activity_open(true);
        }
        Action::Hub => w.invoke_hub_open_request(),
        Action::Settings => w.invoke_settings_toggle(),
        Action::Bot(i) => {
            if let Ok(index) = i32::try_from(*i) {
                w.invoke_bot_chosen(index);
            }
        }
    }
}

pub(super) fn wire(w: &AppWindow) {
    w.set_command_shortcut(
        if cfg!(target_os = "macos") {
            "⌘K"
        } else {
            "Ctrl+K"
        }
        .into(),
    );
    let weak = w.as_weak();
    w.on_command_toggle(move || {
        if let Some(w) = weak.upgrade()
            && available(&w)
        {
            w.set_command_query("".into());
            filter(&w, "");
            w.set_commands_open(!w.get_commands_open());
        }
    });
    let weak = w.as_weak();
    w.on_command_filter(move |q| {
        if let Some(w) = weak.upgrade() {
            filter(&w, &q);
        }
    });
    let weak = w.as_weak();
    w.on_command_execute(move |i| {
        if let Some(w) = weak.upgrade() {
            execute(&w, i);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn commands_filter_and_leave_drafts_alone() {
        i_slint_backend_testing::init_no_event_loop();
        let w = AppWindow::new().unwrap();
        wire(&w);
        w.set_wizard_open(true);
        w.invoke_command_toggle();
        assert!(!w.get_commands_open());
        w.set_wizard_open(false);
        w.set_chat_prompt("in progress".into());
        w.invoke_command_toggle();
        w.set_command_query("find".into());
        w.invoke_command_filter("find".into());
        assert_eq!(w.get_command_labels().row_count(), 1);
        w.invoke_command_execute(0);
        assert!(w.get_find_open());
        assert_eq!(w.get_chat_prompt(), "in progress");
        assert!(matches(&w, "no such command").is_empty());
    }
}
