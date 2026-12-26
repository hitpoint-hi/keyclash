//! Privacy-first parser and local shortcut snapshot cache for user-exported Raycast `.rayconfig` files.
//!
//! Security & privacy invariants:
//! - Only reads a file explicitly chosen by the user. Never touches macOS Keychain or Raycast's
//!   private automatic backup directory.
//! - The export passphrase is held strictly in memory inside `Zeroizing<String>`, never logged or
//!   persisted, and wiped immediately after key derivation.
//! - Only hotkey bindings and command/extension/quicklink/window-layout display names are extracted.
//!   AI chats, clipboard history, notes, snippets, and extension secrets are skipped during
//!   deserialization and never written to Keyclash's data directory.

use super::RAYCAST;
use crate::keys::{clean_trigger, key_from_char, keycode_key};
use crate::model::{CMD, CTRL, FN, ModifierConstraints, OPT, Origin, SHIFT, Scope, Shortcut, Trigger};
use aes_gcm::aead::consts::{U12, U16};
use aes_gcm::aead::generic_array::GenericArray;
use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{AesGcm, aes::Aes256};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use zeroize::{Zeroize, Zeroizing};

pub const SNAPSHOT_FILE: &str = "raycast-import.json";
pub const SNAPSHOT_SCHEMA_VERSION: u8 = 1;
pub const EXPORT_DETAIL_PREFIX: &str = "Raycast export";

const RAYCFG3_MAGIC: &[u8; 8] = b"RAYCFG3\n";
const MAX_RAYCFG3_HEADER_BYTES: usize = 1_048_576;
const MAX_FILE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_UNCOMPRESSED_BYTES: usize = 256 * 1024 * 1024;
const GCM_TAG_LEN: usize = 16;

/// Persisted snapshot of ONLY the extracted Raycast shortcuts (no secrets, no raw `.rayconfig`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RaycastSnapshot {
    pub schema_version: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exported_at: Option<String>,
    pub imported_at_unix: u64,
    pub shortcuts: Vec<Shortcut>,
    #[serde(default)]
    pub skipped_multi_step: usize,
}

impl RaycastSnapshot {
    /// YYYY-MM-DD date string extracted from `exported_at`, when present and well-formed.
    pub fn export_date(&self) -> Option<&str> {
        let s = self.exported_at.as_deref()?;
        let date = s.get(..10)?;
        let b = date.as_bytes();
        if b.len() == 10
            && b[4] == b'-'
            && b[7] == b'-'
            && b.iter().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
        {
            Some(date)
        } else {
            None
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportError {
    FileNotFound,
    FileTooLarge,
    ReadFailed(String),
    PasswordRequired,
    WrongPassword,
    UnsupportedFormat(String),
    CorruptFile(String),
    SaveFailed(String),
}

impl ImportError {
    pub fn message(&self) -> String {
        let zh = crate::i18n::is_zh();
        match self {
            ImportError::FileNotFound => {
                if zh { "找不到所选的 .rayconfig 文件。".into() } else { "The selected .rayconfig file was not found.".into() }
            }
            ImportError::FileTooLarge => {
                if zh { "所选 .rayconfig 文件过大，无法导入。".into() } else { "The selected .rayconfig file is too large to import.".into() }
            }
            ImportError::ReadFailed(e) => {
                if zh { format!("无法读取该文件：{e}") } else { format!("Could not read that file: {e}") }
            }
            ImportError::PasswordRequired => {
                if zh { "此 .rayconfig 文件已加密，请输入你在 Raycast 中设置的导出密码。".into() } else { "This .rayconfig file is encrypted. Enter the export password you set in Raycast.".into() }
            }
            ImportError::WrongPassword => {
                if zh { "导出密码不正确，或文件已损坏。".into() } else { "Incorrect export password, or the file is damaged.".into() }
            }
            ImportError::UnsupportedFormat(detail) => {
                if zh { format!("不支持的 .rayconfig 格式：{detail}") } else { format!("Unsupported .rayconfig format: {detail}") }
            }
            ImportError::CorruptFile(detail) => {
                if zh { format!("该 .rayconfig 文件已损坏或不完整：{detail}") } else { format!("This .rayconfig file is damaged or incomplete: {detail}") }
            }
            ImportError::SaveFailed(e) => {
                if zh { format!("无法保存提取后的快捷键：{e}") } else { format!("Could not save extracted shortcuts: {e}") }
            }
        }
    }
}

/// Read the saved Raycast shortcut snapshot from Keyclash's data directory, if any.
pub fn load_snapshot(data_dir: &Path) -> Option<RaycastSnapshot> {
    let snap: RaycastSnapshot = crate::sources::read_json(&data_dir.join(SNAPSHOT_FILE))?;
    (snap.schema_version == SNAPSHOT_SCHEMA_VERSION).then_some(snap)
}

/// Remove the saved Raycast shortcut snapshot from Keyclash's data directory.
pub fn clear_snapshot(data_dir: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(data_dir.join(SNAPSHOT_FILE)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Import a user-selected `.rayconfig` file into `data_dir/raycast-import.json`.
///
/// The caller's `password` buffer is moved into a `Zeroizing<String>` and immediately cleared
/// so it never lingers in UI state regardless of success or failure.
pub fn import_file_into(
    source_path: &Path,
    password: &mut String,
    data_dir: &Path,
) -> Result<RaycastSnapshot, ImportError> {
    let secret = Zeroizing::new(std::mem::take(password));
    password.zeroize();

    let meta = match std::fs::metadata(source_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(ImportError::FileNotFound),
        Err(e) => return Err(ImportError::ReadFailed(e.to_string())),
    };
    if !meta.is_file() {
        return Err(ImportError::ReadFailed("not a regular file".into()));
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(ImportError::FileTooLarge);
    }
    let raw = Zeroizing::new(
        std::fs::read(source_path).map_err(|e| ImportError::ReadFailed(e.to_string()))?,
    );
    let snapshot = parse_rayconfig_bytes(&raw, &secret)?;
    let bytes = serde_json::to_vec_pretty(&snapshot)
        .map_err(|e| ImportError::SaveFailed(e.to_string()))?;
    let dest = data_dir.join(SNAPSHOT_FILE);
    crate::sources::write_atomic(&dest, &bytes)
        .map_err(|e| ImportError::SaveFailed(e.to_string()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o600));
    }
    Ok(snapshot)
}

/// Parse an in-memory `.rayconfig` payload (Raycast v2 `RAYCFG3\n` or Classic v1/v2 gzipped JSON).
pub fn parse_rayconfig_bytes(bytes: &[u8], password: &str) -> Result<RaycastSnapshot, ImportError> {
    if bytes.starts_with(RAYCFG3_MAGIC) {
        parse_raycfg3(bytes, password)
    } else if bytes.starts_with(&[0x1f, 0x8b]) {
        parse_classic_gzip(bytes, password)
    } else if bytes.first().is_some_and(|b| b.is_ascii_whitespace() || *b == b'{') {
        // Tolerate an already-decompressed Classic JSON export (for example from dotfiles/scripts).
        parse_classic_envelope_or_body(bytes, password)
    } else {
        Err(ImportError::UnsupportedFormat("unrecognized file header".into()))
    }
}

// ---------------------------------------------------------------- Raycast v2 (RAYCFG3)

#[derive(Deserialize)]
struct Raycfg3Header {
    #[serde(rename = "exportedAt")]
    exported_at: Option<String>,
    #[serde(rename = "schemaVersion")]
    schema_version: Option<u32>,
    encryption: Option<Raycfg3Encryption>,
}

#[derive(Deserialize)]
struct Raycfg3Encryption {
    iv: String,
    salt: String,
}

fn parse_raycfg3(bytes: &[u8], password: &str) -> Result<RaycastSnapshot, ImportError> {
    let prefix_len = RAYCFG3_MAGIC.len() + 4;
    if bytes.len() < prefix_len {
        return Err(ImportError::CorruptFile("truncated RAYCFG3 header".into()));
    }
    let header_len = u32::from_le_bytes(
        bytes[RAYCFG3_MAGIC.len()..prefix_len].try_into().unwrap(),
    ) as usize;
    if header_len == 0 || header_len > MAX_RAYCFG3_HEADER_BYTES {
        return Err(ImportError::CorruptFile("implausible RAYCFG3 header length".into()));
    }
    let payload_start = prefix_len
        .checked_add(header_len)
        .filter(|&end| end <= bytes.len())
        .ok_or_else(|| ImportError::CorruptFile("truncated RAYCFG3 header bytes".into()))?;
    let header_json = gunzip_bounded(&bytes[prefix_len..payload_start], MAX_RAYCFG3_HEADER_BYTES)?;
    let header: Raycfg3Header = serde_json::from_slice(&header_json)
        .map_err(|e| ImportError::CorruptFile(format!("invalid RAYCFG3 header JSON: {e}")))?;
    if let Some(ver) = header.schema_version && ver != 3 {
        return Err(ImportError::UnsupportedFormat(format!("RAYCFG3 schemaVersion {ver}")));
    }
    let payload = &bytes[payload_start..];
    if payload.is_empty() {
        return Err(ImportError::CorruptFile("empty RAYCFG3 payload".into()));
    }

    let decrypted_gz: Zeroizing<Vec<u8>> = if let Some(enc) = header.encryption {
        if password.is_empty() {
            return Err(ImportError::PasswordRequired);
        }
        if payload.len() <= GCM_TAG_LEN {
            return Err(ImportError::CorruptFile("missing authentication tag".into()));
        }
        let salt = decode_hex(&enc.salt).ok_or_else(|| ImportError::CorruptFile("invalid salt hex".into()))?;
        let iv = decode_hex(&enc.iv).ok_or_else(|| ImportError::CorruptFile("invalid iv hex".into()))?;
        let split = payload.len() - GCM_TAG_LEN;
        let tag = &payload[split..];
        let mut buf = Zeroizing::new(payload[..split].to_vec());
        decrypt_aes256_gcm_scrypt(password, &salt, &iv, tag, &mut buf)?;
        buf
    } else {
        Zeroizing::new(payload.to_vec())
    };

    let json_bytes = gunzip_bounded(&decrypted_gz, MAX_UNCOMPRESSED_BYTES)?;
    let doc: V2ExportPayload = serde_json::from_slice(&json_bytes)
        .map_err(|e| ImportError::CorruptFile(format!("invalid Raycast v2 payload JSON: {e}")))?;
    Ok(extract_v2_shortcuts(doc, header.exported_at))
}

#[derive(Deserialize, Default)]
struct V2ExportPayload {
    #[serde(default)]
    settings: Option<V2SettingsCategory>,
    #[serde(default, rename = "nodeExtensions")]
    node_extensions: Option<V2NodeExtensionsCategory>,
    #[serde(default)]
    quicklinks: Option<V2QuicklinksCategory>,
    #[serde(default, rename = "windowLayouts")]
    window_layouts: Option<V2WindowLayoutsCategory>,
}

#[derive(Deserialize, Default)]
struct V2SettingsCategory {
    #[serde(default)]
    general: Option<V2GeneralSettings>,
    #[serde(default)]
    commands: Vec<V2CommandSetting>,
}

#[derive(Deserialize, Default)]
struct V2GeneralSettings {
    #[serde(default, rename = "globalHotkey")]
    global_hotkey: Option<V2Hotkey>,
    #[serde(default, rename = "hyperKeyCode")]
    hyper_key_code: Option<String>,
    #[serde(default, rename = "hyperKeyIncludeShift")]
    hyper_key_include_shift: Option<bool>,
}

#[derive(Deserialize)]
struct V2CommandSetting {
    id: String,
    #[serde(default, rename = "extensionId")]
    extension_id: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default, rename = "macosHotkey")]
    macos_hotkey: Option<V2Hotkey>,
    #[serde(default)]
    hotkey: Option<V2Hotkey>,
}

#[derive(Deserialize, Default)]
struct V2NodeExtensionsCategory {
    #[serde(default)]
    extensions: Vec<V2NodeExtension>,
}

#[derive(Deserialize)]
struct V2NodeExtension {
    #[serde(default)]
    uuid: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    author: Option<String>,
    #[serde(default)]
    owner: Option<String>,
}

#[derive(Deserialize, Default)]
struct V2QuicklinksCategory {
    #[serde(default)]
    quicklinks: Vec<V2Quicklink>,
}

#[derive(Deserialize)]
struct V2Quicklink {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize, Default)]
struct V2WindowLayoutsCategory {
    #[serde(default, rename = "windowLayouts")]
    window_layouts: Vec<V2WindowLayoutGroup>,
}

#[derive(Deserialize)]
struct V2WindowLayoutGroup {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    layouts: Vec<V2WindowLayout>,
}

#[derive(Deserialize)]
struct V2WindowLayout {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize)]
struct V2Hotkey {
    kind: V2HotkeyKind,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum V2HotkeyKind {
    SingleStep {
        shortcut: V2SingleStep,
    },
    DoubleTap {
        shortcut: V2DoubleTap,
    },
    SingleKey {
        shortcut: V2SingleKey,
    },
    MultiStep {
        #[serde(default)]
        #[allow(dead_code)]
        shortcut: serde::de::IgnoredAny,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct V2SingleStep {
    #[serde(default)]
    modifiers: Vec<V2Modifier>,
    key: V2Key,
}

#[derive(Deserialize)]
struct V2DoubleTap {
    modifier: V2Modifier,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum V2SingleKey {
    Key { key: V2Key },
    Modifier { modifier: V2Modifier },
    Modifiers { #[serde(default)] modifiers: Vec<V2Modifier> },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct V2Modifier {
    modifier: String,
    #[serde(default)]
    directionality: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum V2Key {
    LayoutIndependent {
        code: i64,
    },
    LayoutDependent {
        #[serde(rename = "keyType")]
        key_type: V2KeyType,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(tag = "type")]
enum V2KeyType {
    Character {
        #[serde(default)]
        equivalent: Option<String>,
        #[serde(default, rename = "fallbackAscii")]
        fallback_ascii: Option<String>,
    },
    Control {
        key: String,
    },
    #[serde(other)]
    Other,
}

fn extract_v2_shortcuts(doc: V2ExportPayload, exported_at: Option<String>) -> RaycastSnapshot {
    let mut ext_names: HashMap<String, String> = HashMap::new();
    if let Some(exts) = doc.node_extensions {
        for ext in exts.extensions {
            if let Some(uuid) = ext.uuid {
                let label = match (&ext.name, ext.owner.as_deref().or(ext.author.as_deref())) {
                    (Some(name), Some(_owner)) if !name.trim().is_empty() => prettify_slug(name),
                    (Some(name), None) if !name.trim().is_empty() => prettify_slug(name),
                    _ => uuid.clone(),
                };
                ext_names.insert(uuid.to_ascii_lowercase(), label);
            }
        }
    }
    let mut quicklink_names: HashMap<String, String> = HashMap::new();
    if let Some(qls) = doc.quicklinks {
        for ql in qls.quicklinks {
            if let (Some(id), Some(name)) = (ql.id, ql.name)
                && !name.trim().is_empty()
            {
                quicklink_names.insert(id, name);
            }
        }
    }
    let mut layout_names: HashMap<String, String> = HashMap::new();
    if let Some(wls) = doc.window_layouts {
        for group in wls.window_layouts {
            if let (Some(id), Some(name)) = (&group.id, &group.name)
                && !name.trim().is_empty()
            {
                layout_names.insert(id.clone(), name.clone());
            }
            for layout in group.layouts {
                if let (Some(id), Some(name)) = (layout.id, layout.name)
                    && !name.trim().is_empty()
                {
                    layout_names.insert(id, name);
                }
            }
        }
    }

    let detail_tag = export_detail_prefix(exported_at.as_deref());
    let mut shortcuts = Vec::new();
    let mut skipped_multi_step = 0usize;

    if let Some(settings) = doc.settings {
        if let Some(general) = settings.general {
            if let Some(hk) = general.global_hotkey {
                match parse_v2_hotkey(&hk) {
                    ParsedHotkey::Trigger(trigger, constraints) => {
                        shortcuts.push(
                            imported_row("Open Raycast", trigger, constraints, format!("{detail_tag} · globalHotkey")),
                        );
                    }
                    ParsedHotkey::MultiStep => skipped_multi_step += 1,
                    ParsedHotkey::Unsupported => {}
                }
            }
            if let Some(code) = general.hyper_key_code.as_deref()
                && let Some((trigger, constraints)) = parse_hyper_key_name(code)
            {
                let combo = if general.hyper_key_include_shift.unwrap_or(true) {
                    "⌃⌥⌘⇧"
                } else {
                    "⌃⌥⌘"
                };
                shortcuts.push(imported_row(
                    "Hyper Key",
                    trigger,
                    constraints,
                    format!("{detail_tag} · hyperKeyCode ({combo})"),
                ));
            }
        }

        for cmd in settings.commands {
            if cmd.enabled == Some(false) {
                continue;
            }
            let Some(hk) = cmd.macos_hotkey.as_ref().or(cmd.hotkey.as_ref()) else {
                continue;
            };
            match parse_v2_hotkey(hk) {
                ParsedHotkey::Trigger(trigger, constraints) => {
                    let action = resolve_v2_command_title(
                        &cmd.id,
                        cmd.extension_id.as_deref(),
                        &ext_names,
                        &quicklink_names,
                        &layout_names,
                    );
                    shortcuts.push(imported_row(
                        &action,
                        trigger,
                        constraints,
                        format!("{detail_tag} · {}", cmd.id),
                    ));
                }
                ParsedHotkey::MultiStep => skipped_multi_step += 1,
                ParsedHotkey::Unsupported => {}
            }
        }
    }

    RaycastSnapshot {
        schema_version: SNAPSHOT_SCHEMA_VERSION,
        exported_at,
        imported_at_unix: crate::sources::now_secs(),
        shortcuts,
        skipped_multi_step,
    }
}

enum ParsedHotkey {
    Trigger(Trigger, ModifierConstraints),
    MultiStep,
    Unsupported,
}

fn parse_v2_hotkey(hk: &V2Hotkey) -> ParsedHotkey {
    match &hk.kind {
        V2HotkeyKind::SingleStep { shortcut } => {
            let Some((mods, constraints)) = parse_v2_modifiers(&shortcut.modifiers) else {
                return ParsedHotkey::Unsupported;
            };
            let Some((key, implied_shift)) = parse_v2_key(&shortcut.key) else {
                return ParsedHotkey::Unsupported;
            };
            let mods = mods | if implied_shift { SHIFT } else { 0 };
            ParsedHotkey::Trigger(clean_trigger(mods, key), constraints)
        }
        V2HotkeyKind::DoubleTap { shortcut } => {
            let Some((mods, constraints)) = parse_v2_modifiers(std::slice::from_ref(&shortcut.modifier)) else {
                return ParsedHotkey::Unsupported;
            };
            if mods == 0 {
                return ParsedHotkey::Unsupported;
            }
            ParsedHotkey::Trigger(Trigger::ModTap { mods, taps: 2 }, constraints)
        }
        V2HotkeyKind::SingleKey { shortcut } => match shortcut {
            V2SingleKey::Key { key } => {
                let Some((key_name, implied_shift)) = parse_v2_key(key) else {
                    return ParsedHotkey::Unsupported;
                };
                let mods = if implied_shift { SHIFT } else { 0 };
                ParsedHotkey::Trigger(clean_trigger(mods, key_name), ModifierConstraints::default())
            }
            V2SingleKey::Modifier { modifier } => {
                let Some((mods, constraints)) = parse_v2_modifiers(std::slice::from_ref(modifier)) else {
                    return ParsedHotkey::Unsupported;
                };
                if mods == 0 {
                    return ParsedHotkey::Unsupported;
                }
                ParsedHotkey::Trigger(Trigger::ModTap { mods, taps: 1 }, constraints)
            }
            V2SingleKey::Modifiers { modifiers } => {
                let Some((mods, constraints)) = parse_v2_modifiers(modifiers) else {
                    return ParsedHotkey::Unsupported;
                };
                if mods == 0 {
                    return ParsedHotkey::Unsupported;
                }
                ParsedHotkey::Trigger(Trigger::ModTap { mods, taps: 1 }, constraints)
            }
            V2SingleKey::Other => ParsedHotkey::Unsupported,
        },
        V2HotkeyKind::MultiStep { .. } => ParsedHotkey::MultiStep,
        V2HotkeyKind::Other => ParsedHotkey::Unsupported,
    }
}

fn parse_v2_modifiers(list: &[V2Modifier]) -> Option<(u8, ModifierConstraints)> {
    let mut mods = 0u8;
    let mut constraints = ModifierConstraints::default();
    for m in list {
        let bit = match m.modifier.as_str() {
            "Meta" | "Command" => CMD,
            "Ctrl" | "Control" => CTRL,
            "Alt" | "Option" => OPT,
            "Shift" => SHIFT,
            "Fn" | "Function" => FN,
            _ => return None,
        };
        mods |= bit;
        match m.directionality.as_deref() {
            Some("left") => constraints.left |= bit,
            Some("right") => constraints.right |= bit,
            None => {}
            Some(_) => return None,
        }
    }
    Some((mods, constraints))
}

fn parse_v2_key(key: &V2Key) -> Option<(String, bool)> {
    match key {
        V2Key::LayoutIndependent { code } => Some((keycode_key(*code)?, false)),
        V2Key::LayoutDependent { key_type } => match key_type {
            V2KeyType::Character { equivalent, fallback_ascii } => {
                let s = equivalent.as_deref().filter(|s| !s.is_empty())
                    .or_else(|| fallback_ascii.as_deref().filter(|s| !s.is_empty()))?;
                key_from_char(s)
            }
            V2KeyType::Control { key } => Some((control_key_name(key)?.to_string(), false)),
            V2KeyType::Other => None,
        },
        V2Key::Other => None,
    }
}

fn control_key_name(key: &str) -> Option<&'static str> {
    Some(match key {
        "Enter" => "Return",
        "NumpadEnter" => "Keypad Enter",
        "Tab" => "Tab",
        "Escape" => "Escape",
        "Backspace" => "Delete",
        "Delete" => "Forward Delete",
        "Space" => "Space",
        "CapsLock" => "Caps Lock",
        "ArrowUp" => "Up",
        "ArrowDown" => "Down",
        "ArrowLeft" => "Left",
        "ArrowRight" => "Right",
        "Home" => "Home",
        "End" => "End",
        "PageUp" => "Page Up",
        "PageDown" => "Page Down",
        "Insert" => "Help",
        "F1" => "F1", "F2" => "F2", "F3" => "F3", "F4" => "F4", "F5" => "F5",
        "F6" => "F6", "F7" => "F7", "F8" => "F8", "F9" => "F9", "F10" => "F10",
        "F11" => "F11", "F12" => "F12", "F13" => "F13", "F14" => "F14", "F15" => "F15",
        "F16" => "F16", "F17" => "F17", "F18" => "F18", "F19" => "F19", "F20" => "F20",
        _ => return None,
    })
}

// ---------------------------------------------------------------- Raycast Classic (v1/v2 .rayconfig)

#[derive(Deserialize)]
struct ClassicEnvelope {
    #[serde(default, rename = "schemaVersion")]
    schema_version: Option<u32>,
    #[serde(default)]
    encryption: Option<ClassicEncryption>,
    #[serde(default)]
    data: Option<String>,
}

#[derive(Deserialize)]
struct ClassicEncryption {
    salt: String,
    iv: String,
    #[serde(rename = "authTag")]
    auth_tag: String,
}

#[derive(Deserialize, Default)]
struct ClassicPayload {
    #[serde(default, rename = "preferencesGeneral")]
    preferences_general: Option<ClassicPrefsGeneral>,
    #[serde(default, rename = "preferencesAdvanced")]
    preferences_advanced: Option<ClassicPrefsAdvanced>,
    #[serde(default, rename = "rootSearch")]
    root_search: Vec<ClassicRootSearchItem>,
    #[serde(default)]
    quicklinks: Vec<ClassicQuicklink>,
}

#[derive(Deserialize, Default)]
struct ClassicPrefsGeneral {
    #[serde(default, rename = "raycastGlobalHotkey")]
    raycast_global_hotkey: Option<String>,
}

#[derive(Deserialize, Default)]
struct ClassicPrefsAdvanced {
    #[serde(default, rename = "raycast_hyperKey_state")]
    hyper_key_state: Option<ClassicHyperKeyState>,
    #[serde(default, rename = "mainWindowCaptureKeyCombination")]
    main_window_capture_key: Option<String>,
}

#[derive(Deserialize)]
struct ClassicHyperKeyState {
    #[serde(default, deserialize_with = "de_bool_or_int")]
    enabled: bool,
    #[serde(rename = "keyCode")]
    key_code: i64,
    #[serde(default = "default_true", rename = "includeShiftKey", deserialize_with = "de_bool_or_int")]
    include_shift_key: bool,
}

#[derive(Deserialize)]
struct ClassicRootSearchItem {
    key: String,
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    hotkey: Option<String>,
    #[serde(default)]
    path: Option<String>,
}

#[derive(Deserialize)]
struct ClassicQuicklink {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    id: Option<String>,
}

fn default_true() -> bool {
    true
}

fn de_bool_or_int<'de, D: serde::Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    struct Visitor;
    impl<'de> serde::de::Visitor<'de> for Visitor {
        type Value = bool;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a boolean or 0/1 integer")
        }
        fn visit_bool<E>(self, v: bool) -> Result<bool, E> { Ok(v) }
        fn visit_i64<E>(self, v: i64) -> Result<bool, E> { Ok(v != 0) }
        fn visit_u64<E>(self, v: u64) -> Result<bool, E> { Ok(v != 0) }
    }
    d.deserialize_any(Visitor)
}

fn parse_classic_gzip(bytes: &[u8], password: &str) -> Result<RaycastSnapshot, ImportError> {
    let envelope_bytes = gunzip_bounded(bytes, MAX_UNCOMPRESSED_BYTES)?;
    parse_classic_envelope_or_body(&envelope_bytes, password)
}

fn parse_classic_envelope_or_body(bytes: &[u8], password: &str) -> Result<RaycastSnapshot, ImportError> {
    let env: ClassicEnvelope = serde_json::from_slice(bytes)
        .map_err(|e| ImportError::CorruptFile(format!("invalid Classic .rayconfig JSON: {e}")))?;

    let body_bytes: Zeroizing<Vec<u8>> = if let Some(hex_data) = env.data {
        let mut raw = Zeroizing::new(
            decode_hex(&hex_data).ok_or_else(|| ImportError::CorruptFile("invalid Classic data hex".into()))?,
        );
        if let Some(enc) = env.encryption {
            if password.is_empty() {
                return Err(ImportError::PasswordRequired);
            }
            let salt = decode_hex(&enc.salt).ok_or_else(|| ImportError::CorruptFile("invalid salt hex".into()))?;
            let iv = decode_hex(&enc.iv).ok_or_else(|| ImportError::CorruptFile("invalid iv hex".into()))?;
            let tag = decode_hex(&enc.auth_tag).ok_or_else(|| ImportError::CorruptFile("invalid authTag hex".into()))?;
            decrypt_aes256_gcm_scrypt(password, &salt, &iv, &tag, &mut raw)?;
        }
        let needs_gunzip = env.schema_version.is_some_and(|v| v >= 2) || raw.starts_with(&[0x1f, 0x8b]);
        if needs_gunzip {
            gunzip_bounded(&raw, MAX_UNCOMPRESSED_BYTES)?
        } else {
            raw
        }
    } else {
        Zeroizing::new(bytes.to_vec())
    };

    let payload: ClassicPayload = serde_json::from_slice(&body_bytes)
        .map_err(|e| ImportError::CorruptFile(format!("invalid Classic payload JSON: {e}")))?;
    Ok(extract_classic_shortcuts(payload))
}

fn extract_classic_shortcuts(payload: ClassicPayload) -> RaycastSnapshot {
    let detail_tag = export_detail_prefix(None);
    let mut shortcuts = Vec::new();

    if let Some(hotkey) = payload.preferences_general.and_then(|g| g.raycast_global_hotkey)
        && let Some(trigger) = super::raycast::parse_classic_hotkey(&hotkey)
    {
        shortcuts.push(imported_row(
            "Open Raycast",
            trigger,
            ModifierConstraints::default(),
            format!("{detail_tag} · raycastGlobalHotkey"),
        ));
    }
    if let Some(adv) = payload.preferences_advanced {
        if let Some(hyper) = adv.hyper_key_state
            && hyper.enabled
            && let Some((trigger, constraints)) = hyper_key_from_hid(hyper.key_code)
        {
            let combo = if hyper.include_shift_key { "⌃⌥⌘⇧" } else { "⌃⌥⌘" };
            shortcuts.push(imported_row(
                "Hyper Key",
                trigger,
                constraints,
                format!("{detail_tag} · raycast_hyperKey_state ({combo})"),
            ));
        }
        if let Some(cap) = adv.main_window_capture_key
            && let Some(trigger) = super::raycast::parse_classic_hotkey(&cap)
        {
            shortcuts.push(imported_row(
                "Capture Raycast Window",
                trigger,
                ModifierConstraints::default(),
                format!("{detail_tag} · mainWindowCaptureKeyCombination"),
            ));
        }
    }

    let mut quicklinks: HashMap<String, String> = HashMap::new();
    for ql in payload.quicklinks {
        if let (Some(id), Some(name)) = (ql.id, ql.name)
            && !name.trim().is_empty()
        {
            quicklinks.insert(id, name);
        }
    }

    for item in payload.root_search {
        let Some(hk) = item.hotkey.as_deref() else { continue };
        let Some(trigger) = super::raycast::parse_classic_hotkey(hk) else { continue };
        let action = resolve_classic_item_title(&item, &quicklinks);
        shortcuts.push(imported_row(
            &action,
            trigger,
            ModifierConstraints::default(),
            format!("{detail_tag} · {}", item.key),
        ));
    }

    RaycastSnapshot {
        schema_version: SNAPSHOT_SCHEMA_VERSION,
        exported_at: None,
        imported_at_unix: crate::sources::now_secs(),
        shortcuts,
        skipped_multi_step: 0,
    }
}

// ---------------------------------------------------------------- Shared helpers

/// Map Raycast's USB HID keyCode (used in `raycast_hyperKey_state`) to a Keyclash trigger.
pub(super) fn hyper_key_from_hid(code: i64) -> Option<(Trigger, ModifierConstraints)> {
    match code {
        57 => Some((Trigger::combo(0, "Caps Lock"), ModifierConstraints::default())),
        58..=69 => Some((Trigger::combo(0, format!("F{}", code - 57)), ModifierConstraints::default())),
        224 => Some((Trigger::ModHold { mods: CTRL }, ModifierConstraints { left: CTRL, ..Default::default() })),
        225 => Some((Trigger::ModHold { mods: SHIFT }, ModifierConstraints { left: SHIFT, ..Default::default() })),
        226 => Some((Trigger::ModHold { mods: OPT }, ModifierConstraints { left: OPT, ..Default::default() })),
        227 => Some((Trigger::ModHold { mods: CMD }, ModifierConstraints { left: CMD, ..Default::default() })),
        228 => Some((Trigger::ModHold { mods: CTRL }, ModifierConstraints { right: CTRL, ..Default::default() })),
        229 => Some((Trigger::ModHold { mods: SHIFT }, ModifierConstraints { right: SHIFT, ..Default::default() })),
        230 => Some((Trigger::ModHold { mods: OPT }, ModifierConstraints { right: OPT, ..Default::default() })),
        231 => Some((Trigger::ModHold { mods: CMD }, ModifierConstraints { right: CMD, ..Default::default() })),
        _ => None,
    }
}

fn parse_hyper_key_name(name: &str) -> Option<(Trigger, ModifierConstraints)> {
    let hid = match name {
        "caps_lock" => 57,
        "f1" => 58, "f2" => 59, "f3" => 60, "f4" => 61, "f5" => 62, "f6" => 63,
        "f7" => 64, "f8" => 65, "f9" => 66, "f10" => 67, "f11" => 68, "f12" => 69,
        "left_control" => 224, "left_shift" => 225, "left_option" => 226, "left_command" => 227,
        "right_control" => 228, "right_shift" => 229, "right_option" => 230, "right_command" => 231,
        _ => return None,
    };
    hyper_key_from_hid(hid)
}

fn export_detail_prefix(exported_at: Option<&str>) -> String {
    match exported_at.and_then(|s| s.get(..10)) {
        Some(date) if date.len() == 10 => format!("{EXPORT_DETAIL_PREFIX} ({date})"),
        _ => EXPORT_DETAIL_PREFIX.to_string(),
    }
}

fn imported_row(action: &str, trigger: Trigger, constraints: ModifierConstraints, detail: String) -> Shortcut {
    let mut s = Shortcut::new("Raycast", action, trigger, Scope::Global, Origin::AppSettings)
        .bundle(Some(RAYCAST))
        .detail(detail)
        .estimated(true)
        .custom_binding(true);
    s.modifiers = constraints;
    s
}

fn decrypt_aes256_gcm_scrypt(
    password: &str,
    salt: &[u8],
    iv: &[u8],
    tag: &[u8],
    buf: &mut [u8],
) -> Result<(), ImportError> {
    if tag.len() != GCM_TAG_LEN {
        return Err(ImportError::CorruptFile("invalid authentication tag length".into()));
    }
    // Node.js crypto.scrypt default parameters: N=16384 (log_n=14), r=8, p=1, keylen=32.
    let params = scrypt::Params::new(14, 8, 1, 32)
        .map_err(|_| ImportError::CorruptFile("invalid scrypt parameters".into()))?;
    let mut key = Zeroizing::new([0u8; 32]);
    scrypt::scrypt(password.as_bytes(), salt, &params, &mut *key)
        .map_err(|_| ImportError::CorruptFile("scrypt key derivation failed".into()))?;

    let tag_arr = GenericArray::from_slice(tag);
    let result = match iv.len() {
        12 => {
            let cipher = AesGcm::<Aes256, U12>::new(GenericArray::from_slice(&*key));
            cipher.decrypt_in_place_detached(GenericArray::from_slice(iv), b"", buf, tag_arr)
        }
        16 => {
            let cipher = AesGcm::<Aes256, U16>::new(GenericArray::from_slice(&*key));
            cipher.decrypt_in_place_detached(GenericArray::from_slice(iv), b"", buf, tag_arr)
        }
        _ => return Err(ImportError::CorruptFile("unsupported AES-GCM IV length".into())),
    };
    result.map_err(|_| ImportError::WrongPassword)
}

fn gunzip_bounded(input: &[u8], max_bytes: usize) -> Result<Zeroizing<Vec<u8>>, ImportError> {
    let decoder = GzDecoder::new(input);
    let mut limited = decoder.take((max_bytes as u64).saturating_add(1));
    let mut out = Zeroizing::new(Vec::new());
    limited
        .read_to_end(&mut out)
        .map_err(|e| ImportError::CorruptFile(format!("gzip decompression failed: {e}")))?;
    if out.len() > max_bytes {
        return Err(ImportError::FileTooLarge);
    }
    Ok(out)
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    let bytes = s.as_bytes();
    if bytes.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let hi = hex_nibble(pair[0])?;
        let lo = hex_nibble(pair[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn resolve_v2_command_title(
    id: &str,
    extension_id: Option<&str>,
    ext_names: &HashMap<String, String>,
    quicklink_names: &HashMap<String, String>,
    layout_names: &HashMap<String, String>,
) -> String {
    // Store / local Node extension commands: `c:n:<uuid>::-::<command-name>`
    if let Some(rest) = id.strip_prefix("c:n:")
        && let Some((ext_uuid, cmd_name)) = rest.split_once("::-::")
    {
        let ext = ext_names
            .get(&ext_uuid.to_ascii_lowercase())
            .cloned()
            .unwrap_or_else(|| prettify_slug(ext_uuid));
        let cmd = prettify_slug(cmd_name);
        return format!("{ext} › {cmd}");
    }
    // Dynamic instance IDs (Quicklinks, Window Layouts, Applications): `<base>::<instance>` or `<base>:<instance>`
    for sep in ["::-::", "::", ":"] {
        if let Some((prefix, instance)) = id.rsplit_once(sep) {
            if let Some(ql) = quicklink_names.get(instance) {
                return format!("Quicklink › {ql}");
            }
            if let Some(layout) = layout_names.get(instance) {
                return format!("Window Layout › {layout}");
            }
            if instance.ends_with(".app")
                && let Some(stem) = Path::new(instance).file_stem().and_then(|s| s.to_str())
                && !stem.is_empty()
            {
                return format!("Open {stem}");
            }
            if let Some(ext) = extension_id.and_then(|e| ext_names.get(&e.to_ascii_lowercase())) {
                return format!("{ext} › {}", prettify_slug(instance));
            }
            if let Some(known) = known_builtin_name(prefix) {
                return format!("{known} › {}", prettify_slug(instance));
            }
        }
    }
    if let Some(known) = known_builtin_name(id) {
        return known.to_string();
    }
    if let Some(ext) = extension_id
        && let Some(ext_title) = ext_names.get(&ext.to_ascii_lowercase())
    {
        return format!("{ext_title} › {}", prettify_slug(id));
    }
    prettify_slug(id)
}

fn resolve_classic_item_title(item: &ClassicRootSearchItem, quicklinks: &HashMap<String, String>) -> String {
    if let Some(path) = item.path.as_deref()
        && let Some(stem) = Path::new(path).file_stem().and_then(|s| s.to_str())
        && !stem.is_empty()
    {
        return match item.kind.as_deref() {
            Some("application") => format!("Open {stem}"),
            _ => stem.to_string(),
        };
    }
    if let Some(rest) = item.key.strip_prefix("builtin_command_") {
        return known_builtin_name(rest)
            .map(str::to_string)
            .unwrap_or_else(|| prettify_slug(rest));
    }
    if let Some(ql_id) = item.key.strip_prefix("quicklink_") {
        if let Some(name) = quicklinks.get(ql_id) {
            return format!("Quicklink › {name}");
        }
        return format!("Quicklink › {}", prettify_slug(ql_id));
    }
    // Classic store extension format: `extension_<author>_<ext>__<command>` or `<ext>_<cmd>_<uuid>`
    if let Some(rest) = item.key.strip_prefix("extension_")
        && let Some((head, cmd)) = rest.split_once("__")
    {
        let ext = head.rsplit_once('_').map(|(_, e)| e).unwrap_or(head);
        return format!("{} › {}", prettify_slug(ext), prettify_slug(cmd));
    }
    known_builtin_name(&item.key)
        .map(str::to_string)
        .unwrap_or_else(|| prettify_slug(&item.key))
}

fn known_builtin_name(id: &str) -> Option<&'static str> {
    let tail = id.rsplit(['.', '/', ':']).next().unwrap_or(id);
    Some(match tail {
        "clipboardHistory" | "clipboard-history" | "clipboard_history" => "Clipboard History",
        "searchEmoji" | "search-emoji" | "emoji-picker" => "Search Emoji & Symbols",
        "searchSnippets" | "search-snippets" => "Search Snippets",
        "createSnippet" | "create-snippet" => "Create Snippet",
        "manageQuicklinks" | "search-quicklinks" => "Search Quicklinks",
        "createQuicklink" | "create-quicklink" => "Create Quicklink",
        "fileSearch" | "search-files" => "Search Files",
        "searchMenuItems" | "search-menu-items" => "Search Menu Items",
        "windowSwitcher" | "switch-windows" => "Switch Windows",
        "calculator" | "calculator-history" => "Calculator History",
        "raycastNotes_toggle" | "toggle-notes" => "Toggle Raycast Notes",
        "raycastNotes_createNote" | "create-note" => "Create Note",
        "raycastNotes_search" | "search-notes" => "Search Notes",
        "aiChat" | "ai-chat" => "AI Chat",
        "quickAi" | "quick-ai" => "Quick AI",
        "confetti" => "Confetti",
        "lockScreen" | "lock-screen" => "Lock Screen",
        "leftHalf" | "left-half" => "Window Management › Left Half",
        "rightHalf" | "right-half" => "Window Management › Right Half",
        "topHalf" | "top-half" => "Window Management › Top Half",
        "bottomHalf" | "bottom-half" => "Window Management › Bottom Half",
        "maximize" => "Window Management › Maximize",
        "almostMaximize" | "almost-maximize" => "Window Management › Almost Maximize",
        "center" => "Window Management › Center",
        "reasonableSize" | "reasonable-size" => "Window Management › Reasonable Size",
        "nextDisplay" | "next-display" => "Window Management › Next Display",
        "previousDisplay" | "previous-display" => "Window Management › Previous Display",
        "toggleFullscreen" | "toggle-fullscreen" => "Window Management › Toggle Fullscreen",
        "calendar_schedule" | "my-schedule" => "My Schedule",
        "searchScreenshots" | "search-screenshots" => "Search Screenshots",
        "translate" => "Translate",
        "dictionary_defineWord" | "define-word" => "Define Word",
        _ => return None,
    })
}

fn prettify_slug(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return "Command".into();
    }
    let mut words = Vec::new();
    for raw in trimmed.split(['-', '_', '.', '/', ':']).filter(|p| !p.is_empty()) {
        let mut word = String::new();
        let mut prev_lower = false;
        for c in raw.chars() {
            if c.is_uppercase() && prev_lower {
                words.push(capitalize(&word));
                word.clear();
            }
            prev_lower = c.is_lowercase() || c.is_ascii_digit();
            word.push(c);
        }
        if !word.is_empty() {
            words.push(capitalize(&word));
        }
    }
    if words.is_empty() {
        "Command".into()
    } else {
        words.join(" ")
    }
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

