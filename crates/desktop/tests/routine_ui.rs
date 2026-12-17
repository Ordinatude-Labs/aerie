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
    assert_eq!(window.get_routine_scope(), "");
    assert_eq!(window.get_routine_write_scope(), "");
    assert!(!window.get_routine_catch_up());

    window.set_routine_name("digest".into());
    window.set_routine_bot("planner".into());
    window.set_routine_prompt("Summarise the branch".into());
    window.set_routine_scope("release".into());
    window.set_routine_write_scope("workspace_write".into());
    window.set_routine_every("60".into());
    window.set_routine_budget("0.50".into());
    window.set_routine_reasoning_effort("low".into());
    window.set_routine_deliver("local".into());
    window.set_routine_catch_up(true);
    window.set_routines_message("Added with its declared write.".into());

    assert_eq!(window.get_routine_scope(), "release");
    assert_eq!(window.get_routine_write_scope(), "workspace_write");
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
        "0.50".into(),
        "low".into(),
        "local".into(),
        true,
    );
    let values = captured.lock().expect("the capture lock");
    assert_eq!(values.len(), 10);
    assert_eq!(values[3], "release");
    assert_eq!(values[4], "workspace_write");
    assert_eq!(values[9], "true");
}
