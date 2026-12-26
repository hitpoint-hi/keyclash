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
    let zh = crate::i18n::is_zh();
    if s.bundle.as_deref() == Some(crate::bundle::BUNDLE_ID) && s.origin == Origin::AppSettings && s.scope == Scope::Global {
        return Fix {
            label: if zh { "打开设置" } else { "Open Settings" },
            how: if zh {
                "在 Keyclash › 设置 › Peek 中修改 Peek 快捷键。".into()
            } else {
                "Change the Peek shortcut in Keyclash › Settings › Peek.".into()
            },
            action: FixAction::OpenSettings,
        };
    }
    let app_action = || match &s.bundle {
        Some(b) if b == crate::bundle::BUNDLE_ID => FixAction::OpenSettings,
        Some(b) if b != "*" && b != crate::sources::MACOS && b.contains('.') => FixAction::OpenApp(b.clone()),
        _ => FixAction::Nothing,
    };
    if s.retained_menu {
        return Fix {
            label: if zh { "在应用中验证" } else { "Verify in app" },
            how: if zh {
                format!("打开 {} 以验证此菜单快捷键，打开后再重新扫描。", s.app)
            } else {
                format!("Open {} to verify this menu shortcut. Scan again after opening it.", s.app)
            },
            action: app_action(),
        };
    }
    match s.origin {
        Origin::ConfigFile | Origin::KeyRemap => {
            // The detail starts with the file path, then " · " and the line.
            let (file, line) = s.detail.split_once(" · ").unwrap_or((s.detail.as_str(), ""));
            if file.starts_with('/') {
                let at = if line.is_empty() {
                    String::new()
                } else if zh {
                    format!(" 查找：{line}")
                } else {
                    format!(" Look for: {line}")
                };
                Fix {
                    label: if zh { "编辑文件" } else { "Edit file" },
                    how: if zh {
                        format!("在 {file} 中修改按键。{at}")
                    } else {
                        format!("Change the keys in {file}.{at}")
                    },
                    action: FixAction::OpenFile(file.to_string()),
                }
            } else {
                Fix {
                    label: if zh { "打开应用" } else { "Open app" },
                    how: if zh {
                        format!("在 {} 的设置中修改此快捷键。", s.app)
                    } else {
                        format!("Change this in the settings of {}.", s.app)
                    },
                    action: app_action(),
                }
            }
        }
        Origin::SystemSettings if s.detail == crate::sources::SERVICES_DETAIL => Fix {
            label: if zh { "键盘设置" } else { "Keyboard settings" },
            how: if zh {
                format!("打开“系统设置 › 键盘 › 键盘快捷键… › 服务”，找到“{}”，修改按键或将其关闭。", s.action)
            } else {
                format!("System Settings › Keyboard › Keyboard Shortcuts… › Services. Find \"{}\". Change its keys or turn it off.", s.action)
            },
            action: FixAction::KeyboardSettings,
        },
        Origin::SystemSettings => Fix {
            label: if zh { "键盘设置" } else { "Keyboard settings" },
            how: if zh {
                format!("打开“系统设置 › 键盘 › 键盘快捷键…”，找到“{}”，修改按键或将其关闭。", s.action)
            } else {
                format!("System Settings › Keyboard › Keyboard Shortcuts… Find \"{}\". Change its keys or turn it off.", s.action)
            },
            action: FixAction::KeyboardSettings,
        },
        Origin::AppSettings if s.detail.starts_with("Custom menu shortcut") => Fix {
            label: if zh { "键盘设置" } else { "Keyboard settings" },
            how: if zh {
                format!("这是你自定义的快捷键：系统设置 › 键盘 › 键盘快捷键… › App 快捷键 › “{}”。", s.action)
            } else {
                format!("You set this one: System Settings › Keyboard › Keyboard Shortcuts… › App Shortcuts › \"{}\".", s.action)
            },
            action: FixAction::KeyboardSettings,
        },
        Origin::AppSettings if s.bundle.as_deref() == Some(crate::launchers::KM) && !s.detail.starts_with("Settings key ") => Fix {
            label: if zh { "打开 Keyboard Maestro" } else { "Open Keyboard Maestro" },
            how: if zh {
                format!("在 Keyboard Maestro 编辑器中选中宏“{}”，点击其 Hot Key Trigger 输入框录入新按键。", s.action)
            } else {
                format!("In the Keyboard Maestro Editor, select the macro \"{}\" and click its Hot Key Trigger field to record new keys.", s.action)
            },
            action: app_action(),
        },
        Origin::AppSettings if matches!(s.bundle.as_deref(), Some(crate::launchers::BTT | crate::launchers::BTT_SETAPP))
            && !s.detail.starts_with("Settings key ") => Fix {
            label: if zh { "打开 BetterTouchTool" } else { "Open BetterTouchTool" },
            how: if zh {
                format!("在 BetterTouchTool 中选择 Keyboard Shortcuts，选中 All Apps 或目标应用，然后选择“{}”并在触发器设置中录入新按键。", s.action)
            } else {
                format!("In BetterTouchTool, select Keyboard Shortcuts, choose All Apps or the target app, then select \"{}\" and record new keys in its trigger settings.", s.action)
            },
            action: app_action(),
        },
        Origin::AppSettings if s.bundle.as_deref() == Some(crate::launchers::RAYCAST)
            && (s.detail.ends_with(" · raycastGlobalHotkey") || s.detail.ends_with(" · globalHotkey")) => Fix {
            label: if zh { "打开 Raycast" } else { "Open Raycast" },
            how: if zh {
                "在 Raycast 中打开 Settings › General，并在 Raycast Hotkey 中录入新按键。".into()
            } else {
                "In Raycast, open Settings › General and record new keys in Raycast Hotkey.".into()
            },
            action: app_action(),
        },
        Origin::AppSettings if s.bundle.as_deref() == Some(crate::launchers::RAYCAST)
            && (s.detail.contains(" · raycast_hyperKey_state") || s.detail.contains(" · hyperKeyCode")) => Fix {
            label: if zh { "打开 Raycast" } else { "Open Raycast" },
            how: if zh {
                "在 Raycast 中打开 Settings › Advanced（或 Keyboard），修改或关闭 Hyper Key。".into()
            } else {
                "In Raycast, open Settings › Advanced (or Keyboard) and change or disable Hyper Key.".into()
            },
            action: app_action(),
        },
        Origin::AppSettings if s.bundle.as_deref() == Some(crate::launchers::RAYCAST)
            && s.detail.starts_with(crate::launchers::raycast_import::EXPORT_DETAIL_PREFIX) => Fix {
            label: if zh { "打开 Raycast" } else { "Open Raycast" },
            how: if zh {
                format!("在 Raycast 中打开 Settings › Extensions，找到“{}”，修改或清除其快捷键，然后重新导入 .rayconfig。", s.action)
            } else {
                format!("In Raycast, open Settings › Extensions, find \"{}\", change or clear its hotkey, then re-import your .rayconfig.", s.action)
            },
            action: app_action(),
        },
        Origin::LiveMenu | Origin::RememberedMenu | Origin::MenuFile => menu_fix(s),
        Origin::ElectronBundle if s.scope == Scope::App => menu_fix(s),
        Origin::AppSettings | Origin::BuiltInDefault | Origin::ElectronBundle => Fix {
            label: if zh { "打开应用" } else { "Open app" },
            how: if zh {
                format!("打开 {} 并在其设置中修改“{}”。", s.app, s.action)
            } else {
                format!("Open {} and change \"{}\" in its settings.", s.app, s.action)
            },
            action: app_action(),
        },
    }
}

/// A menu item has fixed keys; macOS can give it other keys.
fn menu_fix(s: &Shortcut) -> Fix {
    let zh = crate::i18n::is_zh();
    Fix {
        label: if zh { "改绑按键" } else { "Give other keys" },
        how: if zh {
            format!(
                "打开“系统设置 › 键盘 › 键盘快捷键… › App 快捷键 › +”，选择 {}，准确输入菜单标题“{}”，再按下新快捷键。",
                s.app, s.action
            )
        } else {
            format!(
                "System Settings › Keyboard › Keyboard Shortcuts… › App Shortcuts › +. Choose {}, type the menu title \"{}\" exactly, then press the new keys.",
                s.app, s.action
            )
        },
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

/// Every trigger in use (turned on, not only inside a tool's own mode).
pub fn used_triggers(list: &[Shortcut]) -> HashSet<Trigger> {
    list.iter().filter(|s| s.enabled && s.scope != Scope::Mode).flat_map(|s| s.modifiers.chords(&s.trigger)).collect()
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
    crate::layout::with_active(|layout| free_keys_in_layout(t, used, n, layout, false))
}

pub(crate) fn free_keys_in_layout(t: &Trigger, used: &HashSet<Trigger>, n: usize, layout: Option<&crate::layout::Layout>, include_center: bool) -> Vec<Trigger> {
    let Trigger::Combo { mods, key } = t else { return Vec::new() };
    if mods & !SHIFT == 0 { return Vec::new(); }
    let mut positions = Vec::new();
    for (row, keys) in crate::keyboard::ANSI_ROWS.iter().enumerate() {
        let mut col = 0.0;
        for &(_, name, width) in *keys {
            if let Some(code) = crate::layout::us_code(name) {
                let label = match layout.filter(|l| !l.keys.is_empty()) {
                    Some(l) => l.keys.get(&code).cloned(),
                    None => Some(name.to_owned()),
                };
                if let Some(label) = label { positions.push((label, col, row as f32)); }
            }
            col += width;
        }
    }
    let center = crate::keys::shifted_base_in(key, layout).unwrap_or_else(|| key.clone());
    let (x, y) = positions.iter().find(|(k, _, _)| k == &center)
        .map_or((6.0, 2.5), |(_, x, y)| (*x, *y));
    let mut candidates = Vec::new();
    for (label, col, row) in positions {
        let cand = crate::keys::clean_trigger_in(*mods, label, layout);
        if (include_center || cand != *t) && available_for_suggestion(&cand, used) {
            candidates.push(((x - col).powi(2) + (y - row).powi(2), cand));
        }
    }
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut seen = HashSet::new();
    candidates.into_iter().map(|(_, t)| t).filter(|t| seen.insert(t.clone())).take(n).collect()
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
    fn nearby_keys_follow_colemak_dh_positions() {
        let layout = crate::layout::Layout { name: "Colemak-DH".into(), id: "test".into(),
            keys: [(4, "M"), (38, "N"), (40, "E"), (32, "L"), (45, "K"), (46, "H")]
                .into_iter().map(|(code, k)| (code, k.into())).collect(), shifted: Default::default() };
        let chord = |k| Trigger::combo(CTRL | OPT, k);
        let free = free_keys_in_layout(&chord("N"), &HashSet::new(), 4, Some(&layout), false);
        assert_eq!(free, [chord("M"), chord("E"), chord("L"), chord("K")]);
    }

    #[test]
    fn azerty_candidates_exclude_occupied_shifted_digits() {
        let layout = crate::layout::Layout { name: "AZERTY".into(), id: "test".into(),
            keys: [(18, "&"), (19, "É"), (12, "A")].into_iter().map(|(c, k)| (c, k.into())).collect(),
            shifted: [(18, "1"), (19, "2")].into_iter().map(|(c, k)| (c, k.into())).collect() };
        let used = HashSet::from([crate::keys::clean_trigger_in(CMD, "1".into(), Some(&layout))]);
        assert!(used.contains(&Trigger::combo(CMD | SHIFT, "&")));
        let from = Trigger::combo(CMD | SHIFT, "A");
        assert_eq!(free_keys_in_layout(&from, &used, 8, Some(&layout), false), [Trigger::combo(CMD | SHIFT, "É")]);
    }

    #[test]
    fn suggestions_check_canonical_keys_even_without_shift_translation() {
        let layout = crate::layout::Layout { name: "Partial".into(), id: "test".into(),
            keys: [(18, "!".into()), (12, "A".into())].into(), shifted: Default::default() };
        let used = HashSet::from([Trigger::combo(CMD | SHIFT, "1")]);
        let free = free_keys_in_layout(&Trigger::combo(CMD, "A"), &used, 8, Some(&layout), false);
        assert!(free.is_empty());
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
