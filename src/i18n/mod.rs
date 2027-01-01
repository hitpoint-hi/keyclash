//! Native UI language. Report and agent processes keep the English default.
mod raycast;
pub use raycast::raycast_action;
mod notes;
pub use notes::{source_note_name, source_note_status};
pub mod messages;

use serde::{Deserialize, Serialize};
use std::sync::RwLock;

/// Render a saved reload instruction without parsing app names or menu titles out of prose.
pub fn after_apply_hint(plan: &crate::remap::Plan) -> String {
    use crate::remap::{self, Change};
    if let Change::MenuKeys { domain, title, .. } = &plan.change {
        let app = if domain == "NSGlobalDomain" { messages::each_app() } else { &plan.app };
        return messages::reload_app(app, title);
    }
    match plan.after_apply.as_str() {
        remap::RELOAD_AEROSPACE => messages::reload_aerospace(),
        remap::RELOAD_OMNI => messages::reload_omni(),
        remap::RELOAD_SKHD => messages::reload_skhd(),
        other => other,
    }.to_owned()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LanguagePref {
    #[default]
    Auto,
    En,
    ZhHans,
    ZhHant,
    Ja,
    Ko,
    Es,
    De,
    Fr,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    En,
    ZhHans,
    ZhHant,
    Ja,
    Ko,
    Es,
    De,
    Fr,
}

impl LanguagePref {
    pub const ALL: [Self; 9] = [
        Self::Auto,
        Self::En,
        Self::ZhHans,
        Self::ZhHant,
        Self::Ja,
        Self::Ko,
        Self::Es,
        Self::De,
        Self::Fr,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => messages::auto(),
            Self::En => "English",
            Self::ZhHans => "简体中文",
            Self::ZhHant => "繁體中文",
            Self::Ja => "日本語",
            Self::Ko => "한국어",
            Self::Es => "Español",
            Self::De => "Deutsch",
            Self::Fr => "Français",
        }
    }
}

static STATE: RwLock<LangState> = RwLock::new(LangState {
    active: Lang::En,
    pref: LanguagePref::Auto,
    forced: None,
});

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

pub fn pref() -> LanguagePref {
    STATE.read().unwrap().pref
}

pub fn lang() -> Lang {
    #[cfg(test)]
    if let Some(local) = TEST_LANG.with(|cell| cell.get()) {
        return local;
    }
    STATE.read().unwrap().active
}

/// Pure language-preference state machine, shared by the UI and isolated unit tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LangState {
    active: Lang,
    pref: LanguagePref,
    forced: Option<LanguagePref>,
}

impl LangState {
    fn from_init(forced: Option<LanguagePref>, saved: LanguagePref, system: Lang) -> Self {
        let effective = forced.unwrap_or(saved);
        Self {
            active: resolve_with(effective, system),
            pref: effective,
            forced,
        }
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

pub(crate) fn resolve_with(pref: LanguagePref, system: Lang) -> Lang {
    match pref {
        LanguagePref::En => Lang::En,
        LanguagePref::ZhHans => Lang::ZhHans,
        LanguagePref::ZhHant => Lang::ZhHant,
        LanguagePref::Ja => Lang::Ja,
        LanguagePref::Ko => Lang::Ko,
        LanguagePref::Es => Lang::Es,
        LanguagePref::De => Lang::De,
        LanguagePref::Fr => Lang::Fr,
        LanguagePref::Auto => system,
    }
}

/// Localize argument errors without loading preferences. Protocols also use this to restore English.
pub fn init_cli(forced: Option<LanguagePref>) {
    *STATE.write().unwrap() = LangState::from_init(forced, LanguagePref::En, Lang::En);
}

pub fn init(forced: Option<LanguagePref>, saved: LanguagePref) {
    let next = LangState::from_init(forced, saved, detect_system_lang());
    *STATE.write().unwrap() = next;
}

pub fn apply_saved(saved: LanguagePref) {
    let system = detect_system_lang();
    STATE.write().unwrap().apply_saved(saved, system);
}

pub fn set_user_pref(pref: LanguagePref) {
    let system = detect_system_lang();
    STATE.write().unwrap().set_user_pref(pref, system);
}

fn locale_pref(tag: &str) -> Option<LanguagePref> {
    let base = tag.trim().split(['.', '@']).next()?.to_ascii_lowercase();
    let mut parts = base.split(['-', '_']);
    let language = parts.next()?;
    let first = parts.next();
    if first
        .into_iter()
        .chain(parts)
        .any(|part| part.is_empty() || part.len() > 8 || !part.bytes().all(|c| c.is_ascii_alphanumeric()))
    {
        return None;
    }
    match language {
        "zh" => Some(match first {
            Some("hant" | "tw" | "hk" | "mo") => LanguagePref::ZhHant,
            Some("hans" | "cn" | "sg") | None => LanguagePref::ZhHans,
            _ => return None,
        }),
        "ja" => Some(LanguagePref::Ja),
        "ko" => Some(LanguagePref::Ko),
        "es" => Some(LanguagePref::Es),
        "fr" => Some(LanguagePref::Fr),
        "de" => Some(LanguagePref::De),
        "en" => Some(LanguagePref::En),
        _ => None,
    }
}

fn lang_from_locale_tags<S: AsRef<str>>(tags: &[S]) -> Lang {
    tags.iter()
        .find_map(|tag| locale_pref(tag.as_ref()))
        .map_or(Lang::En, |pref| resolve_with(pref, Lang::En))
}

pub fn parse_pref(value: &str) -> Option<LanguagePref> {
    match value.trim().to_lowercase().as_str() {
        "auto" | "system" => Some(LanguagePref::Auto),
        "chinese" | "中文" => Some(LanguagePref::ZhHans),
        name => locale_pref(name).or_else(|| {
            LanguagePref::ALL[1..]
                .iter()
                .copied()
                .find(|p| p.label().to_lowercase() == name)
        }),
    }
}

pub fn forced_pref_from_args(args: &[String], env_value: Option<&str>) -> Result<Option<LanguagePref>, String> {
    let parse = |value: &str| parse_pref(value).ok_or_else(|| messages::invalid_language(&format!("{value:?}")));
    let mut forced = None;
    for (i, arg) in args.iter().enumerate().skip(1) {
        let value = if arg == "--lang" {
            args.get(i + 1).map(String::as_str)
        } else if let Some(value) = arg.strip_prefix("--lang=") {
            Some(value)
        } else {
            continue;
        };
        let value = value.filter(|s| !s.trim().is_empty() && !s.trim_start().starts_with('-'))
            .ok_or_else(|| messages::language_usage().to_owned())?;
        forced.get_or_insert(parse(value)?);
    }
    if forced.is_some() {
        return Ok(forced);
    }
    env_value.filter(|s| !s.is_empty()).map(parse).transpose()
}

#[cfg(test)]
fn detect_system_lang() -> Lang {
    Lang::En
}

#[cfg(not(test))]
fn detect_system_lang() -> Lang {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_tags_resolve_chinese_and_english_in_priority_order() {
        assert_eq!(lang_from_locale_tags(&["zh-Hans-CN", "en-US"]), Lang::ZhHans);
        assert_eq!(lang_from_locale_tags(&["zh_CN.UTF-8"]), Lang::ZhHans);
        assert_eq!(lang_from_locale_tags(&["zh-Hant-TW", "en-US"]), Lang::ZhHant);
        assert_eq!(lang_from_locale_tags(&["en-US", "zh-Hans-CN"]), Lang::En);
        assert_eq!(lang_from_locale_tags(&["ja-JP", "zh-Hans-CN"]), Lang::Ja);
        assert_eq!(lang_from_locale_tags(&["C", "POSIX", "fr-FR"]), Lang::Fr);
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
        assert_eq!(parse_pref("zh-Hant-"), None);
        assert_eq!(parse_pref("fr-FR-?"), None);
        assert_eq!(parse_pref("es--MX"), None);

        let args = |xs: &[&str]| xs.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(forced_pref_from_args(&args(&["keyclash"]), None), Ok(None));
        assert_eq!(
            forced_pref_from_args(&args(&["keyclash"]), Some("zh")),
            Ok(Some(LanguagePref::ZhHans))
        );
        assert_eq!(
            forced_pref_from_args(&args(&["keyclash", "--lang", "zh"]), Some("en")),
            Ok(Some(LanguagePref::ZhHans))
        );
        assert_eq!(
            forced_pref_from_args(&args(&["keyclash", "--lang=en"]), Some("zh")),
            Ok(Some(LanguagePref::En))
        );
        assert!(forced_pref_from_args(&args(&["keyclash", "--lang"]), Some("zh")).is_err());
        assert!(forced_pref_from_args(&args(&["keyclash", "--lang", "klingon"]), Some("zh")).is_err());
        for bad in ["--lang=", "--lang=bad", "--lang=--report", "--lang"] {
            assert!(forced_pref_from_args(&args(&["keyclash", "--lang=en", bad]), None).is_err());
        }
        assert!(forced_pref_from_args(&args(&["keyclash", "--lang=en", "--lang", "--bogus"]), None).is_err());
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
    fn labels_and_source_notes_follow_thread_local_language() {
        {
            let _en = with_test_lang(Lang::En);
            assert_eq!(messages::conflicts(), "Conflicts");
            assert_eq!(source_note_name("macOS keyboard shortcuts"), "macOS keyboard shortcuts");
            assert_eq!(source_note_status("12 settings files read"), "12 settings files read");
        }
        {
            let _zh = with_test_lang(Lang::ZhHans);
            assert_eq!(messages::conflicts(), "冲突");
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

    #[test]
    fn all_locales_follow_priority_and_round_trip() {
        use crate::settings::Settings;
        for (pref, lang, saved, tags) in [
            (LanguagePref::En, Lang::En, "en", &["en", "en-US", "en_GB.UTF-8"][..]),
            (
                LanguagePref::ZhHans,
                Lang::ZhHans,
                "zh_hans",
                &["zh", "zh-Hans", "zh-CN", "zh-SG", "zh-Hans-CN", "zh-Hans-HK"],
            ),
            (
                LanguagePref::ZhHant,
                Lang::ZhHant,
                "zh_hant",
                &["zh-Hant", "zh-Hant-TW", "zh-TW", "zh-HK", "zh-MO", "zh_Hant_CN"],
            ),
            (LanguagePref::Ja, Lang::Ja, "ja", &["ja", "ja-JP"]),
            (LanguagePref::Ko, Lang::Ko, "ko", &["ko", "ko-KR"]),
            (LanguagePref::Es, Lang::Es, "es", &["es", "es-419", "es-ES", "es-MX"]),
            (LanguagePref::De, Lang::De, "de", &["de", "de-AT", "de-DE"]),
            (LanguagePref::Fr, Lang::Fr, "fr", &["fr", "fr-CA", "fr-FR"]),
        ] {
            for tag in tags {
                assert_eq!(lang_from_locale_tags(&["it", tag, "en", "ko"]), lang);
                assert_eq!(parse_pref(tag), Some(pref));
                assert_eq!(
                    forced_pref_from_args(&["keyclash".into(), format!("--lang={tag}")], Some("auto")),
                    Ok(Some(pref))
                );
                assert_eq!(forced_pref_from_args(&[], Some(tag)), Ok(Some(pref)));
            }
            assert_eq!(parse_pref(pref.label()), Some(pref));
            let s: Settings = serde_json::from_value(serde_json::json!({"language":saved})).unwrap();
            assert_eq!(s.language, pref);
            assert_eq!(serde_json::to_value(s).unwrap()["language"], saved);
            let _guard = with_test_lang(lang);
            for label in [
                messages::conflicts(),
                messages::settings(),
                messages::all_shortcuts(),
                messages::language(),
            ] {
                assert!(!label.trim().is_empty());
                if lang != Lang::En {
                    assert!(!["Conflicts", "Settings…", "All shortcuts", "Language"].contains(&label));
                }
            }
            assert!(source_note_status("7 settings files read").contains('7'));
            for raw in [
                "Read launcher preferences and imported Raycast export.",
                "Read imported Raycast export. Live databases are encrypted.",
                "Read launcher preferences and imported Raycast export (2026-12-26).",
                "Read imported Raycast export (2026-12-26). Live databases are encrypted.",
            ] {
                let displayed = source_note_status(raw);
                assert_eq!(displayed == raw, lang == Lang::En, "{lang:?}: {displayed}");
                assert_eq!(displayed.contains("2026-12-26"), raw.contains("2026-12-26"));
            }
            if lang == Lang::ZhHant {
                assert!(messages::all_shortcuts().contains("快速鍵"));
                assert!(messages::settings().contains("設定"));
                assert_eq!(messages::conflicts(), "衝突");
                assert_eq!(messages::apply_anyway(), "仍要套用");
                assert_eq!(messages::apply_change(), "套用變更");
                assert!(messages::waiting_for_scan().contains("再套用"));
                assert!(messages::preview_remap().contains("預覽並套用"));
                assert!(messages::recovery_required().contains("套用其他方案前"));
                assert!(messages::changed_during_apply().contains("套用變更時"));
                assert!(messages::reload_app("App", "Open").contains("啟動時套用快速鍵"));
            }
        }
        let auto: Settings = serde_json::from_str(r#"{"language":"auto"}"#).unwrap();
        assert_eq!(auto.language, LanguagePref::Auto);
        assert_eq!(serde_json::to_value(auto).unwrap()["language"], "auto");
    }
}
