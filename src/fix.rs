//! How to change a shortcut, so a clash can be removed: which file, settings screen or app to open,
//! and which key combinations near it are still free.

use crate::model::*;
use std::collections::HashSet;
use std::process::Command;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FixAction {
    /// Open this config file in the text editor.
    OpenFile(String),
    /// Open System Settings › Keyboard.
    KeyboardSettings,
    OpenSettings,
    /// Open the app that owns the hotkey (bundle id).
    OpenApp(String),
    Nothing,
}

#[derive(Clone, Debug)]
pub struct Fix {
    /// Short text for the link.
    pub label: &'static str,
    /// The full instruction.
    pub how: String,
    pub action: FixAction,
}

/// Where the person changes this shortcut.
pub fn fix_for(s: &Shortcut) -> Fix {
    if s.bundle.as_deref() == Some(crate::bundle::BUNDLE_ID) && s.origin == Origin::AppSettings && s.scope == Scope::Global {
        return Fix { label: "Open Settings", how: "Change the Peek shortcut in Keyclash › Settings › Peek.".into(), action: FixAction::OpenSettings };
    }
    let app_action = || match &s.bundle {
        Some(b) if b == crate::bundle::BUNDLE_ID => FixAction::OpenSettings,
        Some(b) if b != "*" && b != crate::sources::MACOS && b.contains('.') => FixAction::OpenApp(b.clone()),
        _ => FixAction::Nothing,
    };
    if s.retained_menu {
        return Fix {
            label: "Verify in app",
            how: format!("Open {} to verify this menu shortcut. Scan again after opening it.", s.app),
            action: app_action(),
        };
    }
    match s.origin {
        Origin::ConfigFile | Origin::KeyRemap => {
            // The detail starts with the file path, then " · " and the line.
            let (file, line) = s.detail.split_once(" · ").unwrap_or((s.detail.as_str(), ""));
            if file.starts_with('/') {
                let at = if line.is_empty() { String::new() } else { format!(" Look for: {line}") };
                Fix { label: "Edit file", how: format!("Change the keys in {file}.{at}"), action: FixAction::OpenFile(file.to_string()) }
            } else {
                Fix { label: "Open app", how: format!("Change this in the settings of {}.", s.app), action: app_action() }
            }
        }
        Origin::SystemSettings if s.detail == crate::sources::SERVICES_DETAIL => Fix {
            label: "Keyboard settings",
            how: format!("System Settings › Keyboard › Keyboard Shortcuts… › Services. Find \"{}\". Change its keys or turn it off.", s.action),
            action: FixAction::KeyboardSettings,
        },
        Origin::SystemSettings => Fix {
            label: "Keyboard settings",
            how: format!("System Settings › Keyboard › Keyboard Shortcuts… Find \"{}\". Change its keys or turn it off.", s.action),
            action: FixAction::KeyboardSettings,
        },
        Origin::AppSettings if s.detail.starts_with("Custom menu shortcut") => Fix {
            label: "Keyboard settings",
            how: format!("You set this one: System Settings › Keyboard › Keyboard Shortcuts… › App Shortcuts › \"{}\".", s.action),
            action: FixAction::KeyboardSettings,
        },
        Origin::AppSettings if s.bundle.as_deref() == Some(crate::launchers::KM) && !s.detail.starts_with("Settings key ") => Fix {
            label: "Open Keyboard Maestro",
            how: format!("In the Keyboard Maestro Editor, select the macro \"{}\" and click its Hot Key Trigger field to record new keys.", s.action),
            action: app_action(),
        },
        Origin::AppSettings if matches!(s.bundle.as_deref(), Some(crate::launchers::BTT | crate::launchers::BTT_SETAPP))
            && !s.detail.starts_with("Settings key ") => Fix {
            label: "Open BetterTouchTool",
            how: format!("In BetterTouchTool, select Keyboard Shortcuts, choose All Apps or the target app, then select \"{}\" and record new keys in its trigger settings.", s.action),
            action: app_action(),
        },
        Origin::AppSettings if s.bundle.as_deref() == Some(crate::launchers::RAYCAST) && s.detail.ends_with(" · raycastGlobalHotkey") => Fix {
            label: "Open Raycast",
            how: "In Raycast, open Settings › General and record new keys in Raycast Hotkey.".into(),
            action: app_action(),
        },
        Origin::LiveMenu | Origin::RememberedMenu | Origin::MenuFile => menu_fix(s),
        Origin::ElectronBundle if s.scope == Scope::App => menu_fix(s),
        Origin::AppSettings | Origin::BuiltInDefault | Origin::ElectronBundle => Fix {
            label: "Open app",
            how: format!("Open {} and change \"{}\" in its settings.", s.app, s.action),
            action: app_action(),
        },
    }
}

/// A menu item has fixed keys; macOS can give it other keys.
fn menu_fix(s: &Shortcut) -> Fix {
    Fix {
        label: "Give other keys",
        how: format!(
            "System Settings › Keyboard › Keyboard Shortcuts… › App Shortcuts › +. Choose {}, type the menu title \"{}\" exactly, then press the new keys.",
            s.app, s.action
        ),
        action: FixAction::KeyboardSettings,
    }
}

pub fn run(action: &FixAction, open_settings: impl FnOnce()) {
    let _ = match action {
        FixAction::OpenFile(p) => Command::new("/usr/bin/open").args(["-t", p]).spawn(),
        FixAction::KeyboardSettings => Command::new("/usr/bin/open").arg("x-apple.systempreferences:com.apple.Keyboard-Settings.extension").spawn(),
        FixAction::OpenApp(b) => Command::new("/usr/bin/open").args(["-b", b]).spawn(),
        FixAction::OpenSettings => return open_settings(),
        FixAction::Nothing => return,
    };
}

/// Keys of a US keyboard with their row and column, to measure which keys are near.
const ROWS: [(&str, f32); 4] = [("`1234567890-=", 0.0), ("QWERTYUIOP[]\\", 1.5), ("ASDFGHJKL;'", 1.75), ("ZXCVBNM,./", 2.25)];

fn position(key: &str) -> Option<(f32, f32)> {
    let c = key.chars().next().filter(|_| key.chars().count() == 1)?;
    ROWS.iter().enumerate().find_map(|(r, (keys, offset))| keys.chars().position(|k| k == c).map(|i| (i as f32 + offset, r as f32)))
}

/// Every trigger in use (turned on, not only inside a tool's own mode).
pub fn used_triggers(list: &[Shortcut]) -> HashSet<Trigger> {
    list.iter().filter(|s| s.enabled && s.scope != Scope::Mode).map(|s| s.trigger.clone()).collect()
}

/// Session shortcuts and standard editing keys can be taken even on an empty scan.
pub fn available_for_suggestion(t: &Trigger, used: &HashSet<Trigger>) -> bool {
    let Trigger::Combo { mods, key } = t else { return false };
    if mods & !SHIFT == 0 {
        return false;
    }
    let reserved = match *mods {
        m if m == (CTRL | CMD) => matches!(key.as_str(), "Q" | "Space" | "F"),
        m if m == (SHIFT | CMD) => key == "Q",
        m if m == (OPT | CMD) => matches!(key.as_str(), "Q" | "Escape"),
        m if m == (OPT | SHIFT | CMD) => key == "Q",
        FN => matches!(key.as_str(), "H" | "A" | "C" | "N" | "M" | "F" | "Q" | "E"),
        _ => false,
    };
    !reserved && crate::usage::standard_shortcut(t).is_none() && !used.contains(t)
}

/// Up to `n` combinations with the same modifier keys that no app or tool uses, nearest keys first.
pub fn free_keys_near(t: &Trigger, used: &HashSet<Trigger>, n: usize) -> Vec<Trigger> {
    let Trigger::Combo { mods, key } = t else { return Vec::new() };
    // A key by itself, or with Shift only, types text: never suggest it.
    if *mods & !(SHIFT) == 0 {
        return Vec::new();
    }
    let from = position(key).unwrap_or((6.0, 1.5));
    let mut free: Vec<(f32, Trigger)> = ROWS
        .iter()
        .flat_map(|(keys, _)| keys.chars())
        .map(|c| c.to_string())
        .filter(|k| k != key)
        .filter_map(|k| {
            let (x, y) = position(&k)?;
            let cand = Trigger::Combo { mods: *mods, key: k };
            available_for_suggestion(&cand, used).then(|| ((x - from.0).powi(2) + (y - from.1).powi(2), cand))
        })
        .collect();
    free.sort_by(|a, b| a.0.total_cmp(&b.0));
    free.into_iter().take(n).map(|(_, t)| t).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyclash_peek_opens_its_settings_window() {
        let row = Shortcut::new("Keyclash", "Peek", Trigger::ModTap { mods: CMD, taps: 2 }, Scope::Global, Origin::AppSettings)
            .bundle(Some(crate::bundle::BUNDLE_ID));
        let action = fix_for(&row).action;
        assert_eq!(action, FixAction::OpenSettings);
        let mut opened = false;
        run(&action, || opened = true);
        assert!(opened);
    }

    #[test]
    fn where_to_change() {
        let s = Shortcut::new("AeroSpace", "focus left", Trigger::combo(CTRL | OPT | CMD, "Left"), Scope::Global, Origin::ConfigFile)
            .bundle(Some("bobko.aerospace"))
            .detail("/Users/me/.aerospace.toml · [mode.main.binding] ctrl-alt-cmd-left");
        let f = fix_for(&s);
        assert_eq!(f.action, FixAction::OpenFile("/Users/me/.aerospace.toml".into()));
        assert!(f.how.contains("ctrl-alt-cmd-left"));

        let s = Shortcut::new("Rectangle", "Next Display", Trigger::combo(CTRL | OPT | CMD, "Right"), Scope::Global, Origin::BuiltInDefault)
            .bundle(Some("com.knollsoft.Rectangle"));
        assert_eq!(fix_for(&s).action, FixAction::OpenApp("com.knollsoft.Rectangle".into()));

        let s = Shortcut::new("Mail", "Attach Files…", Trigger::combo(CMD | SHIFT, "A"), Scope::App, Origin::MenuFile).bundle(Some("com.apple.mail"));
        let f = fix_for(&s);
        assert_eq!(f.action, FixAction::KeyboardSettings);
        assert!(f.how.contains("Attach Files…"));

        let s = Shortcut::new("macOS", "Mission Control", Trigger::combo(CTRL, "Up"), Scope::Global, Origin::SystemSettings).bundle(Some(crate::sources::MACOS));
        assert_eq!(fix_for(&s).action, FixAction::KeyboardSettings);
    }

    #[test]
    fn generic_launcher_preferences_keep_generic_instructions() {
        for (app, bundle) in [("Keyboard Maestro", crate::launchers::KM), ("BetterTouchTool", crate::launchers::BTT)] {
            let shortcut = Shortcut::new(app, "Show editor", Trigger::combo(CMD, "T"), Scope::Global, Origin::AppSettings)
                .bundle(Some(bundle))
                .detail("Settings key KeyboardShortcuts_showEditor");
            let fix = fix_for(&shortcut);
            assert_eq!(fix.label, "Open app");
            assert_eq!(fix.action, FixAction::OpenApp(bundle.into()));
        }
    }

    #[test]
    fn free_keys() {
        let t = Trigger::combo(CTRL | OPT, "F");
        let used: HashSet<Trigger> = [t.clone(), Trigger::combo(CTRL | OPT, "G"), Trigger::combo(CTRL | OPT, "D")].into_iter().collect();
        let free = free_keys_near(&t, &used, 4);
        assert_eq!(free.len(), 4);
        assert!(free.iter().all(|f| !used.contains(f) && f.mods() == CTRL | OPT));
        // D and G next to F are taken, so the nearest free key is R, above F.
        assert_eq!(free[0], Trigger::combo(CTRL | OPT, "R"));
        // A plain key is never suggested.
        for mods in [0, SHIFT] {
            let plain = Trigger::combo(mods, "F");
            assert!(free_keys_near(&plain, &used, 4).is_empty());
            assert!(!available_for_suggestion(&plain, &used));
        }
    }

    #[test]
    fn option_character_keys_can_be_suggested() {
        for mods in [OPT, OPT | SHIFT] {
            let used = HashSet::from([Trigger::combo(mods, "G")]);
            let free = free_keys_near(&Trigger::combo(mods, "F"), &used, 4);
            assert_eq!(free.len(), 4);
            for trigger in free {
                assert_eq!(trigger.mods(), mods);
                assert!(!used.contains(&trigger));
                assert_eq!(crate::usage::standard_key(&trigger), Some("Types a special character"));
            }
        }
    }

    #[test]
    fn free_keys_exclude_session_and_editing_chords_even_on_an_empty_scan() {
        let used = HashSet::new();
        for (mods, near, excluded) in [
            (CTRL | CMD, "T", "QF"),
            (CTRL, "Up", "AEKDFBNPHTYOWU"),
            (FN, "Left", "HACNMFQE"),
            (CMD | SHIFT, "T", "QZ"),
            (CMD | OPT, "T", "Q"),
            (CMD | OPT | SHIFT, "T", "Q"),
            (CMD, "T", "ACVXZ"),
        ] {
            let free = free_keys_near(&Trigger::combo(mods, near), &used, usize::MAX);
            assert!(free.contains(&Trigger::combo(mods, "1")));
            for key in excluded.chars() {
                assert!(!free.contains(&Trigger::combo(mods, key.to_string())), "{mods} {key}");
            }
        }
        assert!(!available_for_suggestion(&Trigger::combo(OPT | CMD, "Escape"), &used));
        assert!(!available_for_suggestion(&Trigger::combo(CTRL | CMD, "Space"), &used));
        assert!(!available_for_suggestion(&Trigger::combo(CMD, "Tab"), &used));
    }
}
