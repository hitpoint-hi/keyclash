//! Interactive in-app conflict resolver and safe shortcut remapper.
//!
//! Powered directly by `crate::remap` (`writer_for`, `propose`, `Plan::diff`, `apply`,
//! `undo_expected`), keeping every safety guarantee: atomic backup, read-back verification,
//! conflict checking via `crate::conflicts::find`, explicit reload instructions, and locked undo.

use crate::conflicts::{Conflict, Kind};
use crate::i18n::{is_zh, pick};
use crate::keys::{check_typed, trigger_text};
use crate::model::{AppInfo, CMD, CTRL, OPT, SHIFT, Shortcut, Trigger};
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
    input_error: Option<String>,
    edit_id: Option<egui::Id>,
    other_text_focused_last_frame: bool,
    suggestions: Vec<Trigger>,
    preview: Option<Result<Plan, String>>,
    preview_for: Option<(String, Trigger)>,
    /// Cached `check_candidate` result keyed by `(scan_gen, shortcut_id, candidate)` so painting
    /// never runs `conflicts::find` every frame.
    cached_status: Option<(u64, String, Trigger, CandidateStatus)>,
}

/// Interactive remap drawer and undo state shared by Conflicts and Keyboard map.
#[derive(Default)]
pub struct RemapUi {
    active: Option<ActiveRemap>,
    /// `(ok, main_message, optional_reload_hint)` announced politely to AccessKit.
    notice: Option<(bool, String, Option<String>)>,
    /// Cached latest entry of `remap::applied_log()` (or read error) so painting never reads disk per frame.
    cached_last_applied: Option<Result<Option<Applied>, String>>,
    /// If the user explicitly hid the Undo bar for `(plan_id, applied_at)`, keep it quiet until a newer remap occurs.
    hidden_undo: Option<(String, u64)>,
    /// One-shot flag telling the host ScrollArea (Conflicts tab) to snap to top so the newly opened
    /// resolver or error notice is never off-screen in a scrolled list.
    scroll_requested: bool,
    /// Per-scan cache of `codesign` sandbox checks for `remap::MenuAccess`.
    signed_sandbox: RefCell<HashMap<String, bool>>,
    /// Isolated storage folder used by tests so they never touch the user's real history.
    #[cfg(test)]
    test_storage_dir: Option<std::path::PathBuf>,
}

impl RemapUi {
    #[cfg(test)]
    pub fn with_test_storage(dir: std::path::PathBuf) -> Self {
        Self { test_storage_dir: Some(dir), ..Default::default() }
    }

    pub fn is_open(&self) -> bool {
        self.active.is_some()
    }

    pub fn take_scroll_request(&mut self) -> bool {
        std::mem::take(&mut self.scroll_requested)
    }

    /// Refresh undo history metadata and synchronize any open resolver target/alternatives with
    /// fresh scan data. Does NOT drop `signed_sandbox`, avoiding per-app-switch `codesign` stalls.
    pub fn sync_with_scan(&mut self, shortcuts: &[Shortcut], apps: &[AppInfo], used: &HashSet<Trigger>) {
        self.cached_last_applied = None;
        let Some(act) = self.active.as_mut() else {
            return;
        };
        let menus = MenuAccess::with_cache(apps, &self.signed_sandbox);
        let refreshed_target = shortcuts
            .iter()
            .find(|s| crate::agent::shortcut_id(s) == act.shortcut_id)
            .cloned();
        match refreshed_target {
            Some(new_target) => match remap::writer_for(&new_target, &menus) {
                Ok(writer) => {
                    act.writer_label = writer.label();
                    act.suggestions = smart_suggestions(&new_target, &writer, used, 6);
                    act.target = new_target;
                    let alt_ids: HashSet<String> = act.alternatives.iter().map(crate::agent::shortcut_id).collect();
                    act.alternatives = shortcuts
                        .iter()
                        .filter(|s| {
                            alt_ids.contains(&crate::agent::shortcut_id(s))
                                && remap::writer_for(s, &menus).is_ok()
                        })
                        .cloned()
                        .collect();
                    act.preview_for = None;
                    act.cached_status = None;
                }
                Err(_) => {
                    self.active = None;
                }
            },
            None => {
                self.active = None;
            }
        }
    }

    /// Clear cached `codesign` sandbox checks when a full app scan refreshes installed bundles.
    pub fn invalidate_sandbox_cache(&mut self) {
        self.signed_sandbox.borrow_mut().clear();
    }

    pub fn sandbox_cache(&self) -> &RefCell<HashMap<String, bool>> {
        &self.signed_sandbox
    }

    pub fn can_remap(&self, s: &Shortcut, apps: &[AppInfo]) -> bool {
        let menus = MenuAccess::with_cache(apps, &self.signed_sandbox);
        remap::writer_for(s, &menus).is_ok()
    }

    pub fn supports_trigger(&self, s: &Shortcut, trigger: &Trigger, apps: &[AppInfo]) -> bool {
        let menus = MenuAccess::with_cache(apps, &self.signed_sandbox);
        remap::writer_for(s, &menus)
            .is_ok_and(|w| trigger_supported_by_writer(&w, trigger, s.modifiers))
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
        let candidate = initial_candidate
            .filter(|t| is_safe_remap_trigger(t).is_ok())
            .or_else(|| suggestions.first().cloned());
        let custom_input = candidate.as_ref().map(trigger_text).unwrap_or_default();
        self.active = Some(ActiveRemap {
            target,
            shortcut_id,
            writer_label,
            alternatives,
            candidate,
            custom_input,
            input_error: None,
            edit_id: None,
            other_text_focused_last_frame: false,
            suggestions,
            preview: None,
            preview_for: None,
            cached_status: None,
        });
        self.notice = None;
        self.scroll_requested = true;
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

    fn undo_expected(&self, plan_id: &str, applied_at: u64) -> Result<(Applied, bool), String> {
        #[cfg(test)]
        if let Some(dir) = &self.test_storage_dir {
            return remap::undo_expected_in(dir, plan_id, applied_at);
        }
        remap::undo_expected(plan_id, applied_at)
    }

    fn last_applied(&mut self) -> Result<Option<Applied>, String> {
        if self.cached_last_applied.is_none() {
            let latest = self.load_applied_log().map(|mut v| v.pop());
            self.cached_last_applied = Some(latest);
        }
        self.cached_last_applied.as_ref().cloned().unwrap_or(Ok(None))
    }

    /// Render the undo/status bar and (when open) the inline remap preview card.
    /// Returns `true` when a change was applied or undone and the caller must rescan.
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        shortcuts: &[Shortcut],
        apps: &[AppInfo],
        used: &HashSet<Trigger>,
        scan_gen: u64,
        scanning: bool,
    ) -> bool {
        let mut rescan = false;

        if self.show_undo_and_status_bar(ui) {
            rescan = true;
        }
        if self.active.is_some() {
            ui.add_space(4.0);
            if self.show_resolver_card(ui, shortcuts, apps, used, scan_gen, scanning) {
                rescan = true;
            }
            ui.add_space(4.0);
        }
        rescan
    }

    fn show_undo_and_status_bar(&mut self, ui: &mut egui::Ui) -> bool {
        let log_state = self.last_applied();
        let (last_raw, log_err) = match log_state {
            Ok(item) => (item, None),
            Err(err) => (None, Some(err)),
        };
        let last = last_raw.filter(|applied| {
            self.hidden_undo
                .as_ref()
                .is_none_or(|(id, at)| id != &applied.plan.plan_id || *at != applied.applied_at)
        });
        if self.notice.is_none() && last.is_none() && log_err.is_none() {
            return false;
        }
        let t = th();
        let mut rescan = false;
        let mut dismiss_notice = false;
        let mut hide_undo: Option<(String, u64)> = None;
        let mut undo_clicked: Option<(String, u64)> = None;

        egui::Frame::new()
            .fill(t.card)
            .corner_radius(egui::CornerRadius::same(10))
            .stroke(Stroke::new(1.0, t.line))
            .inner_margin(egui::Margin::symmetric(12, 6))
            .show(ui, |ui| {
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
                        let lbl = ui.label(RichText::new(msg).color(t.text).size(12.5));
                        ui.ctx().accesskit_node_builder(lbl.id, |n| {
                            n.set_live(egui::accesskit::Live::Polite);
                        });
                        if let Some(after) = hint {
                            ui.label(RichText::new(format!("· {after}")).color(t.muted).size(12.0));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button(pick("Dismiss", "关闭")).clicked() {
                                dismiss_notice = true;
                            }
                        });
                    });
                    if last.is_some() || log_err.is_some() {
                        ui.add_space(3.0);
                    }
                }
                if let Some(err) = &log_err {
                    ui.horizontal_wrapped(|ui| {
                        pill(ui, pick("Undo history unreadable", "撤销记录无法读取"), t.warn);
                        let lbl = ui.label(RichText::new(err).color(t.text2).size(12.0));
                        ui.ctx().accesskit_node_builder(lbl.id, |n| {
                            n.set_live(egui::accesskit::Live::Polite);
                        });
                    });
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
                        ui.label(RichText::new(summary).color(t.text2).size(12.0));
                        let btn_label = if applied.pending {
                            pick("Recover / Undo", "恢复 / 撤销")
                        } else {
                            pick("Undo last remap", "撤销上次改绑")
                        };
                        if ui.small_button(btn_label).clicked() {
                            undo_clicked = Some((p.plan_id.clone(), applied.applied_at));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if !applied.pending && ui.small_button(pick("Hide", "隐藏")).clicked() {
                                hide_undo = Some((p.plan_id.clone(), applied.applied_at));
                            }
                        });
                    });
                }
            });
        ui.add_space(4.0);

        if dismiss_notice {
            self.notice = None;
        }
        if let Some(key) = hide_undo {
            self.hidden_undo = Some(key);
        }
        if let Some((plan_id, applied_at)) = undo_clicked {
            match self.undo_expected(&plan_id, applied_at) {
                Ok((undone, restored)) => {
                    self.cached_last_applied = None;
                    self.hidden_undo = None;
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
                    self.scroll_requested = true;
                    rescan = true;
                }
                Err(err) => {
                    self.cached_last_applied = None;
                    self.hidden_undo = None;
                    self.notice = Some((false, err, None));
                    self.scroll_requested = true;
                }
            }
        }
        rescan
    }

    #[allow(clippy::too_many_arguments)]
    fn show_resolver_card(
        &mut self,
        ui: &mut egui::Ui,
        shortcuts: &[Shortcut],
        apps: &[AppInfo],
        used: &HashSet<Trigger>,
        scan_gen: u64,
        scanning: bool,
    ) -> bool {
        let t = th();
        // Only let Escape close the resolver when focus is NOT in an unrelated text field (e.g. search).
        // egui's TextEdit surrenders focus on Escape before widgets below it run in the same frame,
        // so also check `other_text_focused_last_frame`.
        let (resolver_edit_id, prev_other_focus) = self
            .active
            .as_ref()
            .map(|a| (a.edit_id, a.other_text_focused_last_frame))
            .unwrap_or((None, false));
        let focused = ui.memory(|m| m.focused());
        let focused_other_text = focused.is_some_and(|id| {
            Some(id) != resolver_edit_id && egui::TextEdit::load_state(ui.ctx(), id).is_some()
        });
        if let Some(act) = self.active.as_mut() {
            act.other_text_focused_last_frame = focused_other_text;
        }
        let popup_open = egui::Popup::is_any_open(ui.ctx());
        if !focused_other_text
            && !prev_other_focus
            && !popup_open
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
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
                ui.label(semi(pick("Remap shortcut", "改绑快捷键")).size(14.5).color(t.text));
                ui.add_space(4.0);
                crate::icons::show(ui, act.target.bundle.as_deref(), &act.target.app, 18.0);
                ui.label(medium(&act.target.app).size(13.0).color(t.text));
                ui.label(RichText::new("·").color(t.muted));
                ui.label(RichText::new(&act.target.action).size(13.0).color(t.text2));
                keycaps(ui, &act.target.trigger, 11.5);
                pill(ui, localized_writer_label(act.writer_label), t.accent);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.small_button(pick("Close", "关闭")).clicked() {
                        close = true;
                    }
                });
            });

            // Sibling conflict member switcher when a conflict has >1 remappable shortcut.
            if act.alternatives.len() > 1 {
                ui.add_space(3.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(pick("Shortcut to move:", "选择要调整的项：")).size(12.0).color(t.muted));
                    for alt in &act.alternatives {
                        let alt_id = crate::agent::shortcut_id(alt);
                        let is_cur = alt_id == act.shortcut_id;
                        let label = format!("{} · {}", alt.app, alt.action);
                        let resp = ui.selectable_label(is_cur, RichText::new(&label).size(12.0));
                        if resp.clicked() && !is_cur {
                            switch_target = Some(alt.clone());
                        }
                    }
                });
            }

            // Suggested conflict-free keys.
            if !act.suggestions.is_empty() {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(pick("Conflict-free suggestions:", "无冲突推荐按键："))
                            .size(12.0)
                            .color(t.muted),
                    );
                    for sug in &act.suggestions {
                        let selected = act.candidate.as_ref() == Some(sug);
                        if keycap_choice_button_for(ui, sug, selected, Some((&act.target.app, &act.target.action))).clicked() {
                            act.candidate = Some(sug.clone());
                            act.custom_input = trigger_text(sug);
                            act.input_error = None;
                        }
                    }
                });
            }

            // Custom replacement input + strict parser + cached real-time clash verdict.
            ui.add_space(4.0);
            let mut candidate_status: Option<CandidateStatus> = None;
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(pick("New keys:", "新快捷键：")).size(12.0).color(t.muted));
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut act.custom_input)
                        .desired_width(210.0)
                        .hint_text(pick("e.g. cmd shift j", "例如 cmd shift j")),
                );
                act.edit_id = Some(edit.id);
                ui.ctx().accesskit_node_builder(edit.id, |n| {
                    n.set_label(pick("New replacement shortcut", "新的替换快捷键"));
                });
                if edit.changed() {
                    match parse_remap_input(&act.custom_input) {
                        Ok(Some(trig)) => {
                            act.candidate = Some(trig);
                            act.input_error = None;
                        }
                        Ok(None) => {
                            act.candidate = None;
                            act.input_error = None;
                        }
                        Err(err) => {
                            act.candidate = None;
                            act.input_error = Some(err);
                        }
                    }
                }

                if let Some(err) = &act.input_error {
                    let resp = pill(ui, err, t.warn);
                    ui.ctx().accesskit_node_builder(resp.id, |n| {
                        n.set_live(egui::accesskit::Live::Polite);
                    });
                } else if let Some(cand) = &act.candidate {
                    let status = match &act.cached_status {
                        Some((g, id, c, st)) if *g == scan_gen && id == &act.shortcut_id && c == cand => st.clone(),
                        _ => {
                            let st = check_candidate(&act.target, cand, shortcuts);
                            act.cached_status = Some((scan_gen, act.shortcut_id.clone(), cand.clone(), st.clone()));
                            st
                        }
                    };
                    let resp = match &status {
                        CandidateStatus::FreeAll => {
                            pill(ui, pick("Free across all scanned apps", "全部已扫描应用中空闲"), t.good)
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
                            pill(ui, &label, t.good)
                        }
                        CandidateStatus::Conflicts { summary, global } => {
                            let color = if *global { t.clash } else { t.blocks };
                            let label = if is_zh() {
                                format!("冲突：{summary}")
                            } else {
                                format!("Conflicts with {summary}")
                            };
                            pill(ui, &label, color)
                        }
                        CandidateStatus::SameAsCurrent => {
                            pill(ui, pick("Same as current keys", "与当前按键相同"), t.muted)
                        }
                    };
                    ui.ctx().accesskit_node_builder(resp.id, |n| {
                        n.set_live(egui::accesskit::Live::Polite);
                    });
                    candidate_status = Some(status);
                }
            });

            // Exact diff preview & apply controls.
            ui.add_space(4.0);
            match &act.preview {
                Some(Ok(plan)) => {
                    let diff = plan.diff();
                    egui::Frame::new()
                        .fill(t.raised)
                        .corner_radius(egui::CornerRadius::same(8))
                        .stroke(Stroke::new(1.0, t.line))
                        .inner_margin(egui::Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(
                                RichText::new(pick("Preview of exact change (nothing written yet):", "变更预览（尚未写入）："))
                                    .size(11.5)
                                    .color(t.muted),
                            );
                            ui.add_space(2.0);
                            egui::ScrollArea::vertical()
                                .id_salt("remap-diff-preview")
                                .max_height(100.0)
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
                                            egui::Label::new(RichText::new(line).monospace().size(11.5).color(color)).wrap(),
                                        );
                                    }
                                });
                        });
                    ui.add_space(4.0);
                    let creates_conflict = matches!(candidate_status, Some(CandidateStatus::Conflicts { .. }));
                    ui.horizontal_wrapped(|ui| {
                        let (btn_text, btn_fill) = if creates_conflict {
                            (pick("Apply anyway", "仍要应用"), t.warn)
                        } else {
                            (pick("Apply change", "应用更改"), t.accent)
                        };
                        let apply_btn = egui::Button::new(semi(btn_text).size(12.5).color(t.on_accent)).fill(btn_fill);
                        if ui.add_enabled(!scanning, apply_btn).clicked() {
                            apply_plan = Some(plan.clone());
                        }
                        if ui.button(pick("Cancel", "取消")).clicked() {
                            close = true;
                        }
                        if scanning {
                            ui.label(
                                RichText::new(pick(
                                    "Waiting for scan to finish before applying…",
                                    "请等待当前扫描完成后再应用…",
                                ))
                                .size(12.0)
                                .color(t.muted),
                            );
                        } else if creates_conflict {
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
                None if act.input_error.is_none() => {
                    ui.label(
                        RichText::new(pick(
                            "Pick a suggested key above or type a replacement to preview the exact change.",
                            "选择上方推荐按键或输入新快捷键，以预览确切变更。",
                        ))
                        .size(12.0)
                        .color(t.muted),
                    );
                }
                None => {}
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
                    self.hidden_undo = None;
                    self.active = None;
                    self.notice = Some((true, msg, Some(p.after_apply)));
                    self.scroll_requested = true;
                    return true;
                }
                Err(err) => {
                    // Refresh both undo history (in case a pending recovery record was left)
                    // and the cached proposal (in case the target file changed since preview).
                    self.cached_last_applied = None;
                    self.hidden_undo = None;
                    if let Some(act) = self.active.as_mut() {
                        act.preview_for = None;
                    }
                    self.notice = Some((false, err, None));
                    self.scroll_requested = true;
                }
            }
        }
        false
    }
}

/// Strictly parse custom remap text and reject tap/hold words, typos, multiple keys,
/// bare/Shift-only typing keys, or modifier-only inputs.
pub fn parse_remap_input(raw: &str) -> Result<Option<Trigger>, String> {
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let has_gesture_word = raw.split(|c: char| c.is_whitespace() || c == '+' || c == '-').any(|tok| {
        matches!(
            tok.to_ascii_lowercase().as_str(),
            "double" | "twice" | "triple" | "doubletap" | "hold" | "tap" | "press"
        )
    });
    if has_gesture_word {
        return Err(pick(
            "Enter a modifier plus a key (tap and hold gestures cannot be written here).",
            "请输入修饰键加主按键（此处不支持双击或长按手势）。",
        )
        .into());
    }
    let trigger = check_typed(raw)?;
    is_safe_remap_trigger(&trigger)?;
    Ok(Some(trigger))
}

fn is_function_key(key: &str) -> bool {
    key.strip_prefix('F')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=20).contains(&n))
}

/// Guard against remapping a shortcut onto a bare or Shift-only typing key (which would hijack
/// normal text entry) or onto modifier-only triggers unsupported by our writers.
pub fn is_safe_remap_trigger(trigger: &Trigger) -> Result<(), String> {
    match trigger {
        Trigger::Combo { mods, key } => {
            if (*mods & !SHIFT) == 0 && !is_function_key(key) {
                return Err(pick(
                    "Include Command, Option, Control, or Fn so normal typing is not intercepted.",
                    "请包含 Command、Option、Control 或 Fn，以免拦截正常打字。",
                )
                .into());
            }
            Ok(())
        }
        Trigger::ModTap { .. } | Trigger::ModHold { .. } => Err(pick(
            "Enter a modifier plus a key (for example cmd shift j).",
            "请输入修饰键加主按键（例如 cmd shift j）。",
        )
        .into()),
    }
}

/// Interactive keycap pill button for picking a suggested free key (accessible + focus ring).
pub fn keycap_choice_button_for(
    ui: &mut egui::Ui,
    trigger: &Trigger,
    selected: bool,
    target_hint: Option<(&str, &str)>,
) -> egui::Response {
    let t = th();
    let text = trigger_text(trigger);
    let fill = if selected { t.tint(t.accent, 0.24) } else { t.raised };
    let border = if selected { t.accent } else { t.keycap_line };
    let btn = egui::Button::new(medium(&text).size(12.0).color(t.text))
        .fill(fill)
        .stroke(Stroke::new(if selected { 1.5 } else { 1.0 }, border))
        .corner_radius(egui::CornerRadius::same(7));
    let mut resp = ui.add(btn);
    let spoken = match target_hint {
        Some((app, action)) => {
            if is_zh() {
                format!("将 {app} 的 {action} 改绑为 {text}")
            } else {
                format!("Remap {app}: {action} to {text}")
            }
        }
        None => {
            if is_zh() {
                format!("改绑为 {text}")
            } else {
                format!("Remap to {text}")
            }
        }
    };
    resp = resp.on_hover_text(&spoken);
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
        "macOS App Shortcuts (NSUserKeyEquivalents)" => "macOS App 快捷键（NSUserKeyEquivalents）",
        _ => raw,
    }
}

/// Check whether moving `target` to `candidate` would collide with any existing shortcut by running
/// the real `crate::conflicts::find` engine on a simulated copy with `target` moved.
pub fn check_candidate(target: &Shortcut, candidate: &Trigger, all: &[Shortcut]) -> CandidateStatus {
    if candidate == &target.trigger {
        return CandidateStatus::SameAsCurrent;
    }
    let target_owner = target.owner();
    let mut sim: Vec<Shortcut> = Vec::with_capacity(all.len() + 1);
    let mut skipped_target = false;
    for other in all {
        if !skipped_target
            && other.owner().eq_ignore_ascii_case(&target_owner)
            && other.action == target.action
            && other.origin == target.origin
            && other.detail == target.detail
            && other.trigger == target.trigger
        {
            skipped_target = true;
            continue;
        }
        sim.push(other.clone());
    }
    let mut moved = target.clone();
    moved.trigger = candidate.clone();
    moved.enabled = true;
    let moved_idx = sim.len();
    sim.push(moved);

    let groups = crate::conflicts::find(&sim);
    let mut worst_conflict: Option<(Kind, String)> = None;
    let mut shared_others: HashSet<usize> = HashSet::new();

    for group in groups {
        if !group.members.contains(&moved_idx) {
            continue;
        }
        if group.kind == Kind::Shared {
            for idx in group.members {
                if idx != moved_idx {
                    shared_others.insert(idx);
                }
            }
            continue;
        }
        let other = group
            .members
            .iter()
            .copied()
            .find(|&idx| idx != moved_idx)
            .and_then(|idx| sim.get(idx));
        let Some(other) = other else { continue };
        let replace = worst_conflict.as_ref().is_none_or(|(k, _)| group.kind < *k);
        if replace {
            worst_conflict = Some((group.kind, format!("{}: {}", other.app, other.action)));
        }
    }

    if let Some((kind, summary)) = worst_conflict {
        return CandidateStatus::Conflicts {
            summary,
            global: matches!(kind, Kind::Clash | Kind::Blocks | Kind::SameModifier),
        };
    }
    if shared_others.is_empty() {
        CandidateStatus::FreeAll
    } else {
        CandidateStatus::FreeInApp { shared_count: shared_others.len() }
    }
}

/// Check if a candidate trigger is both safe and syntactically supported by `writer`.
pub fn trigger_supported_by_writer(
    writer: &Writer,
    trigger: &Trigger,
    sides: crate::model::ModifierConstraints,
) -> bool {
    if is_safe_remap_trigger(trigger).is_err() {
        return false;
    }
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
pub fn active_remappable_conflicts(
    conflicts: &[Conflict],
    shortcuts: &[Shortcut],
    apps: &[AppInfo],
    sandbox_cache: &RefCell<HashMap<String, bool>>,
    free_trigger: &Trigger,
    limit: usize,
) -> Vec<(Shortcut, Kind)> {
    if is_safe_remap_trigger(free_trigger).is_err() {
        return Vec::new();
    }
    let menus = MenuAccess::with_cache(apps, sandbox_cache);
    let mut candidates: Vec<(u8, &Shortcut, Kind)> = Vec::new();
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
            candidates.push((rank, s, c.kind));
        }
    }
    // Sort by severity + app name FIRST so we stop calling `check_candidate` as soon as `limit` matches are found.
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.app.to_lowercase().cmp(&b.1.app.to_lowercase())));

    let mut out = Vec::with_capacity(limit);
    for (_, s, k) in candidates {
        if matches!(
            check_candidate(s, free_trigger, shortcuts),
            CandidateStatus::FreeAll | CandidateStatus::FreeInApp { .. }
        ) {
            out.push((s.clone(), k));
            if out.len() >= limit {
                break;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AppContext, ModifierConstraints, Origin, Scope};
    use egui::accesskit::{Action, ActionRequest, Live, TreeId};

    fn aero_shortcut(path: &std::path::Path, trigger: Trigger) -> Shortcut {
        Shortcut::new("AeroSpace", "focus left", trigger, Scope::Global, Origin::ConfigFile)
            .bundle(Some(remap::AEROSPACE))
            .detail(format!("{} · [mode.main.binding] alt-h", path.display()))
    }

    #[test]
    fn parse_remap_input_rejects_typos_gestures_multiple_keys_bare_and_shift_only_keys() {
        assert!(parse_remap_input("comand j").is_err(), "Typo in modifier must be rejected");
        assert!(parse_remap_input("cmd shfit j").is_err(), "Typo in second modifier must be rejected");
        assert!(parse_remap_input("cmd j k").is_err(), "Multiple keys must be rejected");
        assert!(parse_remap_input("cmd double j").is_err(), "Extra gesture word must be rejected");
        assert!(parse_remap_input("hold cmd j").is_err(), "Hold gesture word must be rejected");
        assert!(parse_remap_input("cmd j press").is_err(), "Press gesture word must be rejected");
        assert!(parse_remap_input("j").is_err(), "Bare typing key must be rejected");
        assert!(parse_remap_input("shift j").is_err(), "Shift-only typing key must be rejected");
        assert!(parse_remap_input("cmd").is_err(), "Modifier-only input must be rejected");
        assert_eq!(parse_remap_input("F5").unwrap(), Some(Trigger::combo(0, "F5")));
        assert_eq!(parse_remap_input("cmd shift j").unwrap(), Some(Trigger::combo(CMD | SHIFT, "J")));
        assert_eq!(parse_remap_input("   ").unwrap(), None);

        // OmniWM rejects unknown / junk keys instead of emitting broken bindings.
        assert!(remap::omniwm_binding(&Trigger::combo(CMD, "Keypad XYZ")).is_err());
        assert!(remap::omniwm_binding(&Trigger::combo(CMD, "F99")).is_err());
        assert!(remap::omniwm_binding(&Trigger::combo(CMD, "🎤")).is_err());
    }

    #[test]
    fn check_candidate_matches_conflicts_find_for_every_app_context_passthrough_optional_and_sides() {
        let safari = Shortcut::new("Safari", "Show Sidebar", Trigger::combo(CMD | SHIFT, "L"), Scope::App, Origin::LiveMenu)
            .bundle(Some("com.apple.Safari"));
        let notes = Shortcut::new("Notes", "Toggle Checklist", Trigger::combo(CMD | SHIFT, "K"), Scope::App, Origin::LiveMenu)
            .bundle(Some("com.apple.Notes"));
        let every_app = Shortcut::new("Every app", "Export PDF", Trigger::combo(CMD | SHIFT, "E"), Scope::App, Origin::AppSettings)
            .bundle(Some("*"));
        let mut only_safari = Shortcut::new("BTT", "Safari Action", Trigger::combo(CMD | SHIFT, "O"), Scope::App, Origin::AppSettings)
            .bundle(Some("com.hegenberg.BetterTouchTool"));
        only_safari.app_context = Some(AppContext::Only(vec!["com.apple.Safari".into()]));
        let mut passthrough_global = Shortcut::new("Monitor", "Observe", Trigger::combo(OPT, "P"), Scope::Global, Origin::AppSettings)
            .bundle(Some("com.example.monitor"));
        passthrough_global.passthrough = true;
        let mut karabiner = Shortcut::new("Karabiner", "Hyper Move", Trigger::combo(OPT, "K"), Scope::Global, Origin::ConfigFile)
            .bundle(Some("org.pqrs.Karabiner-Elements"));
        karabiner.modifiers.optional_left = SHIFT;
        karabiner.modifiers.optional_right = SHIFT;
        let mut left_opt = Shortcut::new("skhd", "Left Only", Trigger::combo(OPT, "R"), Scope::Global, Origin::ConfigFile)
            .bundle(Some(remap::SKHD));
        left_opt.modifiers.left = OPT;
        let mut right_opt_target = Shortcut::new("skhd", "Right Only", Trigger::combo(OPT, "T"), Scope::Global, Origin::ConfigFile)
            .bundle(Some(remap::SKHD));
        right_opt_target.modifiers.right = OPT;
        let global_target = Shortcut::new("AeroSpace", "focus left", Trigger::combo(OPT, "H"), Scope::Global, Origin::ConfigFile)
            .bundle(Some(remap::AEROSPACE));
        let macos_min = Shortcut::new("macOS", "Minimize", Trigger::combo(CMD, "M"), Scope::Global, Origin::BuiltInDefault)
            .bundle(Some(crate::sources::MACOS));
        let safari_min = Shortcut::new("Safari", "Minimize", Trigger::combo(CMD | OPT, "M"), Scope::App, Origin::LiveMenu)
            .bundle(Some("com.apple.Safari"));

        let all = [
            safari.clone(),
            notes,
            every_app,
            only_safari,
            passthrough_global,
            karabiner,
            left_opt,
            right_opt_target.clone(),
            global_target.clone(),
            macos_min,
            safari_min.clone(),
        ];

        assert_eq!(check_candidate(&safari, &Trigger::combo(CMD | SHIFT, "L"), &all), CandidateStatus::SameAsCurrent);
        assert_eq!(check_candidate(&safari, &Trigger::combo(CMD | SHIFT, "J"), &all), CandidateStatus::FreeAll);
        assert_eq!(check_candidate(&safari, &Trigger::combo(CMD | SHIFT, "K"), &all), CandidateStatus::FreeInApp { shared_count: 1 });
        assert!(matches!(check_candidate(&safari, &Trigger::combo(CMD | SHIFT, "E"), &all), CandidateStatus::Conflicts { global: false, .. }));
        assert!(matches!(check_candidate(&safari, &Trigger::combo(CMD | SHIFT, "O"), &all), CandidateStatus::Conflicts { global: false, .. }));
        assert!(matches!(check_candidate(&global_target, &Trigger::combo(OPT, "P"), &all), CandidateStatus::Conflicts { global: true, .. }));
        assert!(matches!(check_candidate(&global_target, &Trigger::combo(OPT | SHIFT, "K"), &all), CandidateStatus::Conflicts { global: true, .. }));
        assert_eq!(check_candidate(&right_opt_target, &Trigger::combo(OPT, "R"), &all), CandidateStatus::FreeAll);
        assert_eq!(
            check_candidate(&safari_min, &Trigger::combo(CMD, "M"), &all),
            CandidateStatus::FreeInApp { shared_count: 1 }
        );
    }

    #[test]
    fn smart_suggestions_respect_writer_constraints() {
        let skhd = Shortcut::new("skhd", "focus west", Trigger::combo(OPT, ";"), Scope::Global, Origin::ConfigFile)
            .bundle(Some(remap::SKHD))
            .detail("/tmp/skhdrc · alt - 0x29");
        let writer = Writer::Skhd { path: "/tmp/skhdrc".into() };
        let suggestions = smart_suggestions(&skhd, &writer, &HashSet::new(), 5);
        assert!(!suggestions.is_empty());
        assert!(suggestions.iter().all(|t| remap::skhd_binding(t, ModifierConstraints::default()).is_ok()));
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

        let run_frame = |state: &mut RemapUi, events, scanning| {
            let mut changed = false;
            let mut out = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                changed = state.show(ui, &shortcuts, &apps, &used, 1, scanning);
            });
            out.textures_delta.clear();
            (out.platform_output.accesskit_update.unwrap().nodes, changed)
        };

        // While scanning is true, Apply change must be disabled.
        let (scan_nodes, _) = run_frame(&mut ui_state, vec![], true);
        let (_, scan_apply) = scan_nodes.iter().find(|(_, n)| n.label() == Some("Apply change")).expect("Apply change button");
        assert!(scan_apply.is_disabled(), "Apply change must be disabled while scanning");

        let (nodes, changed) = run_frame(&mut ui_state, vec![], false);
        assert!(!changed);
        assert!(nodes.iter().any(|(_, n)| n.label() == Some("New replacement shortcut")));
        let (apply_id, apply_node) = nodes.iter().find(|(_, n)| n.label() == Some("Apply change")).expect("Apply change button");
        assert!(!apply_node.is_disabled());

        let click_apply = ActionRequest { action: Action::Click, target_tree: TreeId::ROOT, target_node: *apply_id, data: None };
        let (_, changed) = run_frame(&mut ui_state, vec![egui::Event::AccessKitActionRequest(click_apply)], false);
        assert!(changed);
        assert!(!ui_state.is_open());
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), "[mode.main.binding]\nalt-j = 'focus left'\n");

        let (after_apply, _) = run_frame(&mut ui_state, vec![], false);
        assert!(after_apply.iter().any(|(_, n)| n.live() == Some(Live::Polite)));

        let (undo_id, _) = after_apply.iter().find(|(_, n)| n.label() == Some("Undo last remap")).expect("Undo button");
        let click_undo = ActionRequest { action: Action::Click, target_tree: TreeId::ROOT, target_node: *undo_id, data: None };
        let (_, undone) = run_frame(&mut ui_state, vec![egui::Event::AccessKitActionRequest(click_undo)], false);
        assert!(undone);
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), original);
    }

    #[test]
    fn undo_button_refuses_to_revert_newer_external_remap_and_refreshes_bar() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("agent");
        let cfg_a = dir.path().join("a-aerospace.toml");
        let cfg_b = dir.path().join("b-aerospace.toml");
        std::fs::write(&cfg_a, "[mode.main.binding]\nalt-h = 'focus left'\n").unwrap();
        std::fs::write(&cfg_b, "[mode.main.binding]\nalt-l = 'focus right'\n").unwrap();

        let target_a = aero_shortcut(&cfg_a, Trigger::combo(OPT, "H"));
        let target_b = Shortcut::new("AeroSpace", "focus right", Trigger::combo(OPT, "L"), Scope::Global, Origin::ConfigFile)
            .bundle(Some(remap::AEROSPACE))
            .detail(format!("{} · [mode.main.binding] alt-l", cfg_b.display()));

        let menus = MenuAccess::new(&[]);
        let plan_a = remap::propose(&target_a, &crate::agent::shortcut_id(&target_a), &Trigger::combo(OPT, "J"), &menus).unwrap();
        remap::apply_in(&storage, &plan_a).unwrap();

        let mut ui_state = RemapUi {
            test_storage_dir: Some(storage.clone()),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        ctx.enable_accesskit();

        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui_state.show(ui, &[], &[], &HashSet::new(), 1, false);
        });
        out.textures_delta.clear();
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        let (undo_id, _) = nodes.iter().find(|(_, n)| n.label() == Some("Undo last remap")).expect("Undo button");

        let plan_b = remap::propose(&target_b, &crate::agent::shortcut_id(&target_b), &Trigger::combo(OPT, "K"), &menus).unwrap();
        remap::apply_in(&storage, &plan_b).unwrap();

        let click = ActionRequest { action: Action::Click, target_tree: TreeId::ROOT, target_node: *undo_id, data: None };
        let mut undone = false;
        let mut out2 = ctx.run_ui(egui::RawInput { events: vec![egui::Event::AccessKitActionRequest(click)], ..Default::default() }, |ui| {
            undone = ui_state.show(ui, &[], &[], &HashSet::new(), 1, false);
        });
        out2.textures_delta.clear();
        assert!(!undone);
        assert_eq!(std::fs::read_to_string(&cfg_b).unwrap(), "[mode.main.binding]\nalt-k = 'focus right'\n");
        assert_eq!(std::fs::read_to_string(&cfg_a).unwrap(), "[mode.main.binding]\nalt-j = 'focus left'\n");
        assert!(ui_state.notice.as_ref().is_some_and(|(ok, msg, _)| !ok && msg.contains("refreshed")));
        assert_eq!(ui_state.last_applied().unwrap().unwrap().plan.action, "focus right");
    }

    #[test]
    fn active_remappable_conflicts_lists_active_clashes_and_rejects_shift_only_free_keys() {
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
        assert!(active_remappable_conflicts(&conflicts, &shortcuts, &[], &cache, &Trigger::combo(SHIFT, "J"), 5).is_empty());
    }

    #[test]
    fn escape_in_unrelated_text_field_keeps_resolver_open_then_closes_when_unfocused() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("aerospace.toml");
        std::fs::write(&cfg, "[mode.main.binding]\nalt-h = 'focus left'\n").unwrap();

        let target = aero_shortcut(&cfg, Trigger::combo(OPT, "H"));
        let shortcuts = vec![target.clone()];
        let used = crate::fix::used_triggers(&shortcuts);

        let mut ui_state = RemapUi { test_storage_dir: Some(dir.path().join("agent")), ..Default::default() };
        ui_state.open(target.clone(), vec![target], Some(Trigger::combo(OPT, "J")), &[], &used);

        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 560.0));
        let mut search = String::new();
        let mut search_id = None;

        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                search_id = Some(ui.text_edit_singleline(&mut search).id);
                ui_state.show(ui, &shortcuts, &[], &used, 1, false);
            });
        });
        out.textures_delta.clear();

        ctx.memory_mut(|m| m.request_focus(search_id.unwrap()));
        let mut out_focus = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.text_edit_singleline(&mut search);
                ui_state.show(ui, &shortcuts, &[], &used, 1, false);
            });
        });
        out_focus.textures_delta.clear();

        let esc = egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let mut out2 = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events: vec![esc.clone()], ..Default::default() }, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.text_edit_singleline(&mut search);
                ui_state.show(ui, &shortcuts, &[], &used, 1, false);
            });
        });
        out2.textures_delta.clear();
        assert!(ui_state.is_open(), "Escape inside unrelated search field must not dismiss resolver");

        let mut out3 = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events: vec![esc], ..Default::default() }, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.text_edit_singleline(&mut search);
                ui_state.show(ui, &shortcuts, &[], &used, 1, false);
            });
        });
        out3.textures_delta.clear();
        assert!(!ui_state.is_open());
    }

    #[test]
    fn skhd_and_omniwm_configs_apply_and_undo_cleanly_through_remap_ui() {
        let dir = tempfile::tempdir().unwrap();
        let skhd_cfg = dir.path().join("skhdrc");
        let skhd_orig = "alt - h : yabai -m window --focus west\n";
        std::fs::write(&skhd_cfg, skhd_orig).unwrap();
        let skhd_target = Shortcut::new("skhd", "yabai -m window --focus west", Trigger::combo(OPT, "H"), Scope::Global, Origin::ConfigFile)
            .bundle(Some(remap::SKHD))
            .detail(format!("{} · alt - h", skhd_cfg.display()));

        let omni_cfg = dir.path().join("settings.toml");
        let omni_orig = "[[hotkeys]]\nid = \"focusLeft\"\nbinding = \"Option+H\"\n";
        std::fs::write(&omni_cfg, omni_orig).unwrap();
        let omni_target = Shortcut::new("OmniWM", "focusLeft", Trigger::combo(OPT, "H"), Scope::Global, Origin::ConfigFile)
            .bundle(Some(remap::OMNIWM))
            .detail(format!("{} · focusLeft = \"Option+H\"", omni_cfg.display()));

        let ctx = egui::Context::default();
        ctx.enable_accesskit();

        for (target, cfg_path, orig, expected_snippet) in [
            (skhd_target, &skhd_cfg, skhd_orig, "alt - j : yabai"),
            (omni_target, &omni_cfg, omni_orig, "binding = \"Option+J\""),
        ] {
            let storage = dir.path().join(format!("agent-{}", target.app));
            let mut ui_state = RemapUi { test_storage_dir: Some(storage), ..Default::default() };
            ui_state.open(target.clone(), vec![target.clone()], Some(Trigger::combo(OPT, "J")), &[], &HashSet::new());

            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui_state.show(ui, std::slice::from_ref(&target), &[], &HashSet::new(), 1, false);
            });
            out.textures_delta.clear();
            let nodes = out.platform_output.accesskit_update.unwrap().nodes;
            let (apply_id, _) = nodes.iter().find(|(_, n)| n.label() == Some("Apply change")).expect("Apply button");
            let click_apply = ActionRequest { action: Action::Click, target_tree: TreeId::ROOT, target_node: *apply_id, data: None };
            let mut out2 = ctx.run_ui(egui::RawInput { events: vec![egui::Event::AccessKitActionRequest(click_apply)], ..Default::default() }, |ui| {
                assert!(ui_state.show(ui, std::slice::from_ref(&target), &[], &HashSet::new(), 1, false));
            });
            out2.textures_delta.clear();
            assert!(std::fs::read_to_string(cfg_path).unwrap().contains(expected_snippet));

            let mut out3 = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui_state.show(ui, std::slice::from_ref(&target), &[], &HashSet::new(), 1, false);
            });
            out3.textures_delta.clear();
            let nodes3 = out3.platform_output.accesskit_update.unwrap().nodes;
            let (undo_id, _) = nodes3.iter().find(|(_, n)| n.label() == Some("Undo last remap")).expect("Undo button");
            let click_undo = ActionRequest { action: Action::Click, target_tree: TreeId::ROOT, target_node: *undo_id, data: None };
            let mut out4 = ctx.run_ui(egui::RawInput { events: vec![egui::Event::AccessKitActionRequest(click_undo)], ..Default::default() }, |ui| {
                assert!(ui_state.show(ui, std::slice::from_ref(&target), &[], &HashSet::new(), 1, false));
            });
            out4.textures_delta.clear();
            assert_eq!(std::fs::read_to_string(cfg_path).unwrap(), orig);
        }
    }
}
