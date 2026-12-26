//! The welcome page (first start) and the Settings window.

use crate::i18n::{LanguagePref, is_zh, pick};
use crate::launchers::raycast_import::{self, ImportError, RaycastSnapshot};
use crate::settings::{self, PanelKey};
use crate::theme::{card, dot, medium, overline, segmented, semi, th};
use crate::updates::{Check, Checker, InstallMethod, InstallStatus, Manifest, Status as UpdateStatus};
use crate::usage;
use eframe::egui::{self, RichText};
use std::path::PathBuf;
use std::sync::mpsc;
use zeroize::{Zeroize, Zeroizing};

/// One sentence that says what the app is for.
pub fn purpose() -> &'static str {
    pick(
        "Use the keyboard more and the mouse less. Keyclash shows each shortcut on this Mac, finds the shortcuts that clash, and shows which shortcuts you use.",
        "多用键盘，少用鼠标。Keyclash 可列出这台 Mac 上的全部快捷键，找出相互冲突的组合键，并展示你的实际使用情况。",
    )
}

fn count_label() -> &'static str {
    pick("Count my shortcut presses", "统计我的快捷键使用次数")
}

fn count_detail() -> &'static str {
    pick(
        "Keyclash then counts each key press with ⌘, ⌃, ⌥ or 🌐, per app and per day, so you see which shortcuts you use. It does not record what you type.",
        "开启后，Keyclash 会按应用和日期统计带有 ⌘、⌃、⌥ 或 🌐 的按键次数，让你了解常用的快捷键。它不会记录你的打字内容。",
    )
}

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
                        ui.label(semi(pick("Welcome to Keyclash", "欢迎使用 Keyclash")).size(26.0).color(t.text));
                        let ver = if is_zh() {
                            format!("版本 {}", crate::bundle::VERSION)
                        } else {
                            format!("Version {}", crate::bundle::VERSION)
                        };
                        ui.label(RichText::new(ver).size(12.5).color(t.muted));
                    });
                });
                ui.add_space(10.0);
                ui.label(RichText::new(purpose()).size(15.0).color(t.text));
                ui.add_space(12.0);
                for (title, text) in [
                    (
                        pick("What Keyclash reads", "Keyclash 读取的内容"),
                        pick(
                            "The keyboard shortcut settings of macOS and of your apps, the config files of key tools, and the menus of your apps. Keyclash reads them. It does not change them.",
                            "macOS 与各应用的键盘快捷键设置、快捷键工具的配置文件，以及应用的菜单栏。Keyclash 仅读取这些信息，不会主动修改它们。",
                        ),
                    ),
                    (
                        pick("The permission it asks for", "需要请求的权限"),
                        pick(
                            "Accessibility. With it, Keyclash reads the exact menus of open apps, and it knows when you press the panel key two times. Without it, Keyclash still shows the shortcuts that it finds in files.",
                            "辅助功能权限。授予后，Keyclash 可读取运行中应用的准确菜单，并感知你双击面板快捷键的操作；即使不授予，它仍可展示从本地文件读取到的快捷键。",
                        ),
                    ),
                    (
                        pick("What it keeps", "数据存放位置"),
                        pick(
                            "Your shortcut data and settings stay on this Mac. Keyclash checks keyclash.app for new versions. You can turn off automatic checks in Settings.",
                            "你的快捷键数据和设置都保存在本地 Mac 上。Keyclash 会向 keyclash.app 检查是否有新版本，你可以在设置中关闭自动检查。",
                        ),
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
                    ui.label(overline(pick("Your choice", "你的选择")));
                    ui.checkbox(count, medium(count_label()).size(14.0).color(t.text));
                    let detail = if is_zh() {
                        format!("{} 统计功能默认关闭，需要你手动开启；之后随时可在设置中更改。", count_detail())
                    } else {
                        format!("{} The counter is off until you turn it on. You can change this in Settings.", count_detail())
                    };
                    ui.label(RichText::new(detail).size(13.0).color(t.text2));
                });
                ui.add_space(14.0);
                let button = egui::Button::new(semi(pick("Start", "开始使用")).size(15.0).color(t.on_accent)).fill(t.accent).min_size(egui::vec2(120.0, 34.0));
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
            let copy_label = if is_zh() { format!("复制 {command}") } else { format!("Copy {command}") };
            if ui.small_button(copy_label).clicked() {
                ui.ctx().copy_text(command.into());
                ui.data_mut(|d| d.insert_temp(id, now + 2.0));
                ui.ctx().request_repaint_after(std::time::Duration::from_secs(2));
            }
            if ui.data(|d| d.get_temp::<f64>(id)).is_some_and(|until| now < until) {
                let copied = ui.label(RichText::new(pick("Copied", "已复制")).color(th().text2));
                ui.ctx().accesskit_node_builder(copied.id, |node| node.set_live(egui::accesskit::Live::Polite));
            }
            ui.hyperlink_to(pick("Release notes", "更新日志"), &release.release_notes_url);
        }
        InstallMethod::Direct => match &updates.install {
            InstallStatus::Installing(version) => {
                ui.spinner();
                let text = if is_zh() {
                    format!("正在更新到 v{version}…")
                } else {
                    format!("Updating to v{version}…")
                };
                let status = ui.label(RichText::new(text).color(th().text2));
                ui.ctx().accesskit_node_builder(status.id, |node| node.set_live(egui::accesskit::Live::Polite));
                ui.hyperlink_to(pick("Release notes", "更新日志"), &release.release_notes_url);
            }
            InstallStatus::ReadyToRelaunch => {
                let status = ui.label(RichText::new(pick("Relaunching Keyclash…", "正在重启 Keyclash…")).color(th().text2));
                ui.ctx().accesskit_node_builder(status.id, |node| node.set_live(egui::accesskit::Live::Polite));
            }
            InstallStatus::Failed(err) => {
                let msg = ui.label(RichText::new(err.message()).color(th().text));
                ui.ctx().accesskit_node_builder(msg.id, |node| node.set_live(egui::accesskit::Live::Polite));
                if err.retryable() && updates.can_install_in_place(release)
                    && ui.small_button(pick("Try again", "重试")).clicked()
                {
                    install_clicked = true;
                }
                if *err != crate::updates::InstallError::RelaunchFailed {
                    ui.hyperlink_to(release.download_label(), &release.dmg_url);
                }
                ui.hyperlink_to(pick("Release notes", "更新日志"), &release.release_notes_url);
            }
            InstallStatus::Idle => {
                if updates.can_install_in_place(release) {
                    let button = ui
                        .small_button(release.update_label())
                        .on_hover_text(pick(
                            "Download, verify, replace Keyclash.app, and relaunch",
                            "下载、校验并替换当前 Keyclash.app，然后重启",
                        ));
                    if button.clicked() {
                        install_clicked = true;
                    }
                } else {
                    ui.hyperlink_to(release.download_label(), &release.dmg_url);
                }
                ui.hyperlink_to(pick("Release notes", "更新日志"), &release.release_notes_url);
            }
        },
    }
    install_clicked
}

fn update_settings(ui: &mut egui::Ui, s: &settings::Settings, updates: &Checker) -> Change {
    let t = th();
    card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(semi(pick("Updates", "更新")).size(15.0).color(t.text));
        let mut automatic = s.automatic_update_checks;
        if ui.checkbox(&mut automatic, pick("Check for updates automatically", "自动检查更新")).changed() {
            settings::update(|s| s.automatic_update_checks = automatic);
            ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
        }
        ui.label(
            RichText::new(pick(
                "Update checks read keyclash.app/version.json. No tracking; your shortcut data stays on this Mac.",
                "检查更新仅读取 keyclash.app/version.json，不包含任何追踪，你的快捷键数据始终保留在本地 Mac。",
            ))
            .size(13.0)
            .color(t.text2),
        );
        ui.horizontal_wrapped(|ui| {
            let busy = matches!(updates.status, UpdateStatus::Checking(Check::Manual)) || updates.is_installing();
            let mut action = if ui.add_enabled(!busy, egui::Button::new(pick("Check for Updates…", "检查更新…"))).clicked() {
                Change::CheckForUpdates
            } else {
                Change::Nothing
            };
            let status = match &updates.status {
                UpdateStatus::Current => Some(pick("You’re up to date.", "已是最新版本。").into()),
                UpdateStatus::Checking(Check::Manual) => Some(pick("Checking…", "正在检查…").into()),
                UpdateStatus::Failed => Some(pick("Couldn’t reach keyclash.app. Try again.", "无法连接 keyclash.app，请重试。").into()),
                UpdateStatus::Available(release, kind)
                    if *kind == Check::Manual || updates.banner(s).is_some() || updates.install != InstallStatus::Idle =>
                {
                    Some(if is_zh() {
                        format!("发现新版本 Keyclash v{}", release.version)
                    } else {
                        format!("Keyclash v{} is available", release.version)
                    })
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

/// Ephemeral UI state for importing a user-exported Raycast `.rayconfig` file in Settings.
/// The password lives strictly in memory and is zeroized—along with egui's TextEdit undo history—
/// on submit and whenever Settings closes.
#[derive(Default)]
pub struct RaycastImportUi {
    pub path: String,
    pub password: String,
    pub status: Option<(bool, String)>,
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
                let msg = if is_zh() {
                    if skipped > 0 {
                        format!("已导入 {count} 个 Raycast 快捷键（已跳过 {skipped} 个多步快捷键）。")
                    } else {
                        format!("已导入 {count} 个 Raycast 快捷键。")
                    }
                } else if skipped > 0 {
                    format!(
                        "Imported {count} Raycast shortcut{} ({skipped} multi-step skipped).",
                        if count == 1 { "" } else { "s" },
                    )
                } else {
                    format!("Imported {count} Raycast shortcut{}.", if count == 1 { "" } else { "s" })
                };
                self.status = Some((true, msg));
                ctx.request_repaint();
                true
            }
            Ok(Err(err)) => {
                self.pending = None;
                self.status = Some((false, err.message().to_string()));
                ctx.request_repaint();
                false
            }
            Err(mpsc::TryRecvError::Empty) => false,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.pending = None;
                self.status = Some((
                    false,
                    pick("Import stopped unexpectedly.", "导入意外中断。").into(),
                ));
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
    card().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(semi(pick("Raycast", "Raycast")).size(15.0).color(t.text));
        ui.label(
            RichText::new(pick(
                "Raycast encrypts command and extension hotkeys on disk. To include them, run Export Settings & Data in Raycast, then import the .rayconfig file here. Your password is used once in memory and never saved; only shortcut bindings and command names are kept.",
                "Raycast 在磁盘上加密保存命令与扩展快捷键。如需将其纳入扫描，请在 Raycast 中运行 Export Settings & Data，然后在此导入 .rayconfig 文件。密码仅在内存中一次性使用且绝不保存，本地仅保留快捷键绑定与命令名称。",
            ))
            .size(13.0)
            .color(t.text2),
        );

        let snap_ref = state
            .cached_snapshot
            .get_or_insert_with(|| raycast_import::load_snapshot(data_dir))
            .clone();
        if let Some(snap) = snap_ref {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                let count = snap.shortcuts.len();
                let summary = if is_zh() {
                    match snap.export_date() {
                        Some(date) => format!("当前已导入 {count} 个 Raycast 快捷键（导出日期 {date}）。"),
                        None => format!("当前已导入 {count} 个 Raycast 快捷键。"),
                    }
                } else {
                    match snap.export_date() {
                        Some(date) => format!(
                            "Using {count} imported Raycast shortcut{} (export from {date}).",
                            if count == 1 { "" } else { "s" }
                        ),
                        None => format!(
                            "Using {count} imported Raycast shortcut{}.",
                            if count == 1 { "" } else { "s" }
                        ),
                    }
                };
                ui.label(RichText::new(summary).size(12.5).color(t.muted));
                if ui
                    .add_enabled(!state.is_busy(), egui::Button::new(pick("Clear imported shortcuts", "清除已导入的快捷键")).small())
                    .clicked()
                {
                    if raycast_import::clear_snapshot(data_dir).is_ok() {
                        state.cached_snapshot = Some(None);
                        state.status = Some((
                            true,
                            pick("Cleared imported Raycast shortcuts.", "已清除导入的 Raycast 快捷键。").into(),
                        ));
                        change = Change::ScanAgain;
                    } else {
                        state.status = Some((
                            false,
                            pick("Could not clear imported Raycast shortcuts.", "无法清除已导入的 Raycast 快捷键。").into(),
                        ));
                    }
                }
            });
        }

        ui.add_space(6.0);
        let path_resp = ui.horizontal(|ui| {
            if ui
                .add_enabled(!state.is_busy(), egui::Button::new(pick("Choose .rayconfig…", "选择 .rayconfig…")))
                .clicked()
                && let Some(chosen) = crate::window::pick_rayconfig_file()
            {
                state.path = chosen.display().to_string();
                state.status = None;
            }
            let resp = ui.add_enabled(
                !state.is_busy(),
                egui::TextEdit::singleline(&mut state.path)
                    .desired_width(ui.available_width())
                    .hint_text(pick("Path to .rayconfig file", ".rayconfig 文件路径")),
            );
            ui.ctx().accesskit_node_builder(resp.id, |node| {
                node.set_label(pick("Raycast export file path", "Raycast 导出文件路径"));
            });
            resp
        }).inner;

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let submit_width = 88.0;
            let pw_width = (ui.available_width() - submit_width - 8.0).max(120.0);
            let pw_resp = ui.add_enabled(
                !state.is_busy(),
                egui::TextEdit::singleline(&mut state.password)
                    .id(RaycastImportUi::password_widget_id())
                    .password(true)
                    .desired_width(pw_width)
                    .hint_text(pick("Export password (used once, never saved)", "导出密码（仅使用一次，绝不保存）")),
            );
            ui.ctx().accesskit_node_builder(pw_resp.id, |node| {
                node.set_label(pick("Raycast export password", "Raycast 导出密码"));
            });
            let can_import = !state.is_busy() && !state.path.trim().is_empty();
            let enter_submit = can_import
                && (pw_resp.lost_focus() || path_resp.lost_focus())
                && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.add_enabled(can_import, egui::Button::new(pick("Import", "导入")).min_size(egui::vec2(submit_width, 0.0))).clicked()
                || enter_submit
            {
                state.start_import(ui.ctx().clone(), data_dir.to_path_buf());
            }
        });

        if state.is_busy() {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.spinner();
                let busy = ui.label(RichText::new(pick("Decrypting and reading shortcuts…", "正在解密并读取快捷键…")).size(12.5).color(t.text2));
                ui.ctx().accesskit_node_builder(busy.id, |node| node.set_live(egui::accesskit::Live::Polite));
            });
        } else if let Some((ok, msg)) = &state.status {
            ui.add_space(4.0);
            let color = if *ok { t.text2 } else { t.clash };
            let status = ui.label(RichText::new(msg).size(12.5).color(color));
            ui.ctx().accesskit_node_builder(status.id, |node| node.set_live(egui::accesskit::Live::Polite));
        }
    });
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
                ui.label(semi(pick("Appearance", "外观")).size(15.0).color(t.text));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut pref = crate::theme::pref();
                    let choices = [
                        (crate::theme::Pref::System, pick("Auto", "自动"), pick("Follow the macOS appearance", "跟随 macOS 外观")),
                        (crate::theme::Pref::Light, pick("Light", "浅色"), ""),
                        (crate::theme::Pref::Dark, pick("Dark", "深色"), ""),
                    ];
                    if segmented(ui, &mut pref, &choices) {
                        crate::theme::set_pref(ui.ctx(), pref, save_appearance);
                    }
                });
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(semi(pick("Language", "语言")).size(15.0).color(t.text));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let current = crate::i18n::pref();
                    let mut lang_pref = current;
                    let choices = [
                        (LanguagePref::Auto, pick("Auto", "跟随系统"), pick("Follow the macOS language", "跟随 macOS 系统语言")),
                        (LanguagePref::En, "English", "English"),
                        (LanguagePref::ZhHans, "简体中文", "简体中文"),
                    ];
                    if segmented(ui, &mut lang_pref, &choices) && lang_pref != current {
                        crate::i18n::set_user_pref(lang_pref);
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
                RichText::new(pick(
                    "Press this key two times in any app to see the shortcuts of that app. A quick double press opens Peek with the keyboard: type to filter, use the arrow keys, and press Return to run a shortcut. Hold the second press to see Peek only while you hold.",
                    "在任意应用中双击此键即可查看该应用的快捷键。快速双击会以键盘模式打开 Peek：可直接输入筛选、用方向键选择并按回车执行；第二次按下并按住时，Peek 仅在按住期间显示。",
                ))
                .size(13.0)
                .color(t.text2),
            );
            ui.add_space(6.0);
            let mut key = s.panel_key;
            let options = [
                (PanelKey::Command, "⌘ ⌘", pick("Command two times", "双击 Command")),
                (PanelKey::Option, "⌥ ⌥", pick("Option two times", "双击 Option")),
                (PanelKey::Control, "⌃ ⌃", pick("Control two times", "双击 Control")),
                (PanelKey::Off, pick("Off", "关闭"), pick("No key opens the panel", "不使用按键打开面板")),
            ];
            if segmented(ui, &mut key, &options) && key != s.panel_key {
                settings::update(|s| s.panel_key = key);
                change = Change::ScanAgain;
            }
            ui.add_space(2.0);
            ui.label(
                RichText::new(pick(
                    "If another tool uses the same key, the Conflicts tab shows it under \"Same key by itself\".",
                    "如果其他工具也使用同一按键，它会在“冲突”标签页的“同修饰键单按”下显示。",
                ))
                .size(12.5)
                .color(t.muted),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| crate::panel::mode_picker(ui));
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let size = settings::get().panel_font;
                let (lo, hi) = settings::PANEL_FONT_RANGE;
                ui.label(RichText::new(pick("Text size", "文字大小")).color(t.muted).size(12.0));
                if ui.add_enabled(size > lo, egui::Button::new("−")).on_hover_text(pick("Smaller text (⌘ − in Peek)", "缩小文字（Peek 中按 ⌘ −）")).clicked() {
                    settings::update(|s| s.panel_font = (size - 1.0).max(lo));
                }
                ui.label(RichText::new(format!("{size:.0} pt")).color(t.text));
                if ui.add_enabled(size < hi, egui::Button::new("+")).on_hover_text(pick("Larger text (⌘ + in Peek)", "放大文字（Peek 中按 ⌘ +）")).clicked() {
                    settings::update(|s| s.panel_font = (size + 1.0).min(hi));
                }
            });
        });
        ui.add_space(8.0);

        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(semi(pick("Use counter", "使用统计")).size(15.0).color(t.text));
            let mut on = s.count_keys;
            if ui.checkbox(&mut on, medium(count_label()).size(14.0).color(t.text)).changed() {
                usage::set_paused(!on);
            }
            let detail = if is_zh() {
                format!("{} 统计结果会显示在“使用统计”标签页和键盘视图中。", count_detail())
            } else {
                format!("{} The counts are on the Use tab and on the keyboard map.", count_detail())
            };
            ui.label(RichText::new(detail).size(13.0).color(t.text2));
            if on && !usage::counting() {
                ui.horizontal(|ui| {
                    dot(ui, t.warn);
                    ui.label(RichText::new(pick("This copy does not count. Only the Keyclash app counts.", "当前副本不进行统计，仅从“应用程序”运行的 Keyclash 会统计。")).size(12.5).color(t.text2));
                });
            }
        });
        ui.add_space(8.0);

        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(semi(pick("Your data", "你的数据")).size(15.0).color(t.text));
            let dir = crate::sources::data_dir();
            ui.label(RichText::new(pick("Your settings, stars, counts and saved menus stay in one folder on this Mac.", "你的设置、星标、统计记录和已保存菜单都存放在本地 Mac 的同一个文件夹中。")).size(13.0).color(t.text2));
            ui.add(egui::Label::new(RichText::new(dir.display().to_string()).size(12.5).color(t.muted).monospace()).wrap());
            if ui.button(pick("Show in Finder", "在访达中显示")).clicked() {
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
            ui.label(semi(pick("About", "关于")).size(15.0).color(t.text));
            ui.label(RichText::new(format!("Keyclash {}", crate::bundle::VERSION)).size(13.5).color(t.text));
            ui.label(RichText::new(purpose()).size(13.0).color(t.text2));
            ui.add_space(4.0);
            if ui.add(egui::Button::new(RichText::new(pick("Show the welcome page again", "再次显示欢迎页")).size(12.5)).small()).clicked() {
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
}
