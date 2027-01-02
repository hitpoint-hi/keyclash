//! Colors, fonts and shared widgets for light and dark mode.
//! Every screen reads its colors from `th()`, so one switch changes the whole app.

use crate::conflicts::Kind;
use eframe::egui::{self, Color32, CornerRadius, RichText, Stroke, StrokeKind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

pub struct Theme {
    pub dark: bool,
    /// Window background.
    pub bg: Color32,
    /// Header and floating panels.
    pub surface: Color32,
    /// Cards on the background.
    pub card: Color32,
    /// Buttons, hovered rows, segmented controls.
    pub raised: Color32,
    /// Text boxes.
    pub field: Color32,
    pub line: Color32,
    pub line_strong: Color32,
    pub text: Color32,
    pub text2: Color32,
    pub muted: Color32,
    pub faint: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub keycap: Color32,
    pub keycap_line: Color32,
    pub keycap_edge: Color32,
    /// Outline of an unused key on the keyboard map: 3:1 against the card and the key cap.
    pub key_line: Color32,
    // Modifier symbols. Each hue is tuned to stay readable on its background.
    pub cmd: Color32,
    pub opt: Color32,
    pub shift: Color32,
    pub ctrl: Color32,
    pub fnk: Color32,
    pub good: Color32,
    pub warn: Color32,
    pub star: Color32,
    pub clash: Color32,
    pub blocks: Color32,
    pub same: Color32,
    pub inside: Color32,
    pub shared: Color32,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// The dark theme uses the dark sections of keyclash.app, which come from the app icon
/// (`assets/make_icon.swift`): the navy tile, the blue and red halves of the cracked key, and the yellow light in the crack.
pub static DARK: Theme = Theme {
    dark: true,
    // Navy surfaces from the icon tile (#0F1219 to #2B3145), darkest at the back.
    bg: rgb(0x0F1219),
    surface: rgb(0x151821),
    card: rgb(0x171B25),
    raised: rgb(0x1F2431),
    field: rgb(0x0B0D13),
    line: rgb(0x262B38),
    line_strong: rgb(0x3A4152),
    text: rgb(0xEEF0F4),
    text2: rgb(0xC3C8D2),
    muted: rgb(0x8E95A3),
    faint: rgb(0x626A7D),
    // The icon's blue half, a shade between its two stops (#6DB4FF and #2B74E0).
    // Light enough for 4.5:1 on its own badge tint and 3:1 for key outlines on cards.
    accent: rgb(0x5CA3FA),
    on_accent: rgb(0x08111F),
    keycap: rgb(0x262B38),
    keycap_line: rgb(0x4F576A),
    keycap_edge: rgb(0x07090E),
    key_line: rgb(0x767F94),
    cmd: rgb(0x4CC2FF),
    // The icon's spark yellow: the glow around the crack.
    opt: rgb(0xFFC94A),
    shift: rgb(0x4ADE80),
    ctrl: rgb(0xFF7AC8),
    fnk: rgb(0xC58AF9),
    good: rgb(0x4ADE80),
    warn: rgb(0xFFC94A),
    star: rgb(0xFFC94A),
    // A shade within the icon's red-half gradient (#FF8C7A to #E83F4D), light enough for 4.5:1 on its badge tint.
    clash: rgb(0xFF5C61),
    // The icon's spark orange: the outer glow of the crack.
    blocks: rgb(0xFF9A2E),
    same: rgb(0xEDC94A),
    inside: rgb(0xA896FF),
    shared: rgb(0x8E95A3),
};

/// The light theme uses the keyclash.app palette, which comes from the app icon
/// (`assets/make_icon.swift`): paper, navy ink, and the blue and red halves of the key.
pub static LIGHT: Theme = Theme {
    dark: false,
    bg: rgb(0xF4F6FA),
    surface: rgb(0xFFFFFF),
    card: rgb(0xFFFFFF),
    raised: rgb(0xEAEDF3),
    field: rgb(0xFFFFFF),
    line: rgb(0xDFE3EA),
    line_strong: rgb(0xC6CBD5),
    text: rgb(0x151821),
    // The site's secondary (#4B5263), a step darker so it keeps 7:1 on raised controls.
    text2: rgb(0x464D5E),
    muted: rgb(0x5F6877),
    faint: rgb(0x949CAA),
    // The icon's blue half (#2B74E0), darkened for 4.5:1 on cards and under white text.
    accent: rgb(0x1F63D0),
    on_accent: rgb(0xFFFFFF),
    keycap: rgb(0xFAFBFC),
    keycap_line: rgb(0xC6CBD5),
    keycap_edge: rgb(0xB3B9C5),
    key_line: rgb(0x878F9D),
    cmd: rgb(0x0B72CC),
    opt: rgb(0xA26200),
    shift: rgb(0x16803A),
    ctrl: rgb(0xB8287A),
    fnk: rgb(0x8338C2),
    // Darkened for >= 4.5:1 contrast on its own 14% badge tint in light mode.
    good: rgb(0x116E32),
    warn: rgb(0xA26200),
    star: rgb(0xD99A00),
    // The icon's red half (#E83F4D) at the same hue, darkened for 4.5:1 on its own badge tint
    // and kept apart from the Control pink.
    clash: rgb(0xC21F2B),
    blocks: rgb(0xAD4B00),
    same: rgb(0x7D5D00),
    inside: rgb(0x5E43D6),
    shared: rgb(0x5F6877),
};

static IS_DARK: AtomicBool = AtomicBool::new(true);

/// The theme that is on screen now.
pub fn th() -> &'static Theme {
    if IS_DARK.load(Ordering::Relaxed) { &DARK } else { &LIGHT }
}

/// Blend `b` into `a`. The result is opaque, so it looks the same on any background.
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()))
}

impl Theme {
    /// A soft fill of color `c` for badges, callouts and keys.
    pub fn tint(&self, c: Color32, t: f32) -> Color32 {
        mix(self.card, c, t)
    }

    pub fn kind(&self, k: Kind) -> Color32 {
        match k {
            Kind::Clash => self.clash,
            Kind::Blocks => self.blocks,
            Kind::SameModifier => self.same,
            Kind::InsideApp => self.inside,
            Kind::Shared => self.shared,
        }
    }

    /// The color of a modifier symbol; plain keys use the text color.
    pub fn sym(&self, s: &str) -> Color32 {
        if s.contains('⌘') {
            self.cmd
        } else if s.contains('⌥') {
            self.opt
        } else if s.contains('⇧') {
            self.shift
        } else if s.contains('⌃') {
            self.ctrl
        } else if s.contains("fn") || s.contains(crate::keys::FN_SYMBOL) {
            self.fnk
        } else {
            self.text
        }
    }
}

// ------------------------------------------------------------ preference

/// Which theme the user picked. `System` follows macOS.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pref {
    System = 0,
    Light = 1,
    Dark = 2,
}

static PREF: AtomicU8 = AtomicU8::new(0);

fn pref_path() -> std::path::PathBuf {
    crate::sources::data_dir().join("theme")
}

pub fn pref() -> Pref {
    match PREF.load(Ordering::Relaxed) {
        1 => Pref::Light,
        2 => Pref::Dark,
        _ => Pref::System,
    }
}

pub fn parse_pref(s: &str) -> Option<Pref> {
    Some(match s.trim().to_lowercase().as_str() {
        "light" => Pref::Light,
        "dark" => Pref::Dark,
        "system" | "auto" => Pref::System,
        _ => return None,
    })
}

/// Switch the theme. `save` keeps the choice for the next start.
pub fn set_pref(ctx: &egui::Context, p: Pref, save: bool) {
    PREF.store(p as u8, Ordering::Relaxed);
    ctx.set_theme(match p {
        Pref::System => egui::ThemePreference::System,
        Pref::Light => egui::ThemePreference::Light,
        Pref::Dark => egui::ThemePreference::Dark,
    });
    sync(ctx);
    if save {
        let path = pref_path();
        let name = match p {
            Pref::System => "system",
            Pref::Light => "light",
            Pref::Dark => "dark",
        };
        if let Err(e) = crate::sources::write_atomic(&path, name.as_bytes()) {
            crate::hotkey::log(&format!("could not save {}: {e}", path.display()));
        }
    }
}

/// Read which theme egui uses this frame. Call it at the start of every frame.
pub fn sync(ctx: &egui::Context) {
    IS_DARK.store(ctx.theme() == egui::Theme::Dark, Ordering::Relaxed);
}

// ------------------------------------------------------------ setup

/// Fonts, colors and spacing. `forced` (from `--theme`) wins over the saved choice and is not saved.
pub fn setup(ctx: &egui::Context, forced: Option<Pref>) {
    set_language_fonts(ctx);
    ctx.set_visuals_of(egui::Theme::Dark, visuals(&DARK));
    ctx.set_visuals_of(egui::Theme::Light, visuals(&LIGHT));
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(11.0, 5.0);
        s.spacing.interact_size.y = 26.0;
        for (ts, size) in [
            (egui::TextStyle::Body, 13.5),
            (egui::TextStyle::Button, 13.5),
            (egui::TextStyle::Heading, 20.0),
            (egui::TextStyle::Monospace, 13.0),
            (egui::TextStyle::Small, 11.5),
        ] {
            if let Some(f) = s.text_styles.get_mut(&ts) {
                f.size = size;
            }
        }
    });
    let saved = std::fs::read_to_string(pref_path()).ok().and_then(|s| parse_pref(&s));
    set_pref(ctx, forced.or(saved).unwrap_or(Pref::System), false);
}

struct Script {
    id: &'static str,
    faces: &'static [&'static str],
    files: &'static [&'static str],
    sample: &'static str,
}

const SCRIPTS: &[Script] = &[
    Script {
        id: "sc",
        faces: &[
            "PingFangSC-Regular",
            "HiraginoSansGB-W3",
            "STHeitiSC-Light",
            "STHeitiSC-Medium",
        ],
        files: &[
            "PingFang.ttc",
            "Hiragino Sans GB.ttc",
            "STHeiti Light.ttc",
            "STHeiti Medium.ttc",
        ],
        sample: "简体中文快捷键设置冲突",
    },
    Script {
        id: "tc",
        faces: &[
            "PingFangTC-Regular",
            "HiraginoSansTC-W3",
            "STHeitiTC-Light",
            "STSongti-TC-Regular",
        ],
        files: &[
            "PingFang.ttc",
            "Hiragino Sans TC.ttc",
            "STHeiti Light.ttc",
            "Supplemental/Songti.ttc",
        ],
        sample: "繁體中文快速鍵設定衝突輔助功能",
    },
    Script {
        id: "ja",
        faces: &["HiraginoSans-W3", "HiraKakuProN-W3"],
        files: &["ヒラギノ角ゴシック W3.ttc", "ヒラギノ角ゴ ProN W3.otf"],
        sample: "ひらがなショートカット設定競合",
    },
    Script {
        id: "ko",
        faces: &["AppleSDGothicNeo-Regular", "AppleGothic"],
        files: &["AppleSDGothicNeo.ttc", "Supplemental/AppleGothic.ttf"],
        sample: "한국어단축키설정충돌손쉬운사용",
    },
];

fn system_fonts() -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    let mut primary_metrics = None;
    // The macOS interface font first: it has weights and the ⌘ ⌥ ⇧ ⌃ symbols.
    for (name, path, fam) in [
        ("sf", "/System/Library/Fonts/SFNS.ttf", egui::FontFamily::Proportional),
        (
            "sf-mono",
            "/System/Library/Fonts/SFNSMono.ttf",
            egui::FontFamily::Monospace,
        ),
    ] {
        if let Ok(bytes) = std::fs::read(path)
            && renderable(&bytes, 0, "áñüßçé")
        {
            if name == "sf" {
                primary_metrics = font_metrics_ratio(&bytes, 0);
            }
            let mut data = egui::FontData::from_owned(bytes);
            // Use the small-text optical size: the default of this file is drawn for headlines.
            if let Some(axis) = data.variation_axes().iter().find(|a| a.tag.to_string() == "opsz") {
                data.tweak
                    .coords
                    .push("opsz", axis.range.min.max(17.0).min(axis.range.max));
            }
            fonts.font_data.insert(name.into(), Arc::new(data));
            fonts.families.entry(fam).or_default().insert(0, name.into());
        }
    }
    for script in SCRIPTS {
        if let Some(mut data) = load_script(script) {
            apply_baseline_tweak(&mut data, primary_metrics);
            fonts.font_data.insert(script.id.into(), Arc::new(data));
        }
    }
    for (id, file) in [
        ("symbols", "Apple Symbols.ttf"),
        ("unicode", "Supplemental/Arial Unicode.ttf"),
    ] {
        if let Ok(bytes) = std::fs::read(format!("/System/Library/Fonts/{file}"))
            && renderable(&bytes, 0, "")
        {
            let mut data = egui::FontData::from_owned(bytes);
            if id == "symbols" {
                apply_baseline_tweak(&mut data, primary_metrics);
            }
            fonts.font_data.insert(id.into(), Arc::new(data));
        }
    }
    fonts
}

/// Normalized vertical metrics (as fractions of `units_per_em`) matching `epaint` / `skrifa`.
#[derive(Clone, Copy, Debug)]
struct FontMetricsRatio {
    ascender: f32,
    row_height: f32,
}

fn font_metrics_ratio(bytes: &[u8], index: u32) -> Option<FontMetricsRatio> {
    let face = ttf_parser::Face::parse(bytes, index).ok()?;
    let upm = f32::from(face.units_per_em());
    if upm <= 0.0 {
        return None;
    }
    let asc = f32::from(face.ascender()) / upm;
    let desc = f32::from(face.descender()) / upm;
    let gap = f32::from(face.line_gap()) / upm;
    let row = asc - desc + gap;
    (asc.is_finite() && row.is_finite() && row > 0.0).then_some(FontMetricsRatio {
        ascender: asc,
        row_height: row,
    })
}

/// Compute `FontTweak::y_offset_factor` so a fallback face shares the primary face's baseline.
///
/// In `epaint`, primary glyphs sit at `primary.ascender`, whereas fallback glyphs sit at
/// `fallback.ascender + 0.5 * (primary.row_height - fallback.row_height) + y_offset_factor`.
/// A positive `y_offset_factor` shifts glyphs downwards.
fn baseline_y_offset_factor(primary: FontMetricsRatio, fallback: FontMetricsRatio) -> f32 {
    let shift = (primary.ascender - fallback.ascender) - 0.5 * (primary.row_height - fallback.row_height);
    if shift.is_finite() { shift.clamp(-0.35, 0.35) } else { 0.0 }
}

fn apply_baseline_tweak(data: &mut egui::FontData, primary: Option<FontMetricsRatio>) {
    if let Some(primary) = primary
        && let Some(fallback) = font_metrics_ratio((*data.font).as_ref(), data.index)
    {
        data.tweak.y_offset_factor = baseline_y_offset_factor(primary, fallback);
    }
}

/// The same Han code point can have different outlines by region. Prefer the
/// current locale, retaining every script for the picker and imported menus.
pub fn set_language_fonts(ctx: &egui::Context) {
    use crate::i18n::Lang;
    static FONTS: std::sync::LazyLock<egui::FontDefinitions> = std::sync::LazyLock::new(system_fonts);
    let mut fonts = FONTS.clone();
    let first = match crate::i18n::lang() {
        Lang::ZhHant => "tc",
        Lang::Ja => "ja",
        Lang::Ko => "ko",
        Lang::En | Lang::ZhHans | Lang::Es | Lang::De | Lang::Fr => "sc",
    };
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        let list = fonts.families.entry(family).or_default();
        for id in ["symbols", first, "sc", "tc", "ja", "ko", "unicode"] {
            if fonts.font_data.contains_key(id) && !list.iter().any(|name| name == id) {
                list.push(id.into());
            }
        }
    }
    ctx.set_fonts(fonts);
}

#[cfg(target_os = "macos")]
fn coretext_font_path(postscript_name: &str) -> Option<std::path::PathBuf> {
    use std::ffi::{CStr, CString, c_char, c_void};

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithCString(alloc: *const c_void, c_str: *const c_char, encoding: u32) -> *const c_void;
        fn CFURLGetFileSystemRepresentation(url: *const c_void, resolve_against_base: bool, buf: *mut u8, max_buf_len: isize) -> bool;
        fn CFRelease(cf: *const c_void);
    }
    #[link(name = "CoreText", kind = "framework")]
    unsafe extern "C" {
        static kCTFontURLAttribute: *const c_void;
        fn CTFontDescriptorCreateWithNameAndSize(name: *const c_void, size: f64) -> *const c_void;
        fn CTFontDescriptorCopyAttribute(descriptor: *const c_void, attribute: *const c_void) -> *const c_void;
    }

    let c_name = CString::new(postscript_name).ok()?;
    // SAFETY: Every CF object returned by a Create/Copy function is released before returning.
    unsafe {
        let cf_name = CFStringCreateWithCString(std::ptr::null(), c_name.as_ptr(), K_CF_STRING_ENCODING_UTF8);
        if cf_name.is_null() {
            return None;
        }
        let desc = CTFontDescriptorCreateWithNameAndSize(cf_name, 0.0);
        CFRelease(cf_name);
        if desc.is_null() {
            return None;
        }
        let url = CTFontDescriptorCopyAttribute(desc, kCTFontURLAttribute);
        CFRelease(desc);
        if url.is_null() {
            return None;
        }
        let mut buf = [0u8; 1024];
        let ok = CFURLGetFileSystemRepresentation(url, true, buf.as_mut_ptr(), buf.len() as isize);
        CFRelease(url);
        if !ok {
            return None;
        }
        let path = CStr::from_ptr(buf.as_ptr().cast::<c_char>()).to_str().ok()?;
        Some(std::path::PathBuf::from(path))
    }
}

#[cfg(not(target_os = "macos"))]
fn coretext_font_path(_postscript_name: &str) -> Option<std::path::PathBuf> {
    None
}

/// Some macOS PingFang faces only have private hvgl outlines. A matching
/// name and cmap alone do not mean that epaint can paint the glyphs.
fn renderable(bytes: &[u8], index: u32, sample: &str) -> bool {
    let Ok(face) = ttf_parser::Face::parse(bytes, index) else {
        return false;
    };
    let t = face.tables();
    (t.glyf.is_some() || t.cff.is_some() || t.cff2.is_some())
        && sample.chars().all(|c| face.glyph_index(c).is_some_and(|id| id.0 != 0))
}

fn load_script(script: &Script) -> Option<egui::FontData> {
    let mut seen = std::collections::HashSet::new();
    let paths = script.faces.iter().filter_map(|name| coretext_font_path(name)).chain(
        script
            .files
            .iter()
            .map(|file| std::path::Path::new("/System/Library/Fonts").join(file)),
    );
    for path in paths {
        if !seen.insert(path.clone()) {
            continue;
        }
        let Ok(bytes) = std::fs::read(path) else { continue };
        let count = ttf_parser::fonts_in_collection(&bytes).unwrap_or(1);
        let best = (0..count)
            .filter_map(|index| {
                let face = ttf_parser::Face::parse(&bytes, index).ok()?;
                let rank = face
                    .names()
                    .into_iter()
                    .filter(|n| n.name_id == ttf_parser::name_id::POST_SCRIPT_NAME)
                    .filter_map(|n| {
                        n.to_string()
                            .or_else(|| std::str::from_utf8(n.name).ok().map(str::to_owned))
                    })
                    .filter_map(|name| script.faces.iter().position(|&candidate| candidate == name))
                    .min()?;
                renderable(&bytes, index, script.sample).then_some((rank, index))
            })
            .min();
        if let Some((_, index)) = best {
            let mut data = egui::FontData::from_owned(bytes);
            data.index = index;
            return Some(data);
        }
    }
    None
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) fn check_catalog_glyphs(text: &str) {
    let ctx = egui::Context::default();
    set_language_fonts(&ctx);
    let mut output = ctx.run_ui(Default::default(), |ui| {
        let characters = text
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<std::collections::BTreeSet<_>>();
        ui.fonts_mut(|fonts| {
            for id in [egui::FontId::proportional(13.5), egui::FontId::monospace(13.0)] {
                let missing: String = characters.iter().filter(|&&c| !fonts.has_glyph(&id, c)).collect();
                assert!(missing.is_empty(), "{id:?} missing {missing}");
            }
        });
    });
    output.textures_delta.clear();
}

fn visuals(t: &Theme) -> egui::Visuals {
    let mut v = if t.dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    let r = CornerRadius::same(7);
    v.panel_fill = t.bg;
    v.window_fill = t.surface;
    v.window_stroke = Stroke::new(1.0, t.line_strong);
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(9);
    v.extreme_bg_color = t.field;
    v.faint_bg_color = mix(t.card, t.text, 0.035);
    v.hyperlink_color = t.accent;
    v.warn_fg_color = t.warn;
    v.error_fg_color = t.clash;
    v.selection.bg_fill = mix(t.card, t.accent, if t.dark { 0.26 } else { 0.16 });
    v.selection.stroke = Stroke::new(1.0, if t.dark { mix(t.accent, t.text, 0.45) } else { t.accent });
    let shade = Color32::from_black_alpha(if t.dark { 110 } else { 30 });
    v.popup_shadow = egui::Shadow { offset: [0, 6], blur: 18, spread: 0, color: shade };
    v.window_shadow = egui::Shadow { offset: [0, 10], blur: 28, spread: 0, color: shade };
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = t.surface;
    w.noninteractive.weak_bg_fill = t.surface;
    w.noninteractive.bg_stroke = Stroke::new(1.0, t.line);
    w.noninteractive.fg_stroke = Stroke::new(1.0, t.text);
    w.noninteractive.corner_radius = r;
    w.inactive.bg_fill = t.raised;
    w.inactive.weak_bg_fill = t.raised;
    w.inactive.bg_stroke = Stroke::new(1.0, t.line);
    w.inactive.fg_stroke = Stroke::new(1.0, t.text2);
    w.inactive.corner_radius = r;
    let hover = mix(t.raised, t.text, 0.07);
    w.hovered.bg_fill = hover;
    w.hovered.weak_bg_fill = hover;
    w.hovered.bg_stroke = Stroke::new(1.0, t.line_strong);
    w.hovered.fg_stroke = Stroke::new(1.0, t.text);
    w.hovered.corner_radius = r;
    w.hovered.expansion = 0.0;
    let press = mix(t.raised, t.text, 0.14);
    w.active.bg_fill = press;
    w.active.weak_bg_fill = press;
    w.active.bg_stroke = Stroke::new(1.0, t.line_strong);
    w.active.fg_stroke = Stroke::new(1.0, t.text);
    w.active.corner_radius = r;
    w.active.expansion = 0.0;
    w.open = w.hovered;
    v
}

// ------------------------------------------------------------ text

/// Semibold text, for names and headings.
pub fn semi(text: impl Into<String>) -> RichText {
    RichText::new(text).variation("wght", 620.0)
}

/// Medium-weight text, for labels that need a little emphasis.
pub fn medium(text: impl Into<String>) -> RichText {
    RichText::new(text).variation("wght", 510.0)
}

/// A small heading above a group: capitals with wide spacing.
pub fn overline(text: &str) -> RichText {
    semi(text.to_uppercase()).size(10.5).extra_letter_spacing(0.7).color(th().muted)
}

/// Group digits using the UI language, independently of the keyboard layout.
pub fn num(n: usize) -> String {
    use crate::i18n::Lang;
    let separator = match crate::i18n::lang() {
        Lang::De => '.',
        Lang::Fr | Lang::Es => '\u{202f}',
        Lang::En | Lang::ZhHans | Lang::ZhHant | Lang::Ja | Lang::Ko => ',',
    };
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(separator);
        }
        out.push(c);
    }
    out
}

fn galley(ui: &egui::Ui, text: RichText) -> Arc<egui::Galley> {
    egui::WidgetText::from(text).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body)
}

/// Text on one line, cut with "…" when it is wider than `width`.
pub fn fit(ui: &egui::Ui, text: RichText, width: f32) -> Arc<egui::Galley> {
    egui::WidgetText::from(text).into_galley(ui, Some(egui::TextWrapMode::Truncate), width.max(10.0), egui::TextStyle::Body)
}

// ------------------------------------------------------------ widgets

/// One key cap: a raised key with a centred symbol.
pub fn cap(ui: &mut egui::Ui, text: &str, color: Color32, size: f32) {
    let t = th();
    let g = galley(ui, medium(text).size(size).color(color));
    let h = (size * 1.6).round();
    let w = (g.size().x + size * 0.8).max(h).round();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(w, h + 1.0), egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let face = egui::Rect::from_min_size(rect.min, egui::vec2(w, h));
    let r = (size * 0.36).clamp(4.0, 7.0);
    let p = ui.painter();
    p.rect_filled(face.translate(egui::vec2(0.0, 1.0)), r, t.keycap_edge);
    p.rect(face, r, t.keycap, Stroke::new(1.0, t.keycap_line), StrokeKind::Inside);
    p.galley(face.center() - g.size() / 2.0, g, color);
}

/// A small rounded label, tinted with `color`.
pub fn pill(ui: &mut egui::Ui, text: &str, color: Color32) -> egui::Response {
    let t = th();
    let g = galley(ui, medium(text).size(11.5).color(color));
    let size = egui::vec2(g.size().x + 16.0, 20.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, ui.is_enabled(), text));
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        p.rect(rect, 10.0, t.tint(color, 0.14), Stroke::new(1.0, t.tint(color, 0.38)), StrokeKind::Inside);
        p.galley(rect.center() - g.size() / 2.0, g, color);
    }
    resp
}

pub fn focus_ring(ui: &egui::Ui, response: &egui::Response, radius: u8) {
    if response.has_focus() {
        ui.painter().rect_stroke(response.rect, radius, Stroke::new(2.0, th().accent), StrokeKind::Inside);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CheckboxColors {
    pub fill: Color32,
    pub stroke: Color32,
    pub check: Color32,
    pub text: Color32,
}

/// Colors for Keyclash's WCAG 1.4.11-compliant checkbox in Light and Dark mode.
/// Unchecked borders keep >= 3:1 contrast against both `bg` and `card`;
/// checked fills keep >= 3:1 against `bg`/`card` and >= 4.5:1 under the checkmark.
pub(crate) fn checkbox_colors(t: &Theme, checked: bool, hovered: bool, active: bool) -> CheckboxColors {
    let text = if hovered || active { t.text } else { t.text2 };
    if checked {
        let fill = if active {
            mix(t.accent, t.text, 0.20)
        } else if hovered {
            mix(t.accent, t.text, 0.12)
        } else {
            t.accent
        };
        CheckboxColors { fill, stroke: fill, check: t.on_accent, text }
    } else if active {
        CheckboxColors { fill: mix(t.field, t.accent, 0.14), stroke: t.accent, check: t.on_accent, text }
    } else if hovered {
        CheckboxColors { fill: t.field, stroke: t.accent, check: t.on_accent, text }
    } else {
        CheckboxColors { fill: t.field, stroke: t.key_line, check: t.on_accent, text }
    }
}

/// A checkbox with WCAG 1.4.11-compliant contrast in both Light and Dark themes.
/// Preserves `egui::Checkbox` layout, keyboard activation, and AccessKit `Role::CheckBox` semantics.
pub fn checkbox<'a>(ui: &mut egui::Ui, checked: &mut bool, text: impl egui::IntoAtoms<'a>) -> egui::Response {
    let t = th();
    let spacing = ui.spacing();
    let box_size = spacing.icon_width;
    let check_size = spacing.icon_width_inner;
    let min_h = spacing.interact_size.y.max(box_size);
    let gap = spacing.icon_spacing;
    let corner_radius = CornerRadius::same((0.3 * box_size).round() as u8);

    let mut atoms = text.into_atoms();
    let rect_id = egui::IdSalt::new("checkbox_icon");
    atoms.push_left(egui::Atom::custom(rect_id, egui::vec2(box_size, min_h)));
    let label = atoms.text().map(String::from);

    let layout = egui::WidgetAtom::new(atoms)
        .sense(egui::Sense::click())
        .fallback_gap(gap)
        .fallback_font(egui::TextStyle::Body)
        .fallback_text_color(t.text2)
        .min_size(egui::vec2(min_h, min_h));
    let mut prepared = layout.allocate(ui);

    if prepared.response.clicked() {
        *checked = !*checked;
        prepared.response.mark_changed();
    }
    prepared.response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::CheckBox,
            ui.is_enabled(),
            *checked,
            label.as_deref().unwrap_or(""),
        )
    });

    if ui.is_rect_visible(prepared.response.rect) {
        let hovered = prepared.response.hovered();
        let active = prepared.response.is_pointer_button_down_on();
        let colors = checkbox_colors(t, *checked, hovered, active);
        let response = prepared.paint(ui);
        if let Some(rect) = response.rect(rect_id) {
            let box_rect = egui::Rect::from_center_size(
                egui::pos2(rect.left() + box_size * 0.5, rect.center().y),
                egui::vec2(box_size, box_size),
            );
            let stroke_w = if !*checked && (hovered || active) { 1.5 } else { 1.0 };
            ui.painter().rect(
                box_rect,
                corner_radius,
                colors.fill,
                Stroke::new(stroke_w, colors.stroke),
                StrokeKind::Inside,
            );
            if *checked {
                let small = egui::Rect::from_center_size(box_rect.center(), egui::vec2(check_size, check_size));
                ui.painter().add(egui::Shape::line(
                    vec![
                        egui::pos2(small.left(), small.center().y + 0.5),
                        egui::pos2(small.left() + small.width() * 0.38, small.bottom() - 0.5),
                        egui::pos2(small.right(), small.top() + 0.5),
                    ],
                    Stroke::new(1.8, colors.check),
                ));
            }
            if response.response.has_focus() {
                ui.painter().rect_stroke(
                    box_rect.expand(2.0),
                    CornerRadius::same(corner_radius.nw.saturating_add(1)),
                    Stroke::new(2.0, t.accent),
                    StrokeKind::Outside,
                );
            }
        }
        response.response
    } else {
        prepared.response
    }
}

/// A filter chip with a colored dot. Returns true when clicked.
pub fn chip(ui: &mut egui::Ui, on: bool, text: &str, color: Color32) -> egui::Response {
    let t = th();
    let g = galley(ui, medium(text).size(12.5));
    let size = egui::vec2(g.size().x + 34.0, 26.0);
    let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), on, text));
    if ui.is_rect_visible(rect) {
        let p = ui.painter();
        let (fill, line, fg) = if on {
            (t.tint(color, 0.13), t.tint(color, 0.45), t.text)
        } else if resp.hovered() {
            (t.raised, t.line_strong, t.text2)
        } else {
            (Color32::TRANSPARENT, t.line, t.muted)
        };
        p.rect(rect, 13.0, fill, Stroke::new(1.0, line), StrokeKind::Inside);
        let dot = egui::pos2(rect.left() + 13.0, rect.center().y);
        if on {
            p.circle_filled(dot, 4.0, color);
        } else {
            p.circle_stroke(dot, 3.5, Stroke::new(1.5, mix(t.muted, color, 0.5)));
        }
        p.galley(egui::pos2(rect.left() + 23.0, rect.center().y - g.size().y / 2.0), g, fg);
    }
    focus_ring(ui, &resp, 13);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A tab with a line under the selected one. Returns true when clicked.
pub fn tab(ui: &mut egui::Ui, selected: bool, text: &str) -> bool {
    let t = th();
    let g = galley(ui, if selected { semi(text) } else { medium(text) }.size(13.5));
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(g.size().x + 6.0, 34.0), egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Tab, ui.is_enabled(), text));
    ui.ctx().accesskit_node_builder(resp.id, |node| node.set_selected(selected));
    if ui.is_rect_visible(rect) {
        let fg = if selected {
            t.text
        } else if resp.hovered() {
            t.text2
        } else {
            t.muted
        };
        let p = ui.painter();
        p.galley(egui::pos2(rect.center().x - g.size().x / 2.0, rect.center().y - g.size().y / 2.0 - 1.0), g, fg);
        if selected {
            let bar = egui::Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - 2.5), rect.right_bottom());
            p.rect_filled(bar, CornerRadius { nw: 2, ne: 2, sw: 0, se: 0 }, t.accent);
        }
    }
    focus_ring(ui, &resp, 4);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// A row of joined choices; one is selected. Returns true when the choice changed.
pub fn segmented<T: PartialEq + Copy>(ui: &mut egui::Ui, current: &mut T, options: &[(T, &str, &str)]) -> bool {
    let t = th();
    let mut changed = false;
    egui::Frame::new().fill(t.raised).stroke(Stroke::new(1.0, t.line)).corner_radius(8).inner_margin(egui::Margin::same(2)).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            // A right-to-left row lays its items out in reverse, so add them in reverse to keep the reading order.
            let rtl = ui.layout().main_dir() == egui::Direction::RightToLeft;
            let ordered: Vec<&(T, &str, &str)> = if rtl { options.iter().rev().collect() } else { options.iter().collect() };
            for (value, label, tip) in ordered {
                let on = *current == *value;
                let g = galley(ui, medium(*label).size(12.5));
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(g.size().x + 20.0, 22.0), egui::Sense::click());
                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, ui.is_enabled(), on, *label));
                if ui.is_rect_visible(rect) {
                    let p = ui.painter();
                    if on {
                        let fill = if t.dark { mix(t.raised, t.text, 0.14) } else { t.surface };
                        p.rect(rect, 6.0, fill, Stroke::new(1.0, t.line_strong), StrokeKind::Inside);
                    } else if resp.hovered() {
                        p.rect_filled(rect, 6.0, mix(t.raised, t.text, 0.06));
                    }
                    let fg = if on { t.text } else { t.muted };
                    p.galley(rect.center() - g.size() / 2.0, g, fg);
                }
                let resp = if tip.is_empty() { resp } else { resp.on_hover_text(*tip) };
                focus_ring(ui, &resp, 6);
                if resp.clicked() && !on {
                    *current = *value;
                    changed = true;
                }
            }
        });
    });
    changed
}

/// The frame of a card: a filled, bordered box on the window background.
pub fn card() -> egui::Frame {
    let t = th();
    egui::Frame::new().fill(t.card).stroke(Stroke::new(1.0, t.line)).corner_radius(12).inner_margin(egui::Margin::symmetric(16, 12))
}

/// A tinted box for a notice in color `c`.
pub fn callout(c: Color32) -> egui::Frame {
    let t = th();
    egui::Frame::new()
        .fill(mix(t.surface, c, if t.dark { 0.09 } else { 0.08 }))
        .stroke(Stroke::new(1.0, mix(t.surface, c, 0.4)))
        .corner_radius(10)
        .inner_margin(egui::Margin::symmetric(14, 10))
}

/// A filled dot, centred on the text line.
pub fn dot(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(8.0, 14.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 3.5, color);
}

/// WCAG contrast ratio of two opaque colors.
#[cfg(test)]
pub(crate) fn contrast(a: Color32, b: Color32) -> f32 {
    let lum = |c: Color32| {
        let f = |v: u8| {
            let x = v as f32 / 255.0;
            if x <= 0.03928 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
    };
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_controls_expose_names_roles_and_selection() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            tab(ui, true, "Keyboard map");
            chip(ui, true, "Command modifier", DARK.cmd);
            let mut current = 1;
            segmented(ui, &mut current, &[(1, "Active tools", ""), (2, "All tools", "")]);
        });
        output.textures_delta.clear();
        let update = output.platform_output.accesskit_update.unwrap();
        let node = |label: &str| update.nodes.iter().map(|(_, n)| n).find(|n| n.label() == Some(label)).unwrap();
        assert_eq!(node("Keyboard map").role(), egui::Role::Tab);
        assert_eq!(node("Keyboard map").is_selected(), Some(true));
        assert_eq!(node("Command modifier").role(), egui::Role::CheckBox);
        assert_eq!(node("Command modifier").toggled(), Some(egui::accesskit::Toggled::True));
        assert_eq!(node("Active tools").role(), egui::Role::RadioButton);
    }

    #[test]
    fn keyboard_map_controls_belong_to_the_accessibility_tree() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut map = crate::keyboard::KeyboardMap::default();
        let mut use_view = crate::use_tab::UseView::default();
        let list = [crate::model::Shortcut::new("Test", "Action", crate::model::Trigger::combo(0, "F1"), crate::model::Scope::App, crate::model::Origin::MenuFile)];
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1240.0, 820.0))), ..Default::default() };
        for _ in 0..3 {
            let mut output = ctx.run_ui(input.clone(), |ui| {
                egui::Panel::top("header").show(ui, |ui| { tab(ui, true, "Keyboard map"); });
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.ctx().accesskit_node_builder(ui.unique_id(), |node| {
                        node.set_role(egui::Role::Group);
                        node.set_label("Shortcut content");
                    });
                    map.show(ui, &list, &[], &mut use_view, &Default::default());
                });
            });
            output.textures_delta.clear();
            let update = output.platform_output.accesskit_update.unwrap();
            let nodes: std::collections::HashMap<_, _> = update.nodes.into_iter().collect();
            fn labels<'a>(id: egui::accesskit::NodeId, nodes: &'a std::collections::HashMap<egui::accesskit::NodeId, egui::accesskit::Node>, out: &mut Vec<&'a str>) {
                let Some(n) = nodes.get(&id) else { return };
                if let Some(label) = n.label() { out.push(label); }
                for child in n.children() { labels(*child, nodes, out); }
            }
            let mut reachable = Vec::new();
            labels(update.tree.unwrap().root, &nodes, &mut reachable);
            assert!(reachable.iter().any(|s| s.contains("Command modifier")), "{reachable:?}");
            assert!(reachable.iter().any(|s| s.contains("f1: used inside an app")), "{reachable:?}");
            assert!(reachable.contains(&"Star: Action in Test"), "{reachable:?}");
        }
    }

    #[test]
    fn text_is_readable_in_both_themes() {
        for t in [&DARK, &LIGHT] {
            // `raised` fills buttons and hovered chips, which show text2 labels.
            for bg in [t.bg, t.surface, t.card, t.raised] {
                for (name, fg, min) in [("text", t.text, 7.0), ("text2", t.text2, 7.0), ("muted", t.muted, 4.5)] {
                    let c = contrast(fg, bg);
                    assert!(c >= min, "{name} on {bg:?} (dark={}) has contrast {c:.2}, need {min}", t.dark);
                }
            }
            // Colored text: modifier symbols on key caps, and status words on cards.
            for (name, fg) in [("cmd", t.cmd), ("opt", t.opt), ("shift", t.shift), ("ctrl", t.ctrl), ("fn", t.fnk)] {
                let c = contrast(fg, t.keycap);
                assert!(c >= 4.5, "{name} on a key cap (dark={}) has contrast {c:.2}", t.dark);
            }
            for k in [Kind::Clash, Kind::Blocks, Kind::SameModifier, Kind::InsideApp, Kind::Shared] {
                let c = contrast(t.kind(k), t.tint(t.kind(k), 0.14));
                assert!(c >= 4.5, "{k:?} badge (dark={}) has contrast {c:.2}", t.dark);
            }
            assert!(contrast(t.accent, t.card) >= 4.5, "accent on a card (dark={})", t.dark);
            // The "System-wide" and "All clear" tags are pills in accent and good colors.
            let c = contrast(t.accent, t.tint(t.accent, 0.14));
            assert!(c >= 4.5, "System-wide badge (dark={}) has contrast {c:.2}", t.dark);
            let gc = contrast(t.good, t.tint(t.good, 0.14));
            assert!(gc >= 4.5, "Good badge (dark={}) has contrast {gc:.2}", t.dark);
            // Red means a clash. The Control symbol must not look red, or a ⌃ row reads as a clash.
            let hue_gap = |a: Color32, b: Color32| (a.r() as i32 - b.r() as i32).abs() + (a.g() as i32 - b.g() as i32).abs() + (a.b() as i32 - b.b() as i32).abs();
            assert!(hue_gap(t.ctrl, t.clash) >= 90, "ctrl and clash colors are too close (dark={})", t.dark);
        }
    }

    #[test]
    fn thousands() {
        assert_eq!(num(7), "7");
        assert_eq!(num(1234), "1,234");
        assert_eq!(num(1234567), "1,234,567");
        let _de = crate::i18n::with_test_lang(crate::i18n::Lang::De);
        assert_eq!(num(1234), "1.234");
        let _fr = crate::i18n::with_test_lang(crate::i18n::Lang::Fr);
        assert_eq!(num(1234), "1\u{202f}234");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn native_faces_have_outlines_for_each_script() {
        let fonts = system_fonts();
        for (id, sample) in SCRIPTS
            .iter()
            .map(|s| (s.id, s.sample))
            .chain([("sf", "áéíóúüñ¿¡äößçœèàê"), ("sf-mono", "áéíóúüñ¿¡äößçœèàê")])
        {
            let data = fonts.font_data.get(id).unwrap_or_else(|| panic!("missing {id}"));
            assert!(renderable((*data.font).as_ref(), data.index, sample), "{id}: {sample}");
        }
        if let Ok(bytes) =
            std::fs::read("/System/Library/PrivateFrameworks/FontServices.framework/Resources/Reserved/PingFangUI.ttc")
        {
            assert!(!renderable(&bytes, 0, "設定"));
        }
    }

    #[test]
    fn checkbox_contrast_meets_wcag_in_both_themes() {
        for t in [&DARK, &LIGHT] {
            let unchecked_inactive = checkbox_colors(t, false, false, false);
            for (name, bg) in [("bg", t.bg), ("card", t.card), ("field", t.field)] {
                let c = contrast(unchecked_inactive.stroke, bg);
                assert!(
                    c >= 3.0,
                    "unchecked inactive border on {name} (dark={}) has contrast {c:.2}, need >= 3.0",
                    t.dark
                );
            }
            for (state, hovered, active) in [("hovered", true, false), ("active", false, true)] {
                let unchecked = checkbox_colors(t, false, hovered, active);
                for (name, bg) in [("bg", t.bg), ("card", t.card)] {
                    let c = contrast(unchecked.stroke, bg);
                    assert!(
                        c >= 3.0,
                        "unchecked {state} border on {name} (dark={}) has contrast {c:.2}, need >= 3.0",
                        t.dark
                    );
                }
            }
            for (state, hovered, active) in [("inactive", false, false), ("hovered", true, false), ("active", false, true)] {
                let checked = checkbox_colors(t, true, hovered, active);
                for (name, bg) in [("bg", t.bg), ("card", t.card)] {
                    let box_c = contrast(checked.fill, bg);
                    assert!(
                        box_c >= 3.0,
                        "checked {state} box on {name} (dark={}) has contrast {box_c:.2}, need >= 3.0",
                        t.dark
                    );
                }
                let mark_c = contrast(checked.check, checked.fill);
                assert!(
                    mark_c >= 4.5,
                    "checked {state} checkmark (dark={}) has contrast {mark_c:.2}, need >= 4.5",
                    t.dark
                );
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn fallback_font_baseline_tweaks_are_deterministic_and_bounded() {
        let first = system_fonts();
        let second = system_fonts();
        for id in ["sf", "sf-mono"] {
            let f1 = first.font_data.get(id).unwrap_or_else(|| panic!("missing {id}"));
            assert_eq!(f1.tweak.y_offset_factor, 0.0, "{id} should keep zero y_offset_factor");
        }
        for id in ["sc", "tc", "ja", "ko", "symbols"] {
            let f1 = first.font_data.get(id).unwrap_or_else(|| panic!("missing {id}"));
            let f2 = second.font_data.get(id).unwrap_or_else(|| panic!("missing {id}"));
            let y1 = f1.tweak.y_offset_factor;
            let y2 = f2.tweak.y_offset_factor;
            assert_eq!(y1, y2, "{id} y_offset_factor must be deterministic");
            assert!(
                y1.is_finite() && (0.0..=0.35).contains(&y1) && y1 > 0.0,
                "{id} y_offset_factor out of expected positive bounds (0.0..=0.35): {y1}"
            );
        }
    }
}
