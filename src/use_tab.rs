//! The "Use" tab: which shortcuts you press, which starred ones you do not press,
//! and which key presses match nothing in the scan. The counts come from `usage.rs`.

use crate::i18n::messages as tr;
use crate::model::*;
use crate::theme::{card, dot, medium, mix, num, overline, segmented, semi, th, Theme};
use crate::ui::keycaps;
use crate::usage::{self, Range, Report};
use eframe::egui::{self, Color32, RichText, Stroke};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

/// Rows shown in a list before "Show all".
const SHORT_LIST: usize = 15;

/// How strong a count is next to the largest count, from 0 to 1. A log scale: a key pressed
/// 5 times stays visible next to a key pressed 500 times.
pub fn heat_level(n: u32, max: u32) -> f32 {
    if n == 0 || max == 0 {
        return 0.0;
    }
    (((1.0 + n as f32).ln() / (1.0 + max as f32).ln()).clamp(0.0, 1.0) * 0.88 + 0.12).min(1.0)
}

/// Fill and border for a heat level: orange for some use, red for the most use.
pub fn heat_colors(t: &Theme, level: f32) -> (Color32, Color32) {
    if level <= 0.0 {
        return (t.keycap, t.key_line);
    }
    let hue = mix(t.blocks, t.clash, level);
    // `strongest` is the busiest key's fill. The outline grows with the count and leans toward the text color.
    // Together they keep the outline at 3:1 against the card and the fill, and the label at 4.5:1.
    let (strongest, lean) = if t.dark { (0.51, 0.3) } else { (0.5, 0.2) };
    let fill = t.tint(hue, 0.1 + (strongest - 0.1) * level);
    let line = mix(t.tint(hue, 0.7 + 0.3 * level), t.text, lean);
    (fill, line)
}

#[derive(PartialEq, Eq)]
struct ReportCacheKey {
    count_gen: u64,
    cutoff_day: Option<(i32, i32, i32)>,
    range: Range,
    scan_gen: u64,
    lang: crate::i18n::Lang,
    list_ptr: usize,
    list_len: usize,
}

#[derive(PartialEq, Eq)]
struct UseGroupsKey {
    count_gen: u64,
    cutoff_day: Option<(i32, i32, i32)>,
    range: Range,
    scan_gen: u64,
    fav_gen: u64,
    hide_universal: bool,
    lang: crate::i18n::Lang,
    list_ptr: usize,
    list_len: usize,
}

struct UseGroupsCache {
    key: UseGroupsKey,
    groups: Vec<KeyGroup>,
    universal_presses: u32,
    max: u32,
    starred_not_used: Vec<usize>,
}

pub struct UseView {
    pub range: Range,
    all_used: bool,
    /// Leave Copy, Paste, Cut, Undo, Redo and Select All out of "Most used".
    hide_universal: bool,
    all_unknown: bool,
    all_ambiguous: bool,
    all_starred: bool,
    /// "Clear counts" was clicked one time: the second click within 4 s clears.
    clear_armed: Option<Instant>,
    /// The report for `(count_gen, cutoff_day, range, scan_gen, list)`.
    cache: Option<(ReportCacheKey, Arc<Report>, String)>,
    /// Cached grouped "Most used" and "Starred, not used" rows.
    groups_cache: Option<UseGroupsCache>,
    #[cfg(test)]
    pub(crate) test_now_secs: Option<u64>,
    #[cfg(test)]
    pub(crate) test_snapshot: Option<Box<dyn Fn(Range, u64) -> (String, Vec<usage::Row>)>>,
}

impl Default for UseView {
    fn default() -> Self {
        UseView {
            range: Range::All,
            all_used: false,
            hide_universal: false,
            all_unknown: false,
            all_ambiguous: false,
            all_starred: false,
            clear_armed: None,
            cache: None,
            groups_cache: None,
            #[cfg(test)]
            test_now_secs: None,
            #[cfg(test)]
            test_snapshot: None,
        }
    }
}

impl UseView {
    fn now_secs(&self) -> u64 {
        #[cfg(test)]
        if let Some(now) = self.test_now_secs {
            return now;
        }
        crate::sources::now_secs()
    }

    /// The presses matched to the shortcut list, the first day counted, and the cache metadata
    /// `(count_gen, cutoff_day)` used to compute it. Worked out again only when a key was counted,
    /// the local cutoff date advanced, the range changed, or a scan ended (`scan_gen`).
    pub(crate) fn report_with_meta(&mut self, list: &[Shortcut], scan_gen: u64) -> (Arc<Report>, String, u64, Option<(i32, i32, i32)>) {
        let count_gen = usage::generation();
        let now_secs = self.now_secs();
        let cutoff_day = usage::cutoff_day_key(self.range, now_secs);
        let key = ReportCacheKey {
            count_gen,
            cutoff_day,
            range: self.range,
            scan_gen,
            lang: crate::i18n::lang(),
            list_ptr: list.as_ptr() as usize,
            list_len: list.len(),
        };
        if let Some((k, rep, since)) = &self.cache
            && *k == key
        {
            return (rep.clone(), since.clone(), count_gen, cutoff_day);
        }
        #[cfg(test)]
        let (since, rows) = match &self.test_snapshot {
            Some(f) => f(self.range, now_secs),
            None => usage::snapshot_at(self.range, now_secs),
        };
        #[cfg(not(test))]
        let (since, rows) = usage::snapshot_at(self.range, now_secs);
        let rep = Arc::new(usage::attribute(list, &rows));
        self.cache = Some((key, rep.clone(), since.clone()));
        (rep, since, count_gen, cutoff_day)
    }

    /// The range switch, shared with the keyboard map.
    pub fn range_switch(&mut self, ui: &mut egui::Ui) {
        segmented(
            ui,
            &mut self.range,
            &[
                (Range::Today, tr::today(), ""),
                (Range::Week, tr::seven_days(), ""),
                (Range::Month, tr::thirty_days(), ""),
                (Range::All, tr::all(), ""),
            ],
        );
    }

    pub fn show(&mut self, ui: &mut egui::Ui, list: &[Shortcut], apps: &[AppInfo], scan_gen: u64) {
        let t = th();

        // Render the right-aligned header controls FIRST, then take ONE `(rep, since)` snapshot
        // for the updated `self.range` and counts, then render the left-aligned status & summary
        // from that exact `rep`, and render the body from that exact same `rep`.
        // Zero `request_discard` and zero early return ensure single-pass consistency and never
        // drop AccessKit clicks on body rows.
        let (rep, count_gen, cutoff_day) = ui
            .horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let armed = self.clear_armed.is_some_and(|at| at.elapsed().as_secs_f32() < 4.0);
                    let label = if armed {
                        tr::confirm_clear()
                    } else {
                        tr::clear_counts()
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(label)
                                    .size(12.5)
                                    .color(if armed { t.clash } else { t.text2 }),
                            )
                            .small(),
                        )
                        .clicked()
                    {
                        if armed {
                            usage::clear();
                            self.clear_armed = None;
                        } else {
                            self.clear_armed = Some(Instant::now());
                        }
                    }
                    if usage::counting() {
                        let paused = usage::paused();
                        let btn = if paused {
                            tr::start_counting()
                        } else {
                            tr::stop_counting()
                        };
                        if ui.add(egui::Button::new(RichText::new(btn).size(12.5)).small()).clicked() {
                            usage::set_paused(!paused);
                        }
                    }
                    ui.add_space(6.0);
                    self.range_switch(ui);

                    let (rep, since, count_gen, cutoff_day) = self.report_with_meta(list, scan_gen);

                    // What the counter does now, using the exact same `rep` as the body below.
                    use crate::hotkey::ListenerState;
                    let (color, text) = if !usage::counting() {
                        (t.warn, tr::inactive_copy())
                    } else if usage::paused() {
                        (t.warn, tr::counter_off())
                    } else {
                        match crate::hotkey::listener_state() {
                            ListenerState::Listening => (t.good, tr::counting()),
                            ListenerState::NeedsAccessibility => (t.warn, tr::counting_permission()),
                            ListenerState::InputMonitoringDenied => (t.warn, tr::counting_restricted()),
                            _ => (t.warn, tr::waiting_listener()),
                        }
                    };
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true), |ui| {
                        dot(ui, color);
                        ui.label(medium(text).color(t.text));
                        let since_str = usage::day_words(&since);
                        let summary = tr::usage_summary(&num(rep.total as usize), &since_str);
                        ui.label(RichText::new(summary).color(t.muted));
                    });
                    (rep, count_gen, cutoff_day)
                })
                .inner
            })
            .inner;
        ui.label(
            RichText::new(tr::counting_privacy())
            .size(12.5)
            .color(t.muted),
        );
        ui.label(
            RichText::new(tr::match_uncertainty())
            .size(12.5)
            .color(t.muted),
        );
        ui.add_space(8.0);

        if rep.total == 0 {
            ui.add_space(48.0);
            ui.vertical_centered(|ui| {
                ui.label(medium(tr::no_presses()).size(16.0).color(t.text2));
                let hint = if usage::counting() && usage::paused() {
                    tr::start_hint()
                } else {
                    tr::usage_empty()
                };
                ui.label(RichText::new(hint).color(t.muted));
            });
            return;
        }

        let range = self.range;
        self.ensure_groups_cache(list, &rep, count_gen, cutoff_day, range, scan_gen);

        egui::ScrollArea::vertical().id_salt("use-page").auto_shrink([false, false]).show(ui, |ui| {
            self.most_used(ui, list, &rep, count_gen, cutoff_day, range, scan_gen);
            ui.add_space(10.0);
            self.ambiguous(ui, apps, &rep);
            ui.add_space(10.0);
            ui.columns(2, |cols| {
                self.starred_not_used(&mut cols[0], list);
                self.not_in_scan(&mut cols[1], apps, &rep);
            });
        });
    }

    fn ensure_groups_cache(
        &mut self,
        list: &[Shortcut],
        rep: &Report,
        count_gen: u64,
        cutoff_day: Option<(i32, i32, i32)>,
        range: Range,
        scan_gen: u64,
    ) {
        let key = UseGroupsKey {
            count_gen,
            cutoff_day,
            range,
            scan_gen,
            fav_gen: crate::favorites::generation(),
            hide_universal: self.hide_universal,
            lang: crate::i18n::lang(),
            list_ptr: list.as_ptr() as usize,
            list_len: list.len(),
        };
        if self.groups_cache.as_ref().is_some_and(|c| c.key == key) {
            return;
        }
        // One row per shortcut: the same menu item can be in the list from two sources.
        let mut seen: HashSet<String> = HashSet::new();
        let mut rows: Vec<(usize, u32)> = rep.per_shortcut.iter().copied().enumerate().filter(|(_, n)| *n > 0).collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| list[a.0].app.cmp(&list[b.0].app)));
        rows.retain(|(i, _)| seen.insert(crate::favorites::key(&list[*i])));
        let all_groups = group_same_keys(list, &rows);
        let universal_presses: u32 = all_groups.iter().filter(|g| is_universal(&list[g.members[0].0].trigger)).map(|g| g.total).sum();
        let groups: Vec<KeyGroup> = if self.hide_universal {
            all_groups.into_iter().filter(|g| !is_universal(&list[g.members[0].0].trigger)).collect()
        } else {
            all_groups
        };
        let max = groups.first().map(|g| g.total).unwrap_or(1);

        let mut seen_starred: HashSet<String> = HashSet::new();
        let mut used_keys: HashSet<String> = HashSet::new();
        for (i, s) in list.iter().enumerate() {
            if rep.per_shortcut.get(i).copied().unwrap_or(0) > 0 {
                used_keys.insert(crate::favorites::key(s));
            }
        }
        let mut starred_not_used: Vec<usize> = list
            .iter()
            .enumerate()
            .filter(|(_, s)| crate::favorites::is_starred(s))
            .filter(|(_, s)| {
                let k = crate::favorites::key(s);
                !used_keys.contains(&k) && seen_starred.insert(k)
            })
            .map(|(i, _)| i)
            .collect();
        starred_not_used.sort_by(|&a, &b| {
            list[a]
                .app
                .to_lowercase()
                .cmp(&list[b].app.to_lowercase())
                .then_with(|| list[a].trigger.cmp(&list[b].trigger))
        });
        self.groups_cache = Some(UseGroupsCache {
            key,
            groups,
            universal_presses,
            max,
            starred_not_used,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn most_used(
        &mut self,
        ui: &mut egui::Ui,
        list: &[Shortcut],
        rep: &Report,
        count_gen: u64,
        cutoff_day: Option<(i32, i32, i32)>,
        range: Range,
        scan_gen: u64,
    ) {
        let t = th();
        let universal_presses = match self.groups_cache.as_ref() {
            Some(c) => c.universal_presses,
            None => return,
        };
        let mut hide_universal = self.hide_universal;
        let mut all_used = self.all_used;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if universal_presses > 0 {
                        let hide_label = tr::hide_common(&num(universal_presses as usize));
                        if crate::theme::checkbox(ui, &mut hide_universal, RichText::new(hide_label).size(12.5).color(t.text2))
                            .on_hover_text(tr::common_hint())
                            .changed()
                        {
                            self.hide_universal = hide_universal;
                            self.ensure_groups_cache(list, rep, count_gen, cutoff_day, range, scan_gen);
                        }
                    }
                    let count = self.groups_cache.as_ref().map_or(0, |c| c.groups.len());
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.label(semi(tr::matched_shortcuts()).size(15.0).color(t.text));
                        let sub = tr::pressed_summary(&count);
                        ui.label(RichText::new(sub).size(12.5).color(t.muted));
                    });
                });
            });
            ui.add_space(6.0);
            let Some(cache) = self.groups_cache.as_ref() else { return };
            let groups = &cache.groups;
            let max = cache.max;
            let shown = if all_used { groups.len() } else { groups.len().min(SHORT_LIST) };
            egui::Grid::new("most-used").num_columns(5).spacing([14.0, 5.0]).show(ui, |ui| {
                for g in groups.iter().take(shown) {
                    let s = &list[g.members[0].0];
                    if g.members.len() == 1 {
                        crate::panel::star_button(ui, s);
                    } else {
                        // A star belongs to one app's shortcut, so a row for several apps has none.
                        ui.label("");
                    }
                    count_bar(ui, g.total, max);
                    keycaps(ui, &s.trigger, 11.0);
                    let wide = s.scope == Scope::Global;
                    let name = short(&s.display_action(), 60);
                    let text = if wide { medium(name).color(t.blocks) } else { RichText::new(name).color(t.text) };
                    let scope_tip = if wide { tr::system_wide() } else { tr::only_here() };
                    ui.label(text.size(13.0)).on_hover_ui(|ui| {
                        ui.label(format!("{scope_tip} · {}", s.display_detail()));
                    });
                    if g.members.len() == 1 {
                        app_name(ui, s.bundle.as_deref(), &s.app);
                    } else {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 3.0;
                            // The icons of the apps with the most presses.
                            for (i, _) in g.members.iter().take(5) {
                                crate::icons::show(ui, list[*i].bundle.as_deref(), &list[*i].app, 18.0);
                            }
                            ui.add_space(3.0);
                            let apps_label = tr::app_count(&g.members.len());
                            ui.label(RichText::new(apps_label).size(13.0).color(t.text2));
                        })
                        .response
                        .on_hover_ui(|ui| {
                            let apps: Vec<String> = g.members.iter().map(|(i, n)| format!("{} — {}", list[*i].app, num(*n as usize))).collect();
                            ui.label(apps.join("\n"));
                        });
                    }
                    ui.end_row();
                }
            });
            more_button(ui, &mut all_used, groups.len(), shown);
        });
        self.all_used = all_used;
    }

    fn starred_not_used(&mut self, ui: &mut egui::Ui, list: &[Shortcut]) {
        let t = th();
        let Some(cache) = self.groups_cache.as_ref() else { return };
        let rows = &cache.starred_not_used;
        let mut all_starred = self.all_starred;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(semi(tr::ambiguous_stars()).size(15.0).color(t.text));
            ui.label(
                RichText::new(tr::ambiguous_hint())
                .size(12.5)
                .color(t.muted),
            );
            ui.add_space(6.0);
            if rows.is_empty() {
                let none = crate::favorites::count() == 0;
                ui.label(
                    RichText::new(if none {
                        tr::no_stars()
                    } else {
                        tr::all_matched()
                    })
                    .color(t.text2),
                );
                return;
            }
            let shown = if all_starred { rows.len() } else { rows.len().min(SHORT_LIST) };
            egui::Grid::new("starred-idle").num_columns(4).spacing([12.0, 5.0]).show(ui, |ui| {
                for &idx in rows.iter().take(shown) {
                    let s = &list[idx];
                    crate::panel::star_button(ui, s);
                    keycaps(ui, &s.trigger, 11.0);
                    ui.label(RichText::new(short(&s.display_action(), 34)).size(13.0).color(t.text))
                        .on_hover_ui(|ui| {
                            ui.label(s.display_action());
                        });
                    app_name(ui, s.bundle.as_deref(), &s.app);
                    ui.end_row();
                }
            });
            more_button(ui, &mut all_starred, rows.len(), shown);
        });
        self.all_starred = all_starred;
    }

    fn ambiguous(&mut self, ui: &mut egui::Ui, apps: &[AppInfo], rep: &Report) {
        if rep.ambiguous.is_empty() { return; }
        let t = th();
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(semi(tr::ambiguous_actions()).size(15.0).color(t.text));
            ui.label(
                RichText::new(tr::counted_once())
                .size(12.5)
                .color(t.muted),
            );
            let shown = if self.all_ambiguous { rep.ambiguous.len() } else { rep.ambiguous.len().min(SHORT_LIST) };
            let max = rep.ambiguous[0].2;
            for (trigger, bundle, n) in rep.ambiguous.iter().take(shown) {
                ui.horizontal(|ui| {
                    count_bar(ui, *n, max);
                    keycaps(ui, trigger, 11.0);
                    let app = crate::sources::app_name_for(apps, bundle);
                    let front = tr::foreground(&app);
                    ui.label(front);
                });
            }
            more_button(ui, &mut self.all_ambiguous, rep.ambiguous.len(), shown);
        });
    }

    fn not_in_scan(&mut self, ui: &mut egui::Ui, apps: &[AppInfo], rep: &Report) {
        let t = th();
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(semi(tr::unmatched()).size(15.0).color(t.text));
            ui.label(
                RichText::new(tr::unmatched_hint())
                .size(12.5)
                .color(t.muted),
            );
            ui.add_space(6.0);
            if rep.unknown.is_empty() {
                ui.label(RichText::new(tr::every_press_matched()).color(t.text2));
            }
            let max = rep.unknown.first().map(|r| r.2).unwrap_or(1);
            let shown = if self.all_unknown { rep.unknown.len() } else { rep.unknown.len().min(SHORT_LIST) };
            egui::Grid::new("not-in-scan").num_columns(3).spacing([12.0, 5.0]).show(ui, |ui| {
                for (trigger, bundle, n) in rep.unknown.iter().take(shown) {
                    count_bar(ui, *n, max);
                    keycaps(ui, trigger, 11.0);
                    let app = if bundle == usage::UNKNOWN_APP { tr::unknown_app().to_string() } else { crate::sources::app_name_for(apps, bundle) };
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.label(RichText::new(tr::in_context()).size(13.0).color(t.muted));
                        crate::icons::show(ui, Some(bundle), &app, 18.0);
                        ui.label(RichText::new(&app).size(13.0).color(t.text2)).on_hover_text(bundle);
                    });
                    ui.end_row();
                }
            });
            more_button(ui, &mut self.all_unknown, rep.unknown.len(), shown);
            if !rep.standard.is_empty() {
                ui.add_space(8.0);
                ui.label(overline(tr::standard_keys()));
                ui.horizontal_wrapped(|ui| {
                    for (name, n) in &rep.standard {
                        ui.label(RichText::new(format!("{name}: {}", num(*n as usize))).size(12.5).color(t.text2));
                        ui.add_space(8.0);
                    }
                });
            }
        });
    }
}

/// Shortcuts with the same keys and the same action name in several apps ("⌘V Paste"), as one row.
struct KeyGroup {
    /// (index in the shortcut list, presses), most pressed first.
    pub members: Vec<(usize, u32)>,
    pub total: u32,
}

/// Put rows with the same keys and action name together. A system-wide shortcut stays by itself.
fn group_same_keys(list: &[Shortcut], rows: &[(usize, u32)]) -> Vec<KeyGroup> {
    let mut groups: Vec<KeyGroup> = Vec::new();
    let mut at: std::collections::HashMap<(Trigger, String), usize> = std::collections::HashMap::new();
    for &(i, n) in rows {
        let s = &list[i];
        let key = (s.trigger.clone(), s.action.trim().to_lowercase());
        match at.get(&key) {
            Some(&g) if s.scope == Scope::App && list[groups[g].members[0].0].scope == Scope::App => {
                groups[g].members.push((i, n));
                groups[g].total += n;
            }
            _ => {
                if s.scope == Scope::App {
                    at.insert(key, groups.len());
                }
                groups.push(KeyGroup { members: vec![(i, n)], total: n });
            }
        }
    }
    for g in &mut groups {
        g.members.sort_by(|a, b| b.1.cmp(&a.1));
    }
    groups.sort_by(|a, b| b.total.cmp(&a.total));
    groups
}

/// Keys that do the same thing in each Mac app: Copy, Paste, Cut, Undo, Redo, Select All.
fn is_universal(t: &Trigger) -> bool {
    match t {
        Trigger::Combo { mods, key } if *mods == CMD => matches!(key.as_str(), "C" | "V" | "X" | "Z" | "A"),
        Trigger::Combo { mods, key } => *mods == CMD | SHIFT && key == "Z",
        _ => false,
    }
}

/// The count, and a bar that is as long as the count next to the largest count.
fn count_bar(ui: &mut egui::Ui, n: u32, max: u32) {
    let t = th();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let (r, _) = ui.allocate_exact_size(egui::vec2(34.0, 16.0), egui::Sense::hover());
        ui.painter().text(r.right_center(), egui::Align2::RIGHT_CENTER, num(n as usize), egui::FontId::proportional(13.0), t.text);
        let (r, _) = ui.allocate_exact_size(egui::vec2(72.0, 16.0), egui::Sense::hover());
        let track = egui::Rect::from_center_size(r.center(), egui::vec2(r.width(), 6.0));
        ui.painter().rect_filled(track, 3.0, t.raised);
        let frac = if max == 0 { 0.0 } else { n as f32 / max as f32 };
        let (fill, _) = heat_colors(t, heat_level(n, max));
        let bar = egui::Rect::from_min_size(track.min, egui::vec2((track.width() * frac).max(3.0), track.height()));
        ui.painter().rect(bar, 3.0, mix(fill, mix(t.blocks, t.clash, heat_level(n, max)), 0.55), Stroke::NONE, egui::StrokeKind::Inside);
    });
}

/// The icon of an app, then its name.
fn app_name(ui: &mut egui::Ui, id: Option<&str>, name: &str) {
    let t = th();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        crate::icons::show(ui, id, name, 18.0);
        ui.label(RichText::new(name).size(13.0).color(t.text2));
    });
}

/// A long action name cut to `max` characters. A grid column is as wide as its longest text.
fn short(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    text.chars().take(max - 1).collect::<String>() + "…"
}

fn more_button(ui: &mut egui::Ui, all: &mut bool, total: usize, shown: usize) {
    if total <= SHORT_LIST {
        return;
    }
    ui.add_space(4.0);
    let label = if *all {
        tr::show_fewer().to_string()
    } else { tr::show_all_more(total - shown, total) };
    if ui.add(egui::Button::new(RichText::new(label).size(12.5)).small()).clicked() {
        *all = !*all;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_key_in_several_apps_is_one_row() {
        let sc = |app: &str, action: &str, t: Trigger, scope: Scope| Shortcut::new(app, action, t, scope, Origin::MenuFile);
        let paste = Trigger::combo(CMD, "V");
        let list = [
            sc("T3 Code", "Paste", paste.clone(), Scope::App),
            sc("Chrome", "Paste", paste.clone(), Scope::App),
            sc("Chrome", "New Tab", Trigger::combo(CMD, "T"), Scope::App),
            sc("Slack", "paste", paste.clone(), Scope::App),
            sc("Maccy", "Paste", paste.clone(), Scope::Global),
        ];
        let rows = [(0, 25), (2, 6), (1, 2), (3, 1), (4, 1)];
        let g = group_same_keys(&list, &rows);
        // Paste in 3 apps is one row with 28 presses. The system-wide Paste stays by itself.
        assert_eq!(g.len(), 3);
        assert_eq!((g[0].total, g[0].members.len()), (28, 3));
        assert_eq!(g[0].members[0], (0, 25));
        assert_eq!((g[1].total, g[1].members.len()), (6, 1));
        assert!(is_universal(&paste) && is_universal(&Trigger::combo(CMD | SHIFT, "Z")));
        assert!(!is_universal(&Trigger::combo(CMD, "T")) && !is_universal(&Trigger::combo(CMD | SHIFT, "V")));
    }

    #[test]
    fn heat_grows_with_the_count() {
        assert_eq!(heat_level(0, 50), 0.0);
        assert!(heat_level(1, 500) > 0.1);
        assert!(heat_level(5, 500) < heat_level(50, 500));
        assert_eq!(heat_level(500, 500), 1.0);
        // No use keeps the plain key color.
        let t = &crate::theme::DARK;
        assert_eq!(heat_colors(t, 0.0), (t.keycap, t.key_line));
        assert_ne!(heat_colors(t, 0.5).0, heat_colors(t, 1.0).0);
    }

    #[test]
    fn heat_keys_keep_their_outline_and_label_readable() {
        use crate::theme::{DARK, LIGHT, contrast};
        for t in [&DARK, &LIGHT] {
            for i in 0..=20 {
                let level = i as f32 / 20.0;
                let (fill, line) = heat_colors(t, level);
                let c = contrast(line, t.card);
                assert!(c >= 3.0, "heat {level} outline on the card (dark={}) has contrast {c:.2}", t.dark);
                let c = contrast(line, fill);
                assert!(level == 0.0 || c >= 3.0, "heat {level} outline on its fill (dark={}) has contrast {c:.2}", t.dark);
                // The key label and its press count share this color.
                let label = if level == 0.0 { t.muted } else { t.text };
                let c = contrast(label, fill);
                assert!(c >= 4.5, "heat {level} key label (dark={}) has contrast {c:.2}", t.dark);
            }
        }
    }

    fn collect_texts(output: &egui::FullOutput) -> Vec<String> {
        let mut texts = Vec::new();
        fn visit(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(t) => out.push(t.galley.text().to_owned()),
                egui::Shape::Vec(v) => v.iter().for_each(|s| visit(s, out)),
                _ => {}
            }
        }
        for cs in &output.shapes {
            visit(&cs.shape, &mut texts);
        }
        texts
    }

    #[test]
    fn groups_cache_invalidates_on_hide_universal_and_favorites() {
        let paste = Shortcut::new("Editor", "Paste", Trigger::combo(CMD, "V"), Scope::App, Origin::MenuFile);
        let tab = Shortcut::new("Editor", "New Tab", Trigger::combo(CMD, "T"), Scope::App, Origin::MenuFile);
        let unused = Shortcut::new("Editor", "Unused Starred", Trigger::combo(CMD, "U"), Scope::App, Origin::MenuFile);
        let list = [paste, tab, unused.clone()];
        let rep = Report {
            per_shortcut: vec![10, 4, 0],
            total: 14,
            ..Default::default()
        };
        let mut view = UseView::default();
        view.ensure_groups_cache(&list, &rep, 1, None, Range::All, 1);
        assert_eq!(view.groups_cache.as_ref().unwrap().groups.len(), 2);
        assert_eq!(view.groups_cache.as_ref().unwrap().universal_presses, 10);
        assert!(view.groups_cache.as_ref().unwrap().starred_not_used.is_empty());

        view.hide_universal = true;
        view.ensure_groups_cache(&list, &rep, 1, None, Range::All, 1);
        assert_eq!(view.groups_cache.as_ref().unwrap().groups.len(), 1);

        crate::favorites::toggle(&unused);
        view.ensure_groups_cache(&list, &rep, 1, None, Range::All, 1);
        assert_eq!(view.groups_cache.as_ref().unwrap().starred_not_used, vec![2]);
        crate::favorites::toggle(&unused);
        view.ensure_groups_cache(&list, &rep, 1, None, Range::All, 1);
        assert!(view.groups_cache.as_ref().unwrap().starred_not_used.is_empty());
    }

    #[test]
    fn switching_range_refreshes_header_and_rows_on_exact_single_pass_click_frame() {
        use egui::accesskit::{Action, ActionRequest, TreeId};

        for max_passes in [Some(1usize), None] {
            let trigger = Trigger::combo(CMD, "T");
            let list = [
                Shortcut::new("Safari", "New Tab", trigger.clone(), Scope::App, Origin::MenuFile)
                    .bundle(Some("com.apple.Safari")),
            ];
            let mut view = UseView {
                range: Range::All,
                test_snapshot: Some(Box::new(move |r, _now| match r {
                    // 5 historical presses + 1 today = 6 in All; 1 in Today.
                    Range::Today => ("2026-01-01".into(), vec![(trigger.clone(), "com.apple.Safari".into(), 1)]),
                    _ => ("2026-01-01".into(), vec![(trigger.clone(), "com.apple.Safari".into(), 6)]),
                })),
                ..Default::default()
            };

            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            if let Some(passes) = max_passes {
                ctx.options_mut(|o| o.max_passes = std::num::NonZeroUsize::new(passes).unwrap());
            }
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1240.0, 820.0));
            let draw = |view: &mut UseView, events| {
                let mut passes = 0usize;
                let mut discarded = false;
                let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
                    passes += 1;
                    egui::CentralPanel::default().show(ui, |ui| {
                        view.show(ui, &list, &[], 1);
                        if ui.ctx().will_discard() {
                            discarded = true;
                        }
                    });
                });
                out.textures_delta.clear();
                (out, passes, discarded)
            };

            // Warm up 2 frames on Range::All so egui's initial Grid/ScrollArea sizing pass settles.
            let _ = draw(&mut view, vec![]);
            let (out_all, _, _) = draw(&mut view, vec![]);
            assert_eq!(view.groups_cache.as_ref().unwrap().groups[0].total, 6);
            let nodes = out_all.platform_output.accesskit_update.unwrap().nodes;
            let (today_id, _) = nodes
                .iter()
                .find(|(_, n)| n.label() == Some("Today"))
                .expect("Today range button");

            // Click Today -> BOTH the header summary and table rows must show 1 (not 6)
            // on the exact single-pass click frame with ZERO request_discard (both max_passes = 1 and default).
            let click_today = vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Click,
                target_tree: TreeId::ROOT,
                target_node: *today_id,
                data: None,
            })];
            let (out_click, click_passes, click_discarded) = draw(&mut view, click_today);
            assert!(!click_discarded, "UseView::show must not call request_discard on click (max_passes={max_passes:?})");
            assert_eq!(click_passes, 1, "Range switch click must complete in 1 pass (max_passes={max_passes:?})");
            assert_eq!(view.range, Range::Today);
            assert_eq!(
                view.groups_cache.as_ref().unwrap().groups[0].total,
                1,
                "Most used row count must refresh for Range::Today on the click frame (max_passes={max_passes:?})"
            );
            let texts = collect_texts(&out_click);
            assert!(
                texts.iter().any(|t| t.contains("1 presses")) && !texts.iter().any(|t| t.contains("6 presses")),
                "Expected header summary on click frame to show 1 presses (not 6) for max_passes={max_passes:?}, got: {texts:?}"
            );
            assert!(
                texts.iter().any(|t| t == "1") && !texts.iter().any(|t| t == "6"),
                "Expected row count on click frame to show 1 (not 6) for max_passes={max_passes:?}, got: {texts:?}"
            );
        }
    }

    #[test]
    fn background_count_during_rescan_never_skips_accesskit_star_click() {
        use egui::accesskit::{Action, ActionRequest, TreeId};
        use std::sync::atomic::{AtomicU32, Ordering};

        let trigger = Trigger::combo(CMD, "Y");
        let item = Shortcut::new("Safari", "History Star Test", trigger.clone(), Scope::App, Origin::MenuFile)
            .bundle(Some("com.apple.Safari"));
        // Ensure clean unstarred starting state.
        if crate::favorites::is_starred(&item) {
            crate::favorites::toggle(&item);
        }
        let list = [item.clone()];
        let presses = Arc::new(AtomicU32::new(3));
        let presses_cb = presses.clone();
        let trig_cb = trigger.clone();
        let mut view = UseView {
            range: Range::All,
            test_snapshot: Some(Box::new(move |_r, _now| {
                let n = presses_cb.load(Ordering::Relaxed);
                ("2026-01-01".into(), vec![(trig_cb.clone(), "com.apple.Safari".into(), n)])
            })),
            ..Default::default()
        };

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1240.0, 820.0));
        let draw = |view: &mut UseView, scan_gen: u64, events| {
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    view.show(ui, &list, &[], scan_gen);
                });
            });
            out.textures_delta.clear();
            out
        };

        let out1 = draw(&mut view, 1, vec![]);
        let nodes = out1.platform_output.accesskit_update.unwrap().nodes;
        let (star_id, _) = nodes
            .iter()
            .find(|(_, n)| n.label().is_some_and(|l| l.contains("History Star Test")))
            .expect("Star button for History Star Test");

        // Simulate a background key press (bumping usage::generation()) + rescan completing
        // on the exact same frame as an AccessKit star click.
        presses.store(4, Ordering::Relaxed);
        usage::bump_generation_for_test();
        let click_star = vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: *star_id,
            data: None,
        })];
        let _ = draw(&mut view, 2, click_star);
        assert!(
            crate::favorites::is_starred(&item),
            "AccessKit star click must be honored even when usage counts and scan_gen update on the same frame"
        );
        // Clean up global test favorite state.
        crate::favorites::toggle(&item);
    }

    #[test]
    fn advancing_across_local_date_cutoff_invalidates_usage_groups_immediately() {
        let trigger = Trigger::combo(CMD, "T");
        let list = [
            Shortcut::new("Safari", "New Tab", trigger.clone(), Scope::App, Origin::MenuFile)
                .bundle(Some("com.apple.Safari")),
        ];
        // Pick a noon UTC timestamp and advance +86_400s across the local-date cutoff.
        let day_1 = 1_794_225_600u64;
        let day_2 = day_1 + 86_400;
        let mut store = usage::Store { version: 1, since: day_1, days: Default::default() };
        let day_1_str = Range::Today.from_day(day_1).unwrap();
        store.add(&day_1_str, "com.apple.Safari", &trigger);
        store.add(&day_1_str, "com.apple.Safari", &trigger);

        let store_rc = Arc::new(store);
        let store_cb = store_rc.clone();
        let mut view = UseView {
            range: Range::Today,
            test_now_secs: Some(day_1),
            test_snapshot: Some(Box::new(move |r, now| {
                (day_1_str.clone(), store_cb.rows(r.from_day(now).as_deref()))
            })),
            ..Default::default()
        };

        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1240.0, 820.0));
        let draw = |view: &mut UseView| {
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    view.show(ui, &list, &[], 1);
                });
            });
            out.textures_delta.clear();
            out
        };

        // Day 1: Range::Today shows 2 presses.
        let out_day1 = draw(&mut view);
        assert_eq!(view.groups_cache.as_ref().unwrap().groups.len(), 1);
        assert_eq!(view.groups_cache.as_ref().unwrap().groups[0].total, 2);
        assert!(collect_texts(&out_day1).iter().any(|t| t.contains("2 presses")));

        // Advance across the local-date cutoff WITHOUT changing usage::generation() or scan_gen.
        view.test_now_secs = Some(day_2);
        let out_day2 = draw(&mut view);
        let texts_day2 = collect_texts(&out_day2);
        assert!(
            texts_day2.iter().any(|t| t.contains("0 presses")) && !texts_day2.iter().any(|t| t.contains("2 presses")),
            "Advancing across local-date cutoff must invalidate cached report immediately, got: {texts_day2:?}"
        );
        // Also verify ensure_groups_cache invalidates when cutoff_day changes with a non-empty report.
        let (rep_day2, _, count_gen, cutoff_day2) = view.report_with_meta(&list, 1);
        assert_eq!(rep_day2.total, 0);
        view.ensure_groups_cache(&list, &rep_day2, count_gen, cutoff_day2, Range::Today, 1);
        assert!(view.groups_cache.as_ref().unwrap().groups.is_empty());
    }

    #[test]
    fn header_layout_fits_900x560_without_overlap_in_every_language() {
        let trigger = Trigger::combo(CMD, "T");
        let list = [
            Shortcut::new("Safari", "New Tab", trigger.clone(), Scope::App, Origin::MenuFile)
                .bundle(Some("com.apple.Safari")),
        ];
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 560.0));
        for pref in crate::i18n::LanguagePref::ALL.into_iter().skip(1) {
            let lang = crate::i18n::resolve_with(pref, crate::i18n::Lang::En);
            let _guard = crate::i18n::with_test_lang(lang);
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            crate::theme::setup(&ctx, Some(crate::theme::Pref::Dark));
            let trig = trigger.clone();
            let mut view = UseView {
                range: Range::All,
                test_snapshot: Some(Box::new(move |_r, _now| {
                    ("2026-11-09".into(), vec![(trig.clone(), "com.apple.Safari".into(), 42)])
                })),
                ..Default::default()
            };
            let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            let mut draw = || {
                let mut out = ctx.run_ui(input.clone(), |ui| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(20, 14)))
                        .show(ui, |ui| {
                            view.show(ui, &list, &[], 1);
                        });
                });
                out.textures_delta.clear();
                out
            };
            draw();
            let out = draw();
            let nodes = out.platform_output.accesskit_update.unwrap().nodes;
            let find = |text: &str| {
                nodes
                    .iter()
                    .map(|(_, n)| n)
                    .find(|n| n.label() == Some(text) || n.value() == Some(text))
                    .unwrap_or_else(|| panic!("{pref:?}: missing node {text:?}"))
            };
            let status_b = find(tr::inactive_copy()).bounds().unwrap();
            let today_b = find(tr::today()).bounds().unwrap();
            let clear_b = find(tr::clear_counts()).bounds().unwrap();
            let privacy_b = find(tr::counting_privacy()).bounds().unwrap();
            assert!(
                status_b.x0 >= 20.0 && status_b.x1 <= today_b.x0 + 0.5,
                "{pref:?}: status {status_b:?} overlaps or crosses Today {today_b:?}"
            );
            assert!(
                today_b.x1 <= clear_b.x0 + 0.5 && clear_b.x1 <= 880.5,
                "{pref:?}: right controls out of bounds: today={today_b:?} clear={clear_b:?}"
            );
            assert!(
                privacy_b.y0 >= status_b.y1 - 0.5 && privacy_b.y0 >= clear_b.y1 - 0.5,
                "{pref:?}: privacy subtitle {privacy_b:?} overlaps header row (status={status_b:?}, clear={clear_b:?})"
            );
        }
    }

    #[test]
    fn switching_language_invalidates_report_standard_key_names_immediately() {
        let cmd_tab = Trigger::combo(CMD, "Tab");
        let mut view = UseView {
            range: Range::All,
            test_snapshot: Some(Box::new(move |_r, _now| {
                ("2026-11-09".into(), vec![(cmd_tab.clone(), "com.apple.Safari".into(), 5)])
            })),
            ..Default::default()
        };
        let list: [Shortcut; 0] = [];
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1240.0, 820.0));
        let draw = |view: &mut UseView| {
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    view.show(ui, &list, &[], 1);
                });
            });
            out.textures_delta.clear();
            collect_texts(&out)
        };

        // English: Report.standard contains "Switch app".
        let en_texts = draw(&mut view);
        let en_label = tr::switch_app();
        assert!(
            en_texts.iter().any(|t| t.contains(en_label)),
            "Expected English standard key name {en_label:?}, got: {en_texts:?}"
        );

        // Switch to French without changing count_gen, range, cutoff_day, or scan_gen:
        // ReportCacheKey must invalidate and translate standard key names immediately.
        let _fr = crate::i18n::with_test_lang(crate::i18n::Lang::Fr);
        let fr_label = tr::switch_app();
        assert_ne!(fr_label, en_label);
        let fr_texts = draw(&mut view);
        assert!(
            fr_texts.iter().any(|t| t.contains(fr_label)) && !fr_texts.iter().any(|t| t.contains(en_label)),
            "Expected French standard key name {fr_label:?} (not {en_label:?}), got: {fr_texts:?}"
        );
    }
}
