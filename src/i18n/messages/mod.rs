//! Typed UI messages grouped by surface. Every row requires eight literals.
//! Formatted messages use Rust's positional arguments, so missing or invalid
//! arguments fail at compile time. User-provided values are never parsed as text.
macro_rules! message {
    ($name:ident, $($lang:ident => $text:literal),+) => {
        pub fn $name() -> &'static str {
            match crate::i18n::lang() {
                $(crate::i18n::Lang::$lang => $text),+
            }
        }
    };
    ($name:ident($($arg:ident),+), $($lang:ident => $text:literal),+) => {
        pub fn $name($($arg: impl std::fmt::Display),+) -> String {
            message!(@format ($($arg),+), $($lang => $text),+)
        }
    };
    (@format $args:tt, $($lang:ident => $text:literal),+) => {
        match crate::i18n::lang() {
            $(crate::i18n::Lang::$lang => message!(@render $args, $text)),+
        }
    };
    (@render ($($arg:ident),+), $text:literal) => { format!($text, $($arg),+) };
}

macro_rules! messages {
    ($($name:ident $(($($arg:ident),+))? => [
        $en:literal, $sc:literal, $tc:literal, $ja:literal, $ko:literal, $es:literal, $de:literal, $fr:literal,
    ],)+) => {
        $(message!($name $(($($arg),+))?, En => $en, ZhHans => $sc, ZhHant => $tc, Ja => $ja, Ko => $ko, Es => $es, De => $de, Fr => $fr);)+

        #[test]
        fn translations_are_complete() {
            #[cfg(target_os = "macos")]
            crate::theme::check_catalog_glyphs(concat!($($en,$sc,$tc,$ja,$ko,$es,$de,$fr,)+));
            $(super::check(stringify!($name), [$en,$sc,$tc,$ja,$ko,$es,$de,$fr]);)+
        }
    };
}

#[cfg(test)]
fn check(key: &str, labels: [&str; 8]) {
    fn placeholders(text: &str) -> Vec<&str> {
        let mut fields = text
            .split('{')
            .skip(1)
            .map(|s| s.split_once('}').unwrap().0)
            .collect::<Vec<_>>();
        fields.sort_unstable();
        fields
    }
    let expected = placeholders(labels[0]);
    let zh_hant = labels[2];
    for phrase in [
        "App 更改", "仍要 App", "再 App", "App 其他方案", "預覽並 App", "啟動時 App",
        "選中", "錄入", "字號",
    ] {
        assert!(!zh_hant.contains(phrase), "{key}: unexpected {phrase:?} in {zh_hant}");
    }
    for label in labels {
        assert!(!label.trim().is_empty(), "{key}");
        assert_eq!(placeholders(label), expected, "{key}: {label}");
    }
}

mod conflicts;
pub use conflicts::*;
mod errors;
pub use errors::*;
mod keyboard;
pub use keyboard::*;
mod panel;
pub use panel::*;
mod raycast;
pub use raycast::*;
mod resolver;
pub use resolver::*;
mod sources;
pub use sources::*;
mod system;
pub use system::*;
mod ui;
pub use ui::*;
mod usage;
pub use usage::*;
mod welcome;
pub use welcome::*;
