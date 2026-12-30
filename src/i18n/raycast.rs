use super::messages as tr;
use std::borrow::Cow;

/// Localize Keyclash's generated titles at display time. Keep names from the export
/// verbatim, even when a name contains another separator or looks like a command.
pub fn raycast_action(action: &str) -> Cow<'_, str> {
    let title = match action {
        "Command" => tr::raycast_command(),
        "Capture Raycast Window" => tr::raycast_capture(),
        "Clipboard History" => tr::raycast_clipboard(),
        "Search Emoji & Symbols" => tr::raycast_emoji(),
        "Search Snippets" => tr::raycast_snippets(),
        "Create Snippet" => tr::raycast_new_snippet(),
        "Search Quicklinks" => tr::raycast_links(),
        "Create Quicklink" => tr::raycast_new_link(),
        "Search Files" => tr::raycast_files(),
        "Search Menu Items" => tr::raycast_menu_items(),
        "Switch Windows" => tr::raycast_switch_windows(),
        "Calculator History" => tr::raycast_calculator(),
        "Toggle Raycast Notes" => tr::raycast_toggle_notes(),
        "Create Note" => tr::raycast_new_note(),
        "Search Notes" => tr::raycast_notes(),
        "AI Chat" => tr::raycast_ai_chat(),
        "Quick AI" => tr::raycast_quick_ai(),
        "Confetti" => tr::raycast_confetti(),
        "Lock Screen" => tr::raycast_lock(),
        "Window Management › Left Half" => tr::raycast_left(),
        "Window Management › Right Half" => tr::raycast_right(),
        "Window Management › Top Half" => tr::raycast_top(),
        "Window Management › Bottom Half" => tr::raycast_bottom(),
        "Window Management › Maximize" => tr::raycast_maximize(),
        "Window Management › Almost Maximize" => tr::raycast_almost_maximize(),
        "Window Management › Center" => tr::raycast_center(),
        "Window Management › Reasonable Size" => tr::raycast_resize(),
        "Window Management › Next Display" => tr::raycast_next_display(),
        "Window Management › Previous Display" => tr::raycast_previous_display(),
        "Window Management › Toggle Fullscreen" => tr::raycast_fullscreen(),
        "My Schedule" => tr::raycast_schedule(),
        "Search Screenshots" => tr::raycast_screenshots(),
        "Translate" => tr::raycast_translate(),
        "Define Word" => tr::raycast_define(),
        "Script Command" => tr::raycast_script_command(),
        "Application" => tr::raycast_application(),
        _ => {
            let (kind, name) = action.split_once(" › ").unwrap_or((action, ""));
            let label = match kind {
                "Quicklink" => tr::raycast_quicklink(),
                "Window Layout" => tr::raycast_layout(),
                "Script" => tr::raycast_script(),
                "System Settings" => tr::raycast_system_settings(),
                "AI Command" => tr::raycast_ai_command(),
                "AI Preset" => tr::raycast_ai_preset(),
                "Apple Shortcut" => tr::raycast_apple_shortcut(),
                "Extension" => tr::raycast_extension(),
                _ => return match action.strip_prefix("Open ") {
                    Some(app) => tr::raycast_open_app(app).into(),
                    None => action.into(),
                },
            };
            if !name.is_empty() {
                return format!("{label} › {name}").into();
            }
            label
        }
    };
    title.into()
}
