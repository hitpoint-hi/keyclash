//! User interface language selection and Simplified Chinese localization.
//!
//! `Auto` follows macOS's preferred language list (`CFLocaleCopyPreferredLanguages`).
//! Tests always resolve `Auto` to English unless a test explicitly installs a thread-local override.

use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::sync::atomic::{AtomicU8, Ordering};

/// Saved language preference in `settings.json`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LanguagePref {
    #[default]
    Auto,
    En,
    ZhHans,
}

/// Active UI language for rendering.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    En = 0,
    ZhHans = 1,
}

static ACTIVE: AtomicU8 = AtomicU8::new(Lang::En as u8);
/// Active preference shown in Settings (follows `--lang` / `KEYCLASH_LANG` if forced):
/// 0 = Auto, 1 = En, 2 = ZhHans.
static PREF: AtomicU8 = AtomicU8::new(0);
/// Optional CLI/env override (`--lang` / `KEYCLASH_LANG`):
/// 0 = None, 1 = Auto, 2 = En, 3 = ZhHans.
static FORCED: AtomicU8 = AtomicU8::new(0);

#[cfg(test)]
std::thread_local! {
    static TEST_LANG: std::cell::Cell<Option<Lang>> = const { std::cell::Cell::new(None) };
}

/// RAII guard that temporarily sets the UI language on the current test thread only.
#[cfg(test)]
pub struct LangGuard {
    prev: Option<Lang>,
}

#[cfg(test)]
impl Drop for LangGuard {
    fn drop(&mut self) {
        TEST_LANG.with(|cell| cell.set(self.prev));
    }
}

/// Temporarily override the active language on the current test thread without racing parallel tests.
#[cfg(test)]
pub fn with_test_lang(language: Lang) -> LangGuard {
    let prev = TEST_LANG.with(|cell| cell.replace(Some(language)));
    LangGuard { prev }
}

/// The active language preference shown in Settings.
#[inline]
pub fn pref() -> LanguagePref {
    match PREF.load(Ordering::Relaxed) {
        1 => LanguagePref::En,
        2 => LanguagePref::ZhHans,
        _ => LanguagePref::Auto,
    }
}

fn pref_code(pref: LanguagePref) -> u8 {
    match pref {
        LanguagePref::Auto => 0,
        LanguagePref::En => 1,
        LanguagePref::ZhHans => 2,
    }
}

/// Pure language-preference state machine, shared by runtime atomics and isolated unit tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LangState {
    active: Lang,
    pref: LanguagePref,
    forced: Option<LanguagePref>,
}

impl LangState {
    fn from_init(forced: Option<LanguagePref>, saved: LanguagePref, system: Lang) -> Self {
        let effective = forced.unwrap_or(saved);
        Self { active: resolve_with(effective, system), pref: effective, forced }
    }

    fn apply_saved(&mut self, saved: LanguagePref, system: Lang) {
        let effective = self.forced.unwrap_or(saved);
        self.pref = effective;
        self.active = resolve_with(effective, system);
    }

    fn set_user_pref(&mut self, pref: LanguagePref, system: Lang) {
        self.forced = None;
        self.pref = pref;
        self.active = resolve_with(pref, system);
    }
}

fn resolve_with(pref: LanguagePref, system: Lang) -> Lang {
    match pref {
        LanguagePref::En => Lang::En,
        LanguagePref::ZhHans => Lang::ZhHans,
        LanguagePref::Auto => system,
    }
}

fn store_state(state: LangState) {
    FORCED.store(forced_code(state.forced), Ordering::Relaxed);
    PREF.store(pref_code(state.pref), Ordering::Relaxed);
    set_lang(state.active);
}

fn load_forced() -> Option<LanguagePref> {
    match FORCED.load(Ordering::Relaxed) {
        1 => Some(LanguagePref::Auto),
        2 => Some(LanguagePref::En),
        3 => Some(LanguagePref::ZhHans),
        _ => None,
    }
}

fn forced_code(forced: Option<LanguagePref>) -> u8 {
    match forced {
        None => 0,
        Some(LanguagePref::Auto) => 1,
        Some(LanguagePref::En) => 2,
        Some(LanguagePref::ZhHans) => 3,
    }
}

/// The active UI language.
#[inline]
pub fn lang() -> Lang {
    #[cfg(test)]
    if let Some(local) = TEST_LANG.with(|cell| cell.get()) {
        return local;
    }
    match ACTIVE.load(Ordering::Relaxed) {
        1 => Lang::ZhHans,
        _ => Lang::En,
    }
}

#[inline]
pub fn is_zh() -> bool {
    lang() == Lang::ZhHans
}

/// Pick the English or Simplified Chinese string for the active language.
#[inline]
pub fn pick<'a>(en: &'a str, zh: &'a str) -> &'a str {
    if is_zh() { zh } else { en }
}

/// Explicitly set the active language.
pub fn set_lang(language: Lang) {
    ACTIVE.store(language as u8, Ordering::Relaxed);
}

/// Parse a CLI or environment language value.
pub fn parse_pref(value: &str) -> Option<LanguagePref> {
    let norm = value.trim().to_ascii_lowercase().replace('_', "-");
    match norm.as_str() {
        "auto" | "system" => Some(LanguagePref::Auto),
        "en" | "en-us" | "en-gb" | "english" => Some(LanguagePref::En),
        "zh" | "zh-cn" | "zh-sg" | "zh-hans" | "zh-hans-cn" | "zh-hans-sg" | "zh-hant" | "zh-tw" | "zh-hk" | "chinese" | "中文" | "简体中文" => {
            Some(LanguagePref::ZhHans)
        }
        _ => None,
    }
}

/// Read `--lang <value>` / `--lang=<value>` from CLI arguments, falling back to `KEYCLASH_LANG`.
/// Returns an actionable error when an explicit CLI or environment value is invalid.
pub fn forced_pref_from_args(args: &[String], env_value: Option<&str>) -> Result<Option<LanguagePref>, String> {
    let mut i = 1;
    while i < args.len() {
        if args[i] == "--lang" {
            let value = args.get(i + 1).ok_or_else(|| "Use --lang <auto|en|zh>.".to_owned())?;
            return parse_pref(value)
                .map(Some)
                .ok_or_else(|| format!("Unknown language {value:?}. Use auto, en, or zh."));
        }
        if let Some(value) = args[i].strip_prefix("--lang=") {
            return parse_pref(value)
                .map(Some)
                .ok_or_else(|| format!("Unknown language {value:?}. Use auto, en, or zh."));
        }
        i += 1;
    }
    if let Some(value) = env_value.filter(|s| !s.is_empty()) {
        return parse_pref(value)
            .map(Some)
            .ok_or_else(|| format!("Unknown language {value:?}. Use auto, en, or zh."));
    }
    Ok(None)
}

/// Initialize the active language from an optional CLI/env override and the saved setting.
pub fn init(forced: Option<LanguagePref>, saved: LanguagePref) {
    store_state(LangState::from_init(forced, saved, detect_system_lang()));
}

/// Apply an updated saved preference unless a CLI/env override is active.
pub fn apply_saved(saved: LanguagePref) {
    let mut state = LangState { active: lang(), pref: pref(), forced: load_forced() };
    state.apply_saved(saved, detect_system_lang());
    store_state(state);
}

/// Apply an explicit choice made in Settings immediately (superseding any startup `--lang`).
pub fn set_user_pref(pref: LanguagePref) {
    let mut state = LangState { active: lang(), pref: self::pref(), forced: load_forced() };
    state.set_user_pref(pref, detect_system_lang());
    store_state(state);
}

/// Pick a supported language from an ordered list of BCP 47 / POSIX locale tags.
pub fn lang_from_locale_tags<S: AsRef<str>>(tags: &[S]) -> Lang {
    for raw in tags {
        let trimmed = raw.as_ref().trim();
        if trimmed.is_empty() {
            continue;
        }
        // Strip POSIX encoding/modifier suffixes such as `.UTF-8` or `@euro`.
        let base = trimmed.split(['.', '@']).next().unwrap_or(trimmed).to_ascii_lowercase().replace('_', "-");
        if base == "c" || base == "posix" {
            continue;
        }
        if base == "zh" || base.starts_with("zh-") {
            return Lang::ZhHans;
        }
        if base == "en" || base.starts_with("en-") {
            return Lang::En;
        }
    }
    Lang::En
}

#[cfg(test)]
pub fn detect_system_lang() -> Lang {
    Lang::En
}

#[cfg(not(test))]
pub fn detect_system_lang() -> Lang {
    let mut tags = macos_preferred_languages();
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(var)
            && !val.trim().is_empty()
        {
            tags.push(val);
        }
    }
    lang_from_locale_tags(&tags)
}

#[cfg(all(target_os = "macos", not(test)))]
fn macos_preferred_languages() -> Vec<String> {
    use std::ffi::{CStr, c_char, c_void};

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFLocaleCopyPreferredLanguages() -> *const c_void;
        fn CFArrayGetCount(array: *const c_void) -> isize;
        fn CFArrayGetValueAtIndex(array: *const c_void, idx: isize) -> *const c_void;
        fn CFStringGetCString(
            the_string: *const c_void,
            buffer: *mut c_char,
            buffer_size: isize,
            encoding: u32,
        ) -> bool;
        fn CFRelease(cf: *const c_void);
    }

    let mut out = Vec::new();
    // SAFETY: CoreFoundation functions return owned/borrowed CF objects following the Create/Copy rule.
    unsafe {
        let langs = CFLocaleCopyPreferredLanguages();
        if langs.is_null() {
            return out;
        }
        let count = CFArrayGetCount(langs);
        let mut buf = [0u8; 128];
        for i in 0..count {
            let item = CFArrayGetValueAtIndex(langs, i);
            if !item.is_null()
                && CFStringGetCString(
                    item,
                    buf.as_mut_ptr().cast::<c_char>(),
                    buf.len() as isize,
                    K_CF_STRING_ENCODING_UTF8,
                )
            {
                if let Ok(text) = CStr::from_ptr(buf.as_ptr().cast::<c_char>()).to_str() {
                    out.push(text.to_owned());
                }
            }
        }
        CFRelease(langs);
    }
    out
}

#[cfg(all(not(target_os = "macos"), not(test)))]
fn macos_preferred_languages() -> Vec<String> {
    Vec::new()
}

/// Localized display name for a `SourceNote` in the "Where we looked" tab.
/// Keeps canonical English `SourceNote::name` intact in data and MCP output.
pub fn source_note_name(name: &str) -> &str {
    if !is_zh() {
        return name;
    }
    match name {
        "macOS keyboard shortcuts" => "macOS 键盘快捷键",
        "macOS Services and Quick Actions" => "macOS 服务与快速操作",
        "App settings files" => "应用设置文件",
        "Sandboxed app settings" => "沙盒应用设置",
        "Tool config files" => "工具配置文件",
        "ChatGPT dictation settings" => "ChatGPT 听写设置",
        "App JSON settings" => "应用 JSON 设置",
        "Rectangle built-in defaults" => "Rectangle 内置默认快捷键",
        "Remembered live menus" => "已记住的实时菜单",
        "Menu files inside apps" => "应用内菜单文件",
        "Electron app code" => "Electron 应用代码",
        "Live menus of running apps" => "运行中应用的实时菜单",
        "Spaceman hotkeys" => "Spaceman 快捷键",
        "BetterTouchTool" => "BetterTouchTool",
        "Keyboard Maestro" => "Keyboard Maestro",
        "Raycast" => "Raycast",
        _ => name,
    }
}

/// Localized display status for a `SourceNote` in the "Where we looked" tab.
/// Preserves canonical English `SourceNote::status` in reports and MCP JSON.
pub fn source_note_status(status: &str) -> Cow<'_, str> {
    if !is_zh() {
        return Cow::Borrowed(status);
    }
    match status {
        "name table not found; ids only" => return Cow::Borrowed("未找到名称表，仅显示 ID"),
        "Read from pbs.plist (NSServicesStatus)" => return Cow::Borrowed("已从 pbs.plist（NSServicesStatus）读取"),
        "NSServicesStatus in pbs.plist is not a dictionary" => return Cow::Borrowed("pbs.plist 中的 NSServicesStatus 不是字典"),
        "No NSServicesStatus settings in pbs.plist" => return Cow::Borrowed("pbs.plist 中无 NSServicesStatus 设置"),
        "No pbs.plist settings file" => return Cow::Borrowed("未找到 pbs.plist 设置文件"),
        "Could not read pbs.plist" => return Cow::Borrowed("无法读取 pbs.plist"),
        "not stored in settings; taken from Rectangle's defaults (guess)" => {
            return Cow::Borrowed("未保存在设置中，取自 Rectangle 默认配置（推测）");
        }
        "AeroSpace, OmniWM, skhd, Karabiner, Wispr Flow, editor key bindings" => {
            return Cow::Borrowed("AeroSpace、OmniWM、skhd、Karabiner、Wispr Flow 与编辑器按键绑定");
        }
        "read from desktop keybindings.json" => return Cow::Borrowed("已从桌面端 keybindings.json 读取"),
        "Accessibility permission not granted — running apps' live menus skipped" => {
            return Cow::Borrowed("未授予辅助功能权限——已跳过运行中应用的实时菜单");
        }
        "BetterTouchTool is disabled in preferences" => {
            return Cow::Borrowed("BetterTouchTool 已在偏好设置中禁用");
        }
        "Active BetterTouchTool database could not be identified" => {
            return Cow::Borrowed("无法确定当前正在使用的 BetterTouchTool 数据库");
        }
        "The BetterTouchTool database named in preferences is unavailable" => {
            return Cow::Borrowed("偏好设置中指定的 BetterTouchTool 数据库不可用");
        }
        "Enabled keyboard shortcuts from the BetterTouchTool database" => {
            return Cow::Borrowed("已从 BetterTouchTool 数据库读取启用的键盘快捷键");
        }
        "BetterTouchTool database unavailable, changing, or using an unsupported schema" => {
            return Cow::Borrowed("BetterTouchTool 数据库不可用、正在变更，或结构版本不受支持");
        }
        "Read exported preset snapshots. Verify that each preset is enabled in BetterTouchTool" => {
            return Cow::Borrowed("已读取导出的预设快照，请在 BetterTouchTool 中确认各预设是否启用");
        }
        "Could not read BetterTouchTool preset exports" => {
            return Cow::Borrowed("无法读取 BetterTouchTool 导出的预设文件");
        }
        "Enabled hot keys in Keyboard Maestro Macros.plist" => {
            return Cow::Borrowed("已从 Keyboard Maestro Macros.plist 读取启用的快捷键");
        }
        "Could not read Keyboard Maestro Macros.plist" => {
            return Cow::Borrowed("无法读取 Keyboard Maestro Macros.plist");
        }
        "Read the launcher preference. Command and extension hotkeys are unavailable from readable local files." => {
            return Cow::Borrowed("已读取启动器偏好设置；命令与扩展快捷键无法从本地可读文件中读取。");
        }
        "Stored launcher hotkey is empty or uses an unsupported format. Command and extension hotkeys are unavailable from readable local files." => {
            return Cow::Borrowed("已保存的启动器快捷键为空或格式不受支持；命令与扩展快捷键无法从本地可读文件中读取。");
        }
        "Could not read com.raycast.macos.plist. Command and extension hotkeys are unavailable from readable local files." => {
            return Cow::Borrowed("无法读取 com.raycast.macos.plist；命令与扩展快捷键无法从本地可读文件中读取。");
        }
        "No plaintext launcher hotkey found. Command and extension hotkeys are unavailable from readable local files." => {
            return Cow::Borrowed("未找到明文保存的启动器快捷键；命令与扩展快捷键无法从本地可读文件中读取。");
        }
        "Read launcher preferences and imported Raycast export." => {
            return Cow::Borrowed("已读取启动器偏好设置及导入的 Raycast 导出文件。");
        }
        "Read imported Raycast export. Live databases are encrypted." => {
            return Cow::Borrowed("已读取导入的 Raycast 导出文件；Raycast 实时数据库已加密。");
        }
        _ => {}
    }
    if let Some(date) = status
        .strip_prefix("Read launcher preferences and imported Raycast export (")
        .and_then(|s| s.strip_suffix(")."))
    {
        return Cow::Owned(format!("已读取启动器偏好设置及导入的 Raycast 导出文件（{date}）。"));
    }
    if let Some(date) = status
        .strip_prefix("Read imported Raycast export (")
        .and_then(|s| s.strip_suffix("). Live databases are encrypted."))
    {
        return Cow::Owned(format!("已读取导入的 Raycast 导出文件（{date}）；Raycast 实时数据库已加密。"));
    }
    if let Some(err) = status.strip_prefix("Could not read BetterTouchTool configuration directory (").and_then(|s| s.strip_suffix(')')) {
        return Cow::Owned(format!("无法读取 BetterTouchTool 配置目录（{err}）"));
    }
    if let Some(rest) = status.strip_suffix(" macOS defaults you never changed (guess)")
        && let Some((set_count, defaults)) = rest.split_once(" set in your Keyboard Shortcuts settings, ")
    {
        return Cow::Owned(format!("你在键盘快捷键设置中配置了 {set_count} 项，另有 {defaults} 项未改动过的 macOS 默认项（推测）"));
    }
    if let Some(n) = status.strip_suffix(" settings files read") {
        return Cow::Owned(format!("已读取 {n} 个设置文件"));
    }
    if let Some(n) = status.strip_suffix(" app containers read") {
        return Cow::Owned(format!("已读取 {n} 个应用沙盒容器"));
    }
    if let Some(rest) = status.strip_prefix("macOS blocked the settings of ")
        && let Some((head, _)) = rest.split_once(". Their hotkeys are not in the list.")
        && let Some((count, names)) = head.split_once(" sandboxed apps")
    {
        return Cow::Owned(format!(
            "macOS 阻止了读取 {count} 个沙盒应用的设置{names}，它们的快捷键未列入列表。如需读取，请在“系统设置 › 隐私与安全性 › 完全磁盘访问权限”中允许 Keyclash，然后重新扫描。"
        ));
    }
    if let Some(n) = status.strip_suffix(" apps ship readable menu files") {
        return Cow::Owned(format!("{n} 个应用包含可读取的菜单文件"));
    }
    if let Some(n) = status.strip_suffix(" Electron apps scanned") {
        return Cow::Owned(format!("已扫描 {n} 个 Electron 应用"));
    }
    if let Some(n) = status.strip_suffix(" installed app versions read on an earlier scan") {
        return Cow::Owned(format!("来自之前扫描中已读取的 {n} 个已安装应用版本"));
    }
    if let Some(names) = status.strip_prefix("hotkeys stored as text: ") {
        return Cow::Owned(format!("以文本保存的快捷键：{names}"));
    }
    if let Some(rest) = status.strip_suffix(" incomplete or unavailable")
        && let Some((complete, incomplete)) = rest.split_once(" complete, ")
    {
        return Cow::Owned(format!("已完整读取 {complete} 个，未完成或不可用 {incomplete} 个"));
    }
    if let Some(ver) = status.strip_prefix("No shortcut definitions for version ") {
        return Cow::Owned(format!("暂无 {ver} 版本的快捷键定义"));
    }
    if let Some(ver) = status.strip_prefix("Version ").and_then(|s| s.strip_suffix(" defaults and named workspaces")) {
        return Cow::Owned(format!("{ver} 版本默认配置与命名工作区"));
    }
    if let Some(ver) = status.strip_prefix("Version ").and_then(|s| s.strip_suffix(": this keyboard layout has overlapping Spaceman shortcuts")) {
        return Cow::Owned(format!("{ver} 版本：当前键盘布局存在重叠的 Spaceman 快捷键"));
    }
    Cow::Borrowed(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_tags_resolve_chinese_and_english_in_priority_order() {
        assert_eq!(lang_from_locale_tags(&["zh-Hans-CN", "en-US"]), Lang::ZhHans);
        assert_eq!(lang_from_locale_tags(&["zh_CN.UTF-8"]), Lang::ZhHans);
        assert_eq!(lang_from_locale_tags(&["zh-Hant-TW", "en-US"]), Lang::ZhHans);
        assert_eq!(lang_from_locale_tags(&["en-US", "zh-Hans-CN"]), Lang::En);
        assert_eq!(lang_from_locale_tags(&["ja-JP", "zh-Hans-CN"]), Lang::ZhHans);
        assert_eq!(lang_from_locale_tags(&["C", "POSIX", "fr-FR"]), Lang::En);
        assert_eq!(lang_from_locale_tags::<&str>(&[]), Lang::En);
    }

    #[test]
    fn parses_language_preferences_and_cli_overrides() {
        assert_eq!(parse_pref("auto"), Some(LanguagePref::Auto));
        assert_eq!(parse_pref("en"), Some(LanguagePref::En));
        assert_eq!(parse_pref("zh"), Some(LanguagePref::ZhHans));
        assert_eq!(parse_pref("zh-Hans"), Some(LanguagePref::ZhHans));
        assert_eq!(parse_pref("zh_CN"), Some(LanguagePref::ZhHans));
        assert_eq!(parse_pref("简体中文"), Some(LanguagePref::ZhHans));
        assert_eq!(parse_pref("unknown"), None);

        let args = |xs: &[&str]| xs.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(forced_pref_from_args(&args(&["keyclash"]), None), Ok(None));
        assert_eq!(forced_pref_from_args(&args(&["keyclash"]), Some("zh")), Ok(Some(LanguagePref::ZhHans)));
        assert_eq!(forced_pref_from_args(&args(&["keyclash", "--lang", "zh"]), Some("en")), Ok(Some(LanguagePref::ZhHans)));
        assert_eq!(forced_pref_from_args(&args(&["keyclash", "--lang=en"]), Some("zh")), Ok(Some(LanguagePref::En)));
        assert!(forced_pref_from_args(&args(&["keyclash", "--lang"]), Some("zh")).is_err());
        assert!(forced_pref_from_args(&args(&["keyclash", "--lang", "klingon"]), Some("zh")).is_err());
        assert!(forced_pref_from_args(&args(&["keyclash"]), Some("klingon")).is_err());
        assert!(forced_pref_from_args(&args(&["keyclash"]), Some("   ")).is_err());
        assert_eq!(forced_pref_from_args(&args(&["keyclash"]), Some("")), Ok(None));
    }

    #[test]
    fn forced_auto_override_survives_saved_settings_updates() {
        let mut state = LangState::from_init(Some(LanguagePref::Auto), LanguagePref::ZhHans, Lang::En);
        assert_eq!(state.pref, LanguagePref::Auto);
        assert_eq!(state.active, Lang::En);

        // Background settings writes (such as update checks) must not undo `--lang auto`.
        state.apply_saved(LanguagePref::ZhHans, Lang::En);
        assert_eq!(state.pref, LanguagePref::Auto);
        assert_eq!(state.active, Lang::En);

        // Explicit choice in Settings replaces the startup override.
        state.set_user_pref(LanguagePref::ZhHans, Lang::En);
        assert_eq!(state.pref, LanguagePref::ZhHans);
        assert_eq!(state.active, Lang::ZhHans);
    }

    #[test]
    fn pick_and_source_notes_follow_thread_local_language() {
        {
            let _en = with_test_lang(Lang::En);
            assert_eq!(pick("Conflicts", "冲突"), "Conflicts");
            assert_eq!(source_note_name("macOS keyboard shortcuts"), "macOS keyboard shortcuts");
            assert_eq!(source_note_status("12 settings files read"), "12 settings files read");
        }
        {
            let _zh = with_test_lang(Lang::ZhHans);
            assert_eq!(pick("Conflicts", "冲突"), "冲突");
            assert_eq!(source_note_name("macOS keyboard shortcuts"), "macOS 键盘快捷键");
            assert_eq!(source_note_name("Live menus of running apps"), "运行中应用的实时菜单");
            assert_eq!(source_note_status("12 settings files read"), "已读取 12 个设置文件");
            assert_eq!(
                source_note_status("4 complete, 1 incomplete or unavailable"),
                "已完整读取 4 个，未完成或不可用 1 个"
            );
            assert!(
                source_note_status(
                    "macOS blocked the settings of 3 sandboxed apps (Foo, Bar). Their hotkeys are not in the list. To read them, allow Keyclash in System Settings › Privacy & Security › Full Disk Access, then scan again."
                )
                .contains("完全磁盘访问权限")
            );
            assert_eq!(
                source_note_status("Enabled hot keys in Keyboard Maestro Macros.plist"),
                "已从 Keyboard Maestro Macros.plist 读取启用的快捷键"
            );
            assert!(
                source_note_status("Read the launcher preference. Command and extension hotkeys are unavailable from readable local files.")
                    .contains("启动器偏好设置")
            );
            assert!(
                source_note_status("Could not read BetterTouchTool configuration directory (permission denied)")
                    .contains("BetterTouchTool 配置目录")
            );
        }
        assert_eq!(lang(), Lang::En);
    }
}
