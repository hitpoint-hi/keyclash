//! Read menu items from compiled Interface Builder files inside an app bundle,
//! so menus of apps that are not running can be listed.
//! Supports the "NIBArchive" binary format and keyed-archive binary plists.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct NibMenuItem {
    pub menu: String,
    pub title: String,
    pub key_equiv: String,
    /// NSEvent modifier flags; None when the file does not say.
    pub mod_mask: Option<i64>,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
enum Val {
    Int(i64),
    Bool(bool),
    Float(f64),
    Data(Vec<u8>),
    Nil,
    Obj(usize),
}

struct Archive {
    objects: Vec<NibObj>,
    classes: Vec<String>,
    keys: Vec<String>,
    values: Vec<(usize, Val)>,
}

struct NibObj {
    class: usize,
    values: std::ops::Range<usize>,
}

const MAX_ARCHIVE_BYTES: u64 = 20_000_000;
const MAX_TABLE_ROWS: usize = 200_000;

fn take<'a>(bytes: &'a [u8], pos: &mut usize, len: usize) -> Option<&'a [u8]> {
    let end = pos.checked_add(len)?;
    let slice = bytes.get(*pos..end)?;
    *pos = end;
    Some(slice)
}

fn varint(bytes: &[u8], pos: &mut usize) -> Option<usize> {
    let mut value = 0u64;
    for shift in (0..=56).step_by(7) {
        let byte = take(bytes, pos, 1)?[0];
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 != 0 {
            return usize::try_from(value).ok();
        }
    }
    None
}

fn u32le(bytes: &[u8], pos: &mut usize) -> Option<u32> {
    Some(u32::from_le_bytes(take(bytes, pos, 4)?.try_into().ok()?))
}

fn parse_nib_archive(bytes: &[u8]) -> Option<Archive> {
    if !bytes.starts_with(b"NIBArchive") {
        return None;
    }
    let mut header = 18;
    let mut tables = [(0usize, 0usize); 4];
    for (count, start) in &mut tables {
        *count = u32le(bytes, &mut header)? as usize;
        *start = u32le(bytes, &mut header)? as usize;
        if *count > MAX_TABLE_ROWS || (*count != 0 && (*start < 50 || *start > bytes.len())) {
            return None;
        }
    }
    // Bound each table by the next nonempty table, regardless of how the file orders them.
    let table = |index: usize, minimum_row_size: usize| {
        let (count, start) = tables[index];
        if count == 0 {
            return Some((0, &bytes[..0]));
        }
        let end = tables.iter().enumerate()
            .filter(|&(i, &(rows, offset))| i != index && rows != 0 && offset >= start)
            .map(|(_, &(_, offset))| offset).min().unwrap_or(bytes.len());
        let data = bytes.get(start..end)?;
        (count <= data.len() / minimum_row_size).then_some((count, data))
    };

    let (count, keys_data) = table(1, 1)?;
    let mut keys = Vec::with_capacity(count);
    let mut pos = 0;
    for _ in 0..count {
        let len = varint(keys_data, &mut pos)?;
        keys.push(String::from_utf8_lossy(take(keys_data, &mut pos, len)?).into_owned());
    }

    let (count, classes_data) = table(3, 2)?;
    let mut classes = Vec::with_capacity(count);
    let mut pos = 0;
    for _ in 0..count {
        let len = varint(classes_data, &mut pos)?;
        let extras = varint(classes_data, &mut pos)?.checked_mul(4)?;
        take(classes_data, &mut pos, extras)?;
        let raw = take(classes_data, &mut pos, len)?;
        classes.push(String::from_utf8_lossy(raw).trim_end_matches('\0').to_string());
    }

    let (count, values_data) = table(2, 2)?;
    let mut values = Vec::with_capacity(count);
    let mut pos = 0;
    for _ in 0..count {
        let key = varint(values_data, &mut pos)?;
        keys.get(key)?;
        let tag = take(values_data, &mut pos, 1)?[0];
        let value = match tag {
            0 => Val::Int(take(values_data, &mut pos, 1)?[0] as i8 as i64),
            1 => Val::Int(i16::from_le_bytes(take(values_data, &mut pos, 2)?.try_into().ok()?) as i64),
            2 => Val::Int(i32::from_le_bytes(take(values_data, &mut pos, 4)?.try_into().ok()?) as i64),
            3 => Val::Int(i64::from_le_bytes(take(values_data, &mut pos, 8)?.try_into().ok()?)),
            4 => Val::Bool(false),
            5 => Val::Bool(true),
            6 => Val::Float(f32::from_le_bytes(take(values_data, &mut pos, 4)?.try_into().ok()?) as f64),
            7 => Val::Float(f64::from_le_bytes(take(values_data, &mut pos, 8)?.try_into().ok()?)),
            8 => {
                let len = varint(values_data, &mut pos)?;
                Val::Data(take(values_data, &mut pos, len)?.to_vec())
            }
            9 => Val::Nil,
            10 => Val::Obj(u32le(values_data, &mut pos)? as usize),
            _ => return None,
        };
        values.push((key, value));
    }

    let (count, objects_data) = table(0, 3)?;
    let mut objects = Vec::with_capacity(count);
    let mut pos = 0;
    let mut referenced_values: usize = 0;
    for _ in 0..count {
        let class = varint(objects_data, &mut pos)?;
        classes.get(class)?;
        let start = varint(objects_data, &mut pos)?;
        let count = varint(objects_data, &mut pos)?;
        let range = start..start.checked_add(count)?;
        values.get(range.clone())?;
        referenced_values = referenced_values.checked_add(count)?;
        if referenced_values > MAX_TABLE_ROWS {
            return None;
        }
        objects.push(NibObj { class, values: range });
    }
    Some(Archive { objects, classes, keys, values })
}

impl Archive {
    fn value(&self, object: &NibObj, key: &str) -> Option<&Val> {
        self.values[object.values.clone()].iter()
            .find(|(index, _)| self.keys[*index] == key)
            .map(|(_, value)| value)
    }

    fn text<'a>(&'a self, value: Option<&'a Val>) -> Option<&'a [u8]> {
        let value = match value? {
            Val::Obj(index) => self.value(self.objects.get(*index)?, "NS.bytes")?,
            value => value,
        };
        match value {
            Val::Data(data) => Some(data),
            _ => None,
        }
    }
}

fn items_from_nib_archive(b: &[u8]) -> Option<Vec<NibMenuItem>> {
    let archive = parse_nib_archive(b)?;
    let mut out = Vec::new();
    let mut output_bytes = 0;
    for object in &archive.objects {
        if archive.classes[object.class] != "NSMenuItem" {
            continue;
        }
        let key = archive.text(archive.value(object, "NSKeyEquiv")).unwrap_or_default();
        if key.is_empty() {
            continue;
        }
        let title = archive.text(archive.value(object, "NSTitle")).unwrap_or_default();
        let mask = match archive.value(object, "NSKeyEquivModMask") {
            Some(Val::Int(mask)) => *mask,
            None => 0, // NIBArchive elides zero-valued integers.
            _ => continue,
        };
        let menu = match archive.value(object, "NSMenu") {
            Some(Val::Obj(index)) => archive.objects.get(*index)
                .and_then(|menu| archive.text(archive.value(menu, "NSTitle"))).unwrap_or_default(),
            _ => &[],
        };
        output_bytes += key.len() + title.len() + menu.len();
        if output_bytes > MAX_ARCHIVE_BYTES as usize {
            return None;
        }
        out.push(NibMenuItem {
            menu: String::from_utf8_lossy(menu).into_owned(),
            title: String::from_utf8_lossy(title).into_owned(),
            key_equiv: String::from_utf8_lossy(key).into_owned(),
            mod_mask: Some(mask),
        });
    }
    Some(out)
}

/// Bound both the binary object table and the decoded tree. Shared object references can
/// expand into many more values than the number of objects in the archive.
fn bounded_keyed_archive(bytes: &[u8]) -> Option<plist::Value> {
    use plist::stream::{BinaryReader, Event};

    let trailer = bytes.get(bytes.len().checked_sub(32)?..)?;
    let object_count = u64::from_be_bytes(trailer[8..16].try_into().ok()?);
    if object_count > MAX_TABLE_ROWS as u64 {
        return None;
    }

    let mut events = 0;
    let mut depth = 0usize;
    let mut reserved = 0usize;
    let mut text_bytes = 0usize;
    let mut over_limit = false;
    let reader = BinaryReader::new(std::io::Cursor::new(bytes));
    let mut bounded = reader.map_while(|event| {
        events += 1;
        match &event {
            Ok(Event::StartArray(len) | Event::StartDictionary(len)) => {
                depth += 1;
                reserved = reserved.saturating_add(len.unwrap_or(0).try_into().unwrap_or(usize::MAX));
            }
            Ok(Event::EndCollection) => depth = depth.saturating_sub(1),
            Ok(Event::Data(data)) => text_bytes += data.len(),
            Ok(Event::String(text)) => text_bytes += text.len(),
            _ => {}
        }
        over_limit = events > MAX_TABLE_ROWS || reserved > MAX_TABLE_ROWS
            || depth > 64 || text_bytes > MAX_ARCHIVE_BYTES as usize;
        (!over_limit).then_some(event)
    });
    let root = plist::Value::from_events(&mut bounded).ok()?;
    (!over_limit).then_some(root)
}

fn resolve_value<'a>(objects: &'a [plist::Value], value: &'a plist::Value) -> Option<&'a plist::Value> {
    match value {
        plist::Value::Uid(uid) => objects.get(usize::try_from(uid.get()).ok()?),
        value => Some(value),
    }
}

fn archived_text<'a>(objects: &'a [plist::Value], value: Option<&'a plist::Value>) -> Option<std::borrow::Cow<'a, str>> {
    use std::borrow::Cow;
    match resolve_value(objects, value?)? {
        plist::Value::String(s) => Some(Cow::Borrowed(s.as_str())),
        plist::Value::Dictionary(d) => {
            if let Some(plist::Value::String(s)) = d.get("NS.string") {
                return Some(Cow::Borrowed(s.as_str()));
            }
            if let Some(plist::Value::Data(bytes)) = d.get("NS.bytes") {
                return Some(String::from_utf8_lossy(bytes));
            }
            None
        }
        _ => None,
    }
}

/// Keyed-archive nib (binary plist with `$objects`).
fn items_from_keyed_archive(b: &[u8]) -> Option<Vec<NibMenuItem>> {
    let root = bounded_keyed_archive(b)?;
    let objects = root.as_dictionary()?.get("$objects")?.as_array()?;
    let mut out = Vec::new();
    let mut output_bytes = 0;
    for o in objects {
        let Some(d) = o.as_dictionary() else { continue };
        let class = d.get("$class").and_then(|c| resolve_value(objects, c))
            .and_then(|c| c.as_dictionary()?.get("$classname")?.as_string());
        if class != Some("NSMenuItem") {
            continue;
        }
        let key = archived_text(objects, d.get("NSKeyEquiv")).unwrap_or_default();
        if key.is_empty() {
            continue;
        }
        let title = archived_text(objects, d.get("NSTitle")).unwrap_or_default();
        let mask = d.get("NSKeyEquivModMask").and_then(|v| v.as_signed_integer());
        let menu = d.get("NSMenu").and_then(|m| resolve_value(objects, m))
            .and_then(|m| m.as_dictionary().and_then(|d| archived_text(objects, d.get("NSTitle")))).unwrap_or_default();
        output_bytes += key.len() + title.len() + menu.len();
        if output_bytes > MAX_ARCHIVE_BYTES as usize {
            return None;
        }
        out.push(NibMenuItem { menu: menu.into_owned(), title: title.into_owned(), key_equiv: key.into_owned(), mod_mask: mask });
    }
    Some(out)
}

fn read_archive(reader: impl std::io::Read, file_len: u64) -> std::io::Result<Vec<u8>> {
    use std::io::{Error, ErrorKind, Read};
    let too_big = || Error::new(ErrorKind::InvalidData, "menu archive exceeds the size limit");
    if file_len > MAX_ARCHIVE_BYTES {
        return Err(too_big());
    }
    let mut bytes = Vec::new();
    reader.take(MAX_ARCHIVE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_ARCHIVE_BYTES {
        return Err(too_big());
    }
    Ok(bytes)
}

#[cfg(test)]
#[test]
fn oversized_archive_is_rejected_before_reading() {
    struct NoRead;
    impl std::io::Read for NoRead {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            panic!("oversized archive reached the reader");
        }
    }
    assert!(read_archive(NoRead, 20_000_001).is_err());
}

#[cfg(test)]
#[test]
fn bounded_keyed_archive_reads_a_valid_menu_item() {
    use plist::{Dictionary, Uid, Value};

    let mut class = Dictionary::new();
    class.insert("$classname".into(), Value::String("NSMenuItem".into()));
    let mut item = Dictionary::new();
    item.insert("$class".into(), Value::Uid(Uid::new(0)));
    item.insert("NSTitle".into(), Value::String("Open".into()));
    item.insert("NSKeyEquiv".into(), Value::String("o".into()));
    let mut root = Dictionary::new();
    root.insert("$objects".into(), Value::Array(vec![Value::Dictionary(class), Value::Dictionary(item)]));
    let mut bytes = Vec::new();
    Value::Dictionary(root).to_writer_binary(&mut bytes).unwrap();
    let rows = items_from_keyed_archive(&bytes).unwrap();
    assert_eq!(rows[0].title, "Open");
    assert_eq!(crate::sources::trigger_from_menu_equiv(&rows[0].key_equiv, rows[0].mod_mask),
        Some(crate::model::Trigger::combo(crate::model::CMD, "O")));
    bytes.truncate(bytes.len() - 1);
    assert!(items_from_keyed_archive(&bytes).is_none());
}

#[cfg(test)]
#[test]
fn oversized_table_count_is_rejected_before_allocating() {
    let mut bytes = b"NIBArchive".to_vec();
    bytes.extend([0; 8]);
    for field in [u32::MAX, 50, 0, 0, 0, 0, 0, 0] {
        bytes.extend(field.to_le_bytes());
    }
    bytes.extend([0x80; 3]);
    assert!(parse_nib_archive(&bytes).is_none());
}

#[cfg(test)]
#[test]
fn incomplete_object_range_is_rejected() {
    let mut bytes = b"NIBArchive".to_vec();
    bytes.extend([0; 8]);
    for field in [1u32, 50, 0, 53, 0, 53, 1, 53] {
        bytes.extend(field.to_le_bytes());
    }
    // One object refers to a missing value. The class table contains one class.
    bytes.extend([0x80, 0x80, 0x81, 0x81, 0x80, b'C']);
    assert!(parse_nib_archive(&bytes).is_none());
}

#[cfg(test)]
#[test]
fn nib_archive_omitting_the_modifier_mask_means_bare_f5() {
    let mut bytes = b"NIBArchive".to_vec();
    bytes.extend([0; 8]);
    // One object, one key, one inline UTF-8 value, one class.
    for field in [1u32, 50, 1, 53, 1, 64, 1, 70] {
        bytes.extend(field.to_le_bytes());
    }
    bytes.extend([0x80, 0x80, 0x81]);
    bytes.push(0x8a);
    bytes.extend(b"NSKeyEquiv");
    bytes.extend([0x80, 8, 0x83]);
    bytes.extend("\u{f708}".as_bytes());
    bytes.extend([0x8a, 0x80]);
    bytes.extend(b"NSMenuItem");
    let rows = items_from_nib_archive(&bytes).unwrap();
    let row = &rows[0];
    assert_eq!(crate::sources::trigger_from_menu_equiv(&row.key_equiv, row.mod_mask),
        Some(crate::model::Trigger::combo(0, "F5")));
}

pub fn read_menu_items(path: &Path) -> Vec<NibMenuItem> {
    // A .nib folder holds keyedobjects*.nib files.
    let files: Vec<PathBuf> = if path.is_dir() {
        std::fs::read_dir(path)
            .map(|rd| {
                rd.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("keyedobjects")))
                    .take(1)
                    .collect()
            })
            .unwrap_or_default()
    } else {
        vec![path.to_path_buf()]
    };
    let mut out = Vec::new();
    for f in files {
        let Ok(metadata) = f.metadata() else { continue };
        if !metadata.is_file() || metadata.len() > MAX_ARCHIVE_BYTES {
            continue;
        }
        let Ok(file) = std::fs::File::open(&f) else { continue };
        let Ok(b) = read_archive(file, metadata.len()) else { continue };
        let items = if b.starts_with(b"NIBArchive") {
            items_from_nib_archive(&b)
        } else if b.starts_with(b"bplist") {
            items_from_keyed_archive(&b)
        } else {
            None
        };
        out.extend(items.unwrap_or_default());
    }
    out
}

fn resource_filename(name: &str, extension: &str) -> String {
    if Path::new(name).extension().is_some_and(|ext| ext.eq_ignore_ascii_case(extension)) {
        name.to_owned()
    } else {
        format!("{name}.{extension}")
    }
}

fn named_resource(dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    dirs.iter().find_map(|dir| {
        std::fs::read_dir(dir).ok()?.flatten()
            .find(|entry| entry.file_name().eq_ignore_ascii_case(name))
            .map(|entry| entry.path())
    })
}

/// Resolve the app's main interface once, preferring the base or English localization.
pub fn find_menu_nibs(app: &Path) -> Vec<PathBuf> {
    let res = app.join("Contents/Resources");
    let Ok(entries) = std::fs::read_dir(&res) else { return Vec::new() };
    let mut dirs: Vec<_> = entries.flatten().map(|entry| entry.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lproj")))
        .collect();
    dirs.sort_by_cached_key(|p| {
        let priority = match p.file_name().and_then(|n| n.to_str()) {
            Some("Base.lproj") => 0, Some("en.lproj") => 1, Some("English.lproj") => 2, _ => 3,
        };
        (priority, p.clone())
    });
    dirs.insert(0, res);
    let info = plist::Value::from_file(app.join("Contents/Info.plist")).ok();
    let declared = |key: &str| info.as_ref()?.as_dictionary()?.get(key)?.as_string();
    let mut out = Vec::new();
    if let Some(name) = declared("NSMainNibFile")
        && let Some(nib) = named_resource(&dirs, &resource_filename(name, "nib"))
    {
        out.push(nib);
    }
    if let Some(name) = declared("NSMainStoryboardFile") {
        let name = match name.rsplit_once('.') {
            Some((stem, extension)) if extension.eq_ignore_ascii_case("storyboard") => stem,
            _ => name,
        };
        if let Some(board) = named_resource(&dirs, &resource_filename(name, "storyboardc")) {
            let meta = plist::Value::from_file(board.join("Info.plist")).ok();
            let meta = meta.as_ref().and_then(plist::Value::as_dictionary);
            let menu = meta.and_then(|d| d.get("NSStoryboardMainMenu")).and_then(plist::Value::as_string)
                .unwrap_or("MainMenu");
            let nib = meta.and_then(|d| d.get("NSViewControllerIdentifiersToNibNames")).and_then(plist::Value::as_dictionary)
                .and_then(|d| d.get(menu)).and_then(plist::Value::as_string).unwrap_or(menu);
            out.extend(named_resource(&[board], &resource_filename(nib, "nib")));
        }
    }
    if out.is_empty() {
        out.extend(named_resource(&dirs, "MainMenu.nib"));
    }
    out
}

#[cfg(test)]
#[test]
fn only_the_main_interface_contributes_menu_nibs() {
    use plist::{Dictionary, Value};
    let app = tempfile::tempdir().unwrap();
    let contents = app.path().join("Contents");
    let localized = contents.join("Resources/fr.lproj");
    std::fs::create_dir_all(&localized).unwrap();
    for name in ["BBMenusAndShortcutsPreferenceModule", "DebugMenu", "SidebarMenus", "PreferencesMenuView"] {
        std::fs::write(localized.join(format!("{name}.nib")), []).unwrap();
    }
    assert!(find_menu_nibs(app.path()).is_empty());
    let fallback = localized.join("MAINMENU.nib");
    std::fs::write(&fallback, []).unwrap();
    assert_eq!(find_menu_nibs(app.path()), [fallback]);

    let info = contents.join("Info.plist");
    let declared = localized.join("AppShell.nib");
    std::fs::create_dir(&declared).unwrap();
    let mut dict = Dictionary::new();
    dict.insert("NSMainNibFile".into(), "AppShell.nib".into());
    Value::Dictionary(dict).to_file_binary(&info).unwrap();
    assert_eq!(find_menu_nibs(app.path()), [declared]);

    let board = localized.join("Main.storyboardc");
    std::fs::create_dir(&board).unwrap();
    let menu = board.join("ApplicationScene.nib");
    std::fs::write(&menu, []).unwrap();
    std::fs::write(board.join("DebugMenu.nib"), []).unwrap();
    let mapping = Dictionary::from_iter([("MainMenu", Value::from("ApplicationScene"))]);
    let meta = Dictionary::from_iter([("NSStoryboardMainMenu", "MainMenu".into()), ("NSViewControllerIdentifiersToNibNames", Value::Dictionary(mapping))]);
    Value::Dictionary(meta).to_file_binary(board.join("Info.plist")).unwrap();
    for name in ["Main", "Main.storyboard", "Main.StoryBoard", "Main.storyboardc"] {
        let info_dict = Dictionary::from_iter([("NSMainStoryboardFile", Value::from(name))]);
        Value::Dictionary(info_dict).to_file_xml(&info).unwrap();
        assert_eq!(find_menu_nibs(app.path()), [menu.clone()], "{name}");
    }
}
