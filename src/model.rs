//! Shared data types: a shortcut, what triggers it, and where it was found.

use crate::i18n::messages as tr;
use serde::{Deserialize, Serialize};

pub const CMD: u8 = 1;
pub const SHIFT: u8 = 2;
pub const OPT: u8 = 4;
pub const CTRL: u8 = 8;
pub const FN: u8 = 16;

/// What the person presses.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Trigger {
    /// Modifiers plus one key, such as ⌘⇧T.
    Combo { mods: u8, key: String },
    /// A modifier key pressed by itself `taps` times, such as double-tap ⌥.
    ModTap { mods: u8, taps: u8 },
    /// A modifier key held down by itself, such as hold fn.
    ModHold { mods: u8 },
}

impl Trigger {
    pub fn combo(mods: u8, key: impl Into<String>) -> Self {
        Trigger::Combo { mods, key: key.into() }
    }

    /// The modifier bits for the modifier-only triggers.
    pub fn bare_modifier(&self) -> Option<u8> {
        match self {
            Trigger::ModTap { mods, .. } | Trigger::ModHold { mods } => Some(*mods),
            Trigger::Combo { .. } => None,
        }
    }

    pub fn mods(&self) -> u8 {
        match self {
            Trigger::Combo { mods, .. } | Trigger::ModTap { mods, .. } | Trigger::ModHold { mods } => *mods,
        }
    }
}

/// Global shortcuts work everywhere; app shortcuts only when that app is in front.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Scope {
    Global,
    App,
    /// Only active inside a special mode of a tool (for example an AeroSpace mode).
    Mode,
}

/// Foreground restrictions for a shortcut owned by an automation tool.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AppContext {
    Only(Vec<String>),
    Except(Vec<String>),
}

/// How the shortcut was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Origin {
    LiveMenu,
    RememberedMenu,
    MenuFile,
    ElectronBundle,
    SystemSettings,
    AppSettings,
    ConfigFile,
    KeyRemap,
    BuiltInDefault,
}

impl Origin {
    pub fn label(self) -> &'static str {
        match self {
            Origin::LiveMenu => tr::live_menu(),
            Origin::RememberedMenu => tr::remembered_menu(),
            Origin::MenuFile => tr::app_menu_file(),
            Origin::ElectronBundle => tr::electron_app(),
            Origin::SystemSettings => tr::macos_settings(),
            Origin::AppSettings => tr::app_settings(),
            Origin::ConfigFile => tr::config_file(),
            Origin::KeyRemap => tr::key_remapper(),
            Origin::BuiltInDefault => tr::estimated_default(),
        }
    }
}

/// Restrictions in the source binding. The public Trigger stays the layout-normalized chord.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModifierConstraints {
    pub left: u8,
    pub right: u8,
    pub optional_left: u8,
    pub optional_right: u8,
}

impl ModifierConstraints {
    pub fn is_empty(&self) -> bool { *self == Self::default() }

    /// Accept a physical state for one modifier family. 1 = left, 2 = right, 3 = both.
    pub fn accepts_side(self, required: u8, bit: u8, state: u8) -> bool {
        let sides = u8::from(self.left & bit != 0) | (u8::from(self.right & bit != 0) << 1);
        let optional = u8::from(self.optional_left & bit != 0) | (u8::from(self.optional_right & bit != 0) << 1);
        if required & bit == 0 {
            state & !optional == 0
        } else if sides == 0 {
            state != 0
        } else {
            state & sides == sides && state & !(sides | optional) == 0
        }
    }

    pub fn chords(self, trigger: &Trigger) -> impl Iterator<Item = Trigger> + '_ {
        let required = trigger.mods();
        let optional = (self.optional_left | self.optional_right) & !required;
        // Enumerate subsets of the optional mask, including zero.
        std::iter::successors(Some(optional), move |&mask| (mask != 0).then(|| (mask - 1) & optional))
            .map(move |extra| match trigger {
                Trigger::Combo { key, .. } => Trigger::combo(required | extra, key.clone()),
                Trigger::ModHold { .. } => Trigger::ModHold { mods: required | extra },
                Trigger::ModTap { taps, .. } => Trigger::ModTap { mods: required | extra, taps: *taps },
            })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Shortcut {
    pub app: String,
    pub bundle: Option<String>,
    pub action: String,
    pub trigger: Trigger,
    pub scope: Scope,
    pub origin: Origin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_context: Option<AppContext>,
    #[serde(default, skip_serializing_if = "ModifierConstraints::is_empty")]
    pub modifiers: ModifierConstraints,
    /// Where exactly it came from (file, menu path, settings key).
    pub detail: String,
    pub enabled: bool,
    pub estimated: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub passthrough: bool,
    /// Process that registers the shortcut when it differs from its owner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_owner: Option<String>,
    /// Source evidence that overrides the classification inferred from `origin`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    custom_binding: Option<bool>,
    /// Seen before, but the latest incomplete menu read did not reach this item.
    #[serde(default)]
    pub retained_menu: bool,
}

impl Shortcut {
    pub fn new(app: &str, action: &str, trigger: Trigger, scope: Scope, origin: Origin) -> Self {
        Shortcut {
            app: app.to_string(),
            bundle: None,
            action: action.to_string(),
            trigger,
            scope,
            origin,
            app_context: None,
            modifiers: ModifierConstraints::default(),
            detail: String::new(),
            enabled: true,
            estimated: false,
            passthrough: false,
            runtime_owner: None,
            custom_binding: None,
            retained_menu: false,
        }
    }
    pub fn bundle(mut self, b: Option<&str>) -> Self {
        self.bundle = b.map(|s| s.to_string());
        self
    }
    pub fn with_modifiers(mut self, modifiers: ModifierConstraints) -> Self {
        self.modifiers = modifiers;
        self
    }
    pub fn registered_by(mut self, runtime_owner: &str) -> Self {
        self.runtime_owner = Some(runtime_owner.to_owned());
        self
    }
    pub fn in_apps(mut self, context: AppContext) -> Self {
        let (scope, label, bundles) = match &context {
            AppContext::Only(bundles) => (Scope::App, "Only in", bundles),
            AppContext::Except(bundles) => (Scope::Global, "Except in", bundles),
        };
        self.scope = scope;
        self.detail.push_str(&format!(" · {label} {}", bundles.join(", ")));
        self.app_context = Some(context);
        self
    }

    pub fn applies_in(&self, bundle: &str) -> bool {
        if self.scope == Scope::Mode {
            return false;
        }
        let contains = |bundles: &[String]| bundles.iter().any(|b| b.eq_ignore_ascii_case(bundle));
        match &self.app_context {
            Some(AppContext::Only(bundles)) => contains(bundles),
            Some(AppContext::Except(bundles)) => !contains(bundles),
            None => match self.scope {
                Scope::Global => true,
                Scope::App => self.bundle.as_deref().is_some_and(|b| b == "*" || b.eq_ignore_ascii_case(bundle)),
                Scope::Mode => false,
            },
        }
    }
    pub fn detail(mut self, d: impl Into<String>) -> Self {
        self.detail = d.into();
        self
    }
    pub fn estimated(mut self, e: bool) -> Self {
        self.estimated = e;
        self
    }
    pub fn custom_binding(mut self, custom: bool) -> Self {
        self.custom_binding = Some(custom);
        self
    }

    /// Settings and config rows are custom where the scanner reads a stored binding.
    /// App settings can identify a known default, and macOS settings need positive
    /// evidence of a user override. Menus and bundled defaults never qualify on their own.
    /// A binding can be custom even if it is disabled or its runtime behavior is estimated.
    pub fn is_custom(&self) -> bool {
        match self.origin {
            Origin::AppSettings => self.custom_binding.unwrap_or(true),
            Origin::SystemSettings => self.custom_binding.unwrap_or(false),
            Origin::ConfigFile | Origin::KeyRemap => true,
            Origin::LiveMenu
            | Origin::RememberedMenu
            | Origin::MenuFile
            | Origin::ElectronBundle
            | Origin::BuiltInDefault => false,
        }
    }
    #[allow(dead_code)]
    pub fn enabled(mut self, e: bool) -> Self {
        self.enabled = e;
        self
    }
    /// One owner per app (bundle id when known, else name).
    pub fn owner(&self) -> String {
        self.bundle.clone().unwrap_or_else(|| self.app.clone())
    }

    pub fn display_action(&self) -> std::borrow::Cow<'_, str> {
        if self.origin == Origin::AppSettings && self.bundle.as_deref() == Some(crate::launchers::RAYCAST) {
            if self.detail.ends_with(" · raycastGlobalHotkey") || self.detail.ends_with(" · globalHotkey") {
                return tr::open_raycast().into();
            }
            if self.detail.contains(" · raycast_hyperKey_state") || self.detail.contains(" · hyperKeyCode") {
                return tr::raycast_hyper().into();
            }
            if self.detail.starts_with(crate::launchers::raycast_import::EXPORT_DETAIL_PREFIX) {
                return crate::i18n::raycast_action(&self.action);
            }
        }
        let title = if self.bundle.as_deref() == Some(crate::bundle::BUNDLE_ID) && self.action == "Peek at this app's shortcuts" {
            tr::peek_action()
        } else if self.origin == Origin::SystemSettings && self.bundle.as_deref() == Some(crate::sources::MACOS) {
            match self.action.as_str() {
                "Change input source" => tr::switch_input(),
                "Show Emoji & Symbols" => tr::emoji_symbols(),
                "Start Dictation" => tr::dictate(),
                "Show Desktop" => tr::show_desktop(),
                "Quick Note" => tr::quick_note(),
                "Game Overlay" => tr::game_overlay(),
                _ => &self.action,
            }
        } else {
            &self.action
        };
        title.into()
    }

    /// Preserve scanned evidence (menu paths, keys, and file names) verbatim.
    pub fn display_detail(&self) -> std::borrow::Cow<'_, str> {
        if self.origin == Origin::AppSettings && self.bundle.as_deref() == Some(crate::launchers::RAYCAST)
            && let Some(rest) = self.detail.strip_prefix(crate::launchers::raycast_import::EXPORT_DETAIL_PREFIX)
        {
            let (date, field) = rest.split_once(" · ").unwrap_or((rest, ""));
            let label = if field == "command" { tr::raycast_command() } else { field };
            return format!("{}{date} · {label}", tr::raycast_export()).into();
        }
        if let Some(context) = &self.app_context
            && let Some((source, suffix)) = self.detail.rsplit_once(" · ")
        {
            // Localize only the suffix appended by in_apps, never a scanned action or path.
            let scope = match context {
                AppContext::Only(ids) if suffix.starts_with("Only in ") => tr::only_in(ids.join(tr::list_separator())),
                AppContext::Except(ids) if suffix.starts_with("Except in ") => tr::except_in(ids.join(tr::list_separator())),
                _ => return self.detail.as_str().into(),
            };
            return format!("{source} · {scope}").into();
        }
        if self.bundle.as_deref() == Some(crate::bundle::BUNDLE_ID) && self.action == "Peek at this app's shortcuts" {
            return tr::peek_tip(crate::keys::mod_symbols(self.trigger.mods()).join("")).into();
        }
        if self.origin == Origin::SystemSettings
            && let Some(rest) = self.detail.strip_prefix("Keyboard Shortcuts")
        {
            let mut parts = rest.split(" · ");
            let mut description = format!("{}{}", tr::macos_keyboard_shortcuts(), parts.next().unwrap_or_default());
            for part in parts {
                description.push_str(" · ");
                description.push_str(match part {
                    "turned on, macOS default keys" => tr::default_keys(),
                    "macOS default, never changed" => tr::system_default_keys(),
                    _ => part,
                });
            }
            return description.into();
        }
        if self.origin == Origin::AppSettings
            && let Some(rest) = self.detail.strip_prefix("Settings key ")
        {
            let mut parts = rest.split(" · ");
            let mut description = tr::settings_key(parts.next().unwrap_or_default());
            for part in parts {
                description.push_str(" · ");
                description.push_str(match part {
                    "only while its window is open" => tr::window_only(),
                    "turned off in MacShot" => tr::macshot_off(),
                    "the app has some hotkeys turned off, and Keyclash cannot tell which" => tr::disabled_unknown(),
                    _ => part,
                });
            }
            return description.into();
        }
        if self.origin == Origin::BuiltInDefault {
            if let Some(key) = self
                .detail
                .strip_prefix("Rectangle default for ")
                .and_then(|v| v.strip_suffix(" (not stored in its settings)"))
            {
                return tr::rectangle_default(key).into();
            }
            if let Some(version) = self
                .detail
                .strip_prefix("Spaceman ")
                .and_then(|v| v.strip_suffix(" hotkey defaults; registration depends on Spaceman's runtime state"))
            {
                return tr::spaceman_detail(version).into();
            }
        }
        match self.detail.as_str() {
            "Keyboard › Press fn/Globe key to" => return tr::fn_setting().into(),
            "accelerator in app.asar" => return tr::app_asar("accelerator").into(),
            "globalShortcut.register in app.asar" => return tr::app_asar("globalShortcut.register").into(),
            "Zethos default quick-entry shortcut (double-tap a modifier)" => return tr::zethos_default().into(),
            "Zethos settings key \"customKeyboardShortcut\"" => {
                return format!("Zethos · {}", tr::settings_key("customKeyboardShortcut")).into();
            }
            _ => {}
        }
        if let Some(rest) = self
            .detail
            .strip_prefix("Custom menu shortcut (System Settings › Keyboard › App Shortcuts)")
        {
            return format!("{}{rest}", tr::macos_app_shortcuts()).into();
        }
        std::borrow::Cow::Borrowed(&self.detail)
    }

    pub fn source_label(&self) -> &'static str {
        if self.retained_menu { tr::unverified_menu() } else { self.origin.label() }
    }
}

#[derive(Clone, Debug, Default)]
pub struct AppInfo {
    pub name: String,
    pub bundle: Option<String>,
    pub path: String,
    pub running: bool,
    pub background_only: bool,
    pub has_menu_file: bool,
    pub has_electron: bool,
}

#[derive(Clone, Debug, Default)]
pub struct SourceNote {
    pub name: String,
    pub count: usize,
    pub status: String,
    pub ok: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoped_details_localize_only_generated_text() {
        use crate::i18n::{Lang, LanguagePref, resolve_with, with_test_lang};
        let ids = vec!["com.example.A".to_owned(), "com.example.B".to_owned()];
        let row = Shortcut::new("Tool", "Run", Trigger::combo(CMD, "K"), Scope::Global, Origin::AppSettings)
            .detail("file · Only in my macro");
        for pref in LanguagePref::ALL.into_iter().skip(1) {
            let _lang = with_test_lang(resolve_with(pref, Lang::En));
            let only = row.clone().in_apps(AppContext::Only(ids.clone()));
            let except = row.clone().in_apps(AppContext::Except(ids.clone()));
            let names = ids.join(tr::list_separator());
            assert_eq!(only.display_detail(), format!("file · Only in my macro · {}", tr::only_in(&names)));
            assert_eq!(except.display_detail(), format!("file · Only in my macro · {}", tr::except_in(&names)));
            assert_eq!(only.detail, "file · Only in my macro · Only in com.example.A, com.example.B");
            assert_eq!(except.detail, "file · Only in my macro · Except in com.example.A, com.example.B");
        }
    }

    #[test]
    fn classifies_every_shortcut_origin() {
        for (origin, custom) in [
            (Origin::LiveMenu, false),
            (Origin::RememberedMenu, false),
            (Origin::MenuFile, false),
            (Origin::ElectronBundle, false),
            (Origin::SystemSettings, false),
            (Origin::AppSettings, true),
            (Origin::ConfigFile, true),
            (Origin::KeyRemap, true),
            (Origin::BuiltInDefault, false),
        ] {
            let row = Shortcut::new("App", "Action", Trigger::combo(CMD, "K"), Scope::App, origin);
            assert_eq!(row.is_custom(), custom, "{origin:?}");
            assert_eq!(row.enabled(false).estimated(true).is_custom(), custom, "{origin:?}");
        }
    }

    #[test]
    fn custom_evidence_round_trips_and_older_rows_keep_their_origin_classification() {
        for (origin, override_value) in [(Origin::SystemSettings, true), (Origin::AppSettings, false)] {
            let old = Shortcut::new("App", "Action", Trigger::combo(CMD, "K"), Scope::App, origin);
            let legacy_json = serde_json::to_value(&old).unwrap();
            assert!(legacy_json.get("custom_binding").is_none());
            let legacy: Shortcut = serde_json::from_value(legacy_json).unwrap();
            assert_eq!(legacy.is_custom(), !override_value);

            let json = serde_json::to_value(old.custom_binding(override_value)).unwrap();
            let updated: Shortcut = serde_json::from_value(json).unwrap();
            assert_eq!(updated.is_custom(), override_value);
        }
    }
}
