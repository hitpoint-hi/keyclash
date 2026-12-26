use super::{RAYCAST, keys, raycast_import, result, row};
use crate::model::{CMD, CTRL, FN, ModifierConstraints, OPT, SHIFT, Shortcut, SourceNote, Trigger};
use plist::Value;
use std::path::Path;

const APP: &str = "Raycast";
const PREF: &str = "raycastGlobalHotkey";
const HYPER_PREF: &str = "raycast_hyperKey_state";
const V1_PLIST: &str = "com.raycast.macos.v1.plist";

#[derive(Default)]
struct PlistFindings {
    unreadable: bool,
    saw_global_key: bool,
    saw_hyper_key: bool,
    global: Option<Shortcut>,
    hyper: Option<Shortcut>,
}

fn read_plist_findings(plist_path: &Path) -> PlistFindings {
    let mut out = PlistFindings::default();
    if !plist_path.exists() {
        return out;
    }
    let prefs = Value::from_file(plist_path);
    let Some(dict) = prefs.as_ref().ok().and_then(Value::as_dictionary) else {
        out.unreadable = true;
        return out;
    };
    if let Some(binding) = dict.get(PREF) {
        out.saw_global_key = true;
        if let Some(trigger) = binding.as_string().and_then(parse_classic_hotkey) {
            out.global = Some(
                row(APP, RAYCAST, "Open Raycast", trigger, plist_path)
                    .detail(format!("{} · {PREF}", plist_path.display())),
            );
        }
    }
    if let Some(hyper_val) = dict.get(HYPER_PREF) {
        out.saw_hyper_key = true;
        if let Some((trigger, constraints, include_shift)) = parse_hyper_key_plist(hyper_val) {
            let combo = if include_shift { "⌃⌥⌘⇧" } else { "⌃⌥⌘" };
            let mut item = row(APP, RAYCAST, "Hyper Key", trigger, plist_path)
                .detail(format!("{} · {HYPER_PREF} ({combo})", plist_path.display()));
            item.modifiers = constraints;
            out.hyper = Some(item);
        }
    }
    out
}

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

    // Precedence:
    // 1. Live `com.raycast.macos.plist` (an explicit key—even empty or disabled—is authoritative
    //    and blocks fallback to the frozen pre-migration `com.raycast.macos.v1.plist`).
    // 2. Imported `.rayconfig` snapshot (fresher than a frozen pre-migration v1 plist).
    // 3. Migrated legacy `com.raycast.macos.v1.plist` (used only when neither primary nor import
    //    authoritatively supplied that entry).
    let primary = read_plist_findings(&primary_path);
    let v1 = read_plist_findings(&v1_path);

    let mut rows = Vec::new();
    let mut have_global = false;
    let mut have_hyper = false;

    if let Some(g) = primary.global {
        rows.push(g);
        have_global = true;
    }
    if let Some(h) = primary.hyper {
        rows.push(h);
        have_hyper = true;
    }
    let primary_found_any = !rows.is_empty();

    if let Some(snap) = snapshot {
        let date_suffix = snap
            .export_date()
            .map(|d| format!(" ({d})"))
            .unwrap_or_default();
        for item in snap.shortcuts {
            // An explicit key in the live primary plist (even empty or disabled) is authoritative.
            if item.action == "Open Raycast" {
                if primary.saw_global_key || have_global {
                    continue;
                }
                have_global = true;
            } else if item.action == "Hyper Key" {
                if primary.saw_hyper_key || have_hyper {
                    continue;
                }
                have_hyper = true;
            }
            rows.push(item);
        }
        // Only fall back to frozen v1 plist when neither primary plist nor the import provided it.
        let mut used_v1 = false;
        if !have_global && !primary.saw_global_key && let Some(g) = v1.global {
            rows.push(g);
            used_v1 = true;
        }
        if !have_hyper && !primary.saw_hyper_key && let Some(h) = v1.hyper {
            rows.push(h);
            used_v1 = true;
        }
        let status = if primary_found_any || used_v1 {
            format!("Read launcher preferences and imported Raycast export{date_suffix}.")
        } else {
            format!("Read imported Raycast export{date_suffix}. Live databases are encrypted.")
        };
        return Some(result(APP, rows, status, true));
    }

    // No snapshot: fall back to v1 plist only for keys absent from the primary plist.
    if !primary.saw_global_key && let Some(g) = v1.global {
        rows.push(g);
    }
    if !primary.saw_hyper_key && let Some(h) = v1.hyper {
        rows.push(h);
    }

    Some(if !rows.is_empty() {
        result(
            APP,
            rows,
            format!("Read the launcher preference. {unavailable}."),
            true,
        )
    } else {
        let saw_global_key = primary.saw_global_key || (!primary.saw_global_key && v1.saw_global_key);
        let status = if saw_global_key {
            "Stored launcher hotkey is empty or uses an unsupported format"
        } else if primary.unreadable {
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
