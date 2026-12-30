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
const RAYCAST_V2_EXPORT: &[u8] = include_bytes!("../../tests/fixtures/launchers/raycast-v2.rayconfig");
const RAYCAST_CLASSIC_EXPORT: &[u8] = include_bytes!("../../tests/fixtures/launchers/raycast-classic.rayconfig");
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
fn raycast_reads_double_tap_hyper_key_and_v1_plist_fallback() {
    use crate::model::ModifierConstraints;

    let home = tempfile::tempdir().unwrap();
    // Classic v1 plist preserved after v2 migration with double-tap Command and Caps Lock Hyper Key.
    let v1_plist = br#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>raycastGlobalHotkey</key><string>Command-Command</string>
  <key>raycast_hyperKey_state</key>
  <dict>
    <key>enabled</key><true/>
    <key>keyCode</key><integer>57</integer>
    <key>includeShiftKey</key><false/>
  </dict>
</dict></plist>"#;
    put(home.path(), "Library/Preferences/com.raycast.macos.v1.plist", v1_plist);
    let (rows, note) = one_source(home.path());
    assert!(note.ok, "{}", note.status);
    assert_eq!(rows.len(), 2);
    assert_eq!(named(&rows, "Open Raycast").trigger, Trigger::ModTap { mods: CMD, taps: 2 });
    let hyper = named(&rows, "Hyper Key");
    assert_eq!(hyper.trigger, Trigger::combo(0, "Caps Lock"));
    assert!(hyper.detail.contains("⌃⌥⌘") && !hyper.detail.contains("⌃⌥⌘⇧"));
    assert!(fix_for(hyper).how.contains("Hyper Key"));

    // Keycode-encoded double-tap ("Option-58") and directional modifier Hyper Key (224 = Left Control).
    let primary = br#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>raycastGlobalHotkey</key><string>Option-58</string>
  <key>raycast_hyperKey_state</key>
  <dict>
    <key>enabled</key><integer>1</integer>
    <key>keyCode</key><integer>224</integer>
    <key>includeShiftKey</key><integer>1</integer>
  </dict>
</dict></plist>"#;
    put(home.path(), RAYCAST_FILE, primary);
    let (rows, note) = one_source(home.path());
    assert!(note.ok);
    assert_eq!(named(&rows, "Open Raycast").trigger, Trigger::ModTap { mods: OPT, taps: 2 });
    let hyper = named(&rows, "Hyper Key");
    assert_eq!(hyper.trigger, Trigger::ModHold { mods: CTRL });
    assert_eq!(hyper.modifiers, ModifierConstraints { left: CTRL, ..Default::default() });
    assert!(hyper.detail.contains("⌃⌥⌘⇧"));

    // Disabled Hyper Key in primary plist must NOT fall back to an enabled Hyper Key in v1 plist.
    let disabled_hyper = br#"<plist version="1.0"><dict>
      <key>raycastGlobalHotkey</key><string>Shift-60</string>
      <key>raycast_hyperKey_state</key><dict><key>enabled</key><false/><key>keyCode</key><integer>57</integer></dict>
    </dict></plist>"#;
    put(home.path(), RAYCAST_FILE, disabled_hyper);
    // Keep v1 plist with enabled Hyper Key to verify primary plist's disabled state is authoritative.
    let (rows, note) = one_source(home.path());
    assert!(note.ok);
    assert_eq!(rows.len(), 1);
    assert_eq!(named(&rows, "Open Raycast").trigger, Trigger::ModTap { mods: SHIFT, taps: 2 });
}

fn build_raycfg3_fixture(payload_json: &[u8], password: Option<&str>, iv_bytes: &[u8], exported_at: &str) -> Vec<u8> {
    use aes_gcm::aead::consts::{U12, U16};
    use aes_gcm::aead::generic_array::GenericArray;
    use aes_gcm::aead::{AeadInPlace, KeyInit};
    use aes_gcm::{AesGcm, aes::Aes256};
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;

    let mut gz_payload = GzEncoder::new(Vec::new(), Compression::default());
    gz_payload.write_all(payload_json).unwrap();
    let mut body = gz_payload.finish().unwrap();

    let salt = [0x11u8; 16];
    let header_json = if let Some(pw) = password {
        let params = scrypt::Params::new(14, 8, 1, 32).unwrap();
        let mut key = [0u8; 32];
        scrypt::scrypt(pw.as_bytes(), &salt, &params, &mut key).unwrap();
        let tag_bytes: Vec<u8> = match iv_bytes.len() {
            12 => {
                let cipher = AesGcm::<Aes256, U12>::new(GenericArray::from_slice(&key));
                cipher.encrypt_in_place_detached(GenericArray::from_slice(iv_bytes), b"", &mut body).unwrap().to_vec()
            }
            16 => {
                let cipher = AesGcm::<Aes256, U16>::new(GenericArray::from_slice(&key));
                cipher.encrypt_in_place_detached(GenericArray::from_slice(iv_bytes), b"", &mut body).unwrap().to_vec()
            }
            _ => panic!("unexpected iv len"),
        };
        body.extend_from_slice(&tag_bytes);
        let to_hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        serde_json::json!({
            "exportedAt": exported_at,
            "appVersion": "2.18.1.0",
            "schemaVersion": 3,
            "encryption": { "iv": to_hex(iv_bytes), "salt": to_hex(&salt) }
        })
    } else {
        serde_json::json!({
            "exportedAt": exported_at,
            "appVersion": "2.18.1.0",
            "schemaVersion": 3
        })
    };

    let mut gz_header = GzEncoder::new(Vec::new(), Compression::default());
    gz_header.write_all(header_json.to_string().as_bytes()).unwrap();
    let header_gz = gz_header.finish().unwrap();

    let mut out = Vec::new();
    out.extend_from_slice(b"RAYCFG3\n");
    out.extend_from_slice(&(header_gz.len() as u32).to_le_bytes());
    out.extend_from_slice(&header_gz);
    out.extend_from_slice(&body);
    out
}

fn build_native_v2_envelope_fixture(payload_json: &[u8], password: Option<&str>, iv_bytes: &[u8], schema_version: u32) -> Vec<u8> {
    use aes_gcm::aead::consts::{U12, U16};
    use aes_gcm::aead::generic_array::GenericArray;
    use aes_gcm::aead::{AeadInPlace, KeyInit};
    use aes_gcm::{AesGcm, aes::Aes256};
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;

    let mut inner = if schema_version >= 2 {
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(payload_json).unwrap();
        gz.finish().unwrap()
    } else {
        payload_json.to_vec()
    };

    let to_hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    let envelope = if let Some(pw) = password {
        let salt = [0x22u8; 16];
        let params = scrypt::Params::new(14, 8, 1, 32).unwrap();
        let mut key = [0u8; 32];
        scrypt::scrypt(pw.as_bytes(), &salt, &params, &mut key).unwrap();
        let tag_bytes: Vec<u8> = match iv_bytes.len() {
            12 => {
                let cipher = AesGcm::<Aes256, U12>::new(GenericArray::from_slice(&key));
                cipher.encrypt_in_place_detached(GenericArray::from_slice(iv_bytes), b"", &mut inner).unwrap().to_vec()
            }
            16 => {
                let cipher = AesGcm::<Aes256, U16>::new(GenericArray::from_slice(&key));
                cipher.encrypt_in_place_detached(GenericArray::from_slice(iv_bytes), b"", &mut inner).unwrap().to_vec()
            }
            _ => panic!("unexpected iv len"),
        };
        serde_json::json!({
            "schemaVersion": schema_version,
            "encryption": { "salt": to_hex(&salt), "iv": to_hex(iv_bytes), "authTag": to_hex(&tag_bytes) },
            "data": to_hex(&inner)
        })
    } else {
        serde_json::json!({
            "schemaVersion": schema_version,
            "data": to_hex(&inner)
        })
    };

    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    gz.write_all(envelope.to_string().as_bytes()).unwrap();
    gz.finish().unwrap()
}

#[test]
fn raycast_v2_rayconfig_import_extracts_hotkeys_scrubs_secrets_and_merges_with_plist() {
    use super::raycast_import::{self, ImportError, SNAPSHOT_FILE};
    use crate::model::ModifierConstraints;

    let payload = serde_json::json!({
        "ai": { "chats": [{ "prompt": "TOP_SECRET_AI_PROMPT_999" }] },
        "clipboardHistory": { "entries": [{ "text": "SUPER_SECRET_CLIPBOARD_TOKEN_888" }] },
        "notes": { "notes": [{ "content": "PRIVATE_NOTE_BODY_777" }] },
        "snippets": { "snippets": [{ "text": "SENSITIVE_SNIPPET_666" }] },
        "nodeExtensions": {
            "extensions": [
                { "uuid": "11111111-2222-3333-4444-555555555555", "name": "github", "author": "raycast" }
            ]
        },
        "quicklinks": {
            "quicklinks": [{ "id": "0a1b2c3d-1111-2222-3333-444444444444", "name": "Keyclash Docs", "link": "https://secret.internal/token=ABC" }]
        },
        "windowLayouts": {
            "windowLayouts": [{ "id": "9f8e7d6c-aaaa-bbbb-cccc-dddddddddddd", "name": "Coding Split", "layouts": [] }]
        },
        "settings": {
            "general": {
                "globalHotkey": {
                    "kind": { "type": "SingleStep", "shortcut": { "modifiers": [{ "modifier": "Meta" }], "key": { "type": "LayoutIndependent", "code": 49 } } },
                    "locality": "Global"
                },
                "hyperKeyCode": "caps_lock",
                "hyperKeyIncludeShift": true
            },
            "internalExtensions": [
                { "id": "e:r:system", "enabled": true }
            ],
            "nodeExtensions": [
                { "id": "e:n:99999999-8888-7777-6666-555555555555", "enabled": false }
            ],
            "commands": [
                {
                    "id": "c:r:system::-::sleep",
                    "enabled": true,
                    "macosHotkey": {
                        "kind": { "type": "SingleStep", "shortcut": { "modifiers": [{ "modifier": "Ctrl" }, { "modifier": "Alt" }], "key": { "type": "LayoutDependent", "keyType": { "type": "Character", "equivalent": "s" } } } }
                    }
                },
                {
                    "id": "c:n:99999999-8888-7777-6666-555555555555::-::hidden-action",
                    "extensionId": "e:n:99999999-8888-7777-6666-555555555555",
                    "enabled": true,
                    "macosHotkey": {
                        "kind": { "type": "SingleStep", "shortcut": { "modifiers": [{ "modifier": "Meta" }], "key": { "type": "LayoutIndependent", "code": 1 } } }
                    }
                },
                {
                    "id": "clipboardHistory",
                    "enabled": true,
                    "macosHotkey": {
                        "kind": { "type": "SingleStep", "shortcut": { "modifiers": [{ "modifier": "Meta" }, { "modifier": "Shift" }], "key": { "type": "LayoutDependent", "keyType": { "type": "Character", "equivalent": "v" } } } }
                    },
                    "meta": { "apiKey": "SECRET_EXT_API_KEY_555" }
                },
                {
                    "id": "c:n:11111111-2222-3333-4444-555555555555::-::search-issues",
                    "enabled": true,
                    "macosHotkey": {
                        "kind": { "type": "DoubleTap", "shortcut": { "modifier": { "modifier": "Alt", "directionality": "right" } } }
                    }
                },
                {
                    "id": "c:r:quicklinks::*::quicklink::=::0a1b2c3d-1111-2222-3333-444444444444",
                    "enabled": true,
                    "macosHotkey": {
                        "kind": { "type": "SingleStep", "shortcut": { "modifiers": [{ "modifier": "Ctrl" }, { "modifier": "Alt" }], "key": { "type": "LayoutDependent", "keyType": { "type": "Control", "key": "ArrowLeft" } } } }
                    }
                },
                {
                    "id": "c:r:window-management::*::layoutGroup::=::9f8e7d6c-aaaa-bbbb-cccc-dddddddddddd",
                    "enabled": true,
                    "macosHotkey": {
                        "kind": { "type": "SingleKey", "shortcut": { "type": "Key", "key": { "type": "LayoutDependent", "keyType": { "type": "Control", "key": "F13" } } } }
                    }
                },
                {
                    "id": "c:r:applications::*::application::=::/Applications/Safari.app",
                    "enabled": true,
                    "macosHotkey": {
                        "kind": { "type": "SingleStep", "shortcut": { "modifiers": [{ "modifier": "Alt" }], "key": { "type": "LayoutIndependent", "code": 1 } } }
                    }
                },
                {
                    "id": "c:r:script-commands::*::scriptCommand::=::/Users/alice/secret-client/deploy.sh",
                    "enabled": true,
                    "macosHotkey": {
                        "kind": { "type": "SingleStep", "shortcut": { "modifiers": [{ "modifier": "Ctrl" }, { "modifier": "Shift" }], "key": { "type": "LayoutIndependent", "code": 2 } } }
                    }
                },
                {
                    "id": "disabled-cmd",
                    "enabled": false,
                    "macosHotkey": {
                        "kind": { "type": "SingleStep", "shortcut": { "modifiers": [{ "modifier": "Meta" }], "key": { "type": "LayoutIndependent", "code": 0 } } }
                    }
                },
                {
                    "id": "chord-cmd",
                    "enabled": true,
                    "macosHotkey": {
                        "kind": { "type": "MultiStep", "shortcut": {} }
                    }
                },
                {
                    "id": "malformed-cmd",
                    "enabled": true,
                    "macosHotkey": {}
                },
                {
                    "id": "uppercase-cmd",
                    "enabled": true,
                    "macosHotkey": {
                        "kind": { "type": "SingleStep", "shortcut": { "modifiers": [{ "modifier": "Meta" }], "key": { "type": "LayoutDependent", "keyType": { "type": "Character", "equivalent": "V" } } } }
                    }
                }
            ]
        }
    });

    let pw = "correct-horse-battery";
    let raycfg = build_raycfg3_fixture(payload.to_string().as_bytes(), Some(pw), &[0x33u8; 16], "2026-12-26T10:00:00.000Z");

    let home = tempfile::tempdir().unwrap();
    let export_path = home.path().join("Raycast-X-2026.rayconfig");
    fs::write(&export_path, &raycfg).unwrap();
    let data_dir = home.path().join("Library/Application Support/Keyclash");

    // Empty password rejected.
    let mut empty_pw = String::new();
    assert_eq!(raycast_import::import_file_into(&export_path, &mut empty_pw, &data_dir).unwrap_err(), ImportError::PasswordRequired);

    // Wrong password rejected and input buffer wiped.
    let mut wrong_pw = "wrong-passphrase".to_string();
    assert_eq!(raycast_import::import_file_into(&export_path, &mut wrong_pw, &data_dir).unwrap_err(), ImportError::WrongPassword);
    assert!(wrong_pw.is_empty());

    // Tampered auth tag rejected.
    let mut tampered = raycfg.clone();
    *tampered.last_mut().unwrap() ^= 0xff;
    assert_eq!(raycast_import::parse_rayconfig_bytes(&tampered, pw).unwrap_err(), ImportError::WrongPassword);

    // Valid import succeeds and wipes password buffer; malformed entry and disabled-extension command skipped; uppercase 'V' does not add Shift.
    let mut good_pw = pw.to_string();
    let snap = raycast_import::import_file_into(&export_path, &mut good_pw, &data_dir).unwrap();
    assert!(good_pw.is_empty());
    assert_eq!(snap.skipped_multi_step, 1);
    assert_eq!(snap.export_date(), Some("2026-12-26"));
    assert_eq!(snap.shortcuts.len(), 10);
    assert_eq!(named(&snap.shortcuts, "System › Sleep").trigger, Trigger::combo(CTRL | OPT, "S"));
    assert_eq!(named(&snap.shortcuts, "Open Safari").trigger, Trigger::combo(OPT, "S"));
    assert_eq!(named(&snap.shortcuts, "Script › deploy").trigger, Trigger::combo(CTRL | SHIFT, "D"));
    assert_eq!(named(&snap.shortcuts, "Uppercase Cmd").trigger, Trigger::combo(CMD, "V"));
    assert!(snap.shortcuts.iter().all(|s| s.estimated && s.is_custom()));
    assert!(!snap.shortcuts.iter().any(|s| s.action.contains("Disabled") || s.action.contains("Hidden")));

    // Saved snapshot permissions must be 0600 on Unix.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(data_dir.join(SNAPSHOT_FILE)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    // Secret-scrubbing invariant: zero sensitive data, password, filesystem paths, or raw UUIDs on disk.
    let saved_text = fs::read_to_string(data_dir.join(SNAPSHOT_FILE)).unwrap();
    for secret in [
        pw,
        "TOP_SECRET_AI_PROMPT_999",
        "SUPER_SECRET_CLIPBOARD_TOKEN_888",
        "PRIVATE_NOTE_BODY_777",
        "SENSITIVE_SNIPPET_666",
        "SECRET_EXT_API_KEY_555",
        "secret.internal",
        "11111111-2222-3333-4444-555555555555",
        "0a1b2c3d-1111-2222-3333-444444444444",
        "9f8e7d6c-aaaa-bbbb-cccc-dddddddddddd",
        "alice",
        "secret-client",
        "/Users/",
    ] {
        assert!(!saved_text.contains(secret), "snapshot leaked {secret}");
    }

    // Importing unrelated JSON files (including one with a generic "settings" object) must fail
    // with UnsupportedFormat and NOT wipe the valid snapshot.
    for (fname, content) in [
        ("package.json", br#"{"name":"some-npm-package","version":"1.0"}"#.as_slice()),
        ("app.json", br#"{"name":"my-app","settings":{"theme":"dark"}}"#.as_slice()),
    ] {
        let unrelated = home.path().join(fname);
        fs::write(&unrelated, content).unwrap();
        let mut dummy_pw = String::new();
        assert_eq!(
            raycast_import::import_file_into(&unrelated, &mut dummy_pw, &data_dir).unwrap_err(),
            ImportError::UnsupportedFormat,
            "unrelated file {fname} should be rejected"
        );
        assert_eq!(raycast_import::load_snapshot(&data_dir).unwrap().shortcuts.len(), 10);
    }

    // Fresh Raycast v2 (only encrypted settings_v2.db + imported snapshot, plus stale v1 plist):
    // Imported v2 snapshot (Cmd+Space) MUST win over stale pre-migration v1 plist (Opt+Space).
    put(home.path(), "Library/Application Support/com.raycast.macos/settings_v2.db", b"encrypted");
    put(home.path(), "Library/Preferences/com.raycast.macos.v1.plist", RAYCAST_PLIST);
    let (rows, note) = one_source(home.path());
    assert!(note.ok, "{}", note.status);
    assert!(note.status.contains("2026-12-26"));
    assert_eq!(rows.len(), 10);
    assert_eq!(named(&rows, "Open Raycast").trigger, Trigger::combo(CMD, "Space"));
    assert_eq!(named(&rows, "Hyper Key").trigger, Trigger::combo(0, "Caps Lock"));
    assert_eq!(named(&rows, "Clipboard History").trigger, Trigger::combo(CMD | SHIFT, "V"));
    let gh = named(&rows, "Github › Search Issues");
    assert_eq!(gh.trigger, Trigger::ModTap { mods: OPT, taps: 2 });
    assert_eq!(gh.modifiers, ModifierConstraints { right: OPT, ..Default::default() });
    assert_eq!(named(&rows, "Quicklink › Keyclash Docs").trigger, Trigger::combo(CTRL | OPT, "Left"));
    assert_eq!(named(&rows, "Window Layout › Coding Split").trigger, Trigger::combo(0, "F13"));
    assert!(fix_for(gh).how.contains("Settings › Extensions"));

    // The same scan can be displayed in a different language without changing
    // command identity, user names, or the date from the export.
    {
        let _guard = crate::i18n::with_test_lang(crate::i18n::Lang::Ja);
        let link = named(&rows, "Quicklink › Keyclash Docs");
        assert_eq!(link.display_action(), "クイックリンク › Keyclash Docs");
        assert_eq!(gh.display_action(), "Github › Search Issues");
        assert!(fix_for(link).how.contains("「クイックリンク › Keyclash Docs」"));
        assert_eq!(link.display_detail(), "Raycastの書き出しファイル (2026-12-26) · コマンド");
        assert_eq!(named(&rows, "Open Raycast").display_action(), "Raycastを開く");
        assert_eq!(named(&rows, "Hyper Key").display_action(), "Hyperキー");
        assert_eq!(named(&rows, "Clipboard History").display_action(), "クリップボード履歴");
        let status = crate::i18n::source_note_status(&note.status);
        assert!(status.contains("2026-12-26") && status.contains("暗号化"));
    }

    // Live primary plist with explicit empty launcher hotkey & disabled Hyper Key MUST block
    // imported snapshot Open Raycast and Hyper Key rows (zero ghost bindings).
    let explicit_off = br#"<plist version="1.0"><dict>
      <key>raycastGlobalHotkey</key><string></string>
      <key>raycast_hyperKey_state</key><dict><key>enabled</key><false/><key>keyCode</key><integer>57</integer></dict>
    </dict></plist>"#;
    put(home.path(), RAYCAST_FILE, explicit_off);
    let (rows, note) = one_source(home.path());
    assert!(note.ok);
    assert!(!rows.iter().any(|s| s.action == "Open Raycast"), "empty live raycastGlobalHotkey must suppress imported Open Raycast");
    assert!(!rows.iter().any(|s| s.action == "Hyper Key"), "disabled live Hyper Key must suppress imported Hyper Key");
    assert_eq!(rows.len(), 8);

    // Live primary plaintext plist overrides imported Open Raycast without duplicating it.
    put(home.path(), RAYCAST_FILE, RAYCAST_PLIST);
    let (rows, note) = one_source(home.path());
    assert!(note.ok);
    assert_eq!(rows.iter().filter(|s| s.action == "Open Raycast").count(), 1);
    assert_eq!(named(&rows, "Open Raycast").trigger, Trigger::combo(OPT, "Space"));
    assert!(!named(&rows, "Open Raycast").estimated);
    assert!(named(&rows, "Clipboard History").estimated);

    // Clearing imported snapshot reverts cleanly to plist-only.
    raycast_import::clear_snapshot(&data_dir).unwrap();
    let (rows, note) = one_source(home.path());
    assert!(note.ok);
    assert_eq!(rows.len(), 1);
    assert!(note.status.contains("Command and extension hotkeys are unavailable"));
}

#[test]
fn raycast_classic_cbc_and_native_v2_envelope_imports_and_corrupt_inputs_fail_soft() {
    use super::raycast_import::{self, ImportError, SNAPSHOT_FILE};

    // 1. Real Node.js-encrypted Raycast Classic AES-256-CBC export (`builtin_package_*` schema,
    //    with leading IV byte 0x7b '{' to verify binary CBC files aren't misrouted as JSON).
    assert_eq!(RAYCAST_CLASSIC_EXPORT[0], b'{');
    assert_eq!(
        raycast_import::parse_rayconfig_bytes(RAYCAST_CLASSIC_EXPORT, "").unwrap_err(),
        ImportError::PasswordRequired
    );
    assert_eq!(
        raycast_import::parse_rayconfig_bytes(RAYCAST_CLASSIC_EXPORT, "wrong-password").unwrap_err(),
        ImportError::WrongPassword
    );
    let home = tempfile::tempdir().unwrap();
    let classic_path = home.path().join("classic.rayconfig");
    fs::write(&classic_path, RAYCAST_CLASSIC_EXPORT).unwrap();
    let data_dir = home.path().join("Library/Application Support/Keyclash");
    let mut pw = "classic-cbc-password".to_string();
    let snap = raycast_import::import_file_into(&classic_path, &mut pw, &data_dir).unwrap();
    assert!(pw.is_empty());
    assert_eq!(snap.shortcuts.len(), 8);
    assert_eq!(named(&snap.shortcuts, "Open Raycast").trigger, Trigger::combo(OPT, "Space"));
    assert_eq!(named(&snap.shortcuts, "Hyper Key").trigger, Trigger::combo(0, "Caps Lock"));
    assert_eq!(named(&snap.shortcuts, "Clipboard History").trigger, Trigger::combo(CMD | SHIFT, "V"));
    assert_eq!(named(&snap.shortcuts, "Github › Search Prs").trigger, Trigger::combo(CTRL | OPT, "P"));
    assert_eq!(named(&snap.shortcuts, "Github › My Issues").trigger, Trigger::combo(CTRL | OPT, "I"));
    assert_eq!(named(&snap.shortcuts, "Quicklink › PR Queue").trigger, Trigger::combo(CMD | OPT, "L"));
    assert_eq!(named(&snap.shortcuts, "Quicklink › Team Wiki").trigger, Trigger::combo(CMD | OPT, "W"));
    assert_eq!(named(&snap.shortcuts, "Open Safari").trigger, Trigger::combo(OPT, "S"));

    let saved = fs::read_to_string(data_dir.join(SNAPSHOT_FILE)).unwrap();
    for secret in ["classic-cbc-password", "CLASSIC_SECRET_CLIPBOARD", "CLASSIC_SECRET_NOTE", "secret.classic.invalid"] {
        assert!(!saved.contains(secret), "classic snapshot leaked {secret}");
    }

    // 2. Unencrypted Classic gzipped JSON with disabled Hyper Key missing keyCode and raycastScript_ path scrubbing.
    let unenc_classic = serde_json::json!({
        "builtin_package_raycastPreferences": {
            "preferencesGeneral": { "raycastGlobalHotkey": "Command-Command" },
            "preferencesAdvanced": { "raycast_hyperKey_state": { "enabled": false } }
        },
        "builtin_package_rootSearch": {
            "rootSearch": [
                { "key": "raycastScript_/Users/bob/private-repo/sync.sh", "type": "scriptCommand", "hotkey": "Control-Option-1" }
            ]
        }
    });
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    std::io::Write::write_all(&mut gz, unenc_classic.to_string().as_bytes()).unwrap();
    let unenc_snap = raycast_import::parse_rayconfig_bytes(&gz.finish().unwrap(), "").unwrap();
    assert_eq!(unenc_snap.shortcuts.len(), 2);
    assert_eq!(named(&unenc_snap.shortcuts, "Open Raycast").trigger, Trigger::ModTap { mods: CMD, taps: 2 });
    assert_eq!(named(&unenc_snap.shortcuts, "Script › sync").trigger, Trigger::combo(CTRL | OPT, "S"));
    let unenc_json = serde_json::to_string(&unenc_snap).unwrap();
    assert!(!unenc_json.contains("bob") && !unenc_json.contains("private-repo"));

    // 3. Older Raycast v2 native envelope (`{ schemaVersion: 2, encryption: { salt, iv, authTag }, data }`) -> V2ExportPayload.
    let v2_body = serde_json::json!({
        "settings": {
            "general": {
                "globalHotkey": {
                    "kind": { "type": "SingleStep", "shortcut": { "modifiers": [{ "modifier": "Alt" }], "key": { "type": "LayoutIndependent", "code": 49 } } }
                }
            },
            "commands": []
        }
    });
    let native_v2 = build_native_v2_envelope_fixture(v2_body.to_string().as_bytes(), Some("native-pw-123"), &[0x44u8; 12], 2);
    let snap_v2 = raycast_import::parse_rayconfig_bytes(&native_v2, "native-pw-123").unwrap();
    assert_eq!(snap_v2.shortcuts.len(), 1);
    assert_eq!(named(&snap_v2.shortcuts, "Open Raycast").trigger, Trigger::combo(OPT, "Space"));

    // 4. Malformed / unrelated inputs fail softly with typed errors.
    assert_eq!(raycast_import::parse_rayconfig_bytes(b"not a rayconfig", "").unwrap_err(), ImportError::UnsupportedFormat);
    assert_eq!(raycast_import::parse_rayconfig_bytes(br#"{"name":"pkg","version":"1.0"}"#, "").unwrap_err(), ImportError::UnsupportedFormat);
    assert_eq!(raycast_import::parse_rayconfig_bytes(br#"{"name":"my-app","settings":{"theme":"dark"}}"#, "").unwrap_err(), ImportError::UnsupportedFormat);
    assert_eq!(raycast_import::parse_rayconfig_bytes(b"RAYCFG3\n\x00\x00\x00\x00", "").unwrap_err(), ImportError::CorruptFile);
    assert_eq!(raycast_import::parse_rayconfig_bytes(b"RAYCFG3\n\xff\xff\xff\x7f", "").unwrap_err(), ImportError::CorruptFile);
}

#[test]
fn raycast_v2_nodejs_generated_fixture_decrypts_and_scrubs_secrets() {
    use super::raycast_import::{self, ImportError, SNAPSHOT_FILE};
    use crate::model::ModifierConstraints;

    assert_eq!(
        raycast_import::parse_rayconfig_bytes(RAYCAST_V2_EXPORT, "wrong-password").unwrap_err(),
        ImportError::WrongPassword
    );
    let home = tempfile::tempdir().unwrap();
    let export_path = home.path().join("raycast-v2.rayconfig");
    fs::write(&export_path, RAYCAST_V2_EXPORT).unwrap();
    let data_dir = home.path().join("Library/Application Support/Keyclash");
    let mut pw = "keyclash-test-password".to_string();
    let snap = raycast_import::import_file_into(&export_path, &mut pw, &data_dir).unwrap();
    assert!(pw.is_empty());
    assert_eq!(snap.export_date(), Some("2026-12-26"));
    assert_eq!(snap.shortcuts.len(), 5);
    assert_eq!(named(&snap.shortcuts, "Open Raycast").trigger, Trigger::combo(OPT, "Space"));
    assert_eq!(named(&snap.shortcuts, "Hyper Key").trigger, Trigger::combo(0, "Caps Lock"));
    assert_eq!(named(&snap.shortcuts, "Clipboard History").trigger, Trigger::combo(CMD | SHIFT, "V"));
    assert_eq!(named(&snap.shortcuts, "Linear › Create Issue").trigger, Trigger::combo(CTRL | OPT | CMD, "L"));
    let ql = named(&snap.shortcuts, "Quicklink › Status Page");
    assert_eq!(ql.trigger, Trigger::ModTap { mods: CMD, taps: 2 });
    assert_eq!(ql.modifiers, ModifierConstraints { left: CMD, ..Default::default() });

    let saved = fs::read_to_string(data_dir.join(SNAPSHOT_FILE)).unwrap();
    for secret in ["keyclash-test-password", "NODE_FIXTURE_SECRET_AI", "NODE_FIXTURE_SECRET_CLIPBOARD", "private.invalid"] {
        assert!(!saved.contains(secret), "fixture secret leaked: {secret}");
    }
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
