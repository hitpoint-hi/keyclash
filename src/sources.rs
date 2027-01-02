//! Every place a shortcut can be found on this Mac.

use crate::keys::*;
use crate::model::*;
use crate::{ax, electron, nib};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| "/".into()))
}

/// The folder for this app's own files: settings, stars, counts, remembered menus, log.
pub fn data_dir() -> PathBuf {
    data_dir_override().unwrap_or_else(|| home().join("Library/Application Support/Keyclash"))
}

/// Write a data file through a temporary file and a rename, so a stop in the middle keeps the old file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;

    let target = if path.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink()) {
        std::fs::canonicalize(path)?
    } else {
        path.to_path_buf()
    };
    let parent = target
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)?;
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let mut temp = tempfile::Builder::new()
        .prefix(&format!(".{name}.tmp-"))
        .tempfile_in(parent)?;
    if let Ok(meta) = std::fs::metadata(&target) {
        temp.as_file().set_permissions(meta.permissions())?;
    }
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(&target).map_err(|e| e.error)?;
    Ok(())
}

/// Read a JSON data file. None when the file is absent.
/// A file that exists but does not parse is renamed to `<name>.bad-<seconds>` and also gives None,
/// so the next save cannot write over data that a newer version or a repair could still read.
pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            crate::hotkey::log(&format!("Could not read {}: {e}", path.display()));
            return None;
        }
    };
    match serde_json::from_slice(&bytes) {
        Ok(v) => Some(v),
        Err(e) => {
            let mut name = path.file_name().unwrap_or_default().to_os_string();
            name.push(format!(".bad-{}", now_secs()));
            let aside = path.with_file_name(name);
            let outcome = match std::fs::rename(path, &aside) {
                Ok(()) => format!("kept as {}", aside.display()),
                Err(err) => format!("could not move aside ({err})"),
            };
            crate::hotkey::log(&format!("{} does not parse ({e}), {outcome}", path.display()));
            None
        }
    }
}

fn data_dir_override() -> Option<PathBuf> {
    std::env::var_os("KEYCLASH_DATA_DIR").filter(|p| !p.is_empty()).map(PathBuf::from)
}

/// Earlier versions kept the files in "Shortcut Atlas". Move each file that the new folder
/// does not have, then remove the old folder when it is empty. Runs in the installed app only.
pub fn move_old_data() {
    // An isolated QA profile must never move files from the person's normal profile.
    if data_dir_override().is_some() { return; }
    let old = home().join("Library/Application Support/Shortcut Atlas");
    let Ok(rd) = std::fs::read_dir(&old) else { return };
    let new = data_dir();
    if std::fs::create_dir_all(&new).is_err() {
        return;
    }
    for e in rd.flatten() {
        let to = new.join(e.file_name());
        if !to.exists() {
            let _ = std::fs::rename(e.path(), to);
        }
    }
    // Fails when a file stayed: then the old folder stays too.
    let _ = std::fs::remove_dir(&old);
}

fn read_plist(p: &Path) -> Option<plist::Value> {
    plist::Value::from_file(p).ok()
}

fn int_of(v: &plist::Value) -> Option<i64> {
    match v {
        plist::Value::Integer(i) => i.as_signed(),
        plist::Value::Boolean(b) => Some(*b as i64),
        plist::Value::Real(r) => Some(*r as i64),
        plist::Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

// ---------------------------------------------------------------- installed apps

pub fn installed_apps() -> Vec<AppInfo> {
    let core = Path::new("/System/Library/CoreServices");
    let prefs = home().join("Library/Preferences");
    // Some app shortcuts belong to a CoreServices agent. Include those owners without
    // importing the template menu nibs of every background process on the system.
    let agents = std::fs::read_dir(core).into_iter().flatten().flatten().map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "app") && has_menu_preferences(p, &prefs));
    installed_apps_at([
        PathBuf::from("/Applications"),
        PathBuf::from("/Applications/Utilities"),
        PathBuf::from("/System/Applications"),
        PathBuf::from("/System/Applications/Utilities"),
        core.join("Finder.app"),
        core.join("Applications"),
        home().join("Applications"),
    ].into_iter().chain(agents), Path::new("/Volumes"))
}

fn has_menu_preferences(app: &Path, prefs: &Path) -> bool {
    let Some(info) = read_plist(&app.join("Contents/Info.plist")) else { return false };
    let Some(id) = info.as_dictionary().and_then(|d| d.get("CFBundleIdentifier")).and_then(plist::Value::as_string)
        else { return false };
    let path = prefs.join(format!("{id}.plist"));
    if !path.metadata().is_ok_and(|m| m.len() <= 1_500_000) { return false; }
    let Some(settings) = read_plist(&path) else { return false };
    settings.as_dictionary().and_then(|d| d.get("NSUserKeyEquivalents"))
        .and_then(plist::Value::as_dictionary).is_some_and(|items| !items.is_empty())
}

fn transient_bundle(path: &Path, volumes: &Path) -> bool {
    path.starts_with(volumes) || path.ancestors().any(|p| {
        p.ends_with("Library/Developer/Xcode/DerivedData")
            || p.file_name().is_some_and(|n| matches!(n.to_str(), Some(".Trash" | ".MobileBackups" | "Backups.backupdb")))
    })
}

fn installed_apps_at(roots: impl IntoIterator<Item = PathBuf>, volumes: &Path) -> Vec<AppInfo> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |p: PathBuf, out: &mut Vec<AppInfo>| {
        if p.file_name().is_none_or(|n| n.as_encoded_bytes().starts_with(b".")) {
            return;
        }
        let Ok(canon) = std::fs::canonicalize(&p) else { return };
        if transient_bundle(&canon, volumes) || !seen.insert(canon.clone()) {
            return;
        }
        let info = read_plist(&canon.join("Contents/Info.plist"));
        let d = info.as_ref().and_then(|v| v.as_dictionary());
        let s = |k: &str| d.and_then(|d| d.get(k)).and_then(|v| v.as_string()).map(String::from);
        let Some(bundle) = s("CFBundleIdentifier").filter(|id| !id.trim().is_empty()) else { return };
        let bin = canon.join("Contents/MacOS");
        let has_executable = match d.and_then(|info| info.get("CFBundleExecutable")) {
            Some(value) => value.as_string().is_some_and(|name| {
                Path::new(name).file_name() == Some(name.as_ref()) && bin.join(name).is_file()
            }),
            None => std::fs::read_dir(bin).is_ok_and(|entries| entries.flatten().any(|entry| {
                !entry.file_name().as_encoded_bytes().starts_with(b".") && entry.path().is_file()
            })),
        };
        if !has_executable {
            return;
        }
        let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let name = s("CFBundleDisplayName").or_else(|| s("CFBundleName")).filter(|n| !n.is_empty()).unwrap_or(stem);
        let bg = d.and_then(|d| d.get("LSUIElement").or_else(|| d.get("LSBackgroundOnly"))).and_then(int_of).unwrap_or(0) != 0;
        out.push(AppInfo {
            name,
            bundle: Some(bundle),
            path: canon.to_string_lossy().to_string(),
            running: false,
            background_only: bg,
            has_electron: canon.join("Contents/Resources/app.asar").exists(),
        });
    };
    for r in roots {
        if r.extension().is_some_and(|e| e == "app") {
            add(r, &mut out);
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&r) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|e| e == "app") {
                add(p, &mut out);
            } else if !e.file_name().as_encoded_bytes().starts_with(b".")
                && p.is_dir() && !p.to_string_lossy().ends_with("Utilities")
            {
                // One folder level down ("Adobe Acrobat DC/…app").
                if let Ok(inner) = std::fs::read_dir(&p) {
                    for ie in inner.flatten() {
                        if ie.path().extension().is_some_and(|e| e == "app") {
                            add(ie.path(), &mut out);
                        }
                    }
                }
            }
        }
    }
    use_file_names_for_twins(&mut out);
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

/// Two different apps can declare the same display name ("ChatGPT.app" and "ChatGPT Classic.app"
/// both say "ChatGPT"). Finder shows the file name, so use the file name for such apps.
fn use_file_names_for_twins(apps: &mut [AppInfo]) {
    let mut ids: HashMap<String, HashSet<String>> = HashMap::new();
    for a in apps.iter() {
        ids.entry(a.name.to_lowercase()).or_default().insert(a.bundle.clone().unwrap_or_else(|| a.path.clone()));
    }
    for a in apps.iter_mut() {
        if ids[&a.name.to_lowercase()].len() < 2 {
            continue;
        }
        let stem = Path::new(&a.path).file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        if !stem.is_empty() {
            a.name = stem;
        }
    }
}

pub fn app_name_for(apps: &[AppInfo], bundle: &str) -> String {
    apps.iter()
        .find(|a| a.bundle.as_deref().is_some_and(|b| b.eq_ignore_ascii_case(bundle)))
        .map(|a| a.name.clone())
        .unwrap_or_else(|| {
            // com.knollsoft.Rectangle -> Rectangle
            bundle.rsplit('.').next().unwrap_or(bundle).to_string()
        })
}

pub(crate) fn has_app(apps: &[AppInfo], bundle: &str) -> bool {
    apps.iter().any(|a| a.bundle.as_deref().is_some_and(|b| b.eq_ignore_ascii_case(bundle)))
}

// ---------------------------------------------------------------- macOS shortcuts

/// Owner id used for macOS's own shortcuts.
pub const MACOS: &str = "com.apple.macos";

/// "No key" marker in symbolichotkeys parameters (0xffff).
const NO_KEY: i64 = 65535;

const SPACES_PATHS: [&str; 2] = [
    "/System/Library/ExtensionKit/Extensions/KeyboardSettings.appex/Contents/Resources/DefaultSpacesShortcuts.xml",
    "/System/Library/PreferencePanes/Keyboard.prefPane/Contents/Resources/DefaultSpacesShortcuts.xml",
];

const TABLE_PATHS: [&str; 2] = [
    "/System/Library/ExtensionKit/Extensions/KeyboardSettings.appex/Contents/Resources/en.lproj/DefaultShortcutsTable.xml",
    "/System/Library/PreferencePanes/Keyboard.prefPane/Contents/Resources/en.lproj/DefaultShortcutsTable.xml",
];

fn fallback_system_name(id: i64) -> String {
    match id {
        28 => "Save picture of screen as a file".into(),
        29 => "Copy picture of screen to the clipboard".into(),
        30 => "Save picture of selected area as a file".into(),
        31 => "Copy picture of selected area to the clipboard".into(),
        32 => "Mission Control".into(),
        33 => "Application windows".into(),
        36 => "Show Desktop".into(),
        60 => "Select the previous input source".into(),
        61 => "Select next source in Input menu".into(),
        64 => "Show Spotlight search".into(),
        65 => "Show Finder search window".into(),
        79 => "Move left a space".into(),
        81 => "Move right a space".into(),
        118..=133 => format!("Switch to Desktop {}", id - 117),
        98 => "Show Help menu".into(),
        184 => "Screenshot and recording options".into(),
        _ => format!("macOS shortcut #{id}"),
    }
}

/// One row of macOS's own shortcut table.
struct SystemDef {
    name: String,
    group: String,
    key: i64,
    mods: i64,
    /// The character macOS types for the key (`charKey`), when the table gives one.
    char_key: Option<i64>,
    /// macOS turns it on until the person changes it.
    default_on: bool,
}

/// Read one entry of DefaultShortcutsTable.xml and the entries nested inside it
/// ("Windows › Halves", "Expose and Spaces › Spaces"). "enabled" passes down to nested entries.
fn collect_system_defs(e: &plist::Dictionary, group: &str, inherited_on: bool, out: &mut HashMap<i64, SystemDef>) {
    let text = |k: &str| e.get(k).and_then(|v| v.as_string()).unwrap_or("").replace("DO_NOT_LOCALIZE: ", "");
    let on = e.get("enabled").and_then(int_of).map(|v| v != 0).unwrap_or(inherited_on);
    let name = text("name");
    if let Some(id) = e.get("sybmolichotkey").and_then(int_of) {
        // Shortcuts for hardware or input methods this Mac may not have.
        let ident = text("identifier");
        let special = ident == "TrackpadHandwriting" || ident.starts_with("touchbar.");
        out.insert(id, SystemDef {
            name: name.clone(),
            group: group.to_string(),
            key: e.get("key").and_then(int_of).unwrap_or(NO_KEY),
            mods: e.get("modifier").and_then(int_of).unwrap_or(0),
            char_key: e.get("charKey").and_then(int_of),
            default_on: on && !special,
        });
    }
    let Some(children) = e.get("elements").and_then(|v| v.as_array()) else { return };
    let sub = if group.is_empty() { name } else if name.is_empty() { group.to_string() } else { format!("{group} › {name}") };
    for c in children {
        if let Some(cd) = c.as_dictionary() {
            collect_system_defs(cd, &sub, on, out);
        }
    }
}

/// Clearer names for a few entries of macOS's table.
fn system_name(id: i64, table_name: &str) -> String {
    match id {
        32 => "Mission Control".into(),
        36 => "Show Desktop".into(),
        190 => "Quick Note".into(),
        260 => "Game Overlay".into(),
        _ if table_name.is_empty() => fallback_system_name(id),
        _ => table_name.to_string(),
    }
}

pub fn system_shortcuts() -> (Vec<Shortcut>, SourceNote) {
    let mut defs: HashMap<i64, SystemDef> = HashMap::new();
    let mut table_found = false;
    for p in TABLE_PATHS {
        let Some(v) = read_plist(Path::new(p)) else { continue };
        table_found = true;
        for g in v.as_array().into_iter().flatten() {
            if let Some(gd) = g.as_dictionary() {
                collect_system_defs(gd, "", true, &mut defs);
            }
        }
        break;
    }
    // Spaces shortcuts: a flat list of the same elements.
    // "Switch to Desktop N" is off until the person turns it on (macOS default).
    for p in SPACES_PATHS {
        let Some(v) = read_plist(Path::new(p)) else { continue };
        for e in v.as_array().into_iter().flatten() {
            let Some(ed) = e.as_dictionary() else { continue };
            let mut one = HashMap::new();
            collect_system_defs(ed, "Mission Control", false, &mut one);
            for (id, d) in one {
                defs.entry(id).or_insert(d);
            }
        }
        break;
    }
    // Ids missing from both tables. Keys are macOS defaults (estimated).
    for (id, name, key, mods) in [(79, "Move left a space", 123, 262144), (81, "Move right a space", 124, 262144)] {
        defs.entry(id).or_insert(SystemDef { name: name.into(), group: "Mission Control".into(), key, mods, char_key: None, default_on: true });
    }
    let user = read_plist(&home().join("Library/Preferences/com.apple.symbolichotkeys.plist"));
    let user_map = user
        .as_ref()
        .and_then(|v| v.as_dictionary())
        .and_then(|d| d.get("AppleSymbolicHotKeys"))
        .and_then(|v| v.as_dictionary())
        .cloned()
        .unwrap_or_default();
    let out = system_shortcuts_from(&defs, &user_map);
    let on = out.len();
    let defaults = out.iter().filter(|s| s.estimated).count();
    let note = SourceNote {
        name: "macOS keyboard shortcuts".into(),
        count: on,
        status: if table_found {
            format!("{} set in your Keyboard Shortcuts settings, {defaults} macOS defaults you never changed (guess)", on - defaults)
        } else {
            "name table not found; ids only".into()
        },
        ok: true,
    };
    (out, note)
}

/// Which macOS shortcuts are on, from macOS's table and the person's settings.
///
/// A stored entry counts only when: "enabled" is true, "value" is a
/// dictionary with "type" == "standard" and exactly 3 "parameters", and neither the key code
/// (parameters[1]) nor the modifiers (parameters[2]) is 65535.
/// An entry that is on by default and absent from the settings still works
/// with its default keys, so it is listed (marked "guess").
fn system_shortcuts_from(defs: &HashMap<i64, SystemDef>, user_map: &plist::Dictionary) -> Vec<Shortcut> {
    let mut ids: Vec<i64> = user_map.keys().filter_map(|k| k.parse::<i64>().ok()).chain(defs.keys().copied()).collect();
    ids.sort();
    ids.dedup();
    let mut out = Vec::new();
    for id in ids {
        let def = defs.get(&id);
        let table_keys = |why: &'static str| def.filter(|d| d.key != NO_KEY).map(|d| (d.key, d.mods, d.char_key, Some(why)));
        let user_setting = user_map.get(&id.to_string()).and_then(|v| v.as_dictionary());
        let found = match user_setting {
            Some(u) => {
                let enabled = u.get("enabled").and_then(int_of).map(|e| e != 0).unwrap_or(false);
                if !enabled {
                    continue;
                }
                match u.get("value").and_then(|v| v.as_dictionary()) {
                    Some(value) => {
                        if value.get("type").and_then(|v| v.as_string()) != Some("standard") {
                            continue;
                        }
                        let params: Vec<i64> = value
                            .get("parameters")
                            .and_then(|v| v.as_array())
                            .map(|a| a.iter().filter_map(int_of).collect())
                            .unwrap_or_default();
                        if params.len() != 3 || params[1] == NO_KEY || params[2] == NO_KEY {
                            continue;
                        }
                        Some((params[1], params[2], Some(params[0]), None))
                    }
                    // "On" with no stored keys: macOS uses its default keys.
                    None => table_keys("turned on, macOS default keys"),
                }
            }
            // Never changed: on only when macOS turns it on by default.
            None if def.is_some_and(|d| d.default_on) => table_keys("macOS default, never changed"),
            None => None,
        };
        let Some((key, mods, char_key, from_table)) = found else { continue };
        let group = def.map(|d| d.group.clone()).unwrap_or_default();
        let Some(trigger) = system_trigger(key, mods, char_key, from_table.is_some()) else { continue };
        // Some stored entries repeat the active default. Turning on a normally
        // disabled shortcut still counts as an override when it uses default keys.
        let custom = user_setting.is_some() && !def.is_some_and(|d| {
            d.default_on && d.key != NO_KEY
                && system_trigger(d.key, d.mods, d.char_key, from_table.is_some()).as_ref() == Some(&trigger)
        });
        let name = system_name(id, def.map(|d| d.name.as_str()).unwrap_or(""));
        out.push(
            Shortcut::new("macOS", &name, trigger, Scope::Global, Origin::SystemSettings)
                .bundle(Some(MACOS))
                .detail(format!(
                    "Keyboard Shortcuts{} · id {id}{}",
                    if group.is_empty() { String::new() } else { format!(" › {group}") },
                    from_table.map(|w| format!(" · {w}")).unwrap_or_default()
                ))
                .estimated(from_table.is_some())
                .custom_binding(custom),
        );
    }
    out
}

fn system_trigger(key: i64, mods: i64, char_key: Option<i64>, from_table: bool) -> Option<Trigger> {
    // macOS matches these keys by the typed character, not the key position, when the
    // entry has one. On Colemak-DH, key code 46 types H (not M), and Dock hiding works
    // with the key that types D (tested on Bobby's Mac, 2026-11-13). Arrows, F-keys and
    // Space carry 65535 or a control character, so the key code decides for them.
    let key = char_key.and_then(menu_char).or_else(|| keycode_key(key))?;
    let mods = mods_from_nsevent(mods);
    // Stored values carry the fn flag on every arrow and F-key, so it is removed there.
    // In macOS's table the fn flag is the Globe key itself (fn ⌃ ← tiles a window).
    Some(if from_table { Trigger::combo(mods, key) } else { clean_trigger(mods, key) })
}

/// The key name of a character from macOS's shortcut settings ("m" gives "M"). None for 65535 or a control character.
fn menu_char(c: i64) -> Option<String> {
    let ch = char::from_u32(u32::try_from(c).ok()?)?;
    ch.is_ascii_graphic().then(|| ch.to_ascii_uppercase().to_string())
}

/// The fn / Globe key setting ("Press 🌐 key to …").
pub fn fn_key_usage() -> Vec<Shortcut> {
    let Some(v) = read_plist(&home().join("Library/Preferences/com.apple.HIToolbox.plist")) else { return vec![] };
    let usage = v.as_dictionary().and_then(|d| d.get("AppleFnUsageType")).and_then(int_of);
    let action = match usage {
        Some(1) => "Change input source",
        Some(2) => "Show Emoji & Symbols",
        Some(3) => "Start Dictation",
        _ => return vec![],
    };
    vec![Shortcut::new("macOS", action, Trigger::ModTap { mods: FN, taps: 1 }, Scope::Global, Origin::SystemSettings)
        .bundle(Some(MACOS))
        .custom_binding(true)
        .detail("Keyboard › Press fn/Globe key to")]
}

pub(crate) const SERVICES_DETAIL: &str = "pbs.plist › NSServicesStatus";

/// User-assigned shortcuts for Services and Quick Actions.
pub fn services_shortcuts(apps: &[AppInfo]) -> (Vec<Shortcut>, SourceNote) {
    let library = home().join("Library");
    services_shortcuts_at(
        apps,
        &library.join("Preferences/pbs.plist"),
        &[&library.join("Services"), Path::new("/Library/Services")],
    )
}

fn standalone_service_ids(dirs: &[&Path]) -> HashSet<String> {
    dirs.iter()
        .filter_map(|dir| std::fs::read_dir(dir).ok())
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("service")))
        .filter_map(|path| {
            let info = read_plist(&path.join("Contents/Info.plist"))?;
            Some(info.as_dictionary()?.get("CFBundleIdentifier")?.as_string()?.to_ascii_lowercase())
        })
        .collect()
}

fn services_shortcuts_at(apps: &[AppInfo], path: &Path, service_dirs: &[&Path]) -> (Vec<Shortcut>, SourceNote) {
    let (shortcuts, status, ok) = match plist::Value::from_file(path) {
        Ok(plist::Value::Dictionary(prefs)) => match prefs.get("NSServicesStatus") {
            Some(plist::Value::Dictionary(entries)) => {
                let standalone = standalone_service_ids(service_dirs);
                let shortcuts = entries
                    .iter()
                    .filter_map(|(name, value)| service_shortcut(apps, &standalone, name, value.as_dictionary()?))
                    .collect();
                (shortcuts, "Read from pbs.plist (NSServicesStatus)", true)
            }
            Some(_) => (Vec::new(), "NSServicesStatus in pbs.plist is not a dictionary", false),
            None => (Vec::new(), "No NSServicesStatus settings in pbs.plist", true),
        },
        Err(err) if err.as_io().is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) => {
            (Vec::new(), "No pbs.plist settings file", true)
        }
        _ => (Vec::new(), "Could not read pbs.plist", false),
    };
    let note = SourceNote { name: "macOS Services and Quick Actions".into(), count: shortcuts.len(), status: status.into(), ok };
    (shortcuts, note)
}

fn service_shortcut(
    apps: &[AppInfo],
    standalone: &HashSet<String>,
    name: &str,
    entry: &plist::Dictionary,
) -> Option<Shortcut> {
    let modes = entry.get("presentation_modes").and_then(plist::Value::as_dictionary);
    let services = modes.and_then(|m| m.get("ServicesMenu")).or_else(|| entry.get("enabled_services_menu"));
    let context = modes.and_then(|m| m.get("ContextMenu")).or_else(|| entry.get("enabled_context_menu"));
    let flag_is_on = |flag: &plist::Value| match flag {
        plist::Value::Boolean(on) => *on,
        plist::Value::Integer(value) => {
            value.as_signed().is_some_and(|n| n != 0) || value.as_unsigned().is_some_and(|n| n != 0)
        }
        _ => false,
    };
    // With one explicit off flag and no flag for the other menu, skip the shortcut.
    let enabled = (services.is_none() && context.is_none())
        || [services, context].into_iter().flatten().any(flag_is_on);
    if !enabled {
        return None;
    }

    let equiv = entry.get("key_equivalent")?.as_string()?;
    if equiv.trim_start_matches(['@', '$', '~', '^']).chars().count() > 1 {
        return None;
    }
    let trigger = parse_user_key_equivalent(equiv)?;

    // The stored key is "bundle - menu title - selector". A title can contain " - ".
    let (provider, rest) = name.split_once(" - ")?;
    let (action, selector) = rest.rsplit_once(" - ")?;
    let action = action.trim();
    if action.is_empty() || selector.trim().is_empty() {
        return None;
    }
    let provider = provider.trim();
    let bundle = (provider.contains('.') && provider.split('.').all(|part| {
        !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    })).then_some(provider);
    if bundle.is_some_and(|id| {
        let lower = id.to_ascii_lowercase();
        !lower.starts_with("com.apple.") && !has_app(apps, id) && !standalone.contains(&lower)
    }) {
        return None;
    }
    let app = bundle.map(|id| app_name_for(apps, id)).unwrap_or_else(|| "macOS Services".into());
    Some(Shortcut::new(&app, action, trigger, Scope::Global, Origin::SystemSettings)
        .bundle(bundle)
        .detail(SERVICES_DETAIL)
        // This value comes from user preferences. Service defaults live in the provider's NSServices declaration.
        .custom_binding(true))
}

// ---------------------------------------------------------------- app settings

/// "@$~^k" style key equivalents from NSUserKeyEquivalents and NSServicesStatus.
pub fn parse_user_key_equivalent(s: &str) -> Option<Trigger> {
    let mut mods = 0;
    let mut rest = s;
    while let Some(c) = rest.chars().next() {
        let m = match c {
            '@' => CMD,
            '$' => SHIFT,
            '~' => OPT,
            '^' => CTRL,
            _ => break,
        };
        if rest.len() == 1 {
            break;
        }
        mods |= m;
        rest = &rest[c.len_utf8()..];
    }
    let (key, shift) = key_from_char(rest)?;
    Some(clean_trigger(mods | if shift { SHIFT } else { 0 }, key))
}

fn pretty_key_name(k: &str) -> String {
    let k = k.trim_start_matches("KeyboardShortcuts_").replace(['_', '.'], " ");
    let mut out = String::new();
    let mut prev_lower = false;
    for c in k.chars() {
        if c.is_uppercase() && prev_lower {
            out.push(' ');
        }
        prev_lower = c.is_lowercase() || c.is_ascii_digit();
        out.push(c);
    }
    let mut c = out.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => out,
    }
}

/// The action name for a settings key: "hotkeyQuickCapture" gives "Quick Capture", "hotkey" gives "Main hotkey".
fn hotkey_name(path: &str) -> String {
    let name = pretty_key_name(path);
    match name.strip_prefix("Hotkey ").or_else(|| name.strip_prefix("Hot Key ")) {
        Some(rest) if !rest.is_empty() => rest.to_string(),
        _ if name.eq_ignore_ascii_case("hotkey") => "Main hotkey".to_string(),
        _ => name,
    }
}

/// Recognise a stored hotkey in any settings value.
fn hotkey_in_value(v: &plist::Value) -> Option<Trigger> {
    match v {
        plist::Value::Dictionary(d) => {
            let code = d.get("keyCode").or_else(|| d.get("keycode")).or_else(|| d.get("carbonKeyCode")).and_then(int_of)?;
            let flags = d
                .get("modifierFlags")
                .or_else(|| d.get("modifiers"))
                .or_else(|| d.get("carbonModifiers"))
                .and_then(int_of)
                .unwrap_or(0);
            let key = keycode_key(code)?;
            let key = key.as_str();
            let mods = if d.contains_key("carbonModifiers") || (flags > 0 && flags < 0x10000) {
                mods_from_carbon(flags)
            } else {
                mods_from_nsevent(flags)
            };
            if mods == 0 && !is_function_key(key) {
                return None;
            }
            Some(clean_trigger(mods, key.to_string()))
        }
        plist::Value::String(s) if s.contains("carbonKeyCode") || s.contains("keyCode") => {
            let j: serde_json::Value = serde_json::from_str(s).ok()?;
            json_carbon_hotkey(&j, 0)
        }
        plist::Value::Data(d) if d.len() < 4096 && d.starts_with(b"bplist") => {
            // MASShortcut / ShortcutRecorder archives keep keyCode + modifierFlags inside a keyed archive.
            let inner = plist::Value::from_reader(std::io::Cursor::new(d)).ok()?;
            let objs = inner.as_dictionary()?.get("$objects")?.as_array()?;
            for o in objs {
                if let Some(t) = hotkey_in_value(o) {
                    return Some(t);
                }
            }
            None
        }
        _ => None,
    }
}

fn json_carbon_hotkey(v: &serde_json::Value, depth: usize) -> Option<Trigger> {
    let object = v.as_object()?;
    if let Some(code) = object.get("carbonKeyCode").or_else(|| object.get("keyCode")).and_then(|v| v.as_i64()) {
        let flags = object.get("carbonModifiers").or_else(|| object.get("modifiers")).and_then(|v| v.as_i64()).unwrap_or(0);
        let key = keycode_key(code)?;
        let mods = if object.contains_key("carbonModifiers") || (flags > 0 && flags < 0x10000) {
            mods_from_carbon(flags)
        } else {
            mods_from_nsevent(flags)
        };
        if mods == 0 && !is_function_key(&key) {
            return None;
        }
        return Some(clean_trigger(mods, key));
    }
    if depth >= 6 { return None; }
    object.values().find_map(|child| json_carbon_hotkey(child, depth + 1))
}

/// Hotkeys stored as two values with one name: `hotkeyQuickCaptureKeyCode` = 5 and
/// `hotkeyQuickCaptureModifiers` = 768 (macshot). Returns (name, keys).
fn paired_hotkeys(d: &plist::Dictionary) -> Vec<(String, Trigger)> {
    let mut out = Vec::new();
    for (k, v) in d {
        let Some(name) = k.strip_suffix("KeyCode").or_else(|| k.strip_suffix("Keycode")).filter(|n| !n.is_empty()) else { continue };
        let Some(code) = int_of(v) else { continue };
        let Some(flags) = d.get(&format!("{name}Modifiers")).or_else(|| d.get(&format!("{name}ModifierFlags"))).and_then(int_of) else { continue };
        let Some(key) = keycode_key(code) else { continue };
        let mods = if flags > 0 && flags < 0x10000 { mods_from_carbon(flags) } else { mods_from_nsevent(flags) };
        // Key code 0 with no modifier keys is an empty slot, not the A key.
        if mods == 0 && !is_function_key(&key) {
            continue;
        }
        out.push((name.to_string(), clean_trigger(mods, key)));
    }
    out
}

fn walk_settings(v: &plist::Value, path: &str, depth: usize, out: &mut Vec<(String, Trigger)>) {
    if depth > 3 {
        return;
    }
    if let Some(t) = hotkey_in_value(v) {
        out.push((path.to_string(), t));
        return;
    }
    if let plist::Value::Dictionary(d) = v {
        for (name, t) in paired_hotkeys(d) {
            out.push((if path.is_empty() { name } else { format!("{path}.{name}") }, t));
        }
        for (k, val) in d {
            if k.starts_with("NS") && k != "NSUserKeyEquivalents" || k.starts_with("SU") || k.starts_with("com.apple") {
                continue;
            }
            let p = if path.is_empty() { k.clone() } else { format!("{path}.{k}") };
            walk_settings(val, &p, depth + 1, out);
        }
    }
}

/// MacShot 4.4's HotkeyManager.HotkeySlot maps stored chords to numbered disabled flags.
fn macshot_hotkey_slot(domain: &str, key: &str) -> Option<(u8, &'static str)> {
    if !matches!(domain, "com.sw33tlie.macshot.macshot" | "com.sw33tlie.macshot.offline") {
        return None;
    }
    Some(match key {
        "hotkey" => (1, "Capture Area"),
        "hotkeyFullScreen" => (2, "Capture Screen"),
        "hotkeyRecord" => (3, "Record Area"),
        "hotkeyRecordFullScreen" => (4, "Record Screen"),
        "hotkeyHistory" => (5, "History"),
        "hotkeyOCR" => (6, "Capture OCR & QR"),
        "hotkeyQuickCapture" => (7, "Quick Capture"),
        "hotkeyScrollCapture" => (8, "Scroll Capture"),
        "hotkeyOpenClipboard" => (9, "Open from Clipboard"),
        "hotkeyCaptureLastArea" => (10, "Capture Last Area"),
        "hotkeyPinClipboard" => (11, "Pin from Clipboard"),
        "hotkeyClearHistory" => (12, "Clear History"),
        "hotkeyRecordGIF" => (13, "Record GIF"),
        _ => return None,
    })
}

/// Shortcuts stored in one settings domain: menu overrides and hotkeys.
fn shortcuts_in_domain(apps: &[AppInfo], domain: &str, v: &plist::Value, file: &str) -> Vec<Shortcut> {
    let mut out = Vec::new();
    let Some(d) = v.as_dictionary() else { return out };
    let is_global = domain == ".GlobalPreferences";
    let app = if is_global { "Every app".to_string() } else { app_name_for(apps, domain) };
    if let Some(ue) = d.get("NSUserKeyEquivalents").and_then(|v| v.as_dictionary()) {
        for (title, val) in ue {
            let Some(s) = val.as_string() else { continue };
            let Some(t) = parse_user_key_equivalent(s) else { continue };
            out.push(
                Shortcut::new(&app, title.trim_start_matches('\u{1b}'), t, Scope::App, Origin::AppSettings)
                    .bundle(Some(if is_global { "*" } else { domain }))
                    .detail(format!("Custom menu shortcut (System Settings › Keyboard › App Shortcuts) · {file}")),
            );
        }
    }
    if domain.starts_with("com.apple.") || is_global {
        return out;
    }
    let mut found = Vec::new();
    walk_settings(v, "", 0, &mut found);
    // Unknown formats can have numbered disabled flags without a known mapping to their actions.
    let some_off = d.keys().any(|k| k.to_lowercase().contains("hotkeydisabled"));
    let rectangle_todo_enabled = d.get("todo").and_then(int_of) == Some(1)
        && d.get("todoApplication").and_then(plist::Value::as_string).is_some_and(|app| !app.trim().is_empty());
    for (path, t) in found {
        if domain == RECTANGLE && matches!(path.as_str(), "toggleTodo" | "reflowTodo") && !rectangle_todo_enabled {
            continue;
        }
        let slot = macshot_hotkey_slot(domain, &path);
        let disabled = slot.is_some_and(|(id, _)| d.get(&format!("hotkeyDisabled_{id}")).and_then(plist::Value::as_boolean) == Some(true));
        let estimated = some_off && slot.is_none();
        let action = slot.map(|(_, label)| label.to_string()).unwrap_or_else(|| hotkey_name(&path));
        // Keys that only work while the tool's own window is open cannot clash with other apps.
        let (scope, note) = if window_only_key(domain, &path) { (Scope::Mode, " · only while its window is open") } else { (Scope::Global, "") };
        let off_note = if disabled { " · turned off in MacShot" } else if estimated { " · the app has some hotkeys turned off, and Keyclash cannot tell which" } else { "" };
        out.push(
            Shortcut::new(&app, &action, t, scope, Origin::AppSettings)
                .bundle(Some(domain))
                .detail(format!("Settings key \"{path}\" · {file}{note}{off_note}"))
                .enabled(!disabled)
                .estimated(estimated),
        );
    }
    out
}

/// Maccy: only "popup" is a system-wide hotkey. Pin, delete and preview act on the open
/// clipboard list (Maccy's settings name them "in the open window"). Estimated from Maccy's settings.
fn window_only_key(domain: &str, key: &str) -> bool {
    domain == "org.p0deje.Maccy" && key.starts_with("KeyboardShortcuts_") && key != "KeyboardShortcuts_popup"
}

pub(super) fn settings_shortcuts_at(apps: &[AppInfo], dir: &Path) -> (Vec<Shortcut>, SourceNote) {
    let files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.flatten()
                .filter(|e| e.path().extension().is_some_and(|x| x == "plist"))
                .filter(|e| !matches!(e.file_name().to_str(), Some("com.apple.symbolichotkeys.plist" | "pbs.plist")))
                // Huge files are caches, not settings with hotkeys.
                .filter(|e| e.metadata().map(|m| m.len() <= 1_500_000).unwrap_or(false))
                .map(|e| e.path())
                .collect()
        })
        .unwrap_or_default();
    let per_file = par_map(&files, 6, |p| {
        let domain = p.file_stem().unwrap_or_default().to_string_lossy().to_string();
        if domain != ".GlobalPreferences" && !has_app(apps, &domain) {
            return None;
        }
        read_plist(p).map(|v| shortcuts_in_domain(apps, &domain, &v, &format!("~/Library/Preferences/{domain}.plist")))
    });
    let read = per_file.iter().filter(|x| x.is_some()).count();
    let out: Vec<Shortcut> = per_file.into_iter().flatten().flatten().collect();
    let n = out.len();
    (out, SourceNote { name: "App settings files".into(), count: n, status: format!("{read} settings files read"), ok: true })
}

/// Sandboxed apps keep settings in containers. macOS guards the data of other apps: the first
/// read of a container file makes macOS ask the person ("… would like to access data from other
/// apps"). `defaults export` does not ask. For an app without that permission it gives back an
/// empty list with no error, so the file is read first.
pub(super) fn container_settings_at(apps: &[AppInfo], already: &HashSet<String>, dir: &Path) -> (Vec<Shortcut>, SourceNote) {
    let mut domains: Vec<String> = apps.iter().filter_map(|a| a.bundle.clone()).collect();
    domains.sort();
    domains.dedup();
    let candidates: Vec<String> = domains
        .into_iter()
        .filter(|domain| {
            !domain.starts_with("com.apple.")
                && !already.contains(&domain.to_ascii_lowercase())
                && dir.join(domain).exists()
        })
        .collect();
    let per_domain = par_map(&candidates, 6, |domain| {
        let file = dir.join(domain).join(format!("Data/Library/Preferences/{domain}.plist"));
        let mut was_blocked = false;
        let mut blocked_app: Option<(bool, String)> = None;
        let direct = match std::fs::read(&file) {
            Ok(bytes) => plist::Value::from_reader(std::io::Cursor::new(bytes)).ok(),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                was_blocked = true;
                if let Some(a) = apps.iter().find(|a| a.bundle.as_deref() == Some(domain.as_str())) {
                    blocked_app = Some((!a.running, a.name.clone()));
                }
                None
            }
            // A missing file needs no defaults subprocess.
            Err(_) => return (false, None, false, Vec::new()),
        };
        let v = match direct {
            Some(v) => v,
            None => {
                let Ok(o) = Command::new("/usr/bin/defaults").args(["export", domain, "-"]).output() else {
                    return (was_blocked, blocked_app, false, Vec::new());
                };
                if !o.status.success() {
                    return (was_blocked, blocked_app, false, Vec::new());
                }
                let Ok(v) = plist::Value::from_reader(std::io::Cursor::new(o.stdout)) else {
                    return (was_blocked, blocked_app, false, Vec::new());
                };
                v
            }
        };
        (was_blocked, blocked_app, true, shortcuts_in_domain(apps, domain, &v, "app container settings"))
    });
    let mut out = Vec::new();
    let mut read = 0;
    let mut blocked = 0;
    // Installed apps among the blocked ones, to name them: (not open now, name).
    let mut blocked_apps: Vec<(bool, String)> = Vec::new();
    for (was_blocked, blocked_app, did_read, rows) in per_domain {
        if was_blocked {
            blocked += 1;
            if let Some(app) = blocked_app {
                blocked_apps.push(app);
            }
        }
        if did_read {
            read += 1;
            out.extend(rows);
        }
    }
    let n = out.len();
    let (status, ok) = if blocked > 0 {
        // Apps that are open now come first: their hotkeys are active.
        blocked_apps.sort_by_key(|(closed, name)| (*closed, name.to_lowercase()));
        let blocked_apps: Vec<String> = blocked_apps.into_iter().map(|(_, n)| n).collect();
        let names = if blocked_apps.is_empty() {
            String::new()
        } else {
            let more = if blocked_apps.len() > 4 { ", …" } else { "" };
            format!(" ({}{more})", blocked_apps.iter().take(4).cloned().collect::<Vec<_>>().join(", "))
        };
        (
            format!("macOS blocked the settings of {blocked} sandboxed apps{names}. Their hotkeys are not in the list. To read them, allow Keyclash in System Settings › Privacy & Security › Full Disk Access, then scan again."),
            false,
        )
    } else {
        (format!("{read} app containers read"), true)
    };
    (out, SourceNote { name: "Sandboxed app settings".into(), count: n, status, ok })
}

const RECTANGLE: &str = "com.knollsoft.Rectangle";

/// Rectangle keeps only changed shortcuts in its settings; the rest are its built-in defaults.
pub fn rectangle_defaults(apps: &[AppInfo]) -> Vec<Shortcut> {
    if !has_app(apps, RECTANGLE) {
        return vec![];
    }
    let prefs = read_plist(&home().join(format!("Library/Preferences/{RECTANGLE}.plist")))
        .and_then(plist::Value::into_dictionary).unwrap_or_default();
    rectangle_defaults_from(&app_name_for(apps, RECTANGLE), &prefs)
}

fn rectangle_defaults_from(name: &str, prefs: &plist::Dictionary) -> Vec<Shortcut> {
    let alt = prefs.get("alternateDefaultShortcuts").and_then(int_of).unwrap_or(1) != 0;
    let co = CTRL | OPT;
    let oc = OPT | CMD;
    let table: Vec<(&str, &str, u8, &str)> = if alt {
        vec![
            ("leftHalf", "Left Half", co, "Left"), ("rightHalf", "Right Half", co, "Right"),
            ("topHalf", "Top Half", co, "Up"), ("bottomHalf", "Bottom Half", co, "Down"),
            ("topLeft", "Top Left", co, "U"), ("topRight", "Top Right", co, "I"),
            ("bottomLeft", "Bottom Left", co, "J"), ("bottomRight", "Bottom Right", co, "K"),
            ("firstThird", "First Third", co, "D"), ("centerThird", "Center Third", co, "F"),
            ("lastThird", "Last Third", co, "G"), ("firstTwoThirds", "First Two Thirds", co, "E"),
            ("lastTwoThirds", "Last Two Thirds", co, "T"), ("maximize", "Maximize", co, "Return"),
            ("maximizeHeight", "Maximize Height", co | SHIFT, "Up"), ("larger", "Make Larger", co, "="),
            ("smaller", "Make Smaller", co, "-"), ("center", "Center", co, "C"),
            ("restore", "Restore", co, "Delete"), ("nextDisplay", "Next Display", co | CMD, "Right"),
            ("previousDisplay", "Previous Display", co | CMD, "Left"),
        ]
    } else {
        vec![
            ("leftHalf", "Left Half", oc, "Left"), ("rightHalf", "Right Half", oc, "Right"),
            ("topHalf", "Top Half", oc, "Up"), ("bottomHalf", "Bottom Half", oc, "Down"),
            ("maximize", "Maximize", oc, "F"), ("center", "Center", oc, "C"),
            ("nextDisplay", "Next Display", co | CMD, "Right"), ("previousDisplay", "Previous Display", co | CMD, "Left"),
            ("larger", "Make Larger", co | SHIFT, "Right"), ("smaller", "Make Smaller", co | SHIFT, "Left"),
            ("restore", "Restore", co, "Delete"),
        ]
    };
    table
        .into_iter()
        .filter(|(raw_key, ..)| !prefs.contains_key(*raw_key))
        .map(|(k, label, m, key)| {
            // Rectangle stores key codes, so its defaults stay on the physical keys.
            Shortcut::new(name, label, physical(Trigger::combo(m, key)), Scope::Global, Origin::BuiltInDefault)
                .bundle(Some(RECTANGLE))
                .detail(format!("Rectangle default for \"{k}\" (not stored in its settings)"))
                .estimated(true)
        })
        .collect()
}

// ---------------------------------------------------------------- config files

fn first_existing(paths: &[PathBuf]) -> Option<PathBuf> {
    paths.iter().find(|p| p.exists()).cloned()
}

/// A trigger that a tool names by the key's place on a US keyboard (AeroSpace, Karabiner, Rectangle),
/// as the key that sits there in `layout`. With Colemak DH, the place of US "E" types F.
fn at_us_position(t: Trigger, layout: Option<&crate::layout::Layout>) -> Trigger {
    match t {
        Trigger::Combo { mods, key } => Trigger::Combo { mods, key: crate::layout::key_on_us_position(&key, layout) },
        other => other,
    }
}

/// `at_us_position` for the keyboard layout in use.
fn physical(t: Trigger) -> Trigger {
    crate::layout::with_active(|layout| at_us_position(t, layout))
}

/// A key named by its place on a US keyboard ("slash" is the key right of the period), as the
/// key of `layout`. The US Shift table applies first, because the name is a US place, not a character.
fn by_us_position(mods: u8, key: String, layout: Option<&crate::layout::Layout>) -> Trigger {
    at_us_position(clean_trigger_us(mods, key), layout)
}

/// `parse_dash_binding` for keys named by US place (AeroSpace with the qwerty preset), in the layout in use.
pub(crate) fn parse_dash_position(s: &str) -> Option<Trigger> {
    let (mods, key) = dash_parts(s)?;
    Some(crate::layout::with_active(|layout| by_us_position(mods, key, layout)))
}

/// "cmd-ctrl-alt-shift-left" (AeroSpace) or "cmd + alt - h" (skhd) style, with keys named by character.
pub(crate) fn parse_dash_binding(s: &str) -> Option<Trigger> {
    let (mods, key) = dash_parts(s)?;
    Some(clean_trigger(mods, key))
}

/// The modifier keys and the key name of a dash binding, before any Shift rule.
fn dash_parts(s: &str) -> Option<(u8, String)> {
    let parts: Vec<&str> = s.split('-').collect();
    let (key_part, mod_parts) = if s.ends_with("--") {
        ("-", &parts[..parts.len().saturating_sub(2)])
    } else {
        (*parts.last()?, &parts[..parts.len() - 1])
    };
    let mut mods = 0;
    for m in mod_parts {
        for w in m.split('+') {
            if w.trim().is_empty() {
                continue;
            }
            mods |= modifier_word(w)?;
        }
    }
    let key = normalize_key(key_part.trim());
    if key.is_empty() {
        return None;
    }
    Some((mods, key))
}

const KARABINER: &str = "org.pqrs.Karabiner-Elements.Settings";
const WISPR_FLOW: &str = "com.electron.wispr-flow";

pub fn tool_config_shortcuts(apps: &[AppInfo], home: &Path, xdg: &Path) -> Vec<Shortcut> {
    let mut rows = Vec::new();
    let aerospace_apps = || apps.iter().filter(|a| a.bundle.as_ref().is_some_and(|id|
        id.eq_ignore_ascii_case(crate::remap::AEROSPACE) || id.eq_ignore_ascii_case("bobko.aerospace.debug")));
    if aerospace_apps().next().is_some() {
        let mut bindings = aerospace(home);
        if !bindings.is_empty() && aerospace_apps().any(|app| app.running) && aerospace_disabled(home) {
            for binding in &mut bindings { binding.enabled = false; }
        }
        rows.extend(bindings);
    }
    if has_app(apps, crate::remap::OMNIWM) || has_app(apps, "com.barut.OmniWM.dev") {
        rows.extend(omniwm(xdg));
    }
    if has_app(apps, KARABINER) || has_app(apps, "org.pqrs.Karabiner-Elements.Preferences") {
        rows.extend(karabiner(home));
    }
    if has_app(apps, WISPR_FLOW) {
        rows.extend(wispr_flow(home));
    }
    rows.extend(editor_keybindings(apps, home));
    rows
}

pub fn xdg_config(home: &Path) -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"))
}

pub fn skhd() -> Vec<Shortcut> {
    let h = home();
    let xdg = xdg_config(&h);
    skhd_at(&h, &xdg, tool_bin_dirs(&h))
}

fn tool_bin_dirs(home: &Path) -> impl Iterator<Item = PathBuf> {
    // Finder-launched apps may not inherit package-manager and user bin directories in PATH.
    let path = std::env::var_os("PATH").unwrap_or_default();
    let user_profile = std::env::var_os("USER")
        .filter(|user| !user.is_empty())
        .map(|user| Path::new("/etc/profiles/per-user").join(user).join("bin"));
    std::env::split_paths(&path).collect::<Vec<_>>().into_iter()
        .chain(["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin", "/run/current-system/sw/bin"].map(PathBuf::from))
        .chain([".nix-profile/bin", ".local/bin", "bin", ".cargo/bin"].map(|dir| home.join(dir)))
        .chain(user_profile)
        .filter(|dir| dir.is_absolute())
}

fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

fn skhd_installed(bins: impl Iterator<Item = PathBuf>) -> bool {
    bins.filter(|bin| bin.is_absolute()).any(|bin| executable(&bin.join("skhd")))
}

/// AeroSpace's enable command changes server state. A disabled server explicitly
/// rejects read-only commands; missing, old or slow CLIs provide no such evidence.
fn aerospace_disabled(home: &Path) -> bool {
    let cli = tool_bin_dirs(home).map(|dir| dir.join("aerospace")).find(|bin| executable(bin));
    cli.is_some_and(|cli| aerospace_disabled_at(&cli, std::time::Duration::from_millis(250)))
}

fn aerospace_disabled_at(cli: &Path, timeout: std::time::Duration) -> bool {
    use std::{os::unix::fs::FileExt, process::Stdio};
    let Ok(stderr) = tempfile::tempfile() else { return false };
    let Ok(writer) = stderr.try_clone() else { return false };
    let Ok(mut child) = Command::new(cli).args(["list-modes", "--current"])
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(writer).spawn() else { return false };
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut message = [0; 512];
                return status.code() == Some(2) && stderr.read_at(&mut message, 0)
                    .is_ok_and(|n| String::from_utf8_lossy(&message[..n]).contains("server is disabled"));
            }
            Ok(None) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

fn aerospace(h: &Path) -> Vec<Shortcut> {
    let Some(p) = first_existing(&[h.join(".aerospace.toml"), h.join(".config/aerospace/aerospace.toml")]) else { return vec![] };
    let Ok(text) = std::fs::read_to_string(&p) else { return vec![] };
    let Ok(v) = text.parse::<toml::Table>() else { return vec![] };
    let mut out = Vec::new();
    let Some(modes) = v.get("mode").and_then(|m| m.as_table()) else { return out };
    // With the default "qwerty" preset, a key name is a place on a US keyboard, in every macOS layout.
    let by_position = v.get("key-mapping").and_then(|k| k.get("preset")).and_then(|p| p.as_str()).is_none_or(|p| p == "qwerty");
    for (mode, mt) in modes {
        let Some(b) = mt.get("binding").and_then(|b| b.as_table()) else { continue };
        for (k, act) in b {
            let t = if by_position { parse_dash_position(k) } else { parse_dash_binding(k) };
            let Some(t) = t else { continue };
            let action = match act {
                toml::Value::String(s) => s.clone(),
                toml::Value::Array(a) => a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join("; "),
                _ => continue,
            };
            let scope = if mode == "main" { Scope::Global } else { Scope::Mode };
            out.push(
                Shortcut::new("AeroSpace", &action, t, scope, Origin::ConfigFile)
                    .bundle(Some(crate::remap::AEROSPACE))
                    .detail(format!("{} · [mode.{mode}.binding] {k}", p.display())),
            );
        }
    }
    out
}

/// "Control+Option+Command+Left Arrow" (OmniWM).
pub(crate) fn parse_plus_binding(s: &str) -> Option<Trigger> {
    let parts: Vec<&str> = s.split('+').collect();
    let mut mods = 0;
    for m in &parts[..parts.len() - 1] {
        mods |= modifier_word(m)?;
    }
    let key = normalize_key(parts.last()?);
    if key.is_empty() {
        return None;
    }
    Some(clean_trigger(mods, key))
}

fn omniwm(config: &Path) -> Vec<Shortcut> {
    let p = config.join("omniwm/settings.toml");
    if crate::remap::check_omniwm_toml(&p).is_err() { return vec![]; }
    let Ok(text) = std::fs::read_to_string(&p) else { return vec![] };
    let Ok(v) = text.parse::<toml::Table>() else { return vec![] };
    if v.get("general").and_then(|g| g.get("hotkeysEnabled")).and_then(|on| on.as_bool()) == Some(false) {
        return vec![];
    }
    let mut out = Vec::new();
    for h in v.get("hotkeys").and_then(|x| x.as_array()).into_iter().flatten() {
        let Some(b) = h.get("binding").and_then(|x| x.as_str()) else { continue };
        if b.eq_ignore_ascii_case("unassigned") || b.is_empty() {
            continue;
        }
        let id = h.get("id").and_then(|x| x.as_str()).unwrap_or("hotkey");
        let Some(t) = parse_plus_binding(b) else { continue };
        out.push(
            Shortcut::new("OmniWM", &pretty_key_name(id), t, Scope::Global, Origin::ConfigFile)
                .bundle(Some(crate::remap::OMNIWM))
                .detail(format!("{} · {id} = \"{b}\"", p.display())),
        );
    }
    out
}

fn skhd_at(h: &Path, xdg: &Path, bins: impl Iterator<Item = PathBuf>) -> Vec<Shortcut> {
    if !skhd_installed(bins) {
        return Vec::new();
    }
    let paths = [xdg.join("skhd/skhdrc"), h.join(".config/skhd/skhdrc"), h.join(".skhdrc")];
    let Some(p) = first_existing(&paths) else { return vec![] };
    let Ok(text) = std::fs::read_to_string(&p) else { return vec![] };
    skhd_config(&text, &p)
}

pub(crate) fn skhd_sides(lhs: &str) -> ModifierConstraints {
    let mut constraints = ModifierConstraints::default();
    if let Some((mods, _)) = lhs.rsplit_once('-') {
        for word in mods.split(['+', '-']) {
            let (left, right) = modifier_sides(word, modifier_word(word).unwrap_or(0));
            constraints.left |= left;
            constraints.right |= right;
        }
    }
    constraints
}

fn skhd_config(text: &str, p: &Path) -> Vec<Shortcut> {
    let mut out = Vec::new();
    for line in text.lines() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') || l.starts_with(':') || l.starts_with('.') {
            continue;
        }
        let Some(delimiter) = l.find([':', ';']) else { continue };
        let (lhs, rhs) = (&l[..delimiter], l[delimiter + 1..].trim());
        let mode_switch = l.as_bytes()[delimiter] == b';';
        let action = if mode_switch {
            format!("Switch to skhd mode {rhs}")
        } else {
            rhs.to_owned()
        };
        let explicit_modes = lhs.split_once('<');
        let (modes, lhs) = explicit_modes.map_or(("default", lhs), |(modes, lhs)| (modes.trim(), lhs));
        let scope = if modes.split(',').any(|mode| mode.trim() == "default") { Scope::Global } else { Scope::Mode };
        let lhs = lhs.trim();
        let pass_through = lhs.ends_with("->");
        let lhs = lhs.strip_suffix("->").unwrap_or(lhs);
        let compact: String = lhs.chars().filter(|c| !c.is_whitespace()).collect();
        let Some(trigger) = parse_dash_binding(&compact) else { continue };
        let mut detail = if explicit_modes.is_some() {
            format!("{} · skhd modes: {modes}", p.display())
        } else {
            p.display().to_string()
        };
        if mode_switch {
            detail.push_str(" · skhd mode switch");
        }
        if pass_through {
            detail.push_str(" · skhd pass-through");
        }
        let mut row = Shortcut::new("skhd", &action, trigger, scope, Origin::ConfigFile).bundle(Some("skhd")).detail(detail);
        row.modifiers = skhd_sides(lhs);
        row.passthrough = pass_through;
        out.push(row);
    }
    out
}

#[cfg(test)]
#[test]
fn skhd_names_the_modes_that_enable_a_binding() {
    let rows = skhd_config(
        "cmd - a : one\ndefault < cmd - b : two\nresize < cmd - c : three\nresize, move < cmd - d : four\nmove, default < cmd - e : five",
        Path::new("skhdrc"),
    );
    assert_eq!(rows.iter().map(|row| row.scope).collect::<Vec<_>>(),
        [Scope::Global, Scope::Global, Scope::Mode, Scope::Mode, Scope::Global]);
    assert!(rows[3].detail.contains("resize, move"));
}

#[cfg(test)]
#[test]
fn skhd_special_bindings_require_a_manual_edit() {
    let rows = skhd_config("cmd - a ; resize\ncmd - b -> : open\ncmd - c : open", Path::new("/tmp/skhdrc"));
    assert_eq!(rows.len(), 3);
    assert!(rows[..2].iter().all(|row| crate::remap::writer_for(row, &crate::remap::MenuAccess::new(&[])).is_err()));
    assert!(crate::remap::writer_for(&rows[2], &crate::remap::MenuAccess::new(&[])).is_ok());
}

fn karabiner(home: &Path) -> Vec<Shortcut> {
    let p = home.join(".config/karabiner/karabiner.json");
    let Ok(text) = std::fs::read_to_string(&p) else { return vec![] };
    let Ok(j) = serde_json::from_str::<serde_json::Value>(&text) else { return vec![] };
    let mut out = Vec::new();
    let profiles = j.get("profiles").and_then(|x| x.as_array()).cloned().unwrap_or_default();
    let Some(profile) = profiles.iter().find(|p| p.get("selected").and_then(|x| x.as_bool()) == Some(true)) else { return out };
    let from_trigger = |from: &serde_json::Value| -> Option<(Trigger, ModifierConstraints)> {
        let kc = from.get("key_code")?.as_str()?;
        let mut mods = 0;
        let mut constraints = ModifierConstraints::default();
        for m in from.pointer("/modifiers/mandatory").and_then(|x| x.as_array()).into_iter().flatten() {
            let word = m.as_str()?;
            let bit = modifier_word(word)?;
            mods |= bit;
            let (left, right) = modifier_sides(word, bit);
            constraints.left |= left;
            constraints.right |= right;
        }
        for m in from.pointer("/modifiers/optional").and_then(|x| x.as_array()).into_iter().flatten() {
            let word = m.as_str()?;
            if word.eq_ignore_ascii_case("caps_lock") { continue; }
            let bit = if word == "any" { CMD | OPT | CTRL | SHIFT | FN } else { modifier_word(word)? };
            let (left, right) = modifier_sides(word, bit);
            let (left, right) = if left | right == 0 { (bit, bit) } else { (left, right) };
            constraints.optional_left |= left;
            constraints.optional_right |= right;
        }
        if let Some(m) = modifier_word(kc) {
            // A modifier remapped by itself.
            let (left, right) = modifier_sides(kc, m);
            constraints.left |= left;
            constraints.right |= right;
            return Some((Trigger::ModHold { mods: m | mods }, constraints));
        }
        // Karabiner names a key by its place on a US keyboard.
        Some((crate::layout::with_active(|layout| by_us_position(mods, normalize_key(kc), layout)), constraints))
    };
    for rule in profile.pointer("/complex_modifications/rules").and_then(|x| x.as_array()).into_iter().flatten() {
        if rule.get("enabled").and_then(|on| on.as_bool()) == Some(false) { continue; }
        let desc = rule.get("description").and_then(|x| x.as_str()).unwrap_or("Karabiner rule");
        for m in rule.get("manipulators").and_then(|x| x.as_array()).into_iter().flatten() {
            if m.get("conditions").is_some_and(|c| c.as_array().is_some_and(|a| !a.is_empty())) {
                // Device-specific rules do not touch the built-in keyboard.
                continue;
            }
            let Some((t, constraints)) = m.get("from").and_then(from_trigger) else { continue };
            out.push(
                Shortcut::new("Karabiner-Elements", desc, t, Scope::Global, Origin::KeyRemap).with_modifiers(constraints)
                    .bundle(Some(KARABINER)).registered_by(KARABINER_DAEMON)
                    .detail(p.display().to_string()),
            );
        }
    }
    for sm in profile.get("simple_modifications").and_then(|x| x.as_array()).into_iter().flatten() {
        let Some(from) = sm.pointer("/from/key_code").and_then(|x| x.as_str()) else { continue };
        let Some((trigger, constraints)) = sm.get("from").and_then(from_trigger) else { continue };
        let to = sm.pointer("/to/0/key_code").and_then(|x| x.as_str()).unwrap_or("?");
        out.push(
            Shortcut::new("Karabiner-Elements", &format!("Remap {from} → {to}"), trigger, Scope::Global, Origin::KeyRemap).with_modifiers(constraints)
                .bundle(Some(KARABINER)).registered_by(KARABINER_DAEMON)
                .detail(p.display().to_string()),
        );
    }
    out
}

fn pretty_action(a: &str) -> String {
    match a {
        "ptt" => "Push to talk (dictate while held)".into(),
        "popo" => "Hands-free dictation".into(),
        "dismiss" => "Dismiss".into(),
        "lens" => "Lens".into(),
        "paste_last_text" => "Paste last dictation".into(),
        "enter_rebind" => "Press Enter after dictation".into(),
        other => pretty_key_name(other),
    }
}

/// Wispr Flow stores shortcuts as key codes joined by "+" (55+59+9 = ⌘⌃V); codes from 4096 are mouse buttons.
fn wispr_flow(home: &Path) -> Vec<Shortcut> {
    let p = home.join("Library/Application Support/Wispr Flow/config.json");
    let Ok(text) = std::fs::read_to_string(&p) else { return vec![] };
    let Ok(j) = serde_json::from_str::<serde_json::Value>(&text) else { return vec![] };
    let Some(map) = j.pointer("/prefs/user/shortcuts").and_then(|x| x.as_object()) else { return vec![] };
    let mut out = Vec::new();
    for (codes, action) in map {
        let Some(action) = action.as_str() else { continue };
        let mut mods = 0;
        let mut key: Option<String> = None;
        let mut mouse = false;
        let mut constraints = ModifierConstraints::default();
        for c in codes.split('+') {
            let Ok(n) = c.trim().parse::<i64>() else { continue };
            if let Some(m) = keycode_modifier(n) {
                mods |= m;
                match n {
                    55 | 56 | 58 | 59 => constraints.left |= m,
                    54 | 60 | 61 | 62 => constraints.right |= m,
                    _ => {}
                }
            } else if n >= 4096 {
                key = Some(format!("Mouse button {}", n - 4096 + 1));
                mouse = true;
            } else if let Some(k) = keycode_key(n) {
                key = Some(k);
            }
        }
        let trigger = match key {
            Some(k) => clean_trigger(mods, k),
            None if mods != 0 => Trigger::ModHold { mods },
            None => continue,
        };
        if action == "dismiss" && mods == 0 {
            // Escape to cancel only works while dictating.
            continue;
        }
        out.push(
            Shortcut::new("Wispr Flow", &pretty_action(action), trigger, Scope::Global, Origin::AppSettings)
                .bundle(Some(WISPR_FLOW)).with_modifiers(constraints)
                .detail(format!("config.json › prefs.user.shortcuts \"{codes}\""))
                .estimated(mouse),
        );
    }
    out
}

/// One hotkey found in a JSON settings file: the key path, the stored text and the keys.
#[derive(Debug, PartialEq)]
struct JsonHotkey {
    pub path: Vec<String>,
    pub text: String,
    pub trigger: Trigger,
}

fn settings_accelerator(text: &str) -> Option<Trigger> {
    let trigger = electron::parse_accelerator(text)?;
    let Trigger::Combo { mods, key } = &trigger else { return None };
    let known_key = key.chars().count() == 1 || (0..=126).any(|code| keycode_name(code) == Some(key));
    let bare_function = key.strip_prefix('F').and_then(|n| n.parse::<u8>().ok()).is_some_and(|n| (1..=20).contains(&n));
    (known_key && (*mods != 0 || bare_function)).then_some(trigger)
}

/// Find hotkeys in JSON settings. A hotkey is text such as "Alt+Space" below a key whose
/// name says shortcut, hotkey or accelerator (Todoist: `global_shortcuts.quick_add`).
fn hotkeys_in_json(v: &serde_json::Value) -> Vec<JsonHotkey> {
    fn walk(v: &serde_json::Value, path: &mut Vec<String>, out: &mut Vec<JsonHotkey>) {
        if path.len() > 8 {
            return;
        }
        match v {
            serde_json::Value::Object(m) => {
                for (k, x) in m {
                    path.push(k.clone());
                    walk(x, path, out);
                    path.pop();
                }
            }
            serde_json::Value::Array(a) => {
                for (i, x) in a.iter().take(64).enumerate() {
                    path.push(i.to_string());
                    walk(x, path, out);
                    path.pop();
                }
            }
            serde_json::Value::String(s) => {
                let named = path.iter().any(|p| {
                    let p = p.to_lowercase();
                    p.contains("shortcut") || p.contains("hotkey") || p.contains("accelerator")
                });
                if !named || s.len() > 40 {
                    return;
                }
                // A key with no modifier types text, except F1 to F20.
                if let Some(trigger) = settings_accelerator(s) {
                    out.push(JsonHotkey { path: path.clone(), text: s.clone(), trigger });
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(v, &mut Vec::new(), &mut out);
    out
}

/// The action name for a hotkey from its key path: "quickSearchShortcut" gives "Quick Search".
fn json_hotkey_label(folder: &str, path: &[String]) -> String {
    const GENERIC: [&str; 6] = ["accelerator", "shortcut", "hotkey", "key", "keys", "value"];
    let leaf = path.iter().rev().find(|p| !GENERIC.contains(&p.to_lowercase().as_str()) && p.parse::<usize>().is_err()).cloned().unwrap_or_default();
    match (folder, leaf.as_str()) {
        ("Todoist", "quick_add") => return "Quick Add (new task)".into(),
        ("Todoist", "activate") => return "Show or hide Todoist".into(),
        ("Todoist", "quick_add_ramble") => return "Quick Add: Ramble".into(),
        _ => {}
    }
    let name = pretty_key_name(&leaf);
    let lower = name.to_lowercase();
    for end in [" shortcut", " hotkey", " accelerator"] {
        if lower.ends_with(end) && name.len() > end.len() {
            return name[..name.len() - end.len()].to_string();
        }
    }
    if name.is_empty() { "Hotkey".into() } else { name }
}

/// True when the key path says the hotkey works from any app.
fn json_path_is_system_wide(path: &[String]) -> bool {
    path.iter().any(|p| {
        let p = p.to_lowercase();
        ["global", "hotkey", "quick", "launch", "activate", "toggle", "summon"].iter().any(|w| p.contains(w))
    })
}

pub fn chatgpt_dictation(apps: &[AppInfo]) -> Vec<Shortcut> {
    const CHATGPT: &str = "com.openai.codex";
    let Some(app) = apps.iter().find(|app| app.bundle.as_deref() == Some(CHATGPT)) else { return vec![] };
    let root = std::env::var_os("CODEX_HOME").filter(|path| !path.is_empty()).map(PathBuf::from)
        .unwrap_or_else(|| home().join(".codex"));
    let Ok(text) = std::fs::read_to_string(root.join("keybindings.json")) else { return vec![] };
    chatgpt_dictation_bindings(app, &text)
}

fn chatgpt_dictation_bindings(app: &AppInfo, text: &str) -> Vec<Shortcut> {
    let Ok(bindings) = serde_json::from_str::<Vec<serde_json::Value>>(text) else { return vec![] };
    [
        ("globalDictationHold", "Hold to dictate", true),
        ("globalDictationSingleTap", "Toggle dictation", false),
    ].into_iter().filter_map(|(command, action, hold)| {
        let key = bindings.iter().find(|binding| binding.get("command").and_then(|name| name.as_str()) == Some(command))?
            .get("key")?.as_str()?;
        let trigger = chatgpt_dictation_trigger(key, hold)?;
        Some(Shortcut::new(&app.name, action, trigger, Scope::Global, Origin::AppSettings)
            .bundle(app.bundle.as_deref()).detail(format!("keybindings.json › {command} ({key})")))
    }).collect()
}

fn chatgpt_dictation_trigger(key: &str, hold: bool) -> Option<Trigger> {
    let normalized = key.to_ascii_lowercase().replace([' ', '_', '-'], "");
    let double = match normalized.as_str() {
        "doubleoption" | "doublealt" | "leftoption+rightoption" | "leftalt+rightalt" => Some(OPT),
        "doublecommand" | "leftcommand+rightcommand" | "leftcmd+rightcmd" | "leftmeta+rightmeta" => Some(CMD),
        "doublecontrol" | "doublectrl" | "leftcontrol+rightcontrol" | "leftctrl+rightctrl" => Some(CTRL),
        "doubleshift" | "leftshift+rightshift" => Some(SHIFT),
        _ => None,
    };
    if let Some(mods) = double {
        return Some(Trigger::ModTap { mods, taps: 2 });
    }
    if let Some(mods) = normalized.split('+').try_fold(0, |mods, word| modifier_word(word).map(|bit| mods | bit)) {
        return Some(if hold { Trigger::ModHold { mods } } else { Trigger::ModTap { mods, taps: 1 } });
    }
    match check_lookup(key).ok()? {
        LookupQuery::Shortcut(trigger @ Trigger::Combo { .. }) => Some(trigger),
        _ => None,
    }
}

/// Apps (Todoist, Notion, Claude) that keep hotkeys as text in a JSON file in
/// ~/Library/Application Support/<app name>/. Only installed apps are read.
pub fn json_settings_hotkeys(apps: &[AppInfo]) -> Vec<Shortcut> {
    json_settings_hotkeys_at(apps, &home().join("Library"))
}

const ONE_PASSWORD: &str = "com.1password.1password";
const ONE_PASSWORD_SETTINGS: &str = "Group Containers/2BUA8C4S2C.com.1password/Library/Application Support/1Password/Data/settings/settings.json";

fn json_settings_hotkeys_at(apps: &[AppInfo], library: &Path) -> Vec<Shortcut> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for (bundle, relative_path) in [
        ("com.anthropic.claudefordesktop", "Application Support/Claude/claude_desktop_config.json"),
        ("notion.id", "Application Support/Notion/state.json"),
        ("com.yamo.desktop", "Application Support/Roma/settings.json"),
        ("com.todoist.mac.Todoist", "Application Support/Todoist/settings.json"),
        (ONE_PASSWORD, ONE_PASSWORD_SETTINGS),
    ] {
        let Some(app) = apps.iter().find(|a| a.bundle.as_deref().is_some_and(|b| b.eq_ignore_ascii_case(bundle))) else { continue };
        let path = library.join(relative_path);
        if !path.metadata().is_ok_and(|m| m.is_file() && m.len() <= 1_000_000) { continue; }
        let Ok(bytes) = std::fs::read(&path) else { continue };
        let Ok(settings) = serde_json::from_slice::<serde_json::Value>(&bytes) else { continue };
        if bundle == ONE_PASSWORD {
            for (key, value) in settings.as_object().into_iter().flatten() {
                let Some(action) = key.strip_prefix("keybinds.") else { continue };
                let Some(trigger) = value.as_str().and_then(settings_accelerator) else { continue };
                out.push(Shortcut::new(&app.name, &pretty_key_name(action), trigger, Scope::Global, Origin::AppSettings)
                    .bundle(app.bundle.as_deref()).detail(format!("settings.json › {key}")));
            }
            continue;
        }
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        for h in hotkeys_in_json(&settings) {
            // The remaining branches can contain workspace state and third-party configuration.
            let top = h.path.first().map(String::as_str).unwrap_or_default();
            let live = match bundle {
                "com.anthropic.claudefordesktop" => matches!(top, "preferences" | "globalShortcut"),
                "notion.id" => top == "appState" && h.path.get(1).is_some_and(|p| p == "preferences"),
                "com.todoist.mac.Todoist" => top == "global_shortcuts",
                "com.yamo.desktop" => h.path.len() == 1 || top.to_ascii_lowercase().contains("shortcut"),
                _ => false,
            };
            if !live { continue; }
            let action = json_hotkey_label(&app.name, &h.path);
            if !seen.insert((bundle, action.clone(), h.trigger.clone())) { continue; }
            let wide = json_path_is_system_wide(&h.path);
            let sure = h.path.iter().any(|p| p.to_lowercase().contains("global"));
            out.push(Shortcut::new(&app.name, &action, h.trigger, if wide { Scope::Global } else { Scope::App }, Origin::AppSettings)
                .bundle(app.bundle.as_deref())
                .detail(format!("{file} › {} \"{}\"", h.path.join("."), h.text))
                .estimated(!sure));
        }
    }
    out
}

const SPACEMAN: &str = "anomaly.spaceman";

fn spaceman_named_workspaces(config: Option<&str>, state: Option<&str>) -> BTreeSet<char> {
    let mut letters = BTreeSet::new();
    let mut add = |name: &str| {
        if let [letter] = name.as_bytes() && letter.is_ascii_alphabetic() {
            letters.insert(char::from(letter.to_ascii_uppercase()));
        }
    };
    if let Some(config) = config.and_then(|text| text.parse::<toml::Table>().ok())
        && config.get("version").and_then(toml::Value::as_integer) == Some(1)
    {
        let tables = |key: &str| config.get(key).and_then(toml::Value::as_array).into_iter().flatten();
        let routes = tables("rules").filter(|rule| rule.get("action").and_then(toml::Value::as_str) == Some("route"));
        for name in tables("workspaces").chain(routes).filter_map(|entry| entry.get("workspace")?.as_str()) {
            add(name);
        }
    }
    if let Some(state) = state.and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok()) {
        let entries = |key: &str| state.get(key).and_then(serde_json::Value::as_array).into_iter().flatten();
        for name in ["active", "previous", "floating"].into_iter().flat_map(entries).filter_map(|entry| entry.get(1)?.as_str()) {
            add(name);
        }
        for (letter, slots) in ('A'..='Z').zip(entries("slots").skip(10)) {
            if slots.as_array().is_some_and(|slots| !slots.is_empty()) {
                letters.insert(letter);
            }
        }
    }
    letters
}

fn spaceman_defaults(app: &str, version: &str, named_workspaces: &BTreeSet<char>, layout: Option<&crate::layout::Layout>) -> Vec<Shortcut> {
    if !matches!(version, "0.3.2" | "0.3.3") {
        return vec![];
    }
    let detail = format!("Spaceman {version} hotkey defaults; registration depends on Spaceman's runtime state");
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut collision = false;
    let mut add = |action: &str, mods: u8, key: &str, fixed_position: bool| {
        let physical = at_us_position(Trigger::combo(mods, key), layout);
        let logical = |layout: &crate::layout::Layout| {
            if layout.keys.values().any(|base| base == key) {
                return Some(Trigger::combo(mods, key));
            }
            shifted_base_in(key, Some(layout)).map(|base| Trigger::combo(mods | SHIFT, base))
        };
        let mut trigger = if fixed_position { physical.clone() } else { layout.and_then(logical).unwrap_or_else(|| physical.clone()) };
        if seen.contains(&trigger) {
            collision = true;
            if version == "0.3.3" && matches!(key, "`" | "/" | "-" | "=") {
                trigger = physical;
            }
        }
        if seen.insert(trigger.clone()) {
            out.push(Shortcut::new(app, action, trigger, Scope::Global, Origin::BuiltInDefault)
                .bundle(Some(SPACEMAN)).detail(&detail).estimated(true));
        }
    };
    // Numbered workspaces use physical top-row keys. Named workspaces follow the layout.
    for (index, digit) in "1234567890".chars().enumerate() {
        let workspace = index + 1;
        let key = digit.to_string();
        add(&format!("Switch to workspace {workspace}"), OPT, &key, true);
        add(&format!("Move window to workspace {workspace}"), OPT | SHIFT, &key, true);
    }
    for letter in named_workspaces {
        let key = letter.to_string();
        add(&format!("Switch to workspace {letter}"), OPT, &key, false);
        add(&format!("Move window to workspace {letter}"), OPT | SHIFT, &key, false);
    }
    for (letter, direction) in [('H', "left"), ('J', "down"), ('K', "up"), ('L', "right")] {
        if !named_workspaces.contains(&letter) {
            let key = letter.to_string();
            add(&format!("Focus {direction}"), OPT, &key, false);
            add(&format!("Move tile {direction}"), OPT | SHIFT, &key, false);
        }
    }
    if !named_workspaces.contains(&'F') {
        add("Toggle fullscreen layout", OPT | SHIFT, "F", false);
    }
    if version == "0.3.3" {
        add("Toggle floating window", OPT | SHIFT, "Space", true);
        add("Move workspace to next display", OPT | SHIFT, "Tab", true);
    }
    add("Previous workspace on this display", OPT, "Tab", true);
    for (key, action) in [("`", "Next window in the workspace"), ("/", "Flip the split"), ("-", "Shrink the tile"), ("=", "Grow the tile")] {
        add(action, OPT, key, false);
    }
    if version == "0.3.2" && collision {
        return vec![];
    }
    out
}

pub fn spaceman_hotkeys(apps: &[AppInfo]) -> Option<(Vec<Shortcut>, SourceNote)> {
    let app = apps.iter().filter(|app| app.bundle.as_deref() == Some(SPACEMAN)).min_by_key(|app| (!app.running, &app.path))?;
    let info = read_plist(&Path::new(&app.path).join("Contents/Info.plist"));
    let version = info.as_ref().and_then(plist::Value::as_dictionary)
        .and_then(|info| info.get("CFBundleShortVersionString")).and_then(plist::Value::as_string).unwrap_or("unknown");
    if !matches!(version, "0.3.2" | "0.3.3") {
        return Some((vec![], SourceNote {
            name: "Spaceman hotkeys".into(), status: format!("No shortcut definitions for version {version}"), ..Default::default()
        }));
    }
    let root = std::env::var_os("SPACEMAN_APPLICATION_SUPPORT").map(PathBuf::from)
        .unwrap_or_else(|| home().join("Library/Application Support/Spaceman"));
    let config_path = std::env::var_os("SPACEMAN_CONFIG").map(PathBuf::from).unwrap_or_else(|| root.join("config.toml"));
    let config = std::fs::read_to_string(config_path).ok();
    let state = std::fs::read_to_string(root.join("workspace-state.json")).ok();
    let named = spaceman_named_workspaces(config.as_deref(), state.as_deref());
    let shortcuts = crate::layout::with_active(|layout| spaceman_defaults(&app.name, version, &named, layout));
    let note = SourceNote {
        name: "Spaceman hotkeys".into(), count: shortcuts.len(), ok: !shortcuts.is_empty(),
        status: if shortcuts.is_empty() { format!("Version {version}: this keyboard layout has overlapping Spaceman shortcuts") }
            else { format!("Version {version} defaults and named workspaces") },
    };
    Some((shortcuts, note))
}

/// Hotkeys that apps build in and only store once you change them.
pub fn builtin_app_hotkeys(apps: &[AppInfo]) -> Vec<Shortcut> {
    let mut out = Vec::new();
    // Zethos: "Quick-entry shortcut", "Double-tap a modifier" (strings in its program). The default
    // (double-tap ⌥, from the person) applies until "customKeyboardShortcut" is stored in its settings.
    const ZETHOS: &str = "ai.zethos.Zethos";
    if has_app(apps, ZETHOS) {
        let custom = read_plist(&home().join(format!("Library/Preferences/{ZETHOS}.plist")))
            .and_then(|v| v.as_dictionary().and_then(|d| d.get("customKeyboardShortcut").cloned()));
        let s = match custom {
            None => Shortcut::new(&app_name_for(apps, ZETHOS), "Quick entry: new to-do", Trigger::ModTap { mods: OPT, taps: 2 }, Scope::Global, Origin::BuiltInDefault)
                .detail("Zethos default quick-entry shortcut (double-tap a modifier)")
                .estimated(true),
            Some(v) => {
                let custom = hotkey_in_value(&v);
                let has_custom_binding = custom.is_some();
                let trigger = custom.unwrap_or(Trigger::ModTap { mods: OPT, taps: 2 });
                Shortcut::new(&app_name_for(apps, ZETHOS), "Quick entry: new to-do", trigger, Scope::Global, Origin::AppSettings)
                    .custom_binding(has_custom_binding)
                    .detail("Zethos settings key \"customKeyboardShortcut\"")
            }
        };
        out.push(s.bundle(Some(ZETHOS)));
    }
    // This app's own panel, on the key from its settings.
    let key = crate::settings::get().panel_key;
    if let Some(mods) = key.mods() {
        out.push(
            Shortcut::new("Keyclash", "Peek at this app's shortcuts", Trigger::ModTap { mods, taps: 2 }, Scope::Global, Origin::AppSettings)
                .bundle(Some(crate::bundle::BUNDLE_ID))
                .custom_binding(key != crate::settings::PanelKey::default())
                .detail(format!("Press {} twice (hold to keep it open while held). Change it in Keyclash › Settings › Peek.", key.symbol())),
        );
    }
    out
}

/// VS Code-style editors keep user key bindings in keybindings.json.
fn editor_keybindings(apps: &[AppInfo], home: &Path) -> Vec<Shortcut> {
    let mut out = Vec::new();
    for (folder, bundle) in [
        ("Cursor", "com.todesktop.230313mzl4w4u92"),
        ("Code", "com.microsoft.VSCode"),
        ("Windsurf", "com.exafunction.windsurf"),
    ] {
        let Some(app) = apps.iter().find(|a| a.bundle.as_deref().is_some_and(|b| b.eq_ignore_ascii_case(bundle))) else { continue };
        let p = home.join(format!("Library/Application Support/{folder}/User/keybindings.json"));
        let Ok(text) = std::fs::read_to_string(&p) else { continue };
        let Ok(arr) = serde_json_lenient::from_str::<Vec<serde_json::Value>>(&text) else { continue };
        for b in arr {
            let (Some(k), Some(cmd)) = (b.get("key").and_then(|x| x.as_str()), b.get("command").and_then(|x| x.as_str())) else { continue };
            if cmd.starts_with('-') || k.contains(' ') {
                continue;
            }
            let Some(t) = parse_plus_binding(k) else { continue };
            let scope = if b.get("systemWide").and_then(|v| v.as_bool()) == Some(true) { Scope::Global } else { Scope::App };
            out.push(Shortcut::new(&app.name, cmd, t, scope, Origin::ConfigFile).bundle(Some(bundle)).detail(p.display().to_string()));
        }
    }
    out
}

// ---------------------------------------------------------------- menus of apps

pub fn trigger_from_menu_equiv(equiv: &str, mask: Option<i64>) -> Option<Trigger> {
    let (key, shift) = key_from_char(equiv)?;
    // Keyed archives omit AppKit's default Command mask. NIBArchive supplies zero explicitly here.
    let mods = mods_from_nsevent(mask.unwrap_or(NS_COMMAND)) | if shift { SHIFT } else { 0 };
    if mods == 0 && key.chars().count() == 1 {
        return None;
    }
    Some(clean_trigger(mods, key))
}

fn menus_of_app(a: &AppInfo) -> Vec<Shortcut> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for n in nib::find_menu_nibs(Path::new(&a.path)) {
        for it in nib::read_menu_items(&n) {
            let Some(t) = trigger_from_menu_equiv(&it.key_equiv, it.mod_mask) else { continue };
            let title = it.title.trim().to_string();
            if !seen.insert((title.clone(), t.clone())) {
                continue;
            }
            let place = if it.menu.is_empty() { String::new() } else { format!("{} › ", it.menu) };
            out.push(
                Shortcut::new(&a.name, &title, t, Scope::App, Origin::MenuFile)
                    .bundle(a.bundle.as_deref())
                    .detail(format!("{place}{title} · {}", n.file_name().unwrap_or_default().to_string_lossy()))
                    .estimated(it.mod_mask.is_none()),
            );
        }
    }
    out
}

pub fn menu_file_shortcuts(apps: &[AppInfo]) -> (Vec<Shortcut>, SourceNote) {
    let per_app = par_map(apps, 8, menus_of_app);
    let mut out = Vec::new();
    let mut with = 0;
    for list in per_app {
        if !list.is_empty() {
            with += 1;
        }
        out.extend(list);
    }
    let n = out.len();
    (out, SourceNote { name: "Menu files inside apps".into(), count: n, status: format!("{with} apps ship readable menu files"), ok: true })
}

/// Run `f` over `items` on up to `threads` worker threads, keeping the original order and
/// isolating per-item panics so a failing item never discards sibling results on the same worker.
fn par_map_results<T: Sync, R: Send>(items: &[T], threads: usize, f: impl Fn(&T) -> R + Sync) -> Vec<Result<R, ()>> {
    if items.is_empty() {
        return Vec::new();
    }
    let run_one = |item: &T| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(item))).map_err(|_| ())
    };
    let workers = threads.max(1).min(items.len());
    if workers == 1 {
        return items.iter().map(run_one).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut indexed: Vec<(usize, Result<R, ()>)> = std::thread::scope(|sc| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                sc.spawn(|| {
                    let mut local = Vec::new();
                    loop {
                        let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if i >= items.len() {
                            break;
                        }
                        local.push((i, run_one(&items[i])));
                    }
                    local
                })
            })
            .collect();
        handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    });
    indexed.sort_unstable_by_key(|(i, _)| *i);
    indexed.into_iter().map(|(_, r)| r).collect()
}

/// Run `f` over `items` on up to `threads` worker threads, keeping the original order and
/// dropping only individual items that panic.
fn par_map<T: Sync, R: Send>(items: &[T], threads: usize, f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    par_map_results(items, threads, f).into_iter().flatten().collect()
}

fn electron_shortcuts_with(
    apps: &[AppInfo],
    scan: impl Fn(&AppInfo) -> Option<electron::ElectronFind> + Sync,
) -> (Vec<Shortcut>, SourceNote) {
    let electron_apps: Vec<&AppInfo> = apps.iter().filter(|a| a.has_electron).collect();
    let per_app = par_map_results(&electron_apps, 4, |a| {
        let found = scan(a)?;
        let mut rows = Vec::new();
        for (label, t) in found.menu {
            rows.push(
                Shortcut::new(&a.name, &label, t, Scope::App, Origin::ElectronBundle)
                    .bundle(a.bundle.as_deref())
                    .detail("accelerator in app.asar")
                    .estimated(true),
            );
        }
        for (label, t) in found.global {
            rows.push(
                Shortcut::new(&a.name, &label, t, Scope::Global, Origin::ElectronBundle)
                    .bundle(a.bundle.as_deref())
                    .detail("globalShortcut.register in app.asar")
                    .estimated(true),
            );
        }
        Some(rows)
    });
    let mut out = Vec::new();
    let mut scanned = 0usize;
    let mut failed = 0usize;
    for (app, res) in electron_apps.into_iter().zip(per_app) {
        match res {
            Ok(Some(rows)) => {
                scanned += 1;
                out.extend(rows);
            }
            Ok(None) => {}
            Err(()) => {
                failed += 1;
                crate::hotkey::log(&format!("electron_shortcuts: scan panicked for {}", app.name));
            }
        }
    }
    let n = out.len();
    let status = if failed == 0 {
        format!("{scanned} Electron apps scanned")
    } else {
        format!("{scanned} Electron apps scanned ({failed} failed)")
    };
    (out, SourceNote { name: "Electron app code".into(), count: n, status, ok: failed == 0 })
}

pub fn electron_shortcuts(apps: &[AppInfo]) -> (Vec<Shortcut>, SourceNote) {
    electron_shortcuts_with(apps, |a| {
        let p = Path::new(&a.path).join("Contents/Resources/app.asar");
        electron::scan_asar(&p).ok()
    })
}

// ---------------------------------------------------------------- live menus

/// System processes whose menus are never read.
pub const IGNORED: [&str; 7] = [
    "com.apple.SystemUIServer",
    "com.apple.controlcenter",
    "com.apple.notificationcenterui",
    "com.apple.Spotlight",
    "com.apple.UserNotificationCenter",
    "com.apple.accessibility.universalAccessAuthWarn",
    "com.apple.loginwindow",
];

/// Browsers whose history and bookmark menus get very long.
pub const BROWSERS: [&str; 11] = [
    "com.apple.Safari", "com.google.Chrome", "org.chromium.Chromium", "org.mozilla.firefox",
    "com.microsoft.edgemac", "com.operasoftware.Opera", "com.brave.Browser", "com.vivaldi.Vivaldi",
    "org.torproject.torbrowser", "org.waterfoxproject.Waterfox", "company.thebrowser.Browser",
];

pub const MAX_LIVE_ITEMS: usize = 4000;

/// Menu items per top-level menu in browsers.
pub const BROWSER_MENU_LIMIT: usize = 200;

// The process list, straight from libproc (avoids spawning /bin/ps).
unsafe extern "C" {
    /// Fills `buffer` with process ids; returns how many there are.
    fn proc_listallpids(buffer: *mut std::ffi::c_void, buffersize: i32) -> i32;
    /// Writes the program path of `pid` into `buffer`; returns its length, or 0.
    fn proc_pidpath(pid: i32, buffer: *mut std::ffi::c_void, buffersize: u32) -> i32;
}

/// The ids of all processes: one system call.
pub fn all_pids() -> Vec<i32> {
    let n = unsafe { proc_listallpids(std::ptr::null_mut(), 0) };
    if n <= 0 {
        return Vec::new();
    }
    // Room for processes that start between the two calls.
    let mut buf = vec![0i32; n as usize + 64];
    let byte_len = i32::try_from(buf.len().saturating_mul(std::mem::size_of::<i32>())).unwrap_or(i32::MAX);
    let got = unsafe { proc_listallpids(buf.as_mut_ptr().cast(), byte_len) };
    buf.truncate(got.clamp(0, buf.len() as i32) as usize);
    buf
}

/// The program file of a process, or None when it exited or cannot be queried.
pub fn program_of(pid: i32) -> Option<String> {
    if pid <= 0 {
        return None;
    }
    // PROC_PIDPATHINFO_MAXSIZE is 4 * MAXPATHLEN.
    let mut buf = [0u8; 4096];
    let n = unsafe { proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    (n > 0).then(|| String::from_utf8_lossy(&buf[..n as usize]).to_string())
}

/// All processes with their executable paths, including standalone hotkey daemons.
pub fn running_programs() -> Vec<(i32, String)> {
    let mut pids = all_pids();
    pids.sort_unstable();
    pids.into_iter()
        .filter_map(|pid| Some((pid, program_of(pid)?)))
        .collect()
}

fn running_apps() -> Vec<(i32, String)> {
    running_programs().into_iter().filter_map(|(pid, path)| Some((pid, app_of_program(&path)?.to_owned()))).collect()
}

/// Background processes that own hotkeys independently of a preferences/editor app.
pub const KARABINER_DAEMON: &str = "karabiner_grabber";

pub fn helper_id(path: &str) -> Option<&'static str> {
    if path.ends_with("/Keyboard Maestro Engine.app/Contents/MacOS/Keyboard Maestro Engine") {
        return Some(crate::launchers::KM_ENGINE);
    }
    match Path::new(path).file_name()?.to_str()? {
        "karabiner_grabber" | "karabiner_console_user_server" => Some(KARABINER_DAEMON),
        "skhd" => Some("skhd"),
        _ => None,
    }
}

/// The app bundle that a program file belongs to: "/Applications/X.app/Contents/MacOS/X" gives
/// "/Applications/X.app". None for a program outside an app, and for a helper app nested inside another app.
pub fn app_of_program(path: &str) -> Option<&str> {
    let i = path.rfind(".app/Contents/MacOS/")?;
    let bundle = &path[..i + 4];
    (!bundle[..bundle.len() - 4].contains(".app/")).then_some(bundle)
}

/// Menu items read live through Accessibility, as shortcuts.
pub fn live_items_to_shortcuts(app: &str, bundle: &str, items: Vec<ax::LiveItem>) -> Vec<Shortcut> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for it in items {
        let key = if let Some(c) = &it.cmd_char {
            key_from_ax_char(c)
        } else {
            it.glyph.and_then(key_from_glyph).map(|g| (g.to_string(), false))
        };
        let key = key.or_else(|| it.virtual_key.and_then(keycode_key).map(|k| (k, false)));
        let Some((k, shift)) = key else { continue };
        let mods = mods_from_ax_menu(it.modifiers.unwrap_or(0)) | if shift { SHIFT } else { 0 };
        let t = clean_trigger(mods, k);
        // An item that sits in two menus is one shortcut.
        if !seen.insert((it.title.trim().to_string(), t.clone())) {
            continue;
        }
        out.push(
            Shortcut::new(app, it.title.trim(), t, Scope::App, Origin::LiveMenu)
                .bundle(Some(bundle))
                .detail(format!("{} › {}", it.path, it.title.trim())),
        );
    }
    out
}

#[derive(Default)]
pub struct LiveMenus {
    pub rows: Vec<Shortcut>,
    pub complete: Vec<String>,
    pub incomplete: HashSet<String>,
    pub titles: HashMap<String, ax::MenuTitles>,
}

pub fn live_menu_shortcuts(apps: &[AppInfo]) -> (LiveMenus, SourceNote) {
    if !ax::is_trusted() {
        return (LiveMenus::default(), SourceNote {
            name: "Live menus of running apps".into(),
            count: 0,
            status: "Accessibility permission not granted — running apps' live menus skipped".into(),
            ok: false,
        });
    }
    let mut done = HashSet::new();
    let mut targets: Vec<(i32, &AppInfo, String)> = Vec::new();
    for (pid, path) in running_apps() {
        let canon = std::fs::canonicalize(&path).map(|p| p.to_string_lossy().to_string()).unwrap_or(path);
        let Some(app) = apps.iter().find(|a| a.path == canon) else { continue };
        let Some(bundle) = app.bundle.clone() else { continue };
        if IGNORED.contains(&bundle.as_str()) || app.background_only || !done.insert(bundle.clone()) {
            continue;
        }
        targets.push((pid, app, bundle));
    }
    let results = par_map_results(&targets, 8, |(pid, app, bundle)| {
        let limit = BROWSERS.contains(&bundle.as_str()).then_some(BROWSER_MENU_LIMIT);
        let Some(read) = ax::read_app_menus(*pid, MAX_LIVE_ITEMS, limit) else {
            return (None, Vec::new(), false);
        };
        let shortcuts = live_items_to_shortcuts(&app.name, bundle, read.items);
        let ok = read.complete && !shortcuts.is_empty();
        (read.titles, shortcuts, ok)
    });
    let mut out = Vec::new();
    let mut titles = HashMap::new();
    let mut read_bundles = Vec::new();
    let mut incomplete = HashSet::new();
    for ((_, _, bundle), res) in targets.into_iter().zip(results) {
        let Ok((item_titles, shortcuts, ok)) = res else {
            crate::hotkey::log(&format!("live_menu_shortcuts: AX read panicked for {bundle}"));
            incomplete.insert(bundle);
            continue;
        };
        if let Some(paths) = item_titles {
            titles.insert(bundle.to_ascii_lowercase(), paths);
        }
        if ok {
            read_bundles.push(bundle);
        } else {
            incomplete.insert(bundle);
        }
        out.extend(shortcuts);
    }
    let n = out.len();
    let note = SourceNote {
        name: "Live menus of running apps".into(),
        count: n,
        status: format!("{} complete, {} incomplete or unavailable", read_bundles.len(), incomplete.len()),
        ok: incomplete.is_empty(),
    };
    (LiveMenus { rows: out, complete: read_bundles, incomplete, titles }, note)
}

// ---------------------------------------------------------------- memory of menus

fn cache_path() -> PathBuf {
    data_dir().join("menus.json")
}

/// Version of the remembered menus. Version 1 (no number in the file) stored a false Shift
/// on every letter key, so those files are not used.
const CACHE_VERSION: u32 = 3;

#[derive(serde::Serialize, serde::Deserialize, Default)]
pub struct MenuCache {
    #[serde(default)]
    pub version: u32,
    pub apps: HashMap<String, (u64, Vec<Shortcut>)>,
    #[serde(default)]
    identities: HashMap<String, MenuIdentity>,
    #[serde(default)]
    verified: HashSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct MenuIdentity {
    path: String,
    version: String,
    modified: String,
}

impl MenuIdentity {
    fn at(path: &Path) -> Option<Self> {
        let info = path.join("Contents/Info.plist");
        let plist = read_plist(&info)?;
        let dict = plist.as_dictionary()?;
        let version = ["CFBundleVersion", "CFBundleShortVersionString"].map(|k| {
            dict.get(k).and_then(|v| v.as_string()).unwrap_or("")
        }).join("/");
        let modified = std::fs::metadata(info).ok()?.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos().to_string();
        Some(Self { path: path.to_string_lossy().into_owned(), version, modified })
    }
}

impl MenuCache {
    pub fn is_verified(&self, bundle: &str) -> bool {
        self.verified.contains(bundle)
    }

    pub fn menus_for(&self, app: &AppInfo) -> Option<(u64, &[Shortcut])> {
        let bundle = app.bundle.as_ref()?;
        if self.identities.get(bundle)? != &MenuIdentity::at(Path::new(&app.path))? {
            return None;
        }
        self.apps.get(bundle).map(|(when, list)| (*when, list.as_slice()))
    }

    /// Keep all observations from an incomplete read without making it authoritative.
    pub fn remember_partial(&mut self, app: &AppInfo, when: u64, list: Vec<Shortcut>) {
        if list.is_empty() {
            return;
        }
        let Some(bundle) = &app.bundle else { return };
        let Some(identity) = MenuIdentity::at(Path::new(&app.path)) else { return };
        let same_version = self.identities.get(bundle) == Some(&identity);
        if same_version {
            let (_, rows) = self.apps.entry(bundle.clone()).or_insert_with(|| (when, Vec::new()));
            let observations = crate::scan::MenuObservations::new(list.iter());
            crate::scan::reconcile_menus(rows, &observations, false, |_| true);
            rows.extend(list);
        } else {
            self.apps.insert(bundle.clone(), (when, list));
            self.identities.insert(bundle.clone(), identity);
            self.verified.remove(bundle);
        }
    }

    pub fn remember(&mut self, app: &AppInfo, when: u64, list: Vec<Shortcut>) {
        let Some(bundle) = &app.bundle else { return };
        if list.is_empty() {
            return;
        }
        self.apps.insert(bundle.clone(), (when, list));
        self.verified.insert(bundle.clone());
        if let Some(identity) = MenuIdentity::at(Path::new(&app.path)) {
            self.identities.insert(bundle.clone(), identity);
        } else {
            self.identities.remove(bundle);
        }
    }
}

pub fn load_cache() -> MenuCache {
    load_cache_at(&cache_path()).unwrap_or_default()
}

fn load_cache_at(path: &Path) -> std::io::Result<MenuCache> {
    match std::fs::read(path) {
        Ok(b) => {
            let mut cache: MenuCache = serde_json::from_slice(&b).map_err(std::io::Error::other)?;
            if cache.version == 2 {
                // Version 2 did not record whether a read was partial. Keep those rows as fallback evidence.
                cache.verified.clear();
                for row in cache.apps.values_mut().flat_map(|(_, rows)| rows) {
                    row.retained_menu = true;
                }
                cache.version = CACHE_VERSION;
            }
            Ok(if cache.version == CACHE_VERSION { cache } else { MenuCache::default() })
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(MenuCache::default()),
        Err(e) => Err(e),
    }
}

/// Resolve a single non-transient installed `AppInfo` from its bundle id and path without
/// scanning every application folder.
pub fn installed_app_at(bundle: &str, path: &str) -> Option<AppInfo> {
    let canon = std::fs::canonicalize(path).ok()?;
    if transient_bundle(&canon, Path::new("/Volumes")) {
        return None;
    }
    let info = read_plist(&canon.join("Contents/Info.plist"))?;
    let d = info.as_dictionary()?;
    let id = d.get("CFBundleIdentifier").and_then(plist::Value::as_string)?;
    if id != bundle {
        return None;
    }
    let name = d
        .get("CFBundleDisplayName")
        .or_else(|| d.get("CFBundleName"))
        .and_then(plist::Value::as_string)
        .filter(|n| !n.is_empty())
        .map(String::from)
        .unwrap_or_else(|| canon.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default());
    Some(AppInfo {
        name,
        bundle: Some(bundle.to_owned()),
        path: canon.to_string_lossy().into_owned(),
        ..Default::default()
    })
}

/// Keep one app's live menus using a known `AppInfo` without rescanning `installed_apps()`.
pub fn remember_menus_for_app(app: &AppInfo, list: Vec<Shortcut>, complete: bool) {
    update_menu_cache(|cache| {
        if complete {
            cache.remember(app, now_secs(), list);
        } else {
            cache.remember_partial(app, now_secs(), list);
        }
    });
}

/// Keep one app's live menus so the app stays listed after it quits.
pub fn remember_menus(bundle: &str, list: Vec<Shortcut>, complete: bool) {
    let apps = installed_apps();
    let Some(app) = apps.iter().find(|a| a.bundle.as_deref() == Some(bundle)) else {
        crate::hotkey::log(&format!("remember_menus: skipped unmatched bundle {bundle}"));
        return;
    };
    remember_menus_for_app(app, list, complete);
}

pub fn update_menu_cache(change: impl FnOnce(&mut MenuCache)) {
    if let Err(e) = update_menu_cache_at(&cache_path(), change) {
        crate::hotkey::log(&format!("Could not save remembered menus: {e}"));
    }
}

fn update_menu_cache_at(path: &Path, change: impl FnOnce(&mut MenuCache)) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let lock = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path.with_extension("lock"))?;
    lock.lock()?;
    let mut cache = load_cache_at(path)?;
    cache.version = CACHE_VERSION;
    change(&mut cache);
    let bytes = serde_json::to_vec(&cache).map_err(std::io::Error::other)?;
    write_atomic(path, &bytes)
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[cfg(test)]
mod menu_cache_tests {
    use super::*;

    struct TempCache(PathBuf);

    impl TempCache {
        fn new() -> Self {
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("keyclash-cache-{}-{id}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> PathBuf { self.0.join("menus.json") }

        fn app(&self, version: &str) -> AppInfo {
            let path = self.0.join("Test.app");
            std::fs::create_dir_all(path.join("Contents")).unwrap();
            let mut d = plist::Dictionary::new();
            d.insert("CFBundleVersion".into(), plist::Value::String(version.into()));
            plist::Value::Dictionary(d).to_file_xml(path.join("Contents/Info.plist")).unwrap();
            AppInfo { name: "Test".into(), bundle: Some("test.app".into()), path: path.to_string_lossy().into_owned(), ..Default::default() }
        }
    }

    impl Drop for TempCache {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
    }

    #[test]
    fn concurrent_menu_updates_keep_every_app() {
        let temp = TempCache::new();
        let gate = std::sync::Arc::new(std::sync::Barrier::new(8));
        std::thread::scope(|scope| {
            for i in 0..8 {
                let gate = gate.clone();
                let path = temp.path();
                scope.spawn(move || {
                    gate.wait();
                    update_menu_cache_at(&path, |cache| {
                        std::thread::yield_now();
                        cache.apps.insert(format!("app.{i}"), (i, vec![]));
                    }).unwrap();
                    // An unlocked reader must always see a complete JSON file.
                    let read = load_cache_at(&path).unwrap();
                    assert!(read.apps.contains_key(&format!("app.{i}")));
                });
            }
        });
        assert_eq!(load_cache_at(&temp.path()).unwrap().apps.len(), 8);
    }

    #[test]
    fn unreadable_cache_is_not_replaced_by_an_empty_update() {
        let temp = TempCache::new();
        std::fs::write(temp.path(), b"incomplete JSON").unwrap();
        assert!(update_menu_cache_at(&temp.path(), |_| {}).is_err());
        assert_eq!(std::fs::read(temp.path()).unwrap(), b"incomplete JSON");
    }

    #[test]
    fn only_the_same_installed_app_version_reuses_menus() {
        let temp = TempCache::new();
        let app = temp.app("1");
        let mut cache = MenuCache::default();
        cache.remember(&app, 7, vec![Shortcut::new("Test", "Action", Trigger::combo(CMD, "K"), Scope::App, Origin::LiveMenu)]);
        assert_eq!(cache.menus_for(&app).unwrap().1.len(), 1);
        temp.app("2");
        assert!(cache.menus_for(&app).is_none());
        // Old records remain stored, but cannot override this app version's menu files.
        assert_eq!(cache.apps.len(), 1);
        let absent = AppInfo { path: temp.0.join("Removed.app").to_string_lossy().into_owned(), ..app };
        assert!(cache.menus_for(&absent).is_none());
    }

    #[test]
    fn legacy_menus_need_validation_before_reuse() {
        let temp = TempCache::new();
        let app = temp.app("1");
        let mut cache = MenuCache::default();
        let row = Shortcut::new("Test", "Save", Trigger::combo(CMD, "S"), Scope::App, Origin::LiveMenu)
            .bundle(app.bundle.as_deref());
        cache.remember(&app, 7, vec![row]);
        cache.version = 2;
        std::fs::write(temp.path(), serde_json::to_vec(&cache).unwrap()).unwrap();

        let migrated = load_cache_at(&temp.path()).unwrap();
        assert_eq!(migrated.version, CACHE_VERSION);
        assert!(!migrated.is_verified(app.bundle.as_deref().unwrap()));
        assert!(migrated.menus_for(&app).unwrap().1[0].retained_menu);
    }
    #[test]
    fn incomplete_reads_add_observations_without_erasing_known_menus() {
        let temp = TempCache::new();
        let app = temp.app("1");
        let item = |action| Shortcut::new("Test", action, Trigger::combo(CMD, "K"), Scope::App, Origin::LiveMenu)
            .bundle(app.bundle.as_deref());
        let mut cache = MenuCache::default();
        cache.remember(&app, 7, vec![item("Save"), item("Find")]);
        cache.remember_partial(&app, 8, vec![]);
        cache.remember_partial(&app, 9, vec![item("Save"), item("Print")]);
        let (when, rows) = cache.menus_for(&app).unwrap();
        assert_eq!(when, 7);
        assert_eq!(rows.iter().map(|row| row.action.as_str()).collect::<Vec<_>>(), ["Find", "Save", "Print"]);
        assert!(rows[0].retained_menu);
        assert!(rows[1..].iter().all(|row| !row.retained_menu && !row.estimated));
        assert!(cache.is_verified(app.bundle.as_deref().unwrap()));
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_file(path: &Path, contents: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    #[test]
    fn only_installed_app_bundles_own_shortcuts() {
        use std::os::unix::fs::symlink;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let apps = root.join("Applications");
        std::fs::create_dir(&apps).unwrap();
        for (i, dir) in ["opt/homebrew/Caskroom/editor/1.0", "usr/local/Caskroom/tool/2",
            ".Trash", "Library/Developer/Xcode/DerivedData", "Volumes/Installer",
            ".MobileBackups", "Backups.backupdb"].iter().enumerate()
        {
            let bundle = root.join(dir).join("Tool.app");
            fixture_file(&bundle.join("Contents/MacOS/Tool"), "");
            plist::Value::Dictionary(dict(vec![("CFBundleIdentifier", format!("fixture.{i}").into())]))
                .to_file_xml(bundle.join("Contents/Info.plist")).unwrap();
            symlink(&bundle, apps.join(format!("Link{i}.app"))).unwrap();
        }
        let hidden = apps.join(".Hidden.app");
        fixture_file(&hidden.join("Contents/MacOS/Hidden"), "");
        plist::Value::Dictionary(dict(vec![("CFBundleIdentifier", "fixture.hidden".into())]))
            .to_file_xml(hidden.join("Contents/Info.plist")).unwrap();
        symlink(root.join("Gone.app"), apps.join("Broken.app")).unwrap();
        fixture_file(&apps.join("NoPlist.app/Contents/MacOS/Bin"), "");
        fixture_file(&apps.join("NoBinary.app/Contents/Info.plist"), "");
        plist::Value::Dictionary(dict(vec![("CFBundleIdentifier", "fixture.nobinary".into())]))
            .to_file_xml(apps.join("NoBinary.app/Contents/Info.plist")).unwrap();
        let found = installed_apps_at([apps], &root.join("Volumes"));
        let ids: BTreeSet<_> = found.iter().filter_map(|a| a.bundle.as_deref()).collect();
        assert_eq!(ids, BTreeSet::from(["fixture.0", "fixture.1"]));
    }

    #[test]
    fn installed_apps_require_the_declared_executable() {
        let root = tempfile::tempdir().unwrap();
        for (name, declared, file) in [
            ("Declared", Some("Tool"), "Tool"),
            ("Missing", Some("Tool"), "Helper"),
            ("Undeclared", None, "Tool"),
            ("HiddenOnly", None, ".DS_Store"),
        ] {
            let contents = root.path().join(format!("{name}.app/Contents"));
            fixture_file(&contents.join("MacOS").join(file), "");
            let mut info = dict(vec![("CFBundleIdentifier", name.into())]);
            if let Some(executable) = declared {
                info.insert("CFBundleExecutable".into(), executable.into());
            }
            plist::Value::Dictionary(info).to_file_xml(contents.join("Info.plist")).unwrap();
        }
        let found = installed_apps_at([root.path().to_path_buf()], Path::new("/Volumes"));
        let ids: BTreeSet<_> = found.iter().filter_map(|app| app.bundle.as_deref()).collect();
        assert_eq!(ids, BTreeSet::from(["Declared", "Undeclared"]));
    }

    #[test]
    fn coreservices_agents_are_discovered_by_their_own_menu_preferences() {
        let root = tempfile::tempdir().unwrap();
        let agent = root.path().join("CoreServices/Agent.app");
        fixture_file(&agent.join("Contents/MacOS/Agent"), "");
        plist::Value::Dictionary(dict(vec![("CFBundleIdentifier", "com.apple.fixture-agent".into())]))
            .to_file_xml(agent.join("Contents/Info.plist")).unwrap();
        let prefs = root.path().join("Preferences");
        std::fs::create_dir(&prefs).unwrap();
        let settings = plist::Value::Dictionary(dict(vec![("NSUserKeyEquivalents",
            plist::Value::Dictionary(dict(vec![("Capture", "^$g".into())])))]));
        settings.to_file_xml(prefs.join("com.apple.other-agent.plist")).unwrap();
        assert!(!has_menu_preferences(&agent, &prefs));
        settings.to_file_xml(prefs.join("com.apple.fixture-agent.plist")).unwrap();
        assert!(has_menu_preferences(&agent, &prefs));
        let apps = installed_apps_at([agent], Path::new("/Volumes"));
        let (rows, _) = settings_shortcuts_at(&apps, &prefs);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].owner(), "com.apple.fixture-agent");
    }

    #[test]
    fn luau_supersedes_both_omniwm_toml_reader_and_writer() {
        let home = tempfile::tempdir().unwrap();
        let xdg = home.path().join("custom-xdg");
        let toml = xdg.join("omniwm/settings.toml");
        fixture_file(&toml, "[[hotkeys]]\nid = \"focusLeft\"\nbinding = \"Option+H\"\n");
        let app = AppInfo { bundle: Some(crate::remap::OMNIWM.into()), ..Default::default() };
        let read = || tool_config_shortcuts(std::slice::from_ref(&app), home.path(), &xdg);
        let rows = read();
        assert_eq!(rows.len(), 1);
        let menus = crate::remap::MenuAccess::new(&[]);
        let propose = || crate::remap::propose(&rows[0], "fixture", &Trigger::combo(OPT, "J"), &menus);
        assert!(matches!(propose().unwrap().change, crate::remap::Change::File { after, .. } if after.contains("Option+J")));
        fixture_file(&toml.with_file_name("settings.luau"), "");
        assert!(read().is_empty());
        assert!(propose().unwrap_err().contains("settings.luau"));
        assert!(crate::remap::writer_for(&rows[0], &menus).unwrap_err().contains("settings.luau"));
    }

    #[test]
    fn only_live_json_settings_of_the_installed_bundle_are_read() {
        let library = tempfile::tempdir().unwrap();
        let dir = library.path().join("Application Support/Todoist");
        for (name, key) in [("settings.json", "Alt+Space"), ("backup.json", "Cmd+B"), ("settings.old.json", "Cmd+O")] {
            fixture_file(&dir.join(name), &serde_json::json!({"global_shortcuts":{"quick_add":key}}).to_string());
        }
        let app = |id: &str| AppInfo { name: "Todoist".into(), bundle: Some(id.into()), ..Default::default() };
        assert!(json_settings_hotkeys_at(&[app("other.id")], library.path()).is_empty());
        let rows = json_settings_hotkeys_at(&[app("other.id"), app("com.todoist.mac.Todoist")], library.path());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].trigger, Trigger::combo(OPT, "Space"));
        assert_eq!(rows[0].owner(), "com.todoist.mac.Todoist");
    }

    #[test]
    fn nested_carbon_shortcuts_and_onepassword_group_settings() {
        let json = r#"{"combo":{"_0":{"carbonModifiers":2048,"carbonKeyCode":49}}}"#;
        assert_eq!(hotkey_in_value(&json.into()), Some(Trigger::combo(OPT, "Space")));
        let library = tempfile::tempdir().unwrap();
        let fixtures: serde_json::Value = serde_json::from_str(include_str!("../tests/fixtures/app-shortcut-settings.json")).unwrap();
        fixture_file(&library.path().join(ONE_PASSWORD_SETTINGS), &fixtures["1Password"].to_string());
        let app = AppInfo { name: "1Password".into(), bundle: Some(ONE_PASSWORD.into()), ..Default::default() };
        assert!(json_settings_hotkeys_at(&[], library.path()).is_empty());
        let rows = json_settings_hotkeys_at(&[app], library.path());
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().any(|s| s.action == "Quick Access" && s.trigger == Trigger::combo(OPT | CMD, "\\")));
        assert!(rows.iter().all(|s| s.scope == Scope::Global && !s.detail.contains("Cmd")));
        assert!(!serde_json::to_string(&rows).unwrap().contains("FixturePrivate"));
        fixture_file(&library.path().join("Application Support/Claude/claude_desktop_config.json"), &fixtures["Claude"].to_string());
        let claude = AppInfo { name: "Claude".into(), bundle: Some("com.anthropic.claudefordesktop".into()), ..Default::default() };
        let rows = json_settings_hotkeys_at(&[claude], library.path());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].trigger, Trigger::combo(CTRL | SHIFT, "Space"));
        assert!(!serde_json::to_string(&rows).unwrap().contains("fixturePrivateSetting"));
    }

    #[test]
    fn editor_jsonc_preserves_literals_and_global_scope() {
        let home = tempfile::tempdir().unwrap();
        fixture_file(&home.path().join("Library/Application Support/Code/User/keybindings.json"), r#"[
            /* both */ {"key":"cmd+j", // line
             "command":"http://example.test/a/*b*/\"//", "systemWide":true,  /* trailing */
            },
            {"key":"cmd+p","command":"print",},
          ]"#);
        let app = AppInfo { bundle: Some("com.microsoft.VSCode".into()), ..Default::default() };
        let rows = editor_keybindings(&[app], home.path());
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].action, "http://example.test/a/*b*/\"//");
        assert_eq!((rows[0].scope, rows[1].scope), (Scope::Global, Scope::App));
    }

    #[test]
    fn modifier_sources_match_only_intersecting_physical_inputs() {
        let home = tempfile::tempdir().unwrap();
        let make_karabiner = |mandatory: &[&str], optional: &[&str]| {
            let from = serde_json::json!({"key_code":"j","modifiers":{"mandatory":mandatory,"optional":optional}});
            let rules = serde_json::json!([{"description":"Remap","manipulators":[{"from":from}]}]);
            let cfg = serde_json::json!({"profiles":[{"selected":true,"complex_modifications":{"rules":rules}}]});
            fixture_file(&home.path().join(".config/karabiner/karabiner.json"), &cfg.to_string());
            karabiner(home.path()).remove(0)
        };
        let skhd = |binding: &str| skhd_config(&format!("{binding} - j : go"), Path::new("skhdrc")).remove(0);
        let clash = |a, b| crate::conflicts::find(&[a,b]).iter().any(|c| c.kind == crate::conflicts::Kind::Clash);
        let left = skhd("lcmd");
        let right = make_karabiner(&["right_command"], &[]);
        assert!(!clash(left.clone(), right.clone()));
        assert!(clash(skhd("cmd"), right.clone()));
        let any = make_karabiner(&[], &["any"]);
        let ctrl = skhd("ctrl");
        assert!(clash(any.clone(), ctrl.clone()));
        assert!(crate::fix::used_triggers(&[any.clone()]).contains(&ctrl.trigger));
        assert!(LookupQuery::Shortcut(ctrl.trigger.clone()).matches_shortcut(&any));
        let optional = make_karabiner(&[], &["left_command"]);
        assert!(clash(optional.clone(), left.clone()));
        assert!(!clash(optional.clone(), skhd("rcmd")));
        assert!(!clash(optional, ctrl));
        fixture_file(&home.path().join("Library/Application Support/Wispr Flow/config.json"),
            r#"{"prefs":{"user":{"shortcuts":{"54+38":"ptt"}}}}"#);
        let wispr = wispr_flow(home.path()).remove(0);
        assert!(!clash(left, wispr.clone()));
        assert!(clash(right, wispr));
    }

    #[test]
    fn installed_apps_ignore_hidden_updater_directories() {
        let root = tempfile::tempdir().unwrap();
        for (path, bundle) in [
            ("Tools/Editor.app", "org.example.Editor"),
            (".keyclash-update-123/Old Editor.app", "org.example.RemovedEditor"),
        ] {
            let contents = root.path().join(path).join("Contents");
            std::fs::create_dir_all(contents.join("MacOS")).unwrap();
            std::fs::write(contents.join("MacOS/Editor"), "").unwrap();
            plist::Value::Dictionary(dict(vec![("CFBundleIdentifier", bundle.into())]))
                .to_file_xml(contents.join("Info.plist")).unwrap();
        }
        let apps = installed_apps_at([root.path().to_owned()], Path::new("/Volumes"));
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].bundle.as_deref(), Some("org.example.Editor"));
    }

    #[test]
    fn tool_configs_only_contribute_shortcuts_for_their_installed_owner() {
        let home = tempfile::tempdir().unwrap();
        let bindings = r#"[{"key":"cmd+f","command":"find"}]"#;
        let fixtures = [
            (crate::remap::AEROSPACE, ".config/aerospace/aerospace.toml", "[mode.main.binding]\nalt-left = 'focus left'"),
            (crate::remap::OMNIWM, ".config/omniwm/settings.toml", "[[hotkeys]]\nid = 'focusLeft'\nbinding = 'Option+Left Arrow'"),
            (KARABINER, ".config/karabiner/karabiner.json", r#"{"profiles":[{"selected":true,"simple_modifications":[{"from":{"key_code":"a"},"to":[{"key_code":"b"}]}]}]}"#),
            (WISPR_FLOW, "Library/Application Support/Wispr Flow/config.json", r#"{"prefs":{"user":{"shortcuts":{"55+59":"ptt"}}}}"#),
            ("com.todesktop.230313mzl4w4u92", "Library/Application Support/Cursor/User/keybindings.json", bindings),
            ("com.microsoft.VSCode", "Library/Application Support/Code/User/keybindings.json", bindings),
            ("com.exafunction.windsurf", "Library/Application Support/Windsurf/User/keybindings.json", bindings),
        ];
        for (_, file, contents) in fixtures {
            let path = home.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
        // A similarly named helper is not the owner.
        let helper = AppInfo { name: "AeroSpace Helper".into(), bundle: Some("example.helper".into()), ..Default::default() };
        assert!(tool_config_shortcuts(&[helper], home.path(), &home.path().join(".config")).is_empty());
        for (owner, _, _) in fixtures {
            let app = AppInfo { name: "Renamed app".into(), bundle: Some(owner.to_ascii_lowercase()), ..Default::default() };
            let rows = tool_config_shortcuts(&[app], home.path(), &home.path().join(".config"));
            assert_eq!(rows.len(), 1, "{owner}");
            assert_eq!(rows[0].owner(), owner);
        }
        for (variant, owner) in [
            ("bobko.aerospace.debug", crate::remap::AEROSPACE),
            ("com.barut.OmniWM.dev", crate::remap::OMNIWM),
            ("org.pqrs.Karabiner-Elements.Preferences", KARABINER),
        ] {
            let app = AppInfo { bundle: Some(variant.into()), ..Default::default() };
            let rows = tool_config_shortcuts(&[app], home.path(), &home.path().join(".config"));
            assert_eq!(rows.len(), 1, "{variant}");
            assert_eq!(rows[0].owner(), owner);
        }
    }

    #[test]
    fn disabled_karabiner_rules_and_omniwm_hotkeys_are_skipped() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join(".config");
        std::fs::create_dir_all(config.join("omniwm")).unwrap();
        std::fs::write(config.join("omniwm/settings.toml"),
            "[general]\nhotkeysEnabled = false\n[[hotkeys]]\nid='focusLeft'\nbinding='Option+Left Arrow'").unwrap();
        assert!(omniwm(&config).is_empty());
        std::fs::create_dir_all(config.join("karabiner")).unwrap();
        let manipulator = serde_json::json!({"from":{"key_code":"a"}});
        let rules = serde_json::json!([
            {"enabled":false, "description":"Off", "manipulators":[manipulator]},
            {"description":"On by default", "manipulators":[manipulator]}
        ]);
        let profile = serde_json::json!({"profiles":[{"selected":true,"complex_modifications":{"rules":rules}}]});
        std::fs::write(config.join("karabiner/karabiner.json"), profile.to_string()).unwrap();
        let rows = karabiner(root.path());
        assert_eq!(rows.iter().map(|r| r.action.as_str()).collect::<Vec<_>>(), ["On by default"]);
    }

    #[test]
    fn karabiner_imports_manipulators_with_optional_caps_lock() {
        let home = tempfile::tempdir().unwrap();
        fixture_file(&home.path().join(".config/karabiner/karabiner.json"), r#"{
            "profiles": [{
                "selected": true,
                "complex_modifications": {"rules": [{
                    "description": "Remap",
                    "manipulators": [{
                        "type": "basic",
                        "from": {"key_code": "j", "modifiers": {
                            "mandatory": ["left_command"], "optional": ["caps_lock"]
                        }},
                        "to": [{"key_code": "k"}]
                    }]
                }]}
            }]
        }"#);
        let rows = karabiner(home.path());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].trigger, Trigger::combo(CMD, crate::layout::key_on("J")));
        assert_eq!(rows[0].modifiers, ModifierConstraints { left: CMD, ..Default::default() });
    }

    #[test]
    fn daemon_liveness_and_skhd_pass_through_control_blocking() {
        use crate::conflicts::{Kind, find, idle_tool};
        let mut scan = crate::scan::ScanResult::default();
        let mut rows = skhd_config("cmd - a -> : observe", Path::new("skhdrc"));
        let skhd = &rows[0];
        assert!(skhd.passthrough && idle_tool(skhd, &scan.not_running()));
        scan.running_helpers.insert(helper_id("/opt/homebrew/bin/skhd").unwrap().into());
        assert!(!idle_tool(skhd, &scan.not_running()));
        let key = skhd.trigger.clone();
        rows.push(Shortcut::new("Editor", "Select all", key.clone(), Scope::App, Origin::LiveMenu));
        assert!(find(&rows).iter().all(|c| c.kind != Kind::Blocks));
        let remap = Shortcut::new("Karabiner", "Remap", key.clone(), Scope::Global, Origin::KeyRemap)
            .bundle(Some(KARABINER)).registered_by(KARABINER_DAEMON);
        assert!(idle_tool(&remap, &scan.not_running()));
        for daemon in ["karabiner_grabber", "karabiner_console_user_server"] {
            scan.running_helpers = HashSet::from([helper_id(daemon).unwrap().to_owned()]);
            assert!(!idle_tool(&remap, &scan.not_running()));
        }
        let aero = Shortcut::new("AeroSpace", "Move", key, Scope::Global, Origin::ConfigFile).bundle(Some(crate::remap::AEROSPACE));
        scan.apps.push(AppInfo { bundle: Some("bobko.aerospace.debug".into()), ..Default::default() });
        assert!(idle_tool(&aero, &scan.not_running()));
        scan.apps[0].running = true;
        assert!(!idle_tool(&aero, &scan.not_running()));
    }

    #[test]
    fn aerospace_probes_only_explicit_disabled_responses_with_a_deadline() {
        use std::{os::unix::fs::PermissionsExt, time::{Duration, Instant}};
        let root = tempfile::tempdir().unwrap();
        let cli = root.path().join("aerospace");
        let probe = |reply: &str| {
            std::fs::write(&cli, format!("#!/bin/sh\n[ \"$*\" = 'list-modes --current' ] || exit 1\n{reply}")).unwrap();
            std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
            aerospace_disabled_at(&cli, Duration::from_millis(180))
        };
        assert!(probe("echo 'AeroSpace server is disabled' >&2; exit 2"));
        assert!(!probe("echo main; exit 0"));
        assert!(!probe("echo 'connection unavailable' >&2; exit 2"));
        let start = Instant::now();
        assert!(!probe("exec /bin/sleep 5"));
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn skhd_config_requires_an_executable_even_with_a_leftover_link() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let home = tempfile::tempdir().unwrap();
        let dir = home.path();
        std::fs::write(dir.join(".skhdrc"), "alt - h : focus_left").unwrap();
        let scan = || skhd_at(dir, &dir.join(".config"), std::iter::once(dir.to_owned()));
        symlink(dir.join("daemon"), dir.join("skhd")).unwrap();
        assert!(scan().is_empty());
        std::fs::write(dir.join("daemon"), "").unwrap();
        std::fs::set_permissions(dir.join("daemon"), std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(scan().is_empty());
        std::fs::set_permissions(dir.join("daemon"), std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(scan()[0].action, "focus_left");
    }

    #[test]
    fn preferences_and_containers_need_an_owner_but_global_menu_overrides_do_not() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let domain = "org.example.KeyclashFixture";
        let app = AppInfo { name: "Fixture".into(), bundle: Some(domain.into()), ..Default::default() };
        let filename = format!("{domain}.plist");
        let container = root.join(domain).join("Data/Library/Preferences");
        std::fs::create_dir_all(&container).unwrap();
        let prefs = plist::Value::Dictionary(dict(vec![
            ("hotkeyKeyCode", 5.into()), ("hotkeyModifiers", 768.into()),
        ]));
        prefs.to_file_xml(root.join(&filename)).unwrap();
        prefs.to_file_xml(container.join(&filename)).unwrap();
        let menu_overrides = plist::Value::Dictionary(dict(vec![("NSUserKeyEquivalents",
            plist::Value::Dictionary(dict(vec![("Print", "@p".into())])))]));
        menu_overrides.to_file_xml(root.join(".GlobalPreferences.plist")).unwrap();
        menu_overrides.to_file_xml(root.join("com.apple.Preview.plist")).unwrap();

        let flat = |apps: &[AppInfo]| settings_shortcuts_at(apps, root).0;
        let sandbox = |apps: &[AppInfo]| container_settings_at(apps, &HashSet::new(), root).0;
        let unowned = flat(&[]);
        assert_eq!(unowned.len(), 1);
        assert_eq!(unowned[0].owner(), "*");
        let preview = AppInfo { name: "Preview".into(), bundle: Some("com.apple.Preview".into()), ..Default::default() };
        let installed = flat(&[preview]);
        for owner in ["*", "com.apple.Preview"] {
            let row = installed.iter().find(|row| row.owner() == owner).unwrap();
            assert_eq!(row.action, "Print");
            assert_eq!(row.trigger, Trigger::combo(CMD, "P"));
        }
        assert!(sandbox(&[]).is_empty());
        let mixed_case_app = AppInfo { bundle: Some("org.Example.keyclashFixture".into()), ..app.clone() };
        for rows in [flat(&[mixed_case_app]), sandbox(&[app])] {
            assert!(rows.iter().any(|row| row.owner() == domain && row.app == "Fixture" && row.scope == Scope::Global));
        }
    }

    #[test]
    fn services_reader_reports_enabled_shortcuts_and_their_providers() {
        let apps = [AppInfo { name: "Tools Extension".into(), bundle: Some("com.example.tools_ext".into()), ..Default::default() }];
        let service_dir = tempfile::tempdir().unwrap();
        let contents = service_dir.path().join("Example Tools.service/Contents");
        std::fs::create_dir_all(&contents).unwrap();
        plist::Value::Dictionary(dict(vec![("CFBundleIdentifier", "com.example.serviceprovider".into())]))
            .to_file_xml(contents.join("Info.plist")).unwrap();
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pbs-services.plist");
        let (shortcuts, note) = services_shortcuts_at(&apps, &fixture, &[service_dir.path()]);
        assert!(note.ok);
        let mut actions: Vec<_> = shortcuts.iter().map(|s| s.action.as_str()).collect();
        actions.sort_unstable();
        assert_eq!(actions, [
            "Convert - Sample Quick Action",
            "Enabled Presentation Mode",
            "Legacy Integer Fallback",
            "Search man Page Index in Terminal",
            "Services Only",
            "Unsigned Presentation Flag",
            "Use Default Visibility",
        ]);
        assert_eq!(shortcuts.len(), note.count);
        assert!(note.status.contains("NSServicesStatus"));
        assert!(shortcuts.iter().all(|s| s.enabled && s.scope == Scope::Global
            && s.origin == Origin::SystemSettings && s.detail == SERVICES_DETAIL));

        let find = |action| shortcuts.iter().find(|s| s.action == action).unwrap();
        let terminal = find("Search man Page Index in Terminal");
        assert_eq!(terminal.app, "Terminal");
        assert_eq!(terminal.bundle.as_deref(), Some("com.apple.Terminal"));
        assert_eq!(terminal.trigger, Trigger::combo(CMD | SHIFT, "A"));

        let services_only = find("Services Only");
        assert_eq!(services_only.app, "ServiceProvider");
        assert_eq!(services_only.bundle.as_deref(), Some("com.example.ServiceProvider"));
        assert_eq!(services_only.trigger, Trigger::combo(CMD | SHIFT | OPT | CTRL, "K"));

        let context_only = find("Convert - Sample Quick Action");
        assert_eq!(context_only.app, "macOS Services");
        assert_eq!(context_only.bundle, None);
        assert_eq!(context_only.trigger, Trigger::combo(CMD | OPT | CTRL, "Q"));
        assert_eq!(find("Use Default Visibility").trigger, Trigger::combo(CMD | SHIFT, "B"));

        let modern = find("Enabled Presentation Mode");
        assert_eq!(modern.app, "Tools Extension");
        assert_eq!(modern.bundle.as_deref(), Some("com.example.Tools_Ext"));

        let workflow = find("Unsigned Presentation Flag");
        assert_eq!(workflow.app, "macOS Services");
        assert_eq!(workflow.bundle, None);

        let (without_providers, note) = services_shortcuts_at(&[], &fixture, &[]);
        assert!(note.ok);
        assert_eq!(note.count, 4);
        assert!(!without_providers.iter().any(|s| {
            matches!(s.bundle.as_deref(), Some("com.example.Tools_Ext" | "com.example.ServiceProvider"))
        }));
    }

    #[test]
    fn services_custom_filter_uses_the_saved_key_equivalent() {
        let name = "com.apple.Terminal - Search man Page Index in Terminal - searchManPages";
        let mut entry = plist::Dictionary::new();
        entry.insert("enabled_services_menu".into(), plist::Value::Boolean(true));
        let standalone = HashSet::new();

        // Visibility settings alone do not turn the declared default into a custom shortcut.
        assert!(service_shortcut(&[], &standalone, name, &entry).is_none());

        // An explicit assignment counts even if it uses the same keys as the declared default.
        entry.insert("key_equivalent".into(), plist::Value::String("@$a".into()));
        let shortcut = service_shortcut(&[], &standalone, name, &entry).unwrap();
        assert_eq!(shortcut.trigger, Trigger::combo(CMD | SHIFT, "A"));
        assert!(shortcut.is_custom());
    }

    #[test]
    fn services_reader_notes_an_absent_plist() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pbs-missing.plist");
        let (shortcuts, note) = services_shortcuts_at(&[], &fixture, &[]);
        assert!(shortcuts.is_empty());
        assert_eq!(note.count, 0);
        assert!(note.ok);
        assert_eq!(note.status, "No pbs.plist settings file");
    }

    #[test]
    fn spaceman_imports_versioned_global_hotkeys() {
        let empty = BTreeSet::new();
        let shortcuts = spaceman_defaults("Spaceman", "0.3.2", &empty, None);
        assert_eq!(shortcuts.len(), 34);
        assert!(shortcuts.iter().all(|s| s.owner() == SPACEMAN && s.scope == Scope::Global && s.estimated));
        assert!(shortcuts.iter().any(|s| s.action == "Switch to workspace 10" && s.trigger == Trigger::combo(OPT, "0")));
        assert!(shortcuts.iter().any(|s| s.action == "Previous workspace on this display" && s.trigger == Trigger::combo(OPT, "Tab")));
        let shortcuts = spaceman_defaults("Spaceman", "0.3.3", &empty, None);
        assert_eq!(shortcuts.len(), 36);
        assert!(shortcuts.iter().any(|s| s.action == "Toggle floating window" && s.trigger == Trigger::combo(OPT | SHIFT, "Space")));
        assert!(shortcuts.iter().any(|s| s.action == "Move workspace to next display" && s.trigger == Trigger::combo(OPT | SHIFT, "Tab")));
        assert!(spaceman_defaults("Spaceman", "0.4.0", &empty, None).is_empty());
        assert!(spaceman_hotkeys(&[]).is_none());
    }

    #[test]
    fn spaceman_named_workspaces_override_direction_and_fullscreen_hotkeys() {
        let config = r#"
            version = 1
            [[workspaces]]
            workspace = "h"
            monitor = "main"
            [[rules]]
            action = "route"
            bundle_id = "example.app"
            workspace = "F"
        "#;
        let state = r#"{"active":[["Main", "C"],["Secondary", 6]],"previous":[["Main", "J"]]}"#;
        let named = spaceman_named_workspaces(Some(config), Some(state));
        assert_eq!(named, BTreeSet::from(['C', 'F', 'H', 'J']));
        let shortcuts = spaceman_defaults("Spaceman", "0.3.2", &named, None);
        assert!(shortcuts.iter().any(|s| s.action == "Switch to workspace H" && s.trigger == Trigger::combo(OPT, "H")));
        assert!(shortcuts.iter().any(|s| s.action == "Move window to workspace F" && s.trigger == Trigger::combo(OPT | SHIFT, "F")));
        assert!(shortcuts.iter().all(|s| !matches!(s.action.as_str(), "Focus left" | "Move tile down" | "Toggle fullscreen layout")));
    }

    #[test]
    fn spaceman_uses_the_physical_punctuation_fallback_when_a_chord_overlaps() {
        let layout = crate::layout::Layout {
            id: "test".into(), name: "test".into(),
            keys: HashMap::from([(26, "7".into()), (44, "△".into())]),
            shifted: HashMap::from([(26, "/".into())]),
        };
        let empty = BTreeSet::new();
        assert!(spaceman_defaults("Spaceman", "0.3.2", &empty, Some(&layout)).is_empty());
        let shortcuts = spaceman_defaults("Spaceman", "0.3.3", &empty, Some(&layout));
        assert!(shortcuts.iter().any(|s| s.action == "Move window to workspace 7" && s.trigger == Trigger::combo(OPT | SHIFT, "7")));
        assert!(shortcuts.iter().any(|s| s.action == "Flip the split" && s.trigger == Trigger::combo(OPT, "△")));
    }

    #[test]
    fn disabled_macshot_capture_does_not_block_redo() {
        // MacShot keeps the old capture chord after its settings show "None".
        let mut d = plist::Dictionary::new();
        for (key, value) in [("hotkeyKeyCode", 6), ("hotkeyModifiers", 768), ("hotkeyQuickCaptureKeyCode", 5), ("hotkeyQuickCaptureModifiers", 768)] {
            d.insert(key.into(), plist::Value::Integer(value.into()));
        }
        d.insert("hotkeyDisabled_1".into(), plist::Value::Boolean(true));
        d.insert("hotkeyDisabled_7".into(), plist::Value::Boolean(false));
        let settings = plist::Value::Dictionary(d);
        for domain in ["com.sw33tlie.macshot.macshot", "com.sw33tlie.macshot.offline"] {
            let mut shortcuts = shortcuts_in_domain(&[], domain, &settings, "test.plist");
            let redo = Trigger::combo(CMD | SHIFT, "Z");
            let quick_capture = Trigger::combo(CMD | SHIFT, "G");
            for app in ["Acrobat", "Automator"] {
                shortcuts.push(Shortcut::new(app, "Redo", redo.clone(), Scope::App, Origin::LiveMenu));
            }
            shortcuts.push(Shortcut::new("Finder", "Go to Folder", quick_capture.clone(), Scope::App, Origin::LiveMenu));
            let conflicts = crate::conflicts::find(&shortcuts);
            assert_eq!(conflicts.iter().find(|c| c.trigger == redo).unwrap().kind, crate::conflicts::Kind::Shared);
            assert_eq!(conflicts.iter().find(|c| c.trigger == quick_capture).unwrap().kind, crate::conflicts::Kind::Blocks);
            let capture = shortcuts.iter().find(|s| s.bundle.as_deref() == Some(domain) && s.trigger == redo).unwrap();
            assert_eq!(capture.action, "Capture Area");
            assert!(!capture.enabled);
            assert!(!capture.estimated);
            assert!(capture.detail.contains("turned off in MacShot"));
            let quick = shortcuts.iter().find(|s| s.bundle.as_deref() == Some(domain) && s.trigger == quick_capture).unwrap();
            assert_eq!(quick.action, "Quick Capture");
            assert!(quick.enabled);
            assert!(!quick.estimated);
        }
        // Another app can use the same key names with different slot numbers.
        let other = shortcuts_in_domain(&[], "test.other", &settings, "test.plist");
        assert!(other.iter().all(|s| s.enabled && s.estimated));
    }

    #[test]
    fn hotkeys_stored_as_two_values_are_found() {
        // macshot: key code 5 with Carbon modifiers 768 (Command + Shift). Key code 0 with 0 is an empty slot.
        let mut d = plist::Dictionary::new();
        for (k, n) in [("hotkeyQuickCaptureKeyCode", 5), ("hotkeyQuickCaptureModifiers", 768), ("hotkeyKeyCode", 6), ("hotkeyModifiers", 768), ("hotkeyRecordFullScreenKeyCode", 0), ("hotkeyRecordFullScreenModifiers", 0), ("windowKeyCode", 3)] {
            d.insert(k.to_string(), plist::Value::Integer(n.into()));
        }
        let mut found = paired_hotkeys(&d);
        found.sort();
        assert_eq!(found, vec![("hotkey".to_string(), Trigger::combo(CMD | SHIFT, "Z")), ("hotkeyQuickCapture".to_string(), Trigger::combo(CMD | SHIFT, "G"))]);
        assert_eq!(hotkey_name("hotkeyQuickCapture"), "Quick Capture");
        assert_eq!(hotkey_name("hotkey"), "Main hotkey");
        assert_eq!(hotkey_name("KeyboardShortcuts_toggleLauncher"), "Toggle Launcher");
    }

    #[test]
    fn json_hotkeys_reject_empty_slots_and_decode_both_flag_formats() {
        let read = |json: &str| hotkey_in_value(&plist::Value::String(json.into()));
        assert_eq!(read(r#"{"keyCode": 0, "modifiers": 0}"#), None);
        let command_a = Some(Trigger::combo(CMD, keycode_key(0).unwrap()));
        assert_eq!(read(r#"{"keyCode": 0, "modifiers": 1048576}"#), command_a);
        assert_eq!(read(r#"{"keyCode": 0, "modifiers": 256}"#), command_a);
        assert_eq!(read(r#"{"carbonKeyCode": 0, "carbonModifiers": 256}"#), command_a);
        assert_eq!(read(r#"{"keyCode": 122, "modifiers": 0}"#), Some(Trigger::combo(0, "F1")));
    }

    #[test]
    fn chatgpt_dictation_aliases_keep_the_configured_gesture() {
        for (key, mods) in [
            ("Left Option + Right Option", OPT), ("Double-Alt", OPT), ("left_alt+right_alt", OPT),
            ("leftcommand+rightcommand", CMD), ("leftcmd+rightcmd", CMD), ("leftmeta+rightmeta", CMD),
            ("DoubleControl", CTRL), ("Double-Ctrl", CTRL), ("LeftControl+RightControl", CTRL), ("left_ctrl+right_ctrl", CTRL),
            ("leftshift+rightshift", SHIFT),
        ] {
            assert_eq!(chatgpt_dictation_trigger(key, true), Some(Trigger::ModTap { mods, taps: 2 }), "{key}");
        }
        assert_eq!(chatgpt_dictation_trigger("Fn", true), Some(Trigger::ModHold { mods: FN }));
        assert_eq!(chatgpt_dictation_trigger("Ctrl+Fn", true), Some(Trigger::ModHold { mods: CTRL | FN }));
        assert_eq!(chatgpt_dictation_trigger("Right_Control", false), Some(Trigger::ModTap { mods: CTRL, taps: 1 }));
        assert_eq!(chatgpt_dictation_trigger("Control+Space", false), Some(Trigger::combo(CTRL, "Space")));
    }

    #[test]
    fn chatgpt_keymap_exposes_configured_dictation_actions_only() {
        let app = AppInfo { name: "ChatGPT".into(), bundle: Some("com.openai.codex".into()), ..Default::default() };
        let shortcuts = chatgpt_dictation_bindings(&app, r#"[
            {"command":"globalDictationHold","key":"LeftControl"},
            {"command":"globalDictationSingleTap","key":"RightOption"},
            {"command":"composer.toggleDictation","key":"Ctrl+D"}
        ]"#);
        assert_eq!(shortcuts.len(), 2);
        assert_eq!(shortcuts[0].action, "Hold to dictate");
        assert_eq!(shortcuts[0].trigger, Trigger::ModHold { mods: CTRL });
        assert_eq!(shortcuts[0].scope, Scope::Global);
        assert_eq!(shortcuts[0].bundle.as_deref(), Some("com.openai.codex"));
        assert_eq!(shortcuts[1].action, "Toggle dictation");
        assert_eq!(shortcuts[1].trigger, Trigger::ModTap { mods: OPT, taps: 1 });
        assert!(chatgpt_dictation_bindings(&app, r#"[
            {"command":"globalDictationHold","key":null},
            {"command":"globalDictationSingleTap","key":"unsupported hotkey"}
        ]"#).is_empty());
        assert!(chatgpt_dictation_bindings(&app, "{}").is_empty());
        let toggle = chatgpt_dictation_bindings(&app, r#"[
            {"command":"globalDictationHold","key":null},
            {"command":"globalDictationSingleTap","key":"RightControl"}
        ]"#);
        assert_eq!(toggle.len(), 1);
        assert_eq!(toggle[0].trigger, Trigger::ModTap { mods: CTRL, taps: 1 });
    }

    #[test]
    fn json_settings_hotkeys_are_found() {
        // Todoist settings.json and Claude claude_desktop_config.json, as stored on disk.
        let j: serde_json::Value = serde_json::from_str(
            r#"{"stay_in_tray": false,
                "global_shortcuts": {"activate": "Control+Cmd+T", "quick_add": "Alt+Space", "off": ""},
                "preferences": {"quickEntryDictationShortcut": {"accelerator": "Cmd+Shift+Alt+Space"}},
                "sendShortcut": "Enter",
                "title": "Cmd+K"}"#,
        )
        .unwrap();
        let found = hotkeys_in_json(&j);
        let keys: Vec<(String, Trigger)> = found.iter().map(|h| (h.path.join("."), h.trigger.clone())).collect();
        assert!(keys.contains(&("global_shortcuts.quick_add".into(), Trigger::combo(OPT, "Space"))));
        assert!(keys.contains(&("global_shortcuts.activate".into(), Trigger::combo(CTRL | CMD, "T"))));
        assert!(keys.contains(&("preferences.quickEntryDictationShortcut.accelerator".into(), Trigger::combo(CMD | SHIFT | OPT, "Space"))));
        // No modifier, an empty value, and a key name that does not say shortcut: all dropped.
        assert_eq!(found.len(), 3);

        let path = |s: &str| s.split('.').map(String::from).collect::<Vec<_>>();
        assert_eq!(json_hotkey_label("Todoist", &path("global_shortcuts.quick_add")), "Quick Add (new task)");
        assert_eq!(json_hotkey_label("Claude", &path("preferences.quickEntryDictationShortcut.accelerator")), "Quick Entry Dictation");
        assert_eq!(json_hotkey_label("Notion", &path("appState.preferences.quickSearchShortcut")), "Quick Search");
        assert!(json_path_is_system_wide(&path("global_shortcuts.quick_add")));
        assert!(json_path_is_system_wide(&path("appState.preferences.quickSearchShortcut")));
        assert!(!json_path_is_system_wide(&path("editor.sendShortcut")));
    }

    #[test]
    fn a_key_named_by_position_follows_the_layout() {
        let keys = [(14, "F"), (4, "M")];
        let l = crate::layout::Layout { id: "t".into(), name: "T".into(), keys: keys.into_iter().map(|(c, k)| (c, k.to_string())).collect(), shifted: HashMap::new() };
        // AeroSpace "alt-e" is the key at the US "E" place, which types F in this layout.
        assert_eq!(at_us_position(Trigger::combo(OPT, "E"), Some(&l)), Trigger::combo(OPT, "F"));
        assert_eq!(at_us_position(Trigger::combo(OPT, "H"), Some(&l)), Trigger::combo(OPT, "M"));
        // Arrow keys and unchanged keys stay.
        assert_eq!(at_us_position(Trigger::combo(OPT, "Left"), Some(&l)), Trigger::combo(OPT, "Left"));
        assert_eq!(at_us_position(Trigger::combo(OPT, "Q"), Some(&l)), Trigger::combo(OPT, "Q"));
        assert_eq!(at_us_position(Trigger::combo(OPT, "E"), None), Trigger::combo(OPT, "E"));
    }

    #[test]
    fn apps_with_one_display_name_get_their_file_names() {
        let app = |name: &str, bundle: &str, path: &str| AppInfo { name: name.into(), bundle: Some(bundle.into()), path: path.into(), ..Default::default() };
        let mut apps = vec![
            app("ChatGPT", "com.openai.codex", "/Applications/ChatGPT.app"),
            app("ChatGPT", "com.openai.chat", "/Applications/ChatGPT Classic.app"),
            app("Safari", "com.apple.Safari", "/Applications/Safari.app"),
            // The same app found twice keeps its display name.
            app("Notes", "com.apple.Notes", "/System/Applications/Notes.app"),
            app("Notes", "com.apple.Notes", "/Applications/Notes copy.app"),
        ];
        use_file_names_for_twins(&mut apps);
        let names: Vec<&str> = apps.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["ChatGPT", "ChatGPT Classic", "Safari", "Notes", "Notes"]);
    }
    #[test]
    fn dash_bindings() {
        assert_eq!(parse_dash_binding("cmd-ctrl-alt-left"), Some(Trigger::combo(CMD | CTRL | OPT, "Left")));
        assert_eq!(parse_dash_binding("cmd+alt-h"), Some(Trigger::combo(CMD | OPT, "H")));
        assert_eq!(parse_plus_binding("Control+Option+Command+Left Arrow"), Some(Trigger::combo(CMD | CTRL | OPT, "Left")));
        assert_eq!(parse_plus_binding("Option+Tab"), Some(Trigger::combo(OPT, "Tab")));
    }
    #[test]
    fn user_key_equivalents() {
        assert_eq!(parse_user_key_equivalent("^$g"), Some(Trigger::combo(CTRL | SHIFT, "G")));
        assert_eq!(parse_user_key_equivalent("@~t"), Some(Trigger::combo(CMD | OPT, "T")));
    }
    fn dict(pairs: Vec<(&str, plist::Value)>) -> plist::Dictionary {
        pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
    }

    #[test]
    fn cleared_and_custom_rectangle_keys_replace_guessed_defaults() {
        let custom = dict(vec![("keyCode", 96.into()), ("modifierFlags", NS_OPTION.into())]);
        let prefs = dict(vec![("leftHalf", plist::Dictionary::new().into()), ("larger", custom.into())]);
        let defaults = rectangle_defaults_from("Rectangle", &prefs);
        assert!(!defaults.iter().any(|s| s.trigger == Trigger::combo(CTRL | OPT, "Left") || s.action == "Make Larger"));
        assert!(defaults.iter().any(|s| s.action == "Right Half"));
        let stored = shortcuts_in_domain(&[], RECTANGLE, &prefs.into(), "test.plist");
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].trigger, Trigger::combo(OPT, "F5"));
    }

    #[test]
    fn rectangle_todo_hotkeys_require_an_enabled_mode_and_application() {
        let binding = dict(vec![("keyCode", 96.into()), ("modifierFlags", NS_OPTION.into())]);
        let mut prefs = dict(vec![("toggleTodo", binding.clone().into()), ("reflowTodo", binding.into())]);
        let count = |prefs: &plist::Dictionary| shortcuts_in_domain(&[], RECTANGLE, &prefs.clone().into(), "test.plist").len();
        assert_eq!(count(&prefs), 0);
        prefs.insert("todoApplication".into(), "Example".into());
        for off in [None, Some(0.into()), Some(false.into()), Some(2.into())] {
            if let Some(value) = off { prefs.insert("todo".into(), value); }
            assert_eq!(count(&prefs), 0);
        }
        for enabled in [1.into(), true.into()] {
            prefs.insert("todo".into(), enabled);
            assert_eq!(count(&prefs), 2);
        }
        prefs.remove("todoApplication");
        assert_eq!(count(&prefs), 0);
        prefs.insert("todoApplication".into(), "".into());
        assert_eq!(count(&prefs), 0);
    }

    #[test]
    fn custom_menu_equivalents_are_app_settings_for_one_app_or_every_app() {
        let prefs = plist::Value::Dictionary(dict(vec![(
            "NSUserKeyEquivalents",
            plist::Value::Dictionary(dict(vec![("Save", plist::Value::String("@~s".into()))])),
        )]));
        for (domain, bundle) in [("com.apple.finder", "com.apple.finder"), (".GlobalPreferences", "*")] {
            let rows = shortcuts_in_domain(&[], domain, &prefs, "test.plist");
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].bundle.as_deref(), Some(bundle));
            assert_eq!(rows[0].trigger, Trigger::combo(CMD | OPT, "S"));
            assert!(rows[0].is_custom());
        }
    }

    #[test]
    fn system_defaults_repeated_in_preferences_are_not_custom() {
        let int = |i: i64| plist::Value::Integer(i.into());
        let def = |name: &str, default_on| SystemDef {
            name: name.into(), group: String::new(), key: 0, mods: 1048576,
            char_key: Some(97), default_on,
        };
        let defs = HashMap::from([
            (1000, def("Untouched", true)),
            (1001, def("Repeated default", true)),
            (1002, def("Turned on", false)),
            (1003, def("Changed keys", true)),
            (1004, def("Turned off", true)),
        ]);
        let enabled = |ch: i64| plist::Value::Dictionary(dict(vec![
            ("enabled", plist::Value::Boolean(true)),
            ("value", plist::Value::Dictionary(dict(vec![
                ("type", plist::Value::String("standard".into())),
                ("parameters", plist::Value::Array(vec![int(ch), int(0), int(1048576)])),
            ]))),
        ]));
        let prefs = dict(vec![
            ("1001", enabled(97)),
            ("1002", plist::Value::Dictionary(dict(vec![("enabled", plist::Value::Boolean(true))]))),
            ("1003", enabled(98)),
            ("1004", plist::Value::Dictionary(dict(vec![("enabled", plist::Value::Boolean(false))]))),
            ("1005", enabled(99)),
        ]);
        let rows = system_shortcuts_from(&defs, &prefs);
        let classification: Vec<_> = rows.iter().map(|s| (s.action.as_str(), s.is_custom(), s.estimated)).collect();
        assert_eq!(classification, [
            ("Untouched", false, true),
            ("Repeated default", false, false),
            ("Turned on", true, true),
            ("Changed keys", true, false),
            ("macOS shortcut #1005", true, false),
        ]);
    }

    #[test]
    fn stored_window_tiling_binding_is_custom_only_when_changed() {
        let left_arrow = 123;
        let right_arrow = 124;
        let mods = NS_FN | NS_CONTROL;
        let defs = HashMap::from([(
            240,
            SystemDef {
                name: "Tile Left Half".into(),
                group: "Windows".into(),
                key: left_arrow,
                mods,
                char_key: None,
                default_on: true,
            },
        )]);

        for (key, custom) in [(left_arrow, false), (right_arrow, true)] {
            let parameters = [NO_KEY, key, mods].into_iter().map(|i| plist::Value::Integer(i.into())).collect();
            let prefs = dict(vec![("240", plist::Value::Dictionary(dict(vec![
                ("enabled", plist::Value::Boolean(true)),
                ("value", plist::Value::Dictionary(dict(vec![
                    ("type", plist::Value::String("standard".into())),
                    ("parameters", plist::Value::Array(parameters)),
                ]))),
            ])))]);
            let rows = system_shortcuts_from(&defs, &prefs);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].is_custom(), custom, "stored arrow key code {key}");
        }
    }

    #[test]
    fn macos_defaults_and_user_settings() {
        let int = |i: i64| plist::Value::Integer(i.into());
        // Table: a group that holds one plain entry and one nested, turned-off group.
        let table = dict(vec![
            ("name", plist::Value::String("DO_NOT_LOCALIZE: Screenshots".into())),
            ("elements", plist::Value::Array(vec![
                plist::Value::Dictionary(dict(vec![("name", plist::Value::String("Save picture".into())), ("key", int(20)), ("modifier", int(1179648)), ("sybmolichotkey", int(28))])),
                plist::Value::Dictionary(dict(vec![("name", plist::Value::String("Spotlight".into())), ("key", int(49)), ("modifier", int(1048576)), ("sybmolichotkey", int(64))])),
                plist::Value::Dictionary(dict(vec![("name", plist::Value::String("Tile Left Half".into())), ("key", int(123)), ("modifier", int(8650752)), ("sybmolichotkey", int(240))])),
                plist::Value::Dictionary(dict(vec![
                    ("name", plist::Value::String("Zoom".into())),
                    ("enabled", plist::Value::Boolean(false)),
                    ("elements", plist::Value::Array(vec![plist::Value::Dictionary(dict(vec![("name", plist::Value::String("Zoom in".into())), ("key", int(24)), ("modifier", int(1572864)), ("sybmolichotkey", int(17))]))])),
                ])),
            ])),
        ]);
        let mut defs = HashMap::new();
        collect_system_defs(&table, "", true, &mut defs);
        assert!(!defs[&17].default_on, "a nested entry takes \"enabled\" from its group");
        // The person turned Spotlight off and moved nothing else.
        let user = dict(vec![("64", plist::Value::Dictionary(dict(vec![("enabled", plist::Value::Boolean(false))])))]);
        let list = system_shortcuts_from(&defs, &user);
        let keys: Vec<&Trigger> = list.iter().map(|s| &s.trigger).collect();
        assert_eq!(keys, vec![&Trigger::combo(CMD | SHIFT, "3"), &Trigger::combo(CTRL | FN, "Left")]);
        assert!(list.iter().all(|s| s.estimated));
    }

    #[test]
    fn keys_named_by_us_place_ignore_the_shift_rule_of_the_layout() {
        // German: the key at the US "/" place types "-", and "/" is Shift with "7".
        let map = |pairs: &[(i64, &str)]| pairs.iter().map(|&(c, k)| (c, k.to_string())).collect();
        let de = crate::layout::Layout { id: "test.de".into(), name: "German".into(), keys: map(&[(44, "-"), (26, "7"), (30, "+")]), shifted: map(&[(26, "/"), (30, "*")]) };
        let (mods, key) = dash_parts("alt-/").unwrap();
        assert_eq!(by_us_position(mods, key, Some(&de)), Trigger::combo(OPT, "-"), "AeroSpace alt-slash is the key right of the period");
        let (mods, key) = dash_parts("alt-]").unwrap();
        assert_eq!(by_us_position(mods, key, Some(&de)), Trigger::combo(OPT, "+"));
        // A US shifted name keeps Shift on the US base key's place.
        assert_eq!(by_us_position(OPT, "?".into(), Some(&de)), Trigger::combo(OPT | SHIFT, "-"));
    }

    #[test]
    fn read_json_only_logs_real_read_errors_and_leaves_unreadable_paths_in_place() {
        let _logs = crate::hotkey::capture_test_logs();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        assert!(read_json::<serde_json::Value>(&path).is_none());
        assert!(crate::hotkey::take_test_logs().is_empty());

        // A directory fails to read even when the test runner can bypass file permissions.
        std::fs::create_dir(&path).unwrap();
        let error = std::fs::read(&path).unwrap_err();
        assert!(read_json::<serde_json::Value>(&path).is_none());
        assert!(path.is_dir());
        let logs = crate::hotkey::take_test_logs();
        assert_eq!(logs.len(), 1);
        assert!(logs[0].contains("settings.json") && logs[0].contains(&error.to_string()), "{logs:?}");
    }

    #[test]
    fn a_damaged_data_file_is_kept_aside() {
        let _logs = crate::hotkey::capture_test_logs();
        let dir = std::env::temp_dir().join(format!("keyclash-test-{}-{}", std::process::id(), now_secs()));
        let file = dir.join("favorites.json");
        write_atomic(&file, b"[\"a\"]").unwrap();
        assert_eq!(read_json::<Vec<String>>(&file), Some(vec!["a".to_string()]));
        std::fs::write(&file, b"[\"a\", trunc").unwrap();
        assert_eq!(read_json::<Vec<String>>(&file), None);
        assert!(!file.exists(), "the damaged file moves aside");
        let kept: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert!(kept.iter().any(|n| n.starts_with("favorites.json.bad-")), "{kept:?}");
        let logs = crate::hotkey::take_test_logs();
        assert_eq!(logs.len(), 1);
        assert!(logs[0].contains("does not parse") && logs[0].contains("favorites.json.bad-"), "{logs:?}");
        assert_eq!(read_json::<Vec<String>>(&dir.join("absent.json")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_atomic_preserves_existing_files_permissions_and_symlinks_and_cleans_up() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = tempfile::tempdir().unwrap();
        let target_as_dir = dir.path().join("occupied.json");
        std::fs::create_dir(&target_as_dir).unwrap();
        // A preexisting sibling temp file must neither block write_atomic nor be deleted on error.
        let preexisting = dir.path().join(format!(".occupied.json.tmp-{}-0", std::process::id()));
        std::fs::write(&preexisting, b"keep me").unwrap();

        // Renaming a file over a directory fails and must clean up ONLY its own temp file.
        assert!(write_atomic(&target_as_dir, b"{\"ok\":true}").is_err());
        assert_eq!(std::fs::read(&preexisting).unwrap(), b"keep me");
        let entries: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            entries.len(),
            2,
            "unexpected leftover files in dir: {entries:?}"
        );

        // Preexisting sibling temp file must not prevent a normal write_atomic or get deleted.
        let normal = dir.path().join("normal.json");
        let sibling = dir.path().join(format!(".normal.json.tmp-{}-0", std::process::id()));
        std::fs::write(&sibling, b"untouched").unwrap();
        std::fs::write(&normal, b"old").unwrap();
        std::fs::set_permissions(&normal, std::fs::Permissions::from_mode(0o600)).unwrap();
        write_atomic(&normal, b"new").unwrap();
        assert_eq!(std::fs::read(&normal).unwrap(), b"new");
        assert_eq!(std::fs::read(&sibling).unwrap(), b"untouched");
        assert_eq!(std::fs::metadata(&normal).unwrap().permissions().mode() & 0o777, 0o600);

        // Valid symlink target is updated in place without replacing the symlink.
        let link = dir.path().join("theme-link");
        symlink(&normal, &link).unwrap();
        write_atomic(&link, b"dark").unwrap();
        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read(&normal).unwrap(), b"dark");

        // Read-only directory returns error cleanly.
        let ro_dir = dir.path().join("readonly");
        std::fs::create_dir(&ro_dir).unwrap();
        std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let res = write_atomic(&ro_dir.join("settings.json"), b"{}");
        std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(res.is_err());
    }

    #[test]
    fn system_hotkeys_use_the_typed_character() {
        let int = |i: i64| plist::Value::Integer(i.into());
        let entry = |name: &str, key: i64, ch: i64, id: i64| {
            plist::Value::Dictionary(dict(vec![
                ("name", plist::Value::String(name.into())),
                ("key", int(key)),
                ("modifier", int(1048576)),
                ("sybmolichotkey", int(id)),
                ("charKey", int(ch)),
            ]))
        };
        // Key code 4 is H on a US keyboard. On Colemak-DH, M sits there. The menu item matches "m".
        let windows = dict(vec![("name", plist::Value::String("DO_NOT_LOCALIZE: Windows".into())), ("elements", plist::Value::Array(vec![entry("Minimize", 4, 109, 233)]))]);
        // Other groups follow the character too: key code 2 is D on a US keyboard, but this entry types "s".
        // Key code 126 (Up arrow) has no character (65535), so the key code decides.
        let dock = dict(vec![
            ("name", plist::Value::String("DO_NOT_LOCALIZE: Dock".into())),
            ("elements", plist::Value::Array(vec![entry("Dock hiding", 2, 115, 52), entry("Mission Control", 126, 65535, 32)])),
        ]);
        let mut defs = HashMap::new();
        collect_system_defs(&windows, "", true, &mut defs);
        collect_system_defs(&dock, "", true, &mut defs);
        let list = system_shortcuts_from(&defs, &plist::Dictionary::new());
        let keys: Vec<(&str, &Trigger)> = list.iter().map(|s| (s.action.as_str(), &s.trigger)).collect();
        assert_eq!(
            keys,
            vec![("Mission Control", &Trigger::combo(CMD, "Up")), ("Dock hiding", &Trigger::combo(CMD, "S")), ("Minimize", &Trigger::combo(CMD, "M"))]
        );
        // A stored entry gives the character as its first parameter.
        let stored = dict(vec![(
            "233",
            plist::Value::Dictionary(dict(vec![
                ("enabled", plist::Value::Boolean(true)),
                ("value", plist::Value::Dictionary(dict(vec![("type", plist::Value::String("standard".into())), ("parameters", plist::Value::Array(vec![int(110), int(4), int(1048576)]))]))),
            ])),
        )]);
        let list = system_shortcuts_from(&defs, &stored);
        assert!(list.iter().any(|s| s.action == "Minimize" && s.trigger == Trigger::combo(CMD, "N")));
    }

    #[test]
    fn maccy_window_keys_are_not_system_wide() {
        assert!(window_only_key("org.p0deje.Maccy", "KeyboardShortcuts_pin"));
        assert!(!window_only_key("org.p0deje.Maccy", "KeyboardShortcuts_popup"));
        assert!(!window_only_key("com.knollsoft.Rectangle", "KeyboardShortcuts_pin"));
    }

    #[test]
    fn live_menu_letters() {
        let item = |c: &str, m: i64| ax::LiveItem { path: "Edit".into(), title: "x".into(), cmd_char: Some(c.into()), modifiers: Some(m), virtual_key: None, glyph: None };
        let list = live_items_to_shortcuts("App", "b", vec![item("A", 0), item("Z", 1), item("?", 0), item("🎤", 8)]);
        let keys: Vec<Trigger> = list.into_iter().map(|s| s.trigger).collect();
        assert_eq!(keys, vec![Trigger::combo(CMD, "A"), Trigger::combo(CMD | SHIFT, "Z"), Trigger::combo(CMD | SHIFT, "/")]);
    }

    #[test]
    fn menu_equiv() {
        assert_eq!(trigger_from_menu_equiv("Z", Some(1048576)), Some(Trigger::combo(CMD | SHIFT, "Z")));
        assert_eq!(trigger_from_menu_equiv("h", Some(1572864)), Some(Trigger::combo(CMD | OPT, "H")));
    }

    #[test]
    fn par_map_preserves_order_across_workers_and_edge_sizes() {
        assert!(par_map::<i32, i32>(&[], 4, |x| *x).is_empty());
        assert_eq!(par_map(&[42], 4, |x| x * 2), vec![84]);
        let input: Vec<usize> = (0..32).collect();
        let out = par_map(&input, 6, |&i| {
            // Vary work slightly so threads finish out of order.
            if i % 5 == 0 {
                std::thread::yield_now();
            }
            i * 3 + 1
        });
        assert_eq!(out, input.iter().map(|&i| i * 3 + 1).collect::<Vec<_>>());
    }

    #[test]
    fn par_map_isolates_single_item_panic_and_keeps_sibling_results() {
        let input: Vec<usize> = (0..16).collect();
        let results = par_map_results(&input, 3, |&i| {
            if i == 5 {
                panic!("simulated worker item panic");
            }
            i * 10
        });
        assert_eq!(results.len(), 16);
        for (i, res) in results.into_iter().enumerate() {
            if i == 5 {
                assert!(res.is_err());
            } else {
                assert_eq!(res, Ok(i * 10));
            }
        }
        let surviving = par_map(&input, 3, |&i| {
            if i == 5 {
                panic!("simulated worker item panic");
            }
            i * 10
        });
        let expected: Vec<usize> = input.iter().copied().filter(|&i| i != 5).map(|i| i * 10).collect();
        assert_eq!(surviving, expected);
        // Single-worker path isolates panics identically.
        let single = par_map(&[1usize, 2, 3, 4], 1, |&i| {
            if i == 2 {
                panic!("simulated single-worker panic");
            }
            i * 2
        });
        assert_eq!(single, vec![2, 6, 8]);
    }

    #[test]
    fn running_programs_finds_current_process_via_libproc() {
        let me = std::process::id() as i32;
        let exe = std::fs::canonicalize(std::env::current_exe().unwrap()).unwrap();
        let programs = running_programs();
        let found = programs.iter().find(|(pid, _)| *pid == me).map(|(_, p)| p.as_str());
        assert_eq!(found.and_then(|p| std::fs::canonicalize(p).ok()), Some(exe));
        assert!(program_of(0).is_none());
        assert!(program_of(-1).is_none());
    }

    #[test]
    fn installed_app_at_resolves_valid_bundle_and_rejects_mismatched_or_transient() {
        let dir = tempfile::tempdir().unwrap();
        let app_dir = dir.path().join("Sample.app");
        std::fs::create_dir_all(app_dir.join("Contents")).unwrap();
        let mut d = plist::Dictionary::new();
        d.insert("CFBundleIdentifier".into(), plist::Value::String("com.example.sample".into()));
        d.insert("CFBundleDisplayName".into(), plist::Value::String("Sample App".into()));
        plist::Value::Dictionary(d).to_file_xml(app_dir.join("Contents/Info.plist")).unwrap();

        let resolved = installed_app_at("com.example.sample", &app_dir.to_string_lossy()).unwrap();
        assert_eq!(resolved.name, "Sample App");
        assert_eq!(resolved.bundle.as_deref(), Some("com.example.sample"));
        assert_eq!(PathBuf::from(&resolved.path), std::fs::canonicalize(&app_dir).unwrap());

        assert!(installed_app_at("com.example.other", &app_dir.to_string_lossy()).is_none());
        assert!(installed_app_at("com.example.sample", "/nonexistent/Missing.app").is_none());

        let trash_app = dir.path().join(".Trash/Trashed.app");
        std::fs::create_dir_all(trash_app.join("Contents")).unwrap();
        let mut td = plist::Dictionary::new();
        td.insert("CFBundleIdentifier".into(), plist::Value::String("com.example.trashed".into()));
        plist::Value::Dictionary(td).to_file_xml(trash_app.join("Contents/Info.plist")).unwrap();
        assert!(installed_app_at("com.example.trashed", &trash_app.to_string_lossy()).is_none());
    }

    #[test]
    fn container_settings_at_reads_multiple_containers_in_sorted_order() {
        let dir = tempfile::tempdir().unwrap();
        let mut apps = Vec::new();
        for (bundle, name, keycode) in [
            ("com.example.zeta", "Zeta", 6i64),
            ("com.example.alpha", "Alpha", 0i64),
            ("com.example.beta", "Beta", 11i64),
        ] {
            apps.push(AppInfo { name: name.into(), bundle: Some(bundle.into()), ..Default::default() });
            let prefs = dir.path().join(format!("{bundle}/Data/Library/Preferences"));
            std::fs::create_dir_all(&prefs).unwrap();
            let mut values = plist::Dictionary::new();
            values.insert("hotkeyKeyCode".into(), keycode.into());
            values.insert("hotkeyModifiers".into(), 768i64.into());
            plist::Value::Dictionary(values).to_file_xml(prefs.join(format!("{bundle}.plist"))).unwrap();
        }
        let (rows, note) = container_settings_at(&apps, &HashSet::new(), dir.path());
        let owners: Vec<String> = rows.iter().map(|s| s.owner()).collect();
        assert_eq!(owners, vec!["com.example.alpha", "com.example.beta", "com.example.zeta"]);
        assert!(note.ok);
        assert_eq!(note.status, "3 app containers read");
    }

    #[test]
    fn electron_shortcuts_reports_not_ok_on_panic_while_preserving_healthy_apps() {
        let mk = |name: &str, bundle: &str| AppInfo {
            name: name.into(),
            bundle: Some(bundle.into()),
            has_electron: true,
            ..Default::default()
        };
        let one = [mk("Broken", "com.example.broken")];
        let (rows, note) = electron_shortcuts_with(&one, |_| panic!("simulated electron panic"));
        assert!(rows.is_empty());
        assert!(!note.ok);
        assert!(note.status.contains("1 failed"), "status: {}", note.status);

        let three = [
            mk("Alpha", "com.example.alpha"),
            mk("Broken", "com.example.broken"),
            mk("Gamma", "com.example.gamma"),
        ];
        let (rows, note) = electron_shortcuts_with(&three, |a| {
            if a.name == "Broken" {
                panic!("simulated electron panic");
            }
            Some(electron::ElectronFind {
                menu: vec![(format!("Open {}", a.name), Trigger::combo(CMD, "K"))],
                global: Vec::new(),
            })
        });
        let actions: Vec<&str> = rows.iter().map(|s| s.action.as_str()).collect();
        assert_eq!(actions, vec!["Open Alpha", "Open Gamma"]);
        assert_eq!(note.count, 2);
        assert!(!note.ok);
        assert_eq!(note.status, "2 Electron apps scanned (1 failed)");
    }
}
