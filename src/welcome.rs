//! The welcome page (first start) and the Settings window.

use crate::i18n::messages as tr;
use crate::i18n::LanguagePref;
use crate::launchers::raycast_import::{self, ImportError, RaycastSnapshot};
use crate::settings::{self, PanelKey};
use crate::theme::{card, checkbox, dot, medium, overline, segmented, semi, th};
use crate::updates::{Check, Checker, InstallMethod, InstallStatus, Manifest, Status as UpdateStatus};
use crate::usage;
use eframe::egui::{self, AtomExt as _, RichText};
use std::path::PathBuf;
use std::sync::mpsc;
use zeroize::{Zeroize, Zeroizing};

/// The welcome page. `count` is the tick box for the use counter. True when "Start" was clicked.
pub fn show(ui: &mut egui::Ui, count: &mut bool, logo: Option<&egui::TextureHandle>) -> bool {
    let t = th();
    let mut start = false;
    egui::ScrollArea::vertical().id_salt("welcome").auto_shrink([false, false]).show(ui, |ui| {
        let width = ui.available_width().min(640.0);
        let pad = ((ui.available_width() - width) / 2.0).max(0.0);
        ui.horizontal(|ui| {
            ui.add_space(pad);
            ui.vertical(|ui| {
                ui.set_width(width);
                ui.add_space(26.0);
                ui.horizontal(|ui| {
                    if let Some(tex) = logo {
                        let (r, _) = ui.allocate_exact_size(egui::vec2(64.0, 64.0), egui::Sense::hover());
                        egui::Image::new(tex).paint_at(ui, r);
                        ui.add_space(8.0);
                    }
                    ui.vertical(|ui| {
                        ui.add_space(6.0);
                        ui.label(semi(tr::welcome()).size(26.0).color(t.text));
                        let ver = tr::version(&crate::bundle::VERSION);
                        ui.label(RichText::new(ver).size(12.5).color(t.muted));
                    });
                });
                ui.add_space(10.0);
                ui.label(RichText::new(tr::purpose()).size(15.0).color(t.text));
                ui.add_space(12.0);
                for (title, text) in [
                    (
                        tr::reads_title(),
                        tr::reads_detail(),
                    ),
                    (
                        tr::permission_title(),
                        tr::permission_detail(),
                    ),
                    (
                        tr::storage_title(),
                        tr::storage_detail(),
                    ),
                ] {
                    card().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(overline(title));
                        ui.label(RichText::new(text).size(13.5).color(t.text2));
                    });
                    ui.add_space(6.0);
                }
                card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(overline(tr::choice()));
                    checkbox(ui, count, medium(tr::count_label()).size(14.0).color(t.text));
                    let detail = tr::counter_opt_in(&tr::count_detail());
                    ui.label(RichText::new(detail).size(13.0).color(t.text2));
                });
                ui.add_space(14.0);
                let button = egui::Button::new(semi(tr::start()).size(15.0).color(t.on_accent).atom_grow(true))
                    .fill(t.accent)
                    .min_size(egui::vec2(120.0, 34.0));
                if ui.add(button).clicked() {
                    start = true;
                }
                ui.add_space(24.0);
            });
        });
    });
    start
}

/// What the main window must do after a change in Settings.
#[derive(PartialEq, Eq, Debug)]
pub enum Change {
    Nothing,
    /// The panel key changed: read the shortcuts again, because the list holds this app's own hotkey.
    ScanAgain,
    ShowWelcome,
    CheckForUpdates,
    InstallUpdate,
}

/// Render release action controls; returns `true` when the user clicks to install an update in place.
pub(super) fn release_actions(ui: &mut egui::Ui, release: &Manifest, updates: &Checker) -> bool {
    let mut install_clicked = false;
    match updates.install_method {
        InstallMethod::Homebrew => {
            let command = "brew upgrade --cask keyclash";
            let id = ui.scope_id().with("brew_copied_until");
            let now = ui.input(|i| i.time);
            let copy_label = tr::copy(&command);
            if ui.small_button(copy_label).clicked() {
                ui.ctx().copy_text(command.into());
                ui.data_mut(|d| d.insert_temp(id, now + 2.0));
                ui.ctx().request_repaint_after(std::time::Duration::from_secs(2));
            }
            if ui.data(|d| d.get_temp::<f64>(id)).is_some_and(|until| now < until) {
                let copied = ui.label(RichText::new(tr::copied()).color(th().text2));
                ui.ctx().accesskit_node_builder(copied.id, |node| node.set_live(egui::accesskit::Live::Polite));
            }
            ui.hyperlink_to(tr::release_notes(), &release.release_notes_url);
        }
        InstallMethod::Direct => match &updates.install {
            InstallStatus::Installing(version) => {
                ui.spinner();
                let text = tr::updating(&version);
                let status = ui.label(RichText::new(text).color(th().text2));
                ui.ctx().accesskit_node_builder(status.id, |node| node.set_live(egui::accesskit::Live::Polite));
                ui.hyperlink_to(tr::release_notes(), &release.release_notes_url);
            }
            InstallStatus::ReadyToRelaunch => {
                let status = ui.label(RichText::new(tr::relaunching()).color(th().text2));
                ui.ctx().accesskit_node_builder(status.id, |node| node.set_live(egui::accesskit::Live::Polite));
            }
            InstallStatus::Failed(err) => {
                let msg = ui.label(RichText::new(err.message()).color(th().text));
                ui.ctx().accesskit_node_builder(msg.id, |node| node.set_live(egui::accesskit::Live::Polite));
                if err.retryable() && updates.can_install_in_place(release)
                    && ui.small_button(tr::retry()).clicked()
                {
                    install_clicked = true;
                }
                if *err != crate::updates::InstallError::RelaunchFailed {
                    ui.hyperlink_to(release.download_label(), &release.dmg_url);
                }
                ui.hyperlink_to(tr::release_notes(), &release.release_notes_url);
            }
            InstallStatus::Idle => {
                if updates.can_install_in_place(release) {
                    let button = ui
                        .small_button(release.update_label())
                        .on_hover_text(tr::install_update_tip());
                    if button.clicked() {
                        install_clicked = true;
                    }
                } else {
                    ui.hyperlink_to(release.download_label(), &release.dmg_url);
                }
                ui.hyperlink_to(tr::release_notes(), &release.release_notes_url);
            }
        },
    }
    install_clicked
}

fn update_settings(ui: &mut egui::Ui, s: &settings::Settings, updates: &Checker) -> Change {
    let t = th();
    card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(semi(tr::updates()).size(15.0).color(t.text));
        let mut automatic = s.automatic_update_checks;
        if checkbox(ui, &mut automatic, medium(tr::automatic_checks()).size(14.0).color(t.text)).changed() {
            settings::update(|s| s.automatic_update_checks = automatic);
            ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
        }
        ui.label(
            RichText::new(tr::update_privacy())
            .size(13.0)
            .color(t.text2),
        );
        ui.horizontal_wrapped(|ui| {
            let busy = matches!(updates.status, UpdateStatus::Checking(Check::Manual)) || updates.is_installing();
            let mut action = if ui.add_enabled(!busy, egui::Button::new(tr::check_updates())).clicked() {
                Change::CheckForUpdates
            } else {
                Change::Nothing
            };
            let status = match &updates.status {
                UpdateStatus::Current => Some(tr::current().into()),
                UpdateStatus::Checking(Check::Manual) => Some(tr::checking().into()),
                UpdateStatus::Failed => Some(tr::unreachable().into()),
                UpdateStatus::Available(release, kind)
                    if *kind == Check::Manual || updates.banner(s).is_some() || updates.install != InstallStatus::Idle =>
                {
                    Some(tr::version_available(&release.version))
                }
                _ => None,
            };
            if let Some(status) = status {
                let label = ui.label(RichText::new(status).size(13.0).color(t.text2));
                ui.ctx().accesskit_node_builder(label.id, |node| node.set_live(egui::accesskit::Live::Polite));
                if let UpdateStatus::Available(release, _) = &updates.status
                    && release_actions(ui, release, updates)
                {
                    action = Change::InstallUpdate;
                }
            }
            action
        }).inner
    }).inner
}

const RAYCAST_PASSWORD_ID: &str = "raycast_export_password";

// Keep the result, not a string in the language selected when the import finished.
enum ImportStatus {
    Imported { count: usize, skipped: usize },
    Failed(ImportError),
    Stopped,
    Cleared,
    ClearFailed,
}

impl ImportStatus {
    fn message(&self) -> (bool, String) {
        match self {
            Self::Imported { count, skipped: 0 } => (true, tr::raycast_imported(count)),
            Self::Imported { count, skipped } => (true, tr::raycast_skipped(count, skipped)),
            Self::Failed(err) => (false, err.message().into()),
            Self::Stopped => (false, tr::raycast_stopped().into()),
            Self::Cleared => (true, tr::raycast_cleared().into()),
            Self::ClearFailed => (false, tr::raycast_clear_failed().into()),
        }
    }
}

/// Ephemeral UI state for importing a user-exported Raycast `.rayconfig` file in Settings.
/// The password lives strictly in memory and is zeroized—along with egui's TextEdit undo history—
/// on submit and whenever Settings closes.
#[derive(Default)]
pub struct RaycastImportUi {
    path: String,
    password: String,
    pub scroll_to_import: bool,
    status: Option<ImportStatus>,
    cached_snapshot: Option<Option<RaycastSnapshot>>,
    pending: Option<mpsc::Receiver<Result<RaycastSnapshot, ImportError>>>,
}

impl RaycastImportUi {
    fn password_widget_id() -> egui::Id {
        egui::Id::NULL.with(RAYCAST_PASSWORD_ID)
    }

    fn clear_password_undo(ctx: &egui::Context) {
        let id = Self::password_widget_id();
        if let Some(mut state) = egui::TextEdit::load_state(ctx, id) {
            state.clear_undoer();
            state.store(ctx, id);
        }
    }

    pub fn invalidate_cache(&mut self) {
        self.cached_snapshot = None;
    }

    pub fn clear_secret(&mut self, ctx: &egui::Context) {
        self.password.zeroize();
        self.password.clear();
        Self::clear_password_undo(ctx);
    }

    pub fn is_busy(&self) -> bool {
        self.pending.is_some()
    }

    /// Receive a finished background import. Returns `true` when the shortcut inventory should rescan.
    pub fn poll(&mut self, ctx: &egui::Context) -> bool {
        let Some(rx) = &self.pending else { return false };
        match rx.try_recv() {
            Ok(Ok(snap)) => {
                self.pending = None;
                let count = snap.shortcuts.len();
                let skipped = snap.skipped_multi_step;
                self.cached_snapshot = Some(Some(snap));
                self.status = Some(ImportStatus::Imported { count, skipped });
                ctx.request_repaint();
                true
            }
            Ok(Err(err)) => {
                self.pending = None;
                self.status = Some(ImportStatus::Failed(err));
                ctx.request_repaint();
                false
            }
            Err(mpsc::TryRecvError::Empty) => false,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.pending = None;
                self.status = Some(ImportStatus::Stopped);
                false
            }
        }
    }

    fn start_import(&mut self, ctx: egui::Context, data_dir: PathBuf) {
        let trimmed = self.path.trim();
        if trimmed.is_empty() || self.pending.is_some() {
            return;
        }
        let source = PathBuf::from(trimmed);
        let mut password = Zeroizing::new(std::mem::take(&mut self.password));
        self.clear_secret(&ctx);
        self.status = None;

        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        std::thread::spawn(move || {
            let mut pw = std::mem::take(&mut *password);
            let res = raycast_import::import_file_into(&source, &mut pw, &data_dir);
            pw.zeroize();
            let _ = tx.send(res);
            ctx.request_repaint();
        });
    }
}

impl Drop for RaycastImportUi {
    fn drop(&mut self) {
        self.password.zeroize();
        self.password.clear();
    }
}

fn raycast_import_card(ui: &mut egui::Ui, state: &mut RaycastImportUi, data_dir: &std::path::Path) -> Change {
    let t = th();
    let mut change = Change::Nothing;
    let card = card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(semi("Raycast").size(15.0).color(t.text));
        ui.label(RichText::new(tr::raycast_help()).size(13.0).color(t.text2));

        let snapshot = state.cached_snapshot.get_or_insert_with(|| raycast_import::load_snapshot(data_dir));
        if let Some(snap) = snapshot {
            let count = snap.shortcuts.len();
            let summary = match snap.export_date() {
                Some(date) => tr::raycast_active_dated(count, date),
                None => tr::raycast_active(count),
            };
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(summary).size(12.5).color(t.muted));
                if ui
                    .add_enabled(!state.is_busy(), egui::Button::new(tr::raycast_clear()).small())
                    .clicked()
                {
                    if raycast_import::clear_snapshot(data_dir).is_ok() {
                        state.cached_snapshot = Some(None);
                        state.status = Some(ImportStatus::Cleared);
                        change = Change::ScanAgain;
                    } else {
                        state.status = Some(ImportStatus::ClearFailed);
                    }
                }
            });
        }

        ui.add_space(6.0);
        let path_resp = ui.horizontal(|ui| {
            let choose = ui.add_enabled(!state.is_busy(), egui::Button::new(tr::raycast_choose()));
            if choose.gained_focus() {
                state.scroll_to_import = true;
            }
            if choose.clicked()
                && let Some(chosen) = crate::window::pick_rayconfig_file()
            {
                state.path = chosen.display().to_string();
                state.status = None;
            }
            let resp = ui.add_enabled(
                !state.is_busy(),
                egui::TextEdit::singleline(&mut state.path)
                    .desired_width(ui.available_width())
                    .hint_text(tr::raycast_path_hint()),
            );
            ui.ctx().accesskit_node_builder(resp.id, |node| {
                node.set_label(tr::raycast_path());
            });
            resp
        }).inner;

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            // Reserve room for “Importieren” at the minimum Settings width.
            let submit_width = 104.0;
            let pw_width = (ui.available_width() - submit_width - ui.spacing().item_spacing.x).max(120.0);
            let pw_resp = ui.add_enabled(
                !state.is_busy(),
                egui::TextEdit::singleline(&mut state.password)
                    .id(RaycastImportUi::password_widget_id())
                    .password(true)
                    .desired_width(pw_width)
                    .hint_text(tr::raycast_password_hint()),
            );
            ui.ctx().accesskit_node_builder(pw_resp.id, |node| {
                node.set_label(tr::raycast_password());
            });
            if path_resp.gained_focus() || pw_resp.gained_focus() {
                state.scroll_to_import = true;
            }
            let can_import = !state.is_busy() && !state.path.trim().is_empty();
            let enter_submit = can_import
                && (pw_resp.lost_focus() || path_resp.lost_focus())
                && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.add_enabled(can_import, egui::Button::new(tr::raycast_import().atom_grow(true)).min_size(egui::vec2(submit_width, 0.0))).clicked()
                || enter_submit
            {
                state.start_import(ui.ctx().clone(), data_dir.to_path_buf());
            }
        });

        if state.is_busy() {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.spinner();
                let busy = ui.label(RichText::new(tr::raycast_busy()).size(12.5).color(t.text2));
                ui.ctx().accesskit_node_builder(busy.id, |node| node.set_live(egui::accesskit::Live::Polite));
            });
        } else if let Some(result) = &state.status {
            let (ok, msg) = result.message();
            ui.add_space(4.0);
            let color = if ok { t.text2 } else { t.clash };
            let status = ui.label(RichText::new(msg).size(12.5).color(color));
            ui.ctx().accesskit_node_builder(status.id, |node| node.set_live(egui::accesskit::Live::Polite));
        }
    });
    if std::mem::take(&mut state.scroll_to_import) {
        card.response.scroll_to_me(None);
    }
    change
}

pub fn settings_content(
    ui: &mut egui::Ui,
    save_appearance: bool,
    updates: &Checker,
    raycast_ui: &mut RaycastImportUi,
) -> Change {
    let t = th();
    let mut change = Change::Nothing;
    egui::ScrollArea::vertical().id_salt("settings").auto_shrink([false, false]).show(ui, |ui| {
        let s = settings::get();

        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(semi(tr::appearance()).size(15.0).color(t.text));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut pref = crate::theme::pref();
                    let choices = [
                        (crate::theme::Pref::System, tr::auto_appearance(), tr::appearance_tip()),
                        (crate::theme::Pref::Light, tr::light(), ""),
                        (crate::theme::Pref::Dark, tr::dark(), ""),
                    ];
                    if segmented(ui, &mut pref, &choices) {
                        crate::theme::set_pref(ui.ctx(), pref, save_appearance);
                    }
                });
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(semi(tr::language()).size(15.0).color(t.text));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let current = crate::i18n::pref();
                    let mut lang_pref = current;
                    let picker = egui::ComboBox::from_id_salt("language")
                        .width(172.0)
                        .height(300.0)
                        .selected_text(current.label())
                        .show_ui(ui, |ui| {
                            for choice in LanguagePref::ALL {
                                ui.selectable_value(&mut lang_pref, choice, choice.label());
                            }
                        });
                    ui.ctx().accesskit_node_builder(picker.response.id, |node| {
                        node.set_label(tr::language());
                        node.set_value(current.label());
                    });
                    picker.response.on_hover_text(tr::language_tip());
                    if lang_pref != current {
                        crate::i18n::set_user_pref(lang_pref);
                        crate::theme::set_language_fonts(ui.ctx());
                        if save_appearance {
                            settings::update(|s| s.language = lang_pref);
                        }
                        ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
                    }
                });
            });
        });
        ui.add_space(8.0);

        let update_change = update_settings(ui, &s, updates);
        if update_change != Change::Nothing {
            change = update_change;
        }
        ui.add_space(8.0);

        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(semi(crate::panel::NAME).size(15.0).color(t.text));
            ui.label(
                RichText::new(tr::peek_instructions())
                .size(13.0)
                .color(t.text2),
            );
            ui.add_space(6.0);
            let mut key = s.panel_key;
            let options = [
                (PanelKey::Command, "⌘ ⌘", tr::double_command()),
                (PanelKey::Option, "⌥ ⌥", tr::double_option()),
                (PanelKey::Control, "⌃ ⌃", tr::double_control()),
                (PanelKey::Off, tr::panel_off(), tr::no_panel_key()),
            ];
            if segmented(ui, &mut key, &options) && key != s.panel_key {
                settings::update(|s| s.panel_key = key);
                change = Change::ScanAgain;
            }
            ui.add_space(2.0);
            ui.label(
                RichText::new(tr::modifier_hint())
                .size(12.5)
                .color(t.muted),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| crate::panel::mode_picker(ui));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let size = settings::get().panel_font;
                let (lo, hi) = settings::PANEL_FONT_RANGE;
                ui.label(RichText::new(tr::text_size()).color(t.muted).size(12.0));
                if ui.add_enabled(size > lo, egui::Button::new("−")).on_hover_text(tr::smaller()).clicked() {
                    settings::update(|s| s.panel_font = (size - 1.0).max(lo));
                }
                ui.label(RichText::new(format!("{size:.0} pt")).color(t.text));
                if ui.add_enabled(size < hi, egui::Button::new("+")).on_hover_text(tr::larger()).clicked() {
                    settings::update(|s| s.panel_font = (size + 1.0).min(hi));
                }
            });
        });
        ui.add_space(8.0);

        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(semi(tr::counter()).size(15.0).color(t.text));
            let mut on = s.count_keys;
            if checkbox(ui, &mut on, medium(tr::count_label()).size(14.0).color(t.text)).changed() {
                usage::set_paused(!on);
            }
            let detail = tr::counter_location(&tr::count_detail());
            ui.label(RichText::new(detail).size(13.0).color(t.text2));
            if on && !usage::counting() {
                ui.horizontal(|ui| {
                    dot(ui, t.warn);
                    ui.label(RichText::new(tr::counter_unavailable()).size(12.5).color(t.text2));
                });
            }
        });
        ui.add_space(8.0);

        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(semi(tr::your_data()).size(15.0).color(t.text));
            let dir = crate::sources::data_dir();
            ui.label(RichText::new(tr::data_detail()).size(13.0).color(t.text2));
            ui.add(egui::Label::new(RichText::new(dir.display().to_string()).size(12.5).color(t.muted).monospace()).wrap());
            if ui.button(tr::show_finder()).clicked() {
                let _ = std::fs::create_dir_all(&dir);
                let _ = std::process::Command::new("/usr/bin/open").arg(&dir).spawn();
            }
        });
        ui.add_space(8.0);

        let raycast_change = raycast_import_card(ui, raycast_ui, &crate::sources::data_dir());
        if raycast_change != Change::Nothing {
            change = raycast_change;
        }
        ui.add_space(8.0);

        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(semi(tr::about()).size(15.0).color(t.text));
            ui.label(RichText::new(format!("Keyclash {}", crate::bundle::VERSION)).size(13.5).color(t.text));
            ui.label(RichText::new(tr::purpose()).size(13.0).color(t.text2));
            ui.add_space(4.0);
            if ui.add(egui::Button::new(RichText::new(tr::welcome_again()).size(12.5)).small()).clicked() {
                change = Change::ShowWelcome;
            }
        });
    });
    change
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::{Action, ActionRequest, Live, Role, TreeId};

    #[test]
    fn language_menu_exposes_every_choice_at_minimum_size() {
        for language in LanguagePref::ALL.into_iter().skip(1) {
            let _guard = crate::i18n::with_test_lang(crate::i18n::resolve_with(language, crate::i18n::Lang::En));
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            crate::theme::setup(&ctx, Some(crate::theme::Pref::Light));
            let checker = Checker::default();
            let frame = |events| {
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(560., 420.));
                let input = egui::RawInput {
                    events,
                    screen_rect: Some(screen),
                    ..Default::default()
                };
                let mut output = ctx.run_ui(input, |ui| {
                    egui::CentralPanel::default()
                        .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(20, 14)))
                        .show(ui, |ui| {
                            settings_content(ui, false, &checker, &mut RaycastImportUi::default());
                        });
                });
                output.textures_delta.clear();
                output.platform_output.accesskit_update.unwrap().nodes
            };
            frame(vec![]);
            let nodes = frame(vec![]);
            let (id, _) = nodes.iter().find(|(_, n)| n.role() == Role::ComboBox).unwrap();
            let click = ActionRequest {
                action: Action::Click,
                target_tree: TreeId::ROOT,
                target_node: *id,
                data: None,
            };
            frame(vec![egui::Event::AccessKitActionRequest(click)]);
            let menu = frame(vec![]);
            let mut bottom = 0.0;
            for pref in LanguagePref::ALL {
                let option = menu
                    .iter()
                    .find(|(_, n)| n.role() == Role::Button && n.label() == Some(pref.label()));
                let (_, node) = option.unwrap_or_else(|| panic!("missing option {pref:?}"));
                let rect = node.bounds().unwrap();
                assert!(
                    rect.y0 >= bottom && rect.x0 >= 0. && rect.x1 <= 560. && rect.y1 <= 420.,
                    "{pref:?} {rect:?}"
                );
                bottom = rect.y1;
            }
        }
    }

    #[test]
    fn manual_check_is_accessible_with_automatic_checks_off_and_a_skipped_version() {
        let mut checker = Checker::default();
        checker.install_method = InstallMethod::Direct;
        let s = settings::Settings {
            automatic_update_checks: false,
            dismissed_update: Some("0.1.6".into()),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let frame = |checker: &Checker, events| {
            let mut action = Change::Nothing;
            let mut output = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                action = update_settings(ui, &s, checker);
            });
            output.textures_delta.clear();
            assert!(!output.shapes.is_empty());
            (output.platform_output.accesskit_update.unwrap().nodes, action)
        };
        let (idle, _) = frame(&checker, vec![]);
        assert!(idle.iter().any(|(_, n)| n.label() == Some("Check for updates automatically")
            && n.toggled() == Some(egui::accesskit::Toggled::False)));
        let (button, _) = idle.iter().find(|(_, n)| n.label() == Some("Check for Updates…")).unwrap();
        let click = ActionRequest { action: Action::Click, target_tree: TreeId::ROOT, target_node: *button, data: None };
        assert_eq!(frame(&checker, vec![egui::Event::AccessKitActionRequest(click)]).1, Change::CheckForUpdates);

        checker.status = UpdateStatus::Failed;
        let (failed, _) = frame(&checker, vec![]);
        let error = Some("Couldn’t reach keyclash.app. Try again.");
        assert!(failed.iter().any(|(_, n)| (n.value() == error || n.label() == error) && n.live() == Some(Live::Polite)));

        let release = crate::updates::parse_manifest(br#"{"version":"0.1.6",
            "dmg_url":"https://keyclash.app/Keyclash.zip","release_notes_url":"https://keyclash.app/notes"}"#).unwrap();
        checker.status = UpdateStatus::Available(release, Check::Manual);
        let (available, _) = frame(&checker, vec![]);
        for label in ["Download v0.1.6", "Release notes"] {
            assert!(available.iter().any(|(_, n)| n.role() == Role::Link && n.label() == Some(label)));
        }

        // Direct bundle install with a verified SHA-256 exposes the in-place Update button.
        let verified = crate::updates::parse_manifest(format!(
            r#"{{"version":"0.1.7","dmg_url":"https://keyclash.app/Keyclash-0.1.7.zip","sha256":"{}","release_notes_url":"https://keyclash.app/notes"}}"#,
            "a".repeat(64)
        ).as_bytes()).unwrap();
        checker.target_bundle = Some(std::path::PathBuf::from("/Applications/Keyclash.app"));
        checker.status = UpdateStatus::Available(verified, Check::Manual);
        let (in_place, _) = frame(&checker, vec![]);
        let (update_btn, _) = in_place.iter().find(|(_, n)| n.label() == Some("Update to v0.1.7")).unwrap();
        let click_update = ActionRequest { action: Action::Click, target_tree: TreeId::ROOT, target_node: *update_btn, data: None };
        assert_eq!(frame(&checker, vec![egui::Event::AccessKitActionRequest(click_update)]).1, Change::InstallUpdate);
    }

    #[test]
    fn raycast_results_follow_language_changes_and_announce_errors() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let (tx, rx) = mpsc::channel();
        let mut state = RaycastImportUi::default();
        state.pending = Some(rx);
        tx.send(Err(ImportError::WrongPassword)).unwrap();
        assert!(!state.poll(&ctx));

        for (lang, expected) in [
            (crate::i18n::Lang::En, "Incorrect export password, or the file is damaged."),
            (crate::i18n::Lang::Fr, "Le mot de passe d’export est incorrect ou le fichier est endommagé."),
        ] {
            let _guard = crate::i18n::with_test_lang(lang);
            let mut output = ctx.run_ui(Default::default(), |ui| {
                raycast_import_card(ui, &mut state, dir.path());
            });
            output.textures_delta.clear();
            let nodes = output.platform_output.accesskit_update.unwrap().nodes;
            assert!(nodes.iter().any(|(_, n)| n.live() == Some(Live::Polite)
                && (n.label() == Some(expected) || n.value() == Some(expected))));
        }
    }

    #[test]
    fn raycast_import_card_exposes_accessible_controls_and_clears_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let snap = RaycastSnapshot {
            schema_version: raycast_import::SNAPSHOT_SCHEMA_VERSION,
            exported_at: Some("2026-12-26T00:00:00Z".into()),
            imported_at_unix: 100,
            shortcuts: vec![crate::model::Shortcut::new(
                "Raycast",
                "Clipboard History",
                crate::model::Trigger::combo(crate::model::CMD | crate::model::SHIFT, "V"),
                crate::model::Scope::Global,
                crate::model::Origin::AppSettings,
            )],
            skipped_multi_step: 0,
        };
        crate::sources::write_atomic(
            &dir.path().join(raycast_import::SNAPSHOT_FILE),
            &serde_json::to_vec(&snap).unwrap(),
        )
        .unwrap();

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut ui_state = RaycastImportUi::default();
        ui_state.path = "/tmp/example.rayconfig".into();
        ui_state.password = "ephemeral-secret".into();

        let run = |state: &mut RaycastImportUi, events| {
            let mut action = Change::Nothing;
            let mut output = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                action = raycast_import_card(ui, state, dir.path());
            });
            output.textures_delta.clear();
            (output.platform_output.accesskit_update.unwrap().nodes, action)
        };

        let (nodes, _) = run(&mut ui_state, vec![]);
        assert!(nodes.iter().any(|(_, n)| n.label() == Some("Choose .rayconfig…")));
        assert!(nodes.iter().any(|(_, n)| n.label() == Some("Raycast export file path")));
        assert!(nodes.iter().any(|(_, n)| n.label() == Some("Raycast export password")));
        assert!(nodes.iter().any(|(_, n)| n.label() == Some("Import")));

        let (clear_btn, _) = nodes.iter().find(|(_, n)| n.label() == Some("Clear imported shortcuts")).unwrap();
        let click = ActionRequest { action: Action::Click, target_tree: TreeId::ROOT, target_node: *clear_btn, data: None };
        let (after, action) = run(&mut ui_state, vec![egui::Event::AccessKitActionRequest(click)]);
        assert_eq!(action, Change::ScanAgain);
        assert!(raycast_import::load_snapshot(dir.path()).is_none());
        let expected = Some("Cleared imported Raycast shortcuts.");
        assert!(after.iter().any(|(_, n)| (n.value() == expected || n.label() == expected) && n.live() == Some(Live::Polite)));

        ui_state.clear_secret(&ctx);
        assert!(ui_state.password.is_empty());

        // Regression test: advance egui time so TextEdit commits an undo snapshot for "hunter2-secret",
        // then verify clear_secret(&ctx) wipes undo history so Cmd+Z cannot recover the passphrase.
        let run_at = |state: &mut RaycastImportUi, time: f64, events| {
            let mut action = Change::Nothing;
            let mut output = ctx.run_ui(
                egui::RawInput { time: Some(time), events, ..Default::default() },
                |ui| {
                    action = raycast_import_card(ui, state, dir.path());
                },
            );
            output.textures_delta.clear();
            action
        };
        let undo_event = || egui::Event::Key {
            key: egui::Key::Z,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        };

        // First verify that our time progression actually creates an undo point in egui when
        // clear_password_undo is NOT called (so this test fails if clear_undoer is removed).
        let mut control = RaycastImportUi::default();
        run_at(&mut control, 1.0, vec![]);
        ctx.memory_mut(|m| m.request_focus(RaycastImportUi::password_widget_id()));
        run_at(&mut control, 1.1, vec![egui::Event::Text("hunter2-secret".into())]);
        run_at(&mut control, 3.0, vec![]); // >1s stable commits undo snapshot
        control.password.clear();
        run_at(&mut control, 4.5, vec![]); // commit cleared state as second undo entry
        ctx.memory_mut(|m| m.request_focus(RaycastImportUi::password_widget_id()));
        run_at(&mut control, 4.6, vec![undo_event()]);
        assert_eq!(control.password, "hunter2-secret", "test harness must exercise a real egui undo point");

        // Now verify clear_secret(&ctx) wipes the undoer so Cmd+Z cannot bring the password back.
        control.clear_secret(&ctx);
        assert!(control.password.is_empty());
        run_at(&mut control, 6.0, vec![]);
        ctx.memory_mut(|m| m.request_focus(RaycastImportUi::password_widget_id()));
        run_at(&mut control, 6.1, vec![undo_event()]);
        assert!(control.password.is_empty(), "Cmd+Z must not restore cleared password");
    }

    #[test]
    fn wide_cta_button_labels_are_centered_and_accessible() {
        fn find_text_rect(shapes: &[egui::epaint::ClippedShape], wanted: &str) -> Option<egui::Rect> {
            fn walk(shape: &egui::Shape, wanted: &str) -> Option<egui::Rect> {
                match shape {
                    egui::Shape::Text(t) if t.galley.text() == wanted => {
                        Some(t.galley.rect.translate(t.pos.to_vec2()))
                    }
                    egui::Shape::Vec(v) => v.iter().find_map(|s| walk(s, wanted)),
                    _ => None,
                }
            }
            shapes.iter().find_map(|cs| walk(&cs.shape, wanted))
        }

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::theme::setup(&ctx, Some(crate::theme::Pref::Dark));
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 620.0));

        // 1. Welcome "Start" button (min_size 120x34)
        let mut count = false;
        let mut out = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), ..Default::default() },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    show(ui, &mut count, None);
                });
            },
        );
        out.textures_delta.clear();
        let start_node = out
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find_map(|(_, n)| (n.role() == Role::Button && n.label() == Some("Start")).then_some(n))
            .expect("Start button in AccessKit tree");
        let start_bounds = start_node.bounds().unwrap();
        let start_btn_cx = ((start_bounds.x0 + start_bounds.x1) * 0.5) as f32;
        let start_text = find_text_rect(&out.shapes, "Start").expect("Start text shape");
        assert!(
            (start_text.center().x - start_btn_cx).abs() <= 2.0,
            "Start label not centered: text cx={} vs button cx={start_btn_cx}",
            start_text.center().x
        );

        // 2. Raycast "Import" button (min_size 104x0)
        let dir = tempfile::tempdir().unwrap();
        let mut import_ui = RaycastImportUi::default();
        let mut out2 = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), ..Default::default() },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    raycast_import_card(ui, &mut import_ui, dir.path());
                });
            },
        );
        out2.textures_delta.clear();
        let import_node = out2
            .platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .find_map(|(_, n)| (n.role() == Role::Button && n.label() == Some("Import")).then_some(n))
            .expect("Import button in AccessKit tree");
        let import_bounds = import_node.bounds().unwrap();
        let import_btn_cx = ((import_bounds.x0 + import_bounds.x1) * 0.5) as f32;
        let import_text = find_text_rect(&out2.shapes, "Import").expect("Import text shape");
        assert!(
            (import_text.center().x - import_btn_cx).abs() <= 2.0,
            "Import label not centered: text cx={} vs button cx={import_btn_cx}",
            import_text.center().x
        );
    }
}
