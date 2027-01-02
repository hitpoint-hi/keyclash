//! Keyboard map: hold (or click) modifier keys and every key shows which apps use that
//! combination — free, used by one app, shared, blocked by a system-wide tool, or a clash.
//! The keyboard stays beside a separately scrollable shortcut list, grouped by app.

use crate::i18n::messages as tr;
use crate::conflicts::{Conflict, Kind};
use crate::keys::{key_symbol, mod_symbols, trigger_text};
use crate::model::*;
use crate::theme::{card, chip, medium, overline, pill, semi, th, Theme};
use crate::ui::keycaps;
use eframe::egui::{self, Color32, RichText, Stroke};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Action requested from the Keyboard Map shortcut pane.
pub enum KeyboardAction {
    Remap(Shortcut),
    RemapToFree { target: Shortcut, candidate: Trigger },
}

#[derive(PartialEq, Eq)]
struct KeyboardGridKey {
    scan_gen: u64,
    list_ptr: usize,
    list_len: usize,
    conflicts_ptr: usize,
    conflicts_len: usize,
    mods: u8,
    starred_only: bool,
    fav_gen: u64,
    layout_gen: u64,
    heat: bool,
    usage_gen: u64,
    cutoff_day: Option<(i32, i32, i32)>,
    range: crate::usage::Range,
    used_total: u32,
    used_triggers: usize,
    lang: crate::i18n::Lang,
}

struct KeyboardGridCache {
    key: KeyboardGridKey,
    presses: HashMap<String, u32>,
    total_presses: u32,
    most_presses: u32,
    kind_by_key: HashMap<String, Kind>,
    on_key: HashMap<String, Vec<usize>>,
    owner_count: HashMap<String, usize>,
    key_rows: Vec<Vec<(String, String, f32)>>,
    solo: Vec<usize>,
}

#[derive(PartialEq, Eq)]
struct KeyboardMatchesKey {
    scan_gen: u64,
    list_ptr: usize,
    list_len: usize,
    apps_ptr: usize,
    apps_len: usize,
    mods: u8,
    selected: Option<String>,
    starred_only: bool,
    fav_gen: u64,
    lang: crate::i18n::Lang,
}

struct AppMatchGroup {
    app: String,
    bundle: Option<String>,
    items: Vec<(usize, bool)>,
}

struct KeyboardMatchesCache {
    key: KeyboardMatchesKey,
    omniwm_luau_states: Vec<(std::path::PathBuf, bool)>,
    groups: Vec<AppMatchGroup>,
    total_count: usize,
}

#[derive(Default)]
pub struct KeyboardMap {
    /// Modifiers selected by clicking or by a completed shortcut.
    pub locked: u8,
    pub selected: Option<String>,
    pub starred_only: bool,
    /// Color the keys by how many times you press them, not by clash status.
    pub heat: bool,
    /// Last physical modifier state, used to distinguish a new press from release.
    held_modifiers: u8,
    /// Per-scan cache of remappable active conflicts for the selected free key
    /// (`(scan_gen, trigger, omniwm_luau_states, results)`).
    free_remap_cache: Option<(u64, Trigger, Vec<(std::path::PathBuf, bool)>, Vec<(Shortcut, Kind)>)>,
    /// Memoized per-key status/usage/layout maps for the keyboard drawing.
    grid_cache: Option<KeyboardGridCache>,
    /// Memoized right-pane shortcut groups with precomputed `can_remap`.
    matches_cache: Option<KeyboardMatchesCache>,
}

/// What a key is used for with the current modifier keys; it picks the key's colors.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Use {
    Free,
    /// Used inside this many apps, with no conflict.
    Apps(usize),
    Shared,
    Blocks,
    Clash,
}

/// An inset focus ring with space on both sides, even when hover thickens the status outline.
fn key_focus_ring(painter: &egui::Painter, face: egui::Rect, t: &Theme) {
    painter.rect_stroke(face.shrink(2.75), 4.25, Stroke::new(1.25, t.text), egui::StrokeKind::Inside);
}

/// Fill and border of a key.
/// The border keeps 3:1 against the card and the key's fill.
fn key_colors(t: &Theme, u: Use) -> (Color32, Color32) {
    match u {
        Use::Free => (t.keycap, t.key_line),
        Use::Apps(n) => (t.tint(t.accent, 0.14 + 0.05 * n.min(5) as f32), t.accent),
        Use::Shared if t.dark => (t.tint(t.shared, 0.42), t.text2),
        Use::Shared => (t.tint(t.shared, 0.34), t.shared),
        Use::Blocks => (t.tint(t.blocks, 0.32), t.blocks),
        Use::Clash => (t.tint(t.clash, 0.38), t.clash),
    }
}

/// Every row is this many key units wide.
const ROW_UNITS: f32 = 14.5;
/// Twelve function keys fill the row next to a 1.5-unit esc key.
const F: f32 = 13.0 / 12.0;

/// (label, key name in triggers, width in key units); modifier keys use their bit as name.
pub(crate) const ANSI_ROWS: &[&[(&str, &str, f32)]] = &[
    &[("esc", "Escape", 1.5), ("F1", "F1", F), ("F2", "F2", F), ("F3", "F3", F), ("F4", "F4", F), ("F5", "F5", F), ("F6", "F6", F), ("F7", "F7", F), ("F8", "F8", F), ("F9", "F9", F), ("F10", "F10", F), ("F11", "F11", F), ("F12", "F12", F)],
    &[("`", "`", 1.0), ("1", "1", 1.0), ("2", "2", 1.0), ("3", "3", 1.0), ("4", "4", 1.0), ("5", "5", 1.0), ("6", "6", 1.0), ("7", "7", 1.0), ("8", "8", 1.0), ("9", "9", 1.0), ("0", "0", 1.0), ("-", "-", 1.0), ("=", "=", 1.0), ("⌫", "Delete", 1.5)],
    &[("⇥", "Tab", 1.5), ("Q", "Q", 1.0), ("W", "W", 1.0), ("E", "E", 1.0), ("R", "R", 1.0), ("T", "T", 1.0), ("Y", "Y", 1.0), ("U", "U", 1.0), ("I", "I", 1.0), ("O", "O", 1.0), ("P", "P", 1.0), ("[", "[", 1.0), ("]", "]", 1.0), ("\\", "\\", 1.0)],
    &[("caps", "Caps Lock", 1.75), ("A", "A", 1.0), ("S", "S", 1.0), ("D", "D", 1.0), ("F", "F", 1.0), ("G", "G", 1.0), ("H", "H", 1.0), ("J", "J", 1.0), ("K", "K", 1.0), ("L", "L", 1.0), (";", ";", 1.0), ("'", "'", 1.0), ("↩", "Return", 1.75)],
    &[("⇧", "#SHIFT", 2.25), ("Z", "Z", 1.0), ("X", "X", 1.0), ("C", "C", 1.0), ("V", "V", 1.0), ("B", "B", 1.0), ("N", "N", 1.0), ("M", "M", 1.0), (",", ",", 1.0), (".", ".", 1.0), ("/", "/", 1.0), ("⇧", "#SHIFT", 2.25)],
    &[("🌐", "#FN", 1.0), ("⌃", "#CTRL", 1.0), ("⌥", "#OPT", 1.0), ("⌘", "#CMD", 1.25), ("space", "Space", 4.0), ("⌘", "#CMD", 1.25), ("⌥", "#OPT", 1.0), ("←", "Left", 1.0), ("↑", "Up", 1.0), ("↓", "Down", 1.0), ("→", "Right", 1.0)],
];

fn modifier_bit(name: &str) -> Option<u8> {
    Some(match name {
        "#SHIFT" => SHIFT,
        "#FN" => FN,
        "#CTRL" => CTRL,
        "#OPT" => OPT,
        "#CMD" => CMD,
        _ => return None,
    })
}

pub(crate) fn input_modifiers(modifiers: egui::Modifiers) -> u8 {
    let mut mods = 0;
    for (on, bit) in [(modifiers.ctrl, CTRL), (modifiers.alt, OPT), (modifiers.shift, SHIFT), (modifiers.mac_cmd || modifiers.command, CMD)] {
        if on { mods |= bit; }
    }
    mods
}

pub(crate) fn modifier_key_bit(key: egui::Key) -> Option<u8> {
    use egui::Key::*;
    Some(match key {
        ShiftLeft | ShiftRight => SHIFT,
        ControlLeft | ControlRight => CTRL,
        AltLeft | AltRight => OPT,
        SuperLeft | SuperRight => CMD,
        Fn => FN,
        _ => return None,
    })
}

impl KeyboardMap {
    fn select_key(&mut self, key: String, mods: u8) {
        self.locked = mods;
        self.selected = Some(key);
    }

    fn observe_modifiers(&mut self, mods: u8) {
        if mods & !self.held_modifiers != 0 {
            self.selected = None;
            self.locked = 0;
        }
        self.held_modifiers = mods;
    }

    /// Keep a completed shortcut selected after its keys are released.
    pub fn handle_input(&mut self, input: &mut egui::RawInput, held: u8) {
        prepare_scroll(input);
        input.events.retain(|event| {
            if let egui::Event::ModifiersChanged(modifiers) = event {
                self.observe_modifiers(input_modifiers(*modifiers) | (held & FN));
                return true;
            }
            let egui::Event::Key { key, physical_key, pressed: true, repeat, modifiers, .. } = event else { return true };
            let mut mods = input_modifiers(*modifiers) | (held & FN);
            self.observe_modifiers(mods);
            if modifier_key_bit(*key).is_some() || physical_key.and_then(modifier_key_bit).is_some() {
                if !repeat {
                    self.selected = None;
                    self.locked = 0;
                }
                return true;
            }
            if mods == 0 {
                // Preserve keyboard navigation through the page's controls.
                if matches!(key, egui::Key::Tab | egui::Key::Enter | egui::Key::Space | egui::Key::ArrowUp | egui::Key::ArrowDown | egui::Key::ArrowLeft | egui::Key::ArrowRight | egui::Key::PageUp | egui::Key::PageDown | egui::Key::Home | egui::Key::End) {
                    return true;
                }
                if *key == egui::Key::Escape {
                    self.selected = None;
                    return false;
                }
                mods = self.locked;
            }
            if !repeat {
                let key = physical_key.unwrap_or(*key);
                let name = if key == egui::Key::Delete { "Forward Delete".to_string() } else { crate::keys::normalize_key(key.name()) };
                let name = if physical_key.is_some() {
                    crate::layout::key_on(&name)
                } else {
                    crate::keys::shifted_base(&name).unwrap_or(name)
                };
                self.select_key(name, mods);
            }
            false
        });
    }

    #[cfg(test)]
    pub fn show(&mut self, ui: &mut egui::Ui, list: &[Shortcut], conflicts: &[Conflict], usev: &mut crate::use_tab::UseView, _used: &crate::usage::Report) {
        let cache = RefCell::new(HashMap::new());
        let _ = self.show_with_remap(ui, list, conflicts, conflicts, &[], &cache, 0, usev);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show_with_remap(
        &mut self,
        ui: &mut egui::Ui,
        list: &[Shortcut],
        conflicts: &[Conflict],
        active_conflicts: &[Conflict],
        apps: &[AppInfo],
        sandbox_cache: &RefCell<HashMap<String, bool>>,
        scan_gen: u64,
        usev: &mut crate::use_tab::UseView,
    ) -> Option<KeyboardAction> {
        let t = th();
        let held = crate::hotkey::current_mods() | input_modifiers(ui.input(|i| i.modifiers));
        let mut mods = self.locked | held;

        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(tr::hold_modifiers()).color(t.text2))
                .on_hover_text(tr::lock_modifiers());
            ui.add_space(4.0);
            for (bit, name, color) in [(CTRL, "⌃  control", t.ctrl), (OPT, "⌥  option", t.opt), (SHIFT, "⇧  shift", t.shift), (CMD, "⌘  command", t.cmd), (FN, "fn", t.fnk)] {
                if chip(ui, mods & bit != 0, name, color).clicked() {
                    self.locked ^= bit;
                    self.selected = None;
                }
            }
            if (self.locked != 0 || self.selected.is_some()) && ui.add(egui::Button::new(RichText::new(tr::clear()).size(12.5)).small()).clicked() {
                self.locked = 0;
                self.selected = None;
            }
            if let Some(layout) = crate::layout::active_name() {
                ui.add_space(4.0);
                let layout_label = tr::layout(&layout);
                ui.label(RichText::new(layout_label).size(12.5).color(t.muted))
                    .on_hover_text(tr::layout_hint());
            }
            ui.add_space(8.0);
            let starred_label = tr::starred_only(&crate::favorites::count());
            crate::theme::checkbox(ui, &mut self.starred_only, RichText::new(starred_label).size(12.5).color(t.text2));
        });
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr::colors()).size(12.5).color(t.muted));
            crate::theme::segmented(
                ui,
                &mut self.heat,
                &[
                    (false, tr::status(), tr::status_colors()),
                    (true, tr::heat_usage(), tr::heat_colors()),
                ],
            );
            if self.heat {
                ui.add_space(10.0);
                ui.label(RichText::new(tr::presses_from()).size(12.5).color(t.muted));
                usev.range_switch(ui);
            }
        });
        ui.add_space(4.0);

        // Recompute derived filter state and refresh usage counts synchronously AFTER toolbar
        // controls run, so Status -> Use switches, heat_range changes, and Starred only toggles
        // always render consistent data on the exact click frame.
        mods = self.locked | held;
        let heat = self.heat;
        let (used_report, usage_gen, cutoff_day) = if heat {
            let (rep, _since, count_gen, cutoff) = usev.report_with_meta(list, scan_gen);
            (Some(rep), count_gen, cutoff)
        } else {
            (None, 0, None)
        };
        let fav_gen = if self.starred_only { crate::favorites::generation() } else { 0 };
        let grid_key = KeyboardGridKey {
            scan_gen,
            list_ptr: list.as_ptr() as usize,
            list_len: list.len(),
            conflicts_ptr: conflicts.as_ptr() as usize,
            conflicts_len: conflicts.len(),
            mods,
            starred_only: self.starred_only,
            fav_gen,
            layout_gen: crate::layout::generation(),
            heat,
            usage_gen,
            cutoff_day,
            range: if heat { usev.range } else { crate::usage::Range::All },
            used_total: used_report.as_ref().map_or(0, |r| r.total),
            used_triggers: used_report.as_ref().map_or(0, |r| r.by_trigger.len()),
            lang: crate::i18n::lang(),
        };
        if self.grid_cache.as_ref().is_none_or(|c| c.key != grid_key) {
            // Presses per key: for exactly these modifier keys, or for all combinations when none is selected.
            let mut presses: HashMap<String, u32> = HashMap::new();
            let mut total_presses = 0u32;
            if let Some(used) = used_report.as_deref() {
                for (tr, n) in &used.by_trigger {
                    if let Trigger::Combo { mods: m, key } = tr
                        && (mods == 0 || *m == mods)
                    {
                        *presses.entry(key.clone()).or_default() += n;
                        total_presses += n;
                    }
                }
            }
            let most_presses = presses.values().copied().max().unwrap_or(0);

            // Worst conflict per key for these modifiers.
            let mut kind_by_key: HashMap<String, Kind> = HashMap::new();
            for c in conflicts {
                if let Trigger::Combo { mods: m, key } = &c.trigger
                    && *m == mods
                {
                    let e = kind_by_key.entry(key.clone()).or_insert(c.kind);
                    if c.kind < *e {
                        *e = c.kind;
                    }
                }
            }
            // Shortcuts on each key for exactly these modifiers (including optional-modifier chords).
            let mut on_key: HashMap<String, Vec<usize>> = HashMap::new();
            for (idx, s) in list.iter().enumerate() {
                if !s.enabled || s.scope == Scope::Mode {
                    continue;
                }
                if self.starred_only && !crate::favorites::is_starred(s) {
                    continue;
                }
                if (s.modifiers.optional_left | s.modifiers.optional_right) != 0 {
                    for chord in s.modifiers.chords(&s.trigger) {
                        if let Trigger::Combo { mods: m, key } = chord
                            && m == mods
                        {
                            on_key.entry(key).or_default().push(idx);
                        }
                    }
                } else if let Trigger::Combo { mods: m, key } = &s.trigger
                    && *m == mods
                {
                    on_key.entry(key.clone()).or_default().push(idx);
                }
            }
            let owner_count: HashMap<String, usize> = on_key
                .iter()
                .map(|(k, idxs)| {
                    let owners: HashSet<String> = idxs.iter().map(|&i| list[i].owner()).collect();
                    (k.clone(), owners.len())
                })
                .collect();
            let key_rows = crate::layout::with_active(|active| {
                ANSI_ROWS
                    .iter()
                    .map(|row| {
                        row.iter()
                            .map(|&(label, name, w)| {
                                let label = if name == "Space" { tr::space_key() } else { label };
                                let typed = crate::layout::key_on_us_position(name, active);
                                if typed == name {
                                    (label.to_string(), name.to_string(), w)
                                } else {
                                    (typed.clone(), typed, w)
                                }
                            })
                            .collect()
                    })
                    .collect()
            });
            let solo = if mods != 0 {
                list.iter()
                    .enumerate()
                    .filter(|(_, s)| s.enabled && s.trigger.bare_modifier().is_some_and(|m| m & mods != 0))
                    .map(|(i, _)| i)
                    .collect()
            } else {
                Vec::new()
            };
            self.grid_cache = Some(KeyboardGridCache {
                key: grid_key,
                presses,
                total_presses,
                most_presses,
                kind_by_key,
                on_key,
                owner_count,
                key_rows,
                solo,
            });
        }
        let grid = self.grid_cache.take().unwrap();
        let most = grid.most_presses;

        let width = ui.available_width();
        let height = ui.available_height();
        let gap = 16.0;
        let keyboard_width = (width * 0.56).clamp(450.0, 900.0).min(width - gap - 320.0);
        let (bounds, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
        let left = egui::Rect::from_min_size(bounds.min, egui::vec2(keyboard_width, height));
        let right = egui::Rect::from_min_max(egui::pos2(left.right() + gap, bounds.top()), bounds.max);
        ui.scope_builder(egui::UiBuilder::new().id_salt("keyboard-pane").max_rect(left), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(left));
            egui::ScrollArea::vertical().id_salt("keyboard-drawing").auto_shrink([false, false]).show(ui, |ui| {
                card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        if heat {
                            let heading = {
                                let label = if mods == 0 { tr::all_combinations().to_string() } else { tr::modifier_plus_key(&mod_symbols(mods).join("")) };
                                tr::presses_on_keys(&label, &crate::theme::num(grid.total_presses as usize), &grid.presses.len())
                            };
                            ui.label(semi(heading).color(t.text));
                            ui.add_space(10.0);
                            ui.label(RichText::new(tr::fewer()).color(t.muted).size(12.0));
                            for level in [0.0, 0.25, 0.5, 0.75, 1.0] {
                                let (fill, line) = crate::use_tab::heat_colors(t, level);
                                let (r, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                                ui.painter().rect(r, 4.0, fill, Stroke::new(1.0, line), egui::StrokeKind::Inside);
                            }
                            ui.label(RichText::new(tr::more_presses()).color(t.muted).size(12.0));
                            if mods == 0 {
                                ui.add_space(8.0);
                                ui.label(RichText::new(tr::inspect_combination()).color(t.muted).size(12.0));
                            }
                        }
                        if !heat {
                            let heading = {
                                let label = if mods == 0 { tr::plain_keys().to_string() } else { tr::modifier_plus_key(&mod_symbols(mods).join("")) };
                                tr::keys_in_use(&label, &grid.on_key.len())
                            };
                            ui.label(semi(heading).color(t.text));
                            ui.add_space(10.0);
                        }
                    });
                    ui.add_space(8.0);

                    // The keyboard, centred in the card.
                    let gap = 5.0;
                    let unit = (ui.available_width() / ROW_UNITS).min(60.0);
                    let pad = ((ui.available_width() - unit * ROW_UNITS) / 2.0).max(0.0);
                    let row_gaps = 5.0 * ui.spacing().item_spacing.y;
                    let room = height - (ui.cursor().top() - left.top()) - 14.0 - row_gaps;
                    let key_h = (unit * 0.9).round().max(36.0).min((room / 6.0).floor().max(22.0));
                    let compact = unit < 36.0 || key_h < 36.0;
                    for row in &grid.key_rows {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            if pad > 0.0 {
                                ui.add_space(pad - gap);
                            }
                            for (label, name, w) in row {
                                let label = label.as_str();
                                let name = name.as_str();
                                let size = egui::vec2(unit * *w - gap, key_h);
                                let (rect, resp) = ui.allocate_exact_size(size, egui::Sense::click());
                                // Room for the selection ring outside the key. Keys sit 5 points apart.
                                let painter = ui.painter_at(rect.expand(4.0));
                                let face = egui::Rect::from_min_max(rect.min, rect.max - egui::vec2(0.0, 1.5));
                                if let Some(bit) = modifier_bit(name) {
                                    let on = mods & bit != 0;
                                    resp.widget_info(|| {
                                        let mod_name = tr::modifier(&crate::keys::mod_words(bit));
                                        egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), on, mod_name)
                                    });
                                    let color = match bit {
                                        CTRL => t.ctrl,
                                        OPT => t.opt,
                                        SHIFT => t.shift,
                                        CMD => t.cmd,
                                        _ => t.fnk,
                                    };
                                    let (fill, line) = if on { (t.tint(color, 0.3), color) } else { (t.keycap, t.key_line) };
                                    painter.rect_filled(face.translate(egui::vec2(0.0, 1.5)), 7.0, t.keycap_edge);
                                    painter.rect(face, 7.0, fill, Stroke::new(if on { 1.5 } else { 1.0 }, line), egui::StrokeKind::Inside);
                                    let fg = if on { t.text } else if resp.hovered() { color } else { t.muted };
                                    painter.text(face.center(), egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(15.0), fg);
                                    if resp.has_focus() {
                                        key_focus_ring(&painter, face, t);
                                    }
                                    if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                        self.locked ^= bit;
                                        self.selected = None;
                                    }
                                    continue;
                                }
                                let users = grid.on_key.get(name).map(Vec::as_slice).unwrap_or(&[]);
                                let owners_len = grid.owner_count.get(name).copied().unwrap_or(0);
                                let usage = if users.is_empty() {
                                    Use::Free
                                } else {
                                    match grid.kind_by_key.get(name) {
                                        Some(Kind::Clash) => Use::Clash,
                                        Some(Kind::Blocks) => Use::Blocks,
                                        Some(Kind::Shared) | Some(Kind::SameModifier) => Use::Shared,
                                        _ => Use::Apps(owners_len),
                                    }
                                };
                                let pressed = grid.presses.get(name).copied().unwrap_or(0);
                                let (fill, line) = if heat { crate::use_tab::heat_colors(t, crate::use_tab::heat_level(pressed, most)) } else { key_colors(t, usage) };
                                let selected = self.selected.as_deref() == Some(name);
                                resp.widget_info(|| {
                                    let status = match usage {
                                        Use::Free => tr::free(),
                                        Use::Apps(_) => tr::used_inside_app(),
                                        Use::Shared => tr::shared_status(),
                                        Use::Blocks => tr::blocked_status(),
                                        Use::Clash => tr::clash_status(),
                                    };
                                    let trig = Trigger::Combo { mods, key: name.to_string() };
                                    let accessible = tr::key_summary(&crate::keys::spoken_trigger(&trig), &owners_len, &status, &pressed);
                                    egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, accessible)
                                });
                                // Preserve the status outline when drawing hover, selection, and focus.
                                let width = if resp.hovered() { 2.0 } else { 1.0 };
                                painter.rect_filled(face.translate(egui::vec2(0.0, 1.5)), 7.0, t.keycap_edge);
                                painter.rect(face, 7.0, fill, Stroke::new(width, line), egui::StrokeKind::Inside);
                                if selected {
                                    // A 1-point gap keeps the ring apart from the status outline.
                                    painter.rect_stroke(face.expand(1.0), 8.0, Stroke::new(2.0, t.text), egui::StrokeKind::Outside);
                                }
                                let fg = if (heat && pressed == 0) || (!heat && usage == Use::Free) { t.muted } else { t.text };
                                // Symbols such as ⇥ and ↩ come from a fallback font that draws them small.
                                let label_size = if label.is_ascii() { 13.5 } else { 16.0 };
                                if compact {
                                    painter.text(face.center(), egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(label_size), fg);
                                } else {
                                    painter.text(face.left_top() + egui::vec2(7.0, 5.0), egui::Align2::LEFT_TOP, label, egui::FontId::proportional(label_size), fg);
                                }
                                // The small number: presses in the Use colors, apps in the Status colors.
                                // It uses the label color: text2 drops under 4.5:1 on the strongest fills.
                                let small = if heat { pressed as usize } else { owners_len };
                                if small > 0 && !compact {
                                    painter.text(
                                        face.right_bottom() - egui::vec2(7.0, 5.0),
                                        egui::Align2::RIGHT_BOTTOM,
                                        crate::theme::num(small),
                                        egui::FontId::proportional(11.0),
                                        fg,
                                    );
                                }
                                // Drawn last, so the key face does not cover it.
                                if resp.has_focus() {
                                    key_focus_ring(&painter, face, t);
                                }
                                let resp = resp.on_hover_ui(|ui| {
                                    ui.label(semi(format!("{}{}", mod_symbols(mods).join(""), key_symbol(name))));
                                    if heat {
                                        let p_label = tr::presses(&crate::theme::num(pressed as usize));
                                        ui.label(p_label);
                                        if mods == 0
                                            && let Some(used) = used_report.as_deref()
                                        {
                                            // The combinations with this key, most pressed first.
                                            let mut combos: Vec<(&Trigger, u32)> = used
                                                .by_trigger
                                                .iter()
                                                .filter(|(tr, _)| matches!(tr, Trigger::Combo { key, .. } if key == name))
                                                .map(|(tr, n)| (tr, *n))
                                                .collect();
                                            combos.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
                                            for (tr, n) in combos.into_iter().take(6) {
                                                ui.label(format!("{}  {n}", crate::keys::trigger_text(tr)));
                                            }
                                            return;
                                        }
                                    }
                                    if users.is_empty() {
                                        ui.label(tr::free_description());
                                    }
                                    for &idx in users.iter().take(10) {
                                        let s = &list[idx];
                                        ui.label(format!("{} — {}", s.app, s.display_action()));
                                    }
                                    if users.len() > 10 {
                                        let more = tr::more(&users.len() - 10);
                                        ui.label(more);
                                    }
                                });
                                if resp.clicked() {
                                    if selected {
                                        self.selected = None;
                                    } else {
                                        let click_mods = ui.input(|i| i.events.iter().rev().find_map(|event| {
                                            if let egui::Event::PointerButton { button: egui::PointerButton::Primary, pressed: false, modifiers, .. } = event {
                                                Some(input_modifiers(*modifiers))
                                            } else {
                                                None
                                            }
                                        })).unwrap_or(held);
                                        self.select_key(name.to_string(), self.locked | click_mods | (mods & FN));
                                    }
                                    ui.ctx().request_repaint();
                                }
                            }
                        });
                    }

                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        for (u, name) in if heat { Vec::new() } else { vec![
                            (Use::Free, tr::free()),
                            (Use::Apps(2), tr::inside_app()),
                            (Use::Shared, tr::shared_description()),
                            (Use::Blocks, tr::global_description()),
                            (Use::Clash, tr::clash_label()),
                        ] } {
                            let (fill, line) = key_colors(t, u);
                            let galley = ui.painter().layout_no_wrap(
                                name.to_owned(),
                                egui::FontId::proportional(12.0),
                                t.muted,
                            );
                            let swatch: f32 = 14.0;
                            let gap: f32 = 6.0;
                            let height = swatch.max(galley.size().y);
                            let (rect, resp) = ui.allocate_exact_size(
                                egui::vec2(swatch + gap + galley.size().x, height),
                                egui::Sense::hover(),
                            );
                            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, name));
                            if ui.is_rect_visible(rect) {
                                let p = ui.painter();
                                let swatch_rect = egui::Rect::from_min_size(
                                    egui::pos2(rect.left(), rect.center().y - swatch * 0.5),
                                    egui::vec2(swatch, swatch),
                                );
                                p.rect(swatch_rect, 4.0, fill, Stroke::new(1.0, line), egui::StrokeKind::Inside);
                                p.galley(
                                    egui::pos2(swatch_rect.right() + gap, rect.center().y - galley.size().y * 0.5),
                                    galley,
                                    t.muted,
                                );
                            }
                        }
                    });

                    // Modifier used by itself (double-tap / hold), for the held modifier.
                    if !grid.solo.is_empty() {
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new(tr::by_itself()).color(t.muted).size(12.5));
                            for &idx in &grid.solo {
                                let s = &list[idx];
                                keycaps(ui, &s.trigger, 11.0);
                                ui.label(RichText::new(format!("{} — {}", s.app, s.display_action())).color(t.text2).size(12.5));
                                ui.add_space(10.0);
                            }
                        });
                    }
                });
            });
        });
        let mut action = None;
        ui.scope_builder(egui::UiBuilder::new().id_salt("shortcut-pane").max_rect(right), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(right));
            action = self.show_matches(ui, mods, &grid.on_key, list, active_conflicts, apps, sandbox_cache, scan_gen);
        });
        self.grid_cache = Some(grid);
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(if held != 0 { 60 } else { 250 }));
        action
    }

    #[allow(clippy::too_many_arguments)]
    fn show_matches(
        &mut self,
        ui: &mut egui::Ui,
        mods: u8,
        on_key: &HashMap<String, Vec<usize>>,
        list: &[Shortcut],
        conflicts: &[Conflict],
        apps: &[AppInfo],
        sandbox_cache: &RefCell<HashMap<String, bool>>,
        scan_gen: u64,
    ) -> Option<KeyboardAction> {
        let t = th();
        let mut action = None;
        let fav_gen = if self.starred_only { crate::favorites::generation() } else { 0 };
        let matches_key = KeyboardMatchesKey {
            scan_gen,
            list_ptr: list.as_ptr() as usize,
            list_len: list.len(),
            apps_ptr: apps.as_ptr() as usize,
            apps_len: apps.len(),
            mods,
            selected: self.selected.clone(),
            starred_only: self.starred_only,
            fav_gen,
            lang: crate::i18n::lang(),
        };
        if self.matches_cache.as_ref().is_none_or(|c| {
            c.key != matches_key || !crate::remap::omniwm_luau_states_fresh(&c.omniwm_luau_states)
        }) {
            let menus = crate::remap::MenuAccess::with_cache(apps, sandbox_cache);
            let mut by_app: BTreeMap<String, Vec<usize>> = BTreeMap::new();
            for (k, v) in on_key {
                if self.selected.as_deref().is_some_and(|sel| sel != k) {
                    continue;
                }
                for &idx in v {
                    by_app.entry(list[idx].app.clone()).or_default().push(idx);
                }
            }
            let omniwm_luau_states = crate::remap::omniwm_luau_states(
                by_app.values().flat_map(|indices| indices.iter().map(|&idx| &list[idx])),
            );
            let mut total_count = 0usize;
            let groups = by_app
                .into_iter()
                .map(|(app, mut indices)| {
                    indices.sort_by(|&a, &b| list[a].trigger.cmp(&list[b].trigger).then_with(|| list[a].action.cmp(&list[b].action)));
                    let bundle = indices.iter().find_map(|&i| list[i].bundle.clone());
                    let items: Vec<(usize, bool)> = indices
                        .into_iter()
                        .map(|i| (i, crate::remap::writer_for(&list[i], &menus).is_ok()))
                        .collect();
                    total_count += items.len();
                    AppMatchGroup { app, bundle, items }
                })
                .collect();
            self.matches_cache = Some(KeyboardMatchesCache {
                key: matches_key,
                omniwm_luau_states,
                groups,
                total_count,
            });
        }
        let matches = self.matches_cache.take().unwrap();
        let title = match &self.selected {
            Some(k) => {
                tr::apps_using(&mod_symbols(mods).join(""), &key_symbol(k))
            }
            None => {
                if mods == 0 { tr::all_plain_key_shortcuts().to_string() } else { tr::modifier_shortcuts(&mod_symbols(mods).join("")) }
            }
        };
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(semi(title).size(15.0).color(t.text));
                if self.selected.is_some() && ui.small_button(tr::show_all_keys()).clicked() {
                    self.selected = None;
                }
            });
            let count_text = tr::shortcut_app_counts(&crate::theme::num(matches.total_count), &matches.groups.len());
            ui.label(RichText::new(count_text).size(12.5).color(t.muted));
            ui.add_space(8.0);
            let filter = (mods, self.selected.clone(), self.starred_only);
            egui::ScrollArea::vertical()
                .id_salt(("keyboard-shortcuts", filter))
                .auto_shrink([false, false])
                .min_scrolled_height(0.0)
                .max_height(ui.available_height())
                .show(ui, |ui| {
                    if matches.groups.is_empty() {
                        if let Some(sel) = self.selected.clone()
                            && mods != 0
                            && !self.starred_only
                        {
                            let candidate = Trigger::combo(mods, sel);
                            let safe_destination = crate::remap_ui::is_safe_remap_trigger(&candidate).is_ok();
                            if safe_destination {
                                ui.horizontal_wrapped(|ui| {
                                    pill(ui, tr::free_everywhere(), t.good);
                                    keycaps(ui, &candidate, 11.5);
                                });
                                ui.add_space(4.0);
                            }
                            let targets: Vec<(Shortcut, Kind)> = if safe_destination {
                                match &self.free_remap_cache {
                                    Some((g, trig, luau_states, cached))
                                        if *g == scan_gen
                                            && trig == &candidate
                                            && crate::remap::omniwm_luau_states_fresh(luau_states) =>
                                    {
                                        cached.clone()
                                    }
                                    _ => {
                                        let luau_states = crate::remap::omniwm_luau_states(
                                            conflicts
                                                .iter()
                                                .flat_map(|c| c.members.iter().filter_map(|&i| list.get(i))),
                                        );
                                        let computed = crate::remap_ui::active_remappable_conflicts(
                                            conflicts,
                                            list,
                                            apps,
                                            sandbox_cache,
                                            &candidate,
                                            5,
                                        );
                                        self.free_remap_cache = Some((scan_gen, candidate.clone(), luau_states, computed.clone()));
                                        computed
                                    }
                                }
                            } else {
                                Vec::new()
                            };
                            if !targets.is_empty() {
                                let heading = tr::resolve_with(&trigger_text(&candidate));
                                ui.label(semi(heading).size(13.0).color(t.text));
                                ui.add_space(4.0);
                                for (s, ckind) in targets {
                                    ui.horizontal_wrapped(|ui| {
                                        pill(ui, ckind.title(), t.kind(ckind));
                                        ui.label(medium(&s.app).size(12.5).color(t.text));
                                        ui.label(RichText::new(s.display_action()).size(12.5).color(t.text2));
                                        let remap_btn = ui
                                            .small_button(tr::remap_here())
                                            .on_hover_text(tr::preview_free_key());
                                        ui.ctx().accesskit_node_builder(remap_btn.id, |n| {
                                            n.set_label(tr::remap_action_to(&s.app, s.display_action(), &trigger_text(&candidate)));
                                        });
                                        if remap_btn.clicked() {
                                            action = Some(KeyboardAction::RemapToFree {
                                                target: s.clone(),
                                                candidate: candidate.clone(),
                                            });
                                        }
                                    });
                                    ui.add_space(2.0);
                                }
                            } else {
                                ui.label(
                                    RichText::new(tr::unused_combination())
                                    .color(t.muted),
                                );
                            }
                        } else {
                            ui.label(
                                RichText::new(tr::no_key_matches())
                                .color(t.muted),
                            );
                        }
                    }
                    for group in &matches.groups {
                        ui.horizontal(|ui| {
                            crate::icons::show(ui, group.bundle.as_deref(), &group.app, 16.0);
                            ui.label(overline(&group.app));
                        });
                        for &(idx, can_remap) in &group.items {
                            let s = &list[idx];
                            ui.horizontal_wrapped(|ui| {
                                crate::panel::star_button(ui, s);
                                keycaps(ui, &s.trigger, 11.0);
                                let global = s.scope == Scope::Global;
                                let text = if global { medium(s.display_action()).color(t.blocks) } else { RichText::new(s.display_action()).color(t.text) };
                                ui.add(egui::Label::new(text.size(13.0)).wrap())
                                    .on_hover_ui(|ui| {
                                        ui.label(format!("{} · {}", if global { tr::system_wide() } else { tr::only_here() }, s.display_detail()));
                                    });
                                if can_remap {
                                    let remap_btn = ui
                                        .small_button(tr::remap())
                                        .on_hover_text(tr::preview_remap());
                                    ui.ctx().accesskit_node_builder(remap_btn.id, |n| {
                                        n.set_label(tr::remap_action(&s.app, s.display_action()));
                                    });
                                    if remap_btn.clicked() {
                                        action = Some(KeyboardAction::Remap(s.clone()));
                                    }
                                }
                            });
                        }
                        ui.add_space(12.0);
                    }
                });
        });
        self.matches_cache = Some(matches);
        action
    }
}

/// Modifiers select the map's contents. They must not turn its wheel events into zoom or horizontal scrolling.
fn prepare_scroll(input: &mut egui::RawInput) {
    for event in &mut input.events {
        if let egui::Event::MouseWheel { modifiers, delta, .. } = event {
            // macOS can already put Shift-scroll on the horizontal axis.
            *delta = egui::vec2(0.0, delta.x + delta.y);
            *modifiers = egui::Modifiers::NONE;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_hover_and_focus_keep_the_status_outline_visible() {
        use egui::accesskit::{Action, ActionRequest, NodeId, TreeId};

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut map = KeyboardMap { selected: Some("F1".into()), ..Default::default() };
        let mut use_view = crate::use_tab::UseView::default();
        let list = [Shortcut::new("Test", "Action", Trigger::combo(0, "F1"), crate::model::Scope::App, crate::model::Origin::MenuFile)];
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1240.0, 820.0))), ..Default::default() };
        let mut draw = |events| {
            let mut output = ctx.run_ui(egui::RawInput { events, ..input.clone() }, |ui| {
                egui::CentralPanel::default().show(ui, |ui| map.show(ui, &list, &[], &mut use_view, &Default::default()));
            });
            output.textures_delta.clear();
            output
        };
        draw(vec![]);
        let resting = draw(vec![]);
        let nodes = &resting.platform_output.accesskit_update.as_ref().unwrap().nodes;
        let (key_id, _) = nodes.iter().find(|(_, node)| {
            node.label().is_some_and(|label| label.contains("f1: used inside an app"))
        }).expect("the shortcut key is exposed to accessibility tools");
        let (modifier_id, modifier) = nodes.iter().find(|(_, node)| {
            node.label() == Some("Command modifier")
        }).expect("the Command key is exposed to accessibility tools");
        let (key_id, modifier_id) = (*key_id, *modifier_id);
        let focus = |target_node: NodeId| egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus,
            target_tree: TreeId::ROOT,
            target_node,
            data: None,
        });
        let modifier = modifier.bounds().unwrap();
        let modifier_center = egui::pos2((modifier.x0 + modifier.x1) as f32 / 2.0, (modifier.y0 + modifier.y1) as f32 / 2.0);
        let rects = |output: egui::FullOutput| -> Vec<_> {
            output.shapes.into_iter().filter_map(|shape| {
                if let egui::epaint::Shape::Rect(rect) = shape.shape { Some(rect) } else { None }
            }).collect()
        };
        // Another test can change the process-wide theme, so match the palette used in each frame.
        let is_status = |rect: &&egui::epaint::RectShape| {
            [&crate::theme::DARK, &crate::theme::LIGHT].into_iter()
                .any(|t| (rect.fill, rect.stroke.color) == key_colors(t, Use::Apps(1)))
        };
        let resting = rects(resting);
        let key = resting.iter().find(is_status).expect("F1 has a status outline");
        assert_eq!(key.stroke.width, 1.0);
        draw(vec![egui::Event::PointerMoved(key.rect.center())]);
        let active = draw(vec![focus(key_id)]);
        assert_eq!(active.platform_output.accesskit_update.as_ref().unwrap().focus, key_id);
        let active = rects(active);
        let key = active.iter().find(is_status).expect("hover keeps the F1 status color");
        assert_eq!(key.stroke.width, 2.0);
        let has_text_color = |rect: &egui::epaint::RectShape| {
            rect.stroke.color == crate::theme::DARK.text || rect.stroke.color == crate::theme::LIGHT.text
        };
        assert!(active.iter().any(|rect| {
            has_text_color(rect) && rect.stroke_kind == egui::StrokeKind::Outside && rect.rect == key.rect.expand(1.0)
        }), "selection has a ring outside the status outline");
        assert!(active.iter().any(|rect| {
            has_text_color(rect) && rect.stroke_kind == egui::StrokeKind::Inside
                && rect.rect.center() == key.rect.center() && rect.rect.left() > key.rect.left() + key.stroke.width
        }), "focus has a ring inside and separate from the hovered outline");

        let modifier_focused = draw(vec![focus(modifier_id)]);
        assert_eq!(modifier_focused.platform_output.accesskit_update.as_ref().unwrap().focus, modifier_id);
        assert!(rects(modifier_focused).iter().any(|rect| {
            has_text_color(rect) && rect.stroke_kind == egui::StrokeKind::Inside
                && rect.rect.contains(modifier_center)
        }), "the modifier also draws a visible focus ring");
    }

    #[test]
    fn key_outlines_and_labels_have_contrast() {
        use crate::theme::{DARK, LIGHT, contrast};
        for t in [&DARK, &LIGHT] {
            for u in [Use::Free, Use::Apps(1), Use::Apps(3), Use::Apps(5), Use::Shared, Use::Blocks, Use::Clash] {
                let (fill, line) = key_colors(t, u);
                let c = contrast(line, t.card);
                assert!(c >= 3.0, "{u:?} outline on the card (dark={}) has contrast {c:.2}", t.dark);
                let c = contrast(line, fill);
                assert!(c >= 3.0, "{u:?} outline on its fill (dark={}) has contrast {c:.2}", t.dark);
                // The key label and its small count share this color.
                let label = if u == Use::Free { t.muted } else { t.text };
                let c = contrast(label, fill);
                assert!(c >= 4.5, "{u:?} key label (dark={}) has contrast {c:.2}", t.dark);
                // Selection and focus rings use the text color.
                let c = contrast(t.text, t.card).min(contrast(t.text, fill));
                assert!(c >= 3.0, "{u:?} selection ring (dark={}) has contrast {c:.2}", t.dark);
            }
        }
    }

    fn text_rect(output: &egui::FullOutput, text: &str) -> egui::Rect {
        output.shapes.iter().find_map(|shape| {
            if let egui::epaint::Shape::Text(shape) = &shape.shape {
                if shape.galley.text() == text {
                    return Some(shape.galley.rect.translate(shape.pos.to_vec2()));
                }
            }
            None
        }).unwrap_or_else(|| panic!("Missing rendered text: {text}"))
    }

    fn key_event(key: egui::Key, modifiers: egui::Modifiers, pressed: bool) -> egui::Event {
        egui::Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers }
    }

    #[test]
    fn clicking_g_while_holding_modifiers_retains_the_complete_shortcut() {
        for release_with_click in [false, true] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut map = KeyboardMap::default();
            let modifiers = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
            let mut list: Vec<_> = (0..29).map(|i| Shortcut::new(&format!("App {i:02}"), "Selected G action", Trigger::combo(CMD | SHIFT, "G"), Scope::App, Origin::MenuFile)).collect();
            list.push(Shortcut::new("Plain G app", "Plain G action", Trigger::combo(0, "G"), Scope::App, Origin::MenuFile));
            fn draw(ctx: &egui::Context, map: &mut KeyboardMap, list: &[Shortcut], events: Vec<egui::Event>, held: u8) -> egui::FullOutput {
                let mut input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1240.0, 620.0))), events, ..Default::default() };
                map.handle_input(&mut input, held);
                let mut output = ctx.run_ui(input, |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        map.show(ui, list, &[], &mut Default::default(), &Default::default());
                    });
                });
                output.textures_delta.clear();
                output
            }
            draw(&ctx, &mut map, &list, vec![egui::Event::ModifiersChanged(modifiers)], CMD | SHIFT);
            let before = draw(&ctx, &mut map, &list, vec![], CMD | SHIFT);
            let pointer = text_rect(&before, "G").center();
            draw(&ctx, &mut map, &list, vec![egui::Event::PointerMoved(pointer)], CMD | SHIFT);
            draw(&ctx, &mut map, &list, vec![egui::Event::PointerButton { pos: pointer, button: egui::PointerButton::Primary, pressed: true, modifiers }], CMD | SHIFT);
            let mut released = vec![egui::Event::PointerButton { pos: pointer, button: egui::PointerButton::Primary, pressed: false, modifiers }];
            if release_with_click {
                released.push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
            }
            draw(&ctx, &mut map, &list, released, if release_with_click { 0 } else { CMD | SHIFT });
            assert_eq!(map.selected.as_deref(), Some("G"));
            assert_eq!(map.locked, CMD | SHIFT, "Clicking G selected the key but did not retain its modifiers");
            if !release_with_click {
                draw(&ctx, &mut map, &list, vec![
                    key_event(egui::Key::ShiftLeft, egui::Modifiers::COMMAND, false),
                    egui::Event::ModifiersChanged(egui::Modifiers::COMMAND),
                ], CMD);
                draw(&ctx, &mut map, &list, vec![
                    key_event(egui::Key::SuperLeft, egui::Modifiers::NONE, false),
                    egui::Event::ModifiersChanged(egui::Modifiers::NONE),
                ], 0);
            }
            let after = draw(&ctx, &mut map, &list, vec![], 0);
            text_rect(&after, "Apps using ⇧⌘G");
            text_rect(&after, "29 shortcuts · 29 apps");
            let update = after.platform_output.accesskit_update.unwrap();
            for modifier in ["Command modifier", "Shift modifier"] {
                let nodes: Vec<_> = update.nodes.iter().map(|(_, n)| n).filter(|n| n.label() == Some(modifier)).collect();
                assert!(!nodes.is_empty(), "Missing {modifier}");
                assert!(nodes.iter().all(|n| n.toggled() == Some(egui::accesskit::Toggled::True)), "The keyboard lost its {modifier} highlight");
            }
        }
    }

    #[test]
    fn modifier_keys_never_become_the_selected_shortcut_key() {
        for key in [egui::Key::ShiftLeft, egui::Key::ShiftRight, egui::Key::ControlLeft, egui::Key::ControlRight, egui::Key::AltLeft, egui::Key::AltRight, egui::Key::SuperLeft, egui::Key::SuperRight, egui::Key::Fn] {
            let mut map = KeyboardMap { locked: CMD | SHIFT, selected: Some("A".into()), ..Default::default() };
            let mut input = egui::RawInput { events: vec![key_event(key, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, true)], ..Default::default() };
            map.handle_input(&mut input, CMD | SHIFT);
            assert_eq!(map.selected, None, "{key:?} became a shortcut key");
            assert_eq!(map.locked, 0, "A new modifier press must replace the previous captured modifiers");
        }
    }

    #[test]
    fn a_new_modifier_chord_shows_all_keys_after_a_completed_shortcut() {
        let modifiers = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
        let mut map = KeyboardMap::default();
        let mut input = egui::RawInput { events: vec![
            egui::Event::ModifiersChanged(modifiers),
            key_event(egui::Key::A, modifiers, true),
            key_event(egui::Key::A, modifiers, false),
            egui::Event::ModifiersChanged(egui::Modifiers::COMMAND),
            egui::Event::ModifiersChanged(egui::Modifiers::NONE),
        ], ..Default::default() };
        map.handle_input(&mut input, 0);
        assert_eq!(map.selected.as_deref(), Some("A"), "Release must retain a completed shortcut");
        input.events = vec![
            egui::Event::ModifiersChanged(egui::Modifiers::COMMAND),
            key_event(egui::Key::SuperLeft, egui::Modifiers::COMMAND, true),
            key_event(egui::Key::ShiftLeft, modifiers, true),
            egui::Event::ModifiersChanged(modifiers),
        ];
        map.handle_input(&mut input, CMD | SHIFT);
        assert_eq!(map.selected, None, "Holding modifiers must return to all matching keys");
        assert_eq!(map.locked, 0);
        let ctx = egui::Context::default();
        let list = [
            Shortcut::new("Test", "Action on A", Trigger::combo(CMD | SHIFT, "A"), Scope::App, Origin::MenuFile),
            Shortcut::new("Test", "Action on B", Trigger::combo(CMD | SHIFT, "B"), Scope::App, Origin::MenuFile),
        ];
        input.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1240.0, 620.0)));
        for _ in 0..2 {
            let mut output = ctx.run_ui(input.clone(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    map.show(ui, &list, &[], &mut Default::default(), &Default::default());
                });
            });
            output.textures_delta.clear();
            text_rect(&output, "All ⇧⌘ shortcuts");
            text_rect(&output, "2 shortcuts · 1 apps");
            text_rect(&output, "Action on A");
            text_rect(&output, "Action on B");
        }
    }

    #[test]
    fn a_complete_shortcut_keeps_all_seventeen_matches_after_release() {
        let mut map = KeyboardMap::default();
        let modifiers = egui::Modifiers::COMMAND | egui::Modifiers::SHIFT;
        let mut input = egui::RawInput { events: vec![egui::Event::ModifiersChanged(modifiers), key_event(egui::Key::A, modifiers, true)], ..Default::default() };
        map.handle_input(&mut input, CMD | SHIFT);
        assert_eq!(map.locked, CMD | SHIFT);
        assert_eq!(map.selected.as_deref(), Some("A"));
        assert!(!input.events.iter().any(|e| matches!(e, egui::Event::Key { pressed: true, .. })), "The shortcut must select the map instead of activating an egui command");
        input.events = vec![key_event(egui::Key::A, modifiers, false), egui::Event::ModifiersChanged(egui::Modifiers::NONE)];
        map.handle_input(&mut input, 0);
        assert_eq!(map.locked, CMD | SHIFT);
        assert_eq!(map.selected.as_deref(), Some("A"));

        let mut list: Vec<_> = (0..17).map(|i| Shortcut::new(&format!("App {i:02}"), "Selected action", Trigger::combo(CMD | SHIFT, "A"), Scope::App, Origin::MenuFile)).collect();
        list.extend([
            Shortcut::new("Other key", "Wrong key", Trigger::combo(CMD | SHIFT, "B"), Scope::App, Origin::MenuFile),
            Shortcut::new("Other modifiers", "Wrong modifiers", Trigger::combo(CMD, "A"), Scope::App, Origin::MenuFile),
        ]);
        let ctx = egui::Context::default();
        for _ in 0..2 {
            let mut output = ctx.run_ui(egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1240.0, 620.0))), ..Default::default() }, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    map.show(ui, &list, &[], &mut Default::default(), &Default::default());
                });
            });
            output.textures_delta.clear();
            text_rect(&output, "Apps using ⇧⌘A");
            text_rect(&output, "17 shortcuts · 17 apps");
        }
    }

    #[test]
    fn another_physical_shortcut_replaces_the_previous_modifiers() {
        let mut map = KeyboardMap { locked: CMD | SHIFT, selected: Some("A".into()), ..Default::default() };
        let mut input = egui::RawInput { events: vec![key_event(egui::Key::B, egui::Modifiers::COMMAND, true)], ..Default::default() };
        map.handle_input(&mut input, CMD);
        assert_eq!(map.locked, CMD);
        assert_eq!(map.selected.as_deref(), Some("B"));
        // Clicked modifiers can also be completed by a plain character key.
        input.events = vec![key_event(egui::Key::A, egui::Modifiers::NONE, true)];
        map.handle_input(&mut input, 0);
        assert_eq!(map.locked, CMD);
        assert_eq!(map.selected.as_deref(), Some("A"));
    }

    #[test]
    fn unmodified_navigation_keeps_working_and_escape_clears_the_key() {
        let mut map = KeyboardMap { locked: CMD | SHIFT, selected: Some("A".into()), ..Default::default() };
        let mut input = egui::RawInput { events: vec![key_event(egui::Key::Tab, egui::Modifiers::NONE, true), key_event(egui::Key::Space, egui::Modifiers::NONE, true)], ..Default::default() };
        map.handle_input(&mut input, 0);
        assert_eq!(input.events.len(), 2);
        assert_eq!(map.selected.as_deref(), Some("A"));
        input.events = vec![key_event(egui::Key::Escape, egui::Modifiers::NONE, true)];
        map.handle_input(&mut input, 0);
        assert_eq!(map.selected, None);
        assert_eq!(map.locked, CMD | SHIFT);
    }

    #[test]
    fn modifiers_scroll_the_shortcuts_without_moving_the_keyboard_or_zooming() {
        for size in [egui::vec2(1240.0, 620.0), egui::vec2(900.0, 360.0)] {
            for modifiers in [egui::Modifiers::COMMAND, egui::Modifiers::SHIFT, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT] {
                let ctx = egui::Context::default();
                let mut map = KeyboardMap { locked: CMD | SHIFT, ..Default::default() };
                let list: Vec<_> = (0..100).map(|i| Shortcut::new("Test app", &format!("Action {i:03}"), Trigger::combo(CMD | SHIFT, "A"), Scope::App, Origin::MenuFile)).collect();
                let mut time = 0.0;
                let mut draw = |mut events: Vec<egui::Event>| {
                    time += 0.02;
                    events.insert(0, egui::Event::ModifiersChanged(modifiers));
                    let mut input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)), time: Some(time), events, ..Default::default() };
                    prepare_scroll(&mut input);
                    let mut output = ctx.run_ui(input, |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            map.show(ui, &list, &[], &mut Default::default(), &Default::default());
                        });
                    });
                    output.textures_delta.clear();
                    output
                };
                // Let egui establish hover regions before delivering a wheel event.
                draw(vec![]);
                let before = draw(vec![]);
                let keyboard = text_rect(&before, "esc");
                let action = text_rect(&before, "Action 005");
                let title = text_rect(&before, "All ⇧⌘ shortcuts");
                assert!(action.left() > keyboard.right());
                assert!(action.right() <= size.x, "Shortcut row exceeded the pane");
                assert!(text_rect(&before, "space").bottom() <= size.y, "The keyboard bottom row left the viewport");
                let pointer = action.center();
                draw(vec![egui::Event::PointerMoved(pointer)]);
                draw(vec![egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    // macOS can swap axes before egui sees Shift-scroll.
                    delta: if modifiers.shift { egui::vec2(-60.0, 0.0) } else { egui::vec2(0.0, -60.0) },
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                    modifiers,
                }]);
                let after = draw(vec![]);
                assert!(text_rect(&after, "Action 005").top() < action.top(), "The shortcut list did not scroll with {modifiers:?}");
                assert_eq!(text_rect(&after, "esc"), keyboard, "Scrolling moved the keyboard");
                assert_eq!(text_rect(&after, "All ⇧⌘ shortcuts"), title, "Scrolling moved the list heading");
                ctx.input(|i| {
                    assert_eq!(i.zoom_delta(), 1.0);
                    assert_eq!(i.modifiers, modifiers, "Modifier selection must remain available");
                });
                assert_eq!(ctx.zoom_factor(), 1.0);
            }
        }
    }

    #[test]
    fn free_key_selection_offers_one_click_remap_for_active_conflicts() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("aerospace.toml");
        std::fs::write(&cfg, "[mode.main.binding]\nalt-h = 'focus left'\n").unwrap();

        let aero = Shortcut::new("AeroSpace", "focus left", Trigger::combo(OPT, "H"), Scope::Global, Origin::ConfigFile)
            .bundle(Some(crate::remap::AEROSPACE))
            .detail(format!("{} · [mode.main.binding] alt-h", cfg.display()));
        let other = Shortcut::new("Raycast", "Hide", Trigger::combo(OPT, "H"), Scope::Global, Origin::AppSettings)
            .bundle(Some("com.raycast.macos"));
        let list = [aero, other];
        let conflicts = crate::conflicts::for_view(&list, false, &std::collections::HashSet::new(), false);
        let cache = RefCell::new(HashMap::new());
        let mut map = KeyboardMap { locked: OPT, selected: Some("J".into()), ..Default::default() };

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1240.0, 620.0));

        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = map.show_with_remap(ui, &list, &conflicts, &conflicts, &[], &cache, 1, &mut Default::default());
            });
        });
        out.textures_delta.clear();
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        let (btn_id, _) = nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Remap AeroSpace: focus left to ⌥J"))
            .expect("Accessible Remap here button for free key");

        let click = egui::accesskit::ActionRequest {
            action: egui::accesskit::Action::Click,
            target_tree: egui::accesskit::TreeId::ROOT,
            target_node: *btn_id,
            data: None,
        };
        let mut got = None;
        let mut out2 = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), events: vec![egui::Event::AccessKitActionRequest(click)], ..Default::default() },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    got = map.show_with_remap(ui, &list, &conflicts, &conflicts, &[], &cache, 1, &mut Default::default());
                });
            },
        );
        out2.textures_delta.clear();
        match got {
            Some(KeyboardAction::RemapToFree { target, candidate }) => {
                assert_eq!(target.app, "AeroSpace");
                assert_eq!(target.action, "focus left");
                assert_eq!(candidate, Trigger::combo(OPT, "J"));
            }
            other => panic!("Expected RemapToFree action, got {:?}", other.map(|_| "other")),
        }

        // Shift-only typing keys (⇧J) must NOT offer one-click remapping.
        let mut shift_map = KeyboardMap { locked: SHIFT, selected: Some("J".into()), ..Default::default() };
        let mut out3 = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = shift_map.show_with_remap(ui, &list, &conflicts, &conflicts, &[], &cache, 1, &mut Default::default());
            });
        });
        out3.textures_delta.clear();
        let shift_nodes = out3.platform_output.accesskit_update.unwrap().nodes;
        assert!(
            !shift_nodes.iter().any(|(_, n)| n.label().is_some_and(|l| l.starts_with("Remap AeroSpace:"))),
            "Shift-only typing key must never offer one-click remap"
        );

        // Optional-modifier Karabiner rows must occupy expanded chords on the Keyboard map (not show as free).
        let mut opt_mod = Shortcut::new("Karabiner", "Move Window", Trigger::combo(OPT, "J"), Scope::Global, Origin::ConfigFile);
        opt_mod.modifiers.optional_left = SHIFT;
        opt_mod.modifiers.optional_right = SHIFT;
        let opt_list = [opt_mod];
        let mut opt_map = KeyboardMap { locked: OPT | SHIFT, selected: Some("J".into()), ..Default::default() };
        let mut out4 = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = opt_map.show_with_remap(ui, &opt_list, &[], &[], &[], &cache, 1, &mut Default::default());
            });
        });
        out4.textures_delta.clear();
        text_rect(&out4, "Move Window");
    }

    #[test]
    fn legend_items_wrap_indivisibly_without_clipping_in_french() {
        let _guard = crate::i18n::with_test_lang(crate::i18n::Lang::Fr);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::theme::setup(&ctx, Some(crate::theme::Pref::Dark));
        let mut map = KeyboardMap::default();
        let mut use_view = crate::use_tab::UseView::default();
        let list = [Shortcut::new("Finder", "New", Trigger::combo(CMD, "N"), Scope::App, Origin::MenuFile)];

        for size in [egui::vec2(1240.0, 620.0), egui::vec2(900.0, 560.0)] {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                ..Default::default()
            };
            let mut left_right_edge = 0.0f32;
            let mut out = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(20, 14)))
                    .show(ui, |ui| {
                        let w = ui.available_width();
                        let gap = 14.0;
                        let kb_w = (w * 0.56).clamp(450.0, 900.0).min(w - gap - 320.0);
                        left_right_edge = ui.max_rect().left() + kb_w;
                        map.show(ui, &list, &[], &mut use_view, &Default::default());
                    });
            });
            out.textures_delta.clear();
            let nodes = &out.platform_output.accesskit_update.as_ref().unwrap().nodes;
            for label in [
                tr::free(),
                tr::inside_app(),
                tr::shared_description(),
                tr::global_description(),
                tr::clash_label(),
            ] {
                let (_, node) = nodes
                    .iter()
                    .find(|(_, n)| {
                        n.role() == egui::Role::Label
                            && (n.label() == Some(label) || n.value() == Some(label))
                    })
                    .unwrap_or_else(|| panic!("missing legend item {label:?} at {size:?}"));
                let b = node.bounds().unwrap();
                assert!(
                    b.x0 >= 20.0 && b.x1 <= left_right_edge as f64 && b.x1 > b.x0,
                    "legend item {label:?} clipped outside keyboard card ({left_right_edge}) at {size:?}: {b:?}"
                );
                let text = text_rect(&out, label);
                assert!(
                    text.left() >= b.x0 as f32 + 14.0
                        && text.right() <= left_right_edge + 0.5
                        && (text.center().y - ((b.y0 + b.y1) * 0.5) as f32).abs() <= 2.0,
                    "legend item {label:?} swatch/text misaligned or clipped at {size:?}: node={b:?} text={text:?}"
                );
            }
        }
    }

    #[test]
    fn status_to_use_switch_renders_press_counts_on_exact_click_frame() {
        use egui::accesskit::{Action, ActionRequest, TreeId};

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1240.0, 620.0));
        let trigger = Trigger::combo(CMD, "T");
        let list = [
            Shortcut::new("Safari", "New Tab", trigger.clone(), Scope::App, Origin::MenuFile)
                .bundle(Some("com.apple.Safari")),
        ];
        let cache = RefCell::new(HashMap::new());
        let mut map = KeyboardMap { locked: CMD, heat: false, ..Default::default() };
        let mut usev = crate::use_tab::UseView::default();
        usev.range = crate::usage::Range::All;
        usev.test_snapshot = Some(Box::new(move |_r, _now| {
            ("2026-01-01".into(), vec![(trigger.clone(), "com.apple.Safari".into(), 6)])
        }));

        let draw = |map: &mut KeyboardMap, usev: &mut crate::use_tab::UseView, events| {
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = map.show_with_remap(ui, &list, &[], &[], &[], &cache, 1, usev);
                });
            });
            out.textures_delta.clear();
            out
        };

        // Frame 1: Status mode (heat = false). Find the "Use" radio button.
        let status_out = draw(&mut map, &mut usev, vec![]);
        assert!(!map.heat);
        let nodes = status_out.platform_output.accesskit_update.unwrap().nodes;
        let (use_btn, _) = nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Use"))
            .expect("Use mode radio button");

        // Frame 2: Click Status -> Use. On this EXACT click frame, heat heading and key count
        // must show 6 presses (never a 1-frame 0-press flash!).
        let click_use = vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: *use_btn,
            data: None,
        })];
        let use_out = draw(&mut map, &mut usev, click_use);
        assert!(map.heat);
        let texts: Vec<String> = use_out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t.contains("6 presses")) && !texts.iter().any(|t| t.contains("0 presses")),
            "Switching Status -> Use must render 6 presses (never 0) on the exact click frame, got: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "6"),
            "Expected keycap press count '6' on the exact click frame, got: {texts:?}"
        );
    }

    #[test]
    fn starred_only_toggle_refreshes_right_pane_on_same_frame() {
        use egui::accesskit::{Action, ActionRequest, TreeId};

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1240.0, 620.0));
        let item = Shortcut::new("Editor", "Jump To", Trigger::combo(CMD, "J"), Scope::App, Origin::MenuFile);
        let list = [item];
        let cache = RefCell::new(HashMap::new());
        let mut map = KeyboardMap { locked: CMD, selected: Some("J".into()), ..Default::default() };

        let draw = |map: &mut KeyboardMap, events| {
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = map.show_with_remap(ui, &list, &[], &[], &[], &cache, 1, &mut Default::default());
                });
            });
            out.textures_delta.clear();
            out
        };

        // Initial render shows occupied unstarred ⌘J.
        let initial = draw(&mut map, vec![]);
        text_rect(&initial, "Jump To");
        let nodes = initial.platform_output.accesskit_update.unwrap().nodes;
        let (star_cb, _) = nodes
            .iter()
            .find(|(_, n)| n.label().is_some_and(|l| l.contains("Starred only")))
            .expect("Starred only checkbox");
        let click_cb = || vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: *star_cb,
            data: None,
        })];

        // Toggle Starred only ON -> right pane hides unstarred Jump To.
        let on_frame = draw(&mut map, click_cb());
        assert!(map.starred_only);
        assert!(
            !on_frame.shapes.iter().any(|s| matches!(&s.shape, egui::epaint::Shape::Text(t) if t.galley.text() == "Jump To")),
            "Unstarred shortcut must not stay visible when Starred only is enabled"
        );

        // Toggle Starred only OFF -> right pane immediately shows Jump To, NOT "Free across all scanned apps".
        let off_frame = draw(&mut map, click_cb());
        assert!(!map.starred_only);
        text_rect(&off_frame, "Jump To");
        assert!(
            !off_frame.shapes.iter().any(|s| matches!(&s.shape, egui::epaint::Shape::Text(t) if t.galley.text().contains("Free across all scanned apps"))),
            "Toggling Starred only back off must restore occupied shortcut, not show Free"
        );
    }

    #[test]
    fn tab_traversal_and_scroll_focus_work_across_26_groups_without_accesskit() {
        let ctx = egui::Context::default();
        // AccessKit intentionally stays disabled to ensure keyboard focus does not depend on it.
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 560.0));
        let list: Vec<Shortcut> = (0..26)
            .map(|i| {
                let name = format!("App {:02}", i);
                Shortcut::new(&name, &format!("Action {:02}", i), Trigger::combo(CMD, "K"), Scope::App, Origin::MenuFile)
            })
            .collect();
        let cache = RefCell::new(HashMap::new());
        let mut map = KeyboardMap { locked: CMD, ..Default::default() };

        let mut time = 0.0;
        let mut draw = |events| {
            time += 0.05;
            let mut out = ctx.run_ui(
                egui::RawInput { screen_rect: Some(screen), time: Some(time), events, ..Default::default() },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let _ = map.show_with_remap(ui, &list, &[], &[], &[], &cache, 1, &mut Default::default());
                    });
                },
            );
            out.textures_delta.clear();
            out
        };

        // Warm up 2 frames.
        draw(vec![]);
        draw(vec![]);

        let tab_event = || vec![egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }];

        // Traverse full focus ring with Tab; every one of the 26 groups' star buttons must be visited.
        let mut visited: HashSet<egui::Id> = HashSet::new();
        let mut first_id = None;
        for _ in 0..200 {
            draw(tab_event());
            if let Some(id) = ctx.memory(|m| m.focused()) {
                if first_id.is_none() {
                    first_id = Some(id);
                } else if Some(id) == first_id && visited.len() > 20 {
                    break;
                }
                visited.insert(id);
            }
        }
        // Toolbar controls (~9) + 78 keyboard keys + 26 group star buttons > 105 focusable widgets.
        assert!(
            visited.len() >= 105,
            "Expected Tab traversal to reach all 26 right-pane groups plus keyboard/toolbar controls, got only {} focus targets",
            visited.len()
        );

        // Focus a control in the right pane, scroll the pane, and verify focus is not dropped.
        let before_scroll_focus = ctx.memory(|m| m.focused()).expect("a widget is focused");
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -600.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        };
        draw(vec![egui::Event::PointerMoved(egui::pos2(720.0, 320.0)), wheel]);
        draw(vec![]);
        assert_eq!(
            ctx.memory(|m| m.focused()),
            Some(before_scroll_focus),
            "Scrolling must not drop focus from a focused right-pane control"
        );
    }

    #[test]
    fn omniwm_settings_luau_appearance_and_removal_invalidates_keyboard_remap_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let toml_path = dir.path().join("settings.toml");
        let luau_path = dir.path().join("settings.luau");
        std::fs::write(&toml_path, "[hotkeys]\nfocus_left = \"alt+h\"\n").unwrap();

        let omni = Shortcut::new("OmniWM", "Focus Left", Trigger::combo(OPT, "H"), Scope::Global, Origin::ConfigFile)
            .bundle(Some(crate::remap::OMNIWM))
            .detail(format!("{} · focus_left = alt+h", toml_path.display()));
        let other = Shortcut::new("Raycast", "Toggle", Trigger::combo(OPT, "H"), Scope::Global, Origin::AppSettings)
            .bundle(Some("com.raycast.macos"));
        let list = [omni, other];
        let conflicts = crate::conflicts::for_view(&list, false, &HashSet::new(), false);
        let cache = RefCell::new(HashMap::new());
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1240.0, 620.0));

        // 1. Right-pane matches_cache (occupied key ⌥H).
        let mut map = KeyboardMap { locked: OPT, selected: Some("H".into()), ..Default::default() };
        let draw = |map: &mut KeyboardMap| {
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = map.show_with_remap(ui, &list, &conflicts, &conflicts, &[], &cache, 1, &mut Default::default());
                });
            });
            out.textures_delta.clear();
            out.platform_output.accesskit_update.unwrap().nodes
        };

        let before = draw(&mut map);
        assert!(
            before.iter().any(|(_, n)| n.label() == Some("Remap OmniWM: Focus Left")),
            "Expected Keyboard Remap button before settings.luau exists"
        );

        std::fs::write(&luau_path, "-- lua config\n").unwrap();
        let with_luau = draw(&mut map);
        assert!(
            !with_luau.iter().any(|(_, n)| n.label() == Some("Remap OmniWM: Focus Left")),
            "Keyboard Remap button must disappear immediately once settings.luau is created"
        );

        std::fs::remove_file(&luau_path).unwrap();
        let after_remove = draw(&mut map);
        assert!(
            after_remove.iter().any(|(_, n)| n.label() == Some("Remap OmniWM: Focus Left")),
            "Keyboard Remap button must reappear immediately once settings.luau is removed"
        );

        // 2. Free-key free_remap_cache (free key ⌥J suggesting OmniWM's active conflict).
        let mut free_map = KeyboardMap { locked: OPT, selected: Some("J".into()), ..Default::default() };
        let free_before = draw(&mut free_map);
        assert!(
            free_before.iter().any(|(_, n)| n.label() == Some("Remap OmniWM: Focus Left to ⌥J")),
            "Expected free-key Remap here button before settings.luau exists"
        );
        std::fs::write(&luau_path, "-- lua config\n").unwrap();
        let free_with_luau = draw(&mut free_map);
        assert!(
            !free_with_luau.iter().any(|(_, n)| n.label() == Some("Remap OmniWM: Focus Left to ⌥J")),
            "Free-key Remap here button must disappear immediately once settings.luau is created"
        );
        std::fs::remove_file(&luau_path).unwrap();
        let free_after_remove = draw(&mut free_map);
        assert!(
            free_after_remove.iter().any(|(_, n)| n.label() == Some("Remap OmniWM: Focus Left to ⌥J")),
            "Free-key Remap here button must reappear immediately once settings.luau is removed"
        );
    }
}
