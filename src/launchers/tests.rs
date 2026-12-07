use super::*;
use crate::conflicts::{self, Kind};
use crate::fix::{FixAction, fix_for};
use crate::model::{CMD, CTRL, FN, OPT, SHIFT};
use rusqlite::Connection;
use std::fs;
use std::path::PathBuf;

const KM_FILE: &str = "Library/Application Support/Keyboard Maestro/Keyboard Maestro Macros.plist";
const BTT_DIR: &str = "Library/Application Support/BetterTouchTool";
const STORE: &str = "btt_data_store.version_6_1214_build_2026120401";
const RAYCAST_FILE: &str = "Library/Preferences/com.raycast.macos.plist";
const KM_PLIST: &[u8] = include_bytes!("../../tests/fixtures/launchers/keyboard-maestro.plist");
const RAYCAST_PLIST: &[u8] = include_bytes!("../../tests/fixtures/launchers/raycast.plist");
const BTT_EXPORT: &[u8] = include_bytes!("../../tests/fixtures/launchers/btt-preset.bttpreset");
const BTT_SQL: &str = include_str!("../../tests/fixtures/launchers/btt-store.sql");

fn put(home: &Path, relative: &str, bytes: &[u8]) -> PathBuf {
    let path = home.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, bytes).unwrap();
    path
}

fn store_path(home: &Path) -> PathBuf {
    let dir = home.join(BTT_DIR);
    fs::create_dir_all(&dir).unwrap();
    dir.join(STORE)
}

fn create_store(home: &Path, wal: bool) -> Connection {
    let db = Connection::open(store_path(home)).unwrap();
    if wal {
        db.pragma_update(None, "journal_mode", "WAL").unwrap();
        db.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
    }
    db.execute_batch(BTT_SQL).unwrap();
    db
}

fn installed_launchers() -> [AppInfo; 3] {
    [KM, BTT, RAYCAST].map(|id| AppInfo { bundle: Some(id.into()), ..Default::default() })
}

fn one_source(home: &Path) -> (Vec<Shortcut>, SourceNote) {
    let mut sources = read(home, &installed_launchers());
    assert_eq!(sources.len(), 1);
    sources.pop().unwrap()
}

fn named<'a>(rows: &'a [Shortcut], name: &str) -> &'a Shortcut {
    rows.iter().find(|s| s.action == name).unwrap()
}

#[test]
fn keyboard_maestro_macros_follow_the_nested_engine_independently_of_the_editor() {
    use crate::{scan::ScanResult, sources::{helper_id, app_of_program}};
    let engine = "/Applications/Keyboard Maestro.app/Contents/MacOS/Keyboard Maestro Engine.app/Contents/MacOS/Keyboard Maestro Engine";
    assert_eq!(helper_id(engine), Some(KM_ENGINE));
    assert!(app_of_program(engine).is_none());
    let editor = "/Applications/Keyboard Maestro.app/Contents/MacOS/Keyboard Maestro";
    assert!(helper_id(editor).is_none());
    assert!(app_of_program(editor).is_some());
    let home = tempfile::tempdir().unwrap();
    put(home.path(), KM_FILE, KM_PLIST);
    let (rows, _) = one_source(home.path());
    let row = rows.iter().find(|s| s.scope == Scope::Global && s.app_context.is_none()).unwrap();
    for (engine_open, editor_open) in [(true, false), (false, true)] {
        let mut scan = ScanResult::default();
        scan.apps.push(AppInfo { bundle: Some(KM.into()), running: editor_open, ..Default::default() });
        if engine_open { scan.running_helpers.insert(helper_id(engine).unwrap().into()); }
        assert_eq!(conflicts::idle_tool(row, &scan.not_running()), !engine_open);
        assert_eq!(fix_for(row).action, FixAction::OpenApp(KM.into()));
    }
}

#[test]
fn disabled_btt_ignores_exports_even_without_a_database() {
    let home = tempfile::tempdir().unwrap();
    put(home.path(), &format!("{BTT_DIR}/work.bttpreset"), BTT_EXPORT);
    put(home.path(), &format!("Library/Preferences/{BTT}.plist"),
        b"<plist><dict><key>BTTDisabled</key><true/></dict></plist>");
    let (rows, note) = one_source(home.path());
    assert!(rows.is_empty());
    assert!(note.ok && note.status.contains("disabled"));
}

#[test]
fn orphaned_launcher_settings_do_not_report_hotkeys_or_source_notes() {
    let home = tempfile::tempdir().unwrap();
    put(home.path(), KM_FILE, KM_PLIST);
    put(home.path(), RAYCAST_FILE, RAYCAST_PLIST);
    put(home.path(), &format!("{BTT_DIR}/work.bttpreset"), BTT_EXPORT);
    assert!(read(home.path(), &[]).is_empty());
    for app in installed_launchers() {
        let owner = app.bundle.clone().unwrap();
        let sources = read(home.path(), &[app]);
        assert_eq!(sources.len(), 1, "{owner}");
        let (rows, note) = &sources[0];
        assert!(note.ok && !rows.is_empty());
        assert!(rows.iter().all(|row| row.owner() == owner));
    }
}

#[test]
fn keyboard_maestro_reads_enabled_hotkeys_and_foreground_rules() {
    let home = tempfile::tempdir().unwrap();
    let path = put(home.path(), KM_FILE, KM_PLIST);
    let (rows, note) = one_source(home.path());
    assert!(note.ok);
    assert!(rows.iter().all(Shortcut::is_custom));
    assert_eq!(note.count, 7);
    assert_eq!(named(&rows, "Fn key test").trigger, Trigger::combo(FN, "Space"));
    assert_eq!(named(&rows, "Unnamed macro").trigger, Trigger::combo(CMD, "Tab"));
    let global = named(&rows, "Open palette");
    assert_eq!(global.trigger, Trigger::combo(OPT, "Space"));
    assert_eq!(global.scope, Scope::Global);
    let targeted = named(&rows, "Move selection");
    assert_eq!(targeted.scope, Scope::App);
    assert_eq!(targeted.bundle.as_deref(), Some(KM));
    assert_eq!(targeted.trigger, Trigger::combo(CTRL | SHIFT, "Left"));
    assert!(targeted.applies_in("com.apple.textedit"));
    assert!(targeted.applies_in("com.apple.dt.Xcode"));
    assert!(!targeted.applies_in("com.apple.Safari"));
    let excluded = named(&rows, "Page actions");
    assert_eq!(excluded.trigger, Trigger::combo(CMD | CTRL, "Page Down"));
    assert_eq!(excluded.scope, Scope::Global);
    assert!(!excluded.applies_in("com.apple.safari"));
    assert!(excluded.applies_in("com.apple.TextEdit"));
    let palette = named(&rows, "Open toolbar");
    assert_eq!(palette.scope, Scope::Mode);
    assert!(palette.detail.contains(" · Unnamed macro group › Open toolbar"));
    assert_eq!(named(&rows, "Clear item").scope, Scope::Mode);
    assert_eq!(fs::read(path).unwrap(), KM_PLIST);
    assert!(fix_for(targeted).how.contains("Hot Key Trigger"));
    assert_eq!(fix_for(targeted).action, FixAction::OpenApp(KM.into()));
}

#[test]
fn btt_reads_committed_wal_and_preserves_the_live_database_files() {
    let home = tempfile::tempdir().unwrap();
    let mut writer = create_store(home.path(), true);
    let pending = writer.transaction().unwrap();
    pending.execute("UPDATE ZBTTBASEENTITY SET ZNOTES = 'Uncommitted' WHERE Z_PK = 10", []).unwrap();
    let dir = home.path().join(BTT_DIR);
    let paths = [STORE.to_string(), format!("{STORE}-wal"), format!("{STORE}-shm")];
    let before = paths.each_ref().map(|p| fs::read(dir.join(p)).unwrap());
    let (rows, note) = one_source(home.path());
    assert!(note.ok, "{}", note.status);
    assert_eq!(note.count, 3);
    assert!(rows.iter().all(Shortcut::is_custom));
    let global = named(&rows, "Search");
    assert_eq!(global.scope, Scope::Global);
    assert_eq!(global.trigger, Trigger::combo(OPT, "Space"));
    assert!(!global.applies_in("com.apple.Safari"));
    let target = named(&rows, "Move selection");
    assert_eq!(target.scope, Scope::App);
    assert!(target.applies_in("com.apple.TextEdit"));
    assert!(target.applies_in("com.apple.dt.Xcode"));
    assert!(!target.applies_in("com.apple.Safari"));
    assert_eq!(target.trigger, Trigger::combo(CTRL | SHIFT, "Left"));
    assert_eq!(named(&rows, "Conditional").scope, Scope::Mode);
    assert_eq!(target.bundle.as_deref(), Some(BTT));
    assert_eq!(fix_for(target).action, FixAction::OpenApp(BTT.into()));
    assert!(fix_for(target).how.contains("Keyboard Shortcuts"));
    assert_eq!(paths.each_ref().map(|p| fs::read(dir.join(p)).unwrap()), before);
}

#[test]
fn btt_closed_database_uses_the_store_named_in_preferences() {
    let home = tempfile::tempdir().unwrap();
    drop(create_store(home.path(), true));
    let store = store_path(home.path());
    fs::write(store.with_file_name("btt_data_store.version_7_000_build_1"), b"wrong store").unwrap();
    let (_, ambiguous) = one_source(home.path());
    assert!(!ambiguous.ok);
    let prefs = format!("Library/Preferences/{BTT}.plist");
    put(home.path(), &prefs, format!("<plist version=\"1.0\"><dict><key>BTTLastSuccessfullyOpenedDataStore</key><string>{STORE}</string></dict></plist>").as_bytes());
    let (rows, note) = one_source(home.path());
    assert!(note.ok);
    assert_eq!(rows.len(), 3);
    assert!(!store.with_file_name(format!("{STORE}-wal")).exists());
    assert!(!store.with_file_name(format!("{STORE}-shm")).exists());
}

#[test]
fn btt_setapp_uses_its_preferences_and_shared_database_directory() {
    let home = tempfile::tempdir().unwrap();
    drop(create_store(home.path(), false));
    let standalone_store = "btt_data_store.version_7_000_build_1";
    fs::copy(store_path(home.path()), home.path().join(BTT_DIR).join(standalone_store)).unwrap();
    for (bundle, store) in [
        ("com.hegenberg.bettertouchtool-setapp", STORE),
        (BTT, standalone_store),
    ] {
        let prefs = format!("Library/Preferences/{bundle}.plist");
        let xml = format!("<plist version=\"1.0\"><dict><key>BTTLastSuccessfullyOpenedDataStore</key><string>{store}</string></dict></plist>");
        put(home.path(), &prefs, xml.as_bytes());
    }

    assert!(read(home.path(), &[]).is_empty());
    let setapp = AppInfo { bundle: Some("com.hegenberg.BetterTouchTool-Setapp".into()), ..Default::default() };
    let standalone = AppInfo { bundle: Some(BTT.into()), ..Default::default() };
    let sources = read(home.path(), std::slice::from_ref(&setapp));
    assert_eq!(sources.len(), 1);
    let (rows, note) = &sources[0];
    assert!(note.ok, "{}", note.status);
    assert_eq!(note.count, 3);
    assert!(rows.iter().all(|row| row.owner() == "com.hegenberg.bettertouchtool-setapp"));
    let search = named(rows, "Search");
    assert_eq!(search.trigger, Trigger::combo(OPT, "Space"));
    assert!(search.detail.contains(&format!("/{STORE} · ")));
    assert_eq!(fix_for(search).action, FixAction::OpenApp(BTT_SETAPP.into()));
    assert!(fix_for(search).how.contains("Keyboard Shortcuts"));

    let sources = read(home.path(), &[setapp, standalone]);
    assert_eq!(sources.len(), 1);
    let (rows, note) = &sources[0];
    assert!(note.ok, "{}", note.status);
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|row| row.owner() == BTT));
    assert!(named(rows, "Search").detail.contains(&format!("/{standalone_store} · ")));
}

#[test]
fn btt_exports_supply_estimated_bindings_when_there_is_no_database() {
    let home = tempfile::tempdir().unwrap();
    put(home.path(), &format!("{BTT_DIR}/work.bttpreset"), BTT_EXPORT);
    let mut disabled: serde_json::Value = serde_json::from_slice(BTT_EXPORT).unwrap();
    disabled["BTTPresetEnabled"] = false.into();
    put(home.path(), &format!("{BTT_DIR}/disabled.json"), &serde_json::to_vec(&disabled).unwrap());
    let (rows, note) = one_source(home.path());
    assert!(note.ok);
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().all(|s| s.estimated));
    assert!(rows.iter().all(Shortcut::is_custom));
    let global = named(&rows, "Open palette");
    assert_eq!(global.scope, Scope::Global);
    assert_eq!(global.app_context, Some(crate::model::AppContext::Except(vec!["com.apple.Safari".into()])));
    assert!(!global.applies_in("com.apple.Safari"));
    let app = named(&rows, "Move selection");
    assert_eq!(app.scope, Scope::App);
    assert!(app.applies_in("com.apple.TextEdit"));
    assert!(!app.applies_in("com.apple.dt.Xcode"));
    let hyper = named(&rows, "Hyper Key");
    assert_eq!(hyper.trigger, Trigger::combo(0, "Caps Lock"));
    assert_eq!(hyper.scope, Scope::Global);

    let setapp = AppInfo { bundle: Some(BTT_SETAPP.into()), ..Default::default() };
    let sources = read(home.path(), &[setapp]);
    assert_eq!(sources.len(), 1);
    let (rows, note) = &sources[0];
    assert!(note.ok);
    assert_eq!(rows.len(), 3);
    assert_eq!(named(rows, "Hyper Key").owner(), BTT_SETAPP);
}

#[test]
fn raycast_reads_only_the_explicit_plaintext_launcher_hotkey() {
    let home = tempfile::tempdir().unwrap();
    let path = put(home.path(), RAYCAST_FILE, RAYCAST_PLIST);
    put(home.path(), "Library/Application Support/com.raycast.macos/settings_v2.db", b"opaque store");
    let (rows, note) = one_source(home.path());
    assert!(note.ok);
    assert_eq!(note.count, 1);
    assert!(rows.iter().all(Shortcut::is_custom));
    assert!(note.status.contains("Command and extension hotkeys are unavailable"));
    let launcher = named(&rows, "Open Raycast");
    assert_eq!(launcher.scope, Scope::Global);
    assert_eq!(launcher.trigger, Trigger::combo(OPT, "Space"));
    assert_eq!(launcher.bundle.as_deref(), Some(RAYCAST));
    assert!(fix_for(launcher).how.contains("Settings › General"));
    assert_eq!(fix_for(launcher).action, FixAction::OpenApp(RAYCAST.into()));
    let value = plist::Value::from_reader(std::io::Cursor::new(RAYCAST_PLIST)).unwrap();
    value.to_file_binary(path).unwrap();
    assert_eq!(one_source(home.path()).0[0].trigger, launcher.trigger);
}

#[test]
fn btt_reports_an_inaccessible_configuration_directory() {
    let home = tempfile::tempdir().unwrap();
    put(home.path(), BTT_DIR, b"Expected a directory here");
    let (rows, note) = one_source(home.path());
    assert!(rows.is_empty());
    assert!(!note.ok);
    assert!(note.status.contains("Could not read BetterTouchTool configuration directory"));
}

#[test]
fn missing_unreadable_and_malformed_sources_fail_soft() {
    let home = tempfile::tempdir().unwrap();
    assert!(read(home.path(), &installed_launchers()).is_empty());
    put(home.path(), KM_FILE, b"not a plist");
    put(home.path(), &format!("{BTT_DIR}/{STORE}"), b"not SQLite");
    put(home.path(), "Library/Application Support/com.raycast.macos/main.db", b"opaque");
    let sources = read(home.path(), &installed_launchers());
    assert_eq!(sources.len(), 3);
    assert!(sources.iter().all(|(rows, note)| rows.is_empty() && !note.ok));
    for malformed in ["", "NoSuchModifier-49", "Command--49", "Option-999", "Command-Command-49"] {
        put(home.path(), RAYCAST_FILE, format!("<plist version=\"1.0\"><dict><key>raycastGlobalHotkey</key><string>{malformed}</string></dict></plist>").as_bytes());
        let (_, note) = read(home.path(), &installed_launchers()).pop().unwrap();
        assert!(!note.ok, "{malformed}");
        assert_eq!(note.count, 0);
    }
}

#[test]
fn launcher_rows_conflict_only_where_foreground_rules_overlap() {
    let home = tempfile::tempdir().unwrap();
    put(home.path(), KM_FILE, KM_PLIST);
    put(home.path(), RAYCAST_FILE, RAYCAST_PLIST);
    drop(create_store(home.path(), false));
    let shortcuts: Vec<_> = read(home.path(), &installed_launchers()).into_iter().flat_map(|(rows, _)| rows).collect();
    let all = conflicts::find(&shortcuts);
    let space: Vec<_> = all.iter().filter(|c| c.trigger == Trigger::combo(OPT, "Space") && c.kind == Kind::Clash).collect();
    assert_eq!(space.len(), 1);
    assert_eq!(space[0].owners, 3);
    let left = all.iter().find(|c| c.trigger == Trigger::combo(CTRL | SHIFT, "Left")).unwrap();
    assert_eq!(left.kind, Kind::InsideApp);
    assert_eq!(left.owners, 2);

    let only_km = named(&shortcuts, "Page actions").clone();
    let menu = |bundle| Shortcut::new("Other app", "Next page", only_km.trigger.clone(), Scope::App, Origin::MenuFile).bundle(Some(bundle));
    assert!(conflicts::find(&[only_km.clone(), menu("com.apple.Safari")]).is_empty());
    assert_eq!(conflicts::find(&[only_km.clone(), menu("com.apple.TextEdit")])[0].kind, Kind::Blocks);
    assert!(crate::panel::also_active(std::slice::from_ref(&only_km), "com.apple.Safari", &Default::default()).is_empty());
    let usage = crate::usage::attribute(std::slice::from_ref(&only_km), &[
        (only_km.trigger.clone(), "com.apple.TextEdit".into(), 2),
        (only_km.trigger.clone(), "com.apple.Safari".into(), 3),
    ]);
    assert_eq!(usage.per_shortcut, [2]);
}
