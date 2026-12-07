use super::{keys, result, row};
use crate::keys::mods_from_nsevent;
use crate::model::{AppContext, Scope, Shortcut, SourceNote, Trigger};
use rusqlite::{Connection, OpenFlags, Row};
use serde_json::Value;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, File, Metadata, Permissions};
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

const APP: &str = "BetterTouchTool";
const GLOBAL: &str = "BT.G";
const STORE_PREFIX: &str = "btt_data_store.version_";

pub(super) fn read(dir: &Path, preferences: &Path, bundle: &str) -> Option<(Vec<Shortcut>, SourceNote)> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
        Err(error) => return Some(result(APP, vec![], format!("Could not read BetterTouchTool configuration directory ({error})"), false)),
    };
    let entries: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
    let store_name = |p: &Path| {
        p.file_name().and_then(|s| s.to_str()).is_some_and(is_store_name)
    };
    let mut stores = entries.iter().filter(|p| store_name(p) && p.is_file());
    let prefs = preferences.join(format!("{bundle}.plist"));
    let named_store = active_store(&prefs);
    let store = if let Some(name) = named_store.as_deref() {
        dir.join(name)
    } else {
        match (stores.next(), stores.next()) {
            (Some(path), None) => path.clone(),
            (Some(_), Some(_)) => return Some(result(APP, vec![], "Active BetterTouchTool database could not be identified", false)),
            (None, _) => return read_exports(&entries, bundle),
        }
    };
    if !store.is_file() {
        return Some(result(APP, vec![], "The BetterTouchTool database named in preferences is unavailable", false));
    }
    let prefs = plist::Value::from_file(prefs).ok();
    if prefs.as_ref().and_then(|p| p.as_dictionary()).and_then(|p| p.get("BTTDisabled"))
        .is_some_and(|v| v.as_boolean() == Some(true) || v.as_signed_integer() == Some(1))
    {
        return Some(result(APP, vec![], "BetterTouchTool is disabled in preferences", true));
    }
    Some(match with_snapshot(&store, |db| database_rows(db, &store, bundle)) {
        Ok(rows) => result(APP, rows, "Enabled keyboard shortcuts from the BetterTouchTool database", true),
        Err(_) => result(APP, vec![], "BetterTouchTool database unavailable, changing, or using an unsupported schema", false),
    })
}

fn is_store_name(name: &str) -> bool {
    name.strip_prefix(STORE_PREFIX).is_some_and(|suffix| {
        suffix.starts_with(|c: char| c.is_ascii_digit())
            && suffix.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    })
}

fn active_store(prefs: &Path) -> Option<String> {
    let prefs = plist::Value::from_file(prefs).ok()?;
    let name = prefs.as_dictionary()?.get("BTTLastSuccessfullyOpenedDataStore")?.as_string()?;
    is_store_name(name).then(|| name.to_string())
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = OsString::from(path.as_os_str());
    name.push(suffix);
    name.into()
}

fn stamp(m: &Metadata) -> (u64, u64, u64, i64, i64, i64, i64) {
    (m.dev(), m.ino(), m.len(), m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec())
}

fn open_optional(path: &Path) -> io::Result<Option<File>> {
    match File::open(path) {
        Ok(file) => Ok(Some(file)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn metadata_optional(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// SQLite can create WAL sidecars even on a read-only connection. Use a private copy
/// of the database and its WAL so the scanner never locks or writes the source.
fn with_snapshot<T>(
    source: &Path,
    read: impl FnOnce(&Connection) -> rusqlite::Result<T>,
) -> Result<T, Box<dyn std::error::Error>> {
    let wal = sidecar(source, "-wal");
    let journal = sidecar(source, "-journal");
    let busy = || io::Error::new(io::ErrorKind::WouldBlock, "BetterTouchTool database changed during scan");
    if metadata_optional(&journal)?.is_some() {
        return Err(busy().into());
    }
    let mut main_file = File::open(source)?;
    let mut wal_file = open_optional(&wal)?;
    let main_stamp = stamp(&main_file.metadata()?);
    let wal_stamp = wal_file.as_ref().map(File::metadata).transpose()?.as_ref().map(stamp);

    let dir = tempfile::Builder::new().prefix("keyclash-btt-").permissions(Permissions::from_mode(0o700)).tempdir()?;
    let snapshot = dir.path().join("shortcuts.sqlite");
    io::copy(&mut main_file, &mut File::create(&snapshot)?)?;
    if let Some(mut wal_file) = wal_file.take() {
        io::copy(&mut wal_file, &mut File::create(sidecar(&snapshot, "-wal"))?)?;
    }
    if metadata_optional(&journal)?.is_some()
        || stamp(&fs::metadata(source)?) != main_stamp
        || metadata_optional(&wal)?.as_ref().map(stamp) != wal_stamp
    {
        return Err(busy().into());
    }
    let db = Connection::open_with_flags(&snapshot, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    db.busy_timeout(std::time::Duration::ZERO)?;
    Ok(read(&db)?)
}

// Names and relationships verified against the Core Data model shipped with BTT 6.1214.
// Shortcut keys belong to Gesture rows. The Shortcut entity stores actions that send keys.
const STORED_TRIGGERS: &str = "
    SELECT g.Z_PK, g.ZKEYCODE, g.ZMODIFIERKEYS, g.ZNOTES, g.ZDESC, p.ZNAME3,
           a.ZBUNDLEIDENTIFIER, (a.ZACTIVATIONPREDICATE IS NOT NULL OR a.ZWINDOWNAME IS NOT NULL),
           g.ZCONDITIONS IS NOT NULL
      FROM ZBTTBASEENTITY AS g
      JOIN ZBTTBASEENTITY AS p ON p.Z_PK = g.ZBELONGSTOPRESET2
      JOIN Z_2APPS_GESTURES AS link ON link.Z_9APPS_GESTURES = g.Z_PK
      JOIN ZBTTBASEENTITY AS a ON a.Z_PK = link.Z_2GESTURES
     WHERE g.Z_ENT = (SELECT Z_ENT FROM Z_PRIMARYKEY WHERE Z_NAME = 'Gesture')
       AND p.Z_ENT = (SELECT Z_ENT FROM Z_PRIMARYKEY WHERE Z_NAME = 'Preset')
       AND a.Z_ENT = (SELECT Z_ENT FROM Z_PRIMARYKEY WHERE Z_NAME = 'APP')
       AND g.ZGESTURETYPE = 0 AND g.ZPARENT IS NULL
       AND g.ZKEYCODE >= 0 AND g.ZMODIFIERKEYS >= 0
       AND COALESCE(g.ZENABLEDNEW, 1) = 1 AND COALESCE(g.ZISENABLED, 1) = 1
       AND p.ZACTIVATED > 0 AND COALESCE(a.ZDISABLEBTT, 0) = 0
       AND NOT EXISTS (
           SELECT 1 FROM ZBTTBASEENTITY AS s
            WHERE s.Z_ENT = (SELECT Z_ENT FROM Z_PRIMARYKEY WHERE Z_NAME = 'AppSpecificSettings')
              AND s.ZBELONGSTOAPP = a.Z_PK AND s.ZBELONGSTOPRESET = p.Z_PK AND s.ZDISABLEBTT1 = 1
       )
     ORDER BY g.Z_PK, a.Z_PK";

const GLOBAL_EXCLUSIONS: &str = "
    SELECT a.ZBUNDLEIDENTIFIER
      FROM ZBTTBASEENTITY AS a
     WHERE a.Z_ENT = (SELECT Z_ENT FROM Z_PRIMARYKEY WHERE Z_NAME = 'APP')
       AND (
           a.ZDISABLEBTT = 1 OR a.ZDISABLEGLOBALTRIGGERS = 1 OR EXISTS (
               SELECT 1 FROM ZBTTBASEENTITY AS s
                 JOIN ZBTTBASEENTITY AS p ON p.Z_PK = s.ZBELONGSTOPRESET
                WHERE s.Z_ENT = (SELECT Z_ENT FROM Z_PRIMARYKEY WHERE Z_NAME = 'AppSpecificSettings')
                  AND s.ZBELONGSTOAPP = a.Z_PK AND p.ZACTIVATED > 0
                  AND (s.ZDISABLEBTT1 = 1 OR s.ZDISABLEGLOBALTRIGGERS1 = 1 OR s.ZDISABLEALLAPPSTRIGGERS = 1)
          )
       )";

fn database_rows(db: &Connection, path: &Path, owner: &str) -> rusqlite::Result<Vec<Shortcut>> {
    let mut query = db.prepare(GLOBAL_EXCLUSIONS)?;
    let mut exclusions = Vec::new();
    let mut records = query.query([])?;
    while let Some(record) = records.next()? {
        if let Some(bundle) = column_text(record, 0).filter(|b| is_bundle(b)) {
            add_bundle(&mut exclusions, bundle);
        }
    }
    let mut groups = BTreeMap::new();
    let mut query = db.prepare(STORED_TRIGGERS)?;
    let mut records = query.query([])?;
    while let Some(record) = records.next()? {
        let (Ok(id), Some(trigger)) = (record.get::<_, i64>(0), stored_trigger(record)) else { continue };
        let scope = column_text(record, 6).filter(|b| *b == GLOBAL || is_bundle(b));
        let conditional = record.get::<_, bool>(7)? || record.get::<_, bool>(8)?;
        let entry = groups.entry(id).or_insert_with(|| {
            let action = column_text(record, 3).or_else(|| column_text(record, 4)).unwrap_or("Keyboard shortcut");
            let preset = column_text(record, 5).unwrap_or("Unnamed preset");
            let shortcut = btt_row(owner, action, preset, trigger, path);
            (shortcut, Vec::new(), false, false)
        });
        let (_, bundles, global, restricted) = entry;
        match scope {
            Some(GLOBAL) if !conditional => *global = true,
            Some(bundle) if !conditional => add_bundle(bundles, bundle),
            _ if conditional => *restricted = true,
            _ => {}
        }
    }
    Ok(groups.into_values().filter_map(|(shortcut, bundles, global, conditional)| {
        scoped(shortcut, bundles, global, conditional, &exclusions)
    }).collect())
}

fn stored_trigger(r: &Row<'_>) -> Option<Trigger> {
    btt_keys(r.get(1).ok()?, r.get(2).ok()?)
}

fn column_text<'a>(r: &'a Row<'_>, column: usize) -> Option<&'a str> {
    let text = r.get_ref(column).ok()?.as_str().ok()?.trim();
    (!text.is_empty()).then_some(text)
}

fn is_bundle(value: &str) -> bool {
    value != GLOBAL && value.contains('.') && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn add_bundle(bundles: &mut Vec<String>, bundle: &str) {
    if !bundles.iter().any(|b| b.eq_ignore_ascii_case(bundle)) {
        bundles.push(bundle.into());
    }
}

fn scoped(
    mut shortcut: Shortcut,
    bundles: Vec<String>,
    global: bool,
    conditional: bool,
    exclusions: &[String],
) -> Option<Shortcut> {
    if global {
        if !exclusions.is_empty() {
            shortcut = shortcut.in_apps(AppContext::Except(exclusions.to_vec()));
        }
    } else if !bundles.is_empty() {
        shortcut = shortcut.in_apps(AppContext::Only(bundles));
    } else if conditional {
        shortcut.scope = Scope::Mode;
    } else {
        return None;
    }
    Some(shortcut)
}

fn btt_keys(code: i64, flags: i64) -> Option<Trigger> {
    let flags = i64::from(u32::try_from(flags).ok()?);
    let code = if code == 1004 { 57 } else { code }; // BTT records Caps Lock as a special key.
    keys(code, mods_from_nsevent(flags))
}

fn btt_row(owner: &str, action: &str, preset: &str, trigger: Trigger, path: &Path) -> Shortcut {
    row(APP, owner, action, trigger, path).detail(format!("{} · {preset} › {action}", path.display()))
}

fn read_exports(entries: &[PathBuf], owner: &str) -> Option<(Vec<Shortcut>, SourceNote)> {
    let mut exports: Vec<_> = entries.iter()
        .filter(|path| path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e, "bttpreset" | "json")))
        .filter(|path| path.is_file())
        .collect();
    exports.sort_unstable();
    let mut rows = Vec::new();
    let mut read = false;
    let mut had_presets = false;
    for path in exports {
        had_presets |= path.extension().is_some_and(|ext| ext == "bttpreset");
        let Some(mut exported) = fs::read(path).ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .and_then(|doc| parse_export(&doc, path, owner)) else { continue };
        read = true;
        rows.append(&mut exported);
    }
    if !read && !had_presets {
        return None;
    }
    let status = if read {
        "Read exported preset snapshots. Verify that each preset is enabled in BetterTouchTool"
    } else {
        "Could not read BetterTouchTool preset exports"
    };
    Some(result(APP, rows, status, read))
}

fn switched_off(value: Option<&Value>) -> bool {
    value.is_some_and(|v| v.as_bool() == Some(false) || v.as_i64() == Some(0))
}

fn preset_off(doc: &Value) -> bool {
    switched_off(doc.get("BTTPresetEnabled")) || switched_off(doc.get("BTTPresetActive"))
}

fn has_condition(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(enabled)) => *enabled,
        Some(Value::String(text)) => !text.trim().is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(fields)) => !fields.is_empty(),
        Some(_) => true,
    }
}

fn parse_export(doc: &Value, path: &Path, owner: &str) -> Option<Vec<Shortcut>> {
    let apps = doc.get("BTTPresetContent")?.as_array()?;
    let preset = doc.get("BTTPresetName")?.as_str()?;
    let mut rows = Vec::new();
    if preset_off(doc) {
        return Some(rows);
    }
    let excluded = |group: &Value, setting: &str| {
        group.get("BTTAppSpecificSettings").and_then(|settings| settings.get(setting))
            .is_some_and(|v| v.as_bool() == Some(true) || v.as_i64() == Some(1))
    };
    let mut exclusions = Vec::new();
    for group in apps {
        let Some(bundle) = group.get("BTTAppBundleIdentifier").and_then(Value::as_str).filter(|b| is_bundle(b)) else { continue };
        if ["BTTDisableBTT", "BTTDisableGlobalTriggers", "BTTDisableAllAppsTriggers"]
            .iter().any(|setting| excluded(group, setting))
        {
            add_bundle(&mut exclusions, bundle);
        }
    }
    for group in apps {
        if excluded(group, "BTTDisableBTT") {
            continue;
        }
        let bundle = group.get("BTTAppBundleIdentifier").and_then(Value::as_str).unwrap_or_default();
        let conditional = has_condition(group.get("BTTActivationGroupCondition"));
        if !conditional && bundle != GLOBAL && !is_bundle(bundle) {
            continue;
        }
        for record in group.get("BTTTriggers").and_then(Value::as_array).into_iter().flatten() {
            if let Some(shortcut) = export_row(record, preset, path, owner, bundle, conditional, &exclusions) {
                rows.push(shortcut);
            }
        }
    }
    Some(rows)
}

fn export_row(
    record: &Value,
    preset: &str,
    path: &Path,
    owner: &str,
    bundle: &str,
    conditional: bool,
    exclusions: &[String],
) -> Option<Shortcut> {
    if record.get("BTTTriggerClass")?.as_str()? != "BTTTriggerTypeKeyboardShortcut"
        || switched_off(record.get("BTTEnabled"))
        || switched_off(record.get("BTTEnabled2"))
    {
        return None;
    }
    let trigger = btt_keys(record.get("BTTShortcutKeyCode")?.as_i64()?, record.get("BTTShortcutModifierKeys")?.as_i64()?)?;
    let action = ["BTTAdditionalNotes", "BTTTriggerTypeDescription", "BTTPredefinedActionName"]
        .iter().find_map(|key| record.get(key)?.as_str().map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or("Keyboard shortcut");
    let shortcut = btt_row(owner, action, preset, trigger, path).estimated(true);
    let conditional = conditional || has_condition(record.get("BTTTriggerConditions"));
    let bundles = if !conditional && is_bundle(bundle) { vec![bundle.to_string()] } else { vec![] };
    scoped(shortcut, bundles, !conditional && bundle == GLOBAL, conditional, exclusions)
}
