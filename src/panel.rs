//! Peek: press ⌘ twice in any app and a floating box lists that app's keys, grouped by menu
//! in columns (at most 4).
//! Holding modifier keys highlights the shortcuts that use them.
//! A quick double press opens it with keyboard focus: type to filter, arrows to move, Return to run.
//! A double press that is held shows it only while the key is held, without focus.
//! The same grouped view is used for one app in the Apps tab.

use crate::i18n::messages as tr;
use crate::hotkey::FrontApp;
use crate::keys::{mod_symbols, trigger_text, trigger_words};
use crate::model::*;
use crate::theme::{medium, mix, overline, segmented, semi, th};
use crate::ui::keycaps;
use eframe::egui::{self, RichText, Stroke};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc;
use std::time::Instant;

/// The user-facing name of the panel.
pub const NAME: &str = "Peek";

/// The most columns Peek uses.
const COLUMNS: usize = 4;
/// The widest Peek gets: 0.8 of the screen.
pub const WIDTH_SHARE: f32 = 0.8;
/// The tallest Peek gets: 0.6875 of the screen.
pub const HEIGHT_SHARE: f32 = 0.6875;
/// A column gets at least this many lines before Peek adds the next column.
const LINES_PER_COLUMN: usize = 10;
/// How long a pressed shortcut stays lit before Peek closes.
pub const FLASH_MS: u128 = 450;

/// How held modifier keys pick the shortcuts to highlight.
/// In the default highlight mode an item matches when its modifier
/// flags equal the held flags (|item - held| < 0x200 after `item & held != 0`): "fully matched".
/// "Any key" matches any held modifier key.
/// "Includes" matches all held keys, and allows more.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum HighlightMode {
    Exact = 0,
    Includes = 1,
    Any = 2,
}

impl HighlightMode {
    pub fn name(self) -> &'static str {
        match self {
            HighlightMode::Exact => tr::exact_keys(),
            HighlightMode::Includes => tr::includes_keys(),
            HighlightMode::Any => tr::any_key(),
        }
    }

    fn next(self) -> HighlightMode {
        match self {
            HighlightMode::Exact => HighlightMode::Includes,
            HighlightMode::Includes => HighlightMode::Any,
            HighlightMode::Any => HighlightMode::Exact,
        }
    }
}

static MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(HighlightMode::Exact as u8);
static MODE_LOADED: std::sync::Once = std::sync::Once::new();

fn mode() -> HighlightMode {
    // The saved choice, read once. Tests do not read the file.
    #[cfg(not(test))]
    MODE_LOADED.call_once(|| MODE.store(crate::settings::get().highlight_mode.min(2), std::sync::atomic::Ordering::Relaxed));
    match MODE.load(std::sync::atomic::Ordering::Relaxed) {
        1 => HighlightMode::Includes,
        2 => HighlightMode::Any,
        _ => HighlightMode::Exact,
    }
}

/// Change the mode and keep the choice.
fn set_mode(m: HighlightMode) {
    MODE_LOADED.call_once(|| {});
    MODE.store(m as u8, std::sync::atomic::Ordering::Relaxed);
    #[cfg(not(test))]
    crate::settings::update(|s| s.highlight_mode = m as u8);
}

/// Flags closer than this count as the same modifier set.
const HIGHLIGHT_TOLERANCE: i64 = 512;

fn matches_held(t: &Trigger, held: u8) -> bool {
    let m = t.mods();
    if held == 0 || m & held == 0 {
        return false;
    }
    match mode() {
        HighlightMode::Exact => {
            let (item, now) = (crate::keys::mods_to_nsevent(m), crate::keys::mods_to_nsevent(held));
            (item - now).abs() < HIGHLIGHT_TOLERANCE
        }
        HighlightMode::Includes => m & held == held,
        HighlightMode::Any => true,
    }
}

/// The three choices that pick the highlight mode.
pub fn mode_picker(ui: &mut egui::Ui) {
    let t = th();
    let mut m = mode();
    let choices = [
        (HighlightMode::Exact, tr::exact_keys(), tr::exact_hint()),
        (HighlightMode::Includes, tr::includes_keys(), tr::includes_hint()),
        (HighlightMode::Any, tr::any_key(), tr::any_hint()),
    ];
    // In a right-to-left row the label is added last, so it still reads first.
    let rtl = ui.layout().main_dir() == egui::Direction::RightToLeft;
    if !rtl {
        ui.label(RichText::new(tr::highlight()).color(t.muted).size(12.0));
    }
    if segmented(ui, &mut m, &choices) {
        set_mode(m);
    }
    if rtl {
        ui.label(RichText::new(tr::highlight()).color(t.muted).size(12.0));
    }
}

/// "1 match", "3 matches".
fn matches_text(n: usize) -> String {
    if n == 1 { tr::one_match(&n) } else { tr::matches(&n) }
}

/// The modifier keys that are not held yet, for the "Add … to narrow" hint.
fn not_held(held: u8) -> String {
    [(CTRL, "⌃"), (OPT, "⌥"), (SHIFT, "⇧"), (CMD, "⌘")].iter().filter(|(b, _)| held & b == 0).map(|(_, s)| *s).collect::<Vec<_>>().join(" ")
}

/// All of one app's shortcuts (menus, settings, config files), turned on.
pub(crate) fn app_items(all: &[Shortcut], bundle: &str) -> Vec<Shortcut> {
    all.iter()
        .filter(|s| s.enabled && s.scope != Scope::Mode && (s.bundle.as_deref() == Some(bundle) || s.bundle.as_deref() == Some("*")))
        .cloned()
        .collect()
}

/// Every shortcut of one owner (an app id, or the name of a tool without an app), turned on,
/// with the keys of its modes. The By app tab lists these, and counts the same rows.
pub fn owner_items(all: &[Shortcut], owner: &str) -> Vec<Shortcut> {
    all.iter().filter(|s| s.enabled && s.owner() == owner).cloned().collect()
}

/// The mode of a mode key, from its config detail: "… · [mode.service.binding] r" gives "Service mode".
fn mode_name(s: &Shortcut) -> String {
    s.detail
        .split("[mode.")
        .nth(1)
        .and_then(|r| r.split('.').next())
        .filter(|m| !m.is_empty())
        .map(|m| {
            let mut c = m.chars();
            tr::mode_name(format!("{}{}", c.next().map(|f| f.to_uppercase().to_string()).unwrap_or_default(), c.as_str()))
        })
        .unwrap_or_else(|| "In a mode".into())
}

fn other_tool_hotkey_applies(s: &Shortcut, bundle: &str) -> bool {
    s.enabled && (s.scope == Scope::Global || s.app_context.is_some())
        && s.applies_in(bundle) && s.bundle.as_deref() != Some(bundle)
}

/// Hotkeys of other tools that work while this app is in front ("Also active here").
/// Omit idle shortcuts and macOS keys that the app's own menus repeat.
pub fn also_active(all: &[Shortcut], bundle: &str, not_running: &HashSet<String>) -> Vec<Shortcut> {
    let mut out: Vec<Shortcut> = all
        .iter()
        .filter(|s| other_tool_hotkey_applies(s, bundle))
        .filter(|s| !crate::conflicts::idle_tool(s, not_running))
        .filter(|s| !(s.bundle.as_deref() == Some(crate::sources::MACOS) && all.iter().any(|menu|
            menu.enabled && menu.scope == Scope::App && menu.app_context.is_none() && menu.applies_in(bundle)
                && menu.trigger == s.trigger && crate::conflicts::mirrored_by_menus(&s.action, &menu.action))))
        .cloned()
        .collect();
    // Other tools first, macOS last; by tool, then by keys.
    out.sort_by(|a, b| {
        let mac = |s: &Shortcut| s.bundle.as_deref() == Some(crate::sources::MACOS);
        mac(a).cmp(&mac(b)).then_with(|| a.app.to_lowercase().cmp(&b.app.to_lowercase())).then_with(|| a.trigger.cmp(&b.trigger))
    });
    out
}

/// A shortcut from another tool on the same keys in this app.
pub struct Taker {
    /// The tool's name, for the mark next to the action.
    pub app: String,
    /// "Tool: action", for the hover text.
    pub text: String,
    /// The action name when the taker is macOS itself.
    macos_action: Option<String>,
}

impl Taker {
    /// False when macOS and the app's own menu item do the same thing (Minimize, Fill, Center…).
    /// This is the rule the Conflicts list uses.
    pub fn blocks(&self, action: &str) -> bool {
        match &self.macos_action {
            Some(a) => !crate::conflicts::mirrored_by_menus(a, action),
            None => true,
        }
    }
}

/// Other tools' shortcuts that can take the key first in this app.
pub fn taken_by(all: &[Shortcut], bundle: &str, not_running: &HashSet<String>) -> HashMap<Trigger, Vec<Taker>> {
    let mut m = HashMap::new();
    for s in all.iter().filter(|s| other_tool_hotkey_applies(s, bundle)
        && !s.estimated && !s.passthrough && !crate::conflicts::idle_tool(s, not_running)) {
        for chord in s.modifiers.chords(&s.trigger) {
            m.entry(chord).or_insert_with(Vec::new).push(Taker {
                app: s.app.clone(),
                text: format!("{}: {}", s.app, s.display_action()),
                macos_action: (s.bundle.as_deref() == Some(crate::sources::MACOS)).then(|| s.action.to_lowercase()),
            });
        }
    }
    m
}

fn is_menu(s: &Shortcut) -> bool {
    matches!(s.origin, Origin::LiveMenu | Origin::RememberedMenu | Origin::MenuFile)
}

/// The menu path of a menu item: "Edit › Find › Find Next" gives ["Edit", "Find", "Find Next"].
pub fn menu_path(s: &Shortcut) -> Option<Vec<String>> {
    if !is_menu(s) {
        return None;
    }
    let body = s.detail.split(" · ").next().unwrap_or("").trim();
    let parts: Vec<String> = body.split(" › ").map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
    (parts.len() >= 2).then_some(parts)
}

/// Menu name for grouping, and the submenu inside it: "Edit › Find › Find Next" gives ("Edit", Some("Find")).
fn group_of(s: &Shortcut) -> (String, Option<String>) {
    if is_menu(s) {
        let body = s.detail.split(" · ").next().unwrap_or("").trim();
        let parts: Vec<&str> = body.split(" › ").map(str::trim).collect();
        let first = parts.first().copied().unwrap_or("");
        let group = if first.is_empty() || first == s.action || parts.len() < 2 { "Menu".to_string() } else { first.to_string() };
        let sub = (parts.len() >= 3).then(|| parts[1..parts.len() - 1].join(" › "));
        return (group, sub);
    }
    if s.scope == Scope::Global {
        return ("System-wide".into(), None);
    }
    if s.scope == Scope::Mode {
        return (mode_name(s), None);
    }
    (s.origin.label().to_string(), None)
}

const STARRED: &str = "★ Starred";
const ALSO_ACTIVE: &str = "Also active here";
const HIDDEN: &str = "Hidden";

/// One cached row entry referencing `items` (`other_tool == false`) or `extra` (`other_tool == true`).
pub(crate) struct OwnedEntry {
    pub idx: usize,
    pub group: String,
    pub sub: Option<String>,
    /// A system-wide hotkey of another tool ("Also active here").
    pub other_tool: bool,
    /// Snapshot of `favorites::is_starred` at cache build time (invalidated via `favorites::generation()`).
    pub starred: bool,
}

impl OwnedEntry {
    pub(crate) fn shortcut<'a>(&self, items: &'a [Shortcut], extra: &'a [Shortcut]) -> &'a Shortcut {
        if self.other_tool { &extra[self.idx] } else { &items[self.idx] }
    }
}

/// One line of a column.
#[derive(Debug, PartialEq)]
pub(crate) enum Line {
    Head(String),
    /// A group that goes on from the column before. Empty when the list has one group:
    /// then only a space keeps the rows level with the first column.
    Cont(String),
    Sub(String),
    /// An index into the entries.
    Item(usize),
}

/// The rows to show, in groups: starred first, then system-wide, the menus, other tools, hidden rows.
/// `query` keeps the rows whose action, menu or keys contain each of its words.
pub(crate) fn owned_entries(items: &[Shortcut], extra: &[Shortcut], query: &str, show_hidden: bool) -> Vec<OwnedEntry> {
    owned_entries_with(items, extra, query, show_hidden, crate::favorites::is_starred, crate::favorites::is_hidden)
}

fn owned_entries_with(
    items: &[Shortcut],
    extra: &[Shortcut],
    query: &str,
    show_hidden: bool,
    is_starred: impl Fn(&Shortcut) -> bool,
    is_hidden: impl Fn(&Shortcut) -> bool,
) -> Vec<OwnedEntry> {
    let words: Vec<String> = query.to_lowercase().split_whitespace().map(String::from).collect();
    let keep = |s: &Shortcut, orig_group: &str, final_group: &str| {
        if words.is_empty() {
            return true;
        }
        let hay = format!(
            "{} {} {} {} {} {} {} {} {} {}",
            s.action,
            s.display_action(),
            crate::keys::spoken_trigger(&s.trigger),
            orig_group,
            group_display(orig_group),
            final_group,
            group_display(final_group),
            s.detail,
            trigger_words(&s.trigger),
            trigger_text(&s.trigger)
        )
        .to_lowercase();
        let hay = if s.app.is_empty() { hay } else { format!("{hay} {}", s.app.to_lowercase()) };
        words.iter().all(|w| hay.contains(w.as_str()))
    };
    let mut out: Vec<OwnedEntry> = Vec::new();
    for (idx, s) in items.iter().enumerate() {
        let hidden = is_hidden(s);
        if hidden && !show_hidden {
            continue;
        }
        let starred = is_starred(s);
        let (orig_group, orig_sub) = group_of(s);
        // Starred first: shown at the start of the list.
        let (group, sub) = if hidden {
            (HIDDEN.to_string(), None)
        } else if starred {
            (STARRED.to_string(), None)
        } else {
            (orig_group.clone(), orig_sub)
        };
        if !keep(s, &orig_group, &group) {
            continue;
        }
        out.push(OwnedEntry { idx, group, sub, other_tool: false, starred });
    }
    for (idx, s) in extra.iter().enumerate() {
        if keep(s, ALSO_ACTIVE, ALSO_ACTIVE) && !is_hidden(s) {
            out.push(OwnedEntry { idx, group: ALSO_ACTIVE.to_string(), sub: None, other_tool: true, starred: is_starred(s) });
        }
    }
    // Groups keep their first-seen order inside each rank; rows keep theirs inside each group.
    let rank = |g: &str| match g {
        STARRED => 0,
        "System-wide" => 1,
        ALSO_ACTIVE => 3,
        HIDDEN => 4,
        _ => 2,
    };
    let mut first_seen: HashMap<String, usize> = HashMap::new();
    for (i, e) in out.iter().enumerate() {
        first_seen.entry(e.group.clone()).or_insert(i);
    }
    let mut order: Vec<usize> = (0..out.len()).collect();
    order.sort_by_key(|&i| (rank(&out[i].group), first_seen[&out[i].group], i));
    let mut slots: Vec<Option<OwnedEntry>> = out.into_iter().map(Some).collect();
    order.into_iter().filter_map(|i| slots[i].take()).collect()
}

/// How many columns `n` entries in `groups` groups need, from 1 to `max`.
fn columns_for(n: usize, groups: usize, max: usize) -> usize {
    (n + groups * 2).div_ceil(LINES_PER_COLUMN).clamp(1, max.max(1))
}

/// Flow the groups down the columns like text, so every column gets the same share.
/// A long group continues at the top of the next column.
pub(crate) fn owned_layout(entries: &[OwnedEntry], columns: usize) -> Vec<Vec<Line>> {
    let columns = columns.max(1);
    let groups = entries.iter().map(|e| &e.group).collect::<HashSet<_>>().len();
    let one_group = groups == 1;
    let subs = entries.windows(2).filter(|w| w[1].sub.is_some() && w[1].sub != w[0].sub).count();
    let total: usize = entries.len() + groups * 2 + subs;
    let share = total.div_ceil(columns).max(1);
    let mut cols: Vec<Vec<Line>> = (0..columns).map(|_| Vec::new()).collect();
    let (mut c, mut used) = (0, 0);
    let mut i = 0;
    while i < entries.len() {
        let g = &entries[i].group;
        let end = (i..entries.len()).find(|&j| &entries[j].group != g).unwrap_or(entries.len());
        // Do not start a group at the very end of a column.
        if used > 0 && used + 3 > share && c + 1 < columns {
            c += 1;
            used = 0;
        }
        cols[c].push(Line::Head(g.clone()));
        used += 1;
        let mut sub: Option<&String> = None;
        for (k, j) in (i..end).enumerate() {
            let left = end - j;
            // Break only when two or more items move, so no item stands alone.
            if used >= share && c + 1 < columns && k >= 2 && left >= 2 {
                c += 1;
                used = 1;
                cols[c].push(Line::Cont(if one_group { String::new() } else { g.clone() }));
                sub = None;
            }
            if entries[j].sub.as_ref() != sub {
                sub = entries[j].sub.as_ref();
                if let Some(s) = sub {
                    cols[c].push(Line::Sub(s.clone()));
                    used += 1;
                }
            }
            cols[c].push(Line::Item(j));
            used += 1;
        }
        used += 1;
        i = end;
    }
    cols.retain(|c| !c.is_empty());
    if cols.is_empty() {
        cols.push(Vec::new());
    }
    cols
}

/// Row height for a text size.
fn row_height(font: f32) -> f32 {
    (font + 9.0).round()
}

/// The height of the tallest column, in points.
fn columns_height(cols: &[Vec<Line>], font: f32) -> f32 {
    cols.iter()
        .map(|col| {
            col.iter()
                .enumerate()
                .map(|(i, l)| match l {
                    Line::Head(_) | Line::Cont(_) => (if i > 0 { 12.0 } else { 0.0 }) + 17.0,
                    Line::Sub(_) => 19.0,
                    Line::Item(_) => row_height(font) + 1.0,
                })
                .sum::<f32>()
        })
        .fold(0.0, f32::max)
}

/// What happened in the rows this frame.
enum RowEvent {
    /// Run this entry (a click or Return).
    Run(usize),
    Select(usize),
}

/// Everything the rows need to draw.
struct RowsView<'a> {
    pub items: &'a [Shortcut],
    pub extra: &'a [Shortcut],
    pub entries: &'a [OwnedEntry],
    pub cols: &'a [Vec<Line>],
    pub taken: &'a HashMap<Trigger, Vec<Taker>>,
    pub held: u8,
    pub uses: &'a HashMap<Trigger, u32>,
    pub selected: Option<usize>,
    /// Scroll the selected row into view (it changed this frame).
    pub reveal: bool,
    pub flash: Option<&'a Trigger>,
    pub font: f32,
    /// macOS "Increase contrast" is on: dimmed rows stay darker.
    pub strong: bool,
    /// Rows can be run with a click (Peek). In the Apps tab a click selects.
    pub runnable: bool,
    /// True when `favorites::generation()` changed mid-frame (e.g. Option–Return), so `row()`
    /// reads live `favorites::is_starred` instead of the cached snapshot.
    pub fav_stale: bool,
}

fn group_display(g: &str) -> &str {
    match g {
        STARRED => tr::starred(),
        ALSO_ACTIVE => tr::also_active_here(),
        HIDDEN => tr::hidden(),
        "System-wide" => tr::system_wide(),
        "Menu" => tr::menu(),
        "In a mode" => tr::in_a_mode(),
        _ => g,
    }
}

/// Shortcuts grouped by menu, in columns, with held-key highlighting.
fn draw_rows(ui: &mut egui::Ui, v: &RowsView) -> Option<RowEvent> {
    let t = th();
    let mut event = None;
    let row_h = row_height(v.font);
    let cap_size = (v.font - 2.0).max(9.0);
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 18.0;
        ui.columns(v.cols.len().max(1), |cs| {
            for (ci, col) in v.cols.iter().enumerate() {
                let ui = &mut cs[ci];
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 1.0);
                for (li, line) in col.iter().enumerate() {
                    let i = match line {
                        Line::Head(g) => {
                            if li > 0 {
                                ui.add_space(12.0);
                            }
                            ui.horizontal(|ui| {
                                ui.add_space(5.0);
                                ui.label(overline(group_display(g)));
                            });
                            ui.add_space(1.0);
                            continue;
                        }
                        Line::Cont(g) => {
                            // "(continued)" is small and muted, so the heading does not read as a new group.
                            ui.horizontal(|ui| {
                                ui.set_min_height(16.0);
                                if !g.is_empty() {
                                    ui.add_space(5.0);
                                    ui.label(overline(group_display(g)));
                                    ui.label(RichText::new(tr::continued()).size(11.0).color(t.muted));
                                }
                            });
                            ui.add_space(1.0);
                            continue;
                        }
                        Line::Sub(s) => {
                            ui.horizontal(|ui| {
                                ui.add_space(5.0);
                                ui.label(RichText::new(format!("{s} ›")).size(11.5).color(t.muted));
                            });
                            continue;
                        }
                        Line::Item(i) => *i,
                    };
                    if let Some(e) = row(ui, v, i, row_h, cap_size) {
                        event = Some(e);
                    }
                }
            }
        });
    });
    event
}

/// One shortcut row: star, action, blocker mark, press count, keys.
fn row(ui: &mut egui::Ui, v: &RowsView, i: usize, row_h: f32, cap_size: f32) -> Option<RowEvent> {
    let t = th();
    let e = &v.entries[i];
    let s = e.shortcut(v.items, v.extra);
    let hit = matches_held(&s.trigger, v.held);
    let flashing = v.flash.is_some_and(|f| *f == s.trigger);
    let selected = v.selected == Some(i);
    let taker = if e.other_tool { None } else { v.taken.get(&s.trigger).and_then(|tools| tools.iter().find(|k| k.blocks(&s.action))) };
    let uses = if e.other_tool { 0 } else { v.uses.get(&s.trigger).copied().unwrap_or(0) };
    let dim = v.held != 0 && !hit && !flashing;
    let color = if dim {
        if v.strong { t.text2 } else { t.muted }
    } else if taker.is_some() {
        t.clash
    } else {
        t.text
    };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), row_h), egui::Sense::click());
    let starred = if v.fav_stale { crate::favorites::is_starred(s) } else { e.starred };
    resp.widget_info(|| {
        let action = if e.other_tool { format!("{} — {}", s.app, s.display_action()) } else { s.display_action().into_owned() };
        let mut w = format!("{action}, {}", crate::keys::spoken_trigger(&s.trigger));
        if let Some(k) = taker {
            w.push_str(&tr::row_blocked(&k.app));
        }
        if uses > 0 {
            w.push_str(&tr::row_uses(&uses));
        }
        if s.estimated && !e.other_tool {
            w.push_str(tr::row_guess());
        }
        if starred {
            w.push_str(tr::row_starred());
        }
        egui::WidgetInfo::selected(egui::Role::Button, true, selected, w)
    });
    if v.reveal && selected {
        ui.scroll_to_rect(rect, None);
    }
    if !ui.is_rect_visible(rect) {
        return None;
    }
    // The frame is always the same size, so a row does not move when it lights up.
    let (fill, line) = if flashing {
        (t.tint(t.accent, 0.38), t.accent)
    } else if hit {
        (t.tint(t.accent, 0.16), t.tint(t.accent, 0.55))
    } else if selected {
        (mix(t.bg, t.text, 0.07), t.line_strong)
    } else if resp.hovered() {
        (mix(t.bg, t.text, 0.04), egui::Color32::TRANSPARENT)
    } else {
        (egui::Color32::TRANSPARENT, egui::Color32::TRANSPARENT)
    };
    ui.painter().rect(rect, 6.0, fill, Stroke::new(if selected { 1.5 } else { 1.0 }, line), egui::StrokeKind::Inside);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(egui::vec2(5.0, 0.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
    let ui = &mut child;
    ui.spacing_mut().item_spacing.x = 5.0;
    // The star shows on starred rows, and on the row under the pointer or the selected row.
    if starred || resp.hovered() || selected || ui.rect_contains_pointer(rect) {
        star_button(ui, s);
    } else {
        ui.add_space(17.0);
    }
    // Room for the key caps (estimated from the key count) and the press count.
    let (caps, key) = crate::keys::trigger_caps(&s.trigger);
    let keys_w = (caps.len() + 1) as f32 * (cap_size * 1.6 + 3.0) + key.chars().count().saturating_sub(1) as f32 * cap_size * 0.6 + 8.0;
    let uses_w = if uses > 0 { 34.0 } else { 0.0 };
    let w = ui.available_width();
    let name_w = (w - keys_w - uses_w).max(w * 0.4);
    let action: std::borrow::Cow<'_, str> = if e.other_tool {
        std::borrow::Cow::Owned(format!("{} — {}", s.app, s.display_action()))
    } else {
        s.display_action()
    };
    ui.allocate_ui_with_layout(egui::vec2(name_w, row_h), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_width(name_w);
        ui.spacing_mut().item_spacing.x = 6.0;
        // The blocker's name sits next to the action, so the reason does not need a hover.
        let mark = taker.map(|k| format!("⚠ {}", k.app));
        let mark_w = mark.as_ref().map(|m| (m.chars().count() as f32 * (v.font - 2.0) * 0.58 + 6.0).min(name_w * 0.45)).unwrap_or(0.0);
        // The same "guess" tag as the lists in the main window.
        let guess = s.estimated && !e.other_tool;
        let guess_w = if guess { crate::ui::GUESS_W } else { 0.0 };
        ui.allocate_ui_with_layout(egui::vec2(name_w - mark_w - guess_w, row_h), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.add(egui::Label::new(RichText::new(action.as_ref()).color(color).size(v.font)).truncate().selectable(false));
        });
        if guess {
            crate::ui::guess_tag(ui);
        }
        if let Some(m) = mark {
            let c = if dim { color } else { t.clash };
            ui.add(egui::Label::new(RichText::new(m).color(c).size(v.font - 2.0)).truncate().selectable(false));
        }
    });
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        // Dim the keys of rows that do not match the held keys.
        if dim {
            ui.set_opacity(if v.strong { 0.75 } else { 0.55 });
        }
        keycaps(ui, &s.trigger, cap_size);
        if uses > 0 {
            ui.label(RichText::new(format!("{}×", crate::theme::num(uses as usize))).size(v.font - 2.5).color(t.muted));
        }
    });
    let resp = resp.on_hover_ui(|ui| {
        let mut tip = format!("{} · {}", trigger_text(&s.trigger), if s.detail.is_empty() { std::borrow::Cow::Borrowed(s.origin.label()) } else { s.display_detail() });
        if s.retained_menu {
            tip.push_str(tr::unverified_tip());
        }
        if let Some(k) = taker {
            tip.push_str(&tr::blocked_tip(&k.text));
        }
        if uses > 0 {
            tip.push_str(&tr::pressed_tip(&uses));
        }
        if v.runnable {
            tip.push_str(tr::run_tip());
        }
        ui.label(tip);
    });
    let mut out = None;
    if resp.clicked() {
        out = Some(if v.runnable { RowEvent::Run(i) } else { RowEvent::Select(i) });
    }
    resp.context_menu(|ui| {
        if v.runnable && ui.button(tr::run()).clicked() {
            out = Some(RowEvent::Run(i));
            ui.close();
        }
        if ui.button(if starred { tr::unstar() } else { tr::star() }).clicked() {
            crate::favorites::toggle(s);
            ui.close();
        }
        let hidden = crate::favorites::is_hidden(s);
        if ui.button(if hidden { tr::show_again() } else { tr::hide() }).clicked() {
            crate::favorites::toggle_hidden(s);
            ui.close();
        }
    });
    out
}

/// The narrowest column of the By app tab, for a text size.
fn min_column_width(font: f32) -> f32 {
    360.0 + (font - 13.0) * 18.0
}

/// The fewest columns (and their layout), up to what the width allows, that show the rows without scrolling.
/// Few rows get wide columns, so their actions are not cut.
pub(crate) fn fit_columns_and_layout(list: &[OwnedEntry], width: f32, height: f32, font: f32) -> (usize, Vec<Vec<Line>>) {
    let max = (((width + 18.0) / (min_column_width(font) + 18.0)).floor() as usize).clamp(1, COLUMNS);
    let mut last = Vec::new();
    for n in 1..=max {
        let cols = owned_layout(list, n);
        if columns_height(&cols, font) <= height || n == max {
            return (n, cols);
        }
        last = cols;
    }
    (max, last)
}

/// Draw a precomputed grouped view of one app for the By app tab.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_cached_groups(
    ui: &mut egui::Ui,
    items: &[Shortcut],
    entries: &[OwnedEntry],
    cols: &[Vec<Line>],
    taken: &HashMap<Trigger, Vec<Taker>>,
    held: u8,
    query: &str,
    uses: &HashMap<Trigger, u32>,
    font: f32,
) {
    let t = th();
    if entries.is_empty() {
        ui.add_space(40.0);
        ui.vertical_centered(|ui| {
            let empty_msg = tr::no_shortcut_matches(&query);
            ui.label(medium(empty_msg).size(16.0).color(t.text2));
            ui.label(RichText::new(tr::clear_search()).color(t.muted));
        });
        return;
    }
    let v = RowsView { items, extra: &[], entries, cols, taken, held, uses, selected: None, reveal: false, flash: None, font, strong: high_contrast(), runnable: false, fav_stale: false };
    draw_rows(ui, &v);
}

/// ☆ / ★ toggle for one shortcut.
pub fn star_button(ui: &mut egui::Ui, s: &Shortcut) {
    let t = th();
    let on = crate::favorites::is_starred(s);
    let (txt, col) = if on { ("★", t.star) } else { ("☆", mix(t.card, t.muted, 0.75)) };
    let r = ui.add(egui::Button::new(RichText::new(txt).color(col).size(14.0)).frame(false).small());
    r.widget_info(|| {
        let label = tr::star_action(if on { tr::unstar() } else { tr::star() }, s.display_action(), &s.app);
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), on, label)
    });
    if r.clicked() {
        crate::favorites::toggle(s);
    }
    r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(if on {
        tr::unstar_tip()
    } else {
        tr::star_tip()
    });
}

// ------------------------------------------------------------ macOS display settings

static HIGH_CONTRAST: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// macOS Accessibility › Display › Increase contrast, as last read.
fn high_contrast() -> bool {
    HIGH_CONTRAST.load(std::sync::atomic::Ordering::Relaxed)
}

/// Read macOS Accessibility › Display › Increase contrast directly from `NSWorkspace`.
#[cfg(target_os = "macos")]
fn read_high_contrast() -> bool {
    objc2::rc::autoreleasepool(|_| {
        objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldIncreaseContrast()
    })
}

#[cfg(not(target_os = "macos"))]
fn read_high_contrast() -> bool {
    false
}

/// Read "Increase contrast" synchronously so the first frame of Peek is never stale.
fn refresh_high_contrast() {
    HIGH_CONTRAST.store(read_high_contrast(), std::sync::atomic::Ordering::Relaxed);
}

// ------------------------------------------------------------ free keys

/// Letters and digits that no shortcut of this app, and no system-wide hotkey, uses with `held`.
/// Empty when the held keys alone (or with Shift only) would type text.
pub fn free_with(held: u8, used: &HashSet<Trigger>) -> Vec<String> {
    if held & (CMD | CTRL | OPT) == 0 {
        return Vec::new();
    }
    "ABCDEFGHIJKLMNOPQRSTUVWXYZ1234567890"
        .chars()
        .map(|c| c.to_string())
        .filter(|k| crate::fix::available_for_suggestion(&Trigger::combo(held, k.as_str()), used))
        .collect()
}

// ------------------------------------------------------------ the panel

/// Where the person left Peek last time, from the settings.
fn saved_place() -> Option<egui::Rect> {
    let s = crate::settings::get();
    let (p, z) = (s.panel_pos?, s.panel_size?);
    Some(egui::Rect::from_min_size(egui::pos2(p[0], p[1]), egui::vec2(z[0].max(480.0), z[1].max(220.0))))
}

/// Handle `⌘+`, `⌘-`, and `⌘0` to adjust the shared list / Peek text size.
pub(crate) fn handle_panel_font_keys(i: &mut egui::InputState) {
    use egui::{Key, Modifiers};
    let font = crate::settings::get().panel_font;
    let (lo, hi) = crate::settings::PANEL_FONT_RANGE;
    if i.consume_key(Modifiers::COMMAND, Key::Equals)
        || i.consume_key(Modifiers::COMMAND, Key::Plus)
        || i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::Equals)
    {
        crate::settings::update(|s| s.panel_font = (font + 1.0).min(hi));
    }
    if i.consume_key(Modifiers::COMMAND, Key::Minus) {
        crate::settings::update(|s| s.panel_font = (font - 1.0).max(lo));
    }
    if i.consume_key(Modifiers::COMMAND, Key::Num0) {
        crate::settings::update(|s| s.panel_font = crate::settings::DEFAULT_PANEL_FONT);
    }
}

/// The shortcut that a key press inside Peek makes, or None. A modifier key by itself is not one:
/// egui reports Shift, Control, Option and Command as key presses too, and holding ⌘ then adding ⇧
/// to highlight must not count as a shortcut.
fn shortcut_from_egui(key: egui::Key, modifiers: egui::Modifiers, filter_focused: bool) -> Option<Trigger> {
    use egui::Key;
    if matches!(key, Key::ShiftLeft | Key::ShiftRight | Key::ControlLeft | Key::ControlRight | Key::AltLeft | Key::AltRight | Key::SuperLeft | Key::SuperRight) {
        return None;
    }
    let m = crate::keyboard::input_modifiers(modifiers);
    if m & (CMD | CTRL) == 0 {
        return None;
    }
    let name = match key {
        Key::ArrowLeft => "Left".to_string(),
        Key::ArrowRight => "Right".to_string(),
        Key::ArrowUp => "Up".to_string(),
        Key::ArrowDown => "Down".to_string(),
        Key::Enter => "Return".to_string(),
        Key::Backspace => "Delete".to_string(),
        Key::Delete => "Forward Delete".to_string(),
        k => k.symbol_or_name().to_uppercase(),
    };
    let trigger = Trigger::combo(m, name);
    if filter_focused && crate::usage::text_editing_key(&trigger).is_some() {
        return None;
    }
    Some(trigger)
}

fn consume_vertical_arrow(input: &mut egui::InputState, key: egui::Key, filter_focused: bool) -> bool {
    if filter_focused {
        consume_unmodified_key(input, key)
    } else {
        input.consume_key(egui::Modifiers::NONE, key)
    }
}

fn consume_unmodified_key(input: &mut egui::InputState, key: egui::Key) -> bool {
    // consume_key ignores extra Shift or Option; the filter needs those selection events.
    let before = input.events.len();
    input.events.retain(|event| !matches!(event,
        egui::Event::Key { key: pressed, modifiers, pressed: true, .. } if *pressed == key && modifiers.is_none()));
    input.events.len() != before
}

/// What the window must do after a frame of the panel.
pub enum Outcome {
    Keep,
    Close,
    /// Close, then run this shortcut in the app.
    Run(Shortcut),
    /// Close, then send these keys to the app (a shortcut pressed inside Peek that it does not list).
    Pass(Trigger),
}

enum PanelSource {
    Origin(Origin),
    Partial,
    Empty,
}

impl PanelSource {
    fn label(&self) -> &'static str {
        match self {
            Self::Origin(origin) => origin.label(),
            Self::Partial => tr::partial_live_menu(),
            Self::Empty => tr::nothing_read(),
        }
    }
}

#[derive(PartialEq, Eq)]
struct PanelCacheKey {
    items_rev: u64,
    bundle: String,
    query: String,
    show_extra: bool,
    show_hidden: bool,
    fav_gen: u64,
    lang: crate::i18n::Lang,
    layout_gen: u64,
}

struct PanelDrawCache {
    key: PanelCacheKey,
    entries: Vec<OwnedEntry>,
    cols: Vec<Vec<Line>>,
    hidden_count: usize,
    filtered_own_count: usize,
    extra_tools_label: String,
}

pub struct Panel {
    pub app: FrontApp,
    /// The app that had focus before Peek opened, independent of the shortcuts shown.
    pub focus_origin: Option<FrontApp>,
    pub items: Vec<Shortcut>,
    /// System-wide hotkeys of other open tools.
    pub extra: Vec<Shortcut>,
    source: PanelSource,
    pub taken_by: HashMap<Trigger, Vec<Taker>>,
    pub live_rx: Option<mpsc::Receiver<(Vec<Shortcut>, bool, Option<crate::ax::MenuTitles>)>>,
    pub first_frame: bool,
    /// Opened by holding ⌘: closes when all modifier keys are released.
    pub held: bool,
    /// Opened by a quick double press or a button: takes keyboard focus for typing.
    pub wants_focus: bool,
    /// Stays open, and follows the app in front, until it is unpinned or closed.
    pub pinned: bool,
    /// The last shortcut pressed while Peek showed, and when.
    pub flash: Option<(Trigger, Instant)>,
    query: String,
    selected: Option<usize>,
    /// The selected shortcut (`favorites::key`). Starring or hiding moves its row, so the
    /// position in `selected` is found again from this key each frame.
    selected_key: Option<String>,
    reveal: bool,
    show_extra: bool,
    show_hidden: bool,
    /// Presses in the last 30 days, by keys, in this app.
    uses: HashMap<Trigger, u32>,
    /// Keys in use in this app or system-wide, for the free keys line.
    used: HashSet<Trigger>,
    /// Width and height for the window, from the content.
    pub size_hint: egui::Vec2,
    /// Columns for the full list.
    columns: usize,
    /// Where the person put Peek before (top-left corner and size), read when it opens.
    /// It stays the same while Peek is open, so the window is not moved back during a drag.
    pub placed: Option<egui::Rect>,
    /// The person moved or resized Peek while it was open.
    moved: bool,
    /// The window's place on screen in the last frame: top-left corner and inner size.
    last_rect: Option<egui::Rect>,
    /// For screenshots: the modifier keys to treat as held.
    pub fake_held: u8,
    /// Bumped whenever `items` changes (e.g., live menu read arrival).
    items_rev: u64,
    /// Memoized entries, column layout, and footer counts for `draw_with`.
    draw_cache: Option<PanelDrawCache>,
}

impl Panel {
    pub fn open(app: FrontApp, all: &[Shortcut], ax_trusted: bool, not_running: &HashSet<String>) -> Panel {
        let items = app_items(all, &app.bundle);
        let extra = also_active(all, &app.bundle, not_running);
        let source = items.iter().find(|s| s.bundle.as_deref() == Some(&app.bundle)).or_else(|| items.first())
            .map(|s| PanelSource::Origin(s.origin)).unwrap_or(PanelSource::Empty);
        let taken_by = taken_by(all, &app.bundle, not_running);
        if let Some(p) = &app.path {
            crate::icons::register(&app.bundle, p);
        }
        refresh_high_contrast();
        let used = all
            .iter()
            .filter(|s| s.enabled && s.applies_in(&app.bundle))
            .flat_map(|s| s.modifiers.chords(&s.trigger))
            .collect();
        // Presses in the last 30 days (empty when the use counter was never on).
        let mut uses: HashMap<Trigger, u32> = HashMap::new();
        for (t, _, n) in crate::usage::snapshot(crate::usage::Range::Month).1.into_iter().filter(|r| r.1 == app.bundle) {
            *uses.entry(t).or_default() += n;
        }
        // Read the exact menus right now when Accessibility is allowed.
        let live_rx = (ax_trusted && app.pid > 0).then(|| {
            let (tx, rx) = mpsc::channel();
            let a = app.clone();
            std::thread::spawn(move || {
                let limit = crate::sources::BROWSERS.contains(&a.bundle.as_str()).then_some(crate::sources::BROWSER_MENU_LIMIT);
                let read = crate::ax::read_app_menus(a.pid, crate::sources::MAX_LIVE_ITEMS, limit);
                if let Some(read) = read {
                    let name = if a.name.is_empty() { &a.bundle } else { &a.name };
                    let rows = crate::sources::live_items_to_shortcuts(name, &a.bundle, read.items);
                    let _ = tx.send((rows, read.complete, read.titles));
                } else {
                    crate::hotkey::log(&format!("peek live menu read returned none for {} (pid {})", a.bundle, a.pid));
                }
            });
            rx
        });
        let mut p = Panel {
            app,
            focus_origin: None,
            items,
            extra,
            source,
            taken_by,
            live_rx,
            first_frame: true,
            held: false,
            wants_focus: false,
            pinned: false,
            flash: None,
            query: String::new(),
            selected: None,
            selected_key: None,
            reveal: false,
            show_extra: false,
            show_hidden: false,
            uses,
            used,
            size_hint: egui::vec2(900.0, 420.0),
            columns: COLUMNS,
            placed: saved_place(),
            moved: false,
            last_rect: None,
            fake_held: 0,
            items_rev: 0,
            draw_cache: None,
        };
        (p.size_hint, p.columns) = p.wanted_size();
        p
    }

    /// The live menu read finished: use it.
    pub fn poll_live(&mut self) {
        if let Some(rx) = &self.live_rx {
            match rx.try_recv() {
                Ok((live, complete, titles)) => {
                    self.live_rx = None;
                    if let Some(titles) = titles {
                        self.items.retain(|s| crate::scan::observed_override(s, &titles));
                        self.items_rev += 1;
                    }
                    if live.is_empty() {
                        if !complete {
                            crate::hotkey::log(&format!("peek live menu read incomplete with 0 shortcuts for {}", self.app.bundle));
                            self.source = PanelSource::Partial;
                        }
                        return;
                    }
                    let (bundle, path, copy) = (self.app.bundle.clone(), self.app.path.clone(), live.clone());
                    std::thread::spawn(move || match path {
                        Some(path) => {
                            if let Some(app) = crate::sources::installed_app_at(&bundle, &path) {
                                crate::sources::remember_menus_for_app(&app, copy, complete);
                            }
                        }
                        None => crate::sources::remember_menus(&bundle, copy, complete),
                    });
                    let observed = crate::scan::MenuObservations::new(live.iter());
                    crate::scan::reconcile_menus(&mut self.items, &observed, complete, crate::scan::is_app_menu);
                    self.used.extend(live.iter().map(|s| s.trigger.clone()));
                    self.items.extend(live);
                    self.items_rev += 1;
                    self.source = if complete { PanelSource::Origin(Origin::LiveMenu) } else { PanelSource::Partial };
                    (self.size_hint, self.columns) = self.wanted_size();
                    self.selected = None;
                    self.selected_key = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    crate::hotkey::log(&format!("peek live menu read disconnected for {}", self.app.bundle));
                    self.live_rx = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
    }

    fn font(&self) -> f32 {
        crate::settings::get().panel_font
    }

    /// A window size that fits the rows, up to the maximum share of a 1512 × 982 point screen.
    /// The window code limits it to the real screen.
    fn wanted_size(&self) -> (egui::Vec2, usize) {
        let list = owned_entries(&self.items, &[], "", false);
        let groups = list.iter().map(|e| &e.group).collect::<HashSet<_>>().len();
        let n = columns_for(list.len(), groups, COLUMNS);
        let cols = owned_layout(&list, n);
        let font = self.font();
        let col_w = 300.0 + (font - 13.0) * 18.0;
        let w = (n as f32 * col_w + (n as f32 - 1.0) * 18.0 + 44.0).max(760.0);
        let h = 16.0 * 2.0 + 74.0 + 18.0 + columns_height(&cols, font) + 30.0 + 12.0;
        (egui::vec2(w, h.max(260.0)), n)
    }

    /// Keep where the person moved Peek, for the next time it opens.
    pub fn save_place(&self) {
        if let (true, Some(r)) = (self.moved, self.last_rect) {
            crate::settings::update(|s| {
                s.panel_pos = Some([r.min.x.round(), r.min.y.round()]);
                s.panel_size = Some([r.width().round(), r.height().round()]);
            });
        }
    }

    /// Start with a filter typed (screenshots).
    pub fn set_query(&mut self, q: &str) {
        self.query = q.to_string();
    }

    /// True when Peek lists a row with these keys (for the flash).
    pub fn has_row(&self, t: &Trigger) -> bool {
        self.items.iter().any(|s| s.trigger == *t)
    }

    fn title(&self) -> String {
        self.items.iter()
            .find(|s| s.bundle.as_deref() == Some(&self.app.bundle))
            .map(|s| s.app.clone())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| if self.app.name.is_empty() { self.app.bundle.clone() } else { self.app.name.clone() })
    }

    /// Keys typed while Peek has focus. Runs before the search field sees them.
    fn keys(&mut self, ui: &mut egui::Ui, items: &[Shortcut], extra: &[Shortcut], list: &[OwnedEntry], cols: &[Vec<Line>], filter_focused: bool) -> Option<Outcome> {
        use egui::{Key, Modifiers};
        let order: Vec<usize> = cols.iter().flatten().filter_map(|l| if let Line::Item(i) = l { Some(*i) } else { None }).collect();
        let pos = |i: usize| -> Option<(usize, usize)> {
            cols.iter().enumerate().find_map(|(c, col)| col.iter().filter(|l| matches!(l, Line::Item(_))).position(|l| *l == Line::Item(i)).map(|r| (c, r)))
        };
        let items_in = |c: usize| -> Vec<usize> { cols.get(c).map(|col| col.iter().filter_map(|l| if let Line::Item(i) = l { Some(*i) } else { None }).collect()).unwrap_or_default() };
        let mut out = None;
        let mut sel = self.selected.filter(|s| order.contains(s));
        let mut moved = false;
        ui.input_mut(|i| {
            // Text size: ⌘ + and ⌘ − (before egui uses them to zoom every window).
            handle_panel_font_keys(i);
            if i.consume_key(Modifiers::NONE, Key::Tab) {
                set_mode(mode().next());
            }
            if consume_vertical_arrow(i, Key::ArrowDown, filter_focused) {
                sel = match sel.and_then(|s| order.iter().position(|&x| x == s)) {
                    Some(p) => order.get(p + 1).copied().or(sel),
                    None => order.first().copied(),
                };
                moved = true;
            }
            if consume_vertical_arrow(i, Key::ArrowUp, filter_focused) {
                sel = match sel.and_then(|s| order.iter().position(|&x| x == s)) {
                    Some(p) => order.get(p.saturating_sub(1)).copied(),
                    None => order.last().copied(),
                };
                moved = true;
            }
            if (!filter_focused || self.query.is_empty()) && let Some((c, r)) = sel.and_then(pos) {
                for (key, step) in [(Key::ArrowLeft, -1i32), (Key::ArrowRight, 1)] {
                    if consume_unmodified_key(i, key) {
                        let to = c as i32 + step;
                        if to >= 0 {
                            let col = items_in(to as usize);
                            if let Some(&x) = col.get(r.min(col.len().saturating_sub(1))) {
                                sel = Some(x);
                                moved = true;
                            }
                        }
                    }
                }
            }
            if i.consume_key(Modifiers::ALT, Key::Enter) {
                if let Some(s) = sel {
                    crate::favorites::toggle(list[s].shortcut(items, extra));
                }
            }
            if i.consume_key(Modifiers::NONE, Key::Enter) {
                // Return with no row selected runs the first row of a filtered list.
                let pick = sel.or_else(|| (!self.query.is_empty()).then(|| order.first().copied()).flatten());
                if let Some(s) = pick {
                    out = Some(Outcome::Run(list[s].shortcut(items, extra).clone()));
                }
            }
            if i.consume_key(Modifiers::NONE, Key::Escape) {
                if self.query.is_empty() {
                    crate::hotkey::log("peek: Esc");
                    out = Some(Outcome::Close);
                } else {
                    self.query.clear();
                    sel = None;
                }
            }
            // Another shortcut pressed inside Peek: run that row in the app, or pass the keys on.
            if out.is_none() {
                let mut pressed = None;
                for e in &i.events {
                    if let egui::Event::Key { key, pressed: true, modifiers, .. } = e {
                        if let Some(t) = shortcut_from_egui(*key, *modifiers, filter_focused) {
                            pressed = Some(t);
                        }
                    }
                }
                if let Some(t) = pressed {
                    crate::hotkey::log(&format!("peek: keys pressed inside Peek: {}", trigger_text(&t)));
                    out = Some(match items.iter().find(|s| s.trigger == t) {
                        Some(s) => Outcome::Run(s.clone()),
                        None => Outcome::Pass(t),
                    });
                }
            }
        });
        if moved {
            self.reveal = true;
        }
        self.selected = sel;
        out
    }

    fn build_draw_cache(&self, items: &[Shortcut], extra: &[Shortcut], key: PanelCacheKey) -> PanelDrawCache {
        let entries = owned_entries(items, if key.show_extra { extra } else { &[] }, &key.query, key.show_hidden);
        let groups = entries.iter().map(|e| &e.group).collect::<HashSet<_>>().len();
        // While filtering, keep the column count of the full list, so the rows do not jump.
        let n_cols = if key.query.is_empty() { columns_for(entries.len(), groups, COLUMNS) } else { self.columns };
        let mut cols = owned_layout(&entries, n_cols.max(1));
        // Keep empty columns while filtering, so a short result keeps its column width.
        while cols.len() < n_cols {
            cols.push(Vec::new());
        }
        let hidden_count = items.iter().filter(|s| crate::favorites::is_hidden(s)).count();
        let filtered_own_count = entries.iter().filter(|e| !e.other_tool).count();
        let extra_tools_label = if extra.is_empty() {
            String::new()
        } else {
            let mut tools: Vec<&str> = Vec::new();
            for s in extra {
                if !tools.contains(&s.app.as_str()) {
                    tools.push(s.app.as_str());
                }
            }
            if tools.len() > 3 {
                tr::and_more(&tools[..3].join(tr::list_separator()), &(tools.len() - 3))
            } else {
                tools.join(tr::list_separator())
            }
        };
        PanelDrawCache {
            key,
            entries,
            cols,
            hidden_count,
            filtered_own_count,
            extra_tools_label,
        }
    }

    /// Draw the panel.
    pub fn draw(&mut self, ui: &mut egui::Ui) -> Outcome {
        // The rows borrow the lists while the key handling changes the panel: lend them out for the frame.
        let title = self.title();
        let items = std::mem::take(&mut self.items);
        let extra = std::mem::take(&mut self.extra);
        let cache_key = PanelCacheKey {
            items_rev: self.items_rev,
            bundle: self.app.bundle.clone(),
            query: self.query.clone(),
            show_extra: self.show_extra,
            show_hidden: self.show_hidden,
            fav_gen: crate::favorites::generation(),
            lang: crate::i18n::lang(),
            layout_gen: crate::layout::generation(),
        };
        let cache = match self.draw_cache.take() {
            Some(c) if c.key == cache_key => c,
            _ => self.build_draw_cache(&items, &extra, cache_key),
        };
        let out = self.draw_with(ui, &title, &items, &extra, &cache);
        self.draw_cache = Some(cache);
        self.items = items;
        self.extra = extra;
        out
    }

    fn draw_with(&mut self, ui: &mut egui::Ui, title: &str, items: &[Shortcut], extra: &[Shortcut], cache: &PanelDrawCache) -> Outcome {
        let t = th();
        let mut outcome = Outcome::Keep;
        let held = if self.fake_held != 0 { self.fake_held } else { crate::hotkey::current_mods() };
        let font = self.font();
        let list = &cache.entries;
        let cols = &cache.cols;
        if let Some(k) = &self.selected_key {
            let same = self.selected.and_then(|i| list.get(i)).is_some_and(|e| crate::favorites::key(e.shortcut(items, extra)) == *k);
            if !same {
                self.selected = list.iter().position(|e| crate::favorites::key(e.shortcut(items, extra)) == *k);
            }
        }
        let focused = ui.input(|i| i.focused);
        let search_id = egui::Id::unique("peek-filter");
        if (self.first_frame || focused) && self.wants_focus && ui.memory(|m| m.focused().is_none()) {
            ui.memory_mut(|m| m.request_focus(search_id));
        }
        if focused || self.wants_focus {
            let filter_focused = ui.memory(|m| m.has_focus(search_id));
            if let Some(o) = self.keys(ui, items, extra, list, cols, filter_focused) {
                outcome = o;
            }
        }
        let hits = if held != 0 { list.iter().filter(|e| !e.other_tool && matches_held(&e.shortcut(items, extra).trigger, held)).count() } else { 0 };
        egui::Frame::new()
            .fill(t.bg)
            .stroke(Stroke::new(1.0, t.line_strong))
            .inner_margin(egui::Margin::symmetric(22, 16))
            .show(ui, |ui| {
                ui.set_min_size(ui.available_size());
                // The two header rows move the window: drag them anywhere, also to another screen.
                // A double click puts Peek back in the middle, at the size that fits its rows.
                // Added first, so the buttons and the filter on top of it still get their clicks.
                let head = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(ui.available_width(), 64.0));
                let grab = ui.interact(head, egui::Id::unique("peek-move"), egui::Sense::click_and_drag());
                if grab.drag_started() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                    self.moved = true;
                }
                if grab.double_clicked() {
                    self.placed = None;
                    self.moved = false;
                    crate::settings::update(|s| {
                        s.panel_pos = None;
                        s.panel_size = None;
                    });
                }
                // Row 1: who, how many, search, pin, close.
                ui.horizontal(|ui| {
                    crate::icons::show(ui, Some(&self.app.bundle), title, 28.0);
                    ui.add_space(2.0);
                    ui.label(semi(title).size(21.0).color(t.text));
                    ui.add_space(2.0);
                    let count = if self.query.is_empty() {
                        tr::shortcuts(&items.len())
                    } else { tr::filtered_count(&cache.filtered_own_count, &items.len()) };
                    ui.label(RichText::new(format!("{count} · {}", self.source.label())).color(t.muted));
                    if self.live_rx.is_some() {
                        ui.spinner();
                        ui.label(RichText::new(tr::reading_live_menus()).color(t.muted));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(medium(tr::close())).on_hover_text("Esc").clicked() {
                            crate::hotkey::log("peek: Close button");
                            outcome = Outcome::Close;
                        }
                        let pin = ui.add(egui::Button::new(medium(if self.pinned { tr::kept_open() } else { tr::keep_open() })).selected(self.pinned));
                        pin.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, self.pinned, tr::keep_peek_open()));
                        if pin
                            .on_hover_text(tr::pin_tip())
                            .clicked()
                        {
                            self.pinned = !self.pinned;
                        }
                        ui.add_space(4.0);
                        let edit = egui::TextEdit::singleline(&mut self.query)
                            .id(search_id)
                            .hint_text(tr::type_to_filter())
                            .desired_width(230.0)
                            .margin(egui::Margin::symmetric(8, 4));
                        let r = ui.add(edit);
                        if r.changed() {
                            self.selected = None;
                        }
                    });
                });
                ui.add_space(4.0);
                // Row 2: what the held keys do, free keys, and the keys Peek understands.
                ui.horizontal(|ui| {
                    ui.set_min_height(22.0);
                    if held != 0 {
                        let syms = mod_symbols(held).join("");
                        let hold_status = tr::holding_matches(&matches_text(hits), &syms);
                        let status = ui.label(semi(hold_status).color(t.accent));
                        // VoiceOver reads the count when it changes.
                        ui.ctx().accesskit_node_builder(status.id, |n| n.set_live(egui::accesskit::Live::Polite));
                        let m = ui.add(egui::Button::new(RichText::new(mode().name()).size(12.0).color(t.text2)).small());
                        if m.on_hover_text(tr::highlight_tip()).clicked() {
                            set_mode(mode().next());
                        }
                        let free = free_with(held, &self.used);
                        if !free.is_empty() {
                            ui.add_space(10.0);
                            let free_label = tr::free_with(&syms);
                            ui.label(RichText::new(free_label).size(12.0).color(t.muted));
                            let shown: Vec<&str> = free.iter().take(14).map(String::as_str).collect();
                            let more = free.len().saturating_sub(shown.len());
                            let text = if more > 0 { format!("{}  +{more}", shown.join(" ")) } else { shown.join(" ") };
                            let free_tip = tr::free_with_tip(&syms);
                            ui.label(RichText::new(text).size(12.0).color(t.good).monospace()).on_hover_text(free_tip);
                        }
                    } else {
                        let idle_hint = tr::highlight_hint(&mode().name());
                        ui.label(RichText::new(idle_hint).size(12.0).color(t.muted));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let hint = if self.held {
                            let add = not_held(held);
                            if add.is_empty() {
                                tr::release_to_close().to_string()
                            } else { tr::narrow_hint(&add) }
                        } else {
                            tr::peek_keyboard_help().to_string()
                        };
                        ui.add(egui::Label::new(RichText::new(hint).color(t.muted).size(12.0)).truncate());
                    });
                });
                ui.add_space(6.0);
                let (line, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
                ui.painter().rect_filled(line, 0.0, t.line);
                ui.add_space(10.0);
                let footer_h = 26.0;
                let body_h = (ui.available_height() - footer_h).max(60.0);
                ui.allocate_ui(egui::vec2(ui.available_width(), body_h), |ui| {
                    ui.set_min_height(body_h);
                    if items.is_empty() {
                        ui.add_space(40.0);
                        ui.vertical_centered(|ui| {
                            ui.label(medium(tr::no_app_shortcuts()).size(17.0).color(t.text2));
                            ui.label(RichText::new(tr::allow_live_menus()).color(t.muted));
                        });
                        return;
                    }
                    if list.is_empty() {
                        ui.add_space(40.0);
                        ui.vertical_centered(|ui| {
                            let none_msg = tr::no_shortcut_matches(&self.query);
                            ui.label(medium(none_msg).size(17.0).color(t.text2));
                            ui.label(RichText::new(tr::clear_with_esc()).color(t.muted));
                        });
                        return;
                    }
                    let v = RowsView {
                        items,
                        extra,
                        entries: list,
                        cols,
                        taken: &self.taken_by,
                        held,
                        uses: &self.uses,
                        selected: self.selected,
                        reveal: self.reveal,
                        flash: self.flash.as_ref().map(|f| &f.0),
                        font,
                        strong: high_contrast(),
                        runnable: true,
                        fav_stale: crate::favorites::generation() != cache.key.fav_gen,
                    };
                    match draw_rows(ui, &v) {
                        Some(RowEvent::Run(i)) => outcome = Outcome::Run(list[i].shortcut(items, extra).clone()),
                        Some(RowEvent::Select(i)) => self.selected = Some(i),
                        None => {}
                    }
                });
                self.reveal = false;
                // Footer: other tools' hotkeys and hidden rows, folded away by default.
                ui.horizontal(|ui| {
                    ui.set_min_height(footer_h - 4.0);
                    if !extra.is_empty() {
                        let arrow = if self.show_extra { "▾" } else { "▸" };
                        let also_label = group_display(ALSO_ACTIVE);
                        let label = tr::other_hotkeys(&extra.len(), &arrow, &also_label, &cache.extra_tools_label);
                        let b = ui.add(egui::Button::new(RichText::new(label).size(12.0).color(t.text2)).frame(false));
                        b.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, self.show_extra, also_label));
                        if b.clicked() {
                            self.show_extra = !self.show_extra;
                        }
                    }
                    if cache.hidden_count > 0 {
                        ui.add_space(12.0);
                        let arrow = if self.show_hidden { "▾" } else { "▸" };
                        let label = tr::hidden_count(&arrow, &cache.hidden_count);
                        let b = ui.add(egui::Button::new(RichText::new(label).size(12.0).color(t.text2)).frame(false));
                        b.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, self.show_hidden, tr::show_hidden_rows()));
                        if b.on_hover_text(tr::hidden_rows_tip()).clicked() {
                            self.show_hidden = !self.show_hidden;
                        }
                    }
                });
            });
        self.selected_key = self.selected.and_then(|i| list.get(i)).map(|e| crate::favorites::key(e.shortcut(items, extra)));
        // The corner grip changes the size.
        let corner = ui.max_rect().right_bottom();
        let grip = egui::Rect::from_min_max(corner - egui::vec2(18.0, 18.0), corner);
        let r = ui.interact(grip, egui::Id::unique("peek-size"), egui::Sense::drag()).on_hover_cursor(egui::CursorIcon::ResizeNwSe);
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Resize Peek"));
        {
            let p = ui.painter();
            for k in 0..3 {
                let d = 4.0 + k as f32 * 4.0;
                p.line_segment([corner - egui::vec2(d, 3.0), corner - egui::vec2(3.0, d)], Stroke::new(1.2, if r.hovered() || r.dragged() { t.muted } else { t.faint }));
            }
        }
        if r.dragged() {
            if let Some(inner) = ui.input(|i| i.viewport().inner_rect) {
                let size = (inner.size() + r.drag_delta()).max(egui::vec2(480.0, 220.0));
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
                self.moved = true;
            }
        }
        // Remember the window's place, to keep it after a move.
        if let (Some(outer), Some(inner)) = ui.input(|i| (i.viewport().outer_rect, i.viewport().inner_rect)) {
            self.last_rect = Some(egui::Rect::from_min_size(outer.min, inner.size()));
        }
        self.first_frame = false;
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Entry<'a> {
        s: &'a Shortcut,
        group: String,
        other_tool: bool,
        owned: OwnedEntry,
    }

    fn entries<'a>(items: &'a [Shortcut], extra: &'a [Shortcut], query: &str, show_hidden: bool) -> Vec<Entry<'a>> {
        entries_with(items, extra, query, show_hidden, crate::favorites::is_starred, crate::favorites::is_hidden)
    }

    fn entries_with<'a>(
        items: &'a [Shortcut],
        extra: &'a [Shortcut],
        query: &str,
        show_hidden: bool,
        is_starred: impl Fn(&Shortcut) -> bool,
        is_hidden: impl Fn(&Shortcut) -> bool,
    ) -> Vec<Entry<'a>> {
        owned_entries_with(items, extra, query, show_hidden, is_starred, is_hidden)
            .into_iter()
            .map(|owned| Entry {
                s: owned.shortcut(items, extra),
                group: owned.group.clone(),
                other_tool: owned.other_tool,
                owned,
            })
            .collect()
    }

    fn layout(list: &[Entry], columns: usize) -> Vec<Vec<Line>> {
        let owned: Vec<OwnedEntry> = list
            .iter()
            .map(|e| OwnedEntry {
                idx: e.owned.idx,
                group: e.owned.group.clone(),
                sub: e.owned.sub.clone(),
                other_tool: e.owned.other_tool,
                starred: e.owned.starred,
            })
            .collect();
        owned_layout(&owned, columns)
    }

    fn fit_columns(list: &[Entry], width: f32, height: f32, font: f32) -> usize {
        let owned: Vec<OwnedEntry> = list
            .iter()
            .map(|e| OwnedEntry {
                idx: e.owned.idx,
                group: e.owned.group.clone(),
                sub: e.owned.sub.clone(),
                other_tool: e.owned.other_tool,
                starred: e.owned.starred,
            })
            .collect();
        fit_columns_and_layout(&owned, width, height, font).0
    }
    #[test]
    fn highlight_modes() {
        let cmd_t = Trigger::combo(CMD, "T");
        let cmd_shift_t = Trigger::combo(CMD | SHIFT, "T");
        set_mode(HighlightMode::Exact);
        assert!(matches_held(&cmd_t, CMD));
        assert!(!matches_held(&cmd_shift_t, CMD));
        assert!(matches_held(&cmd_shift_t, CMD | SHIFT));
        set_mode(HighlightMode::Includes);
        assert!(matches_held(&cmd_shift_t, CMD));
        assert!(!matches_held(&cmd_t, CMD | SHIFT));
        set_mode(HighlightMode::Any);
        assert!(matches_held(&cmd_t, CMD | SHIFT));
        set_mode(HighlightMode::Exact);
    }

    #[test]
    fn macos_mirror_keys_are_not_marked_taken() {
        let t = Trigger::combo(CTRL | FN, "C");
        let all = [
            Shortcut::new("macOS", "Center", t.clone(), Scope::Global, Origin::SystemSettings).bundle(Some(crate::sources::MACOS)),
            Shortcut::new("OmniWM", "Toggle", Trigger::combo(OPT, "T"), Scope::Global, Origin::ConfigFile).bundle(Some("com.barut.OmniWM")),
        ];
        let taken = taken_by(&all, "com.apple.finder", &HashSet::new());
        assert!(!taken[&t][0].blocks("Center"));
        assert!(taken[&t][0].blocks("Centre Text"));
        assert!(taken[&Trigger::combo(OPT, "T")][0].blocks("Aspect Ratio Grid"));
        assert_eq!(taken[&Trigger::combo(OPT, "T")][0].app, "OmniWM");
    }

    #[test]
    fn taken_keys_include_chords_with_optional_modifiers() {
        let optional = CMD | OPT | CTRL | SHIFT | FN;
        let remap = Shortcut::new("Karabiner", "Remap", Trigger::combo(0, "T"), Scope::Global, Origin::KeyRemap)
            .with_modifiers(ModifierConstraints { optional_left: optional, optional_right: optional, ..Default::default() });
        let taken = taken_by(&[remap], "com.apple.finder", &HashSet::new());
        assert_eq!(taken.len(), 32);
        assert_eq!(taken[&Trigger::combo(OPT | SHIFT, "T")][0].app, "Karabiner");
    }

    #[test]
    fn an_app_scoped_tool_marks_taken_keys_in_its_target_app() {
        let trigger = Trigger::combo(OPT, "T");
        let targeted = Shortcut::new("BetterTouchTool", "Action", trigger.clone(), Scope::Global, Origin::AppSettings)
            .bundle(Some(crate::launchers::BTT))
            .in_apps(AppContext::Only(vec!["com.apple.TextEdit".into()]));
        let mut mode = targeted.clone();
        mode.scope = Scope::Mode;

        let warnings = taken_by(std::slice::from_ref(&targeted), "com.apple.TextEdit", &HashSet::new());
        assert!(warnings.get(&trigger).is_some_and(|tools| tools[0].blocks("Type")));
        assert!(taken_by(&[targeted], "com.apple.Safari", &HashSet::new()).is_empty());
        assert!(taken_by(&[mode], "com.apple.TextEdit", &HashSet::new()).is_empty());
    }

    fn menu(action: &str, path: &str, t: Trigger) -> Shortcut {
        Shortcut::new("Test", action, t, Scope::App, Origin::LiveMenu).bundle(Some("test.app")).detail(format!("{path} › {action}"))
    }

    #[test]
    fn words() {
        assert_eq!(matches_text(1), "1 match");
        assert_eq!(matches_text(3), "3 matches");
        // Holding ⇧⌘: only ⌃ and ⌥ can still narrow.
        assert_eq!(not_held(SHIFT | CMD), "⌃ ⌥");
        assert_eq!(not_held(0), "⌃ ⌥ ⇧ ⌘");
    }

    #[test]
    fn a_wildcard_shortcut_does_not_name_the_peek_window() {
        let app = FrontApp { bundle: "fixture.app".into(), name: "Fixture".into(), path: None, pid: 0 };
        let every = Shortcut::new("Every app", "Capture", Trigger::combo(CTRL | SHIFT, "G"), Scope::App, Origin::AppSettings).bundle(Some("*"));
        let mut panel = Panel::open(app, &[every], false, &HashSet::new());
        assert_eq!(panel.title(), "Fixture");
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| { panel.draw(ui); });
        output.textures_delta.clear();
        let tree = output.platform_output.accesskit_update.unwrap();
        assert!(tree.nodes.iter().any(|(_, node)| node.role() == egui::Role::Button
            && node.label().is_some_and(|text| text.starts_with("Capture,") && text.contains("shift g"))));
    }

    #[test]
    fn submenus_and_menu_paths() {
        let s = menu("Find Next", "Edit › Find", Trigger::combo(CMD, "G"));
        assert_eq!(group_of(&s), ("Edit".to_string(), Some("Find".to_string())));
        assert_eq!(menu_path(&s).unwrap(), vec!["Edit", "Find", "Find Next"]);
        let s = menu("Undo", "Edit", Trigger::combo(CMD, "Z"));
        assert_eq!(group_of(&s), ("Edit".to_string(), None));
        // A config-file shortcut has no menu to press.
        let c = Shortcut::new("Code", "Go", Trigger::combo(CMD, "P"), Scope::App, Origin::ConfigFile).detail("/x/keybindings.json");
        assert_eq!(menu_path(&c), None);
    }

    #[test]
    fn filter_and_layout() {
        let items = vec![
            menu("Undo", "Edit", Trigger::combo(CMD, "Z")),
            menu("Redo", "Edit", Trigger::combo(CMD | SHIFT, "Z")),
            menu("Find…", "Edit › Find", Trigger::combo(CMD, "F")),
            menu("Find Next", "Edit › Find", Trigger::combo(CMD, "G")),
            menu("Reload", "View", Trigger::combo(CMD, "R")),
        ];
        // Each word must match the action, the menu or the keys.
        let found = entries(&items, &[], "find next", false);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].s.action, "Find Next");
        assert_eq!(entries(&items, &[], "view", false).len(), 1);
        assert_eq!(entries(&items, &[], "shift", false).len(), 1);
        // One column: the Edit group, the Find submenu heading, then View.
        let all = entries(&items, &[], "", false);
        let cols = layout(&all, 1);
        assert_eq!(cols.len(), 1);
        assert_eq!(cols[0][0], Line::Head("Edit".into()));
        assert_eq!(cols[0][3], Line::Sub("Find".into()));
        assert!(cols[0].contains(&Line::Head("View".into())));
        // Few rows need few columns; many rows use all four.
        assert_eq!(columns_for(5, 2, 4), 1);
        assert_eq!(columns_for(25, 4, 4), 4);
        assert_eq!(columns_for(400, 9, 4), 4);
    }

    #[test]
    fn one_group_does_not_repeat_its_heading() {
        let items: Vec<Shortcut> = (0..30).map(|i| menu(&format!("Item {i}"), "Edit", Trigger::combo(CMD, format!("{i}")))).collect();
        let all = entries(&items, &[], "", false);
        let cols = layout(&all, 2);
        assert_eq!(cols[1][0], Line::Cont(String::new()));
        // With two groups, the next column names the group it goes on with.
        let mut more = items.clone();
        more.push(menu("Reload", "View", Trigger::combo(CMD, "R")));
        let all = entries(&more, &[], "", false);
        let cols = layout(&all, 2);
        assert_eq!(cols[1][0], Line::Cont("Edit".into()));
    }

    #[test]
    fn by_app_counts_and_shows_mode_keys() {
        let all = vec![
            Shortcut::new("AeroSpace", "focus left", Trigger::combo(OPT, "H"), Scope::Global, Origin::ConfigFile)
                .bundle(Some("bobko.aerospace"))
                .detail("/x/aerospace.toml · [mode.main.binding] alt-h"),
            Shortcut::new("AeroSpace", "reload-config", Trigger::combo(0, "R"), Scope::Mode, Origin::ConfigFile)
                .bundle(Some("bobko.aerospace"))
                .detail("/x/aerospace.toml · [mode.service.binding] r"),
            Shortcut::new("skhd", "open terminal", Trigger::combo(CMD, "Return"), Scope::Global, Origin::ConfigFile),
        ];
        // Peek leaves mode keys out; By app lists them in a group named after the mode.
        assert_eq!(app_items(&all, "bobko.aerospace").len(), 1);
        let items = owner_items(&all, "bobko.aerospace");
        assert_eq!(items.len(), 2);
        assert_eq!(group_of(&items[1]).0, "Service mode");
        // A tool without an app is found by its name.
        assert_eq!(owner_items(&all, "skhd").len(), 1);
    }

    #[test]
    fn few_rows_get_fewer_wider_columns() {
        let items: Vec<Shortcut> = (0..45).map(|i| menu(&format!("Item {i}"), "Edit", Trigger::combo(CMD, format!("{i}")))).collect();
        let all = entries(&items, &[], "", false);
        // 926 points wide fits two columns of 360; 800 points high fits 45 rows in two.
        assert_eq!(fit_columns(&all, 926.0, 800.0, 13.0), 2);
        // A tall pane needs only one.
        assert_eq!(fit_columns(&all, 926.0, 2000.0, 13.0), 1);
        // A narrow pane never gets more columns than fit.
        assert_eq!(fit_columns(&all, 400.0, 200.0, 13.0), 1);
    }

    #[test]
    fn other_tools_come_last_and_closed_tools_are_left_out() {
        let items = vec![menu("Undo", "Edit", Trigger::combo(CMD, "Z"))];
        let all = vec![
            items[0].clone(),
            Shortcut::new("Raycast", "Toggle", Trigger::combo(OPT, "Space"), Scope::Global, Origin::AppSettings).bundle(Some("com.raycast.macos")),
            Shortcut::new("AeroSpace", "Focus left", Trigger::combo(CTRL | OPT, "H"), Scope::Global, Origin::ConfigFile).bundle(Some("bobko.aerospace")),
        ];
        let closed: HashSet<String> = ["bobko.aerospace".to_string()].into_iter().collect();
        let extra = also_active(&all, "test.app", &closed);
        assert_eq!(extra.len(), 1);
        assert_eq!(extra[0].app, "Raycast");
        let takers = taken_by(&all, "test.app", &closed);
        assert!(!takers.contains_key(&all[2].trigger));
        assert!(takers.contains_key(&all[1].trigger));
        let list = entries(&items, &extra, "", false);
        assert_eq!(list.last().unwrap().group, ALSO_ACTIVE);
        assert!(list.last().unwrap().other_tool);
    }

    #[test]
    fn services_remain_active_in_peek_when_the_provider_is_closed() {
        let bundle = "com.example.ServiceProvider";
        let service = Shortcut::new("ServiceProvider", "Convert", Trigger::combo(OPT, "C"), Scope::Global, Origin::SystemSettings)
            .bundle(Some(bundle))
            .detail(crate::sources::SERVICES_DETAIL);
        let extra = also_active(&[service], "com.example.Editor", &HashSet::from([bundle.to_string()]));
        assert_eq!(extra.len(), 1);
        assert_eq!(extra[0].action, "Convert");
    }

    #[test]
    fn remaps_remain_active_in_peek_when_the_provider_is_closed() {
        let bundle = "org.pqrs.Karabiner-Elements.Settings";
        let remap = Shortcut::new("Karabiner-Elements", "Remap key", Trigger::combo(OPT, "R"), Scope::Global, Origin::KeyRemap)
            .bundle(Some(bundle)).registered_by(crate::sources::KARABINER_DAEMON);
        let extra = also_active(&[remap], "com.example.Editor", &HashSet::from([bundle.to_string()]));
        assert_eq!(extra.len(), 1);
    }

    #[test]
    fn a_modifier_key_by_itself_is_not_a_shortcut() {
        let cmd = egui::Modifiers::COMMAND;
        let cmd_shift = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
        // Holding ⌘, then adding ⇧ to highlight: Peek stays open (Bobby's report, 2026-11-12).
        for k in [egui::Key::ShiftLeft, egui::Key::ShiftRight, egui::Key::AltLeft, egui::Key::ControlLeft, egui::Key::SuperLeft] {
            assert_eq!(shortcut_from_egui(k, cmd, false), None, "{k:?}");
            assert_eq!(shortcut_from_egui(k, cmd_shift, false), None, "{k:?}");
        }
        assert_eq!(shortcut_from_egui(egui::Key::Z, cmd_shift, false), Some(Trigger::combo(CMD | SHIFT, "Z")));
        // Typing without ⌘ or ⌃ goes to the filter.
        assert_eq!(shortcut_from_egui(egui::Key::Z, egui::Modifiers::SHIFT, false), None);
    }

    #[test]
    fn editing_chords_stay_in_the_focused_filter() {
        use egui::{Key, Modifiers};
        for (mods, keys) in [
            (Modifiers::COMMAND, &[Key::A, Key::C, Key::V, Key::X, Key::Z, Key::Backspace][..]),
            (Modifiers::COMMAND | Modifiers::SHIFT, &[Key::Z][..]),
            (Modifiers::CTRL, &[Key::A, Key::E, Key::K, Key::B, Key::F, Key::H, Key::D][..]),
        ] {
            for key in keys {
                assert_eq!(shortcut_from_egui(*key, mods, true), None, "{mods:?} {key:?}");
            }
        }
        assert_eq!(shortcut_from_egui(Key::A, Modifiers::COMMAND, false), Some(Trigger::combo(CMD, "A")));
        assert_eq!(shortcut_from_egui(Key::T, Modifiers::COMMAND, true), Some(Trigger::combo(CMD, "T")));
    }

    #[test]
    fn focused_peek_filter_handles_select_all_and_replacement_text() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let app = FrontApp { bundle: "org.example.fixture.editor".into(), name: "Editor".into(), path: None, pid: 0 };
        let mut panel = Panel::open(app, &[], false, &HashSet::new());
        panel.wants_focus = true;
        panel.set_query("old filter");
        let mut frame = |events| {
            let input = egui::RawInput { events, ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| assert!(matches!(panel.draw(ui), Outcome::Keep)));
            output.textures_delta.clear();
            output.platform_output.accesskit_update.unwrap()
        };
        let initial = frame(vec![]);
        assert!(initial.nodes.iter().any(|(id, node)| *id == initial.focus && node.role() == egui::Role::TextInput));
        frame(vec![egui::Event::Key {
            key: egui::Key::A, physical_key: None, pressed: true, repeat: false,
            modifiers: egui::Modifiers::MAC_CMD | egui::Modifiers::COMMAND,
        }, egui::Event::Text("replacement".into())]);
        assert_eq!(panel.query, "replacement");
    }

    #[test]
    fn horizontal_arrows_move_between_columns_or_edit_the_focused_filter() {
        use egui::{Key, Modifiers, TextEdit, text::{CCursor, CCursorRange, CharIndex}};
        let ctx = egui::Context::default();
        let app = FrontApp { bundle: "test.app".into(), name: "Test".into(), path: None, pid: 0 };
        let items: Vec<_> = (0..15).map(|i| menu(&format!("Item one two {i}"), "Edit", Trigger::combo(CMD, format!("F{}", i + 1)))).collect();
        let mut panel = Panel::open(app, &items, false, &HashSet::new());
        panel.wants_focus = true;
        let filter = egui::Id::unique("peek-filter");
        let frame = |panel: &mut Panel, key: Option<Key>, modifiers| {
            let events = key.map(|key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }).into_iter().collect();
            let input = egui::RawInput { events, ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| assert!(matches!(panel.draw(ui), Outcome::Keep), "{modifiers:?} {key:?}"));
            output.textures_delta.clear();
            assert!(ctx.memory(|m| m.has_focus(filter)), "{modifiers:?} {key:?}");
        };
        let list = entries(&panel.items, &[], "", false);
        let cols = layout(&list, panel.columns);
        let first_row = |col: usize| cols[col].iter().find_map(|line| match line {
            Line::Item(i) => Some(*i),
            _ => None,
        });
        let (left, right) = (first_row(0), first_row(1));
        assert!(left.is_some() && right.is_some());
        let command = Modifiers::MAC_CMD | Modifiers::COMMAND;

        frame(&mut panel, None, Modifiers::NONE);
        panel.selected = left;
        for modifiers in [Modifiers::ALT, Modifiers::SHIFT, command] {
            frame(&mut panel, Some(Key::ArrowRight), modifiers);
            assert_eq!(panel.selected, left);
        }
        frame(&mut panel, Some(Key::ArrowRight), Modifiers::NONE);
        assert_eq!(panel.selected, right);
        for modifiers in [Modifiers::ALT, Modifiers::SHIFT, command] {
            frame(&mut panel, Some(Key::ArrowLeft), modifiers);
            assert_eq!(panel.selected, right);
        }
        frame(&mut panel, Some(Key::ArrowLeft), Modifiers::NONE);
        assert_eq!(panel.selected, left);

        panel.set_query("Item one two");
        for (modifiers, left_index, right_index) in [
            (Modifiers::NONE, 5, 7),
            (Modifiers::ALT, 5, 8),
            (command, 0, 12),
            (Modifiers::SHIFT, 5, 7),
        ] {
            for (key, expected, row) in [(Key::ArrowLeft, left_index, right), (Key::ArrowRight, right_index, left)] {
                panel.selected = row;
                panel.selected_key = None;
                let mut state = TextEdit::load_state(&ctx, filter).unwrap();
                state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(6))));
                TextEdit::store_state(&ctx, filter, state);
                frame(&mut panel, Some(key), modifiers);
                assert_eq!(panel.selected, row);
                let cursor = TextEdit::load_state(&ctx, filter).unwrap().cursor.char_range().unwrap();
                assert_eq!(cursor.primary.index, CharIndex(expected), "{modifiers:?} {key:?}");
                assert_eq!(cursor.secondary.index, CharIndex(if modifiers.shift { 6 } else { expected }));
            }
        }
    }

    #[test]
    fn free_keys_with_the_held_modifiers() {
        let used: HashSet<Trigger> = [Trigger::combo(CMD | SHIFT, "Z"), Trigger::combo(CMD | SHIFT, "A")].into_iter().collect();
        let free = free_with(CMD | SHIFT, &used);
        assert!(!free.contains(&"Z".to_string()) && !free.contains(&"A".to_string()));
        assert!(free.contains(&"B".to_string()));
        // Shift alone types capitals: nothing is free to suggest.
        assert!(free_with(SHIFT, &used).is_empty());
        let free = free_with(CMD | CTRL, &used);
        assert!(free.contains(&"T".to_string()));
        assert!(!free.iter().any(|k| matches!(k.as_str(), "Q" | "F")));
        assert!(!free_with(CMD | OPT | SHIFT, &used).iter().any(|k| k == "Q"));
        assert!(!free_with(CTRL, &used).iter().any(|k| matches!(k.as_str(), "T" | "Y" | "H" | "F" | "B")));
        for mods in [OPT, OPT | SHIFT] {
            let free = free_with(mods, &HashSet::from([Trigger::combo(mods, "A")]));
            assert!(free.iter().any(|k| k == "B"));
            assert!(!free.iter().any(|k| k == "A"));
        }
    }

    #[test]
    fn peek_search_matches_localized_chinese_group_headings() {
        let _zh = crate::i18n::with_test_lang(crate::i18n::Lang::ZhHans);
        let global = Shortcut::new("Raycast", "Toggle", Trigger::combo(CMD, "Space"), Scope::Global, Origin::AppSettings);
        let app = Shortcut::new("Finder", "New Window", Trigger::combo(CMD, "N"), Scope::App, Origin::LiveMenu);
        let items = [global.clone(), app];
        let matched = entries(&items, &[], "全局", false);
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].s.action, "Toggle");

        let extra = [global];
        let extra_matched = entries(&[], &extra, "在此也生效", false);
        assert_eq!(extra_matched.len(), 1);
        assert_eq!(extra_matched[0].group, ALSO_ACTIVE);

        // Starred and hidden rows also match their displayed Chinese group headings.
        let starred_item = Shortcut::new("Finder", "StarredActionZh", Trigger::combo(CMD, "J"), Scope::App, Origin::LiveMenu);
        let hidden_item = Shortcut::new("Finder", "HiddenActionZh", Trigger::combo(CMD, "K"), Scope::App, Origin::LiveMenu);
        let items = [starred_item, hidden_item];
        let is_star = |s: &Shortcut| s.action == "StarredActionZh";
        let is_hide = |s: &Shortcut| s.action == "HiddenActionZh";
        let starred_hits = entries_with(&items, &[], "已收藏", true, is_star, is_hide);
        let hidden_hits = entries_with(&items, &[], "已隐藏", true, is_star, is_hide);
        assert_eq!(starred_hits.len(), 1);
        assert_eq!(starred_hits[0].group, STARRED);
        assert_eq!(hidden_hits.len(), 1);
        assert_eq!(hidden_hits[0].group, HIDDEN);
    }

    #[test]
    fn refresh_high_contrast_updates_synchronously() {
        let expected = read_high_contrast();
        HIGH_CONTRAST.store(!expected, std::sync::atomic::Ordering::Relaxed);
        refresh_high_contrast();
        assert_eq!(high_contrast(), expected);
    }

    #[test]
    fn peek_draw_cache_invalidates_on_query_favorites_layout_and_lang() {
        let app = FrontApp { bundle: "test.app".into(), name: "Test".into(), path: None, pid: 0 };
        let s1 = menu("Find Next", "Edit › Find", Trigger::combo(CMD, "G"));
        let s2 = menu("Reload", "View", Trigger::combo(CMD, "R"));
        let mut panel = Panel::open(app, &[s1.clone(), s2], false, &HashSet::new());
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 500.0));
        let draw = |panel: &mut Panel| {
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                let _ = panel.draw(ui);
            });
            out.textures_delta.clear();
        };

        draw(&mut panel);
        assert_eq!(panel.draw_cache.as_ref().unwrap().entries.len(), 2);
        let initial_key_fav = panel.draw_cache.as_ref().unwrap().key.fav_gen;
        let initial_key_layout = panel.draw_cache.as_ref().unwrap().key.layout_gen;

        // Query change rebuilds cache.
        panel.set_query("reload");
        draw(&mut panel);
        assert_eq!(panel.draw_cache.as_ref().unwrap().entries.len(), 1);
        assert_eq!(panel.draw_cache.as_ref().unwrap().filtered_own_count, 1);

        // Clearing query + starring s1 invalidates via favorites::generation().
        panel.set_query("");
        crate::favorites::toggle(&s1);
        draw(&mut panel);
        assert_ne!(panel.draw_cache.as_ref().unwrap().key.fav_gen, initial_key_fav);
        assert_eq!(panel.draw_cache.as_ref().unwrap().entries[0].group, STARRED);
        crate::favorites::toggle(&s1);

        // Layout change invalidates via layout::generation().
        crate::layout::set(None);
        draw(&mut panel);
        assert_ne!(panel.draw_cache.as_ref().unwrap().key.layout_gen, initial_key_layout);

        // Language change invalidates via i18n::lang().
        {
            let _fr = crate::i18n::with_test_lang(crate::i18n::Lang::Fr);
            draw(&mut panel);
            assert_eq!(panel.draw_cache.as_ref().unwrap().key.lang, crate::i18n::Lang::Fr);
        }
    }

    #[test]
    fn option_return_updates_parent_row_and_star_button_accesskit_state_on_same_frame() {
        let app = FrontApp { bundle: "test.app".into(), name: "Test".into(), path: None, pid: 0 };
        let s1 = menu("OptReturn Action", "Edit", Trigger::combo(CMD, "K"));
        let s2 = menu("Other Action", "View", Trigger::combo(CMD, "R"));
        if crate::favorites::is_starred(&s1) {
            crate::favorites::toggle(&s1);
        }
        let mut panel = Panel::open(app, &[s1.clone(), s2], false, &HashSet::new());
        panel.wants_focus = true;
        panel.selected = Some(0);

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 500.0));
        let draw = |panel: &mut Panel, events| {
            let mut out = ctx.run_ui(
                egui::RawInput { screen_rect: Some(screen), focused: true, events, ..Default::default() },
                |ui| { let _ = panel.draw(ui); },
            );
            out.textures_delta.clear();
            out.platform_output.accesskit_update.unwrap().nodes
        };

        // Frame 1: warm draw_cache while s1 is unstarred.
        let before = draw(&mut panel, vec![]);
        assert!(
            before.iter().any(|(_, n)| n.label().is_some_and(|l| l.starts_with("OptReturn Action,") && !l.contains(", starred"))),
            "Parent row should initially be unstarred"
        );

        // Frame 2: press Option–Return to star s1 -> BOTH parent row AND Unstar button must reflect starred state on THAT exact frame.
        let opt_return = || vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: Some(egui::Key::Enter),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::ALT,
        }];
        let starred_nodes = draw(&mut panel, opt_return());
        assert!(crate::favorites::is_starred(&s1));
        assert!(
            starred_nodes.iter().any(|(_, n)| n.label().is_some_and(|l| l == "Unstar: OptReturn Action in Test")),
            "Star button must announce Unstar on the Option–Return frame"
        );
        assert!(
            starred_nodes.iter().any(|(_, n)| n.label().is_some_and(|l| l.starts_with("OptReturn Action,") && l.contains(", starred"))),
            "Parent row AccessKit label must also include ', starred' on the exact Option–Return frame"
        );

        // Frame 3: press Option–Return again to unstar s1 -> BOTH parent row AND Star button must reflect unstarred state on THAT exact frame.
        let unstarred_nodes = draw(&mut panel, opt_return());
        assert!(!crate::favorites::is_starred(&s1));
        assert!(
            unstarred_nodes.iter().any(|(_, n)| n.label().is_some_and(|l| l == "Star: OptReturn Action in Test")),
            "Star button must announce Star on the unstar Option–Return frame"
        );
        assert!(
            unstarred_nodes.iter().any(|(_, n)| n.label().is_some_and(|l| l.starts_with("OptReturn Action,") && !l.contains(", starred"))),
            "Parent row AccessKit label must drop ', starred' on the exact unstar Option–Return frame"
        );
    }
}
