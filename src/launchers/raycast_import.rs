//! Privacy-first parser and local shortcut snapshot cache for user-exported Raycast `.rayconfig` files.
//!
//! Security & privacy invariants:
//! - Only reads a file explicitly chosen by the user. Never touches macOS Keychain or Raycast's
//!   private automatic backup directory.
//! - The export passphrase is held strictly in memory inside `Zeroizing<String>`, never logged or
//!   persisted, and wiped immediately after key derivation.
//! - Only hotkey bindings and command/extension/quicklink/window-layout display names are extracted
//!   into the saved snapshot. Top-level sensitive categories (AI chats, clipboard history, notes,
//!   snippets) are skipped during deserialization, path-backed dynamic commands keep only their
//!   file stem (never usernames or folder paths), and per-entry secrets such as command `meta`
//!   fields or quicklink URLs are never persisted to Keyclash's data directory.
//! - Extracted snapshots are written atomically via a random-named `0o600` temp file.

use super::RAYCAST;
use crate::keys::{clean_trigger, key_from_ax_char, keycode_key};
use crate::model::{CMD, CTRL, FN, ModifierConstraints, OPT, Origin, SHIFT, Scope, Shortcut, Trigger};
use aes::Aes256;
use aes_gcm::aead::consts::{U12, U16};
use aes_gcm::aead::generic_array::GenericArray;
use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::AesGcm;
use cbc::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use zeroize::{Zeroize, Zeroizing};

type Aes256CbcDec = cbc::Decryptor<Aes256>;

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
    /// Validated `YYYY-MM-DD` export date when provided by the container header.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exported_at: Option<String>,
    pub imported_at_unix: u64,
    pub shortcuts: Vec<Shortcut>,
    #[serde(default)]
    pub skipped_multi_step: usize,
}

impl RaycastSnapshot {
    /// Validated `YYYY-MM-DD` date string extracted from `exported_at`, when present.
    pub fn export_date(&self) -> Option<&str> {
        valid_iso_date(self.exported_at.as_deref()?)
    }
}

fn valid_iso_date(s: &str) -> Option<&str> {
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportError {
    FileNotFound,
    FileTooLarge,
    ReadFailed,
    PasswordRequired,
    WrongPassword,
    UnsupportedFormat,
    CorruptFile,
    SaveFailed,
}

impl ImportError {
    pub fn message(&self) -> &'static str {
        let zh = crate::i18n::is_zh();
        match self {
            ImportError::FileNotFound => {
                if zh { "找不到所选的 .rayconfig 文件。" } else { "The selected .rayconfig file was not found." }
            }
            ImportError::FileTooLarge => {
                if zh { "所选 .rayconfig 文件过大，无法导入。" } else { "The selected .rayconfig file is too large to import." }
            }
            ImportError::ReadFailed => {
                if zh { "无法读取所选文件。" } else { "Could not read the selected file." }
            }
            ImportError::PasswordRequired => {
                if zh { "此 .rayconfig 文件已加密，请输入你在 Raycast 中设置的导出密码。" } else { "This .rayconfig file is encrypted. Enter the export password you set in Raycast." }
            }
            ImportError::WrongPassword => {
                if zh { "导出密码不正确，或文件已损坏。" } else { "Incorrect export password, or the file is damaged." }
            }
            ImportError::UnsupportedFormat => {
                if zh { "该文件不是受支持的 Raycast .rayconfig 导出文件。" } else { "This file is not a supported Raycast .rayconfig export." }
            }
            ImportError::CorruptFile => {
                if zh { "该 .rayconfig 文件已损坏或不完整。" } else { "This .rayconfig file is damaged or incomplete." }
            }
            ImportError::SaveFailed => {
                if zh { "无法保存提取后的快捷键。" } else { "Could not save the extracted shortcuts." }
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

    let file = match File::open(source_path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(ImportError::FileNotFound),
        Err(_) => return Err(ImportError::ReadFailed),
    };
    let meta = file.metadata().map_err(|_| ImportError::ReadFailed)?;
    if !meta.is_file() {
        return Err(ImportError::ReadFailed);
    }
    if meta.len() > MAX_FILE_BYTES {
        return Err(ImportError::FileTooLarge);
    }
    // Enforce the file size cap during the read itself (avoids TOCTOU growth).
    let mut raw = Zeroizing::new(Vec::new());
    file.take(MAX_FILE_BYTES.saturating_add(1))
        .read_to_end(&mut raw)
        .map_err(|_| ImportError::ReadFailed)?;
    if raw.len() as u64 > MAX_FILE_BYTES {
        return Err(ImportError::FileTooLarge);
    }

    let snapshot = parse_rayconfig_bytes(&raw, &secret)?;
    save_snapshot_private(data_dir, &snapshot)?;
    Ok(snapshot)
}

/// Atomically persist `raycast-import.json` using a random-named `0o600` temporary file.
fn save_snapshot_private(data_dir: &Path, snapshot: &RaycastSnapshot) -> Result<(), ImportError> {
    std::fs::create_dir_all(data_dir).map_err(|_| ImportError::SaveFailed)?;
    let bytes = serde_json::to_vec_pretty(snapshot).map_err(|_| ImportError::SaveFailed)?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".raycast-import-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o600));
    }
    let mut temp = builder.tempfile_in(data_dir).map_err(|_| ImportError::SaveFailed)?;
    temp.write_all(&bytes).map_err(|_| ImportError::SaveFailed)?;
    temp.as_file().sync_all().map_err(|_| ImportError::SaveFailed)?;
    temp.persist(data_dir.join(SNAPSHOT_FILE))
        .map_err(|_| ImportError::SaveFailed)?;
    Ok(())
}

/// Parse an in-memory `.rayconfig` payload:
/// 1. Raycast 2.x `RAYCFG3\n` container (optional scrypt + AES-256-GCM + gzip -> v2 payload)
/// 2. Gzip (`0x1f 0x8b`):
///    - Older Raycast 2.x native envelope `{ schemaVersion, data, encryption? }` -> v2 payload
///    - Unencrypted Raycast Classic export (`builtin_package_*`) -> Classic payload
/// 3. Encrypted Raycast Classic `.rayconfig` (`iv[16] || AES-256-CBC(SHA-256(password), gzip(classic_json))`)
/// 4. Already-decompressed Raycast Classic or v2 JSON (strictly validated for recognized Raycast sections).
pub fn parse_rayconfig_bytes(bytes: &[u8], password: &str) -> Result<RaycastSnapshot, ImportError> {
    if bytes.starts_with(RAYCFG3_MAGIC) {
        parse_raycfg3(bytes, password)
    } else if bytes.starts_with(&[0x1f, 0x8b]) {
        parse_gzip_rayconfig(bytes, password)
    } else if is_json_object(bytes) {
        parse_json_document(bytes, password)
    } else if bytes.len() >= 32 && (bytes.len() - 16) % 16 == 0 {
        parse_classic_cbc(bytes, password)
    } else {
        Err(ImportError::UnsupportedFormat)
    }
}

/// Validate that `bytes` is a JSON object without materializing any field values into memory.
fn is_json_object(bytes: &[u8]) -> bool {
    let trimmed = bytes.iter().position(|b| !b.is_ascii_whitespace());
    let Some(first_idx) = trimmed else { return false };
    bytes[first_idx] == b'{' && serde_json::from_slice::<serde::de::IgnoredAny>(bytes).is_ok()
}

// ---------------------------------------------------------------- Format 1: Raycast v2 (RAYCFG3)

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
        return Err(ImportError::CorruptFile);
    }
    let header_len = u32::from_le_bytes(
        bytes[RAYCFG3_MAGIC.len()..prefix_len].try_into().unwrap(),
    ) as usize;
    if header_len == 0 || header_len > MAX_RAYCFG3_HEADER_BYTES {
        return Err(ImportError::CorruptFile);
    }
    let payload_start = prefix_len
        .checked_add(header_len)
        .filter(|&end| end <= bytes.len())
        .ok_or(ImportError::CorruptFile)?;
    let header_json = gunzip_bounded(&bytes[prefix_len..payload_start], MAX_RAYCFG3_HEADER_BYTES)?;
    let header: Raycfg3Header = serde_json::from_slice(&header_json).map_err(|_| ImportError::CorruptFile)?;
    if let Some(ver) = header.schema_version && ver != 3 {
        return Err(ImportError::UnsupportedFormat);
    }
    let payload = &bytes[payload_start..];
    if payload.is_empty() {
        return Err(ImportError::CorruptFile);
    }

    let decrypted_gz: Zeroizing<Vec<u8>> = if let Some(enc) = header.encryption {
        if password.is_empty() {
            return Err(ImportError::PasswordRequired);
        }
        if payload.len() <= GCM_TAG_LEN {
            return Err(ImportError::CorruptFile);
        }
        let salt = decode_hex(&enc.salt).ok_or(ImportError::CorruptFile)?;
        let iv = decode_hex(&enc.iv).ok_or(ImportError::CorruptFile)?;
        let split = payload.len() - GCM_TAG_LEN;
        let tag = &payload[split..];
        let mut buf = Zeroizing::new(payload[..split].to_vec());
        decrypt_aes256_gcm_scrypt(password, &salt, &iv, tag, &mut buf)?;
        buf
    } else {
        Zeroizing::new(payload.to_vec())
    };

    let json_bytes = gunzip_bounded(&decrypted_gz, MAX_UNCOMPRESSED_BYTES)?;
    let validated_date = header
        .exported_at
        .as_deref()
        .and_then(valid_iso_date)
        .map(str::to_string);
    parse_v2_payload(&json_bytes, validated_date)
}

// ---------------------------------------------------------------- Format 2 & 3: Gzip (v2 native envelope or Classic) & Classic CBC

fn parse_gzip_rayconfig(bytes: &[u8], password: &str) -> Result<RaycastSnapshot, ImportError> {
    let decompressed = gunzip_bounded(bytes, MAX_UNCOMPRESSED_BYTES)?;
    parse_json_document(&decompressed, password)
}

fn parse_classic_cbc(bytes: &[u8], password: &str) -> Result<RaycastSnapshot, ImportError> {
    if password.is_empty() {
        return Err(ImportError::PasswordRequired);
    }
    let iv = &bytes[..16];
    let mut buf = Zeroizing::new(bytes[16..].to_vec());
    let mut key = Zeroizing::new([0u8; 32]);
    let digest = Sha256::digest(password.as_bytes());
    key.copy_from_slice(&digest);

    let dec = Aes256CbcDec::new(GenericArray::from_slice(&*key), GenericArray::from_slice(iv));
    let plain_len = dec
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .map_err(|_| ImportError::WrongPassword)?
        .len();
    buf.truncate(plain_len);
    if !buf.starts_with(&[0x1f, 0x8b]) {
        return Err(ImportError::WrongPassword);
    }
    let json_bytes = gunzip_bounded(&buf, MAX_UNCOMPRESSED_BYTES)?;
    parse_classic_payload(&json_bytes)
}

#[derive(Deserialize)]
struct NativeEnvelopeProbe {
    #[serde(default, rename = "schemaVersion")]
    schema_version: Option<u32>,
    #[serde(default)]
    encryption: Option<NativeEnvelopeEncryption>,
    #[serde(default)]
    data: Option<String>,
}

#[derive(Deserialize)]
struct NativeEnvelopeEncryption {
    salt: String,
    iv: String,
    #[serde(rename = "authTag")]
    auth_tag: String,
}

fn parse_json_document(bytes: &[u8], password: &str) -> Result<RaycastSnapshot, ImportError> {
    // 1. Check for Raycast's older native v2 envelope (`A9s`/`k9s`):
    //    `{ schemaVersion: 1|2|3, data: "<hex>", encryption?: { salt, iv, authTag } }`
    if let Ok(env) = serde_json::from_slice::<NativeEnvelopeProbe>(bytes)
        && let Some(hex_data) = env.data
    {
        if let Some(ver) = env.schema_version && !matches!(ver, 1..=3) {
            return Err(ImportError::UnsupportedFormat);
        }
        let mut raw = Zeroizing::new(decode_hex(&hex_data).ok_or(ImportError::CorruptFile)?);
        if let Some(enc) = env.encryption {
            if password.is_empty() {
                return Err(ImportError::PasswordRequired);
            }
            let salt = decode_hex(&enc.salt).ok_or(ImportError::CorruptFile)?;
            let iv = decode_hex(&enc.iv).ok_or(ImportError::CorruptFile)?;
            let tag = decode_hex(&enc.auth_tag).ok_or(ImportError::CorruptFile)?;
            decrypt_aes256_gcm_scrypt(password, &salt, &iv, &tag, &mut raw)?;
        }
        let needs_gunzip = env.schema_version.is_some_and(|v| v >= 2) || raw.starts_with(&[0x1f, 0x8b]);
        let inner = if needs_gunzip {
            gunzip_bounded(&raw, MAX_UNCOMPRESSED_BYTES)?
        } else {
            raw
        };
        return parse_v2_payload(&inner, None);
    }

    // 2. Check for unencrypted v2 payload (`{ settings: ... }`).
    if let Ok(v2) = parse_v2_payload(bytes, None) {
        return Ok(v2);
    }

    // 3. Check for unencrypted Classic payload (`builtin_package_raycastPreferences` / `builtin_package_rootSearch`).
    parse_classic_payload(bytes)
}

// ---------------------------------------------------------------- Raycast v2 Payload Extraction

#[derive(Deserialize, Default)]
struct V2ExportPayload {
    #[serde(default)]
    settings: Option<serde_json::Value>,
    #[serde(default, rename = "nodeExtensions")]
    node_extensions: Option<serde_json::Value>,
    #[serde(default)]
    quicklinks: Option<serde_json::Value>,
    #[serde(default, rename = "windowLayouts")]
    window_layouts: Option<serde_json::Value>,
}

#[derive(Deserialize, Default)]
struct V2SettingsCategory {
    #[serde(default)]
    general: Option<serde_json::Value>,
    #[serde(default)]
    commands: Option<Vec<serde_json::Value>>,
    #[serde(default, rename = "internalExtensions")]
    internal_extensions: Option<Vec<serde_json::Value>>,
    #[serde(default, rename = "nodeExtensions")]
    node_extensions: Option<Vec<serde_json::Value>>,
}

#[derive(Deserialize)]
struct V2ExtensionSetting {
    id: String,
    #[serde(default)]
    enabled: Option<bool>,
}

#[derive(Deserialize, Default)]
struct V2GeneralSettings {
    #[serde(default, rename = "globalHotkey")]
    global_hotkey: Option<serde_json::Value>,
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
    macos_hotkey: Option<serde_json::Value>,
    #[serde(default)]
    hotkey: Option<serde_json::Value>,
}

#[derive(Deserialize, Default)]
struct V2NodeExtensionsCategory {
    #[serde(default)]
    extensions: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct V2NodeExtension {
    #[serde(default)]
    uuid: Option<String>,
    #[serde(default)]
    name: Option<String>,
}

#[derive(Deserialize, Default)]
struct V2QuicklinksCategory {
    #[serde(default)]
    quicklinks: Vec<serde_json::Value>,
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
    window_layouts: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct V2WindowLayoutGroup {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    layouts: Vec<serde_json::Value>,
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

fn parse_v2_payload(json_bytes: &[u8], exported_date: Option<String>) -> Result<RaycastSnapshot, ImportError> {
    let doc: V2ExportPayload = serde_json::from_slice(json_bytes).map_err(|_| ImportError::CorruptFile)?;
    let Some(settings_val) = doc.settings else {
        return Err(ImportError::UnsupportedFormat);
    };
    // Require Raycast-specific settings structure so unrelated JSON containing a generic
    // `"settings": { ... }` object is rejected instead of overwriting a valid snapshot.
    let Some(settings_obj) = settings_val.as_object() else {
        return Err(ImportError::UnsupportedFormat);
    };
    let has_general = settings_obj.get("general").is_some_and(serde_json::Value::is_object);
    let has_raycast_collections = settings_obj.get("commands").is_some_and(serde_json::Value::is_array)
        || settings_obj.get("internalExtensions").is_some_and(serde_json::Value::is_array)
        || settings_obj.get("nodeExtensions").is_some_and(serde_json::Value::is_array);
    if !has_general || !has_raycast_collections {
        return Err(ImportError::UnsupportedFormat);
    }
    let settings: V2SettingsCategory = serde_json::from_value(settings_val).map_err(|_| ImportError::CorruptFile)?;

    let mut disabled_extensions = std::collections::HashSet::new();
    for list in [settings.internal_extensions.as_deref(), settings.node_extensions.as_deref()]
        .into_iter()
        .flatten()
    {
        for raw in list {
            if let Ok(ext) = serde_json::from_value::<V2ExtensionSetting>(raw.clone())
                && ext.enabled == Some(false)
            {
                let id_lower = ext.id.to_ascii_lowercase();
                if let Some(stripped) = id_lower.strip_prefix("e:n:").or_else(|| id_lower.strip_prefix("e:r:")) {
                    disabled_extensions.insert(stripped.to_string());
                }
                disabled_extensions.insert(id_lower);
            }
        }
    }

    let mut ext_names: HashMap<String, String> = HashMap::new();
    if let Some(val) = doc.node_extensions
        && let Ok(exts) = serde_json::from_value::<V2NodeExtensionsCategory>(val)
    {
        for raw in exts.extensions {
            if let Ok(ext) = serde_json::from_value::<V2NodeExtension>(raw)
                && let Some(uuid) = ext.uuid
                && let Some(name) = ext.name.filter(|n| !n.trim().is_empty())
            {
                ext_names.insert(uuid.to_ascii_lowercase(), prettify_slug(&name));
            }
        }
    }

    let mut quicklink_names: HashMap<String, String> = HashMap::new();
    if let Some(val) = doc.quicklinks
        && let Ok(qls) = serde_json::from_value::<V2QuicklinksCategory>(val)
    {
        for raw in qls.quicklinks {
            if let Ok(ql) = serde_json::from_value::<V2Quicklink>(raw)
                && let (Some(id), Some(name)) = (ql.id, ql.name)
                && !name.trim().is_empty()
            {
                quicklink_names.insert(id.to_ascii_lowercase(), name);
            }
        }
    }

    let mut layout_names: HashMap<String, String> = HashMap::new();
    if let Some(val) = doc.window_layouts
        && let Ok(wls) = serde_json::from_value::<V2WindowLayoutsCategory>(val)
    {
        for raw_group in wls.window_layouts {
            if let Ok(group) = serde_json::from_value::<V2WindowLayoutGroup>(raw_group) {
                if let (Some(id), Some(name)) = (&group.id, &group.name)
                    && !name.trim().is_empty()
                {
                    layout_names.insert(id.to_ascii_lowercase(), name.clone());
                }
                for raw_layout in group.layouts {
                    if let Ok(layout) = serde_json::from_value::<V2WindowLayout>(raw_layout)
                        && let (Some(id), Some(name)) = (layout.id, layout.name)
                        && !name.trim().is_empty()
                    {
                        layout_names.insert(id.to_ascii_lowercase(), name);
                    }
                }
            }
        }
    }

    let detail_tag = export_detail_prefix(exported_date.as_deref());
    let mut shortcuts = Vec::new();
    let mut skipped_multi_step = 0usize;

    if let Some(gen_val) = settings.general
        && let Ok(general) = serde_json::from_value::<V2GeneralSettings>(gen_val)
    {
        if let Some(hk_val) = general.global_hotkey
            && let Ok(hk) = serde_json::from_value::<V2Hotkey>(hk_val)
        {
            match parse_v2_hotkey(&hk) {
                ParsedHotkey::Trigger(trigger, constraints) => {
                    shortcuts.push(imported_row(
                        "Open Raycast",
                        trigger,
                        constraints,
                        format!("{detail_tag} · globalHotkey"),
                    ));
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

    for raw_cmd in settings.commands.unwrap_or_default() {
        let Ok(cmd) = serde_json::from_value::<V2CommandSetting>(raw_cmd) else { continue };
        if cmd.enabled == Some(false) {
            continue;
        }
        if v2_command_extension_disabled(&cmd.id, cmd.extension_id.as_deref(), &disabled_extensions) {
            continue;
        }
        let Some(hk_val) = cmd.macos_hotkey.or(cmd.hotkey) else { continue };
        let Ok(hk) = serde_json::from_value::<V2Hotkey>(hk_val) else { continue };
        match parse_v2_hotkey(&hk) {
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
                    format!("{detail_tag} · command"),
                ));
            }
            ParsedHotkey::MultiStep => skipped_multi_step += 1,
            ParsedHotkey::Unsupported => {}
        }
    }

    Ok(RaycastSnapshot {
        schema_version: SNAPSHOT_SCHEMA_VERSION,
        exported_at: exported_date,
        imported_at_unix: crate::sources::now_secs(),
        shortcuts,
        skipped_multi_step,
    })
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
                let s = equivalent
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .or_else(|| fallback_ascii.as_deref().filter(|s| !s.is_empty()))?;
                // Raycast stores Shift explicitly in `modifiers`; do not infer Shift from uppercase letters.
                key_from_ax_char(s)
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

// ---------------------------------------------------------------- Raycast Classic Payload Extraction

#[derive(Deserialize, Default)]
struct ClassicExportPayload {
    #[serde(default, rename = "builtin_package_raycastPreferences")]
    raycast_preferences: Option<serde_json::Value>,
    #[serde(default, rename = "builtin_package_rootSearch")]
    root_search_pkg: Option<serde_json::Value>,
    #[serde(default, rename = "builtin_package_quicklinks")]
    quicklinks_pkg: Option<serde_json::Value>,
    #[serde(default, rename = "builtin_package_windowManagement")]
    window_mgmt_pkg: Option<serde_json::Value>,
}

#[derive(Deserialize, Default)]
struct ClassicPreferencesPkg {
    #[serde(default, rename = "preferencesGeneral")]
    preferences_general: Option<serde_json::Value>,
    #[serde(default, rename = "preferencesAdvanced")]
    preferences_advanced: Option<serde_json::Value>,
}

#[derive(Deserialize, Default)]
struct ClassicPrefsGeneral {
    #[serde(default, rename = "raycastGlobalHotkey")]
    raycast_global_hotkey: Option<String>,
}

#[derive(Deserialize, Default)]
struct ClassicPrefsAdvanced {
    #[serde(default, rename = "raycast_hyperKey_state")]
    hyper_key_state: Option<serde_json::Value>,
    #[serde(default, rename = "mainWindowCaptureKeyCombination")]
    main_window_capture_key: Option<String>,
}

#[derive(Deserialize)]
struct ClassicHyperKeyState {
    #[serde(default, deserialize_with = "de_bool_or_int")]
    enabled: bool,
    #[serde(default, rename = "keyCode")]
    key_code: Option<i64>,
    #[serde(default = "default_true", rename = "includeShiftKey", deserialize_with = "de_bool_or_int")]
    include_shift_key: bool,
}

#[derive(Deserialize, Default)]
struct ClassicRootSearchPkg {
    #[serde(default, rename = "rootSearch")]
    root_search: Vec<serde_json::Value>,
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

#[derive(Deserialize, Default)]
struct ClassicQuicklinksPkg {
    #[serde(default)]
    quicklinks: Vec<serde_json::Value>,
    #[serde(default, rename = "packQuicklinks")]
    pack_quicklinks: Vec<serde_json::Value>,
}

#[derive(Deserialize)]
struct ClassicQuicklink {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    uuid: Option<String>,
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

fn parse_classic_payload(json_bytes: &[u8]) -> Result<RaycastSnapshot, ImportError> {
    let doc: ClassicExportPayload = serde_json::from_slice(json_bytes).map_err(|_| ImportError::CorruptFile)?;
    // Require at least one recognized Classic package so unrelated JSON files are rejected.
    if doc.raycast_preferences.is_none()
        && doc.root_search_pkg.is_none()
        && doc.quicklinks_pkg.is_none()
        && doc.window_mgmt_pkg.is_none()
    {
        return Err(ImportError::UnsupportedFormat);
    }

    let detail_tag = export_detail_prefix(None);
    let mut shortcuts = Vec::new();

    if let Some(prefs_val) = doc.raycast_preferences
        && let Ok(prefs) = serde_json::from_value::<ClassicPreferencesPkg>(prefs_val)
    {
        if let Some(gen_val) = prefs.preferences_general
            && let Ok(general) = serde_json::from_value::<ClassicPrefsGeneral>(gen_val)
            && let Some(hotkey) = general.raycast_global_hotkey
            && let Some(trigger) = super::raycast::parse_classic_hotkey(&hotkey)
        {
            shortcuts.push(imported_row(
                "Open Raycast",
                trigger,
                ModifierConstraints::default(),
                format!("{detail_tag} · raycastGlobalHotkey"),
            ));
        }
        if let Some(adv_val) = prefs.preferences_advanced
            && let Ok(adv) = serde_json::from_value::<ClassicPrefsAdvanced>(adv_val)
        {
            if let Some(hyper_val) = adv.hyper_key_state
                && let Ok(hyper) = serde_json::from_value::<ClassicHyperKeyState>(hyper_val)
                && hyper.enabled
                && let Some(code) = hyper.key_code
                && let Some((trigger, constraints)) = hyper_key_from_hid(code)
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
                    format!("{detail_tag} · command"),
                ));
            }
        }
    }

    let mut quicklinks: HashMap<String, String> = HashMap::new();
    if let Some(ql_val) = doc.quicklinks_pkg {
        let items: Vec<serde_json::Value> = if let Ok(mut pkg) = serde_json::from_value::<ClassicQuicklinksPkg>(ql_val.clone()) {
            pkg.quicklinks.extend(pkg.pack_quicklinks);
            pkg.quicklinks
        } else if let Ok(arr) = serde_json::from_value::<Vec<serde_json::Value>>(ql_val) {
            arr
        } else {
            Vec::new()
        };
        for raw in items {
            if let Ok(ql) = serde_json::from_value::<ClassicQuicklink>(raw)
                && let Some(name) = ql.name.filter(|n| !n.trim().is_empty())
            {
                if let Some(uuid) = ql.uuid {
                    quicklinks.insert(uuid.to_ascii_lowercase(), name.clone());
                }
                if let Some(id) = ql.id {
                    quicklinks.insert(id.to_ascii_lowercase(), name);
                }
            }
        }
    }

    if let Some(rs_val) = doc.root_search_pkg
        && let Ok(rs_pkg) = serde_json::from_value::<ClassicRootSearchPkg>(rs_val)
    {
        for raw in rs_pkg.root_search {
            let Ok(item) = serde_json::from_value::<ClassicRootSearchItem>(raw) else { continue };
            let Some(hk) = item.hotkey.as_deref() else { continue };
            let Some(trigger) = super::raycast::parse_classic_hotkey(hk) else { continue };
            let action = resolve_classic_item_title(&item, &quicklinks);
            shortcuts.push(imported_row(
                &action,
                trigger,
                ModifierConstraints::default(),
                format!("{detail_tag} · command"),
            ));
        }
    }

    Ok(RaycastSnapshot {
        schema_version: SNAPSHOT_SCHEMA_VERSION,
        exported_at: None,
        imported_at_unix: crate::sources::now_secs(),
        shortcuts,
        skipped_multi_step: 0,
    })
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

fn export_detail_prefix(exported_date: Option<&str>) -> String {
    match exported_date.and_then(valid_iso_date) {
        Some(date) => format!("{EXPORT_DETAIL_PREFIX} ({date})"),
        None => EXPORT_DETAIL_PREFIX.to_string(),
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
        return Err(ImportError::CorruptFile);
    }
    // Node.js crypto.scrypt default parameters: N=16384 (log_n=14), r=8, p=1, keylen=32.
    let params = scrypt::Params::new(14, 8, 1, 32).map_err(|_| ImportError::CorruptFile)?;
    let mut key = Zeroizing::new([0u8; 32]);
    scrypt::scrypt(password.as_bytes(), salt, &params, &mut *key).map_err(|_| ImportError::CorruptFile)?;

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
        _ => return Err(ImportError::CorruptFile),
    };
    result.map_err(|_| ImportError::WrongPassword)
}

fn gunzip_bounded(input: &[u8], max_bytes: usize) -> Result<Zeroizing<Vec<u8>>, ImportError> {
    let decoder = GzDecoder::new(input);
    let mut limited = decoder.take((max_bytes as u64).saturating_add(1));
    let mut out = Zeroizing::new(Vec::new());
    limited
        .read_to_end(&mut out)
        .map_err(|_| ImportError::CorruptFile)?;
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

fn v2_command_extension_disabled(
    id: &str,
    extension_id: Option<&str>,
    disabled: &std::collections::HashSet<String>,
) -> bool {
    if disabled.is_empty() {
        return false;
    }
    if let Some(ext_id) = extension_id {
        let lower = ext_id.to_ascii_lowercase();
        if disabled.contains(&lower) {
            return true;
        }
        if let Some(stripped) = lower.strip_prefix("e:n:").or_else(|| lower.strip_prefix("e:r:"))
            && disabled.contains(stripped)
        {
            return true;
        }
    }
    if let Some(rest) = id.strip_prefix("c:n:").or_else(|| id.strip_prefix("c:r:"))
        && let Some((ext_part, _)) = rest.split_once("::-::").or_else(|| rest.split_once("::*::"))
        && disabled.contains(&ext_part.to_ascii_lowercase())
    {
        return true;
    }
    false
}

fn looks_like_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b[8] == b'-'
        && b[13] == b'-'
        && b[18] == b'-'
        && b[23] == b'-'
        && b.iter().enumerate().all(|(i, c)| matches!(i, 8 | 13 | 18 | 23) || c.is_ascii_hexdigit())
}

fn path_stem_only(path: &str) -> Option<&str> {
    let base = path.split('#').next().unwrap_or(path);
    Path::new(base).file_stem().and_then(|s| s.to_str()).filter(|s| !s.trim().is_empty())
}

fn resolve_v2_command_title(
    id: &str,
    extension_id: Option<&str>,
    ext_names: &HashMap<String, String>,
    quicklink_names: &HashMap<String, String>,
    layout_names: &HashMap<String, String>,
) -> String {
    // 1. Dynamic Raycast 2.x commands: `c:r:<ext>::*::<kind>::=::<instance>`
    //    Handled BEFORE the static `c:r:` branch so quicklinks, layouts, apps, and script
    //    commands resolve cleanly without ever leaking filesystem paths or raw UUIDs.
    if let Some((base, instance)) = id.split_once("::=::") {
        let kind = base.rsplit_once("::*::").map(|(_, k)| k).unwrap_or(base);
        let inst_lower = instance.to_ascii_lowercase();
        return match kind {
            "quicklink" => match quicklink_names.get(&inst_lower) {
                Some(name) => format!("Quicklink › {name}"),
                None => "Quicklink".into(),
            },
            "layoutGroup" | "layout" | "windowLayout" => match layout_names.get(&inst_lower) {
                Some(name) => format!("Window Layout › {name}"),
                None => "Window Layout".into(),
            },
            "application" => match path_stem_only(instance) {
                Some(stem) => format!("Open {stem}"),
                None => "Application".into(),
            },
            "scriptCommand" => match path_stem_only(instance) {
                Some(stem) => format!("Script › {stem}"),
                None => "Script Command".into(),
            },
            "preference" => match path_stem_only(instance) {
                Some(stem) => format!("System Settings › {stem}"),
                None => "System Settings".into(),
            },
            "aiCommand" => "AI Command".into(),
            "aiChatPreset" => "AI Preset".into(),
            "shortcut" => {
                if looks_like_uuid(instance) || instance.contains('/') {
                    "Apple Shortcut".into()
                } else {
                    format!("Apple Shortcut › {instance}")
                }
            }
            other => prettify_slug(other),
        };
    }

    // 2. Store / local Node extension commands: `c:n:<uuid>::-::<command-name>`
    if let Some(rest) = id.strip_prefix("c:n:")
        && let Some((ext_uuid, cmd_name)) = rest.split_once("::-::")
    {
        let ext = ext_names
            .get(&ext_uuid.to_ascii_lowercase())
            .cloned()
            .unwrap_or_else(|| if looks_like_uuid(ext_uuid) { "Extension".into() } else { prettify_slug(ext_uuid) });
        let cmd = prettify_slug(cmd_name);
        return format!("{ext} › {cmd}");
    }

    // 3. Built-in Raycast 2.x static internal commands: `c:r:<ext>::-::<command-name>`
    if let Some(rest) = id.strip_prefix("c:r:") {
        if let Some((ext_slug, cmd_name)) = rest.split_once("::-::") {
            if let Some(known) = known_builtin_name(cmd_name) {
                return known.to_string();
            }
            return format!("{} › {}", prettify_slug(ext_slug), prettify_slug(cmd_name));
        }
        if let Some(known) = known_builtin_name(rest) {
            return known.to_string();
        }
        return prettify_slug(rest);
    }

    // 4. Legacy / non-prefixed command IDs.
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
        && let Some(stem) = path_stem_only(path)
    {
        return match item.kind.as_deref() {
            Some("systemApp" | "application") => format!("Open {stem}"),
            Some("scriptCommand") => format!("Script › {stem}"),
            _ => stem.to_string(),
        };
    }
    if let Some(rest) = item.key.strip_prefix("builtin_command_") {
        return known_builtin_name(rest)
            .map(str::to_string)
            .unwrap_or_else(|| prettify_slug(rest));
    }
    if let Some(ql_id) = item
        .key
        .strip_prefix("raycastQuicklink_")
        .or_else(|| item.key.strip_prefix("quicklink_"))
    {
        return match quicklinks.get(&ql_id.to_ascii_lowercase()) {
            Some(name) => format!("Quicklink › {name}"),
            None => "Quicklink".into(),
        };
    }
    if let Some(script_ref) = item.key.strip_prefix("raycastScript_") {
        return match path_stem_only(script_ref) {
            Some(stem) => format!("Script › {stem}"),
            None => "Script Command".into(),
        };
    }
    if item.key.starts_with("raycastWindowManagementLayout_") {
        return "Window Layout".into();
    }
    // Raycast Classic node extension command keys (verified against Raycast 2.18.1 X$s / Z$s / Q$s):
    // 1. `extension_<ext>.<cmd>{id=<uuid>}`
    // 2. `extension_<ext>.<cmd>__<uuid>` or `extension_<ext>.<cmd>__dev`
    if let Some(rest) = item.key.strip_prefix("extension_")
        && let Some((ext, tail)) = rest.split_once('.')
    {
        let cmd = if let Some((c, _)) = tail.split_once("{id=") {
            c
        } else if let Some((c, _)) = tail.rsplit_once("__") {
            c
        } else {
            tail
        };
        if !ext.trim().is_empty() && !cmd.trim().is_empty() {
            return format!("{} › {}", prettify_slug(ext), prettify_slug(cmd));
        }
    }
    if let Some(ai) = item.key.strip_prefix("raycastAICommand_") {
        return if looks_like_uuid(ai) {
            "AI Command".into()
        } else {
            format!("AI Command › {}", prettify_slug(ai))
        };
    }
    if let Some(preset) = item.key.strip_prefix("raycastAIChatPreset_") {
        return if looks_like_uuid(preset) {
            "AI Preset".into()
        } else {
            format!("AI Preset › {}", prettify_slug(preset))
        };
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
