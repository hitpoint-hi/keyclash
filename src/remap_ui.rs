//! Interactive in-app conflict resolver and safe shortcut remapper.
//!
//! Powered directly by `crate::remap` (`writer_for`, `propose`, `Plan::diff`, `apply`, `undo_last`),
//! keeping every safety guarantee: atomic backup, read-back verification, conflict checking before
//! writing, explicit reload instructions, and one-click undo.

use crate::conflicts::{Conflict, Kind};
use crate::i18n::{is_zh, pick};
use crate::keys::{parse_typed, trigger_text};
use crate::model::{AppInfo, CMD, CTRL, OPT, Scope, Shortcut, Trigger};
use crate::remap::{self, Applied, MenuAccess, Plan, Writer};
use crate::theme::{self, card, medium, pill, semi, th};
use crate::ui::keycaps;
use eframe::egui::{self, RichText, Stroke};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

/// Real-time conflict verdict for a proposed replacement trigger.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CandidateStatus {
    SameAsCurrent,
    FreeAll,
    FreeInApp { shared_count: usize },
    Conflicts { summary: String, global: bool },
}

struct ActiveRemap {
    target: Shortcut,
    shortcut_id: String,
    writer_label: &'static str,
    alternatives: Vec<Shortcut>,
    candidate: Option<Trigger>,
    custom_input: String,
    suggestions: Vec<Trigger>,
    preview: Option<Result<Plan, String>>,
    preview_for: Option<(String, Trigger)>,
}

/// Interactive remap drawer and undo state shared by Conflicts and Keyboard map.
#[derive(Default)]
pub struct RemapUi {
    active: Option<ActiveRemap>,
    /// `(ok, main_message, optional_reload_hint)` announced politely to AccessKit.
    notice: Option<(bool, String, Option<String>)>,
    /// Cached latest entry of `remap::applied_log()` so painting never reads disk per frame.
    cached_last_applied: Option<Option<Applied>>,
    /// Per-scan cache of `codesign` sandbox checks for `remap::MenuAccess`.
    signed_sandbox: RefCell<HashMap<String, bool>>,
    /// Isolated storage folder used by tests so they never touch the user's real history.
    #[cfg(test)]
    test_storage_dir: Option<std::path::PathBuf>,
}

impl RemapUi {
    pub fn is_open(&self) -> bool {
        self.active.is_some()
    }

    /// Clear cached sandbox checks and applied-log metadata after a scan completes.
    pub fn invalidate_caches(&mut self) {
        self.cached_last_applied = None;
        self.signed_sandbox.borrow_mut().clear();
        if let Some(act) = self.active.as_mut() {
            act.preview_for = None;
        }
    }

    pub fn sandbox_cache(&self) -> &RefCell<HashMap<String, bool>> {
        &self.signed_sandbox
    }

    pub fn can_remap(&self, s: &Shortcut, apps: &[AppInfo]) -> bool {
        let menus = MenuAccess::with_cache(apps, &self.signed_sandbox);
        remap::writer_for(s, &menus).is_ok()
    }

    /// Open the resolver for `target`, optionally pre-selecting `initial_candidate` and exposing
    /// sibling remappable conflict members (`alternatives`).
    pub fn open(
        &mut self,
        target: Shortcut,
        alternatives: Vec<Shortcut>,
        initial_candidate: Option<Trigger>,
        apps: &[AppInfo],
        used: &HashSet<Trigger>,
    ) {
        let menus = MenuAccess::with_cache(apps, &self.signed_sandbox);
        let Ok(writer) = remap::writer_for(&target, &menus) else {
            return;
        };
        let writer_label = writer.label();
        let shortcut_id = crate::agent::shortcut_id(&target);
        let suggestions = smart_suggestions(&target, &writer, used, 6);
        let candidate = initial_candidate.or_else(|| suggestions.first().cloned());
        let custom_input = candidate.as_ref().map(trigger_text).unwrap_or_default();
        self.active = Some(ActiveRemap {
            target,
            shortcut_id,
            writer_label,
            alternatives,
            candidate,
            custom_input,
            suggestions,
            preview: None,
            preview_for: None,
        });
        self.notice = None;
    }

    pub fn close(&mut self) {
        self.active = None;
    }

    fn load_applied_log(&self) -> Result<Vec<Applied>, String> {
        #[cfg(test)]
        if let Some(dir) = &self.test_storage_dir {
            return remap::applied_log_in(dir);
        }
        remap::applied_log()
    }

    fn apply_plan(&self, plan: &Plan) -> Result<Applied, String> {
        #[cfg(test)]
        if let Some(dir) = &self.test_storage_dir {
            return remap::apply_in(dir, plan);
        }
        remap::apply(plan)
    }

    fn undo_last_applied(&self) -> Result<(Applied, bool), String> {
        #[cfg(test)]
        if let Some(dir) = &self.test_storage_dir {
            return remap::undo_last_in(dir);
        }
        remap::undo_last()
    }

    fn last_applied(&mut self) -> Option<Applied> {
        if self.cached_last_applied.is_none() {
            let latest = self.load_applied_log().ok().and_then(|mut v| v.pop());
            self.cached_last_applied = Some(latest);
        }
        self.cached_last_applied.as_ref().and_then(Clone::clone)
    }

    /// Render the undo/status bar and (when open) the inline remap preview card.
    /// Returns `true` when a change was applied or undone and the caller must rescan.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        shortcuts: &[Shortcut],
        apps: &[AppInfo],
        used: &HashSet<Trigger>,
    ) -> bool {
        let mut rescan = false;

        if self.show_undo_and_status_bar(ui) {
            rescan = true;
        }
        if self.active.is_some() {
            ui.add_space(6.0);
            if self.show_resolver_card(ui, shortcuts, apps, used) {
                rescan = true;
            }
            ui.add_space(8.0);
        }
        rescan
    }

    fn show_undo_and_status_bar(&mut self, ui: &mut egui::Ui) -> bool {
        let last = self.last_applied();
        if self.notice.is_none() && last.is_none() {
            return false;
        }
        let t = th();
        let mut rescan = false;
        let mut dismiss_notice = false;
        let mut undo_clicked = false;

        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            if let Some((ok, msg, hint)) = &self.notice {
                ui.horizontal_wrapped(|ui| {
                    let badge_color = if *ok { t.good } else { t.clash };
                    let badge = if *ok {
                        pick("Remap updated", "已更新快捷键")
                    } else {
                        pick("Remap error", "改绑失败")
                    };
                    pill(ui, badge, badge_color);
                    let lbl = ui.label(RichText::new(msg).color(t.text).size(13.0));
                    ui.ctx().accesskit_node_builder(lbl.id, |n| {
                        n.set_live(egui::accesskit::Live::Polite);
                    });
                    if let Some(after) = hint {
                        ui.label(RichText::new(format!("· {after}")).color(t.muted).size(12.5));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button(pick("Dismiss", "关闭")).clicked() {
                            dismiss_notice = true;
                        }
                    });
                });
                if last.is_some() {
                    ui.add_space(4.0);
                }
            }
            if let Some(applied) = &last {
                ui.horizontal_wrapped(|ui| {
                    let p = &applied.plan;
                    let summary = if is_zh() {
                        format!(
                            "最近一次改绑：{} · {}（{} → {}）",
                            p.app, p.action, p.old_keys, p.new_keys
                        )
                    } else {
                        format!(
                            "Last remap: {} · {} ({} → {})",
                            p.app, p.action, p.old_keys, p.new_keys
                        )
                    };
                    ui.label(RichText::new(summary).color(t.text2).size(12.5));
                    let btn_label = if applied.pending {
                        pick("Recover / Undo", "恢复 / 撤销")
                    } else {
                        pick("Undo last remap", "撤销上次改绑")
                    };
                    if ui.small_button(btn_label).clicked() {
                        undo_clicked = true;
                    }
                });
            }
        });
        ui.add_space(6.0);

        if dismiss_notice {
            self.notice = None;
        }
        if undo_clicked {
            match self.undo_last_applied() {
                Ok((undone, restored)) => {
                    self.cached_last_applied = None;
                    let p = undone.plan;
                    let msg = if restored {
                        if is_zh() {
                            format!("已撤销 {} · {}，恢复为 {}。", p.app, p.action, p.old_keys)
                        } else {
                            format!("Undid {} · {} — restored {}.", p.app, p.action, p.old_keys)
                        }
                    } else if is_zh() {
                        format!("已清理未完成的改绑记录（{} · {}）。", p.app, p.action)
                    } else {
                        format!("Cleared unfinished remap record for {} · {}.", p.app, p.action)
                    };
                    self.notice = Some((true, msg, Some(p.after_apply)));
                    rescan = true;
                }
                Err(err) => {
                    self.notice = Some((false, err, None));
                }
            }
        }
        rescan
    }

    fn show_resolver_card(
        &mut self,
        ui: &mut egui::Ui,
        shortcuts: &[Shortcut],
        apps: &[AppInfo],
        used: &HashSet<Trigger>,
    ) -> bool {
        let t = th();
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.close();
            return false;
        }

        let mut close = false;
        let mut switch_target: Option<Shortcut> = None;
        let mut apply_plan: Option<Plan> = None;

        // Refresh cached proposal whenever `(shortcut_id, candidate)` changes.
        if let Some(act) = self.active.as_mut() {
            match &act.candidate {
                Some(cand) => {
                    let want = (act.shortcut_id.clone(), cand.clone());
                    if act.preview_for.as_ref() != Some(&want) {
                        let menus = MenuAccess::with_cache(apps, &self.signed_sandbox);
                        act.preview = Some(remap::propose(&act.target, &act.shortcut_id, cand, &menus));
                        act.preview_for = Some(want);
                    }
                }
                None => {
                    act.preview = None;
                    act.preview_for = None;
                }
            }
        }

        let Some(act) = self.active.as_mut() else {
            return false;
        };

        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Header row: target app, action, current keys, writer badge, Close button.
            ui.horizontal_wrapped(|ui| {
                ui.label(semi(pick("Remap shortcut", "改绑快捷键")).size(15.0).color(t.text));
                ui.add_space(4.0);
                crate::icons::show(ui, act.target.bundle.as_deref(), &act.target.app, 18.0);
                ui.label(medium(&act.target.app).size(13.5).color(t.text));
                ui.label(RichText::new("·").color(t.muted));
                ui.label(RichText::new(&act.target.action).size(13.5).color(t.text2));
                keycaps(ui, &act.target.trigger, 12.0);
                pill(ui, localized_writer_label(act.writer_label), t.accent);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button(pick("Close", "关闭")).clicked() {
                        close = true;
                    }
                });
            });

            // Sibling conflict member switcher when a conflict has >1 remappable shortcut.
            if act.alternatives.len() > 1 {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(pick("Shortcut to move:", "选择要调整的项：")).size(12.5).color(t.muted));
                    for alt in &act.alternatives {
                        let alt_id = crate::agent::shortcut_id(alt);
                        let is_cur = alt_id == act.shortcut_id;
                        let label = format!("{} · {}", alt.app, alt.action);
                        let resp = ui.selectable_label(is_cur, RichText::new(&label).size(12.5));
                        if resp.clicked() && !is_cur {
                            switch_target = Some(alt.clone());
                        }
                    }
                });
            }

            // Suggested conflict-free keys.
            if !act.suggestions.is_empty() {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(pick("Conflict-free suggestions:", "无冲突推荐按键："))
                            .size(12.5)
                            .color(t.muted),
                    );
                    for sug in &act.suggestions {
                        let selected = act.candidate.as_ref() == Some(sug);
                        if keycap_choice_button(ui, sug, selected).clicked() {
                            act.candidate = Some(sug.clone());
                            act.custom_input = trigger_text(sug);
                        }
                    }
                });
            }

            // Custom replacement input + real-time clash verdict.
            ui.add_space(6.0);
            let mut candidate_status: Option<CandidateStatus> = None;
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(pick("New keys:", "新快捷键：")).size(12.5).color(t.muted));
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut act.custom_input)
                        .desired_width(210.0)
                        .hint_text(pick("e.g. cmd shift j", "例如 cmd shift j")),
                );
                ui.ctx().accesskit_node_builder(edit.id, |n| {
                    n.set_label(pick("New replacement shortcut", "新的替换快捷键"));
                });
                if edit.changed() {
                    act.candidate = parse_typed(&act.custom_input);
                }

                if let Some(cand) = &act.candidate {
                    let status = check_candidate(&act.target, cand, shortcuts);
                    match &status {
                        CandidateStatus::FreeAll => {
                            pill(ui, pick("Free across all scanned apps", "全部已扫描应用中空闲"), t.good);
                        }
                        CandidateStatus::FreeInApp { shared_count } => {
                            let label = if is_zh() {
                                format!("在 {} 中空闲（另有 {shared_count} 个应用使用）", act.target.app)
                            } else {
                                format!(
                                    "Free in {} (used in {shared_count} other app{})",
                                    act.target.app,
                                    if *shared_count == 1 { "" } else { "s" }
                                )
                            };
                            pill(ui, &label, t.good);
                        }
                        CandidateStatus::Conflicts { summary, global } => {
                            let color = if *global { t.clash } else { t.blocks };
                            let label = if is_zh() {
                                format!("冲突：{summary}")
                            } else {
                                format!("Conflicts with {summary}")
                            };
                            pill(ui, &label, color);
                        }
                        CandidateStatus::SameAsCurrent => {
                            pill(ui, pick("Same as current keys", "与当前按键相同"), t.muted);
                        }
                    }
                    candidate_status = Some(status);
                } else if !act.custom_input.trim().is_empty() {
                    pill(ui, pick("Type modifier + key (e.g. cmd shift j)", "请输入修饰键 + 按键（如 cmd shift j）"), t.warn);
                }
            });

            // Exact diff preview & apply controls.
            ui.add_space(6.0);
            match &act.preview {
                Some(Ok(plan)) => {
                    let diff = plan.diff();
                    egui::Frame::new()
                        .fill(t.raised)
                        .corner_radius(egui::CornerRadius::same(8))
                        .stroke(Stroke::new(1.0, t.line))
                        .inner_margin(egui::Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(
                                RichText::new(pick("Preview of exact change (nothing written yet):", "变更预览（尚未写入）："))
                                    .size(12.0)
                                    .color(t.muted),
                            );
                            ui.add_space(2.0);
                            egui::ScrollArea::vertical()
                                .id_salt("remap-diff-preview")
                                .max_height(160.0)
                                .auto_shrink([false, true])
                                .show(ui, |ui| {
                                    for line in diff.lines() {
                                        let color = if line.starts_with("+ ") {
                                            t.good
                                        } else if line.starts_with("- ") {
                                            t.clash
                                        } else if line.starts_with("@@") || line.starts_with("---") || line.starts_with("+++") {
                                            t.muted
                                        } else {
                                            t.text2
                                        };
                                        ui.add(
                                            egui::Label::new(RichText::new(line).monospace().size(12.0).color(color)).wrap(),
                                        );
                                    }
                                });
                        });
                    ui.add_space(6.0);
                    let creates_conflict = matches!(candidate_status, Some(CandidateStatus::Conflicts { .. }));
                    ui.horizontal_wrapped(|ui| {
                        let (btn_text, btn_fill) = if creates_conflict {
                            (pick("Apply anyway", "仍要应用"), t.warn)
                        } else {
                            (pick("Apply change", "应用更改"), t.accent)
                        };
                        let apply_btn = egui::Button::new(semi(btn_text).size(13.0).color(t.on_accent)).fill(btn_fill);
                        if ui.add(apply_btn).clicked() {
                            apply_plan = Some(plan.clone());
                        }
                        if ui.button(pick("Cancel", "取消")).clicked() {
                            close = true;
                        }
                        if creates_conflict {
                            ui.label(
                                RichText::new(pick(
                                    "Warning: this key already clashes with another shortcut.",
                                    "注意：此组合键与其他快捷键冲突。",
                                ))
                                .size(12.0)
                                .color(t.warn),
                            );
                        } else {
                            ui.label(
                                RichText::new(format!("{} {}", pick("After apply:", "生效方式："), plan.after_apply))
                                    .size(12.0)
                                    .color(t.muted),
                            );
                        }
                    });
                }
                Some(Err(err)) => {
                    let err_lbl = ui.label(RichText::new(err).color(t.warn).size(12.5));
                    ui.ctx().accesskit_node_builder(err_lbl.id, |n| {
                        n.set_live(egui::accesskit::Live::Polite);
                    });
                }
                None => {
                    ui.label(
                        RichText::new(pick(
                            "Pick a suggested key above or type a replacement to preview the exact change.",
                            "选择上方推荐按键或输入新快捷键，以预览确切变更。",
                        ))
                        .size(12.5)
                        .color(t.muted),
                    );
                }
            }
        });

        if let Some(new_target) = switch_target {
            let alts = self.active.as_ref().map(|a| a.alternatives.clone()).unwrap_or_default();
            let cand = self.active.as_ref().and_then(|a| a.candidate.clone());
            self.open(new_target, alts, cand, apps, used);
            return false;
        }
        if close {
            self.close();
            return false;
        }
        if let Some(plan) = apply_plan {
            match self.apply_plan(&plan) {
                Ok(done) => {
                    let p = done.plan;
                    let msg = if is_zh() {
                        format!("已将 {} · {} 从 {} 改绑为 {}。", p.app, p.action, p.old_keys, p.new_keys)
                    } else {
                        format!("Remapped {} · {} from {} to {}.", p.app, p.action, p.old_keys, p.new_keys)
                    };
                    self.cached_last_applied = None;
                    self.active = None;
                    self.notice = Some((true, msg, Some(p.after_apply)));
                    return true;
                }
                Err(err) => {
                    self.notice = Some((false, err, None));
                }
            }
        }
        false
    }
}

/// Interactive keycap pill button for picking a suggested free key (accessible + focus ring).
pub fn keycap_choice_button(ui: &mut egui::Ui, trigger: &Trigger, selected: bool) -> egui::Response {
    let t = th();
    let text = trigger_text(trigger);
    let fill = if selected { t.tint(t.accent, 0.24) } else { t.raised };
    let border = if selected { t.accent } else { t.keycap_line };
    let btn = egui::Button::new(medium(&text).size(12.0).color(t.text))
        .fill(fill)
        .stroke(Stroke::new(if selected { 1.5 } else { 1.0 }, border))
        .corner_radius(egui::CornerRadius::same(7));
    let resp = ui.add(btn);
    let spoken = if is_zh() {
        format!("改绑为 {text}")
    } else {
        format!("Remap to {text}")
    };
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, &spoken));
    theme::focus_ring(ui, &resp, 7);
    resp
}

fn localized_writer_label(raw: &'static str) -> &'static str {
    if !is_zh() {
        return raw;
    }
    match raw {
        "AeroSpace config file" => "AeroSpace 配置文件",
        "OmniWM config file" => "OmniWM 配置文件",
        "skhd config file" => "skhd 配置文件",
        "macOS App Shortcut (NSUserKeyEquivalents)" => "macOS App 快捷键（NSUserKeyEquivalents）",
        _ => raw,
    }
}

/// Check whether moving `target` to `candidate` would collide with any existing enabled shortcut.
pub fn check_candidate(target: &Shortcut, candidate: &Trigger, all: &[Shortcut]) -> CandidateStatus {
    if candidate == &target.trigger {
        return CandidateStatus::SameAsCurrent;
    }
    let target_owner = target.owner();
    let mut shared_count = 0usize;
    let mut best_conflict: Option<(bool, String)> = None;

    for other in all.iter().filter(|s| s.enabled && s.scope != Scope::Mode) {
        if other.trigger != *candidate {
            continue;
        }
        let same_row = other.owner().eq_ignore_ascii_case(&target_owner)
            && other.action == target.action
            && other.origin == target.origin
            && other.detail == target.detail;
        if same_row {
            continue;
        }
        let same_owner = other.owner().eq_ignore_ascii_case(&target_owner);
        let global_overlap = match (target.scope, other.scope) {
            (Scope::Global, Scope::Global) => !target.passthrough && !other.passthrough,
            (Scope::Global, Scope::App) => !target.passthrough && target.applies_in(&other.owner()),
            (Scope::App, Scope::Global) => !other.passthrough && other.applies_in(&target_owner),
            _ => false,
        };
        if global_overlap {
            return CandidateStatus::Conflicts {
                summary: format!("{}: {}", other.app, other.action),
                global: true,
            };
        }
        if same_owner && target.scope == Scope::App && other.scope == Scope::App {
            if best_conflict.is_none() {
                best_conflict = Some((false, format!("{}: {}", other.app, other.action)));
            }
            continue;
        }
        if target.scope == Scope::App && other.scope == Scope::App && !same_owner {
            shared_count += 1;
        }
    }

    if let Some((global, summary)) = best_conflict {
        return CandidateStatus::Conflicts { summary, global };
    }
    if shared_count == 0 {
        CandidateStatus::FreeAll
    } else {
        CandidateStatus::FreeInApp { shared_count }
    }
}

/// Check if a candidate trigger is syntactically supported by `writer`.
pub fn trigger_supported_by_writer(writer: &Writer, trigger: &Trigger, sides: crate::model::ModifierConstraints) -> bool {
    match writer {
        Writer::Aerospace { .. } => remap::aerospace_binding(trigger, false).is_ok(),
        Writer::Omniwm { .. } => remap::omniwm_binding(trigger).is_ok(),
        Writer::Skhd { .. } => remap::skhd_binding(trigger, sides).is_ok(),
        Writer::MenuKeys { .. } => {
            matches!(trigger, Trigger::Combo { mods, .. } if mods & (CMD | OPT | CTRL) != 0)
                && remap::menu_equivalent(trigger).is_ok()
        }
    }
}

/// Up to `count` conflict-free ergonomic alternatives that the target's writer can actually write.
pub fn smart_suggestions(
    target: &Shortcut,
    writer: &Writer,
    used: &HashSet<Trigger>,
    count: usize,
) -> Vec<Trigger> {
    crate::fix::free_keys_near(&target.trigger, used, count.saturating_mul(3).max(8))
        .into_iter()
        .filter(|cand| trigger_supported_by_writer(writer, cand, target.modifiers))
        .take(count)
        .collect()
}

/// Active clashing/blocked shortcuts that can be safely remapped onto `free_trigger` from the Keyboard Map.
pub fn active_remappable_conflicts<'a>(
    conflicts: &[Conflict],
    shortcuts: &'a [Shortcut],
    apps: &[AppInfo],
    sandbox_cache: &RefCell<HashMap<String, bool>>,
    free_trigger: &Trigger,
    limit: usize,
) -> Vec<(&'a Shortcut, Kind)> {
    let menus = MenuAccess::with_cache(apps, sandbox_cache);
    let mut ranked: Vec<(u8, &'a Shortcut, Kind)> = Vec::new();
    let mut seen = HashSet::new();

    for c in conflicts {
        if !c.active_now || !matches!(c.kind, Kind::Clash | Kind::Blocks | Kind::InsideApp) {
            continue;
        }
        let rank = match c.kind {
            Kind::Clash => 0,
            Kind::Blocks => 1,
            Kind::InsideApp => 2,
            _ => 3,
        };
        for &idx in &c.members {
            let Some(s) = shortcuts.get(idx) else { continue };
            let id = crate::agent::shortcut_id(s);
            if !seen.insert(id) {
                continue;
            }
            let Ok(writer) = remap::writer_for(s, &menus) else { continue };
            if !trigger_supported_by_writer(&writer, free_trigger, s.modifiers) {
                continue;
            }
            if matches!(check_candidate(s, free_trigger, shortcuts), CandidateStatus::FreeAll | CandidateStatus::FreeInApp { .. }) {
                ranked.push((rank, s, c.kind));
            }
        }
    }
    ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.app.to_lowercase().cmp(&b.1.app.to_lowercase())));
    ranked.into_iter().take(limit).map(|(_, s, k)| (s, k)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Origin, SHIFT};
    use egui::accesskit::{Action, ActionRequest, Live, TreeId};

    fn aero_shortcut(path: &std::path::Path, trigger: Trigger) -> Shortcut {
        Shortcut::new("AeroSpace", "focus left", trigger, Scope::Global, Origin::ConfigFile)
            .bundle(Some(remap::AEROSPACE))
            .detail(format!("{} · [mode.main.binding] alt-h", path.display()))
    }

    #[test]
    fn check_candidate_distinguishes_free_shared_and_conflicting_targets() {
        let safari = Shortcut::new("Safari", "Show Sidebar", Trigger::combo(CMD | SHIFT, "L"), Scope::App, Origin::LiveMenu)
            .bundle(Some("com.apple.Safari"));
        let notes = Shortcut::new("Notes", "Toggle Checklist", Trigger::combo(CMD | SHIFT, "K"), Scope::App, Origin::LiveMenu)
            .bundle(Some("com.apple.Notes"));
        let raycast = Shortcut::new("Raycast", "Open", Trigger::combo(OPT, "Space"), Scope::Global, Origin::AppSettings)
            .bundle(Some("com.raycast.macos"));
        let all = [safari.clone(), notes, raycast];

        assert_eq!(check_candidate(&safari, &Trigger::combo(CMD | SHIFT, "L"), &all), CandidateStatus::SameAsCurrent);
        assert_eq!(check_candidate(&safari, &Trigger::combo(CMD | SHIFT, "J"), &all), CandidateStatus::FreeAll);
        assert_eq!(
            check_candidate(&safari, &Trigger::combo(CMD | SHIFT, "K"), &all),
            CandidateStatus::FreeInApp { shared_count: 1 }
        );
        assert!(matches!(
            check_candidate(&safari, &Trigger::combo(OPT, "Space"), &all),
            CandidateStatus::Conflicts { global: true, .. }
        ));
    }

    #[test]
    fn smart_suggestions_respect_writer_constraints() {
        let skhd = Shortcut::new("skhd", "focus west", Trigger::combo(OPT, ";"), Scope::Global, Origin::ConfigFile)
            .bundle(Some(remap::SKHD))
            .detail("/tmp/skhdrc · alt - 0x29");
        let writer = Writer::Skhd { path: "/tmp/skhdrc".into() };
        let suggestions = smart_suggestions(&skhd, &writer, &HashSet::new(), 5);
        assert!(!suggestions.is_empty());
        // skhd forbids punctuation keys; every suggestion must encode cleanly.
        assert!(suggestions.iter().all(|t| remap::skhd_binding(t, Default::default()).is_ok()));
    }

    #[test]
    fn interactive_resolver_previews_applies_and_undoes_aerospace_config_with_accesskit() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("aerospace.toml");
        let original = "[mode.main.binding]\nalt-h = 'focus left'\n";
        std::fs::write(&cfg, original).unwrap();

        let target = aero_shortcut(&cfg, Trigger::combo(OPT, "H"));
        let clasher = Shortcut::new("OtherTool", "Hide", Trigger::combo(OPT, "H"), Scope::Global, Origin::AppSettings)
            .bundle(Some("com.example.other"));
        let shortcuts = vec![target.clone(), clasher];
        let used = crate::fix::used_triggers(&shortcuts);
        let apps: Vec<AppInfo> = Vec::new();

        let mut ui_state = RemapUi {
            test_storage_dir: Some(dir.path().join("agent")),
            ..Default::default()
        };
        ui_state.open(target.clone(), vec![target], Some(Trigger::combo(OPT, "J")), &apps, &used);
        assert!(ui_state.is_open());

        let ctx = egui::Context::default();
        ctx.enable_accesskit();

        let run_frame = |state: &mut RemapUi, events| {
            let mut changed = false;
            let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                changed = state.show(ui, &shortcuts, &apps, &used);
            });
            out.textures_delta.clear();
            (out.platform_output.accesskit_update.unwrap().nodes, changed)
        };

        // First frame generates the diff preview and exposes accessible Apply change button.
        let (nodes, changed) = run_frame(&mut ui_state, vec![]);
        assert!(!changed);
        assert!(nodes.iter().any(|(_, n)| n.label() == Some("New replacement shortcut")));
        let (apply_id, _) = nodes.iter().find(|(_, n)| n.label() == Some("Apply change")).expect("Apply change button");

        // Trigger Apply via AccessKit click and verify file on disk updated atomically.
        let click_apply = ActionRequest { action: Action::Click, target_tree: TreeId::ROOT, target_node: *apply_id, data: None };
        let (_, changed) = run_frame(&mut ui_state, vec![egui::Event::AccessKitActionRequest(click_apply)]);
        assert!(changed);
        assert!(!ui_state.is_open());
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), "[mode.main.binding]\nalt-j = 'focus left'\n");

        // Next frame renders the polite status notice and Undo bar.
        let (after_apply, _) = run_frame(&mut ui_state, vec![]);
        assert!(after_apply.iter().any(|(_, n)| n.live() == Some(Live::Polite)));

        // Trigger Undo via AccessKit click and verify original file restored verbatim.
        let (undo_id, _) = after_apply.iter().find(|(_, n)| n.label() == Some("Undo last remap")).expect("Undo button");
        let click_undo = ActionRequest { action: Action::Click, target_tree: TreeId::ROOT, target_node: *undo_id, data: None };
        let (_, undone) = run_frame(&mut ui_state, vec![egui::Event::AccessKitActionRequest(click_undo)]);
        assert!(undone);
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), original);
    }

    #[test]
    fn active_remappable_conflicts_lists_active_clashes_for_keyboard_map_free_key() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("aerospace.toml");
        std::fs::write(&cfg, "[mode.main.binding]\nalt-h = 'focus left'\n").unwrap();
        let aero = aero_shortcut(&cfg, Trigger::combo(OPT, "H"));
        let other = Shortcut::new("Raycast", "Other", Trigger::combo(OPT, "H"), Scope::Global, Origin::AppSettings)
            .bundle(Some("com.raycast.macos"));
        let shortcuts = vec![aero, other];
        let conflicts = crate::conflicts::for_view(&shortcuts, false, &HashSet::new(), false);
        let cache = RefCell::new(HashMap::new());
        let candidates = active_remappable_conflicts(&conflicts, &shortcuts, &[], &cache, &Trigger::combo(OPT, "J"), 5);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].0.app, "AeroSpace");
        assert_eq!(candidates[0].1, Kind::Clash);
    }

    #[test]
    fn conflicting_candidate_shows_apply_anyway_warning_and_escape_dismisses() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("aerospace.toml");
        std::fs::write(&cfg, "[mode.main.binding]\nalt-h = 'focus left'\n").unwrap();

        let target = aero_shortcut(&cfg, Trigger::combo(OPT, "H"));
        let occupied = Shortcut::new("Raycast", "Clipboard", Trigger::combo(OPT, "K"), Scope::Global, Origin::AppSettings)
            .bundle(Some("com.raycast.macos"));
        let shortcuts = vec![target.clone(), occupied];
        let used = crate::fix::used_triggers(&shortcuts);

        let mut ui_state = RemapUi {
            test_storage_dir: Some(dir.path().join("agent")),
            ..Default::default()
        };
        ui_state.open(target.clone(), vec![target], Some(Trigger::combo(OPT, "K")), &[], &used);

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui_state.show(ui, &shortcuts, &[], &used);
        });
        out.textures_delta.clear();
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        assert!(nodes.iter().any(|(_, n)| n.label() == Some("Apply anyway")));
        assert!(!nodes.iter().any(|(_, n)| n.label() == Some("Apply change")));

        let esc = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let mut out = ctx.run_ui(egui::RawInput { events: vec![esc], ..Default::default() }, |ui| {
            ui_state.show(ui, &shortcuts, &[], &used);
        });
        out.textures_delta.clear();
        assert!(!ui_state.is_open());
    }
}
