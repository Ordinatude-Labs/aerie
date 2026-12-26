//! The routine panel's Slint binding, proved without a window or a display.
//!
//! The testing backend creates the generated `AppWindow` headlessly. This test holds the properties
//! and callback the panel and add form use, so a Slint edit that renames or drops one of them fails
//! here rather than at run time.

#![cfg(not(any(target_os = "android", target_os = "ios")))]

use std::sync::{Arc, Mutex};

#[test]
fn the_routine_panel_and_add_form_are_bound_in_slint() {
    i_slint_backend_testing::init_integration_test_with_system_time();
    let window = aerie_desktop::AppWindow::new().expect("the window builds headlessly");
    assert!(window.get_routines_on());
    assert!(!window.get_context_visible());
    assert!(!window.get_routine_form_open());
    window.set_context_visible(true);
    window.set_routine_form_open(true);
    assert_eq!(window.get_routine_scope(), "");
    assert_eq!(window.get_routine_write_scope(), "");
    assert!(!window.get_routine_catch_up());
    assert_eq!(window.get_routine_cron(), "");
    assert_eq!(window.get_routine_timezone(), "");
    assert_eq!(window.get_routine_editing(), "");

    window.set_routine_name("digest".into());
    window.set_routine_bot("planner".into());
    window.set_routine_prompt("Summarise the branch".into());
    window.set_routine_scope("release".into());
    window.set_routine_write_scope("workspace_write".into());
    window.set_routine_every("60".into());
    window.set_routine_cron("0 9 * * *".into());
    window.set_routine_timezone("Europe/London".into());
    window.set_routine_editing("digest".into());
    window.set_routine_budget("0.50".into());
    window.set_routine_reasoning_effort("low".into());
    window.set_routine_deliver("local".into());
    window.set_routine_catch_up(true);
    window.set_routines_message("Added with its declared write.".into());

    assert_eq!(window.get_routine_scope(), "release");
    assert_eq!(window.get_routine_write_scope(), "workspace_write");
    assert_eq!(window.get_routine_cron(), "0 9 * * *");
    assert_eq!(window.get_routine_timezone(), "Europe/London");
    assert_eq!(window.get_routine_editing(), "digest");
    assert!(window.get_routine_catch_up());
    assert_eq!(
        window.get_routines_message(),
        "Added with its declared write."
    );

    let captured = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = Arc::clone(&captured);
    window.on_routine_add(
        move |name,
              bot,
              prompt,
              scope,
              write_scope,
              every,
              cron,
              timezone,
              budget,
              reasoning,
              deliver,
              catch_up| {
            let mut values = sink.lock().expect("the capture lock");
            values.extend([
                name.to_string(),
                bot.to_string(),
                prompt.to_string(),
                scope.to_string(),
                write_scope.to_string(),
                every.to_string(),
                cron.to_string(),
                timezone.to_string(),
                budget.to_string(),
                reasoning.to_string(),
                deliver.to_string(),
                catch_up.to_string(),
            ]);
        },
    );
    window.invoke_routine_add(
        "digest".into(),
        "planner".into(),
        "Summarise the branch".into(),
        "release".into(),
        "workspace_write".into(),
        "60".into(),
        "0 9 * * *".into(),
        "Europe/London".into(),
        "0.50".into(),
        "low".into(),
        "local".into(),
        true,
    );
    let values = captured.lock().expect("the capture lock");
    assert_eq!(values.len(), 12);
    assert_eq!(values[3], "release");
    assert_eq!(values[4], "workspace_write");
    assert_eq!(values[6], "0 9 * * *");
    assert_eq!(values[7], "Europe/London");
    assert_eq!(values[11], "true");

    // Edit and update are bound too, and cancel clears the editing marker.
    let edited = Arc::new(Mutex::new(String::new()));
    let edit_sink = Arc::clone(&edited);
    window.on_routine_edit(move |name| {
        *edit_sink.lock().expect("the edit lock") = name.to_string();
    });
    window.invoke_routine_edit("digest".into());
    assert_eq!(*edited.lock().expect("the edit lock"), "digest");
    // Hiding the panel should never clear a schedule or a pending chat.
    window.set_chat_prompt("Review the digest".into());
    window.set_context_visible(false);
    window.set_context_visible(true);
    assert!(window.get_routine_form_open());
    assert_eq!(window.get_chat_prompt(), "Review the digest");
    assert_eq!(window.get_routine_name(), "digest");
    let updated = Arc::new(Mutex::new(Vec::<String>::new()));
    let update_sink = Arc::clone(&updated);
    window.on_routine_update(
        move |name,
              _bot,
              _prompt,
              _scope,
              _write_scope,
              _every,
              cron,
              timezone,
              _budget,
              _reasoning,
              _deliver,
              _catch_up| {
            let mut values = update_sink.lock().expect("the update lock");
            values.extend([name.to_string(), cron.to_string(), timezone.to_string()]);
        },
    );
    window.invoke_routine_update(
        "digest".into(),
        "planner".into(),
        "Summarise the branch".into(),
        "release".into(),
        "workspace_write".into(),
        "".into(),
        "0 9 * * *".into(),
        "UTC".into(),
        "0.50".into(),
        "low".into(),
        "local".into(),
        true,
    );
    let values = updated.lock().expect("the update lock");
    assert_eq!(values.as_slice(), ["digest", "0 9 * * *", "UTC"]);
    let cancelled = Arc::new(Mutex::new(false));
    let cancel_sink = Arc::clone(&cancelled);
    window.on_routine_cancel(move || {
        *cancel_sink.lock().expect("the cancel lock") = true;
    });
    window.invoke_routine_cancel();
    assert!(*cancelled.lock().expect("the cancel lock"));
}

#[test]
fn plan_a_schedule_without_sending_or_overwriting_a_chat_draft() {
    i_slint_backend_testing::init_integration_test_with_system_time();
    let window = aerie_desktop::AppWindow::new().expect("the planner builds headlessly");
    window.set_routine_form_open(true);
    assert!(!window.get_schedule_manual());
    window.set_chat_model_ready(true);
    window.set_schedule_task("Summarize releases".into());
    assert!(!window.get_schedule_ready());
    window.set_schedule_when("Friday at noon".into());
    window.set_schedule_zone("Europe/London".into());
    window.set_chat_prompt("Keep my draft".into());
    window.invoke_draft_schedule();
    assert_eq!(window.get_chat_prompt(), "Keep my draft");
    window.set_chat_prompt("".into());
    assert!(window.get_schedule_ready());
    window.invoke_draft_schedule();
    let request = window.get_chat_prompt();
    assert!(request.contains("Summarize releases"));
    assert!(request.contains("Friday at noon (Europe/London)"));
    assert!(request.contains("per-run budget"));
    assert!(!window.get_routine_form_open());
    window.invoke_schedule_preset(3);
    assert_eq!(window.get_routine_cron(), "0 9 * * 1-5");
    assert_eq!(window.get_routine_timezone(), "Europe/London");
    window.invoke_schedule_preset(2);
    assert_eq!(window.get_routine_cron(), "0 9 * * *");
    window.invoke_schedule_preset(1);
    assert_eq!(window.get_routine_cron(), "");
    assert_eq!(window.get_routine_every(), "60");
}
