use super::{RAYCAST, keys, result, row};
use crate::model::{CMD, CTRL, FN, OPT, SHIFT, Shortcut, SourceNote, Trigger};
use plist::Value;
use std::path::Path;

const APP: &str = "Raycast";
const PREF: &str = "raycastGlobalHotkey";

pub(super) fn read(path: &Path, support: &Path) -> Option<(Vec<Shortcut>, SourceNote)> {
    if !path.exists() && !support.is_dir() {
        return None;
    }
    // The local main.db, settings.db and settings_v2.db inspected for this source
    // lacked a plaintext SQLite header. A read-only SQLite schema query returned
    // SQLITE_NOTADB for all three. Raycast documents local encryption. This probe
    // does not establish the cipher or read command and extension hotkeys.
    let unavailable = "Command and extension hotkeys are unavailable from readable local files";
    let prefs = Value::from_file(path);
    let binding = prefs
        .as_ref()
        .ok()
        .and_then(Value::as_dictionary)
        .and_then(|p| p.get(PREF));
    Some(match binding.and_then(Value::as_string).and_then(parse) {
        Some(trigger) => result(
                APP,
                vec![row(APP, RAYCAST, "Open Raycast", trigger, path)
                    .detail(format!("{} · {PREF}", path.display()))],
                format!("Read the launcher preference. {unavailable}."),
                true,
        ),
        None => {
            let status = if binding.is_some() {
                "Stored launcher hotkey is empty or uses an unsupported format"
            } else if path.exists() && prefs.as_ref().ok().and_then(Value::as_dictionary).is_none() {
                "Could not read com.raycast.macos.plist"
            } else {
                "No plaintext launcher hotkey found"
            };
            result(APP, vec![], format!("{status}. {unavailable}."), false)
        }
    })
}

fn parse(hotkey: &str) -> Option<Trigger> {
    let mut parts = hotkey.split('-');
    let code = parts.next_back()?.parse::<i64>().ok()?;
    let mut mods = 0;
    for part in parts {
        let bit = match part {
            "Command" => CMD,
            "Control" => CTRL,
            "Option" => OPT,
            "Shift" => SHIFT,
            "Function" => FN,
            _ => return None,
        };
        if mods & bit != 0 {
            return None;
        }
        mods |= bit;
    }
    keys(code, mods)
}
