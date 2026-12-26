use super::{RAYCAST, keys, raycast_import, result, row};
use crate::model::{CMD, CTRL, FN, ModifierConstraints, OPT, SHIFT, Shortcut, SourceNote, Trigger};
use plist::Value;
use std::path::Path;

const APP: &str = "Raycast";
const PREF: &str = "raycastGlobalHotkey";
const HYPER_PREF: &str = "raycast_hyperKey_state";
const V1_PLIST: &str = "com.raycast.macos.v1.plist";

pub(super) fn read(
    preferences: &Path,
    support: &Path,
    data_dir: &Path,
) -> Option<(Vec<Shortcut>, SourceNote)> {
    let primary_path = preferences.join(format!("{RAYCAST}.plist"));
    let v1_path = preferences.join(V1_PLIST);
    let snapshot = raycast_import::load_snapshot(data_dir);

    if !primary_path.exists() && !v1_path.exists() && !support.is_dir() && snapshot.is_none() {
        return None;
    }

    // Raycast Classic (v1.x) encrypts raycast-enc.sqlite and Raycast 2.x encrypts main.db, ai.db,
    // and settings_v2.db with macOS Keychain keys. Keyclash never accesses another app's Keychain
    // secrets; command and extension hotkeys come from an optional user-imported `.rayconfig`.
    let unavailable = "Command and extension hotkeys are unavailable from readable local files";

    let mut rows = Vec::new();
    let mut saw_global_key = false;
    let mut parsed_global = false;
    let mut parsed_hyper = false;
    let mut primary_unreadable = false;

    // Prefer the primary plist; fall back to com.raycast.macos.v1.plist (preserved after v2 migration).
    let candidates = [&primary_path, &v1_path];
    for (idx, plist_path) in candidates.iter().enumerate() {
        if !plist_path.exists() {
            continue;
        }
        let prefs = Value::from_file(plist_path);
        let Some(dict) = prefs.as_ref().ok().and_then(Value::as_dictionary) else {
            if idx == 0 {
                primary_unreadable = true;
            }
            continue;
        };

        if !parsed_global && let Some(binding) = dict.get(PREF) {
            saw_global_key = true;
            if let Some(trigger) = binding.as_string().and_then(parse_classic_hotkey) {
                rows.push(
                    row(APP, RAYCAST, "Open Raycast", trigger, plist_path)
                        .detail(format!("{} · {PREF}", plist_path.display())),
                );
                parsed_global = true;
            }
        }

        if !parsed_hyper && let Some(hyper_val) = dict.get(HYPER_PREF)
            && let Some((trigger, constraints, include_shift)) = parse_hyper_key_plist(hyper_val)
        {
            let combo = if include_shift { "⌃⌥⌘⇧" } else { "⌃⌥⌘" };
            let mut item = row(APP, RAYCAST, "Hyper Key", trigger, plist_path)
                .detail(format!("{} · {HYPER_PREF} ({combo})", plist_path.display()));
            item.modifiers = constraints;
            rows.push(item);
            parsed_hyper = true;
        }
    }

    let plist_found_any = !rows.is_empty();

    if let Some(snap) = snapshot {
        let date_suffix = snap
            .export_date()
            .map(|d| format!(" ({d})"))
            .unwrap_or_default();
        for item in snap.shortcuts {
            // Prefer live plaintext plist entries for Open Raycast / Hyper Key when both exist.
            if (parsed_global && item.action == "Open Raycast")
                || (parsed_hyper && item.action == "Hyper Key")
            {
                continue;
            }
            rows.push(item);
        }
        let status = if plist_found_any {
            format!("Read launcher preferences and imported Raycast export{date_suffix}.")
        } else {
            format!("Read imported Raycast export{date_suffix}. Live databases are encrypted.")
        };
        return Some(result(APP, rows, status, true));
    }

    Some(if plist_found_any {
        result(
            APP,
            rows,
            format!("Read the launcher preference. {unavailable}."),
            true,
        )
    } else {
        let status = if saw_global_key {
            "Stored launcher hotkey is empty or uses an unsupported format"
        } else if primary_unreadable {
            "Could not read com.raycast.macos.plist"
        } else {
            "No plaintext launcher hotkey found"
        };
        result(APP, vec![], format!("{status}. {unavailable}."), false)
    })
}

/// Parse Raycast Classic hotkey strings such as `"Option-49"`, `"Command-Shift-36"`,
/// `"Command-Command"` (double-tap Command), or `"Command-55"` (modifier + modifier keycode).
pub(super) fn parse_classic_hotkey(hotkey: &str) -> Option<Trigger> {
    if hotkey.is_empty() {
        return None;
    }
    let parts: Vec<&str> = hotkey.split('-').collect();
    if parts.is_empty() {
        return None;
    }

    // Form 1: Double-tap encoded as repeated modifier name ("Command-Command", "Option-Option", ...).
    if parts.len() == 2 && parts[0] == parts[1] {
        let bit = classic_modifier_bit(parts[0])?;
        return Some(Trigger::ModTap { mods: bit, taps: 2 });
    }

    let last = *parts.last()?;
    let code = last.parse::<i64>().ok()?;
    let mod_parts = &parts[..parts.len() - 1];

    // Form 2: Double-tap encoded as modifier + its own Carbon modifier keycode (e.g. "Command-55",
    // "Command-54", "Shift-56", "Shift-60", "Option-58", "Option-61", "Control-59", "Control-62").
    if mod_parts.len() == 1
        && let Some(bit) = classic_modifier_bit(mod_parts[0])
        && classic_modifier_keycode_bit(code) == Some(bit)
    {
        return Some(Trigger::ModTap { mods: bit, taps: 2 });
    }

    let mut mods = 0u8;
    for part in mod_parts {
        let bit = classic_modifier_bit(part)?;
        if mods & bit != 0 {
            return None;
        }
        mods |= bit;
    }
    keys(code, mods)
}

fn classic_modifier_bit(name: &str) -> Option<u8> {
    Some(match name {
        "Command" => CMD,
        "Control" => CTRL,
        "Option" => OPT,
        "Shift" => SHIFT,
        "Function" => FN,
        _ => return None,
    })
}

fn classic_modifier_keycode_bit(code: i64) -> Option<u8> {
    match code {
        54 | 55 => Some(CMD),
        56 | 60 => Some(SHIFT),
        58 | 61 => Some(OPT),
        59 | 62 => Some(CTRL),
        _ => None,
    }
}

fn parse_hyper_key_plist(value: &Value) -> Option<(Trigger, ModifierConstraints, bool)> {
    let dict = value.as_dictionary()?;
    let enabled = plist_bool(dict.get("enabled")?)?;
    if !enabled {
        return None;
    }
    let key_code = dict.get("keyCode")?.as_signed_integer()?;
    let include_shift = dict.get("includeShiftKey").and_then(plist_bool).unwrap_or(true);
    let (trigger, constraints) = raycast_import::hyper_key_from_hid(key_code)?;
    Some((trigger, constraints, include_shift))
}

fn plist_bool(v: &Value) -> Option<bool> {
    match v {
        Value::Boolean(b) => Some(*b),
        Value::Integer(i) => i.as_signed().map(|n| n != 0),
        _ => None,
    }
}
