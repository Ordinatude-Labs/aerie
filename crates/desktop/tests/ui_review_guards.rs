//! Static guards for the desktop usability review's visual and accessibility invariants.
//!
//! These read the Slint sources as text, so they run without a window or display and fail at the
//! exact file and line an edit drifted from the review (UX-09, UX-11, UX-14, UX-15, UX-17, UX-18).

use std::collections::HashMap;

const APP: &str = include_str!("../ui/app.slint");
const HUB: &str = include_str!("../ui/hub.slint");
const MANAGE: &str = include_str!("../ui/manage.slint");
const THEME: &str = include_str!("../ui/theme.slint");
const ICONS: &str = include_str!("../ui/icons.slint");

const UI_FILES: [(&str, &str); 5] = [
    ("crates/desktop/ui/app.slint", APP),
    ("crates/desktop/ui/hub.slint", HUB),
    ("crates/desktop/ui/manage.slint", MANAGE),
    ("crates/desktop/ui/theme.slint", THEME),
    ("crates/desktop/ui/icons.slint", ICONS),
];

#[test]
fn no_font_size_is_below_twelve_pixels() {
    let mut failures = Vec::new();
    for (file, source) in UI_FILES {
        let code = without_comments(source);
        for (line_no, line) in code.lines().enumerate() {
            for px in literal_font_sizes(line) {
                if px < 12 {
                    failures.push(format!(
                        "{file}:{}: font-size is {px}px (minimum 12px): {}",
                        line_no + 1,
                        line.trim()
                    ));
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "font-size below 12px in the Slint UI sources:\n{}",
        failures.join("\n")
    );
}

#[test]
fn no_low_contrast_hint_colour_literal() {
    let mut failures = Vec::new();
    for (file, source) in UI_FILES {
        let code = without_comments(source);
        for (line_no, line) in code.lines().enumerate() {
            if line.to_ascii_lowercase().contains("#6f7885") {
                failures.push(format!(
                    "{file}:{}: #6f7885 is below AA contrast; use #a3adbb or a theme token: {}",
                    line_no + 1,
                    line.trim()
                ));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "low-contrast #6f7885 literal in the Slint UI sources:\n{}",
        failures.join("\n")
    );
}

#[test]
fn compact_breakpoint_is_at_least_1024_pixels() {
    let code = without_comments(APP);
    let marker = "property <bool> compact:";
    let Some(pos) = code.find(marker) else {
        panic!("app.slint has no `property <bool> compact:` declaration");
    };
    let line = code[..pos].matches('\n').count() + 1;
    let rest = &code[pos + marker.len()..];
    let Some(semi) = rest.find(';') else {
        panic!("app.slint:{line}: compact declaration has no terminating semicolon");
    };
    let value: String = rest[..semi]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let Some(number) = value
        .strip_prefix("self.width<")
        .and_then(|value| value.strip_suffix("px"))
    else {
        panic!("app.slint:{line}: compact declaration is not `self.width < <n>px`: {value}");
    };
    let breakpoint: u32 = number.parse().unwrap_or_else(|_| {
        panic!("app.slint:{line}: compact breakpoint is not a number: {value}")
    });
    assert!(
        breakpoint >= 1024,
        "app.slint:{line}: compact breakpoint is {breakpoint}px; UX-11 requires at least 1024px"
    );
}

#[test]
fn wizard_next_uses_primary_button() {
    let code = without_comments(APP);
    let mut offset = None;
    let mut label_line = 0;
    let mut cursor = 0;
    for (line_no, line) in code.split_inclusive('\n').enumerate() {
        if line.contains("text") && line.contains("root.next-label") {
            let pos = line
                .find("root.next-label")
                .expect("the matching line contains the label");
            offset = Some(cursor + pos);
            label_line = line_no + 1;
            break;
        }
        cursor += line.len();
    }
    let Some(offset) = offset else {
        panic!("app.slint has no wizard control labelled root.next-label");
    };
    let pairs = brace_pairs(&code);
    let Some((open, _)) = enclosing_block(offset, &pairs) else {
        panic!("app.slint:{label_line}: root.next-label is not inside a control");
    };
    let kind = control_kind_before(&code, open);
    let control_line = code[..open].matches('\n').count() + 1;
    assert_eq!(
        kind, "PrimaryButton",
        "app.slint:{control_line}: the wizard Next/Finish control labelled root.next-label \
         must be a PrimaryButton, found {kind}"
    );
}

#[test]
fn permissions_default_label_asks_before_tools() {
    let code = without_comments(APP);
    let marker = "property <string> permissions-label:";
    let Some(pos) = code.find(marker) else {
        panic!("app.slint has no permissions-label property");
    };
    let line = code[..pos].matches('\n').count() + 1;
    let rest = &code[pos + marker.len()..];
    let Some(semi) = rest.find(';') else {
        panic!("app.slint:{line}: permissions-label has no terminating semicolon");
    };
    let value = rest[..semi].trim();
    let label = value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(value);
    assert_eq!(
        label, "Ask before tools",
        "app.slint:{line}: UX-09 requires permissions-label to default to \"Ask before tools\""
    );
}

#[test]
fn footer_exposes_labelled_status_details_control() {
    let code = without_comments(APP);
    if !code.contains("status-detail") {
        return;
    }
    assert!(
        code.contains("root.status-detail"),
        "app.slint defines status-detail but does not draw it"
    );

    let pairs = brace_pairs(&code);
    let pair_map: HashMap<usize, usize> = pairs.iter().copied().collect();
    let mut found = None;
    for kind in ["TouchArea", "Button", "PrimaryButton", "FocusScope"] {
        for block in blocks_of_kind(&code, kind, &pair_map) {
            let body = &code[block.open + 1..block.close];
            let labelled = body.lines().any(|line| {
                let lower = line.to_ascii_lowercase();
                let has_label =
                    lower.contains("accessible-label") || lower.trim_start().starts_with("text:");
                let mentions_details = lower.contains("details")
                    || lower.contains("status detail")
                    || lower.contains("status-detail");
                has_label && mentions_details
            });
            if labelled {
                found = Some(block.line);
                break;
            }
        }
        if found.is_some() {
            break;
        }
    }
    assert!(
        found.is_some(),
        "app.slint defines status-detail, but no footer control is labelled to show status details"
    );
}

#[test]
fn custom_touch_areas_have_accessible_role_or_label() {
    let code = without_comments(APP);
    let pairs = brace_pairs(&code);
    let pair_map: HashMap<usize, usize> = pairs.iter().copied().collect();
    let mut failures = Vec::new();
    for block in blocks_of_kind(&code, "TouchArea", &pair_map) {
        let body = &code[block.open + 1..block.close];
        if body.trim().is_empty() {
            continue;
        }
        if !has_clicked_handler(body) {
            continue;
        }
        let roles = property_values(body, "accessible-role");
        if roles.iter().any(|role| role == "none") {
            continue;
        }
        let has_role = !roles.is_empty();
        let has_label = !property_values(body, "accessible-label").is_empty();
        if !has_role && !has_label {
            let source_line = APP.lines().nth(block.line - 1).unwrap_or("").trim();
            failures.push(format!(
                "crates/desktop/ui/app.slint:{}: TouchArea with a clicked handler needs \
                 accessible-role or accessible-label: {source_line}",
                block.line
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "custom TouchAreas without an accessible role or label:\n{}",
        failures.join("\n")
    );
}

#[test]
fn settings_navigation_is_goal_based_and_searchable() {
    let code = without_comments(APP);
    for group in ["Models", "Work", "Teams", "Security", "Advanced"] {
        assert!(
            code.contains(&format!("\"{group}\"")),
            "settings navigation is missing the {group} goal group"
        );
    }
    assert!(
        code.contains("property <string> settings-search:"),
        "app.slint has no Settings search property"
    );
    assert!(
        code.contains("callback settings-search-changed(query: string)"),
        "app.slint has no real Settings search callback"
    );
    assert!(
        code.contains("settings-search-results"),
        "app.slint does not draw real Settings search results"
    );
    assert!(
        code.contains("settings-section-notes"),
        "app.slint has no Settings group notes"
    );
}

#[test]
fn provider_advanced_disclosure_hides_raw_provider_fields() {
    let code = without_comments(APP);
    assert!(
        code.contains("property <bool> settings-provider-advanced:"),
        "app.slint has no settings-provider-advanced disclosure property"
    );
    let marker = "if root.settings-provider-advanced : VerticalLayout {";
    let pos = code
        .find(marker)
        .expect("the provider raw fields are not behind the Advanced disclosure");
    let open = pos + marker.len() - 1;
    let pairs = brace_pairs(&code);
    let close = pairs
        .iter()
        .find_map(|&(left, right)| (left == open).then_some(right))
        .expect("the Advanced disclosure block has no closing brace");
    let body = &code[open..=close];
    for field in [
        "Models (comma separated)",
        "Reasoning dialect",
        "Extra headers",
        "Enabled",
    ] {
        assert!(
            body.contains(field),
            "{field} is not inside the Advanced provider disclosure"
        );
    }
}

#[test]
fn settings_removes_route_placeholders_and_keeps_chrome() {
    let code = without_comments(APP);
    assert!(
        !code.contains("route is not connected"),
        "Settings still draws a route-not-connected placeholder"
    );
    assert!(code.contains("680px"), "the 680px content cap was lost");
    assert!(code.contains("\"Close\""), "the Close control was lost");
    assert!(
        code.contains("Unsaved changes"),
        "the sticky dirty bar was lost"
    );
    assert!(
        code.contains("settings-close"),
        "the settings close control was lost"
    );
}

#[test]
fn first_run_models_step_offers_preset_cards_and_visible_continue_without_model() {
    let code = without_comments(APP);
    assert!(
        code.contains("for preset[idx] in root.preset-rows : SetupOption"),
        "the first-run Models step does not draw preset cards"
    );
    let continue_pos = code
        .find("text: \"Continue without a model\"")
        .expect("Continue without a model is missing from the wizard");
    let invalid_pos = code
        .find("if root.provider-mode != \"none\" && !root.models-valid")
        .expect("the models validation line is missing");
    assert!(
        continue_pos < invalid_pos,
        "Continue without a model is only offered after a failed Next"
    );
    assert!(
        code.contains("needs no internet") && code.contains("may have no API key"),
        "local loopback provider wording is missing from the wizard or Settings"
    );
}

#[test]
fn empty_conversation_offers_model_starter_or_one_connect_action() {
    let code = without_comments(APP);
    assert!(
        code.contains("property <bool> chat-model-ready:"),
        "the empty conversation has no real connected-model state"
    );
    assert!(
        code.contains("Send your first question"),
        "the empty conversation does not offer a first-question cue"
    );
    assert!(
        code.contains("Model and cost:") || code.contains("Model and cost"),
        "the empty conversation does not show model/cost context"
    );
    let connect = code
        .rfind("text: \"Connect a model\"")
        .expect("the empty conversation has no Connect a model action");
    let settings_models = code[connect..]
        .find("root.settings-section = 0")
        .expect("Connect a model does not open Settings -> Models");
    assert!(settings_models < 600, "Connect a model must jump to Models");
}

#[test]
fn main_shell_uses_the_shared_icon_set_instead_of_text_glyph_controls() {
    let code = without_comments(APP);
    assert!(
        code.contains("from \"icons.slint\""),
        "app.slint does not import the shared icon set"
    );
    for glyph in ["☰", "■", "↑", "×", "✓", "▸", "←", "‹"] {
        assert!(
            !code.contains(&format!("\"{glyph}")),
            "app.slint still draws the text glyph control {glyph:?}; use Icon from icons.slint"
        );
    }
    for kind in [
        "menu",
        "attach",
        "shield",
        "send",
        "stop",
        "close",
        "copy",
        "history",
        "plus",
        "chevron-down",
        "chevron-up",
        "chevron-right",
        "check",
        "minimize",
        "maximize",
        "restore",
        "arrow-left",
    ] {
        assert!(
            ICONS.contains(&format!("\"{kind}\"")),
            "icons.slint has no {kind} vector"
        );
    }
    assert!(
        code.contains("accessible-label: \"Attach files\"")
            && code.contains("accessible-label: \"Send message\"")
            && code.contains("accessible-label: \"Stop reply\"")
            && code.contains("accessible-label: \"Copy message\"")
            && code.contains("accessible-label: \"Conversation history\""),
        "an icon control lost its accessible label"
    );
}

#[test]
fn window_chrome_is_a_custom_title_bar_with_labelled_controls() {
    let code = without_comments(APP);
    assert!(
        code.contains("no-frame: root.window-controls"),
        "the window does not use client-side decoration"
    );
    assert!(
        code.contains("WindowMoveArea"),
        "the custom title bar has no WindowMoveArea drag region"
    );
    assert!(
        code.contains("resize-border-width:"),
        "the frameless window would not stay resizable"
    );
    for label in [
        "Minimize window",
        "Maximize window",
        "Restore window",
        "Close window",
    ] {
        assert!(
            code.contains(&format!("\"{label}\"")),
            "the custom title bar has no accessible {label} control"
        );
    }
}

#[test]
fn reduced_motion_property_guards_every_live_animation() {
    let code = without_comments(APP);
    assert!(
        code.contains("in-out property <bool> reduced-motion:"),
        "app.slint has no reduced-motion property"
    );
    assert!(
        code.contains("root.hub-motion && !root.reduced-motion"),
        "the hub view does not respect reduced motion"
    );
    let animations = code.matches("animate ").count();
    let guarded = code.matches("root.reduced-motion ? 0ms").count();
    assert!(animations > 0, "the live indicator has no animation");
    assert_eq!(
        animations, guarded,
        "every animation must fall to 0ms when reduced motion is set"
    );
    assert!(
        code.contains("running: (root.chat-busy || root.trace-live) && !root.reduced-motion"),
        "the live motion timer is not stopped by reduced motion"
    );
}

#[test]
fn theme_carries_the_one_radius_spacing_and_surface_scale() {
    for token in [
        "radius-chip",
        "radius-control",
        "radius-card",
        "radius-window",
        "space-1",
        "space-2",
        "space-3",
        "space-4",
        "space-6",
        "motion-quick",
        "motion-live",
        "accent-text",
        "accent-strong",
        "human",
        "success",
        "danger",
    ] {
        assert!(
            THEME.contains(token),
            "theme.slint is missing the {token} token"
        );
    }
    let app = without_comments(APP);
    assert!(
        app.contains("AerieTheme.radius-card") && app.contains("AerieTheme.space-3"),
        "the main surfaces do not use the shared radius and spacing tokens"
    );
}

#[test]
fn bot_collaboration_words_survive_in_the_ui() {
    let code = without_comments(APP);
    for phrase in [
        "Squad · ",
        "Role · ",
        "Read-only review",
        "Approval needed",
        "handoff · ",
        "Needs decision",
        "A reply below is sent as you",
    ] {
        assert!(
            code.contains(phrase),
            "the bot collaboration UI lost the word phrase {phrase:?}"
        );
    }
}

#[test]
fn window_preferences_are_persisted_from_settings() {
    let app = without_comments(APP);
    assert!(
        app.contains("callback settings-section-changed(section: int)"),
        "Settings has no callback to persist the last group"
    );
    assert!(
        app.contains("callback reduced-motion-changed(on: bool)"),
        "the reduced-motion toggle has no persistence callback"
    );
    assert!(
        app.contains("text: \"Reduce motion\"") && app.contains("checked: root.reduced-motion"),
        "Settings → Work has no Reduce motion control"
    );
    assert!(
        app.contains("root.settings-section-changed("),
        "changing Settings groups is not reported to Rust"
    );
    assert!(
        app.contains("motion-locked: root.reduced-motion"),
        "the hub Motion switch does not say reduced motion is on"
    );
}

#[test]
fn empty_conversation_offers_starter_cards_with_edit_and_ask() {
    let app = without_comments(APP);
    assert!(
        app.contains("chat-starter-prompts") && app.contains("Start with one of these"),
        "the empty conversation has no starter prompt cards"
    );
    assert!(
        app.contains("text: \"Edit\"")
            && app.contains("text: \"Ask\"")
            && app.contains("Send this prompt: ")
            && app.contains("Put this prompt in the composer: "),
        "a starter prompt does not offer explicit Edit and Ask actions"
    );
}

#[test]
fn conversation_has_markdown_export_and_jump_to_latest() {
    let app = without_comments(APP);
    assert!(
        app.contains("callback chat-export(path: string)")
            && app.contains("Export conversation as Markdown")
            && app.contains("text: \"Save Markdown\""),
        "the conversation header has no Markdown export"
    );
    assert!(
        app.contains("text: \"Jump to latest\"")
            && app.contains("Jump to latest message")
            && app.contains("root.chat-stick-bottom = true;"),
        "a scrolled-up transcript has no Jump to latest action"
    );
    assert!(
        ICONS.contains("\"download\""),
        "the shared icon set has no download vector"
    );
}

#[test]
fn transcript_follows_new_rows_and_stops_when_scrolled_up() {
    let app = without_comments(APP);
    assert!(
        app.contains("changed chat-rows =>")
            && app.contains("root.chat-scroll-pending = root.chat-stick-bottom;"),
        "the transcript does not follow new rows while at the bottom"
    );
    assert!(
        app.contains("transcript-scroll := ScrollView")
            && app.contains(
                "min(0px, transcript-scroll.visible-height - transcript-scroll.content-height)"
            ),
        "the transcript does not scroll to the newest block with a negative content offset"
    );
    assert!(
        app.contains("scrolled => {")
            && app.contains("root.chat-stick-bottom = transcript-scroll.content-y + transcript-scroll.content-height"),
        "scrolling up does not release the transcript from the bottom"
    );
}

#[test]
fn transcript_links_and_attachments_have_safe_actions() {
    let app = without_comments(APP);
    assert!(
        app.contains("row.link") && app.contains("Platform.open-url(row.link_url)"),
        "a safe link row has no explicit Open action"
    );
    assert!(
        app.contains("chat-copy-link(row.link_url)")
            && app.contains("accessible-label: \"Copy link\""),
        "a safe link row has no labelled Copy action"
    );
    assert!(
        app.contains("row.attached") && app.contains("text: \"Attached\""),
        "the composer's attachment note is not drawn as its own block"
    );
    assert!(
        app.contains("FlexboxLayout") && app.contains("width: min(180px, root.width - 140px)"),
        "composer attachment chips do not wrap or elide"
    );
}

#[test]
fn manage_team_has_a_csv_export_control() {
    let manage = without_comments(MANAGE);
    let app = without_comments(APP);
    assert!(
        manage.contains("callback team-csv-export(path: string)"),
        "Manage Team has no CSV export callback"
    );
    assert!(
        manage.contains("text: \"Export CSV\"") && manage.contains("text <=> root.team-csv-path"),
        "Manage Team has no CSV path field and Export CSV button"
    );
    assert!(
        app.contains("callback manage-team-csv-export(path: string)")
            && app.contains("team-csv-export(path) => { root.manage-team-csv-export(path); }"),
        "AppWindow does not forward the Team CSV export"
    );
}

/// Parses literal `font-size: <n>px` values on one line.
fn literal_font_sizes(line: &str) -> Vec<u32> {
    let mut sizes = Vec::new();
    let mut rest = line;
    while let Some(pos) = rest.find("font-size") {
        let after_name = &rest[pos + "font-size".len()..];
        let after_name = after_name.trim_start();
        if after_name.is_empty() {
            break;
        }
        if let Some(after_colon) = after_name.strip_prefix(':') {
            let after_colon = after_colon.trim_start();
            let digits = after_colon
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .count();
            if digits > 0 {
                let after_digits = &after_colon[digits..];
                if let Some(after_px) = after_digits.strip_prefix("px") {
                    let boundary = after_px
                        .chars()
                        .next()
                        .map_or(true, |c| !c.is_ascii_alphanumeric() && c != '_' && c != '-');
                    if boundary {
                        if let Ok(px) = after_colon[..digits].parse::<u32>() {
                            sizes.push(px);
                        }
                    }
                }
            }
        }
        rest = &after_name[1..];
    }
    sizes
}

/// A block's source positions and keyword line, for static Slint parsing.
#[derive(Clone, Copy)]
struct Block {
    open: usize,
    close: usize,
    line: usize,
}

/// Removes // and /* */ comments while preserving newlines and string literals.
fn without_comments(source: &str) -> String {
    let mut output = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    let mut in_string = false;
    let mut in_line_comment = false;
    let mut in_block_comment = false;
    while let Some(ch) = chars.next() {
        if in_line_comment {
            if ch == '\n' {
                in_line_comment = false;
                output.push(ch);
            }
        } else if in_block_comment {
            if ch == '*' && chars.peek() == Some(&'/') {
                chars.next();
                in_block_comment = false;
            } else if ch == '\n' {
                output.push(ch);
            }
        } else if in_string {
            output.push(ch);
            if ch == '\\' {
                if let Some(escaped) = chars.next() {
                    output.push(escaped);
                }
            } else if ch == '"' {
                in_string = false;
            }
        } else if ch == '"' {
            in_string = true;
            output.push(ch);
        } else if ch == '/' && chars.peek() == Some(&'/') {
            chars.next();
            in_line_comment = true;
        } else if ch == '/' && chars.peek() == Some(&'*') {
            chars.next();
            in_block_comment = true;
        } else {
            output.push(ch);
        }
    }
    output
}

/// Finds matching brace offsets, ignoring braces inside string literals.
fn brace_pairs(source: &str) -> Vec<(usize, usize)> {
    let mut stack = Vec::new();
    let mut pairs = Vec::new();
    let mut in_string = false;
    let mut escaped = false;
    for (idx, ch) in source.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => stack.push(idx),
            '}' => {
                if let Some(open) = stack.pop() {
                    pairs.push((open, idx));
                }
            }
            _ => {}
        }
    }
    pairs
}

/// Finds every `kind { ... }` control block in comment-stripped source.
fn blocks_of_kind(source: &str, kind: &str, pairs: &HashMap<usize, usize>) -> Vec<Block> {
    let chars: Vec<(usize, char)> = source.char_indices().collect();
    let mut blocks = Vec::new();
    let mut in_string = false;
    let mut escaped = false;
    let mut index = 0;
    while index < chars.len() {
        let (idx, ch) = chars[index];
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if ch == '"' {
            in_string = true;
            index += 1;
            continue;
        }
        if source[idx..].starts_with(kind) {
            let before_ok = source[..idx]
                .chars()
                .next_back()
                .map_or(true, |c| !is_ident_char(c));
            let after_kind = idx + kind.len();
            let after_ok = source[after_kind..]
                .chars()
                .next()
                .map_or(true, |c| !is_ident_char(c));
            if before_ok && after_ok {
                let mut brace = after_kind;
                for (offset, c) in source[after_kind..].char_indices() {
                    if !c.is_whitespace() {
                        brace = after_kind + offset;
                        break;
                    }
                }
                if source[brace..].starts_with('{') {
                    if let Some(&close) = pairs.get(&brace) {
                        blocks.push(Block {
                            open: brace,
                            close,
                            line: source[..idx].matches('\n').count() + 1,
                        });
                    }
                }
            }
        }
        index += 1;
    }
    blocks
}

/// Returns the innermost brace block that contains `offset`.
fn enclosing_block(offset: usize, pairs: &[(usize, usize)]) -> Option<(usize, usize)> {
    pairs
        .iter()
        .filter(|&&(open, close)| open < offset && offset < close)
        .max_by_key(|&&(open, _)| open)
        .copied()
}

/// Reads the control name immediately before a block's opening brace.
fn control_kind_before(source: &str, open: usize) -> String {
    let prefix = &source[..open];
    let line_start = prefix.rfind('\n').map_or(0, |idx| idx + 1);
    let header = prefix[line_start..].trim_end();
    let start = header
        .char_indices()
        .rev()
        .find(|(_, c)| !is_ident_char(*c))
        .map_or(0, |(idx, c)| idx + c.len_utf8());
    header[start..].trim().to_owned()
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// True when the block has a `clicked => ...` handler outside string literals.
fn has_clicked_handler(source: &str) -> bool {
    token_followed_by(source, "clicked", "=>")
}

/// True when a property token appears outside string literals and is followed by `expected`.
fn token_followed_by(source: &str, token: &str, expected: &str) -> bool {
    let mut in_string = false;
    let mut escaped = false;
    for (idx, ch) in source.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
            continue;
        }
        if !source[idx..].starts_with(token) {
            continue;
        }
        let before_ok = source[..idx]
            .chars()
            .next_back()
            .map_or(true, |c| !is_ident_char(c));
        let after_token = idx + token.len();
        let after_ok = source[after_token..]
            .chars()
            .next()
            .map_or(true, |c| !is_ident_char(c));
        if before_ok && after_ok && source[after_token..].trim_start().starts_with(expected) {
            return true;
        }
    }
    false
}

/// Collects the text after `name:` for each property occurrence on a line in the block body.
fn property_values(source: &str, name: &str) -> Vec<String> {
    let mut values = Vec::new();
    let mut in_string = false;
    let mut escaped = false;
    for (idx, ch) in source.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        if ch == '"' {
            in_string = true;
            continue;
        }
        if !source[idx..].starts_with(name) {
            continue;
        }
        let before_ok = source[..idx]
            .chars()
            .next_back()
            .map_or(true, |c| !is_ident_char(c));
        let after_name = idx + name.len();
        let after_ok = source[after_name..]
            .chars()
            .next()
            .map_or(true, |c| !is_ident_char(c));
        if !before_ok || !after_ok {
            continue;
        }
        let after_name = source[after_name..].trim_start();
        let Some(after_colon) = after_name.strip_prefix(':') else {
            continue;
        };
        let value: String = after_colon
            .trim_start()
            .chars()
            .take_while(|c| *c != ';' && *c != '\n' && *c != '}')
            .collect();
        values.push(value.trim().to_owned());
    }
    values
}
