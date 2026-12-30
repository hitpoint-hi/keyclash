use super::messages as tr;
use std::borrow::Cow;

/// Localized display name for a `SourceNote` in the "Where we looked" tab.
/// Keeps canonical English `SourceNote::name` intact in data and MCP output.
pub fn source_note_name(name: &str) -> &str {
    match name {
        "macOS keyboard shortcuts" => tr::macos_keyboard_shortcuts(),
        "macOS Services and Quick Actions" => tr::macos_services(),
        "App settings files" => tr::app_settings_files(),
        "Sandboxed app settings" => tr::sandboxed_settings(),
        "Tool config files" => tr::tool_configs(),
        "ChatGPT dictation settings" => tr::dictation_settings(),
        "App JSON settings" => tr::json_settings(),
        "Rectangle built-in defaults" => tr::rectangle_defaults(),
        "Remembered live menus" => tr::remembered_menus(),
        "Menu files inside apps" => tr::app_menus(),
        "Electron app code" => tr::electron_code(),
        "Live menus of running apps" => tr::running_menus(),
        "Spaceman hotkeys" => tr::spaceman_hotkeys(),
        "BetterTouchTool" => "BetterTouchTool",
        "Keyboard Maestro" => "Keyboard Maestro",
        "Raycast" => "Raycast",
        _ => name,
    }
}

/// Localized display status for a `SourceNote` in the "Where we looked" tab.
/// Preserves canonical English `SourceNote::status` in reports and MCP JSON.
pub fn source_note_status(status: &str) -> Cow<'_, str> {
    match status {
        "name table not found; ids only" => return Cow::Borrowed(tr::missing_name_table()),
        "Read from pbs.plist (NSServicesStatus)" => return Cow::Borrowed(tr::services_read()),
        "NSServicesStatus in pbs.plist is not a dictionary" => return Cow::Borrowed(tr::services_invalid()),
        "No NSServicesStatus settings in pbs.plist" => return Cow::Borrowed(tr::services_missing()),
        "No pbs.plist settings file" => return Cow::Borrowed(tr::pbs_missing()),
        "Could not read pbs.plist" => return Cow::Borrowed(tr::pbs_unreadable()),
        "not stored in settings; taken from Rectangle's defaults (guess)" => {
            return Cow::Borrowed(tr::rectangle_estimate());
        }
        "AeroSpace, OmniWM, skhd, Karabiner, Wispr Flow, editor key bindings" => {
            return Cow::Borrowed(tr::tool_list());
        }
        "read from desktop keybindings.json" => return Cow::Borrowed(tr::dictation_read()),
        "Accessibility permission not granted — running apps' live menus skipped" => {
            return Cow::Borrowed(tr::live_skipped());
        }
        "BetterTouchTool is disabled in preferences" => {
            return Cow::Borrowed(tr::btt_disabled());
        }
        "Active BetterTouchTool database could not be identified" => {
            return Cow::Borrowed(tr::btt_unidentified());
        }
        "The BetterTouchTool database named in preferences is unavailable" => {
            return Cow::Borrowed(tr::btt_missing());
        }
        "Enabled keyboard shortcuts from the BetterTouchTool database" => {
            return Cow::Borrowed(tr::btt_read());
        }
        "BetterTouchTool database unavailable, changing, or using an unsupported schema" => {
            return Cow::Borrowed(tr::btt_unavailable());
        }
        "Read exported preset snapshots. Verify that each preset is enabled in BetterTouchTool" => {
            return Cow::Borrowed(tr::btt_snapshots());
        }
        "Could not read BetterTouchTool preset exports" => {
            return Cow::Borrowed(tr::btt_unreadable());
        }
        "Enabled hot keys in Keyboard Maestro Macros.plist" => {
            return Cow::Borrowed(tr::km_read());
        }
        "Could not read Keyboard Maestro Macros.plist" => {
            return Cow::Borrowed(tr::km_unreadable());
        }
        "Read the launcher preference. Command and extension hotkeys are unavailable from readable local files." => {
            return Cow::Borrowed(tr::raycast_read());
        }
        "Stored launcher hotkey is empty or uses an unsupported format. Command and extension hotkeys are unavailable from readable local files." =>
        {
            return Cow::Borrowed(tr::raycast_invalid());
        }
        "Could not read com.raycast.macos.plist. Command and extension hotkeys are unavailable from readable local files." =>
        {
            return Cow::Borrowed(tr::raycast_unreadable());
        }
        "No plaintext launcher hotkey found. Command and extension hotkeys are unavailable from readable local files." =>
        {
            return Cow::Borrowed(tr::raycast_missing());
        }
        "Read launcher preferences and imported Raycast export." => return Cow::Borrowed(tr::raycast_both()),
        "Read imported Raycast export. Live databases are encrypted." => return Cow::Borrowed(tr::raycast_snapshot()),
        _ => {}
    }
    if let Some(date) = status
        .strip_prefix("Read launcher preferences and imported Raycast export (")
        .and_then(|s| s.strip_suffix(")."))
    {
        return Cow::Owned(tr::raycast_both_dated(date));
    }
    if let Some(date) = status
        .strip_prefix("Read imported Raycast export (")
        .and_then(|s| s.strip_suffix("). Live databases are encrypted."))
    {
        return Cow::Owned(tr::raycast_snapshot_dated(date));
    }
    if let Some(err) = status
        .strip_prefix("Could not read BetterTouchTool configuration directory (")
        .and_then(|s| s.strip_suffix(')'))
    {
        return Cow::Owned(tr::btt_directory(err));
    }
    if let Some(rest) = status.strip_suffix(" macOS defaults you never changed (guess)")
        && let Some((set_count, defaults)) = rest.split_once(" set in your Keyboard Shortcuts settings, ")
    {
        return Cow::Owned(tr::system_counts(set_count, defaults));
    }
    if let Some(n) = status.strip_suffix(" settings files read") {
        return Cow::Owned(tr::settings_read(n));
    }
    if let Some(n) = status.strip_suffix(" app containers read") {
        return Cow::Owned(tr::containers_read(n));
    }
    if let Some(rest) = status.strip_prefix("macOS blocked the settings of ")
        && let Some((head, _)) = rest.split_once(". Their hotkeys are not in the list.")
        && let Some((count, names)) = head.split_once(" sandboxed apps")
    {
        return Cow::Owned(tr::sandbox_blocked(count, names));
    }
    if let Some(n) = status.strip_suffix(" apps ship readable menu files") {
        return Cow::Owned(tr::menu_files_read(n));
    }
    if let Some(n) = status.strip_suffix(" Electron apps scanned") {
        return Cow::Owned(tr::electron_scanned(n));
    }
    if let Some(n) = status.strip_suffix(" installed app versions read on an earlier scan") {
        return Cow::Owned(tr::remembered_count(n));
    }
    if let Some(names) = status.strip_prefix("hotkeys stored as text: ") {
        return Cow::Owned(tr::text_hotkeys(names));
    }
    if let Some(rest) = status.strip_suffix(" incomplete or unavailable")
        && let Some((complete, incomplete)) = rest.split_once(" complete, ")
    {
        return Cow::Owned(tr::menu_coverage(complete, incomplete));
    }
    if let Some(ver) = status.strip_prefix("No shortcut definitions for version ") {
        return Cow::Owned(tr::version_unknown(ver));
    }
    if let Some(ver) = status
        .strip_prefix("Version ")
        .and_then(|s| s.strip_suffix(" defaults and named workspaces"))
    {
        return Cow::Owned(tr::version_defaults(ver));
    }
    if let Some(ver) = status
        .strip_prefix("Version ")
        .and_then(|s| s.strip_suffix(": this keyboard layout has overlapping Spaceman shortcuts"))
    {
        return Cow::Owned(tr::version_overlap(ver));
    }
    Cow::Borrowed(status)
}
