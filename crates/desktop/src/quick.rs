//! Explicit shortcut registration. No clipboard or foreground application capture.
use super::{AppWindow, QuickEntry, Workspace, commands, conversation_name};
use slint::{ComponentHandle, Model, winit_030::WinitWindowAccessor};
use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, Mutex},
};

#[derive(Clone, Debug, PartialEq)]
struct Target {
    key: String,
    revision: u64,
    model: i32,
    model_id: Option<String>,
    permissions: bool,
    project: String,
    files: Vec<crate::attach::Attachment>,
}

fn target(w: &AppWindow, ws: &Mutex<Workspace>) -> Target {
    let s = ws.lock().expect("workspace");
    Target {
        key: s.shown.clone(),
        revision: s.composer.revision,
        model: w.get_chat_model(),
        model_id: usize::try_from(w.get_chat_model())
            .ok()
            .and_then(|i| s.models.get(i).cloned()),
        permissions: w.get_permissions_full(),
        project: w.get_shared_folder().to_string(),
        files: s.files.clone(),
    }
}

fn raise(w: &slint::Window) {
    w.set_minimized(false);
    let _ = w.with_winit_window(|native| native.focus_window());
}

pub(super) fn install(
    w: &AppWindow,
    ws: &Arc<Mutex<Workspace>>,
    path: PathBuf,
) -> Option<(QuickEntry, slint::Timer)> {
    let popup = QuickEntry::new().ok()?;
    let last = Rc::new(RefCell::new(None));
    let weak = w.as_weak();
    let q = popup.as_weak();
    let snapshot = last.clone();
    let workspace = ws.clone();
    w.on_quick_open(move || {
        let (Some(w), Some(q)) = (weak.upgrade(), q.upgrade()) else {
            return;
        };
        if !commands::chat_visible(&w)
            || w.get_tools_open()
            || w.get_privilege_rows().row_count() > 0
            || w.get_project_fit_rows().row_count() > 0
            || !w.get_chat_model_ready()
        {
            raise(w.window());
            return;
        }
        let dest = target(&w, &workspace);
        let model = w
            .get_chat_models()
            .row_data(usize::try_from(dest.model).unwrap_or_default())
            .unwrap_or_default();
        let bot = conversation_name(&workspace.lock().expect("workspace"));
        q.set_destination(
            format!(
                "{bot} · {model} · {} · {} files",
                w.get_permissions_label(),
                dest.files.len()
            )
            .into(),
        );
        q.set_draft(w.get_chat_prompt());
        *snapshot.borrow_mut() = Some((dest, w.get_chat_prompt()));
        if q.show().is_ok() {
            raise(q.window());
            q.invoke_focus_editor();
        }
    });
    let q = popup.as_weak();
    popup.on_dismiss(move || {
        if let Some(q) = q.upgrade() {
            let _ = q.hide();
        }
    });
    let weak = w.as_weak();
    let q = popup.as_weak();
    popup.on_show_chat(move || {
        if let Some(q) = q.upgrade() {
            let _ = q.hide();
        }
        if let Some(w) = weak.upgrade() {
            raise(w.window());
        }
    });
    let weak = w.as_weak();
    let q = popup.as_weak();
    let snapshot = last.clone();
    let workspace = ws.clone();
    popup.on_edit(move |draft| {
        let (Some(w), Some(q)) = (weak.upgrade(), q.upgrade()) else {
            return;
        };
        let mut saved = snapshot.borrow_mut();
        if let Some((dest, previous)) = saved.as_mut()
            && *dest == target(&w, &workspace)
            && *previous == w.get_chat_prompt()
        {
            w.set_chat_prompt(draft.clone());
            *previous = draft;
        } else {
            q.set_destination("Chat changed. Copy your text before reopening.".into());
        }
    });
    let weak = w.as_weak();
    let q = popup.as_weak();
    let workspace = ws.clone();
    popup.on_submit(move || {
        let (Some(w), Some(q)) = (weak.upgrade(), q.upgrade()) else {
            return;
        };
        if !commands::chat_visible(&w)
            || !w.get_chat_model_ready()
            || w.get_tools_open()
            || w.get_privilege_rows().row_count() > 0
            || w.get_project_fit_rows().row_count() > 0
            || q.get_draft().trim().is_empty()
            || q.get_draft() != w.get_chat_prompt()
            || !last
                .borrow()
                .as_ref()
                .is_some_and(|(dest, _)| *dest == target(&w, &workspace))
        {
            q.set_destination("Check the current chat in Aerie before sending.".into());
            return;
        }
        let _ = q.hide();
        w.invoke_chat_send(q.get_draft());
        raise(w.window());
    });
    let other = popup.as_weak();
    w.window().on_close_requested(move || {
        if let Some(q) = other.upgrade() {
            let _ = q.hide();
        }
        slint::CloseRequestResponse::HideWindow
    });
    Some((popup, shortcut(w, path)))
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn shortcut(_: &AppWindow, _: PathBuf) -> slint::Timer {
    slint::Timer::default()
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn shortcut(w: &AppWindow, path: PathBuf) -> slint::Timer {
    use global_hotkey::{
        GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
        hotkey::{Code, HotKey, Modifiers},
    };
    let timer = slint::Timer::default();
    let active = Rc::new(RefCell::new(None::<(GlobalHotKeyManager, HotKey)>));
    w.set_quick_supported(true);
    let weak = w.as_weak();
    let listener = active.clone();
    let saved = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| s.trim().parse::<i32>().ok())
        .unwrap_or_default();
    w.on_quick_change(move |i| {
        let Some(w) = weak.upgrade() else { return };
        let mut registration = active.borrow_mut();
        if registration.is_some() && i == w.get_quick_index() {
            return;
        }
        let next = if i == 0 {
            None
        } else {
            let modifiers = match i {
                1 => Modifiers::CONTROL | Modifiers::ALT,
                2 => Modifiers::CONTROL | Modifiers::SHIFT,
                _ => return,
            };
            let key = HotKey::new(Some(modifiers), Code::Space);
            let Ok(manager) = GlobalHotKeyManager::new().and_then(|m| m.register(key).map(|()| m))
            else {
                w.set_quick_status(
                    "Shortcut unavailable. Choose another shortcut or use Commands.".into(),
                );
                return;
            };
            Some((manager, key))
        };
        if let Some((m, k)) = registration.take() {
            let _ = m.unregister(k);
        }
        *registration = next;
        w.set_quick_index(i);
        w.set_quick_status(
            if std::fs::write(&path, i.to_string()).is_err() {
                "Shortcut changed for this session only."
            } else if i == 0 {
                "Global shortcut off."
            } else {
                "Quick entry shortcut enabled."
            }
            .into(),
        );
    });
    if saved > 0 {
        w.invoke_quick_change(saved);
    }
    let weak = w.as_weak();
    timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(120),
        move || {
            while let Ok(event) = GlobalHotKeyEvent::receiver().try_recv() {
                if event.state == HotKeyState::Pressed
                    && listener
                        .borrow()
                        .as_ref()
                        .is_some_and(|(_, k)| k.id() == event.id)
                    && let Some(w) = weak.upgrade()
                {
                    w.invoke_quick_open();
                }
            }
        },
    );
    timer
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn quick_target_changes_with_chat_and_file_content() {
        i_slint_backend_testing::init_no_event_loop();
        let w = AppWindow::new().unwrap();
        let ws = Mutex::new(Workspace::default());
        let before = target(&w, &ws);
        ws.lock().unwrap().shown = "B".into();
        assert_ne!(before, target(&w, &ws));
        let second = target(&w, &ws);
        ws.lock().unwrap().files.push(crate::attach::Attachment {
            png: None,
            name: "x".into(),
            text: "data".into(),
        });
        assert_ne!(second, target(&w, &ws));
    }
}
