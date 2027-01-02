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
struct UseGroupsKey {
    count_gen: u64,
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
    /// The report for (count generation, range, scan generation).
    cache: Option<(u64, Range, u64, Arc<Report>, String)>,
    /// Cached grouped "Most used" and "Starred, not used" rows.
    groups_cache: Option<UseGroupsCache>,
    #[cfg(test)]
    test_snapshot: Option<Box<dyn Fn(Range) -> (String, Vec<usage::Row>)>>,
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
            test_snapshot: None,
        }
    }
}

impl UseView {
    /// The presses matched to the shortcut list, and the first day counted. Worked out again only
    /// when a key was counted, the range changed, or a scan ended (`scan_gen`).
    pub fn report(&mut self, list: &[Shortcut], scan_gen: u64) -> (Arc<Report>, String) {
        let count_gen = usage::generation();
        if let Some((g, r, s, rep, since)) = &self.cache {
            if *g == count_gen && *r == self.range && *s == scan_gen {
                return (rep.clone(), since.clone());
            }
        }
        #[cfg(test)]
        let (since, rows) = match &self.test_snapshot {
            Some(f) => f(self.range),
            None => usage::snapshot(self.range),
        };
        #[cfg(not(test))]
        let (since, rows) = usage::snapshot(self.range);
        let rep = Arc::new(usage::attribute(list, &rows));
        self.cache = Some((count_gen, self.range, scan_gen, rep.clone(), since.clone()));
        (rep, since)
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
        let mut rep_range = self.range;
        let mut rep_count_gen = usage::generation();
        let (mut rep, since) = self.report(list, scan_gen);

        // What the counter does now.
        ui.horizontal_wrapped(|ui| {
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
            dot(ui, color);
            ui.label(medium(text).color(t.text));
            let since_str = usage::day_words(&since);
            let summary = tr::usage_summary(&num(rep.total as usize), &since_str);
            ui.label(RichText::new(summary).color(t.muted));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let armed = if let Some(at) = self.clear_armed {
                    let elapsed = at.elapsed().as_secs_f32();
                    if elapsed < 4.0 {
                        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f32((4.0 - elapsed).max(0.05)));
                        true
                    } else {
                        self.clear_armed = None;
                        false
                    }
                } else {
                    false
                };
                let label = if armed {
                    tr::confirm_clear()
                } else {
                    tr::clear_counts()
                };
                if ui.add(egui::Button::new(RichText::new(label).size(12.5).color(if armed { t.clash } else { t.text2 })).small()).clicked() {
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
            });
        });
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

        // If the range switch or clear/pause button mutated state this frame, discard this pass
        // so the header summary and table rows both render from the same updated report on the
        // exact click frame. Fall back to refreshing in place if egui declines the discard.
        let now_gen = usage::generation();
        if self.range != rep_range || now_gen != rep_count_gen {
            ui.ctx().request_discard("usage range or counts changed");
            if ui.ctx().will_discard() {
                return;
            }
            rep_range = self.range;
            rep_count_gen = now_gen;
            rep = self.report(list, scan_gen).0;
        }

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

        self.ensure_groups_cache(list, &rep, rep_count_gen, rep_range, scan_gen);

        egui::ScrollArea::vertical().id_salt("use-page").auto_shrink([false, false]).show(ui, |ui| {
            self.most_used(ui, list);
            ui.add_space(10.0);
            self.ambiguous(ui, apps, &rep);
            ui.add_space(10.0);
            ui.columns(2, |cols| {
                self.starred_not_used(&mut cols[0], list);
                self.not_in_scan(&mut cols[1], apps, &rep);
            });
        });
    }

    fn ensure_groups_cache(&mut self, list: &[Shortcut], rep: &Report, count_gen: u64, range: Range, scan_gen: u64) {
        let key = UseGroupsKey {
            count_gen,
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

    fn most_used(&mut self, ui: &mut egui::Ui, list: &[Shortcut]) {
        let t = th();
        let Some(cache) = self.groups_cache.as_ref() else { return };
        let groups = &cache.groups;
        let universal_presses = cache.universal_presses;
        let max = cache.max;
        let mut hide_universal = self.hide_universal;
        let mut all_used = self.all_used;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(semi(tr::matched_shortcuts()).size(15.0).color(t.text));
                let sub = tr::pressed_summary(&groups.len());
                ui.label(RichText::new(sub).size(12.5).color(t.muted));
                if universal_presses > 0 {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let hide_label = tr::hide_common(&num(universal_presses as usize));
                        crate::theme::checkbox(ui, &mut hide_universal, RichText::new(hide_label).size(12.5).color(t.text2))
                            .on_hover_text(tr::common_hint());
                    });
                }
            });
            ui.add_space(6.0);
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
        self.hide_universal = hide_universal;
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
        view.ensure_groups_cache(&list, &rep, 1, Range::All, 1);
        assert_eq!(view.groups_cache.as_ref().unwrap().groups.len(), 2);
        assert_eq!(view.groups_cache.as_ref().unwrap().universal_presses, 10);
        assert!(view.groups_cache.as_ref().unwrap().starred_not_used.is_empty());

        view.hide_universal = true;
        view.ensure_groups_cache(&list, &rep, 1, Range::All, 1);
        assert_eq!(view.groups_cache.as_ref().unwrap().groups.len(), 1);

        crate::favorites::toggle(&unused);
        view.ensure_groups_cache(&list, &rep, 1, Range::All, 1);
        assert_eq!(view.groups_cache.as_ref().unwrap().starred_not_used, vec![2]);
        crate::favorites::toggle(&unused);
        view.ensure_groups_cache(&list, &rep, 1, Range::All, 1);
        assert!(view.groups_cache.as_ref().unwrap().starred_not_used.is_empty());
    }

    #[test]
    fn switching_range_refreshes_groups_cache_for_new_range() {
        use egui::accesskit::{Action, ActionRequest, TreeId};

        let trigger = Trigger::combo(CMD, "T");
        let list = [
            Shortcut::new("Safari", "New Tab", trigger.clone(), Scope::App, Origin::MenuFile)
                .bundle(Some("com.apple.Safari")),
        ];
        let mut view = UseView {
            range: Range::All,
            test_snapshot: Some(Box::new(move |r| match r {
                // 5 historical presses + 1 today = 6 in All; 1 in Today.
                Range::Today => ("2026-01-01".into(), vec![(trigger.clone(), "com.apple.Safari".into(), 1)]),
                _ => ("2026-01-01".into(), vec![(trigger.clone(), "com.apple.Safari".into(), 6)]),
            })),
            ..Default::default()
        };

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1240.0, 820.0));
        let draw = |view: &mut UseView, events| {
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    view.show(ui, &list, &[], 1);
                });
            });
            out.textures_delta.clear();
            out
        };

        // Frame 1: Range::All shows 6 presses in both header and Most used table.
        let out_all = draw(&mut view, vec![]);
        assert_eq!(view.groups_cache.as_ref().unwrap().groups[0].total, 6);
        let nodes = out_all.platform_output.accesskit_update.unwrap().nodes;
        let (today_id, _) = nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Today"))
            .expect("Today range button");

        // Click Today -> BOTH the header summary and table rows must show 1 (not 6)
        // on the exact click frame itself.
        let click_today = vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target_tree: TreeId::ROOT,
            target_node: *today_id,
            data: None,
        })];
        let out_click = draw(&mut view, click_today);
        assert_eq!(view.range, Range::Today);
        assert_eq!(
            view.groups_cache.as_ref().unwrap().groups[0].total,
            1,
            "Most used row count must refresh for Range::Today instead of keeping Range::All's 6"
        );
        let texts: Vec<String> = out_click
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.text().to_string()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t.contains("1 presses")) && !texts.iter().any(|t| t.contains("6 presses")),
            "Expected header summary on click frame to show 1 presses (not 6), got: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "1") && !texts.iter().any(|t| t == "6"),
            "Expected row count on click frame to show 1 (not 6), got: {texts:?}"
        );
    }
}
