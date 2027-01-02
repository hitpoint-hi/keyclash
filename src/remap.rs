//! Change the keys of one shortcut: plan the change, write it with a backup, and undo it.
//!
//! Keyclash writes only where it can prove the result:
//! - AeroSpace and OmniWM config files (TOML): the file must parse after the change, and the parsed
//!   file must equal the old one with only this binding changed.
//! - skhd config: exactly one line changes, and that line reads back as the new keys.
//! - App menu items: macOS "App Shortcuts" (`NSUserKeyEquivalents`), written with `defaults` and read back.
//!
//! Everything else (macOS system hotkeys, Karabiner, settings inside apps) gets the manual steps instead.

use crate::i18n::messages as tr;
use crate::keys::{trigger_text, typed_text};
use crate::sources::{parse_user_key_equivalent, parse_dash_binding as parse_dash, parse_dash_position, parse_plus_binding as parse_plus};
use crate::model::*;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

pub const AEROSPACE: &str = "bobko.aerospace";
pub const OMNIWM: &str = "com.barut.OmniWM";
pub const SKHD: &str = "skhd";

/// Where and how Keyclash can change one shortcut.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Writer {
    Aerospace { path: PathBuf, mode: String, key: String },
    Omniwm { path: PathBuf, id: String },
    Skhd { path: PathBuf },
    MenuKeys { domain: String, title: String },
}

const AEROSPACE_WRITER: &str = "AeroSpace config file";
const OMNIWM_WRITER: &str = "OmniWM config file";
const SKHD_WRITER: &str = "skhd config file";

impl Writer {
    pub fn label(&self) -> &'static str {
        match self {
            Writer::Aerospace { .. } => AEROSPACE_WRITER,
            Writer::Omniwm { .. } => OMNIWM_WRITER,
            Writer::Skhd { .. } => SKHD_WRITER,
            Writer::MenuKeys { .. } => "macOS App Shortcuts (NSUserKeyEquivalents)",
        }
    }
}

/// Inspect an installed app's signature at most once per report or session scan.
pub struct MenuAccess<'a> {
    apps: &'a [AppInfo],
    containers: PathBuf,
    signed_sandbox: Cow<'a, RefCell<HashMap<String, bool>>>,
}

impl<'a> MenuAccess<'a> {
    pub fn new(apps: &'a [AppInfo]) -> Self {
        Self { apps, containers: crate::sources::home().join("Library/Containers"), signed_sandbox: Cow::Owned(RefCell::default()) }
    }

    pub fn with_cache(apps: &'a [AppInfo], signed_sandbox: &'a RefCell<HashMap<String, bool>>) -> Self {
        Self { signed_sandbox: Cow::Borrowed(signed_sandbox), ..Self::new(apps) }
    }

    fn sandboxed(&self, domain: &str) -> bool {
        if self.containers.join(domain).exists() {
            return true;
        }
        let domain_key = domain.to_ascii_lowercase();
        let mut checked = self.signed_sandbox.as_ref().borrow_mut();
        if let Some(&sandboxed) = checked.get(&domain_key) {
            return sandboxed;
        }
        // macOS may not have created a container for an app that has never run.
        let sandboxed = self.apps.iter().filter(|a| a.bundle.as_deref().is_some_and(|b| b.eq_ignore_ascii_case(domain)))
            .any(|a| sandbox_entitlement(&a.path));
        checked.insert(domain_key, sandboxed);
        sandboxed
    }
}

#[cfg(target_os = "macos")]
fn sandbox_entitlement(path: &str) -> bool {
    use std::ffi::c_void;

    const K_SEC_CS_DEFAULT_FLAGS: u32 = 0;
    const K_SEC_CS_SIGNING_INFORMATION: u32 = 1 << 1;
    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const SANDBOX_KEY: &[u8] = b"com.apple.security.app-sandbox";

    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        static kSecCodeInfoEntitlementsDict: *const c_void;
        fn SecStaticCodeCreateWithPath(path: *const c_void, flags: u32, static_code: *mut *const c_void) -> i32;
        fn SecCodeCopySigningInformation(code: *const c_void, flags: u32, information: *mut *const c_void) -> i32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFURLCreateFromFileSystemRepresentation(
            allocator: *const c_void,
            buffer: *const u8,
            buf_len: isize,
            is_directory: bool,
        ) -> *const c_void;
        fn CFStringCreateWithBytes(
            alloc: *const c_void,
            bytes: *const u8,
            num_bytes: isize,
            encoding: u32,
            is_external_representation: bool,
        ) -> *const c_void;
        fn CFDictionaryGetValue(dict: *const c_void, key: *const c_void) -> *const c_void;
        fn CFGetTypeID(cf: *const c_void) -> usize;
        fn CFDictionaryGetTypeID() -> usize;
        fn CFBooleanGetTypeID() -> usize;
        fn CFBooleanGetValue(boolean: *const c_void) -> bool;
        fn CFRelease(cf: *const c_void);
    }

    struct CfRef(*const c_void);
    impl Drop for CfRef {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }

    if path.is_empty() {
        return false;
    }
    objc2::rc::autoreleasepool(|_| {
        let bytes = path.as_bytes();
        let is_dir = Path::new(path).is_dir();
        let url = CfRef(unsafe {
            CFURLCreateFromFileSystemRepresentation(std::ptr::null(), bytes.as_ptr(), bytes.len() as isize, is_dir)
        });
        if url.0.is_null() {
            return false;
        }
        let mut code_ptr: *const c_void = std::ptr::null();
        if unsafe { SecStaticCodeCreateWithPath(url.0, K_SEC_CS_DEFAULT_FLAGS, &mut code_ptr) } != 0 || code_ptr.is_null() {
            return false;
        }
        let code = CfRef(code_ptr);

        let mut info_ptr: *const c_void = std::ptr::null();
        if unsafe { SecCodeCopySigningInformation(code.0, K_SEC_CS_SIGNING_INFORMATION, &mut info_ptr) } != 0 || info_ptr.is_null() {
            return false;
        }
        let info = CfRef(info_ptr);

        let ent = unsafe { CFDictionaryGetValue(info.0, kSecCodeInfoEntitlementsDict) };
        if ent.is_null() || unsafe { CFGetTypeID(ent) != CFDictionaryGetTypeID() } {
            return false;
        }
        let key = CfRef(unsafe {
            CFStringCreateWithBytes(
                std::ptr::null(),
                SANDBOX_KEY.as_ptr(),
                SANDBOX_KEY.len() as isize,
                K_CF_STRING_ENCODING_UTF8,
                false,
            )
        });
        if key.0.is_null() {
            return false;
        }
        let val = unsafe { CFDictionaryGetValue(ent, key.0) };
        !val.is_null() && unsafe { CFGetTypeID(val) == CFBooleanGetTypeID() && CFBooleanGetValue(val) }
    })
}

#[cfg(not(target_os = "macos"))]
fn sandbox_entitlement(_path: &str) -> bool {
    false
}

pub(crate) fn check_omniwm_toml(path: &Path) -> Result<(), String> {
    if path.with_file_name("settings.luau").exists() {
        return Err(tr::omni_luau().into());
    }
    Ok(())
}

/// Deduplicated `(settings.luau path, exists)` snapshots for OmniWM config-file shortcuts.
/// Used to invalidate cached remap eligibility if `settings.luau` appears or disappears on disk.
pub(crate) fn omniwm_luau_states<'a>(shortcuts: impl IntoIterator<Item = &'a Shortcut>) -> Vec<(PathBuf, bool)> {
    let mut out: Vec<(PathBuf, bool)> = Vec::new();
    for s in shortcuts {
        if s.origin == Origin::ConfigFile && s.bundle.as_deref() == Some(OMNIWM) {
            let file = s.detail.split_once(" · ").map_or(s.detail.as_str(), |(f, _)| f);
            if file.starts_with('/') {
                let luau = Path::new(file).with_file_name("settings.luau");
                if !out.iter().any(|(p, _)| p == &luau) {
                    let exists = luau.exists();
                    out.push((luau, exists));
                }
            }
        }
    }
    out
}

/// True when every recorded OmniWM `settings.luau` path still has the same existence on disk.
pub(crate) fn omniwm_luau_states_fresh(states: &[(PathBuf, bool)]) -> bool {
    states.iter().all(|(p, existed)| p.exists() == *existed)
}

/// The writer for a shortcut, or the reason that Keyclash cannot change it.
pub fn writer_for(s: &Shortcut, menus: &MenuAccess<'_>) -> Result<Writer, String> {
    if s.retained_menu {
        return Err(tr::verify_before_remap().into());
    }
    if !s.enabled || s.estimated {
        return Err(tr::verify_binding().into());
    }
    let bundle = s.bundle.as_deref().unwrap_or("");
    let (file, rest) = s.detail.split_once(" · ").unwrap_or((s.detail.as_str(), ""));
    match (s.origin, bundle) {
        (Origin::ConfigFile, AEROSPACE) => {
            let inner = rest.strip_prefix("[mode.").and_then(|r| r.split_once(".binding] "));
            match inner {
                Some((mode, key)) if file.starts_with('/') => {
                    Ok(Writer::Aerospace { path: file.into(), mode: mode.to_string(), key: key.to_string() })
                }
                _ => Err(tr::aerospace_missing().into()),
            }
        }
        (Origin::ConfigFile, OMNIWM) => match rest.split_once(" = ") {
            Some((id, _)) if file.starts_with('/') => {
                check_omniwm_toml(Path::new(file))?;
                Ok(Writer::Omniwm { path: file.into(), id: id.to_string() })
            }
            _ => Err(tr::omni_missing().into()),
        },
        (Origin::ConfigFile, SKHD) if file.starts_with('/') => {
            if rest.split(" · ").any(|part| matches!(part, "skhd mode switch" | "skhd pass-through")) {
                return Err(tr::manual_binding(&file));
            }
            Ok(Writer::Skhd { path: file.into() })
        }
        (Origin::LiveMenu | Origin::RememberedMenu | Origin::MenuFile, b) if s.scope == Scope::App && b.contains('.') => {
            menu_writer(s, b, menus)
        }
        (Origin::AppSettings, b) if s.detail.starts_with("Custom menu shortcut") && !b.is_empty() => {
            menu_writer(s, if b == "*" { "NSGlobalDomain" } else { b }, menus)
        }
        _ => Err(tr::cannot_remap(&crate::fix::fix_for(s).how)),
    }
}

fn menu_writer(s: &Shortcut, domain: &str, menus: &MenuAccess<'_>) -> Result<Writer, String> {
    if menus.sandboxed(domain) {
        return Err(tr::sandboxed_remap().into());
    }
    // An app can supply Globe-F for full screen even though App Shortcuts cannot write fn.
    if !matches!(&s.trigger, Trigger::Combo { mods, key }
        if mods & (CMD | OPT | CTRL) != 0 || (*mods == FN && key == "F"))
    {
        return Err(tr::menu_modifier().into());
    }
    Ok(Writer::MenuKeys { domain: domain.to_string(), title: s.action.clone() })
}

// ------------------------------------------------------------------ key spelling per tool

fn combo(t: &Trigger) -> Result<(u8, &str), String> {
    match t {
        Trigger::Combo { mods, key } => Ok((*mods, key.as_str())),
        _ => Err(tr::needs_modifier().into()),
    }
}

/// AeroSpace and skhd spell keys in lower case: "left", "pageup".
fn word_key(key: &str) -> String {
    key.to_lowercase().replace(' ', "")
}

fn known_key(key: &str) -> bool {
    crate::layout::us_code(key).is_some()
        || ["Return", "Escape", "Delete", "Space", "Tab", "Left", "Right", "Up", "Down", "Home", "End", "Page Up", "Page Down"].contains(&key)
        || key.strip_prefix('F').and_then(|n| n.parse::<u8>().ok()).is_some_and(|n| (1..=20).contains(&n))
}

/// AeroSpace: "cmd-alt-shift-h". Keys are named by their place on a US keyboard (the qwerty preset).
pub fn aerospace_binding(t: &Trigger, by_position: bool) -> Result<String, String> {
    let (mods, key) = combo(t)?;
    if mods & FN != 0 {
        return Err(tr::aerospace_fn().into());
    }
    let key = if by_position { crate::layout::with_active(|l| crate::layout::us_position_of(key, l)) } else { key.to_string() };
    if !known_key(&key) {
        return Err(tr::aerospace_key().into());
    }
    let name = match key.as_str() {
        "-" => "minus".into(),
        "=" => "equal".into(),
        "." => "period".into(),
        "," => "comma".into(),
        "/" => "slash".into(),
        "\\" => "backslash".into(),
        "'" => "quote".into(),
        ";" => "semicolon".into(),
        "`" => "backtick".into(),
        "[" => "leftSquareBracket".into(),
        "]" => "rightSquareBracket".into(),
        "Return" => "enter".into(),
        "Escape" => "esc".into(),
        "Delete" => "backspace".into(),
        "Page Up" => "pageUp".into(),
        "Page Down" => "pageDown".into(),
        k => word_key(k),
    };
    let mut parts: Vec<&str> = [(CMD, "cmd"), (OPT, "alt"), (CTRL, "ctrl"), (SHIFT, "shift")].iter().filter(|(b, _)| mods & b != 0).map(|(_, w)| *w).collect();
    parts.push(&name);
    Ok(parts.join("-"))
}

/// OmniWM: "Control+Option+Shift+Command+Left Arrow".
pub fn omniwm_binding(t: &Trigger) -> Result<String, String> {
    let (mods, key) = combo(t)?;
    if mods & FN != 0 {
        return Err(tr::omni_fn().into());
    }
    if !known_key(key) {
        return Err(tr::omni_key().into());
    }
    let name = match key {
        "Left" | "Right" | "Up" | "Down" => format!("{key} Arrow"),
        k => k.to_string(),
    };
    let mut parts: Vec<String> = [(CTRL, "Control"), (OPT, "Option"), (SHIFT, "Shift"), (CMD, "Command")].iter().filter(|(b, _)| mods & b != 0).map(|(_, w)| w.to_string()).collect();
    parts.push(name);
    Ok(parts.join("+"))
}

/// skhd: "ctrl + alt - h". skhd names punctuation by key code only, so those keys are refused.
pub fn skhd_binding(t: &Trigger, sides: ModifierConstraints) -> Result<String, String> {
    let (mods, key) = combo(t)?;
    if !known_key(key) {
        return Err(tr::skhd_key().into());
    }
    if key.chars().count() == 1 && !key.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(tr::skhd_punctuation().into());
    }
    let name = match key {
        "Page Up" => "pageup".into(),
        "Page Down" => "pagedown".into(),
        "Delete" => "backspace".into(),
        k => word_key(k),
    };
    let mut m = Vec::new();
    for (bit, name) in [(FN, "fn"), (CMD, "cmd"), (OPT, "alt"), (CTRL, "ctrl"), (SHIFT, "shift")] {
        if mods & bit == 0 { continue; }
        if sides.left & bit != 0 { m.push(format!("l{name}")); }
        if sides.right & bit != 0 { m.push(format!("r{name}")); }
        if (sides.left | sides.right) & bit == 0 { m.push(name.to_owned()); }
    }
    Ok(if m.is_empty() { name } else { format!("{} - {name}", m.join(" + ")) })
}

/// App Shortcuts: "@~$^k". Arrows and function keys use the AppKit private-use characters.
pub fn menu_equivalent(t: &Trigger) -> Result<String, String> {
    let (mods, key) = combo(t)?;
    if mods & FN != 0 {
        return Err(tr::app_fn().into());
    }
    if mods & (CMD | OPT | CTRL) == 0 {
        return Err(tr::menu_modifier().into());
    }
    let ch: String = match key {
        "Up" => "\u{F700}".into(),
        "Down" => "\u{F701}".into(),
        "Left" => "\u{F702}".into(),
        "Right" => "\u{F703}".into(),
        "Home" => "\u{F729}".into(),
        "End" => "\u{F72B}".into(),
        "Page Up" => "\u{F72C}".into(),
        "Page Down" => "\u{F72D}".into(),
        "Forward Delete" => "\u{F728}".into(),
        k if k.starts_with('F') && k.len() > 1 && k[1..].chars().all(|c| c.is_ascii_digit()) => {
            let n: u32 = k[1..].parse().map_err(|_| tr::unknown_function_key().to_string())?;
            if !(1..=20).contains(&n) {
                return Err(tr::unknown_function_key().into());
            }
            char::from_u32(0xF704 + n - 1).map(String::from).ok_or(tr::unknown_function_key())?
        }
        k if k.chars().count() == 1 => k.to_lowercase(),
        _ => return Err(tr::unsupported_app_key(&key)),
    };
    let mut out = String::new();
    for (bit, c) in [(CTRL, '^'), (OPT, '~'), (SHIFT, '$'), (CMD, '@')] {
        if mods & bit != 0 {
            out.push(c);
        }
    }
    out.push_str(&ch);
    if parse_user_key_equivalent(&out).as_ref() != Some(t) {
        return Err(tr::invalid_app_shortcut().into());
    }
    Ok(out)
}

// ------------------------------------------------------------------ parsing back (proof)

/// The keys an AeroSpace binding names, in the layout in use.
fn read_aerospace(binding: &str, by_position: bool) -> Option<Trigger> {
    if by_position { parse_dash_position(binding) } else { parse_dash(binding) }
}

// ------------------------------------------------------------------ text edits

/// Change one AeroSpace binding key in `[mode.<mode>.binding]`.
fn edit_aerospace(text: &str, mode: &str, old_key: &str, new_key: &str) -> Result<String, String> {
    let header = format!("[mode.{mode}.binding]");
    let mut in_section = false;
    let mut hits = Vec::new();
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        if t.starts_with('[') {
            in_section = t.split('#').next().unwrap_or("").trim().replace(' ', "") == header;
            continue;
        }
        if !in_section {
            continue;
        }
        let Some((k, _)) = t.split_once('=') else { continue };
        let k = k.trim();
        let bare = k.trim_matches('"').trim_matches('\'');
        if bare == old_key {
            hits.push((i, k.to_string()));
        }
        if bare == new_key {
            return Err(tr::aerospace_duplicate(&new_key, &mode));
        }
    }
    let [(i, written)] = hits.as_slice() else {
        return Err(tr::aerospace_lines(&hits.len(), &old_key, &header));
    };
    let quoted = if new_key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') { new_key.to_string() } else { format!("\"{new_key}\"") };
    let pos = lines[*i].find(written.as_str()).ok_or(tr::binding_changed())?;
    let mut out = String::with_capacity(text.len() + 8);
    for (j, line) in lines.iter().enumerate() {
        if j == *i {
            out.push_str(&line[..pos]);
            out.push_str(&quoted);
            out.push_str(&line[pos + written.len()..]);
        } else {
            out.push_str(line);
        }
    }
    Ok(out)
}

/// Proof for an AeroSpace edit: the new file equals the old file with only this key renamed.
fn check_aerospace(before: &str, after: &str, mode: &str, old_key: &str, new_key: &str) -> Result<(), String> {
    let mut want: toml::Table = before.parse().map_err(|e| tr::aerospace_parse(&e))?;
    let got: toml::Table = after.parse().map_err(|e| tr::aerospace_changed_parse(&e))?;
    let b = want
        .get_mut("mode")
        .and_then(|m| m.get_mut(mode))
        .and_then(|m| m.get_mut("binding"))
        .and_then(|b| b.as_table_mut())
        .ok_or(tr::aerospace_missing_mode())?;
    let v = b.remove(old_key).ok_or(tr::aerospace_missing())?;
    b.insert(new_key.to_string(), v);
    if want != got {
        return Err(tr::aerospace_other_changes().into());
    }
    Ok(())
}

fn id_line(line: &str, id: &str) -> bool {
    let re = format!(r#"(^|[{{,\s])id\s*=\s*"{}""#, regex::escape(id));
    regex::Regex::new(&re).is_ok_and(|r| r.is_match(line))
}

/// Change the binding of one OmniWM hotkey (`[[hotkeys]]` with `id = "<id>"`).
fn edit_omniwm(text: &str, id: &str, old: &str, new: &str) -> Result<String, String> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let binding = regex::Regex::new(&format!(r#"binding\s*=\s*"{}""#, regex::escape(old))).map_err(|e| e.to_string())?;
    // Blocks start at a table header. The hotkey's block is the one with its id line.
    let mut starts: Vec<usize> = lines.iter().enumerate().filter(|(_, l)| l.trim_start().starts_with('[')).map(|(i, _)| i).collect();
    starts.push(lines.len());
    let mut target = None;
    for (i, line) in lines.iter().enumerate() {
        if !id_line(line, id) {
            continue;
        }
        if binding.is_match(line) {
            // An inline table: the id and the binding are on one line. Only one binding may be there.
            if binding.find_iter(line).count() != 1 || line.matches("id").count() > 1 {
                return Err(tr::omni_multiline().into());
            }
            target = Some(i);
            break;
        }
        let from = starts.iter().rev().find(|&&s| s <= i).copied().unwrap_or(0);
        let to = starts.iter().find(|&&s| s > i).copied().unwrap_or(lines.len());
        let found: Vec<usize> = (from..to).filter(|&j| binding.is_match(lines[j])).collect();
        if let [j] = found.as_slice() {
            target = Some(*j);
            break;
        }
    }
    let i = target.ok_or_else(|| tr::omni_missing_hotkey(&old, &id))?;
    let mut out = String::new();
    for (j, line) in lines.iter().enumerate() {
        if j == i {
            out.push_str(&binding.replacen(line, 1, regex::NoExpand(&format!("binding = \"{new}\""))));
        } else {
            out.push_str(line);
        }
    }
    Ok(out)
}

/// Proof for an OmniWM edit: the new file equals the old file with only this hotkey's binding changed.
fn check_omniwm(before: &str, after: &str, id: &str, new: &str) -> Result<(), String> {
    let mut want: toml::Table = before.parse().map_err(|e| tr::omni_parse(&e))?;
    let got: toml::Table = after.parse().map_err(|e| tr::omni_changed_parse(&e))?;
    let list = want.get_mut("hotkeys").and_then(|h| h.as_array_mut()).ok_or(tr::omni_no_hotkeys())?;
    let mut n = 0;
    for h in list.iter_mut() {
        if h.get("id").and_then(|x| x.as_str()) == Some(id)
            && let Some(t) = h.as_table_mut() {
                t.insert("binding".into(), toml::Value::String(new.to_string()));
                n += 1;
        }
    }
    if n != 1 || want != got {
        return Err(tr::omni_other_changes().into());
    }
    Ok(())
}

/// The left side of an skhd line ("ctrl + alt - h"), without a mode prefix, and where it sits.
fn skhd_lhs(line: &str) -> Option<(usize, usize, usize)> {
    let t = line.trim_start();
    if t.is_empty() || t.starts_with('#') || t.starts_with(':') || t.starts_with('.') {
        return None;
    }
    let delimiter = line.find([':', ';'])?;
    let start = line[..delimiter].rfind('<').map(|p| p + 1).unwrap_or(0);
    let seg = &line[start..delimiter];
    let lead = seg.len() - seg.trim_start().len();
    let trimmed = seg.trim_end();
    let binding = trimmed.strip_suffix("->").unwrap_or(trimmed).trim_end();
    let s = start + lead;
    let e = start + binding.len();
    (e > s).then_some((s, e, delimiter))
}

fn skhd_trigger(lhs: &str) -> Option<Trigger> {
    let compact: String = lhs.chars().filter(|c| !c.is_whitespace()).collect();
    parse_dash(&compact)
}

/// Change the keys of the one skhd line with these keys and this command.
fn edit_skhd(text: &str, old: &Trigger, sides: ModifierConstraints, command: &str, new_lhs: &str) -> Result<String, String> {
    if text.lines().any(|line| line.trim_end().ends_with('\\')) {
        return Err(tr::skhd_continuations().into());
    }
    let new_trigger = skhd_trigger(new_lhs).ok_or(tr::skhd_parse())?;
    let new_sides = crate::sources::skhd_sides(new_lhs);
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut hits = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let Some((s, e, delimiter)) = skhd_lhs(line) else { continue };
        let trigger = skhd_trigger(&line[s..e]);
        let line_sides = crate::sources::skhd_sides(&line[s..e]);
        if trigger.as_ref() == Some(&new_trigger) && &new_trigger != old
            && [CMD, CTRL, OPT, SHIFT].iter().all(|&bit| (0..=3).any(|state|
                line_sides.accepts_side(new_trigger.mods(), bit, state) && new_sides.accepts_side(new_trigger.mods(), bit, state)))
        {
            return Err(tr::skhd_duplicate().into());
        }
        if trigger.as_ref() == Some(old) && line_sides == sides
            && line.as_bytes()[delimiter] == b':'
            && line[e..delimiter].trim().is_empty()
            && line[delimiter + 1..].trim() == command.trim()
        {
            hits.push((i, s, e));
        }
    }
    let [(i, s, e)] = hits.as_slice() else {
        return Err(tr::skhd_lines(&hits.len()));
    };
    let mut out = String::new();
    for (j, line) in lines.iter().enumerate() {
        if j == *i {
            out.push_str(&line[..*s]);
            out.push_str(new_lhs);
            out.push_str(&line[*e..]);
        } else {
            out.push_str(line);
        }
    }
    Ok(out)
}

// ------------------------------------------------------------------ plans

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Change {
    File { path: String, before: String, after: String },
    MenuKeys { domain: String, title: String, before: Option<BTreeMap<String, String>>, after: BTreeMap<String, String> },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Plan {
    pub plan_id: String,
    pub shortcut_id: String,
    pub app: String,
    pub action: String,
    pub old_keys: String,
    pub new_keys: String,
    pub new_typed: String,
    pub writer: String,
    pub change: Change,
    /// Canonical English for saved history and agents. Localize only in the UI.
    pub after_apply: String,
    pub created: u64,
}

impl Plan {
    // Older UI builds could save localized hints. Rebuild those from structured fields
    // before an agent reads a plan or undo returns it, leaving unknown writers intact.
    fn restore_english_hint(&mut self) {
        self.after_apply = match &self.change {
            Change::MenuKeys { domain, title, .. } => reload_app(&self.app, domain, title),
            Change::File { .. } => match self.writer.as_str() {
                AEROSPACE_WRITER => RELOAD_AEROSPACE,
                OMNIWM_WRITER => RELOAD_OMNI,
                SKHD_WRITER => RELOAD_SKHD,
                _ => return,
            }.to_owned(),
        };
    }

    /// The changed lines, as "- old" and "+ new".
    pub fn diff(&self) -> String {
        match &self.change {
            Change::File { path, before, after } => {
                let mut out = format!("--- {path}\n+++ {path}\n");
                for (n, (a, b)) in before.lines().zip(after.lines()).enumerate() {
                    if a != b {
                        out.push_str(&format!("@@ line {} @@\n- {a}\n+ {b}\n", n + 1));
                    }
                }
                out
            }
            Change::MenuKeys { domain, title, before, after } => {
                let old = before.as_ref().and_then(|d| d.get(title)).map(|s| format!("\"{title}\" = \"{}\"", s.escape_unicode())).unwrap_or_else(|| tr::no_app_shortcut(title));
                format!("defaults {domain} NSUserKeyEquivalents\n- {old}\n+ \"{title}\" = \"{}\"\n", after.get(title).map(|s| s.escape_unicode().to_string()).unwrap_or_default())
            }
        }
    }
}

fn fnv(text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// A short stable id for a text.
pub fn short_id(prefix: &str, text: &str) -> String {
    format!("{prefix}{:010x}", fnv(text) & 0xff_ffff_ffff)
}

pub(crate) const RELOAD_AEROSPACE: &str = "Run `aerospace reload-config` so AeroSpace uses the new keys.";
pub(crate) const RELOAD_OMNI: &str = "OmniWM reads its settings file again when it changes. If the old keys still work, quit and open OmniWM.";
pub(crate) const RELOAD_SKHD: &str = "Run `skhd --reload` (or restart skhd) so it uses the new keys.";

fn reload_app(app: &str, domain: &str, title: &str) -> String {
    let app = if domain == "NSGlobalDomain" { "each app" } else { app };
    format!(r#"Quit and open {app} again. macOS applies App Shortcuts when an app starts. The menu title must match exactly; if two menus have an item named "{title}", both get the new keys."#)
}

/// Make a plan. Nothing is written.
pub fn propose(s: &Shortcut, shortcut_id: &str, new: &Trigger, menus: &MenuAccess<'_>) -> Result<Plan, String> {
    if !s.enabled || s.estimated {
        return Err(tr::verify_binding().into());
    }
    if &s.trigger == new {
        return Err(tr::unchanged_keys().into());
    }
    let w = writer_for(s, menus)?;
    let (change, after_apply) = match &w {
        Writer::Aerospace { path, mode, key } => {
            let before = read_text(path)?;
            let by_position = aerospace_by_position(&before);
            let parsed: toml::Table = before.parse().map_err(|e| tr::aerospace_parse(&e))?;
            if !by_position {
                return Err(tr::aerospace_layout().into());
            }
            if parsed.get("key-mapping").and_then(|v| v.get("key-notation-to-key-code" )).is_some() {
                return Err(tr::aerospace_custom_mapping().into());
            }
            let action = parsed.get("mode").and_then(|v| v.get(mode)).and_then(|v| v.get("binding")).and_then(|v| v.get(key));
            let action = action.and_then(|v| match v {
                toml::Value::String(s) => Some(s.clone()),
                toml::Value::Array(a) => Some(a.iter().filter_map(toml::Value::as_str).collect::<Vec<_>>().join("; ")),
                _ => None,
            });
            if action.as_deref() != Some(s.action.as_str()) || read_aerospace(key, by_position).as_ref() != Some(&s.trigger) {
                return Err(tr::aerospace_changed().into());
            }
            let new_key = aerospace_binding(new, by_position)?;
            if read_aerospace(&new_key, by_position).as_ref() != Some(new) {
                return Err(tr::aerospace_roundtrip(&new_key));
            }
            if let Some(dup) = aerospace_keys(&before, mode).into_iter().find(|k| k != key && read_aerospace(k, by_position).as_ref() == Some(new)) {
                return Err(tr::aerospace_equivalent(&dup, &mode));
            }
            let after = edit_aerospace(&before, mode, key, &new_key)?;
            check_aerospace(&before, &after, mode, key, &new_key)?;
            (Change::File { path: path.display().to_string(), before, after }, RELOAD_AEROSPACE.to_owned())
        }
        Writer::Omniwm { path, id } => {
            let before = read_text(path)?;
            let old = s.detail.split_once(" = \"").map(|(_, v)| v.trim_end_matches('"')).ok_or(tr::omni_old_binding())?;
            let new_b = omniwm_binding(new)?;
            let parsed: toml::Table = before.parse().map_err(|e| tr::omni_parse(&e))?;
            if parsed.get("hotkeys").and_then(toml::Value::as_array).is_some_and(|rows| rows.iter().any(|h| {
                h.get("id").and_then(toml::Value::as_str) != Some(id.as_str()) && h.get("binding").and_then(toml::Value::as_str).and_then(parse_plus).as_ref() == Some(new)
            })) {
                return Err(tr::omni_duplicate().into());
            }
            if parse_plus(&new_b).as_ref() != Some(new) {
                return Err(tr::omni_roundtrip(&new_b));
            }
            let after = edit_omniwm(&before, id, old, &new_b)?;
            check_omniwm(&before, &after, id, &new_b)?;
            (Change::File { path: path.display().to_string(), before, after }, RELOAD_OMNI.to_owned())
        }
        Writer::Skhd { path } => {
            let before = read_text(path)?;
            let lhs = skhd_binding(new, s.modifiers)?;
            if skhd_trigger(&lhs).as_ref() != Some(new) {
                return Err(tr::skhd_roundtrip(&lhs));
            }
            let after = edit_skhd(&before, &s.trigger, s.modifiers, &s.action, &lhs)?;
            (Change::File { path: path.display().to_string(), before, after }, RELOAD_SKHD.to_owned())
        }
        Writer::MenuKeys { domain, title } => {
            let equiv = menu_equivalent(new)?;
            let before = read_menu_keys(domain)?;
            let after = changed_menu_keys(before.as_ref(), title, equiv)?;
            (
                Change::MenuKeys { domain: domain.clone(), title: title.clone(), before, after },
                reload_app(&s.app, domain, title),
            )
        }
    };
    let id_text = format!("{shortcut_id}|{}|{:?}", trigger_text(new), change);
    Ok(Plan {
        plan_id: short_id("p", &id_text),
        shortcut_id: shortcut_id.to_string(),
        app: s.app.clone(),
        action: s.action.clone(),
        old_keys: trigger_text(&s.trigger),
        new_keys: trigger_text(new),
        new_typed: typed_text(new),
        writer: w.label().to_string(),
        change,
        after_apply,
        created: crate::sources::now_secs(),
    })
}

fn read_text(p: &Path) -> Result<String, String> {
    std::fs::read_to_string(p).map_err(|e| tr::file_unreadable(&p.display(), &e))
}

/// The binding keys of one AeroSpace mode, as written.
fn aerospace_keys(text: &str, mode: &str) -> Vec<String> {
    text.parse::<toml::Table>()
        .ok()
        .and_then(|v| Some(v.get("mode")?.get(mode)?.get("binding")?.as_table()?.keys().cloned().collect()))
        .unwrap_or_default()
}

fn aerospace_by_position(text: &str) -> bool {
    text.parse::<toml::Table>()
        .ok()
        .and_then(|v| v.get("key-mapping").and_then(|k| k.get("preset")).and_then(|p| p.as_str()).map(|p| p == "qwerty"))
        .unwrap_or(true)
}

// ------------------------------------------------------------------ App Shortcuts through `defaults`

fn changed_menu_keys(before: Option<&BTreeMap<String, String>>, title: &str, equiv: String) -> Result<BTreeMap<String, String>, String> {
    if title.contains('\u{1b}') || before.is_some_and(|d| d.keys().any(|k| k.contains('\u{1b}'))) {
        return Err(tr::stored_menu_path().into());
    }
    let mut after = before.cloned().unwrap_or_default();
    after.insert(title.to_string(), equiv);
    Ok(after)
}

/// Run `/usr/bin/defaults` with the given arguments.
fn defaults(args: &[&str]) -> Result<std::process::Output, String> {
    Command::new("/usr/bin/defaults").args(args).output().map_err(|e| tr::defaults_missing(&e))
}

/// The App Shortcuts of one domain now. None when the domain has none.
fn read_menu_keys(domain: &str) -> Result<Option<BTreeMap<String, String>>, String> {
    let out = defaults(&["export", domain, "-"])?;
    if !out.status.success() {
        let message = String::from_utf8_lossy(&out.stderr);
        if message.contains("does not exist") || message.contains("not found") {
            return Ok(None);
        }
        return Err(tr::domain_unreadable(&message.trim(), &domain));
    }
    let v = plist::Value::from_reader(std::io::Cursor::new(out.stdout)).map_err(|e| tr::domain_unreadable(&e, &domain))?;
    let root = v.as_dictionary().ok_or(tr::invalid_root())?;
    let Some(value) = root.get("NSUserKeyEquivalents") else { return Ok(None) };
    let d = value.as_dictionary().ok_or(tr::invalid_shortcuts())?;
    d.iter().map(|(k, v)| v.as_string().map(|s| (k.clone(), s.to_string())).ok_or_else(|| tr::nontext_shortcuts().to_string())).collect::<Result<BTreeMap<_, _>, _>>().map(Some)
}

/// Old-style plist text for a dictionary of strings, for `defaults write`.
fn plist_dict(d: &BTreeMap<String, String>) -> String {
    let q = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    let body: Vec<String> = d.iter().map(|(k, v)| format!("{} = {};", q(k), q(v))).collect();
    format!("{{ {} }}", body.join(" "))
}

fn write_menu_keys(domain: &str, d: Option<&BTreeMap<String, String>>) -> Result<(), String> {
    let out = match d {
        Some(d) if !d.is_empty() => defaults(&["write", domain, "NSUserKeyEquivalents", &plist_dict(d)])?,
        _ => {
            let o = defaults(&["delete", domain, "NSUserKeyEquivalents"])?;
            // Deleting a key that is not there is not an error here.
            if !o.status.success() && read_menu_keys(domain)?.is_none() {
                return Ok(());
            }
            o
        }
    };
    if !out.status.success() {
        return Err(tr::defaults_failed(&String::from_utf8_lossy(&out.stderr).trim(), &domain));
    }
    let now = read_menu_keys(domain)?;
    let want = d.filter(|d| !d.is_empty()).cloned();
    if now != want {
        return Err(tr::domain_unchanged(&domain));
    }
    Ok(())
}

// ------------------------------------------------------------------ applying and undoing

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Applied {
    pub plan: Plan,
    pub applied_at: u64,
    /// A copy of the file before the change (file changes only).
    pub backup: Option<String>,
    #[serde(default)]
    pub pending: bool,
}

struct Storage {
    dir: PathBuf,
}

impl Storage {
    fn current() -> Self {
        Self { dir: crate::sources::data_dir().join("agent") }
    }

    fn lock(&self) -> Result<std::fs::File, String> {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.dir)
            .map_err(|e| tr::agent_folder_failed(&e))?;
        let lock = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false)
            .mode(0o600).open(self.dir.join("agent.lock")).map_err(|e| e.to_string())?;
        lock.try_lock().map_err(|e| tr::agent_busy(&e))?;
        Ok(lock)
    }

    fn load<T: for<'de> Deserialize<'de>>(&self, name: &str) -> Result<Vec<T>, String> {
        let path = self.dir.join(name);
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| tr::history_read_failed(&path.display(), &e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(tr::file_unreadable(&path.display(), &e)),
        }
    }

    fn store<T: Serialize>(&self, name: &str, list: &[T]) -> Result<(), String> {
        let text = serde_json::to_string_pretty(list).map_err(|e| e.to_string())?;
        write_file(&self.dir.join(name), &text)
    }

    fn plans(&self) -> Result<Vec<Plan>, String> {
        let mut plans = self.load::<Plan>("plans.json")?;
        for plan in &mut plans {
            plan.restore_english_hint();
        }
        Ok(plans)
    }

    fn history(&self) -> Result<Vec<Applied>, String> {
        let mut log = self.load::<Applied>("applied.json")?;
        for entry in &mut log {
            entry.plan.restore_english_hint();
        }
        Ok(log)
    }

    fn save_plan(&self, plan: &Plan) -> Result<(), String> {
        let _lock = self.lock()?;
        let mut list = self.plans()?;
        list.retain(|p| p.plan_id != plan.plan_id);
        list.push(plan.clone());
        let n = list.len();
        if n > 30 { list.drain(..n - 30); }
        self.store("plans.json", &list)
    }

    fn apply(&self, plan: &Plan) -> Result<Applied, String> {
        let _lock = self.lock()?;
        let mut log = self.history()?;
        if log.last().is_some_and(|a| a.pending) {
            return Err(tr::recovery_required().into());
        }
        let backup = match &plan.change {
            Change::File { path, before, .. } => {
                if plan.writer == OMNIWM_WRITER {
                    check_omniwm_toml(Path::new(path))?;
                }
                if read_text(Path::new(path))? != *before {
                    return Err(tr::proposal_stale(&path));
                }
                let dir = self.dir.join("backups");
                std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir).map_err(|e| e.to_string())?;
                let p = dir.join(format!("{}-{}.txt", unique_stamp(), plan.plan_id));
                write_file(&p, before)?;
                Some(p.display().to_string())
            }
            Change::MenuKeys { domain, before, .. } => {
                if read_menu_keys(domain)? != *before {
                    return Err(tr::domain_stale(&domain));
                }
                None
            }
        };
        // Persist recovery data before modifying the target. A crash can leave either version.
        let mut done = Applied { plan: plan.clone(), applied_at: crate::sources::now_secs(), backup, pending: true };
        log.push(done.clone());
        self.store("applied.json", &log)?;
        let written = (|| -> Result<(), String> {
            match &plan.change {
                Change::File { path, before, after } => {
                    if read_text(Path::new(path))? != *before {
                        return Err(tr::changed_during_apply().into());
                    }
                    write_file(Path::new(path), after)?;
                    if read_text(Path::new(path))? != *after {
                        return Err(tr::unexpected_change().into());
                    }
                }
                Change::MenuKeys { domain, after, .. } => write_menu_keys(domain, Some(after))?,
            }
            Ok(())
        })();
        if let Err(e) = written {
            // Nothing reached the target: the recovery record has no use, and it would block later writes.
            if unchanged(&plan.change) {
                log.pop();
                return match self.store("applied.json", &log) {
                    Ok(()) => Err(tr::nothing_written(&e)),
                    Err(s) => Err(tr::cleanup_failed(&e, &s)),
                };
            }
            return Err(tr::undo_to_recover(&e));
        }
        done.pending = false;
        *log.last_mut().expect("recovery record") = done.clone();
        self.store("applied.json", &log).map_err(|e| tr::history_failed(&e))?;
        Ok(done)
    }

    /// Puts the last change back. The flag is false when Keyclash restored nothing: an apply that
    /// did not finish (a pending record) and left no change of its own, which is only cleared.
    fn undo_last(&self) -> Result<(Applied, bool), String> {
        self.undo_locked(None)
    }

    /// Undo the newest applied change only if it still matches `(plan_id, applied_at)` under the
    /// storage lock, preventing the UI from accidentally reverting a newer external remap.
    fn undo_expected(&self, plan_id: &str, applied_at: u64) -> Result<(Applied, bool), String> {
        self.undo_locked(Some((plan_id, applied_at)))
    }

    fn undo_locked(&self, expected: Option<(&str, u64)>) -> Result<(Applied, bool), String> {
        let _lock = self.lock()?;
        let mut log = self.history()?;
        if let Some((want_id, want_at)) = expected {
            let matches = log.last().is_some_and(|last| last.plan.plan_id == want_id && last.applied_at == want_at);
            if !matches {
                return Err(tr::undo_stale().into());
            }
        }
        let last = log.pop().ok_or(tr::nothing_to_undo())?;
        if last.pending && !written_after(&last.plan.change)? {
            // The write never landed, or the person edited the target since. Keyclash has nothing of its own to restore.
            self.store("applied.json", &log)?;
            return Ok((last, false));
        }
        match &last.plan.change {
            Change::File { path, before, after } => {
                if last.plan.writer == OMNIWM_WRITER {
                    check_omniwm_toml(Path::new(path))?;
                }
                let now = read_text(Path::new(path))?;
                if now == *after {
                    write_file(Path::new(path), before)?;
                } else if now != *before {
                    return Err(tr::file_undo_changed(&path, &last.backup.as_deref().unwrap_or(tr::no_backup())));
                }
            }
            Change::MenuKeys { domain, before, after, .. } => {
                let now = read_menu_keys(domain)?;
                if now.as_ref() == Some(after) {
                    write_menu_keys(domain, before.as_ref())?;
                } else if now != *before {
                    return Err(tr::domain_undo_changed(&domain));
                }
            }
        }
        self.store("applied.json", &log)?;
        Ok((last, true))
    }
}

/// True when the target still holds the text from before the change.
fn unchanged(change: &Change) -> bool {
    match change {
        Change::File { path, before, .. } => read_text(Path::new(path)).is_ok_and(|now| now == *before),
        Change::MenuKeys { domain, before, .. } => read_menu_keys(domain).is_ok_and(|now| now == *before),
    }
}

/// True when the target holds the planned result.
fn written_after(change: &Change) -> Result<bool, String> {
    Ok(match change {
        Change::File { path, after, .. } => read_text(Path::new(path))? == *after,
        Change::MenuKeys { domain, after, .. } => read_menu_keys(domain)?.as_ref() == Some(after),
    })
}

pub fn save_plan(plan: &Plan) -> Result<(), String> { Storage::current().save_plan(plan) }

pub fn find_plan(plan_id: &str) -> Result<Option<Plan>, String> {
    Ok(Storage::current().plans()?.into_iter().find(|p| p.plan_id == plan_id))
}

pub fn applied_log() -> Result<Vec<Applied>, String> { Storage::current().history() }

fn unique_stamp() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()
}

/// Replace the symlink target atomically. New snapshots are private; configs keep their permissions.
fn write_file(path: &Path, text: &str) -> Result<(), String> {
    let target = if path.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink()) {
        std::fs::canonicalize(path).map_err(|e| tr::file_write_failed(&path.display(), &e))?
    } else {
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    };
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let tmp = target.with_file_name(format!(".{name}.keyclash-{}-{}", std::process::id(), unique_stamp()));
    let result = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        if let Ok(meta) = std::fs::metadata(&target) { file.set_permissions(meta.permissions())?; }
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&tmp, &target)?;
        if let Some(parent) = target.parent() { std::fs::File::open(parent)?.sync_all()?; }
        Ok(())
    })();
    if result.is_err() { let _ = std::fs::remove_file(&tmp); }
    result.map_err(|e| tr::file_write_failed(&target.display(), &e))
}

pub fn apply(plan: &Plan) -> Result<Applied, String> { Storage::current().apply(plan) }

pub fn undo_last() -> Result<(Applied, bool), String> { Storage::current().undo_last() }

pub fn undo_expected(plan_id: &str, applied_at: u64) -> Result<(Applied, bool), String> {
    Storage::current().undo_expected(plan_id, applied_at)
}

#[cfg(test)]
pub(crate) fn applied_log_in(dir: &Path) -> Result<Vec<Applied>, String> {
    Storage { dir: dir.to_path_buf() }.history()
}

#[cfg(test)]
pub(crate) fn apply_in(dir: &Path, plan: &Plan) -> Result<Applied, String> {
    Storage { dir: dir.to_path_buf() }.apply(plan)
}

#[cfg(test)]
pub(crate) fn undo_expected_in(dir: &Path, plan_id: &str, applied_at: u64) -> Result<(Applied, bool), String> {
    Storage { dir: dir.to_path_buf() }.undo_expected(plan_id, applied_at)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AERO: &str = "# my config\nstart-at-login = true\n\n[mode.main.binding]\nalt-h = 'focus left'   # left\nalt-shift-h = 'move left'\nctrl-alt-cmd-f = 'fullscreen'\n\n[mode.service.binding]\nalt-h = 'join-with left'\n";

    #[test]
    fn aerospace_edit_changes_one_key_and_keeps_comments() {
        let after = edit_aerospace(AERO, "main", "alt-h", "cmd-alt-j").unwrap();
        assert!(after.contains("cmd-alt-j = 'focus left'   # left\n"));
        assert!(after.contains("[mode.service.binding]\nalt-h = 'join-with left'"));
        assert_eq!(after.lines().count(), AERO.lines().count());
        check_aerospace(AERO, &after, "main", "alt-h", "cmd-alt-j").unwrap();
    }

    #[test]
    fn aerospace_refuses_a_key_that_is_already_bound() {
        assert!(edit_aerospace(AERO, "main", "alt-h", "alt-shift-h").unwrap_err().contains("already has"));
        assert!(edit_aerospace(AERO, "main", "alt-x", "alt-y").is_err());
    }

    #[test]
    fn aerospace_check_catches_extra_changes() {
        let bad = AERO.replace("'fullscreen'", "'layout floating'").replace("alt-h = 'focus left'", "cmd-alt-j = 'focus left'");
        assert!(check_aerospace(AERO, &bad, "main", "alt-h", "cmd-alt-j").is_err());
    }

    #[test]
    fn spells_keys_for_each_tool() {
        let t = Trigger::combo(CTRL | OPT | CMD, "Left");
        assert_eq!(aerospace_binding(&t, false).unwrap(), "cmd-alt-ctrl-left");
        assert_eq!(omniwm_binding(&t).unwrap(), "Control+Option+Command+Left Arrow");
        assert_eq!(skhd_binding(&t, Default::default()).unwrap(), "cmd + alt + ctrl - left");
        assert_eq!(parse_plus("Control+Option+Command+Left Arrow"), Some(t.clone()));
        assert_eq!(skhd_trigger("cmd + alt + ctrl - left"), Some(t));
        let k = Trigger::combo(CMD | SHIFT, "K");
        assert_eq!(menu_equivalent(&k).unwrap(), "$@k");
        assert_eq!(parse_user_key_equivalent("$@k"), Some(k));
        assert_eq!(aerospace_binding(&Trigger::combo(OPT, ";"), false).unwrap(), "alt-semicolon");
        assert_eq!(parse_dash("alt-semicolon"), Some(Trigger::combo(OPT, ";")));
        assert!(skhd_binding(&Trigger::combo(OPT, ";"), Default::default()).is_err());
        assert!(menu_equivalent(&Trigger::combo(SHIFT, "K")).is_err());
        assert!(aerospace_binding(&Trigger::ModTap { mods: OPT, taps: 2 }, false).is_err());
        assert!(aerospace_binding(&Trigger::combo(CMD, "F99"), false).is_err());
        assert!(skhd_binding(&Trigger::combo(CMD, "Forward Delete"), Default::default()).is_err());
        assert_eq!(parse_dash("alt--"), Some(Trigger::combo(OPT, "-")));
    }

    #[test]
    fn menu_equivalent_reads_back_for_arrows_and_function_keys() {
        for t in [Trigger::combo(CMD | OPT, "Left"), Trigger::combo(CTRL, "F5"), Trigger::combo(CMD, "Page Down")] {
            let e = menu_equivalent(&t).unwrap();
            assert_eq!(parse_user_key_equivalent(&e), Some(t));
        }
    }

    #[test]
    fn omniwm_edit_touches_only_that_hotkey() {
        let text = "[[hotkeys]]\nid = \"focusLeft\"\nbinding = \"Option+H\"\n\n[[hotkeys]]\nid = \"focusRight\"\nbinding = \"Option+H\"\n";
        let after = edit_omniwm(text, "focusRight", "Option+H", "Option+L").unwrap();
        assert_eq!(after, text.replacen("binding = \"Option+H\"\n\n[[hotkeys]]\nid = \"focusRight\"\nbinding = \"Option+H\"", "binding = \"Option+H\"\n\n[[hotkeys]]\nid = \"focusRight\"\nbinding = \"Option+L\"", 1));
        check_omniwm(text, &after, "focusRight", "Option+L").unwrap();
        assert!(check_omniwm(text, &after, "focusLeft", "Option+L").is_err());

        let inline = "hotkeys = [ { id = \"a\", binding = \"Option+H\" }, { id = \"b\", binding = \"Option+H\" } ]\n";
        assert!(edit_omniwm(inline, "a", "Option+H", "Option+J").is_err());
    }

    #[test]
    fn skhd_remap_preserves_sides_and_can_coexist_with_the_opposite_side() {
        let text = "lcmd - j : go\nrcmd - j : go\nrcmd - k : other\n";
        let old = Trigger::combo(CMD, "J");
        let left = crate::sources::skhd_sides("lcmd - j");
        let new_lhs = skhd_binding(&Trigger::combo(CMD, "K"), left).unwrap();
        assert_eq!(new_lhs, "lcmd - k");
        assert_eq!(edit_skhd(text, &old, left, "go", &new_lhs).unwrap(),
            "lcmd - k : go\nrcmd - j : go\nrcmd - k : other\n");
        assert!(edit_skhd(text, &old, left, "go", "cmd - k").is_err());
    }

    #[test]
    fn saved_toml_proposal_cannot_apply_after_switching_to_luau() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("settings.toml");
        let original = "[[hotkeys]]\nid = \"focusLeft\"\nbinding = \"Option+H\"\n";
        std::fs::write(&path, original).unwrap();
        let row = Shortcut::new("OmniWM", "Focus Left", Trigger::combo(OPT, "H"), Scope::Global, Origin::ConfigFile)
            .bundle(Some(OMNIWM)).detail(format!("{} · focusLeft = \"Option+H\"", path.display()));
        let plan = propose(&row, "fixture", &Trigger::combo(OPT, "J"), &MenuAccess::new(&[])).unwrap();
        let store = Storage { dir: temp.path().join("history") };
        store.apply(&plan).unwrap();
        assert!(read_text(&path).unwrap().contains("Option+J"));
        store.undo_last().unwrap();
        std::fs::write(path.with_file_name("settings.luau"), "").unwrap();
        assert!(store.apply(&plan).unwrap_err().contains("settings.luau"));
        assert_eq!(read_text(&path).unwrap(), original);
    }

    #[test]
    fn skhd_edit_keeps_mode_and_command() {
        let text = "# skhd\nalt - h : yabai -m window --focus west\nresize < alt - h : yabai -m window --resize left:-20:0\n";
        let old = Trigger::combo(OPT, "H");
        let after = edit_skhd(text, &old, Default::default(), "yabai -m window --focus west", "cmd + alt - j").unwrap();
        assert_eq!(after, "# skhd\ncmd + alt - j : yabai -m window --focus west\nresize < alt - h : yabai -m window --resize left:-20:0\n");
        let after = edit_skhd(text, &old, Default::default(), "yabai -m window --resize left:-20:0", "ctrl - h").unwrap();
        assert!(after.contains("resize < ctrl - h : yabai"));
        assert!(edit_skhd(text, &old, Default::default(), "nothing", "ctrl - h").is_err());
    }

    #[test]
    fn writers_by_source() {
        let containers = tempfile::tempdir().unwrap();
        let menus = MenuAccess { containers: containers.path().into(), ..MenuAccess::new(&[]) };
        let s = Shortcut::new("AeroSpace", "focus left", Trigger::combo(OPT, "H"), Scope::Global, Origin::ConfigFile)
            .bundle(Some(AEROSPACE))
            .detail("/Users/me/.aerospace.toml · [mode.main.binding] alt-h");
        assert_eq!(writer_for(&s, &menus).unwrap(), Writer::Aerospace { path: "/Users/me/.aerospace.toml".into(), mode: "main".into(), key: "alt-h".into() });
        let s = Shortcut::new("OmniWM", "Focus Left", Trigger::combo(OPT, "H"), Scope::Global, Origin::ConfigFile)
            .bundle(Some(OMNIWM))
            .detail("/Users/me/.config/omniwm/settings.toml · focusLeft = \"Option+H\"");
        assert_eq!(writer_for(&s, &menus).unwrap(), Writer::Omniwm { path: "/Users/me/.config/omniwm/settings.toml".into(), id: "focusLeft".into() });
        let s = Shortcut::new("Mail", "Archive", Trigger::combo(CMD | CTRL, "A"), Scope::App, Origin::MenuFile).bundle(Some("com.apple.mail"));
        assert_eq!(writer_for(&s, &menus).unwrap(), Writer::MenuKeys { domain: "com.apple.mail".into(), title: "Archive".into() });
        std::fs::create_dir(containers.path().join("com.apple.mail")).unwrap();
        assert!(writer_for(&s, &menus).unwrap_err().contains("sandboxed"));
        let s = Shortcut::new("macOS", "Mission Control", Trigger::combo(CTRL, "Up"), Scope::Global, Origin::SystemSettings).bundle(Some(crate::sources::MACOS));
        assert!(writer_for(&s, &menus).unwrap_err().contains("System Settings"));
    }

    #[test]
    fn signed_sandbox_needs_manual_steps_before_its_container_exists() {
        let dir = tempfile::tempdir().unwrap();
        let binary = dir.path().join("Editor");
        std::fs::write(&binary, std::fs::read("/usr/bin/true").unwrap()).unwrap();
        let entitlements = dir.path().join("entitlements.plist");
        let flags = plist::Dictionary::from_iter([("com.apple.security.app-sandbox", true)]);
        plist::Value::Dictionary(flags).to_file_xml(&entitlements).unwrap();
        let signed = Command::new("/usr/bin/codesign").args(["--force", "--sign", "-", "--entitlements"])
            .arg(entitlements).arg(&binary).output().unwrap();
        assert!(signed.status.success(), "{}", String::from_utf8_lossy(&signed.stderr));

        let domain = "org.example.fixture.editor";
        let apps = [AppInfo { bundle: Some(domain.into()), path: binary.display().to_string(), ..Default::default() }];
        let menus = MenuAccess { containers: dir.path().join("Containers"), ..MenuAccess::new(&apps) };
        let menu = Shortcut::new("Editor", "Open", Trigger::combo(CMD, "O"), Scope::App, Origin::MenuFile).bundle(Some(domain));
        assert!(writer_for(&menu, &menus).unwrap_err().contains("sandboxed"));
    }

    #[test]
    fn menu_writer_accepts_existing_chords_that_app_shortcuts_cannot_write() {
        let containers = tempfile::tempdir().unwrap();
        let menus = MenuAccess { containers: containers.path().into(), ..MenuAccess::new(&[]) };
        let domain = "org.example.fixture";
        let shortcut = |trigger| Shortcut::new("Editor", "Run", trigger, Scope::App, Origin::MenuFile).bundle(Some(domain));
        let writer = Writer::MenuKeys { domain: domain.into(), title: "Run".into() };
        for (mods, key) in [(CMD, "Return"), (CMD, "Delete"), (CTRL, "Tab"), (CMD, "Escape"), (CMD, "Space"), (FN, "F")] {
            let trigger = Trigger::combo(mods, key);
            assert!(menu_equivalent(&trigger).is_err());
            assert_eq!(writer_for(&shortcut(trigger), &menus), Ok(writer.clone()), "{mods} {key}");
        }
        for trigger in [Trigger::combo(0, "U"), Trigger::combo(SHIFT, "U"), Trigger::ModTap { mods: CMD, taps: 2 }] {
            assert!(writer_for(&shortcut(trigger), &menus).unwrap_err().contains("needs"));
        }
        let s = shortcut(Trigger::combo(CMD, "Return"));
        assert!(propose(&s, "menu-fixture", &Trigger::combo(CMD, "Space"), &menus).unwrap_err().contains("Space"));
        std::fs::create_dir(containers.path().join(domain)).unwrap();
        assert!(writer_for(&s, &menus).unwrap_err().contains("sandboxed"));
    }

    #[test]
    fn plist_text_escapes_quotes() {
        let d: BTreeMap<String, String> = [("Say \"hi\"".to_string(), "@k".to_string())].into_iter().collect();
        assert_eq!(plist_dict(&d), r#"{ "Say \"hi\"" = "@k"; }"#);
    }

    #[test]
    fn a_leaf_title_cannot_bypass_an_existing_menu_path() {
        let before = BTreeMap::from([("\u{1b}File\u{1b}Open".into(), "@o".into())]);
        assert!(changed_menu_keys(Some(&before), "Open", "@j".into()).unwrap_err().contains("stored menu path"));
        assert!(changed_menu_keys(None, "File\u{1b}Open", "@j".into()).is_err());
        let before = BTreeMap::from([("Save".into(), "@s".into())]);
        let after = changed_menu_keys(Some(&before), "Open", "@j".into()).unwrap();
        assert_eq!(after["Save"], "@s");
        assert_eq!(after["Open"], "@j");
    }

    #[test]
    fn apply_and_undo_a_file_change() {
        let dir = std::env::temp_dir().join(format!("keyclash-remap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let storage = Storage { dir: dir.join("data") };
        let cfg = dir.join("aerospace.toml");
        std::fs::write(&cfg, AERO).unwrap();
        let s = Shortcut::new("AeroSpace", "focus left", Trigger::combo(OPT, "H"), Scope::Global, Origin::ConfigFile)
            .bundle(Some(AEROSPACE))
            .detail(format!("{} · [mode.main.binding] alt-h", cfg.display()));
        let plan = propose(&s, "k1", &Trigger::combo(OPT | CMD, "J"), &MenuAccess::new(&[])).unwrap();
        assert!(plan.diff().contains("- alt-h = 'focus left'"));
        assert!(plan.diff().contains("+ cmd-alt-j = 'focus left'"));
        storage.save_plan(&plan).unwrap();
        assert_eq!(storage.load::<Plan>("plans.json").unwrap()[0].plan_id, plan.plan_id);
        let done = storage.apply(&plan).unwrap();
        assert!(std::fs::read_to_string(&cfg).unwrap().contains("cmd-alt-j = 'focus left'"));
        assert_eq!(std::fs::read_to_string(done.backup.unwrap()).unwrap(), AERO);
        // A second apply of the same plan is stale: the file changed.
        assert!(storage.apply(&plan).unwrap_err().contains("changed after"));
        storage.undo_last().unwrap();
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), AERO);
        assert!(storage.undo_last().is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn fixture() -> (tempfile::TempDir, Storage, PathBuf, Plan) {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("aerospace.toml");
        std::fs::write(&cfg, AERO).unwrap();
        let s = Shortcut::new("AeroSpace", "focus left", Trigger::combo(OPT, "H"), Scope::Global, Origin::ConfigFile)
            .bundle(Some(AEROSPACE)).detail(format!("{} · [mode.main.binding] alt-h", cfg.display()));
        let plan = propose(&s, "k1", &Trigger::combo(OPT | CMD, "J"), &MenuAccess::new(&[])).unwrap();
        let storage = Storage { dir: dir.path().join("data") };
        (dir, storage, cfg, plan)
    }

    #[test]
    fn japanese_ui_keeps_reload_hints_english_through_apply_and_undo() {
        use crate::i18n::{Lang, after_apply_hint, with_test_lang};

        let _ja = with_test_lang(Lang::Ja);
        let (_dir, storage, _cfg, plan) = fixture();
        let english = "Run `aerospace reload-config` so AeroSpace uses the new keys.";
        let japanese = "`aerospace reload-config`を実行して反映してください。";
        assert_eq!(plan.after_apply, english);
        let applied = apply_in(&storage.dir, &plan).unwrap();
        // Inspect the actual file before the history loader can normalize its contents.
        let log = storage.load::<Applied>("applied.json").unwrap();
        let (undone, restored) = storage.undo_last().unwrap();
        assert!(restored);
        for p in [&plan, &applied.plan, &log[0].plan, &undone.plan] {
            assert_eq!(p.after_apply, english);
            assert_eq!(after_apply_hint(p), japanese);
        }
    }

    #[test]
    fn localized_hints_from_older_builds_do_not_reach_agents() {
        let (_dir, storage, _cfg, mut plan) = fixture();
        plan.after_apply = "`aerospace reload-config`を実行して反映してください。".into();
        storage.save_plan(&plan).unwrap();
        let loaded = storage.plans().unwrap().pop().unwrap();
        assert_eq!(loaded.after_apply, RELOAD_AEROSPACE);
        let mut applied = storage.apply(&loaded).unwrap();
        applied.plan.after_apply = plan.after_apply;
        storage.store("applied.json", &[applied]).unwrap();
        let (undone, restored) = storage.undo_last().unwrap();
        assert!(restored);
        assert_eq!(undone.plan.after_apply, RELOAD_AEROSPACE);
    }

    #[test]
    fn menu_reload_hints_preserve_names_and_localize_global_scope() {
        use crate::i18n::{Lang, after_apply_hint, with_test_lang};

        let (_dir, _, _cfg, mut plan) = fixture();
        let title = r#"Save "A" again."#;
        plan.app = "Example Editor".to_owned();
        for (domain, english, japanese) in [
            ("com.example.editor", "Example Editor", "Example Editor"),
            ("NSGlobalDomain", "each app", "各アプリ"),
        ] {
            let _ja = with_test_lang(Lang::Ja);
            plan.change = Change::MenuKeys {
                domain: domain.into(), title: title.into(), before: None, after: BTreeMap::new(),
            };
            plan.after_apply = reload_app(&plan.app, domain, title);
            assert_eq!(after_apply_hint(&plan), tr::reload_app(japanese, title));
            let _en = with_test_lang(Lang::En);
            assert_eq!(plan.after_apply, tr::reload_app(english, title));
        }
    }

    #[test]
    fn stale_apply_and_undo_preserve_external_edits() {
        let (_dir, storage, cfg, plan) = fixture();
        std::fs::write(&cfg, format!("{AERO}# external edit\n")).unwrap();
        assert!(storage.apply(&plan).unwrap_err().contains("changed after"));
        assert!(!storage.dir.join("applied.json").exists());
        std::fs::write(&cfg, AERO).unwrap();
        storage.apply(&plan).unwrap();
        let external = format!("{}# another edit\n", read_text(&cfg).unwrap());
        std::fs::write(&cfg, &external).unwrap();
        assert!(storage.undo_last().unwrap_err().contains("did not undo"));
        assert_eq!(read_text(&cfg).unwrap(), external);
        assert_eq!(storage.load::<Applied>("applied.json").unwrap().len(), 1);
    }

    #[test]
    fn recovery_record_handles_crashes_before_or_after_target_write() {
        let (_dir, storage, cfg, plan) = fixture();
        let lock = storage.lock().unwrap();
        let pending = Applied { plan: plan.clone(), applied_at: 0, backup: None, pending: true };
        storage.store("applied.json", std::slice::from_ref(&pending)).unwrap();
        drop(lock);
        assert!(storage.apply(&plan).unwrap_err().contains("needs recovery"));
        // The crash came before the write: undo clears the record and restores nothing.
        assert!(!storage.undo_last().unwrap().1);
        assert_eq!(read_text(&cfg).unwrap(), AERO);
        assert!(storage.load::<Applied>("applied.json").unwrap().is_empty());
        let lock = storage.lock().unwrap();
        storage.store("applied.json", &[pending]).unwrap();
        if let Change::File { after, .. } = &plan.change { write_file(&cfg, after).unwrap(); }
        drop(lock);
        assert!(storage.undo_last().unwrap().1);
        assert_eq!(read_text(&cfg).unwrap(), AERO);
        // A pending record whose target the person edited by hand is cleared, not a dead end.
        let lock = storage.lock().unwrap();
        storage.store("applied.json", &[Applied { plan: plan.clone(), applied_at: 0, backup: None, pending: true }]).unwrap();
        drop(lock);
        std::fs::write(&cfg, format!("{AERO}# hand edit\n")).unwrap();
        assert!(!storage.undo_last().unwrap().1);
        assert_eq!(read_text(&cfg).unwrap(), format!("{AERO}# hand edit\n"));
        std::fs::write(&cfg, AERO).unwrap();
        storage.apply(&plan).unwrap();
    }

    #[test]
    fn locked_or_corrupt_history_prevents_writes() {
        let (_dir, storage, cfg, plan) = fixture();
        let lock = storage.lock().unwrap();
        assert!(storage.apply(&plan).unwrap_err().contains("holds the lock"));
        drop(lock);
        std::fs::write(storage.dir.join("applied.json"), "broken").unwrap();
        assert!(storage.apply(&plan).unwrap_err().contains("Preserve this file"));
        assert_eq!(read_text(&cfg).unwrap(), AERO);
    }

    #[test]
    fn symlinks_and_permissions_survive_apply_and_undo() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let (_dir, storage, cfg, mut plan) = fixture();
        let link = cfg.with_extension("link");
        symlink(&cfg, &link).unwrap();
        std::fs::set_permissions(&cfg, std::fs::Permissions::from_mode(0o640)).unwrap();
        if let Change::File { path, .. } = &mut plan.change { *path = link.display().to_string(); }
        let done = storage.apply(&plan).unwrap();
        assert!(link.is_symlink());
        assert_eq!(std::fs::metadata(&cfg).unwrap().permissions().mode() & 0o777, 0o640);
        assert_eq!(std::fs::metadata(done.backup.unwrap()).unwrap().permissions().mode() & 0o777, 0o600);
        storage.undo_last().unwrap();
        assert!(link.is_symlink());
        assert_eq!(read_text(&cfg).unwrap(), AERO);
    }

    #[test]
    fn write_file_refuses_dangling_symlink() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.toml");
        let link = dir.path().join("dangling.toml");
        symlink(&missing, &link).unwrap();
        assert!(write_file(&link, "new text").is_err());
        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
        assert!(!missing.exists());
    }

    #[test]
    fn omniwm_undo_refuses_after_settings_luau_exists() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("settings.toml");
        let orig = "[[hotkeys]]\nid = \"focusLeft\"\nbinding = \"Option+H\"\n";
        std::fs::write(&cfg, orig).unwrap();
        let s = Shortcut::new("OmniWM", "focusLeft", Trigger::combo(OPT, "H"), Scope::Global, Origin::ConfigFile)
            .bundle(Some(OMNIWM))
            .detail(format!("{} · focusLeft = \"Option+H\"", cfg.display()));
        let plan = propose(&s, "k1", &Trigger::combo(OPT, "J"), &MenuAccess::new(&[])).unwrap();
        let storage = Storage { dir: dir.path().join("data") };
        storage.apply(&plan).unwrap();
        assert!(std::fs::read_to_string(&cfg).unwrap().contains("Option+J"));

        // Migrating to settings.luau after apply must block undo from mutating settings.toml.
        std::fs::write(dir.path().join("settings.luau"), "-- luau config\n").unwrap();
        assert!(storage.undo_last().is_err());
        assert!(std::fs::read_to_string(&cfg).unwrap().contains("Option+J"));
    }

    #[test]
    fn skhd_refuses_duplicate_keys_and_multiline_commands() {
        let old = Trigger::combo(OPT, "H");
        assert!(edit_skhd("alt - h : left\nalt - j : down\n", &old, Default::default(), "left", "alt - j").unwrap_err().contains("already uses"));
        assert!(edit_skhd("alt - h : left\nalt - j ; resize\n", &old, Default::default(), "left", "alt - j").unwrap_err().contains("already uses"));
        assert!(edit_skhd("alt - h : left\nalt - j -> : down\n", &old, Default::default(), "left", "alt - j").unwrap_err().contains("already uses"));
        assert!(edit_skhd("alt - h : left \\\n next\n", &old, Default::default(), "left", "alt - j").unwrap_err().contains("continuations"));
    }

    #[test]
    fn undo_expected_rejects_a_reapplied_plan_with_a_newer_timestamp() {
        let (_dir, storage, cfg, plan) = fixture();
        let first = storage.apply(&plan).unwrap();
        let first_at = first.applied_at;
        storage.undo_last().unwrap();

        let mut second = storage.apply(&plan).unwrap();
        assert_eq!(second.plan.plan_id, first.plan.plan_id);
        second.applied_at = first_at.saturating_add(10);
        let lock = storage.lock().unwrap();
        storage.store("applied.json", std::slice::from_ref(&second)).unwrap();
        drop(lock);

        let after_second = read_text(&cfg).unwrap();
        assert!(after_second.contains("cmd-alt-j = 'focus left'"));

        // A stale UI undo targeting the earlier apply of the same deterministic plan_id must fail.
        assert!(storage.undo_expected(&first.plan.plan_id, first_at).is_err());
        assert_eq!(read_text(&cfg).unwrap(), after_second);
        assert_eq!(storage.history().unwrap().len(), 1);

        // Matching both plan_id and the current applied_at succeeds and restores the config.
        let (undone, restored) = storage.undo_expected(&second.plan.plan_id, second.applied_at).unwrap();
        assert!(restored);
        assert_eq!(undone.applied_at, second.applied_at);
        assert_eq!(read_text(&cfg).unwrap(), AERO);
    }

    #[test]
    fn security_framework_sandbox_entitlement_handles_missing_unsigned_and_entitled_paths() {
        assert!(!sandbox_entitlement(""));
        assert!(!sandbox_entitlement("/nonexistent/KeyclashMissingApp.app"));
        assert!(!sandbox_entitlement("/usr/bin/true"));

        let dir = tempfile::tempdir().unwrap();
        let make_signed = |name: &str, sandbox: Option<bool>| -> String {
            let bin = dir.path().join(name);
            std::fs::write(&bin, std::fs::read("/usr/bin/true").unwrap()).unwrap();
            let mut cmd = Command::new("/usr/bin/codesign");
            cmd.args(["--force", "--sign", "-"]);
            if let Some(flag) = sandbox {
                let ent = dir.path().join(format!("{name}.plist"));
                let flags = plist::Dictionary::from_iter([("com.apple.security.app-sandbox", flag)]);
                plist::Value::Dictionary(flags).to_file_xml(&ent).unwrap();
                cmd.arg("--entitlements").arg(&ent);
            }
            let out = cmd.arg(&bin).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            bin.display().to_string()
        };

        assert!(!sandbox_entitlement(&make_signed("no_entitlements", None)));
        assert!(!sandbox_entitlement(&make_signed("sandbox_false", Some(false))));
        assert!(sandbox_entitlement(&make_signed("sandbox_true", Some(true))));
    }
}
