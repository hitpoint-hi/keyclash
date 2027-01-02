//! The window: clashes first, then lookup, the full list, apps and sources.

use crate::i18n::messages as tr;
use crate::conflicts::{self, Conflict, Kind};
use crate::keys::*;
use crate::model::*;
use crate::scan::{self, ScanResult};
use crate::theme::{self, callout, cap, card, chip, dot, medium, num, overline, pill, segmented, semi, tab, th};
use eframe::egui::{self, Color32, RichText};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};

/// How long the header shows what the background watcher learned.
const LEARNED_NOTE_SECS: f32 = 12.0;

const KINDS: [Kind; 5] = [Kind::Clash, Kind::Blocks, Kind::SameModifier, Kind::InsideApp, Kind::Shared];

/// Draw a trigger as key caps.
pub fn keycaps(ui: &mut egui::Ui, t: &Trigger, size: f32) {
    let th = th();
    let response = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        let (caps, key) = trigger_caps(t);
        // Parts in reading order; reversed when the row is laid out right to left.
        let mut parts: Vec<(String, Color32, bool)> = caps.iter().map(|c| (c.clone(), th.sym(c), true)).collect();
        match t {
            Trigger::Combo { .. } => parts.push((key, th.text, true)),
            _ => parts.push((key, th.muted, false)),
        }
        if ui.layout().main_dir() == egui::Direction::RightToLeft {
            parts.reverse();
        }
        for (text, color, is_cap) in parts {
            if is_cap {
                cap(ui, &text, color, size);
            } else {
                ui.label(RichText::new(text).color(color).size(size - 1.0).italics());
            }
        }
    });
    response.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Group, ui.is_enabled(), spoken_trigger(t)));
}

#[derive(Debug, PartialEq, Eq)]
enum RecordedLookup {
    Key(egui::Key, egui::Modifiers),
    Modifiers(u8),
}

#[derive(Default)]
struct LookupRecorder {
    down: HashSet<egui::Key>,
    pending: Option<u8>,
}

impl LookupRecorder {
    fn capture(&mut self, events: &mut Vec<egui::Event>, native_mods: u8, fn_flags: &[(u8, u8)]) -> Option<RecordedLookup> {
        let mut result = None;
        let fn_held = native_mods & FN;
        if fn_flags.is_empty() && let Some(pending) = self.pending.as_mut() {
            *pending |= fn_held;
        }
        let mut fn_flags = fn_flags.iter();
        events.retain(|event| match event {
            egui::Event::Key { key, physical_key, pressed, repeat, modifiers, .. } => {
                if let Some((key, bit)) = physical_key.iter().chain(std::iter::once(key))
                    .find_map(|key| crate::keyboard::modifier_key_bit(*key).map(|bit| (*key, bit)))
                {
                    let function = if bit == FN { FN } else {
                        fn_flags.find(|(modifier, _)| *modifier == bit).map_or(fn_held, |&(_, flags)| flags)
                    };
                    if *pressed && !repeat {
                        if self.down.is_empty() {
                            self.pending = Some(0);
                        }
                        self.down.insert(key);
                        if let Some(pending) = self.pending.as_mut() {
                            *pending |= bit | function;
                        }
                    } else if !pressed && self.down.remove(&key) && self.down.is_empty()
                        && let Some(mods) = self.pending.take()
                    {
                        result = Some(RecordedLookup::Modifiers(mods | function));
                    }
                } else if *pressed {
                    self.pending = None;
                    result = Some(RecordedLookup::Key(*key, *modifiers));
                }
                !pressed
            }
            egui::Event::Text(_) => false,
            egui::Event::WindowFocused(false) => {
                *self = Self::default();
                true
            }
            _ => true,
        });
        result
    }
}

#[derive(PartialEq, Clone, Copy, Default)]
pub(super) enum Tab {
    Keyboard,
    #[default]
    Conflicts,
    Lookup,
    All,
    Apps,
    Usage,
    Sources,
}

/// The "Works" choice of the All shortcuts tab.
#[derive(PartialEq, Eq, Clone, Copy, Debug)]
enum ScopeFilter {
    All,
    Global,
    App,
    Mode,
}

impl ScopeFilter {
    fn keeps(self, s: &Shortcut) -> bool {
        match self {
            ScopeFilter::All => true,
            ScopeFilter::Global => s.scope == Scope::Global,
            ScopeFilter::App => s.scope == Scope::App,
            ScopeFilter::Mode => s.scope == Scope::Mode,
        }
    }
}

struct ShortcutSearch<'a> {
    words: Vec<&'a str>,
    trigger: Option<Trigger>,
}

impl<'a> ShortcutSearch<'a> {
    fn new(lowercase_query: &'a str) -> Self {
        Self {
            words: lowercase_query.split_whitespace().collect(),
            trigger: parse_typed(lowercase_query),
        }
    }

    fn matches(&self, s: &Shortcut) -> bool {
        if self.words.is_empty() || self.trigger.as_ref() == Some(&s.trigger) {
            return true;
        }
        let hay = format!("{} {} {} {} {} {}", s.app, s.action, s.display_action(), trigger_text(&s.trigger), trigger_words(&s.trigger), spoken_trigger(&s.trigger)).to_lowercase();
        self.words.iter().all(|&word| hay.contains(word))
    }
}

/// The column the All shortcuts table is sorted by.
#[derive(PartialEq, Eq, Clone, Copy, Debug)]
enum SortCol {
    Keys,
    App,
    Action,
    Works,
    Found,
}

/// The order of the By app list.
#[derive(PartialEq, Eq, Clone, Copy)]
enum AppSort {
    Name,
    Count,
    Use,
}

#[derive(PartialEq, Eq)]
struct AllTabKey {
    scan_gen: u64,
    scope_filter: ScopeFilter,
    only_mine: bool,
    custom_only: bool,
    search: String,
    sort_col: SortCol,
    sort_desc: bool,
    lang: crate::i18n::Lang,
    layout_gen: u64,
    uses_month_gen: u64,
}

struct AllTabCache {
    key: AllTabKey,
    rows: Vec<usize>,
}

#[derive(PartialEq, Eq)]
struct ConflictsTabKey {
    scan_gen: u64,
    custom_only: bool,
    include_inactive: bool,
    show_kind_mask: u8,
    hide_standard: bool,
    search: String,
    lang: crate::i18n::Lang,
    layout_gen: u64,
}

struct PreparedConflictCard {
    conflict_idx: usize,
    grid_key: String,
    blocker_idx: Option<usize>,
    title: String,
    /// `(shortcut_idx, can_remap, idle)` sorted by `(scope != Global, app.to_lowercase())`.
    members: Vec<(usize, bool, bool)>,
    remappable_indices: Vec<usize>,
    /// `(free_trigger, Option<target_shortcut_idx>)`.
    free_keys: Vec<(Trigger, Option<usize>)>,
    any_clickable_free: bool,
}

struct ConflictsTabCache {
    key: ConflictsTabKey,
    cards: Vec<PreparedConflictCard>,
}

#[derive(PartialEq, Eq)]
struct AppsListKey {
    scan_gen: u64,
    custom_only: bool,
    app_sort: AppSort,
    app_filter: String,
    uses_month_gen: u64,
}

struct AppsListCache {
    key: AppsListKey,
    open_rows: Vec<AppEntry>,
    closed_rows: Vec<AppEntry>,
    none_indices: Vec<usize>,
    running_bundles: HashSet<String>,
    default_app: Option<String>,
}

#[derive(PartialEq, Eq)]
struct AppsOwnerKey {
    scan_gen: u64,
    owner: String,
    custom_only: bool,
    lang: crate::i18n::Lang,
}

struct AppsOwnerCache {
    key: AppsOwnerKey,
    items: Vec<Shortcut>,
    taken: HashMap<Trigger, Vec<crate::panel::Taker>>,
    name: String,
}

#[derive(PartialEq, Eq)]
struct AppsLayoutKey {
    scan_gen: u64,
    owner: String,
    custom_only: bool,
    pane_filter: String,
    fav_gen: u64,
    lang: crate::i18n::Lang,
    font_bits: u32,
    avail_w: i32,
    avail_h: i32,
}

struct AppsLayoutCache {
    key: AppsLayoutKey,
    entries: Vec<crate::panel::OwnedEntry>,
    cols: Vec<Vec<crate::panel::Line>>,
}

enum Msg {
    Quick(ScanResult),
    Deep(ScanResult),
}

/// Coarse conflict group bucket used to deduplicate verified in-app remaps across
/// multi-member conflicts (so resolving a 3-way clash with 2 remaps counts as 1 conflict resolved)
/// while keeping independent InsideApp conflicts on the same trigger distinct.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum ConflictBucket {
    Global(Trigger),
    InsideApp(String, Trigger),
}

struct VerifiedRemap {
    plan_id: String,
    applied_at: u64,
    buckets: Vec<ConflictBucket>,
}

pub struct AtlasApp {
    quick: ScanResult,
    /// The last result of the slow sources. None until the first deep scan ends.
    deep: Option<ScanResult>,
    data: ScanResult,
    conflicts: Vec<Conflict>,
    /// Live active conflicts across all shortcuts (independent of Conflicts tab filters), used by Keyboard map.
    live_conflicts: Vec<Conflict>,
    filtered_conflicts: Vec<Conflict>,
    conflict_filters: Option<(bool, bool)>,
    kind_counts: [usize; 5],
    shared_standard_count: usize,
    conflicts_cache: Option<ConflictsTabCache>,
    all_cache: Option<AllTabCache>,
    apps_list_cache: Option<AppsListCache>,
    apps_owner_cache: Option<AppsOwnerCache>,
    apps_layout_cache: Option<AppsLayoutCache>,
    rx: Option<mpsc::Receiver<Msg>>,
    loaded: bool,
    scanning: bool,
    scan_failed: bool,
    tab: Tab,
    settings_open: bool,
    updates: crate::updates::Checker,
    search: String,
    show_kind: HashMap<Kind, bool>,
    hide_standard: bool,
    include_inactive: bool,
    lookup: String,
    /// When the lookup text changed last, so VoiceOver reads the verdict after typing stops.
    lookup_edit: std::time::Instant,
    /// The verdict as VoiceOver reads it.
    lookup_spoken: String,
    lookup_sel: Option<usize>,
    /// The selected shortcut (`favorites::key`): a rescan or a new sort moves its row.
    lookup_sel_key: Option<String>,
    recording: bool,
    lookup_recorder: LookupRecorder,
    #[cfg(target_os = "macos")]
    lookup_modifier_events: Option<crate::window::LookupModifierEvents>,
    scope_filter: ScopeFilter,
    sort_col: SortCol,
    sort_desc: bool,
    /// All shortcuts: only apps that are open or had presses in 30 days.
    only_mine: bool,
    /// Shared by the four shortcut browsing tabs.
    custom_only: bool,
    all_sel: Option<usize>,
    all_sel_key: Option<String>,
    /// ⌘F was pressed: the search field of the tab takes focus.
    focus_search: bool,
    expanded: HashSet<String>,
    // Screenshot mode.
    screenshot: Option<PathBuf>,
    frames: u32,
    shot: Arc<Mutex<Option<Arc<egui::ColorImage>>>>,
    shot_asked: bool,
    started: std::time::Instant,
    last_trust_check: std::time::Instant,
    install_msg: Option<(bool, String)>,
    keyboard: crate::keyboard::KeyboardMap,
    selected_app: Option<String>,
    app_filter: String,
    app_sort: AppSort,
    /// Scroll the selected app into view in the list.
    app_reveal: bool,
    /// The filter in the By app pane, and the app it belongs to.
    pane_filter: String,
    pane_for: Option<String>,
    /// Presses in the last 30 days, by app id and keys, and the usage generation they came from.
    uses_month: HashMap<String, HashMap<Trigger, u32>>,
    uses_key: Option<(u64, Option<(i32, i32, i32)>)>,
    uses_month_gen: u64,
    #[cfg(test)]
    test_now_secs: Option<u64>,
    #[cfg(test)]
    test_usage_store: Option<crate::usage::Store>,
    // Double-tap ⌘ panel.
    hk_rx: Option<mpsc::Receiver<crate::hotkey::HotkeyMsg>>,
    panel_open: Arc<std::sync::atomic::AtomicBool>,
    panel: Option<crate::panel::Panel>,
    /// Every trigger in use, to suggest free keys.
    used: HashSet<Trigger>,
    /// Installed apps that are not open now (bundle ids).
    not_running: HashSet<String>,
    export_msg: Option<(bool, String)>,
    remap_ui: crate::remap_ui::RemapUi,
    rescan_pending: bool,
    raycast_import: crate::welcome::RaycastImportUi,
    // Menus learned in the background when an app starts.
    learn_rx: Option<mpsc::Receiver<crate::learn::LearnMsg>>,
    /// What was learned last, and when, for a short note in the header.
    learned: Option<(String, std::time::Instant)>,
    /// When the macOS keyboard layout was checked last.
    last_layout_check: std::time::Instant,
    /// The layout changed: scan again, because hotkeys stored as key codes get new letters.
    layout_changed: bool,
    /// Keep the CLI layout override for this run.
    layout_fixed: bool,
    /// The "Use" tab, and the press counts for the keyboard map.
    use_view: crate::use_tab::UseView,
    /// Goes up by one when the shortcut list changes.
    scan_gen: u64,
    /// Cached counts for the header and clean-slate summary, refreshed in `reindex()`.
    scanned_apps: usize,
    enabled_shortcuts: usize,
    /// Verified in-app remaps applied via `RemapUi` during this session (removed on Undo),
    /// ensuring deleted/disabled/closed shortcuts or synthetic modifier heuristics never get credit.
    in_app_remaps: Vec<VerifiedRemap>,
    /// The app icon, for the header.
    logo: Option<egui::TextureHandle>,
    /// The welcome page is open (first start, or from Settings).
    show_welcome: bool,
    /// The tick box for the use counter on the welcome page.
    welcome_count: bool,
    #[cfg(test)]
    test_scan_launcher: Option<Box<dyn FnMut(&egui::Context) -> mpsc::Receiver<Msg>>>,
}

impl AtlasApp {
    pub fn new(cc: &eframe::CreationContext<'_>, cli: &crate::Cli<'_>) -> Self {
        theme::setup(&cc.egui_ctx, cli.theme);
        let screenshot = match cli.command {
            crate::Command::Screenshot(path) => Some(PathBuf::from(path)),
            _ => None,
        };
        // Screenshot mode reads the files first so the first frames show real data.
        let loaded = screenshot.is_some();
        let quick = if loaded { scan::quick_scan() } else { ScanResult::default() };
        let data = scan::merge(&quick, None);
        let conflicts = conflicts::find(&data.shortcuts);
        let mut show_kind = HashMap::new();
        for k in KINDS {
            show_kind.insert(k, k != Kind::Shared);
        }
        let mut app = AtlasApp {
            quick,
            deep: None,
            data,
            conflicts,
            live_conflicts: Vec::new(),
            filtered_conflicts: Vec::new(),
            conflict_filters: None,
            kind_counts: [0; 5],
            shared_standard_count: 0,
            conflicts_cache: None,
            all_cache: None,
            apps_list_cache: None,
            apps_owner_cache: None,
            apps_layout_cache: None,
            rx: None,
            loaded,
            scanning: false,
            scan_failed: false,
            tab: Tab::Conflicts,
            settings_open: false,
            updates: Default::default(),
            search: String::new(),
            show_kind,
            hide_standard: true,
            include_inactive: false,
            lookup: "cmd shift t".into(),
            lookup_edit: std::time::Instant::now(),
            lookup_spoken: String::new(),
            lookup_sel: None,
            lookup_sel_key: None,
            recording: false,
            lookup_recorder: LookupRecorder::default(),
            #[cfg(target_os = "macos")]
            lookup_modifier_events: None,
            scope_filter: ScopeFilter::All,
            sort_col: SortCol::Keys,
            sort_desc: false,
            only_mine: false,
            custom_only: false,
            all_sel: None,
            all_sel_key: None,
            focus_search: false,
            expanded: HashSet::new(),
            screenshot,
            frames: 0,
            shot: Arc::new(Mutex::new(None)),
            shot_asked: false,
            started: std::time::Instant::now(),
            last_trust_check: std::time::Instant::now(),
            install_msg: None,
            keyboard: Default::default(),
            selected_app: None,
            app_filter: String::new(),
            app_sort: AppSort::Name,
            app_reveal: false,
            pane_filter: String::new(),
            pane_for: None,
            uses_month: HashMap::new(),
            uses_key: None,
            uses_month_gen: 0,
            #[cfg(test)]
            test_now_secs: None,
            #[cfg(test)]
            test_usage_store: None,
            hk_rx: None,
            panel_open: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            panel: None,
            used: HashSet::new(),
            not_running: HashSet::new(),
            export_msg: None,
            remap_ui: Default::default(),
            rescan_pending: false,
            raycast_import: Default::default(),
            learn_rx: None,
            learned: None,
            last_layout_check: std::time::Instant::now(),
            layout_changed: false,
            layout_fixed: false,
            use_view: Default::default(),
            scan_gen: 0,
            scanned_apps: 0,
            enabled_shortcuts: 0,
            in_app_remaps: Vec::new(),
            show_welcome: false,
            welcome_count: false,
            #[cfg(test)]
            test_scan_launcher: None,
            logo: crate::bundle::decode_png(crate::bundle::LOGO_PNG).map(|(rgba, w, h)| {
                let img = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                cc.egui_ctx.load_texture("logo", img, egui::TextureOptions::LINEAR)
            }),
        };
        // The welcome page: at the first start, and with `--welcome` (for a screenshot).
        let s = crate::settings::get();
        app.welcome_count = s.count_keys;
        app.show_welcome = !s.welcomed && app.screenshot.is_none();
        app.reindex();
        app.apply_cli(cli);
        if app.screenshot.is_some() && app.settings_open {
            cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(egui::vec2(560.0, 420.0)));
            cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(680.0, 760.0)));
            cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Title(tr::keyclash_settings().into()));
        }
        if app.screenshot.is_none() {
            app.start_scan(&cc.egui_ctx);
            let (tx, rx) = mpsc::channel();
            crate::hotkey::start(tx, cc.egui_ctx.clone(), app.panel_open.clone());
            app.hk_rx = Some(rx);
            let (tx, rx) = mpsc::channel();
            crate::learn::start(tx, cc.egui_ctx.clone());
            app.learn_rx = Some(rx);
        }
        app
    }

    fn apply_cli(&mut self, cli: &crate::Cli<'_>) {
        self.tab = cli.tab;
        self.settings_open = cli.settings;
        self.layout_fixed = cli.layout_fixed();
        self.show_welcome |= cli.welcome;
        self.keyboard.heat = cli.heat;
        // Start a screenshot with its browse filters set.
        self.custom_only = self.screenshot.is_some() && cli.custom_only;
        if let Some(lookup) = cli.lookup {
            self.lookup = lookup.to_owned();
            self.lookup_edit = std::time::Instant::now() - std::time::Duration::from_secs(5);
        }
        self.selected_app = cli.app.map(str::to_owned);
        if let Some(bundle) = cli.panel {
            let front = crate::hotkey::FrontApp {
                bundle: bundle.to_owned(), pid: 0, name: crate::sources::app_name_for(&self.data.apps, bundle), path: None,
            };
            let mut p = crate::panel::Panel::open(front, &self.data.shortcuts, false, &self.not_running);
            p.fake_held = cli.hold;
            if let Some(query) = cli.query {
                p.set_query(query);
            }
            p.wants_focus = true;
            self.set_panel(Some(p));
        }
        self.keyboard.locked = cli.lock;
    }

    /// Read files, then app code and live menus, on a background thread.
    fn start_scan(&mut self, ctx: &egui::Context) {
        #[cfg(test)]
        if let Some(launcher) = self.test_scan_launcher.as_mut() {
            self.rx = Some(launcher(ctx));
            self.scanning = true;
            self.scan_failed = false;
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let quick = scan::quick_scan();
            let _ = tx.send(Msg::Quick(quick.clone()));
            ctx.request_repaint();
            let deep = scan::deep_scan(&quick);
            let _ = tx.send(Msg::Deep(deep));
            ctx.request_repaint();
        });
        self.rx = Some(rx);
        self.scanning = true;
        self.scan_failed = false;
    }

    /// Build the list on screen again from the scan results.
    fn apply(&mut self) {
        self.data = scan::merge(&self.quick, self.deep.as_ref());
        self.conflicts = conflicts::find(&self.data.shortcuts);
        self.reindex();
        self.remap_ui.sync_with_scan(&self.data.shortcuts, &self.data.apps, &self.used);
    }

    fn request_rescan(&mut self, ctx: &egui::Context) {
        if self.scanning {
            self.rescan_pending = true;
        } else {
            self.start_scan(ctx);
        }
    }

    /// Follow the macOS keyboard layout. Runs on the main thread, as macOS needs for these calls.
    fn follow_layout(&mut self, ctx: &egui::Context) {
        if self.screenshot.is_some() || self.layout_fixed {
            return;
        }
        if self.last_layout_check.elapsed().as_secs_f32() > 2.0 {
            self.last_layout_check = std::time::Instant::now();
            let now = crate::layout::current_id();
            if now.is_some() && now != crate::layout::active_id() {
                crate::layout::set(crate::layout::read_current());
                self.keyboard.selected = None;
                self.layout_changed = true;
            }
        }
        if self.layout_changed && !self.scanning {
            self.layout_changed = false;
            self.start_scan(ctx);
        }
    }

    /// Messages from the background watcher: which apps are open, and menus read from an app that started.
    fn poll_learn(&mut self) {
        let mut msgs = Vec::new();
        let mut disconnected = false;
        if let Some(rx) = &self.learn_rx {
            loop {
                match rx.try_recv() {
                    Ok(m) => msgs.push(m),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        if disconnected {
            self.learn_rx = None;
            crate::hotkey::log("learn: watcher channel disconnected");
        }
        if msgs.is_empty() {
            return;
        }
        for m in msgs {
            match m {
                crate::learn::LearnMsg::Running(open) => {
                    self.quick.running_helpers = open.clone();
                    for a in &mut self.quick.apps {
                        a.running = a.bundle.as_ref().is_some_and(|b| open.contains(b));
                    }
                }
                crate::learn::LearnMsg::Learned { name, bundle, shortcuts, complete, titles } => {
                    if let Some(titles) = titles {
                        let id = bundle.to_ascii_lowercase();
                        if let Some(deep) = &mut self.deep { deep.menu_titles.remove(&id); }
                        self.quick.menu_titles.insert(id, titles);
                    }
                    if shortcuts.is_empty() {
                        // Record incomplete watcher evidence even when no shortcut rows arrived,
                        // preserving existing rows while preventing false "All clear" claims.
                        if complete {
                            self.quick.incomplete_remembered.remove(&bundle);
                            if let Some(deep) = &mut self.deep {
                                deep.incomplete_live_bundles.remove(&bundle);
                            }
                        } else {
                            self.quick.incomplete_remembered.insert(bundle.clone());
                            if let Some(deep) = &mut self.deep {
                                deep.live_bundles.retain(|b| b != &bundle);
                            }
                        }
                        continue;
                    }
                    let count = shortcuts.len();
                    scan::learn_menu(&mut self.quick, self.deep.as_mut(), &bundle, shortcuts, complete);
                    let msg = tr::learned_shortcuts(&count, &name);
                    self.learned = Some((msg, std::time::Instant::now()));
                }
            }
        }
        self.apply();
    }

    /// Values worked out once per scan, not once per frame.
    fn reindex(&mut self) {
        self.scan_gen += 1;
        crate::icons::set_apps(&self.data.apps);
        self.used = crate::fix::used_triggers(&self.data.shortcuts);
        self.not_running = self.data.not_running();
        self.live_conflicts = conflicts::for_view(&self.data.shortcuts, false, &self.not_running, false);
        let apps: HashSet<String> = self.data.shortcuts.iter().filter(|s| s.enabled).map(|s| s.owner()).collect();
        self.scanned_apps = apps.len();
        self.enabled_shortcuts = self.data.shortcuts.iter().filter(|s| s.enabled).count();
        self.conflict_filters = None;
    }

    fn real_conflict_count(list: &[Conflict]) -> usize {
        list.iter().filter(|c| c.kind != Kind::Shared).count()
    }

    fn has_incomplete_menus(&self) -> bool {
        self.data.shortcuts.iter().any(|s| s.enabled && s.retained_menu)
            || !self.data.incomplete_live_bundles.is_empty()
            || !self.data.incomplete_remembered.is_empty()
    }

    fn conflict_buckets_for(&self, shortcut_id: &str) -> Vec<ConflictBucket> {
        let mut out = Vec::new();
        for c in self.conflicts.iter().filter(|c| c.kind != Kind::Shared) {
            let matched = c
                .members
                .iter()
                .filter_map(|&i| self.data.shortcuts.get(i))
                .find(|s| crate::agent::shortcut_id(s) == shortcut_id);
            let Some(s) = matched else { continue };
            let bucket = match c.kind {
                Kind::InsideApp => ConflictBucket::InsideApp(s.owner().to_ascii_lowercase(), c.trigger.clone()),
                _ => ConflictBucket::Global(c.trigger.clone()),
            };
            if !out.contains(&bucket) {
                out.push(bucket);
            }
        }
        out
    }

    fn handle_remap_event(&mut self, event: crate::remap_ui::RemapEvent, ctx: &egui::Context) {
        match event {
            crate::remap_ui::RemapEvent::None => return,
            crate::remap_ui::RemapEvent::Applied { plan_id, applied_at, shortcut_id } => {
                let buckets = self.conflict_buckets_for(&shortcut_id);
                if !buckets.is_empty() {
                    self.in_app_remaps.push(VerifiedRemap { plan_id, applied_at, buckets });
                }
            }
            crate::remap_ui::RemapEvent::Undone { plan_id, applied_at } => {
                self.in_app_remaps
                    .retain(|r| !(r.plan_id == plan_id && r.applied_at == applied_at));
            }
        }
        self.request_rescan(ctx);
    }

    fn verified_resolved_count(&self) -> usize {
        if self.has_incomplete_menus() || self.enabled_shortcuts == 0 {
            return 0;
        }
        let mut resolved: HashSet<ConflictBucket> = HashSet::new();
        for remap in &self.in_app_remaps {
            for bucket in &remap.buckets {
                let still_conflicting = match bucket {
                    ConflictBucket::Global(trigger) => self.conflicts.iter().any(|c| {
                        c.kind != Kind::Shared && c.kind != Kind::InsideApp && c.trigger == *trigger
                    }),
                    ConflictBucket::InsideApp(owner, trigger) => self.conflicts.iter().any(|c| {
                        c.kind == Kind::InsideApp
                            && c.trigger == *trigger
                            && c.members.iter().any(|&i| {
                                self.data
                                    .shortcuts
                                    .get(i)
                                    .is_some_and(|s| s.owner().eq_ignore_ascii_case(owner))
                            })
                    }),
                };
                if !still_conflicting {
                    resolved.insert(bucket.clone());
                }
            }
        }
        resolved.len()
    }

    fn is_unfiltered_real_view(&self) -> bool {
        self.loaded
            && !self.scanning
            && !self.custom_only
            && self.search.trim().is_empty()
            && [Kind::Clash, Kind::Blocks, Kind::SameModifier, Kind::InsideApp]
                .iter()
                .all(|k| self.show_kind.get(k).copied().unwrap_or(false))
    }

    fn is_clean_slate_conflicts(&self) -> bool {
        if !self.is_unfiltered_real_view() || self.scan_failed || self.enabled_shortcuts == 0 || self.scanned_apps == 0 || self.has_incomplete_menus() {
            return false;
        }
        if self.include_inactive {
            Self::real_conflict_count(&self.conflicts) == 0
        } else {
            Self::real_conflict_count(&self.live_conflicts) == 0
        }
    }

    fn refresh_conflict_filters(&mut self) {
        let filters = (self.custom_only, self.include_inactive);
        if self.conflict_filters != Some(filters) {
            self.filtered_conflicts = conflicts::for_view(&self.data.shortcuts, self.custom_only, &self.not_running, self.include_inactive);
            let mut counts = [0usize; 5];
            let mut shared_standard = 0usize;
            for c in &self.filtered_conflicts {
                counts[c.kind as usize] += 1;
                if c.kind == Kind::Shared && conflicts::is_standard(&c.trigger) {
                    shared_standard += 1;
                }
            }
            self.kind_counts = counts;
            self.shared_standard_count = shared_standard;
            self.conflict_filters = Some(filters);
        }
    }

    /// True when this system-wide shortcut belongs to an app that is not open now.
    fn is_idle(&self, s: &Shortcut) -> bool {
        conflicts::idle_tool(s, &self.not_running)
    }

    /// Write the clash list to the Downloads folder and show it in Finder.
    fn export_markdown(&mut self) {
        let md = crate::report::markdown_groups(&self.data.shortcuts, self.custom_only, &self.visible_conflicts());
        self.export_msg = Some(save_download("Keyclash report.md", &md));
    }

    fn count(&self, k: Kind) -> usize {
        let n = self.kind_counts[k as usize];
        if k == Kind::Shared && self.hide_standard {
            n.saturating_sub(self.shared_standard_count)
        } else {
            n
        }
    }

    // ------------------------------------------------------------ header

    fn header(&mut self, ui: &mut egui::Ui) {
        let t = th();
        let ctx = ui.ctx().clone();
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            let (logo, _) = ui.allocate_exact_size(egui::vec2(38.0, 38.0), egui::Sense::hover());
            match &self.logo {
                Some(tex) => {
                    egui::Image::new(tex).paint_at(ui, logo);
                }
                None => {
                    ui.painter().rect_filled(logo, 10.0, t.accent);
                    ui.painter().text(logo.center(), egui::Align2::CENTER_CENTER, "⌘", egui::FontId::proportional(20.0), t.on_accent);
                }
            }
            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(semi("Keyclash").size(18.0).color(t.text));
                let subtitle = tr::inventory_summary(num(self.enabled_shortcuts), num(self.scanned_apps));
                ui.label(RichText::new(subtitle).size(12.5).color(t.muted));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add_enabled(!self.scanning, egui::Button::new(medium(tr::scan_again()))).clicked() {
                    self.start_scan(&ctx);
                }
                if ui.button(medium(tr::settings())).on_hover_text(tr::settings_tip()).clicked() {
                    self.open_settings(&ctx);
                }
                if self.scanning {
                    ui.add_space(4.0);
                    ui.label(RichText::new(tr::scanning()).size(12.5).color(t.muted));
                    ui.spinner();
                } else if let Some((note, when)) = &self.learned {
                    // Show for a short time what the background watcher read.
                    let left = LEARNED_NOTE_SECS - when.elapsed().as_secs_f32();
                    if left > 0.0 {
                        ui.add_space(4.0);
                        ui.label(RichText::new(note).size(12.5).color(t.good))
                            .on_hover_text(tr::learned_tip());
                        dot(ui, t.good);
                        ctx.request_repaint_after(std::time::Duration::from_secs_f32(left));
                    }
                }
            });
        });
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            for (k, label) in [
                (Kind::Clash, Kind::Clash.title()),
                (Kind::Blocks, Kind::Blocks.title()),
                (Kind::SameModifier, Kind::SameModifier.title()),
                (Kind::Shared, Kind::Shared.title()),
            ] {
                stat(ui, self.count(k), label, t.kind(k));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| self.panel_hint(ui));
        });
        if !self.data.ax_trusted {
            ui.add_space(10.0);
            self.permission_panel(ui);
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = if ui.available_width() < 1020.0 { 10.0 } else { 20.0 };
            for (tb, name) in [
                (Tab::Conflicts, tr::conflicts()),
                (Tab::Keyboard, tr::keyboard_map()),
                (Tab::Lookup, tr::look_up_keys()),
                (Tab::All, tr::all_shortcuts()),
                (Tab::Apps, tr::by_app()),
                (Tab::Usage, tr::usage()),
                (Tab::Sources, tr::sources()),
            ] {
                if tab(ui, self.tab == tb, name) {
                    self.tab = tb;
                }
            }
            if matches!(self.tab, Tab::Conflicts | Tab::All) {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let r = ui
                        .add(
                            egui::TextEdit::singleline(&mut self.search)
                                .hint_text(tr::filter_hint())
                                .margin(egui::Margin::symmetric(9, 5))
                                .desired_width((ui.available_width() - 18.0).min(270.0)),
                        )
                        .on_hover_text("⌘F");
                    if r.changed() {
                        self.all_sel = None;
                    }
                    if self.focus_search {
                        self.focus_search = false;
                        r.request_focus();
                    }
                });
            }
        });
    }

    /// The ⌘ ⌘ panel reminder at the right of the header. The row runs right to left.
    fn panel_hint(&mut self, ui: &mut egui::Ui) {
        let t = th();
        let roomy = ui.available_width() > 430.0;
        let key = crate::settings::get().panel_key;
        let on = key != crate::settings::PanelKey::Off;
        let label = if roomy { tr::try_it() } else { crate::panel::NAME };
        let tip = if on {
            tr::peek_tip(&key.symbol())
        } else {
            tr::peek_off_tip().to_string()
        };
        if ui.button(label).on_hover_text(tip).clicked()
        {
            if let Some(app) = crate::hotkey::target_app() {
                let mut p = crate::panel::Panel::open(app, &self.data.shortcuts, crate::ax::is_trusted(), &self.not_running);
                p.wants_focus = true;
                self.set_panel(Some(p));
            } else {
                crate::hotkey::log("peek: Try it clicked, no target app found");
            }
        }
        if roomy && on {
            ui.label(RichText::new(tr::peek_twice()).size(12.5).color(t.muted));
            cap(ui, key.symbol(), t.sym(key.symbol()), 11.5);
            ui.label(RichText::new(tr::press()).size(12.5).color(t.muted));
        } else if roomy {
            ui.label(RichText::new(crate::panel::NAME).size(12.5).color(t.muted));
        }
        if self.screenshot.is_none() {
            ui.add_space(4.0);
            use crate::hotkey::ListenerState;
            let (word, color, tip) = match crate::hotkey::listener_state() {
                ListenerState::Off => (tr::listener_off(), t.muted, tr::listener_off_tip()),
                ListenerState::Listening => (tr::listening(), t.good, tr::listening_tip()),
                ListenerState::NeedsAccessibility => (tr::limited(), t.warn, tr::listener_permission()),
                ListenerState::InputMonitoringDenied => (tr::limited(), t.warn, tr::input_monitoring()),
                ListenerState::Waiting => (tr::limited(), t.warn, tr::listener_wait()),
            };
            ui.label(RichText::new(word).size(12.0).color(color)).on_hover_text(tip);
            dot(ui, color);
        }
    }

    // ------------------------------------------------------------ permission

    fn on_permission_granted(&mut self, ctx: &egui::Context) {
        self.data.ax_trusted = true;
        self.quick.ax_trusted = true;
        self.install_msg = Some((true, tr::permission_on().into()));
        self.request_rescan(ctx);
    }

    /// Steps to turn on live menus. A plain program cannot be listed in Accessibility
    /// by its own name, so step 1 makes a real app first.
    fn permission_panel(&mut self, ui: &mut egui::Ui) {
        let t = th();
        let ctx = ui.ctx().clone();
        // While the panel shows, check now and then whether permission was given.
        let focused = ui.input(|i| i.focused);
        if self.screenshot.is_none() {
            if self.last_trust_check.elapsed().as_secs_f32() > 2.0 {
                self.last_trust_check = std::time::Instant::now();
                if crate::ax::is_trusted() {
                    self.on_permission_granted(&ctx);
                    return;
                }
            }
            if focused {
                let left = (2.0 - self.last_trust_check.elapsed().as_secs_f32()).max(0.05);
                ctx.request_repaint_after(std::time::Duration::from_secs_f32(left));
            }
        }
        let as_app = crate::bundle::running_as_app();
        callout(t.warn).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(semi(tr::live_menus_off()).color(t.warn));
                ui.label(
                    RichText::new(tr::live_menus_detail())
                    .color(t.text),
                );
            });
            ui.add_space(2.0);
            ui.horizontal_wrapped(|ui| {
                step(ui, 1);
                if as_app {
                    if ui.button(tr::ask_permission()).on_hover_text(tr::ask_permission_tip()).clicked() {
                        crate::ax::request_trust();
                    }
                    if ui
                        .button(tr::repair_permission())
                        .on_hover_text(tr::repair_tip())
                        .clicked()
                    {
                        let msg = crate::bundle::repair_permission();
                        let ok = msg != tr::permission_reset_failed();
                        self.install_msg = Some((ok, msg));
                    }
                } else if ui
                    .button(tr::install_app())
                    .on_hover_text(tr::install_tip())
                    .clicked()
                {
                    self.install_msg = Some(match crate::bundle::install_and_open() {
                        Ok(p) => (true, tr::installed_prompt(&p.display())),
                        Err(e) => (false, tr::install_failed(&e)),
                    });
                }
                ui.add_space(6.0);
                step(ui, 2);
                if ui.button(tr::open_accessibility()).clicked() {
                    crate::bundle::open_accessibility_settings();
                }
                ui.add_space(6.0);
                step(ui, 3);
                ui.label(RichText::new(tr::enable_keyclash()).color(t.text));
                ui.add_space(6.0);
                step(ui, 4);
                if ui.button(tr::check_again()).clicked() {
                    self.last_trust_check = std::time::Instant::now() - std::time::Duration::from_secs(10);
                }
            });
            if let Some((ok, m)) = &self.install_msg {
                let lbl = ui.label(RichText::new(m).color(if *ok { t.good } else { t.clash }));
                ui.ctx().accesskit_node_builder(lbl.id, |n| {
                    n.set_live(egui::accesskit::Live::Polite);
                });
            } else if !as_app {
                ui.label(
                    RichText::new(tr::embedded_copy())
                    .color(t.muted)
                    .size(12.0),
                );
            }
        });
    }

    // ------------------------------------------------------------ conflicts

    fn show_kind_mask(&self) -> u8 {
        let mut mask = 0u8;
        for (bit, k) in KINDS.iter().enumerate() {
            if self.show_kind.get(k).copied().unwrap_or(false) {
                mask |= 1 << bit;
            }
        }
        mask
    }

    fn visible_conflicts(&self) -> Vec<&Conflict> {
        let list = &self.data.shortcuts;
        // Conflict labels match the full query, including spaces.
        let search_text = self.search.to_lowercase();
        let search = ShortcutSearch::new(&search_text);
        let mut visible: Vec<&Conflict> = self
            .filtered_conflicts
            .iter()
            .filter(|c| self.show_kind[&c.kind])
            .filter(|c| !(c.kind == Kind::Shared && self.hide_standard && conflicts::is_standard(&c.trigger)))
            .filter(|c| c.members.iter().any(|&i| search.matches(&list[i])) || c.label.to_lowercase().contains(&search_text))
            .collect();
        visible.sort_by_key(|c| !c.active_now);
        visible
    }

    fn ensure_conflicts_cache(&mut self) {
        let key = ConflictsTabKey {
            scan_gen: self.scan_gen,
            custom_only: self.custom_only,
            include_inactive: self.include_inactive,
            show_kind_mask: self.show_kind_mask(),
            hide_standard: self.hide_standard,
            search: self.search.clone(),
            lang: crate::i18n::lang(),
            layout_gen: crate::layout::generation(),
        };
        if self.conflicts_cache.as_ref().is_some_and(|c| c.key == key) {
            return;
        }
        let list = &self.data.shortcuts;
        let search_text = self.search.to_lowercase();
        let search = ShortcutSearch::new(&search_text);
        let mut visible_indices: Vec<usize> = self
            .filtered_conflicts
            .iter()
            .enumerate()
            .filter(|(_, c)| self.show_kind[&c.kind])
            .filter(|(_, c)| !(c.kind == Kind::Shared && self.hide_standard && conflicts::is_standard(&c.trigger)))
            .filter(|(_, c)| c.members.iter().any(|&i| search.matches(&list[i])) || c.label.to_lowercase().contains(&search_text))
            .map(|(idx, _)| idx)
            .collect();
        visible_indices.sort_by_key(|&idx| !self.filtered_conflicts[idx].active_now);
        let cards = visible_indices
            .into_iter()
            .map(|conflict_idx| {
                let c = &self.filtered_conflicts[conflict_idx];
                let blocker_idx = if c.kind == Kind::Blocks {
                    c.members.iter().copied().find(|&i| {
                        let s = &list[i];
                        s.enabled && !s.passthrough && s.scope == Scope::Global
                    })
                } else {
                    None
                };
                let title = match blocker_idx {
                    Some(bi) if list[bi].estimated || self.is_idle(&list[bi]) => tr::may_be_blocked_by(&list[bi].app),
                    Some(bi) => tr::blocked_by(&list[bi].app),
                    None => c.kind.title().to_string(),
                };
                let grid_key = format!("{:?}{}{:?}", c.kind, c.label, c.members);
                let mut sorted_members: Vec<(usize, String)> = c.members.iter().map(|&i| (i, list[i].app.to_lowercase())).collect();
                sorted_members.sort_by(|a, b| (list[a.0].scope != Scope::Global).cmp(&(list[b.0].scope != Scope::Global)).then_with(|| a.1.cmp(&b.1)));
                let mut members = Vec::with_capacity(sorted_members.len());
                let mut remappable_indices = Vec::new();
                for (i, _) in sorted_members {
                    let can_remap = self.remap_ui.can_remap(&list[i], &self.data.apps);
                    let idle = self.is_idle(&list[i]);
                    if can_remap {
                        remappable_indices.push(i);
                    }
                    members.push((i, can_remap, idle));
                }
                let free_keys: Vec<(Trigger, Option<usize>)> = if matches!(c.kind, Kind::Clash | Kind::Blocks) {
                    crate::fix::free_keys_near(&c.trigger, &self.used, 5)
                        .into_iter()
                        .map(|f| {
                            let target = remappable_indices
                                .iter()
                                .copied()
                                .find(|&idx| self.remap_ui.supports_trigger(&list[idx], &f, &self.data.apps));
                            (f, target)
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                let any_clickable_free = free_keys.iter().any(|(_, t)| t.is_some());
                PreparedConflictCard {
                    conflict_idx,
                    grid_key,
                    blocker_idx,
                    title,
                    members,
                    remappable_indices,
                    free_keys,
                    any_clickable_free,
                }
            })
            .collect();
        self.conflicts_cache = Some(ConflictsTabCache { key, cards });
    }

    fn conflicts_tab(&mut self, ui: &mut egui::Ui) {
        let t = th();
        ui.horizontal_wrapped(|ui| {
            custom_only_checkbox(ui, &mut self.custom_only);
            theme::checkbox(ui, &mut self.include_inactive, tr::include_inactive())
                .on_hover_text(tr::inactive_tip());
            if !self.include_inactive {
                ui.label(RichText::new(tr::active_only()).size(12.5).color(t.muted));
            }
        });
        ui.horizontal_wrapped(|ui| {
            self.refresh_conflict_filters();
            for k in KINDS {
                let on = self.show_kind[&k];
                if chip(ui, on, &format!("{}  {}", k.title(), self.count(k)), t.kind(k)).on_hover_text(k.explain()).clicked() {
                    self.show_kind.insert(k, !on);
                }
            }
            if self.show_kind[&Kind::Shared] {
                theme::checkbox(ui, &mut self.hide_standard, RichText::new(tr::hide_standard()).size(12.5).color(t.muted));
            }
            ui.add_space(6.0);
            if ui.button(tr::save_markdown()).on_hover_text(tr::save_conflicts_tip()).clicked() {
                self.export_markdown();
            }
            if let Some((ok, m)) = &self.export_msg {
                let lbl = ui.label(RichText::new(m).color(if *ok { t.good } else { t.clash }).size(12.0));
                ui.ctx().accesskit_node_builder(lbl.id, |n| {
                    n.set_live(egui::accesskit::Live::Polite);
                });
            }
        });
        ui.add_space(8.0);
        self.refresh_conflict_filters();
        self.ensure_conflicts_cache();
        let cache = self.conflicts_cache.take().unwrap();
        let mut remap_event = crate::remap_ui::RemapEvent::None;
        let mut toggle = None;
        let mut action = None;
        let mut open_remap: Option<(Shortcut, Vec<Shortcut>, Option<Trigger>)> = None;
        let mut open_keyboard = false;
        let mut scroll = egui::ScrollArea::vertical().id_salt("conflicts-scroll").auto_shrink([false, false]);
        if self.remap_ui.take_scroll_request() {
            scroll = scroll.vertical_scroll_offset(0.0);
        }
        scroll.show(ui, |ui| {
            remap_event = self.remap_ui.show(ui, &self.data.shortcuts, &self.data.apps, &self.used, self.scan_gen, self.scanning);
            let list = &self.data.shortcuts;
            if cache.cards.is_empty() {
                if self.scanning {
                    empty(ui, tr::checking_conflicts(), tr::scanning());
                } else if self.enabled_shortcuts == 0 && self.is_unfiltered_real_view() {
                    empty(ui, tr::no_enabled_shortcuts(), &tr::check_scan_permissions(tr::sources(), tr::scan_again()));
                } else if (self.has_incomplete_menus() || self.scan_failed) && self.is_unfiltered_real_view() {
                    empty(ui, tr::partial_menus(), &tr::verify_menu_shortcuts(tr::scan_again()));
                } else if self.is_clean_slate_conflicts() {
                    let total_real = Self::real_conflict_count(&self.conflicts);
                    let resolved = self.verified_resolved_count();
                    let inactive_only = if self.include_inactive {
                        0
                    } else {
                        total_real.saturating_sub(Self::real_conflict_count(&self.live_conflicts))
                    };
                    if conflicts_victory_state(
                        ui,
                        resolved,
                        self.enabled_shortcuts,
                        self.scanned_apps,
                        inactive_only,
                    ) {
                        open_keyboard = true;
                    }
                } else {
                    empty(ui, tr::no_conflicts(), tr::adjust_conflict_filters());
                }
                return;
            }
            for prepared in &cache.cards {
                let c = &self.filtered_conflicts[prepared.conflict_idx];
                let color = t.kind(c.kind);
                let blocker = prepared.blocker_idx.map(|i| &list[i]);
                let open = self.expanded.contains(&prepared.grid_key);
                card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let action_w = (ui.available_width() - MEMBER_FIXED).clamp(100.0, 520.0);
                    ui.horizontal_wrapped(|ui| {
                        let (r, _) = ui.allocate_exact_size(egui::vec2(3.0, 26.0), egui::Sense::hover());
                        ui.painter().rect_filled(r, 1.5, color);
                        ui.add_space(2.0);
                        if c.kind == Kind::SameModifier {
                            let m = mod_symbols(c.trigger.mods()).join("");
                            cap(ui, &m, t.sym(&m), 15.0);
                            ui.label(medium(tr::solo_modifier(mod_words(c.trigger.mods()))).size(14.0).color(t.text));
                        } else {
                            keycaps(ui, &c.trigger, 15.0);
                        }
                        ui.add_space(4.0);
                        pill(ui, &prepared.title, color);
                        if !c.active_now {
                            pill(ui, tr::inactive(), t.muted)
                                .on_hover_text(tr::inactive_detail());
                        }
                        if blocker.is_none() {
                            ui.add(egui::Label::new(RichText::new(c.kind.explain()).color(t.muted).size(12.5)).truncate());
                        }
                    });
                    if let Some(s) = blocker {
                        let explain_block = tr::blocker_explanation(&s.app);
                        ui.label(RichText::new(explain_block).color(t.muted).size(12.5));
                        ui.label(RichText::new(tr::use_menu()).color(t.muted).size(12.5));
                    }
                    ui.add_space(6.0);
                    let limit = if open { usize::MAX } else { 8 };
                    egui::Grid::new(&prepared.grid_key).num_columns(6).spacing([MEMBER_GAP, 2.0]).show(ui, |ui| {
                        for &(i, can_remap, idle) in prepared.members.iter().take(limit) {
                            if let Some(a) = member_row(ui, &list[i], c.kind == Kind::SameModifier, idle, action_w, can_remap) {
                                match a {
                                    MemberAct::Remap(target) => {
                                        let alts: Vec<Shortcut> = prepared.remappable_indices.iter().map(|&idx| list[idx].clone()).collect();
                                        open_remap = Some((target, alts, None));
                                    }
                                    MemberAct::Fix(fix) => action = Some(RowAct::Fix(fix)),
                                }
                            }
                            ui.end_row();
                        }
                    });
                    // Keys nobody uses, to move one side of the clash to.
                    if !prepared.free_keys.is_empty() {
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            let (label, hover) = if prepared.any_clickable_free {
                                (
                                    tr::preview_free_key_prompt(),
                                    tr::preview_free_tip(),
                                )
                            } else {
                                (
                                    tr::free_same_modifiers(),
                                    tr::free_same_tip(),
                                )
                            };
                            ui.label(RichText::new(label).color(t.muted).size(12.0)).on_hover_text(hover);
                            for (f, target_idx) in &prepared.free_keys {
                                if let Some(idx) = *target_idx {
                                    let target = &list[idx];
                                    if crate::remap_ui::keycap_choice_button_for(
                                        ui,
                                        f,
                                        false,
                                        Some((&target.app, &target.action)),
                                    )
                                    .clicked()
                                    {
                                        let alts: Vec<Shortcut> = prepared.remappable_indices.iter().map(|&ri| list[ri].clone()).collect();
                                        open_remap = Some((target.clone(), alts, Some(f.clone())));
                                    }
                                } else {
                                    keycaps(ui, f, 11.0);
                                }
                            }
                        });
                    }
                    if prepared.members.len() > 8 {
                        let txt = if open {
                            tr::show_fewer().to_string()
                        } else { tr::show_all_apps(&prepared.members.len()) };
                        if ui.link(RichText::new(txt).size(12.5).color(t.accent)).clicked() {
                            toggle = Some(prepared.grid_key.clone());
                        }
                    }
                });
                ui.add_space(4.0);
            }
        });
        self.conflicts_cache = Some(cache);
        if remap_event.changed() {
            self.handle_remap_event(remap_event, ui.ctx());
        }
        if open_keyboard {
            self.tab = Tab::Keyboard;
        }
        if let Some((target, alts, cand)) = open_remap {
            self.remap_ui.open(target, alts, cand, &self.data.apps, &self.used);
        }
        if let Some(a) = action { self.row_act(a, ui.ctx()); }
        if let Some(k) = toggle {
            if !self.expanded.remove(&k) {
                self.expanded.insert(k);
            }
        }
    }

    // ------------------------------------------------------------ lookup

    fn lookup_tab(&mut self, ui: &mut egui::Ui) {
        let t = th();
        let mut field = None;
        let mut new_lookup: Option<String> = None;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(semi(tr::lookup_title()).size(16.0).color(t.text));
            ui.label(RichText::new(tr::lookup_hint()).color(t.muted));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let r = ui.add(
                    egui::TextEdit::singleline(&mut self.lookup)
                        .desired_width(340.0)
                        .margin(egui::Margin::symmetric(10, 7))
                        .font(egui::FontId::proportional(17.0)),
                );
                if r.changed() {
                    self.lookup_edit = std::time::Instant::now();
                    self.lookup_sel = None;
                }
                field = Some(r.id);
                let rec = if self.recording { tr::done() } else { tr::record() };
                if ui.add(egui::Button::new(medium(rec)).selected(self.recording).min_size(egui::vec2(76.0, 34.0))).clicked() {
                    self.recording = !self.recording;
                    self.lookup_recorder = LookupRecorder::default();
                    #[cfg(target_os = "macos")]
                    {
                        self.lookup_modifier_events = self.recording.then(crate::window::LookupModifierEvents::start).flatten();
                    }
                    // Keys go to the recorder, not the text box.
                    ui.ctx().memory_mut(|m| m.stop_text_input());
                }
                custom_only_checkbox(ui, &mut self.custom_only);
            });
            if self.recording {
                let held = crate::hotkey::current_mods();
                #[cfg(target_os = "macos")]
                let fn_flags = self.lookup_modifier_events.as_ref().map_or_else(Vec::new, |monitor| monitor.take());
                #[cfg(not(target_os = "macos"))]
                let fn_flags = [];
                let (got, egui_mods) = ui.ctx().input_mut(|i| (self.lookup_recorder.capture(&mut i.events, held, &fn_flags), i.modifiers));
                let mut mods = held | crate::keyboard::input_modifiers(egui_mods);
                if let Some(RecordedLookup::Modifiers(mods)) = got {
                    self.apply_lookup(Some(modifier_text(mods)));
                } else if let Some(RecordedLookup::Key(key, m)) = got {
                    mods |= crate::keyboard::input_modifiers(m);
                    if key == egui::Key::Escape && mods == 0 {
                        self.recording = false;
                        #[cfg(target_os = "macos")]
                        {
                            self.lookup_modifier_events = None;
                        }
                    } else {
                        // egui calls the forward-delete key "Delete" and the delete key "Backspace".
                        let name = if key == egui::Key::Delete { "forwarddelete" } else { key.name() };
                        self.apply_lookup(Some(format!("{} {name}", modifier_text(mods)).trim().to_string()));
                    }
                }
                ui.horizontal(|ui| {
                    // Accent, not red: red means a clash in this window.
                    dot(ui, t.accent);
                    ui.label(RichText::new(tr::record_tip()).color(t.text2));
                    if mods != 0 {
                        let hold = tr::holding(&crate::keys::mod_symbols(mods).join(""));
                        ui.label(semi(hold).color(t.accent));
                    }
                });
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
            }
            ui.add_space(2.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(tr::try_example()).size(12.5).color(t.muted));
                for ex in ["cmd t", "cmd ,", "cmd a", "ctrl opt cmd left", "opt tab", "double option", "hold fn", "cmd space"] {
                    if ui.add(egui::Button::new(RichText::new(ex).size(12.0).color(t.text2)).small()).clicked() {
                        new_lookup = Some(ex.into());
                    }
                }
            });
        });
        if self.focus_search {
            self.focus_search = false;
            if let Some(id) = field {
                ui.memory_mut(|m| m.request_focus(id));
            }
        }
        ui.add_space(8.0);
        let query = match check_lookup(&self.lookup) {
            Ok(tr) => tr,
            Err(e) if e.is_empty() => {
                empty(ui, tr::lookup_empty(), tr::lookup_example());
                self.apply_lookup(new_lookup);
                return;
            }
            Err(e) => {
                // A word that is not a key gives no verdict: a guess would answer for other keys.
                callout(t.warn).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let r = ui.label(semi(&e).size(14.5).color(t.warn));
                    ui.ctx().accesskit_node_builder(r.id, |n| n.set_live(egui::accesskit::Live::Polite));
                    ui.label(
                        RichText::new(tr::lookup_syntax())
                        .color(t.muted),
                    );
                });
                self.apply_lookup(new_lookup);
                return;
            }
        };
        let list = &self.data.shortcuts;
        let matching_scope = || list.iter().filter(|s| !self.custom_only || s.is_custom());
        let mut hits: Vec<&Shortcut> = matching_scope().filter(|s| query.matches_shortcut(s)).collect();
        let modifiers_only = matches!(query, LookupQuery::Modifiers(_));
        hits.sort_by_key(|s| (s.scope != Scope::Global, !s.enabled, s.app.to_lowercase()));
        let owners: HashSet<String> = hits.iter().filter(|s| s.enabled).map(|s| s.owner()).collect();
        let globals: HashSet<String> = hits.iter().filter(|s| s.enabled && s.scope == Scope::Global).map(|s| s.owner()).collect();
        let n = owners.len();
        let enabled = || hits.iter().filter(|s| s.enabled);
        let names = |scope: Scope| -> String {
            let mut v: Vec<&str> = enabled().filter(|s| s.scope == scope).map(|s| s.app.as_str()).collect();
            v.sort_unstable();
            v.dedup();
            v.join(", ")
        };
        let mode_only = n > 0 && enabled().all(|s| s.scope == Scope::Mode);
        let (msg, col) = if self.custom_only && hits.is_empty() {
            (tr::no_custom_matches().to_string(), t.shared)
        } else if self.custom_only {
            let text = if hits.len() == 1 { tr::matching_custom_shortcut(&hits.len()) } else { tr::matching_custom_shortcuts(&hits.len()) };
            (text, t.shared)
        } else if modifiers_only && hits.is_empty() {
            (tr::modifiers_unused().to_string(), t.good)
        } else if modifiers_only {
            let count = hits.len();
            let text = if count == 1 { tr::matching_shortcut(&count) } else { tr::matching_shortcuts(&count) };
            (text, t.shared)
        } else if hits.is_empty() {
            (tr::free_keys().to_string(), t.good)
        } else if globals.len() >= 2 {
            let text = tr::global_clash(&globals.len());
            (text, t.clash)
        } else if enabled().any(|s| s.scope != Scope::Mode && s.app_context.is_some()) {
            (tr::app_rules().to_string(), t.shared)
        } else if globals.len() == 1 && n >= 2 {
            (tr::global_priority().to_string(), t.blocks)
        } else if n == 0 {
            (tr::disabled_only().to_string(), t.shared)
        } else if globals.len() == 1 {
            let text = tr::global_owner(&names(Scope::Global));
            (text, t.shared)
        } else if mode_only {
            let text = tr::mode_owner(&names(Scope::Mode));
            (text, t.shared)
        } else if n == 1 {
            (tr::one_app_only().to_string(), t.shared)
        } else {
            let text = tr::shared_count(&n);
            (text, t.shared)
        };
        // VoiceOver reads the verdict once typing stops, not at each letter.
        let elapsed = self.lookup_edit.elapsed().as_secs_f32();
        if elapsed > LOOKUP_SETTLE_SECS {
            let label = match &query {
                LookupQuery::Shortcut(trigger) => typed_text(trigger),
                LookupQuery::Modifiers(mods) => modifier_text(*mods),
            };
            self.lookup_spoken = format!("{label}. {msg}");
        } else {
            let left = (LOOKUP_SETTLE_SECS - elapsed + 0.05).max(0.05);
            ui.ctx().request_repaint_after(std::time::Duration::from_secs_f32(left));
        }
        let spoken = self.lookup_spoken.clone();
        let (near, free) = match &query {
            LookupQuery::Shortcut(trigger) => (
                near_matches(trigger, matching_scope()),
                if hits.is_empty() { Vec::new() } else { crate::fix::free_keys_near(trigger, &self.used, 6) },
            ),
            LookupQuery::Modifiers(_) => (Vec::new(), Vec::new()),
        };
        callout(col).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                match &query {
                    LookupQuery::Shortcut(trigger) => keycaps(ui, trigger, 19.0),
                    LookupQuery::Modifiers(mods) => {
                        for symbol in mod_symbols(*mods) {
                            cap(ui, symbol, t.sym(symbol), 19.0);
                        }
                    }
                }
                ui.add_space(8.0);
                let r = ui.label(semi(&msg).size(14.5).color(if col == t.shared { t.text } else { col }));
                ui.ctx().accesskit_node_builder(r.id, |node| {
                    node.set_live(egui::accesskit::Live::Polite);
                    node.set_label(spoken.clone());
                });
            });
            if self.custom_only && hits.is_empty() {
                ui.label(RichText::new(tr::check_all()).color(t.muted));
            } else if hits.is_empty() {
                ui.label(
                    RichText::new(tr::unknown_menus())
                    .color(t.muted),
                );
            }
            if !near.is_empty() || !free.is_empty() {
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    if !near.is_empty() {
                        ui.label(RichText::new(tr::also_used()).size(12.5).color(t.muted));
                        for (tr, k) in &near {
                            let text = if *k == 1 { tr::one_app_key(&trigger_text(tr), &k) } else { tr::many_app_key(&trigger_text(tr), &k) };
                            if ui.add(egui::Button::new(RichText::new(text).size(12.0).color(t.text2)).small()).on_hover_text(tr::lookup_action()).clicked() {
                                new_lookup = Some(typed_text(tr));
                            }
                        }
                    }
                    if !free.is_empty() {
                        ui.add_space(10.0);
                        ui.label(RichText::new(tr::free_modifiers_heading()).size(12.5).color(t.muted))
                            .on_hover_text(tr::free_same_tip());
                        for f in &free {
                            if ui.add(egui::Button::new(RichText::new(trigger_text(f)).size(12.0).color(t.good)).small()).on_hover_text(tr::lookup_action()).clicked() {
                                new_lookup = Some(typed_text(f));
                            }
                        }
                    }
                });
            }
        });
        let mut act = None;
        if !hits.is_empty() {
            ui.add_space(8.0);
            // A column that says the same on every row is noise: leave it out.
            let works_varies = modifiers_only || hits.iter().any(|s| s.scope != hits[0].scope);
            let show_keys = modifiers_only || matches!(&query, LookupQuery::Shortcut(t) if t.bare_modifier().is_some());
            let font = list_font();
            card().inner_margin(egui::Margin::symmetric(8, 8)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let cols = ListCols::fit(ui.available_width(), show_keys, works_varies, font);
                list_header(ui, &cols, None);
                let v = ListView { rows: ListRows::Refs(&hits), cols, font, not_running: &self.not_running, id: "lookup" };
                act = followed_list(ui, &v, &mut self.lookup_sel, &mut self.lookup_sel_key);
            });
        }
        self.apply_lookup(new_lookup);
        if let Some(a) = act {
            self.row_act(a, ui.ctx());
        }
    }

    /// Put new text in the lookup box (an example, a near match, a free key).
    fn apply_lookup(&mut self, text: Option<String>) {
        if let Some(l) = text {
            self.lookup = l;
            self.lookup_edit = std::time::Instant::now();
            self.lookup_sel = None;
        }
    }

    /// Do what a list row asked for.
    fn row_act(&mut self, a: RowAct, ctx: &egui::Context) {
        match a {
            RowAct::Fix(action) => crate::fix::run(&action, || self.open_settings(ctx)),
            RowAct::ShowApp(owner) => {
                self.selected_app = Some(owner);
                self.app_filter.clear();
                self.app_reveal = true;
                self.tab = Tab::Apps;
            }
            RowAct::LookUp(tr) => {
                self.apply_lookup(Some(typed_text(&tr)));
                self.tab = Tab::Lookup;
            }
        }
    }

    /// Presses in the last 30 days, by app id and keys. Refreshed when usage counts
    /// or the local 30-day rolling cutoff date change.
    fn refresh_uses(&mut self) {
        #[cfg(test)]
        let now_secs = self.test_now_secs.unwrap_or_else(crate::sources::now_secs);
        #[cfg(not(test))]
        let now_secs = crate::sources::now_secs();
        let usage_gen = crate::usage::generation();
        let cutoff_day = crate::usage::cutoff_day_key(crate::usage::Range::Month, now_secs);
        let key = (usage_gen, cutoff_day);
        if self.uses_key == Some(key) {
            return;
        }
        #[cfg(test)]
        let rows = match &self.test_usage_store {
            Some(store) => store.rows(crate::usage::Range::Month.from_day(now_secs).as_deref()),
            None => crate::usage::snapshot_at(crate::usage::Range::Month, now_secs).1,
        };
        #[cfg(not(test))]
        let rows = crate::usage::snapshot_at(crate::usage::Range::Month, now_secs).1;
        let mut m: HashMap<String, HashMap<Trigger, u32>> = HashMap::new();
        for (tr, b, n) in rows {
            *m.entry(b).or_default().entry(tr).or_default() += n;
        }
        self.uses_month = m;
        self.uses_key = Some(key);
        self.uses_month_gen += 1;
    }

    /// App ids that are open now or had presses in the last 30 days, with macOS.
    fn my_apps(&self) -> HashSet<String> {
        let mut out: HashSet<String> = self.data.apps.iter().filter(|a| a.running).filter_map(|a| a.bundle.clone()).collect();
        out.extend(self.uses_month.keys().cloned());
        out.insert(crate::sources::MACOS.to_string());
        out
    }

    // ------------------------------------------------------------ all

    fn ensure_all_cache(&mut self) {
        let key = AllTabKey {
            scan_gen: self.scan_gen,
            scope_filter: self.scope_filter,
            only_mine: self.only_mine,
            custom_only: self.custom_only,
            search: self.search.clone(),
            sort_col: self.sort_col,
            sort_desc: self.sort_desc,
            lang: crate::i18n::lang(),
            layout_gen: crate::layout::generation(),
            uses_month_gen: if self.only_mine { self.uses_month_gen } else { 0 },
        };
        if self.all_cache.as_ref().is_some_and(|c| c.key == key) {
            return;
        }
        let mine = self.only_mine.then(|| self.my_apps());
        let search_text = self.search.to_lowercase();
        let search = ShortcutSearch::new(&search_text);
        let mut rows: Vec<usize> = self
            .data
            .shortcuts
            .iter()
            .enumerate()
            .filter(|(_, s)| self.scope_filter.keeps(s))
            .filter(|(_, s)| mine.as_ref().is_none_or(|m| is_mine(s, m)))
            .filter(|(_, s)| !self.custom_only || s.is_custom())
            .filter(|(_, s)| search.matches(s))
            .map(|(i, _)| i)
            .collect();
        sort_row_indices(&self.data.shortcuts, &mut rows, self.sort_col, self.sort_desc);
        self.all_cache = Some(AllTabCache { key, rows });
    }

    fn all_tab(&mut self, ui: &mut egui::Ui) {
        let t = th();
        if self.only_mine {
            self.refresh_uses();
        }
        let (scope, only) = (self.scope_filter, self.only_mine);
        let mut export = None;
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr::works()).size(12.5).color(t.muted));
            segmented(
                ui,
                &mut self.scope_filter,
                &[
                    (ScopeFilter::All, tr::all(), ""),
                    (ScopeFilter::Global, tr::system_wide(), tr::global_tip()),
                    (ScopeFilter::App, tr::in_apps(), tr::app_tip()),
                    (ScopeFilter::Mode, tr::in_a_mode(), tr::mode_tip()),
                ],
            );
            ui.add_space(10.0);
            theme::checkbox(ui, &mut self.only_mine, RichText::new(tr::only_my_apps()).size(12.5))
                .on_hover_text(tr::my_apps_tip());
            custom_only_checkbox(ui, &mut self.custom_only);
            if self.only_mine {
                self.refresh_uses();
            }
            self.ensure_all_cache();
            let row_count = self.all_cache.as_ref().map_or(0, |c| c.rows.len());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.menu_button(tr::export(), |ui| {
                    if ui.button(tr::save_markdown()).on_hover_text(tr::markdown_tip()).clicked() {
                        export = Some(false);
                        ui.close();
                    }
                    if ui.button(tr::save_csv()).on_hover_text(tr::csv_tip()).clicked() {
                        export = Some(true);
                        ui.close();
                    }
                });
                ui.label(RichText::new(browse_count(row_count, self.custom_only)).size(12.5).color(t.muted));
                if let Some((ok, m)) = &self.export_msg {
                    let lbl = ui.add(egui::Label::new(RichText::new(m).color(if *ok { t.good } else { t.clash }).size(12.0)).truncate());
                    ui.ctx().accesskit_node_builder(lbl.id, |n| {
                        n.set_live(egui::accesskit::Live::Polite);
                    });
                }
            });
        });
        if self.scope_filter != scope || self.only_mine != only {
            self.all_sel = None;
        }
        let cache = self.all_cache.take().unwrap();
        if cache.rows.is_empty() {
            self.all_cache = Some(cache);
            if self.custom_only {
                empty(ui, tr::no_custom_shortcuts(), tr::adjust_custom_filters());
            } else {
                empty(ui, tr::no_shortcuts(), tr::adjust_filters());
            }
            return;
        }
        ui.add_space(6.0);
        let font = list_font();
        let (mut col, mut desc) = (self.sort_col, self.sort_desc);
        let mut act = None;
        card().inner_margin(egui::Margin::symmetric(8, 8)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let cols = ListCols::fit(ui.available_width(), true, true, font);
            list_header(ui, &cols, Some((&mut col, &mut desc)));
            let v = ListView {
                rows: ListRows::Indexed(&self.data.shortcuts, &cache.rows),
                cols,
                font,
                not_running: &self.not_running,
                id: "all",
            };
            act = followed_list(ui, &v, &mut self.all_sel, &mut self.all_sel_key);
        });
        if (col, desc) != (self.sort_col, self.sort_desc) {
            self.all_sel = None;
        }
        self.sort_col = col;
        self.sort_desc = desc;
        if let Some(csv) = export {
            let refs: Vec<&Shortcut> = cache.rows.iter().map(|&i| &self.data.shortcuts[i]).collect();
            let (name, text) = if csv { ("Keyclash shortcuts.csv", list_csv(&refs)) } else { ("Keyclash shortcuts.md", list_markdown(&refs)) };
            self.export_msg = Some(save_download(name, &text));
        }
        self.all_cache = Some(cache);
        if let Some(a) = act {
            self.row_act(a, ui.ctx());
        }
    }

    // ------------------------------------------------------------ apps

    fn ensure_apps_list_cache(&mut self) {
        let key = AppsListKey {
            scan_gen: self.scan_gen,
            custom_only: self.custom_only,
            app_sort: self.app_sort,
            app_filter: self.app_filter.clone(),
            uses_month_gen: if self.app_sort == AppSort::Use { self.uses_month_gen } else { 0 },
        };
        if self.apps_list_cache.as_ref().is_some_and(|c| c.key == key) {
            return;
        }
        let custom_only = self.custom_only;
        // Owners with shortcuts: installed apps plus tools without an app (macOS, skhd…).
        // The count uses the same rows as the pane on the right (`panel::owner_items`).
        let mut per: HashMap<String, (String, usize)> = HashMap::new();
        for s in self.data.shortcuts.iter().filter(|s| s.enabled && (!custom_only || s.is_custom())) {
            let e = per.entry(s.owner()).or_insert_with(|| (s.app.clone(), 0));
            e.1 += 1;
        }
        let mut running_bundles: HashSet<String> = self
            .data
            .apps
            .iter()
            .filter(|a| a.running)
            .filter_map(|a| a.bundle.clone())
            .collect();
        running_bundles.insert(crate::sources::MACOS.to_string());
        let presses = |b: &str| self.uses_month.get(b).map(|m| m.values().sum::<u32>()).unwrap_or(0);
        let mut rows: Vec<(AppEntry, String)> = per
            .iter()
            .map(|(b, (name, n))| {
                let low = name.to_lowercase();
                (
                    AppEntry { id: b.clone(), name: name.clone(), count: *n, open: running_bundles.contains(b), presses: presses(b) },
                    low,
                )
            })
            .collect();
        // The id breaks a tie between equal names. Without it the map order, which changes
        // on every frame, decides, and the two rows swap places.
        let by_name = |a: &(AppEntry, String), b: &(AppEntry, String)| a.1.cmp(&b.1).then_with(|| a.0.id.cmp(&b.0.id));
        match self.app_sort {
            AppSort::Name => rows.sort_by(by_name),
            AppSort::Count => rows.sort_by(|a, b| b.0.count.cmp(&a.0.count).then_with(|| by_name(a, b))),
            AppSort::Use => rows.sort_by(|a, b| b.0.presses.cmp(&a.0.presses).then_with(|| by_name(a, b))),
        }
        let default_app = rows.iter().find(|(r, _)| r.name == "macOS").or(rows.first()).map(|(r, _)| r.id.clone());
        let f = self.app_filter.to_lowercase();
        let mut open_rows = Vec::new();
        let mut closed_rows = Vec::new();
        for (entry, low) in rows {
            if !f.is_empty() && !low.contains(&f) {
                continue;
            }
            if entry.open {
                open_rows.push(entry);
            } else {
                closed_rows.push(entry);
            }
        }
        let none_indices: Vec<usize> = self
            .data
            .apps
            .iter()
            .enumerate()
            .filter(|(_, a)| !a.background_only && !per.contains_key(a.bundle.as_deref().unwrap_or("")))
            .filter(|(_, a)| f.is_empty() || a.name.to_lowercase().contains(&f))
            .map(|(i, _)| i)
            .collect();
        self.apps_list_cache = Some(AppsListCache {
            key,
            open_rows,
            closed_rows,
            none_indices,
            running_bundles,
            default_app,
        });
    }

    fn ensure_apps_owner_cache(&mut self, owner: &str) {
        let key = AppsOwnerKey {
            scan_gen: self.scan_gen,
            owner: owner.to_owned(),
            custom_only: self.custom_only,
            lang: crate::i18n::lang(),
        };
        if self.apps_owner_cache.as_ref().is_some_and(|c| c.key == key) {
            return;
        }
        let mut items = crate::panel::owner_items(&self.data.shortcuts, owner);
        if self.custom_only {
            items.retain(Shortcut::is_custom);
        }
        let taken = crate::panel::taken_by(&self.data.shortcuts, owner, &self.not_running);
        let name = items.first().map(|s| s.app.clone()).unwrap_or_else(|| owner.to_owned());
        self.apps_owner_cache = Some(AppsOwnerCache { key, items, taken, name });
    }

    fn apps_tab(&mut self, ui: &mut egui::Ui) {
        let t = th();
        self.refresh_uses();
        self.ensure_apps_list_cache();
        let list_cache = self.apps_list_cache.take().unwrap();
        let custom_only = self.custom_only;
        let visible_len = list_cache.open_rows.len() + list_cache.closed_rows.len();
        let visible_id = |idx: usize| -> &str {
            if idx < list_cache.open_rows.len() {
                list_cache.open_rows[idx].id.as_str()
            } else {
                list_cache.closed_rows[idx - list_cache.open_rows.len()].id.as_str()
            }
        };
        if self.selected_app.is_none() {
            self.selected_app = list_cache.default_app.clone();
        }
        // The filter hides the selected app: select the first match, so the list and the pane agree.
        let selected_visible = (0..visible_len).any(|i| self.selected_app.as_deref() == Some(visible_id(i)));
        if (custom_only || !self.app_filter.is_empty()) && !selected_visible && visible_len > 0 {
            self.selected_app = Some(visible_id(0).to_owned());
        }
        let filter_id = egui::Id::unique("app-filter");
        let filter_focused = ui.memory(|m| m.has_focus(filter_id));
        if visible_len > 0 && (filter_focused || !ui.ctx().egui_wants_keyboard_input()) {
            let pos = (0..visible_len).position(|i| self.selected_app.as_deref() == Some(visible_id(i)));
            let last = visible_len - 1;
            let (down, up, enter) = ui.input_mut(|i| {
                (
                    i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown),
                    i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp),
                    i.consume_key(egui::Modifiers::NONE, egui::Key::Enter),
                )
            });
            let to = if down {
                Some(pos.map_or(0, |p| (p + 1).min(last)))
            } else if up {
                Some(pos.map_or(0, |p| p.saturating_sub(1)))
            } else if enter && pos.is_none() {
                Some(0)
            } else {
                None
            };
            if let Some(k) = to {
                self.selected_app = Some(visible_id(k).to_owned());
                self.app_reveal = true;
            }
        }
        // A new app gets an empty filter in its pane.
        if self.pane_for != self.selected_app {
            self.pane_filter.clear();
            self.pane_for = self.selected_app.clone();
        }
        let held = crate::hotkey::current_mods() | crate::keyboard::input_modifiers(ui.input(|i| i.modifiers));
        let reveal = std::mem::take(&mut self.app_reveal);
        let mut open_peek = None;
        let empty_uses: HashMap<Trigger, u32> = HashMap::new();
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            // Left: the apps.
            let side = 264.0;
            ui.allocate_ui_with_layout(egui::vec2(side, ui.available_height()), egui::Layout::top_down(egui::Align::Min), |ui| {
                card().inner_margin(egui::Margin::same(8)).show(ui, |ui| {
                    ui.set_width(side - 18.0);
                    let toolbar = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
                    let r = ui.allocate_ui_with_layout(toolbar, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if custom_only_checkbox(ui, &mut self.custom_only).changed() {
                            ui.ctx().request_repaint();
                        }
                        ui.add(
                            egui::TextEdit::singleline(&mut self.app_filter)
                                .id(filter_id)
                                .hint_text(tr::find_app())
                                .margin(egui::Margin::symmetric(9, 5))
                                .desired_width(f32::INFINITY),
                        )
                    }).inner;
                    let r = r.on_hover_text(tr::list_navigation());
                    if self.focus_search {
                        self.focus_search = false;
                        r.request_focus();
                    }
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        ui.add_space(4.0);
                        ui.label(RichText::new(tr::sort()).size(12.0).color(t.muted));
                        segmented(
                            ui,
                            &mut self.app_sort,
                            &[
                                (AppSort::Name, tr::name(), tr::by_name()),
                                (AppSort::Count, tr::shortcut_column(), tr::most_shortcuts()),
                                (AppSort::Use, tr::use_column(), tr::most_presses()),
                            ],
                        );
                    });
                    ui.add_space(2.0);
                    egui::ScrollArea::vertical().id_salt("app-list").auto_shrink([false, false]).show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        for (title, part) in [(tr::open_group(), list_cache.open_rows.as_slice()), (tr::closed_group(), list_cache.closed_rows.as_slice())] {
                            if part.is_empty() {
                                continue;
                            }
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                ui.add_space(4.0);
                                ui.label(overline(&format!("{title} · {}", part.len())));
                            });
                            for r in part {
                                let sel = self.selected_app.as_deref() == Some(r.id.as_str());
                                let resp = app_row(ui, Some(&r.id), &r.name, r.count, r.open, sel);
                                if resp.clicked() {
                                    self.selected_app = Some(r.id.clone());
                                }
                                if sel && reveal {
                                    resp.scroll_to_me(None);
                                }
                            }
                        }
                        if !custom_only && !list_cache.none_indices.is_empty() {
                            ui.add_space(12.0);
                            ui.horizontal(|ui| {
                                ui.add_space(4.0);
                                ui.label(overline(tr::no_shortcuts_yet()));
                            });
                            ui.horizontal(|ui| {
                                ui.add_space(4.0);
                                ui.label(RichText::new(tr::open_once()).color(t.muted).size(11.5));
                            });
                            ui.add_space(2.0);
                            for &idx in &list_cache.none_indices {
                                let a = &self.data.apps[idx];
                                ui.horizontal(|ui| {
                                    ui.add_space(8.0);
                                    ui.add(egui::Label::new(RichText::new(&a.name).color(t.muted).size(12.5)).truncate());
                                });
                            }
                        }
                    });
                });
            });
            // Right: the selected app's shortcuts, grouped like Peek.
            // The row is horizontal, so the card needs its own top-down layout.
            let room = ui.available_size();
            ui.allocate_ui_with_layout(room, egui::Layout::top_down(egui::Align::Min), |ui| {
                card().show(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    let Some(b) = app_pane_owner(ui, visible_len, self.selected_app.as_deref(), custom_only) else { return };
                    let b = b.to_owned();
                    self.ensure_apps_owner_cache(&b);
                    let owner_cache = self.apps_owner_cache.take().unwrap();
                    let running = list_cache.running_bundles.contains(&b);
                    // Row 1: who, how many, filter, Peek.
                    ui.horizontal(|ui| {
                        crate::icons::show(ui, Some(&b), &owner_cache.name, 24.0);
                        ui.label(semi(&owner_cache.name).size(18.0).color(t.text));
                        ui.label(RichText::new(browse_count(owner_cache.items.len(), custom_only)).color(t.muted));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if b.contains('.') && b != crate::sources::MACOS {
                                let r = ui.add_enabled(running, egui::Button::new(medium(tr::open_in_peek())));
                                let disabled_tip = tr::open_before_peek(&owner_cache.name);
                                let tip = if running {
                                    tr::show_peek(&owner_cache.name)
                                } else {
                                    disabled_tip.clone()
                                };
                                if r.on_hover_text(tip).on_disabled_hover_text(disabled_tip).clicked() {
                                    open_peek = Some(b.clone());
                                }
                            }
                            let filter_hint = tr::filter(&owner_cache.name);
                            ui.add(
                                egui::TextEdit::singleline(&mut self.pane_filter)
                                    .hint_text(filter_hint)
                                    .margin(egui::Margin::symmetric(9, 5))
                                    .desired_width(210.0),
                            );
                        });
                    });
                    // Row 2: the held keys and how they pick rows.
                    ui.horizontal(|ui| {
                        if held != 0 {
                            let hold = tr::holding(&crate::keys::mod_symbols(held).join(""));
                            ui.label(semi(hold).color(t.accent));
                        } else {
                            ui.label(RichText::new(tr::hold_hint()).color(t.muted).size(12.0));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), crate::panel::mode_picker);
                    });
                    ui.add_space(6.0);
                    let font = crate::settings::get().panel_font;
                    let avail_w = ui.available_width();
                    let avail_h = ui.available_height();
                    let layout_key = AppsLayoutKey {
                        scan_gen: self.scan_gen,
                        owner: b.clone(),
                        custom_only: self.custom_only,
                        pane_filter: self.pane_filter.clone(),
                        fav_gen: crate::favorites::generation(),
                        lang: crate::i18n::lang(),
                        font_bits: font.to_bits(),
                        avail_w: avail_w.round() as i32,
                        avail_h: avail_h.round() as i32,
                    };
                    if self.apps_layout_cache.as_ref().is_none_or(|c| c.key != layout_key) {
                        let entries = crate::panel::owned_entries(&owner_cache.items, &[], &self.pane_filter, true);
                        let (_, cols) = if entries.is_empty() {
                            (1, Vec::new())
                        } else {
                            crate::panel::fit_columns_and_layout(&entries, avail_w, avail_h, font)
                        };
                        self.apps_layout_cache = Some(AppsLayoutCache { key: layout_key, entries, cols });
                    }
                    let layout_cache = self.apps_layout_cache.as_ref().unwrap();
                    let uses = self.uses_month.get(&b).unwrap_or(&empty_uses);
                    crate::panel::draw_cached_groups(
                        ui,
                        &owner_cache.items,
                        &layout_cache.entries,
                        &layout_cache.cols,
                        &owner_cache.taken,
                        held,
                        &self.pane_filter,
                        uses,
                        font,
                    );
                    self.apps_owner_cache = Some(owner_cache);
                });
            });
        });
        self.apps_list_cache = Some(list_cache);
        if let Some(bundle) = open_peek {
            if let Some(front) = crate::hotkey::running_app(&bundle) {
                let mut p = crate::panel::Panel::open(front, &self.data.shortcuts, crate::ax::is_trusted(), &self.not_running);
                p.wants_focus = true;
                self.set_panel(Some(p));
            } else {
                crate::hotkey::log(&format!("peek: Open in Peek clicked for {bundle}, app not running"));
            }
        }
        if held != 0 {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(60));
        }
    }

    // ------------------------------------------------------------ sources

    fn sources_tab(&mut self, ui: &mut egui::Ui) {
        let t = th();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(semi(tr::source_title()).size(16.0).color(t.text));
                ui.add_space(6.0);
                egui::Grid::new("src").num_columns(4).min_col_width(8.0).spacing([12.0, 8.0]).show(ui, |ui| {
                    for n in &self.data.notes {
                        let color = if n.ok { t.good } else { t.warn };
                        dot(ui, color);
                        ui.label(medium(crate::i18n::source_note_name(&n.name)).color(t.text));
                        ui.label(semi(num(n.count)).color(color));
                        ui.label(RichText::new(crate::i18n::source_note_status(&n.status)).color(t.muted));
                        ui.end_row();
                    }
                    if self.scanning {
                        ui.spinner();
                        ui.label(medium(tr::code_and_menus()).color(t.text));
                        ui.label("");
                        ui.label(RichText::new(tr::still_reading()).color(t.muted));
                        ui.end_row();
                    }
                });
                // macOS guards the settings of sandboxed apps. The person can allow Keyclash to read them.
                if self.data.notes.iter().any(|n| !n.ok && n.name == "Sandboxed app settings") {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui
                            .button(tr::full_disk_access())
                            .on_hover_text(tr::disk_access_help())
                            .clicked()
                        {
                            let _ = std::process::Command::new("/usr/bin/open").arg("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles").spawn();
                        }
                        ui.label(RichText::new(tr::disk_access_optional()).size(12.5).color(t.muted));
                    });
                }
                if self.data.notes.iter().any(|n| n.name == "Raycast")
                    || crate::sources::has_app(&self.data.apps, crate::launchers::RAYCAST)
                {
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui.button(tr::raycast_import_link()).clicked() {
                            self.raycast_import.scroll_to_import = true;
                            self.open_settings(ui.ctx());
                        }
                        ui.label(
                            RichText::new(tr::raycast_import_optional())
                            .size(12.5)
                            .color(t.muted),
                        );
                    });
                }
            });
            ui.add_space(4.0);
            card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(semi(tr::limitations()).size(16.0).color(t.text));
                ui.add_space(4.0);
                for line in [
                    tr::code_only_menus(),
                    tr::unreadable_hotkeys(),
                    tr::web_shortcuts(),
                    tr::guess_explanation(),
                ] {
                    ui.horizontal_top(|ui| {
                        dot(ui, t.faint);
                        ui.add(egui::Label::new(RichText::new(line).color(t.text2)).wrap());
                    });
                }
            });
        });
    }
}

// Reserve space for the longest translated fix links before assigning the action column.
const MEMBER_GAP: f32 = 10.0;
const MEMBER_APP: f32 = 150.0;
const MEMBER_SCOPE: f32 = 120.0;
const MEMBER_SOURCE: f32 = 136.0;
const MEMBER_STATUS: f32 = 92.0;
const MEMBER_FIX: f32 = 166.0;
const MEMBER_FIXED: f32 = MEMBER_APP + MEMBER_SCOPE + MEMBER_SOURCE + MEMBER_STATUS + MEMBER_FIX + 5.0 * MEMBER_GAP;

/// A count with its label, in the header.
fn stat(ui: &mut egui::Ui, n: usize, label: &str, color: Color32) {
    let t = th();
    egui::Frame::new()
        .fill(t.bg)
        .stroke(egui::Stroke::new(1.0, t.line))
        .corner_radius(10)
        .inner_margin(egui::Margin::symmetric(14, 6))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(semi(n.to_string()).size(20.0).color(if n == 0 { t.faint } else { color }));
                ui.label(RichText::new(label).size(13.0).color(t.text2));
            });
        });
}

/// A numbered step in the permission notice.
fn step(ui: &mut egui::Ui, n: u8) {
    let t = th();
    let (r, _) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::hover());
    ui.painter().circle_filled(r.center(), 10.0, theme::mix(t.surface, t.warn, 0.28));
    ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, n.to_string(), egui::FontId::proportional(12.0), t.text);
}

/// A centred message for a list with nothing in it.
fn empty(ui: &mut egui::Ui, title: &str, hint: &str) {
    let t = th();
    ui.add_space(48.0);
    ui.vertical_centered(|ui| {
        ui.label(medium(title).size(16.0).color(t.text2));
        ui.label(RichText::new(hint).color(t.muted));
    });
}

/// Calm Apple-HIG clean-slate victory state shown when genuinely 0 conflicts remain.
/// Returns `true` when the single secondary action ("Explore Keyboard map") is clicked.
fn conflicts_victory_state(
    ui: &mut egui::Ui,
    resolved: usize,
    shortcuts: usize,
    apps: usize,
    inactive_only: usize,
) -> bool {
    let t = th();
    let mut explore_clicked = false;
    let card_w = ui.available_width().min(520.0);
    let side_pad = ((ui.available_width() - card_w) * 0.5).max(0.0);

    ui.add_space(4.0);
    ui.horizontal(|ui| {
        if side_pad > 0.0 {
            ui.add_space(side_pad);
        }
        ui.allocate_ui_with_layout(
            egui::vec2(card_w, 0.0),
            egui::Layout::top_down(egui::Align::Center),
            |ui| {
                card().inner_margin(egui::Margin::symmetric(20, 12)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.vertical_centered(|ui| {
                        // Crisp vector checkmark emblem in theme `good` palette (works in light & dark).
                        let (emblem, _) = ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::hover());
                        let p = ui.painter();
                        p.circle(
                            emblem.center(),
                            13.0,
                            t.tint(t.good, 0.14),
                            egui::Stroke::new(1.5, t.good),
                        );
                        let c = emblem.center();
                        let check = [
                            egui::pos2(c.x - 4.8, c.y + 0.4),
                            egui::pos2(c.x - 1.0, c.y + 4.2),
                            egui::pos2(c.x + 5.6, c.y - 3.4),
                        ];
                        p.line_segment([check[0], check[1]], egui::Stroke::new(2.0, t.good));
                        p.line_segment([check[1], check[2]], egui::Stroke::new(2.0, t.good));

                        ui.add_space(4.0);
                        pill(ui, tr::all_clear(), t.good);
                        ui.add_space(2.0);

                        let headline = if inactive_only == 0 {
                            tr::zero_conflicts()
                        } else {
                            tr::zero_active_conflicts()
                        };
                        let heading_resp = ui.label(semi(headline).size(17.0).color(t.text));
                        ui.ctx().accesskit_node_builder(heading_resp.id, |n| {
                            n.set_role(egui::accesskit::Role::Heading);
                            n.set_level(2);
                            n.set_live(egui::accesskit::Live::Polite);
                        });

                        ui.add_space(2.0);
                        let checked = match (shortcuts, apps) {
                            (1, 1) => tr::checked_one_shortcut().to_owned(),
                            (_, 1) => tr::checked_one_app(num(shortcuts)),
                            _ => tr::checked_apps(num(shortcuts), num(apps)),
                        };
                        let summary = match resolved {
                            0 if inactive_only == 0 => tr::no_clashes_found(checked),
                            0 => tr::no_active_clashes_found(checked),
                            1 => tr::one_conflict_resolved(checked),
                            _ => tr::conflicts_resolved(num(resolved), checked),
                        };
                        ui.add(egui::Label::new(RichText::new(summary).size(12.5).color(t.text2)).wrap());

                        if inactive_only > 0 {
                            ui.add_space(2.0);
                            let caveat = if inactive_only == 1 {
                                tr::one_inactive_conflict(tr::include_inactive())
                            } else {
                                tr::inactive_conflicts(num(inactive_only), tr::include_inactive())
                            };
                            ui.add(egui::Label::new(RichText::new(caveat).size(11.5).color(t.muted)).wrap());
                        }

                        ui.add_space(8.0);
                        let btn = egui::Button::new(medium(tr::explore_keyboard()).size(12.5));
                        let resp = ui.add(btn);
                        if resp.gained_focus() {
                            ui.scroll_to_rect_animation(
                                resp.rect.expand(8.0),
                                None,
                                egui::style::ScrollAnimation::none(),
                            );
                        }
                        theme::focus_ring(ui, &resp, 7);
                        if resp.clicked() {
                            explore_clicked = true;
                        }
                    });
                });
            },
        );
    });
    explore_clicked
}

fn app_pane_owner<'a>(ui: &mut egui::Ui, visible_len: usize, selected: Option<&'a str>, custom_only: bool) -> Option<&'a str> {
    if visible_len > 0 { return selected; }
    if custom_only {
        empty(ui, tr::no_custom_apps(), tr::adjust_app_filters());
    } else {
        empty(ui, tr::no_apps(), tr::clear_app_search());
    }
    None
}

/// One app in the list of the By app tab.
fn app_row(ui: &mut egui::Ui, bundle: Option<&str>, name: &str, n: usize, running: bool, selected: bool) -> egui::Response {
    let t = th();
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 28.0), egui::Sense::click());
    resp.widget_info(|| {
        let spoken = tr::app_summary(&name, &n, &if running { tr::open_now() } else { tr::not_open() });
        egui::WidgetInfo::selected(egui::Role::ListItem, true, selected, spoken)
    });
    if ui.is_rect_visible(rect) {
        if selected {
            ui.painter().rect_filled(rect, 7.0, t.tint(t.accent, if t.dark { 0.22 } else { 0.13 }));
        } else if resp.hovered() {
            ui.painter().rect_filled(rect, 7.0, t.raised);
        }
        let count = ui.painter().layout_no_wrap(n.to_string(), egui::FontId::proportional(12.0), if selected { t.text2 } else { t.muted });
        let count_x = rect.right() - 10.0 - count.size().x;
        ui.painter().galley(egui::pos2(count_x, rect.center().y - count.size().y / 2.0), count, t.muted);
        let text = if selected { semi(name) } else { RichText::new(name) }.size(13.5).color(if selected { t.text } else { t.text2 });
        let g = theme::fit(ui, text, count_x - rect.left() - 54.0);
        ui.painter().galley(egui::pos2(rect.left() + 44.0, rect.center().y - g.size().y / 2.0), g, t.text);
        let icon = egui::Rect::from_center_size(egui::pos2(rect.left() + 27.0, rect.center().y), egui::vec2(18.0, 18.0));
        crate::icons::paint(ui, icon, bundle, name);
        // A green dot marks an app that is open now. The "Open now" heading above says it in words.
        if running {
            ui.painter().circle_filled(egui::pos2(rect.left() + 8.0, rect.center().y), 3.0, t.good);
        }
    }
    theme::focus_ring(ui, &resp, 7);
    resp.on_hover_text(if running { tr::open_group() } else { tr::not_open_now() })
}

/// Where a shortcut works: a tag for system-wide, plain words for the rest.
fn scope_tag(ui: &mut egui::Ui, s: &Shortcut) {
    let t = th();
    match (s.scope, &s.app_context) {
        (Scope::Global, Some(AppContext::Except(apps))) => {
            let tip = tr::works_except(&apps.join(tr::list_separator()));
            pill(ui, tr::global_except(), t.accent).on_hover_text(tip);
        }
        (Scope::App, Some(AppContext::Only(apps))) => {
            let tip = tr::works_only(&apps.join(tr::list_separator()));
            ui.label(RichText::new(tr::selected_apps()).color(t.muted).size(12.0)).on_hover_text(tip);
        }
        (Scope::Global, _) => {
            pill(ui, tr::system_wide(), t.accent).on_hover_text(tr::works_everywhere());
        }
        (Scope::App, _) => {
            ui.label(RichText::new(tr::in_app()).color(t.muted).size(12.0)).on_hover_text(tr::foreground_only());
        }
        (Scope::Mode, _) => {
            ui.label(RichText::new(tr::in_a_mode()).color(t.muted).size(12.0));
        }
    }
}

enum MemberAct {
    Fix(crate::fix::FixAction),
    Remap(Shortcut),
}

fn member_row(ui: &mut egui::Ui, s: &Shortcut, show_keys: bool, idle: bool, action_w: f32, can_remap: bool) -> Option<MemberAct> {
    let t = th();
    let fg = if s.enabled { t.text } else { t.muted };
    fixed(ui, MEMBER_APP, |ui| {
        crate::icons::show(ui, s.bundle.as_deref(), &s.app, 18.0);
        ui.add(egui::Label::new(semi(&s.app).color(fg)).truncate());
    });
    fixed(ui, action_w, |ui| {
        if show_keys {
            keycaps(ui, &s.trigger, 11.5);
        }
        ui.add(egui::Label::new(RichText::new(s.display_action()).color(fg)).truncate())
            .on_hover_ui(|ui| {
                ui.label(s.display_action());
            });
    });
    fixed(ui, MEMBER_SCOPE, |ui| scope_tag(ui, s));
    fixed(ui, MEMBER_SOURCE, |ui| {
        ui.add(egui::Label::new(RichText::new(s.source_label()).color(t.muted).size(12.0)).truncate())
            .on_hover_ui(|ui| {
                ui.label(s.display_detail());
            });
    });
    fixed(ui, MEMBER_STATUS, |ui| {
        if s.estimated {
            guess_tag(ui);
        }
        if !s.enabled {
            ui.label(RichText::new(tr::off_status()).color(t.muted).size(11.5));
        }
        if idle {
            ui.label(RichText::new(tr::not_open()).color(t.muted).size(11.5))
                .on_hover_text(tr::idle_tip());
        }
    });
    // Where to change it (safe in-app Remap button when supported, else manual fallback link).
    let mut act = None;
    fixed(ui, MEMBER_FIX, |ui| {
        if can_remap {
            let remap_btn = ui
                .small_button(tr::remap())
                .on_hover_text(tr::backup_tip());
            ui.ctx().accesskit_node_builder(remap_btn.id, |n| {
                n.set_label(tr::remap_action(&s.app, s.display_action()));
            });
            if remap_btn.clicked() {
                act = Some(MemberAct::Remap(s.clone()));
            }
        } else {
            let fix = crate::fix::fix_for(s);
            if fix.action == crate::fix::FixAction::Nothing {
                ui.label("");
            } else if ui.link(RichText::new(format!("{} ›", fix.label)).color(t.accent).size(12.0)).on_hover_text(&fix.how).clicked() {
                act = Some(MemberAct::Fix(fix.action));
            }
        }
    });
    act
}

/// A left-aligned cell of a fixed width.
fn fixed(ui: &mut egui::Ui, w: f32, add: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(egui::vec2(w, 22.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_width(w);
        add(ui);
    });
}

/// Width of the "guess" tag, for rows that leave room for it.
pub const GUESS_W: f32 = 46.0;

/// The tag for a shortcut read from app code or a known default. Every list uses this one style.
pub fn guess_tag(ui: &mut egui::Ui) -> egui::Response {
    let t = th();
    ui.add(egui::Label::new(RichText::new(tr::guess()).color(t.warn).size(11.5)).selectable(false))
        .on_hover_text(tr::guess_tip())
}

/// The text size of the shortcut lists: the Peek size, so ⌘ + and ⌘ − change both.
fn list_font() -> f32 {
    crate::settings::get().panel_font + 0.5
}

/// After this many seconds without typing, VoiceOver reads the lookup verdict.
const LOOKUP_SETTLE_SECS: f32 = 0.6;

fn custom_only_checkbox(ui: &mut egui::Ui, custom_only: &mut bool) -> egui::Response {
    theme::checkbox(ui, custom_only, RichText::new(tr::custom_only()).size(12.5))
        .on_hover_text(tr::custom_tip())
}

fn browse_count(count: usize, custom_only: bool) -> String {
    match (custom_only, count) {
        (true, 1) => tr::custom_shortcut(&num(count)),
        (true, _) => tr::custom_shortcuts(&num(count)),
        (false, 1) => tr::shortcut(&num(count)),
        (false, _) => tr::shortcuts(&num(count)),
    }
}

/// Other modifier keys with the same key, and how many apps use each: ⌘T and ⌥⌘T for ⇧⌘T.
fn near_matches<'a>(t: &Trigger, list: impl IntoIterator<Item = &'a Shortcut>) -> Vec<(Trigger, usize)> {
    let Trigger::Combo { mods, key } = t else { return Vec::new() };
    let mut owners: HashMap<&Trigger, HashSet<String>> = HashMap::new();
    for s in list.into_iter().filter(|s| s.enabled) {
        if let Trigger::Combo { mods: m, key: k } = &s.trigger
            && k == key
            && m != mods
        {
            owners.entry(&s.trigger).or_default().insert(s.owner());
        }
    }
    let mut v: Vec<(Trigger, usize)> = owners.into_iter().map(|(t, o)| (t.clone(), o.len())).collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    v.truncate(4);
    v
}

/// A shortcut of an app in `mine`, or of macOS, a key remapper, or a tool without an app.
fn is_mine(s: &Shortcut, mine: &HashSet<String>) -> bool {
    s.origin == Origin::KeyRemap || s.bundle.as_ref().is_none_or(|b| mine.contains(b))
}

/// Modifier keys in macOS menu order: none, ⌃, ⌥, ⇧, ⌘, then pairs, then three, then four.
/// Zero-allocation bit-packed key matching the lexicographical order of sorted modifier indices.
fn mods_rank(m: u8) -> (u8, u8) {
    let bits = (((m & CTRL != 0) as u8) << 4)
        | (((m & OPT != 0) as u8) << 3)
        | (((m & SHIFT != 0) as u8) << 2)
        | (((m & CMD != 0) as u8) << 1)
        | ((m & FN != 0) as u8);
    (bits.count_ones() as u8, 31 - bits)
}

type KeyRank = (bool, (u8, u8), u8, bool, String);

/// Sort order of keys: mode keys last, then the modifier group, then shortcuts with a key before
/// modifier-only ones, then one-character keys before named keys, then the key.
fn key_rank(s: &Shortcut) -> KeyRank {
    let (kind, key) = match &s.trigger {
        Trigger::Combo { key, .. } => (0, key.clone()),
        Trigger::ModTap { taps, .. } => (1, taps.to_string()),
        Trigger::ModHold { .. } => (2, String::new()),
    };
    (s.scope == Scope::Mode, mods_rank(s.trigger.mods()), kind, key.chars().count() > 1, key)
}

fn sort_row_indices(list: &[Shortcut], rows: &mut Vec<usize>, col: SortCol, desc: bool) {
    let works = |s: &Shortcut| match s.scope {
        Scope::Global => "0",
        Scope::App => "1",
        Scope::Mode => "2",
    };
    let mut keyed: Vec<(String, KeyRank, String, usize)> = rows
        .iter()
        .map(|&idx| {
            let s = &list[idx];
            let primary = match col {
                SortCol::Keys => String::new(),
                SortCol::App => s.app.to_lowercase(),
                SortCol::Action => s.action.to_lowercase(),
                SortCol::Works => works(s).to_string(),
                SortCol::Found => s.source_label().to_string(),
            };
            (primary, key_rank(s), s.app.to_lowercase(), idx)
        })
        .collect();
    keyed.sort_by(|a, b| {
        let o = if col == SortCol::Keys { a.1.cmp(&b.1) } else { a.0.cmp(&b.0) };
        let o = if desc { o.reverse() } else { o };
        o.then_with(|| a.1.cmp(&b.1)).then_with(|| a.2.cmp(&b.2))
    });
    *rows = keyed.into_iter().map(|k| k.3).collect();
}

fn works_word(s: &Shortcut) -> &'static str {
    match (s.scope, &s.app_context) {
        (Scope::Global, Some(AppContext::Except(_))) => tr::global_except(),
        (Scope::App, Some(AppContext::Only(_))) => tr::selected_apps(),
        (Scope::Global, _) => tr::system_wide(),
        (Scope::App, _) => tr::in_app(),
        (Scope::Mode, _) => tr::in_a_mode(),
    }
}

/// The rows as a Markdown table.
fn list_markdown(rows: &[&Shortcut]) -> String {
    let cell = |s: &str| s.replace('|', "\\|");
    let mut out = format!("# {}\n\n{}.\n\n| {} | {} | {} | {} | {} |\n|---|---|---|---|---|\n", tr::list_title(), tr::shortcuts(rows.len()), tr::keys(), tr::app(), tr::action(), tr::works(), tr::found_in());
    for s in rows {
        let works = if s.enabled { works_word(s) } else { tr::off() };
        let found = if s.estimated { format!("{} ({})", s.source_label(), tr::guess()) } else { s.source_label().to_string() };
        out.push_str(&format!("| {} | {} | {} | {} | {} |\n", cell(&trigger_text(&s.trigger)), cell(&s.app), cell(&s.display_action()), works, cell(&found)));
    }
    out
}

/// The rows as CSV, for a spreadsheet.
fn list_csv(rows: &[&Shortcut]) -> String {
    let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
    let mut out = format!("{}\n", [tr::keys(),tr::key_words(),tr::app(),tr::action(),tr::works(),tr::found_in(),tr::estimated(),tr::enabled()].join(","));
    for s in rows {
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{}\n",
            q(&trigger_text(&s.trigger)),
            q(&typed_text(&s.trigger)),
            q(&s.app),
            q(&s.display_action()),
            works_word(s),
            q(s.source_label()),
            if s.estimated { tr::yes() } else { tr::no() },
            if s.enabled { tr::yes() } else { tr::no() },
        ));
    }
    out
}

/// Write a file to `dir` and return `(ok, note)`.
fn save_download_in(dir: &std::path::Path, name: &str, text: &str) -> (bool, String) {
    let path = dir.join(name);
    match std::fs::write(&path, text) {
        Ok(()) => (true, tr::saved(&path.display())),
        Err(e) => (false, tr::save_failed(&path.display(), &e)),
    }
}

/// Write a file to the Downloads folder and show it in Finder. Returns `(ok, note)` for the window.
fn save_download(name: &str, text: &str) -> (bool, String) {
    let dir = crate::sources::home().join("Downloads");
    let (ok, msg) = save_download_in(&dir, name, text);
    if ok {
        let _ = std::process::Command::new("/usr/bin/open").arg("-R").arg(dir.join(name)).spawn();
    }
    (ok, msg)
}

/// What a list row asks the tab to do.
enum RowAct {
    Fix(crate::fix::FixAction),
    ShowApp(String),
    LookUp(Trigger),
}

/// Columns of a shortcut list, with their widths. None leaves the column out.
#[derive(Clone, Copy)]
struct ListCols {
    keys: Option<f32>,
    app: f32,
    action: f32,
    works: Option<f32>,
    found: f32,
    fix: f32,
}

const LIST_PAD: f32 = 10.0;
const LIST_GAP: f32 = 8.0;

impl ListCols {
    /// Fixed widths for every column; the action takes the room that is left.
    fn fit(width: f32, keys: bool, works: bool, font: f32) -> ListCols {
        let k = (font / 13.5).max(0.8);
        let keys = keys.then_some(150.0 * k);
        let works = works.then_some(110.0 * k);
        let (app, found, fix) = (180.0 * k, 180.0 * k, 110.0 * k);
        let n = 4 + keys.is_some() as usize + works.is_some() as usize;
        let fixed = keys.unwrap_or(0.0) + works.unwrap_or(0.0) + app + found + fix + (n - 1) as f32 * LIST_GAP + 2.0 * LIST_PAD;
        ListCols { keys, app, action: (width - fixed).max(160.0), works, found, fix }
    }

    /// The columns in order: name, width, and the sort it stands for.
    fn names(&self) -> Vec<(&'static str, f32, Option<SortCol>)> {
        let mut v = Vec::new();
        if let Some(w) = self.keys {
            v.push((tr::keys(), w, Some(SortCol::Keys)));
        }
        v.push((tr::app(), self.app, Some(SortCol::App)));
        v.push((tr::action(), self.action, Some(SortCol::Action)));
        if let Some(w) = self.works {
            v.push((tr::works(), w, Some(SortCol::Works)));
        }
        v.push((tr::found_in(), self.found, Some(SortCol::Found)));
        v.push(("", self.fix, None));
        v
    }
}

/// The column names of a shortcut list. With `sort`, a click on a name sorts by that column,
/// and a second click turns the order around.
fn list_header(ui: &mut egui::Ui, c: &ListCols, mut sort: Option<(&mut SortCol, &mut bool)>) {
    let t = th();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = LIST_GAP;
        ui.add_space(LIST_PAD);
        for (name, w, col) in c.names() {
            fixed(ui, w, |ui| match (col, sort.as_mut()) {
                (Some(col), Some((cur, desc))) => {
                    let on = **cur == col;
                    let arrow = if !on {
                        ""
                    } else if **desc {
                        " ▼"
                    } else {
                        " ▲"
                    };
                    let text = overline(&format!("{name}{arrow}"));
                    let r = ui.add(egui::Label::new(if on { text.color(t.text2) } else { text }).sense(egui::Sense::click()).selectable(false));
                    let dir = if on {
                        if **desc { tr::sorted_down() } else { tr::sorted_up() }
                    } else {
                        ""
                    };
                    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::ColumnHeader, true, on, format!("{name}{dir}")));
                    theme::focus_ring(ui, &r, 4);
                    if r.on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_ui(|ui| {
                            ui.label(tr::sort_by(&name.to_lowercase()));
                        })
                        .clicked()
                    {
                        if on {
                            **desc = !**desc;
                        } else {
                            **cur = col;
                            **desc = false;
                        }
                    }
                }
                _ => {
                    ui.label(overline(name));
                }
            });
        }
    });
    let (line, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().rect_filled(line, 0.0, t.line);
}

enum ListRows<'a> {
    Refs(&'a [&'a Shortcut]),
    Indexed(&'a [Shortcut], &'a [usize]),
}

impl<'a> ListRows<'a> {
    fn len(&self) -> usize {
        match self {
            Self::Refs(rows) => rows.len(),
            Self::Indexed(_, indices) => indices.len(),
        }
    }

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn get(&self, i: usize) -> Option<&'a Shortcut> {
        match self {
            Self::Refs(rows) => rows.get(i).copied(),
            Self::Indexed(all, indices) => indices.get(i).and_then(|&idx| all.get(idx)),
        }
    }

    fn index(&self, i: usize) -> &'a Shortcut {
        match self {
            Self::Refs(rows) => rows[i],
            Self::Indexed(all, indices) => &all[indices[i]],
        }
    }

    fn position_by_key(&self, key: &str) -> Option<usize> {
        match self {
            Self::Refs(rows) => rows.iter().position(|s| crate::favorites::key(s) == key),
            Self::Indexed(all, indices) => indices.iter().position(|&idx| crate::favorites::key(&all[idx]) == key),
        }
    }
}

/// Everything a shortcut list needs to draw.
struct ListView<'a> {
    rows: ListRows<'a>,
    cols: ListCols,
    font: f32,
    not_running: &'a HashSet<String>,
    /// Keeps the scroll place and selection of each list apart.
    id: &'a str,
}

/// A shortcut list: a click selects a row, ↑ ↓ move, ↩ shows the app in By app, Esc clears,
/// a right-click opens the row menu. Each row is one item for VoiceOver.
/// The line below the list holds the actions of the selected row, for the keyboard.
/// `shortcut_list` with a selection that stays on its shortcut when the rows change under it
/// (a background menu read, a new sort). `key` holds the selected shortcut's `favorites::key`.
fn followed_list(ui: &mut egui::Ui, v: &ListView, sel: &mut Option<usize>, key: &mut Option<String>) -> Option<RowAct> {
    if let Some(k) = key.as_deref() {
        let same = sel.and_then(|i| v.rows.get(i)).is_some_and(|s| crate::favorites::key(s) == k);
        if !same {
            *sel = v.rows.position_by_key(k);
        }
    }
    let act = shortcut_list(ui, v, sel);
    *key = sel.and_then(|i| v.rows.get(i)).map(crate::favorites::key);
    act
}

fn shortcut_list(ui: &mut egui::Ui, v: &ListView, sel: &mut Option<usize>) -> Option<RowAct> {
    let t = th();
    let mut act = None;
    let row_h = (v.font * 2.2).round();
    if sel.is_some_and(|s| s >= v.rows.len()) {
        *sel = None;
    }
    let mut reveal = false;
    if !v.rows.is_empty() {
        let popup_open = egui::Popup::is_any_open(ui.ctx());
        let typing = ui.memory(|m| m.focused()).is_some_and(|id| egui::TextEdit::load_state(ui.ctx(), id).is_some());
        let navigate_rows = !typing && !popup_open;
        let activate_row = !ui.ctx().egui_wants_keyboard_input() && !popup_open;
        let last = v.rows.len() - 1;
        ui.input_mut(|i| {
            if navigate_rows && i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                *sel = Some(sel.map_or(0, |s| (s + 1).min(last)));
                reveal = true;
            }
            if navigate_rows && i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                *sel = Some(sel.map_or(0, |s| s.saturating_sub(1)));
                reveal = true;
            }
            if activate_row {
                if i.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                    *sel = None;
                }
                if let Some(s) = *sel
                    && i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                {
                    act = Some(RowAct::ShowApp(v.rows.index(s).owner()));
                }
            }
        });
    }
    let strip_h = 34.0;
    let list_h = (ui.available_height() - strip_h).max(row_h * 3.0);
    let mem = ui.scope_id().with(v.id).with("view");
    let (prev_off, prev_h): (f32, f32) = ui.data(|d| d.get_temp(mem)).unwrap_or((0.0, list_h));
    let mut area = egui::ScrollArea::vertical().id_salt(v.id).auto_shrink([false, false]).max_height(list_h);
    if let (true, Some(s)) = (reveal, *sel) {
        let top = s as f32 * row_h;
        if top < prev_off {
            area = area.vertical_scroll_offset(top);
        } else if top + row_h > prev_off + prev_h {
            area = area.vertical_scroll_offset((top + row_h - prev_h).max(0.0));
        }
    }
    let out = ui
        .scope(|ui| {
            // No gap between rows, so the stripes touch and the row maths of the list stays exact.
            ui.spacing_mut().item_spacing.y = 0.0;
            area.show_rows(ui, row_h, v.rows.len(), |ui, range| {
                for i in range {
                    if let Some(a) = list_row(ui, v, i, row_h, sel) {
                        act = Some(a);
                    }
                }
            })
        })
        .inner;
    ui.data_mut(|d| d.insert_temp(mem, (out.state.clamped_offset().y, out.inner_rect.height())));
    // The actions of the selected row, so the keyboard can reach them.
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.set_min_height(strip_h - 6.0);
        ui.add_space(LIST_PAD - 8.0);
        match sel.and_then(|i| v.rows.get(i)) {
            Some(s) => {
                keycaps(ui, &s.trigger, 11.5);
                ui.add(egui::Label::new(RichText::new(format!("{}: {}", s.app, s.display_action())).size(12.5).color(t.text2)).truncate().selectable(false));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // Right to left: add in reverse so the buttons read in menu order.
                    if let Some(a) = row_actions(ui, s, false, true) {
                        act = Some(a);
                    }
                });
            }
            None => {
                ui.label(RichText::new(tr::row_navigation()).size(12.0).color(t.muted));
            }
        }
    });
    act
}

/// Star, hide, copy, and the jumps to other tabs, for one shortcut. In a menu each item closes it.
fn row_actions(ui: &mut egui::Ui, s: &Shortcut, in_menu: bool, reversed: bool) -> Option<RowAct> {
    let mut act = None;
    let starred = crate::favorites::is_starred(s);
    let hidden = crate::favorites::is_hidden(s);
    let fix = crate::fix::fix_for(s);
    let show_app_label = tr::show_in_by_app(&s.app);
    let mut items: Vec<(String, String, u8)> = vec![
        (
            (if starred { tr::unstar() } else { tr::star() }).into(),
            tr::starred_first().into(),
            0,
        ),
        (
            (if hidden { tr::show_in_peek() } else { tr::hide_in_peek() }).into(),
            tr::hidden_tip().into(),
            1,
        ),
        (
            tr::copy_keys().into(),
            tr::copy_tip().into(),
            2,
        ),
        (
            show_app_label,
            tr::grouped_tip().into(),
            3,
        ),
        (
            tr::lookup_action().into(),
            tr::other_apps_tip().into(),
            4,
        ),
    ];
    if fix.action != crate::fix::FixAction::Nothing {
        items.push((format!("{} …", fix.label), fix.how.clone(), 5));
    }
    if reversed {
        items.reverse();
    }
    for (label, tip, k) in items {
        let b = if in_menu { ui.button(label) } else { ui.add(egui::Button::new(RichText::new(label).size(12.0)).small()) };
        if b.on_hover_text(tip).clicked() {
            match k {
                0 => crate::favorites::toggle(s),
                1 => crate::favorites::toggle_hidden(s),
                2 => ui.ctx().copy_text(trigger_text(&s.trigger)),
                3 => act = Some(RowAct::ShowApp(s.owner())),
                4 => act = Some(RowAct::LookUp(s.trigger.clone())),
                _ => act = Some(RowAct::Fix(fix.action.clone())),
            }
            if in_menu {
                ui.close();
            }
        }
    }
    act
}

/// The words VoiceOver reads for a row.
fn row_words(s: &Shortcut, idle: bool) -> String {
    let mut w = format!("{}, {}, {}", spoken_trigger(&s.trigger), s.app, s.display_action());
    let works = if s.enabled {
        works_word(s).to_lowercase()
    } else {
        tr::off_status().into()
    };
    w.push_str(&format!(", {works}"));
    w.push_str(&format!(", {}", s.source_label()));
    if s.estimated {
        w.push_str(tr::row_guess());
    }
    if idle {
        w.push_str(tr::row_closed());
    }
    if crate::favorites::is_starred(s) {
        w.push_str(tr::row_starred());
    }
    w
}

/// A cell of a list row: the full row height, so every cell centres on the same line.
fn cell(ui: &mut egui::Ui, h: f32, w: f32, add: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(egui::vec2(w, h), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_width(w);
        ui.set_height(h);
        add(ui);
    });
}

/// One row of a shortcut list.
fn list_row(ui: &mut egui::Ui, v: &ListView, i: usize, row_h: f32, sel: &mut Option<usize>) -> Option<RowAct> {
    let t = th();
    let s = v.rows.index(i);
    let selected = *sel == Some(i);
    let idle = conflicts::idle_tool(s, v.not_running);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), row_h), egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Row, true, selected, row_words(s, idle)));
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let hovered = ui.rect_contains_pointer(rect);
    if selected {
        ui.painter().rect(rect, 6.0, t.tint(t.accent, 0.14), egui::Stroke::new(1.0, t.tint(t.accent, 0.5)), egui::StrokeKind::Inside);
    } else if hovered {
        ui.painter().rect_filled(rect, 6.0, t.raised);
    } else if i % 2 == 1 {
        ui.painter().rect_filled(rect, 6.0, theme::mix(t.card, t.text, 0.028));
    }
    let mut act = None;
    let fg = if s.enabled { t.text } else { t.muted };
    let small = v.font - 1.5;
    let c = v.cols;
    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect.shrink2(egui::vec2(LIST_PAD, 0.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
    let ui = &mut row;
    ui.spacing_mut().item_spacing.x = LIST_GAP;
    if let Some(w) = c.keys {
        cell(ui, row_h, w, |ui| keycaps(ui, &s.trigger, v.font - 1.0));
    }
    // The app name goes to the app in By app.
    cell(ui, row_h, c.app, |ui| {
        let r = ui
            .horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                crate::icons::show(ui, s.bundle.as_deref(), &s.app, v.font + 4.5);
                ui.add(egui::Label::new(semi(&s.app).size(v.font).color(fg)).truncate().selectable(false));
            })
            .response
            .interact(egui::Sense::click());
        if r.hovered() {
            let line = egui::Rect::from_min_max(egui::pos2(r.rect.left() + v.font + 10.5, r.rect.bottom() - 4.0), egui::pos2(r.rect.right(), r.rect.bottom() - 3.0));
            ui.painter().rect_filled(line, 0.0, t.tint(fg, 0.5));
        }
        if r.on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_ui(|ui| {
                ui.label(tr::show_in_by_app(&s.app));
            })
            .clicked()
        {
            act = Some(RowAct::ShowApp(s.owner()));
        }
    });
    cell(ui, row_h, c.action, |ui| {
        ui.add(egui::Label::new(RichText::new(s.display_action()).size(v.font).color(fg)).truncate().selectable(false))
            .on_hover_ui(|ui| {
                ui.label(s.display_action());
            });
    });
    if let Some(w) = c.works {
        cell(ui, row_h, w, |ui| {
            if s.enabled {
                scope_tag(ui, s);
            } else {
                ui.label(RichText::new(tr::off()).color(t.muted).size(12.0));
            }
        });
    }
    cell(ui, row_h, c.found, |ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let tags = (s.estimated as u8 as f32) * GUESS_W + (idle as u8 as f32) * 62.0 + ((!s.enabled && c.works.is_none()) as u8 as f32) * 26.0;
        // The tags follow the text; a long source is cut so the tags keep their room.
        ui.scope(|ui| {
            ui.set_max_width((c.found - tags).max(40.0));
            ui.add(egui::Label::new(RichText::new(s.source_label()).color(t.muted).size(small)).truncate().selectable(false))
                .on_hover_ui(|ui| {
                    ui.label(s.display_detail());
                });
        });
        if s.estimated {
            guess_tag(ui);
        }
        if idle {
            ui.label(RichText::new(tr::not_open()).color(t.muted).size(11.5))
                .on_hover_text(tr::idle_tip());
        }
        if !s.enabled && c.works.is_none() {
            ui.label(RichText::new(tr::off_status()).color(t.muted).size(11.5));
        }
    });
    // Where to change it: on the row under the pointer and the selected row, so the list stays quiet.
    cell(ui, row_h, c.fix, |ui| {
        if hovered || selected {
            let fix = crate::fix::fix_for(s);
            if fix.action != crate::fix::FixAction::Nothing
                && ui.link(RichText::new(format!("{} ›", fix.label)).color(t.accent).size(12.0)).on_hover_text(&fix.how).clicked()
            {
                act = Some(RowAct::Fix(fix.action));
            }
        }
    });
    if resp.clicked() {
        *sel = Some(i);
    }
    if resp.double_clicked() {
        act = Some(RowAct::ShowApp(s.owner()));
    }
    resp.context_menu(|ui| {
        *sel = Some(i);
        if let Some(a) = row_actions(ui, s, true, false) {
            act = Some(a);
        }
    });
    act
}

/// One entry of the By app list.
struct AppEntry {
    id: String,
    name: String,
    count: usize,
    open: bool,
    presses: u32,
}

impl AtlasApp {
    /// Close Peek and log why, so a close that surprises the person can be traced in hotkey.log.
    fn close_panel(&mut self, why: &str) {
        let origin = self.panel.as_ref().and_then(|p| p.focus_origin.clone());
        self.dismiss_panel(why);
        if self.screenshot.is_none() {
            if let Some(origin) = origin.filter(crate::hotkey::should_return_focus) {
                crate::hotkey::give_focus_back(&origin);
            }
        }
    }

    fn dismiss_panel(&mut self, why: &str) {
        if self.panel.is_some() {
            crate::hotkey::log(&format!("peek closed: {why}"));
        }
        self.set_panel(None);
    }

    fn set_panel(&mut self, mut p: Option<crate::panel::Panel>) {
        if let Some(new) = p.as_mut() {
            new.focus_origin = match &self.panel {
                Some(old) => old.focus_origin.clone(),
                None => crate::hotkey::front_app(),
            };
        }
        if let Some(old) = self.panel.as_ref() {
            old.save_place();
        }
        self.panel_open.store(p.is_some(), std::sync::atomic::Ordering::Relaxed);
        self.panel = p;
    }

    /// Messages from the ⌘ ⌘ watcher. Runs even while the main window is hidden.
    fn poll_hotkey(&mut self, ctx: &egui::Context) {
        let mut msgs = Vec::new();
        let mut disconnected = false;
        if let Some(rx) = &self.hk_rx {
            loop {
                match rx.try_recv() {
                    Ok(m) => msgs.push(m),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        if disconnected {
            self.hk_rx = None;
            crate::hotkey::mark_listener_off();
            crate::hotkey::log("hotkey: watcher channel disconnected");
        }
        let had_msgs = !msgs.is_empty();
        for m in msgs {
            match m {
                crate::hotkey::HotkeyMsg::Toggle(front) => {
                    if self.panel.is_some() {
                        self.close_panel("toggle");
                    } else if let Some(app) = front {
                        let mut p = crate::panel::Panel::open(app, &self.data.shortcuts, crate::ax::is_trusted(), &self.not_running);
                        // A quick double press: Peek takes the keyboard, so you can type to filter.
                        p.wants_focus = true;
                        self.set_panel(Some(p));
                    }
                }
                crate::hotkey::HotkeyMsg::ShowHeld(front) => {
                    if let Some(app) = front {
                        let mut p = crate::panel::Panel::open(app, &self.data.shortcuts, crate::ax::is_trusted(), &self.not_running);
                        p.held = true;
                        self.set_panel(Some(p));
                    }
                }
                crate::hotkey::HotkeyMsg::ReleasedAll => {
                    if let Some(p) = self.panel.as_mut() {
                        let was_held = p.held;
                        p.held = false;
                        if was_held && !p.pinned && p.flash.is_none() {
                            self.close_panel("released all keys");
                        }
                    }
                }
                crate::hotkey::HotkeyMsg::KeyPressed(keys) => {
                    // Keys typed inside Peek itself (the filter, arrows) are handled there.
                    let focused = ctx.input(|i| i.raw.viewports.get(&panel_viewport()).and_then(|v| v.focused)).unwrap_or(false);
                    let Some(p) = self.panel.as_mut() else { continue };
                    if focused {
                        continue;
                    }
                    // A shortcut that Peek lists lights up for a moment, so you see what ran.
                    match keys.filter(|k| p.has_row(k)) {
                        Some(k) => p.flash = Some((k, std::time::Instant::now())),
                        None if p.pinned => {}
                        None => self.close_panel("key pressed outside Peek"),
                    }
                }
            }
        }
        // Close after the flash, unless pinned.
        let mut panel_changed = had_msgs;
        if let Some(p) = self.panel.as_mut() {
            if p.flash.as_ref().is_some_and(|f| f.1.elapsed().as_millis() > crate::panel::FLASH_MS) {
                panel_changed = true;
                if p.pinned {
                    p.flash = None;
                } else {
                    self.close_panel("flash ended");
                }
            }
        }
        // A pinned Peek follows the app in front.
        if let Some(p) = self.panel.as_ref().filter(|p| p.pinned) {
            if let Some(front) = crate::hotkey::last_other_app().filter(|f| f.bundle != p.app.bundle) {
                // Keep the place the person gave it, so the window stays where it is.
                p.save_place();
                let mut np = crate::panel::Panel::open(front, &self.data.shortcuts, crate::ax::is_trusted(), &self.not_running);
                np.focus_origin = crate::hotkey::front_app()
                    .filter(crate::hotkey::should_return_focus)
                    .or_else(|| p.focus_origin.clone());
                np.pinned = true;
                np.first_frame = false;
                self.panel = Some(np);
                panel_changed = true;
            }
        }
        if let Some(p) = self.panel.as_mut() {
            panel_changed |= p.poll_live();
            let waiting_live = p.live_rx.is_some();
            let active_hold = p.held || crate::hotkey::current_mods() != 0;
            if p.first_frame || panel_changed || waiting_live || active_hold {
                // Draw the panel even when the main window is minimised or covered.
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
            }
            if waiting_live || active_hold {
                ctx.request_repaint_after(std::time::Duration::from_millis(40));
            } else if let Some((_, at)) = &p.flash {
                let left = crate::panel::FLASH_MS.saturating_sub(at.elapsed().as_millis()) as u64;
                ctx.request_repaint_after(std::time::Duration::from_millis(left.max(16)));
            } else if p.pinned {
                // Pinned Peek checks for mouse-switched foreground apps at 2 Hz instead of 25 Hz.
                // `RequestPaintWhileHidden` is sent only when the foreground app actually changes.
                ctx.request_repaint_after(std::time::Duration::from_millis(500));
            }
        } else if panel_changed {
            // Ensure a panel that just closed while the main window is hidden tears down its viewport.
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
        }
    }

    fn show_panel(&mut self, ctx: &egui::Context) {
        let Some(panel) = self.panel.as_mut() else { return };
        let screens = crate::window::work_areas(ctx);
        let anchor = ctx.input(|i| i.viewport().outer_rect.map(|r| r.center())).unwrap_or(screens[0].center());
        let rect = crate::window::peek_rect(panel.placed, panel.size_hint, &screens, anchor);
        if panel.placed.is_some_and(|saved| saved != rect) {
            panel.placed = Some(rect);
        }
        let builder = crate::window::peek_builder(rect, panel.wants_focus);
        let mut outcome = crate::panel::Outcome::Keep;
        let mut open_settings = false;
        ctx.show_viewport_immediate(panel_viewport(), builder, |ui, _class| {
            open_settings = ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Comma));
            // Held open: do not take focus from the app you are working in.
            // A quick double press takes focus, so you can type to filter.
            if panel.first_frame && panel.wants_focus {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            outcome = panel.draw(ui);
            if ui.input(|i| i.viewport().close_requested()) {
                crate::hotkey::log("peek: window close requested");
                outcome = crate::panel::Outcome::Close;
            }
        });
        match outcome {
            crate::panel::Outcome::Keep => {}
            crate::panel::Outcome::Close => self.close_panel("closed in Peek (Esc, Close button, or window)"),
            crate::panel::Outcome::Run(s) => {
                let app = panel.app.clone();
                let pinned = panel.pinned;
                if !pinned {
                    self.dismiss_panel("ran a shortcut");
                }
                crate::hotkey::give_focus_back(&app);
                run_later(app, Some(s), None);
            }
            crate::panel::Outcome::Pass(t) => {
                let app = panel.app.clone();
                self.dismiss_panel("passed keys to the app");
                crate::hotkey::give_focus_back(&app);
                run_later(app, None, Some(t));
            }
        }
        if open_settings {
            self.open_settings(ctx);
        }
    }
}

impl AtlasApp {
    fn draw_main_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let t = th();
        // Background results.
        let mut msgs = Vec::new();
        let mut scan_disconnected = false;
        if let Some(rx) = &self.rx {
            loop {
                match rx.try_recv() {
                    Ok(m) => msgs.push(m),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        scan_disconnected = true;
                        break;
                    }
                }
            }
        }
        for m in msgs {
            match m {
                Msg::Quick(q) => {
                    self.quick = q;
                    self.loaded = true;
                    self.deep = None;
                    self.remap_ui.invalidate_sandbox_cache();
                    self.apply();
                }
                Msg::Deep(d) => {
                    self.deep = Some(d);
                    self.scanning = false;
                    self.rx = None;
                    self.apply();
                }
            }
        }
        if scan_disconnected && self.rx.is_some() {
            self.scanning = false;
            self.rx = None;
            crate::hotkey::log("scan: background scan thread disconnected unexpectedly");
            if self.rescan_pending {
                self.rescan_pending = false;
                self.start_scan(&ctx);
            } else {
                self.scan_failed = true;
            }
        }
        if self.scanning {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        }

        if self.show_welcome {
            let mut start = false;
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(t.bg).inner_margin(egui::Margin::symmetric(20, 14)))
                .show(ui, |ui| start = crate::welcome::show(ui, &mut self.welcome_count, self.logo.as_ref()));
            if start {
                crate::settings::update(|s| s.welcomed = true);
                crate::usage::set_paused(!self.welcome_count);
                self.show_welcome = false;
            }
            return;
        }

        // ⌘F: the search field of this tab. ⌘ + and ⌘ −: the text size of the lists (shared with Peek).
        if !self.recording && matches!(self.tab, Tab::Conflicts | Tab::All | Tab::Lookup | Tab::Apps) {
            use egui::{Key, Modifiers};
            let lists = matches!(self.tab, Tab::All | Tab::Lookup | Tab::Apps);
            ctx.input_mut(|i| {
                if i.consume_key(Modifiers::COMMAND, Key::F) {
                    self.focus_search = true;
                }
                if lists {
                    crate::panel::handle_panel_font_keys(i);
                }
            });
        }
        if !self.data.ax_trusted
            && self.screenshot.is_none()
            && ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::WindowFocused(true))))
        {
            self.last_trust_check = std::time::Instant::now();
            if crate::ax::is_trusted() {
                self.on_permission_granted(&ctx);
            }
        }
        self.refresh_conflict_filters();
        egui::Panel::top("header")
            .frame(egui::Frame::new().fill(t.surface).inner_margin(egui::Margin { left: 20, right: 20, top: 0, bottom: 0 }))
            .show(ui, |ui| self.header(ui));
        if let Some(release) = self.updates.banner(&crate::settings::get()) {
            let version = release.version.to_string();
            match update_notice(ui, release, &self.updates) {
                BannerAction::None => {}
                BannerAction::Install => self.updates.start_install(ui.ctx(), settings_viewport()),
                BannerAction::Skip => {
                    self.updates.clear_install_failure();
                    crate::settings::update(|s| s.dismissed_update = Some(version));
                }
            }
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(t.bg).inner_margin(egui::Margin::symmetric(20, 14)))
            .show(ui, |ui| {
                ui.ctx().accesskit_node_builder(ui.unique_id(), |node| {
                    node.set_role(egui::Role::Group);
                    node.set_label(tr::shortcut_content());
                });
                if !self.loaded {
                    if self.scanning {
                        ui.add_space(90.0);
                        ui.vertical_centered(|ui| {
                            ui.spinner();
                            ui.add_space(6.0);
                            ui.label(medium(tr::reading_shortcuts()).size(16.0).color(t.text2));
                            ui.label(RichText::new(tr::scan_sources()).color(t.muted));
                        });
                    } else {
                        empty(ui, tr::no_enabled_shortcuts(), &tr::check_scan_permissions(tr::sources(), tr::scan_again()));
                    }
                    return;
                }
                match self.tab {
                    Tab::Conflicts => self.conflicts_tab(ui),
                    Tab::Lookup => self.lookup_tab(ui),
                    Tab::All => self.all_tab(ui),
                    Tab::Apps => self.apps_tab(ui),
                    Tab::Sources => self.sources_tab(ui),
                    Tab::Usage => {
                        let list = &self.data.shortcuts;
                        self.use_view.show(ui, list, &self.data.apps, self.scan_gen);
                        // A press counted in the background shows without a click.
                        if crate::usage::counting() && !crate::usage::paused() {
                            ctx.request_repaint_after(std::time::Duration::from_secs(1));
                        }
                    }
                    Tab::Keyboard => {
                        if self.remap_ui.is_open() {
                            // Give the resolver the full scrollable tab while open (key capture is
                            // paused anyway) so Apply, Cancel, and the diff preview never clip at 900x560.
                            let mut scroll = egui::ScrollArea::vertical()
                                .id_salt("keyboard-remap-full")
                                .auto_shrink([false, false]);
                            if self.remap_ui.take_scroll_request() {
                                scroll = scroll.vertical_scroll_offset(0.0);
                            }
                            let mut remap_event = crate::remap_ui::RemapEvent::None;
                            scroll.show(ui, |ui| {
                                remap_event = self.remap_ui.show(
                                    ui,
                                    &self.data.shortcuts,
                                    &self.data.apps,
                                    &self.used,
                                    self.scan_gen,
                                    self.scanning,
                                );
                            });
                            if remap_event.changed() {
                                self.handle_remap_event(remap_event, ui.ctx());
                            }
                        } else {
                            let remap_event = self.remap_ui.show(
                                ui,
                                &self.data.shortcuts,
                                &self.data.apps,
                                &self.used,
                                self.scan_gen,
                                self.scanning,
                            );
                            if remap_event.changed() {
                                self.handle_remap_event(remap_event, ui.ctx());
                            }
                            let conflicts = &self.conflicts;
                            let active_conflicts = &self.live_conflicts;
                            let list = &self.data.shortcuts;
                            // The press counts are read only for the Use colors.
                            let used = if self.keyboard.heat { self.use_view.report(list, self.scan_gen).0 } else { Default::default() };
                            let kb_act = self.keyboard.show_with_remap(
                                ui,
                                list,
                                conflicts,
                                active_conflicts,
                                &self.data.apps,
                                self.remap_ui.sandbox_cache(),
                                self.scan_gen,
                                &mut self.use_view,
                                &used,
                            );
                            if let Some(act) = kb_act {
                                match act {
                                    crate::keyboard::KeyboardAction::Remap(s) => {
                                        self.remap_ui.open(s.clone(), vec![s], None, &self.data.apps, &self.used);
                                    }
                                    crate::keyboard::KeyboardAction::RemapToFree { target, candidate } => {
                                        self.remap_ui.open(target.clone(), vec![target], Some(candidate), &self.data.apps, &self.used);
                                    }
                                }
                            }
                        }
                    }
                }
            });
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BannerAction {
    None,
    Install,
    Skip,
}

fn update_notice(ui: &mut egui::Ui, release: &crate::updates::Manifest, updates: &crate::updates::Checker) -> BannerAction {
    let t = th();
    egui::Panel::top("update_notice")
        .frame(egui::Frame::new().fill(t.raised).inner_margin(egui::Margin::symmetric(20, 7)))
        .show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                let text = tr::version_available(&release.version);
                let notice = ui.label(medium(text).color(t.text));
                ui.ctx().accesskit_node_builder(notice.id, |node| node.set_live(egui::accesskit::Live::Polite));
                if let Some(highlight) = release.short_highlight() {
                    ui.label(RichText::new(highlight).color(t.text2));
                }
                let mut action = if crate::welcome::release_actions(ui, release, updates) {
                    BannerAction::Install
                } else {
                    BannerAction::None
                };
                if !updates.is_installing()
                    && ui.small_button(tr::skip_version()).clicked()
                {
                    action = BannerAction::Skip;
                }
                action
            }).inner
        }).inner
}

impl AtlasApp {
    fn open_settings(&mut self, ctx: &egui::Context) {
        self.raycast_import.invalidate_cache();
        self.settings_open = true;
        ctx.send_viewport_cmd_to(settings_viewport(), egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    fn show_settings(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let builder = egui::ViewportBuilder::default()
            .with_title(tr::keyclash_settings())
            .with_inner_size([680.0, 760.0])
            .with_min_inner_size([560.0, 420.0])
            .with_resizable(true);
        let mut change = crate::welcome::Change::Nothing;
        let mut close = false;
        ctx.show_viewport_immediate(settings_viewport(), builder, |ui, _class| {
            theme::sync(ui.ctx());
            close = settings_should_close(ui);
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(th().bg).inner_margin(egui::Margin::symmetric(20, 14)))
                .show(ui, |ui| change = crate::welcome::settings_content(ui, self.screenshot.is_none(), &self.updates, &mut self.raycast_import));
        });
        match change {
            crate::welcome::Change::CheckForUpdates => self.updates.check(crate::updates::Check::Manual, ctx, settings_viewport()),
            crate::welcome::Change::InstallUpdate => self.updates.start_install(ctx, settings_viewport()),
            crate::welcome::Change::ScanAgain => self.request_rescan(ctx),
            crate::welcome::Change::ShowWelcome => {
                self.welcome_count = crate::settings::get().count_keys;
                self.show_welcome = true;
                close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
            _ => {}
        }
        if close {
            self.raycast_import.clear_secret(ctx);
            self.settings_open = false;
        }
    }
}

fn settings_should_close(ui: &egui::Ui) -> bool {
    let any_popup = egui::Popup::is_any_open(ui.ctx());
    ui.input_mut(|i| {
        i.viewport().close_requested()
            || i.consume_key(egui::Modifiers::COMMAND, egui::Key::W)
            || (!any_popup && i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
    })
}

fn settings_viewport() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("settings")
}

fn panel_viewport() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("shortcuts-panel")
}

/// Run a shortcut from Peek in its app, a moment after focus goes back to that app:
/// press the menu item when it is one, else send its keys.
fn run_later(app: crate::hotkey::FrontApp, s: Option<Shortcut>, keys: Option<Trigger>) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        if let Some(s) = s {
            let own = s.bundle.as_deref() == Some(app.bundle.as_str());
            let pressed = own && crate::panel::menu_path(&s).is_some_and(|path| crate::ax::press_menu_item(app.pid, &path));
            if !pressed {
                // A system-wide hotkey of another tool goes through the system; the app's own keys go to the app.
                let sent = crate::hotkey::post_keys(&s.trigger, own.then_some(app.pid));
                crate::hotkey::log(&format!("peek run {:?} in {}: menu {pressed}, keys {sent}", s.action, app.bundle));
            }
        } else if let Some(t) = keys {
            let sent = crate::hotkey::post_keys(&t, Some(app.pid));
            crate::hotkey::log(&format!("peek pass {:?} to {}: keys {sent}", t, app.bundle));
        }
    });
}

impl eframe::App for AtlasApp {
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        if input.viewport_id == egui::ViewportId::ROOT && self.tab != Tab::Lookup {
            self.lookup_recorder = LookupRecorder::default();
            self.recording = false;
            #[cfg(target_os = "macos")]
            {
                self.lookup_modifier_events = None;
            }
        }
        input.events.retain(|event| {
            if matches!(event, egui::Event::Key { key: egui::Key::Comma, pressed: true, modifiers, .. } if modifiers.matches_logically(egui::Modifiers::COMMAND)) {
                self.open_settings(ctx);
                return false;
            }
            true
        });
        if input.viewport_id == egui::ViewportId::ROOT && self.tab == Tab::Keyboard && self.panel.is_none() && !self.show_welcome && !self.remap_ui.is_open() {
            self.keyboard.handle_input(input, crate::hotkey::current_mods());
        }
    }

    /// Counts and Peek placement still only in memory go to disk.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(p) = &self.panel {
            p.save_place();
        }
        crate::usage::flush();
    }

    /// `--screenshot`: runs every frame, and also while the window is covered or hidden,
    /// so the picture is taken even when nobody can see the window.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        theme::sync(ctx);
        self.follow_layout(ctx);
        self.poll_learn();
        self.poll_hotkey(ctx);
        self.updates.receive();
        if self.raycast_import.poll(ctx) {
            self.rescan_pending = true;
        }
        if self.rescan_pending && !self.scanning {
            self.rescan_pending = false;
            self.start_scan(ctx);
        }
        if self.updates.take_relaunch() {
            self.raycast_import.clear_secret(ctx);
            self.settings_open = false;
            ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
            return;
        }
        if self.screenshot.is_none() && !self.show_welcome {
            if ctx.cumulative_frame_nr() > 0 {
                self.updates.check(crate::updates::Check::Automatic, ctx, settings_viewport());
            } else {
                ctx.request_repaint();
            }
        }
        let Some(path) = self.screenshot.clone() else { return };
        self.frames += 1;
        // Keep drawing even if the window is covered, minimised or on another screen.
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
        ctx.request_repaint();
        let waited = self.started.elapsed().as_secs_f32();
        if !self.shot_asked && (self.frames >= 120 || waited >= 15.0) {
            self.shot_asked = true;
            let slot = self.shot.clone();
            let c2 = ctx.clone();
            let shot = egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
                *slot.lock().unwrap() = Some(img);
                c2.request_repaint();
            }));
            ctx.send_viewport_cmd(shot);
        }
        // Ask again if no picture came back.
        if self.shot_asked && waited >= 30.0 && (self.frames % 30 == 0) {
            self.shot_asked = false;
        }
        let taken = self.shot.lock().unwrap().take();
        if let Some(img) = taken {
            if let Err(message) = save_png(&img, &path) {
                eprintln!("{message}");
                std::process::exit(1);
            }
            std::process::exit(0);
        }
        if waited >= 80.0 {
            eprintln!("{}", tr::screenshot_timeout());
            std::process::exit(1);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        theme::sync(&ctx);
        // `--screenshot … --panel <bundle id>`: draw the panel in the main window to photograph it.
        if self.screenshot.is_some() {
            if self.settings_open {
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().fill(th().bg).inner_margin(egui::Margin::symmetric(20, 14)))
                    .show(ui, |ui| { crate::welcome::settings_content(ui, false, &self.updates, &mut self.raycast_import); });
                return;
            }
            if let Some(p) = self.panel.as_mut() {
                p.draw(ui);
                return;
            }
        }
        self.draw_main_ui(ui);
        self.show_settings(&ctx);
        // Draw Peek last. Both windows share one texture of letter shapes. Letters first drawn in a
        // pass go to the GPU with the next window that paints. When Peek paints last, it sends every
        // new letter of this frame. Before, the main window kept some of them, and while it was hidden
        // it painted them late, over newer letters: Peek then showed words with letters missing.
        self.show_panel(&ctx);
    }

}

fn save_png(img: &egui::ColorImage, path: &std::path::Path) -> Result<(), String> {
    let [w, h] = img.size;
    let mut buf = Vec::with_capacity(w * h * 4);
    for p in &img.pixels {
        buf.extend_from_slice(&[p.r(), p.g(), p.b(), 255]);
    }
    let im = image::RgbaImage::from_raw(w as u32, h as u32, buf).ok_or_else(|| tr::screenshot_size().to_owned())?;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(tr::screenshot_failed)?;
    }
    im.save(path).map_err(tr::screenshot_failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_reports_directory_and_image_write_errors() {
        let dir = tempfile::tempdir().unwrap();
        let img = egui::ColorImage::filled([1, 1], egui::Color32::WHITE);
        let png = dir.path().join("nested/shot.png");
        save_png(&img, &png).unwrap();
        assert_eq!(image::open(&png).unwrap().width(), 1);
        assert!(save_png(&img, &png.join("blocked.png")).is_err());
        assert!(save_png(&img, &dir.path().join("invalid.format")).is_err());
    }

    #[test]
    fn update_banner_exposes_the_release_and_responds_to_accessible_actions() {
        use crate::updates::{Checker, InstallError, InstallMethod, InstallStatus, parse_manifest};
        use egui::accesskit::{Action, ActionRequest, Live, Role, TreeId};

        let release = parse_manifest(br#"{
            "version":"0.1.6","dmg_url":"https://keyclash.app/Keyclash.dmg",
            "release_notes_url":"https://keyclash.app/notes","highlights":["New shortcuts"]
        }"#).unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let frame = |checker: &Checker, rel: &crate::updates::Manifest, time, target: Option<egui::accesskit::NodeId>| {
            let events = target.into_iter().map(|id| egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Click, target_tree: TreeId::ROOT, target_node: id, data: None,
            })).collect();
            let mut action = BannerAction::None;
            let mut output = ctx.run_ui(egui::RawInput { events, time: Some(time), ..Default::default() }, |ui| {
                action = update_notice(ui, rel, checker);
            });
            output.textures_delta.clear();
            assert!(!output.shapes.is_empty());
            (output.platform_output, action)
        };

        let mut direct = Checker::default();
        direct.install_method = InstallMethod::Direct;
        direct.target_bundle = None;
        let (output, _) = frame(&direct, &release, 0.0, None);
        let nodes = output.accesskit_update.unwrap().nodes;
        let has_text = |node: &egui::accesskit::Node, text| node.label() == Some(text) || node.value() == Some(text);
        assert!(nodes.iter().any(|(_, n)| has_text(n, "Keyclash v0.1.6 is available") && n.live() == Some(Live::Polite)));
        assert!(nodes.iter().any(|(_, n)| has_text(n, "New shortcuts")));
        for name in ["Download v0.1.6 DMG", "Release notes"] {
            assert!(nodes.iter().any(|(_, n)| n.role() == Role::Link && has_text(n, name)));
        }
        let (skip, _) = nodes.iter().find(|(_, n)| n.label() == Some("Skip this version")).unwrap();
        assert_eq!(frame(&direct, &release, 0.1, Some(*skip)).1, BannerAction::Skip);

        // Verified ZIP + direct .app bundle shows the in-place Update button and hides Skip while installing.
        let verified = parse_manifest(format!(
            r#"{{"version":"0.1.7","dmg_url":"https://keyclash.app/Keyclash-0.1.7.zip","sha256":"{}","release_notes_url":"https://keyclash.app/notes"}}"#,
            "a".repeat(64)
        ).as_bytes()).unwrap();
        direct.target_bundle = Some(std::path::PathBuf::from("/Applications/Keyclash.app"));
        let nodes = frame(&direct, &verified, 0.2, None).0.accesskit_update.unwrap().nodes;
        let (update_btn, _) = nodes.iter().find(|(_, n)| n.label() == Some("Update to v0.1.7")).unwrap();
        assert_eq!(frame(&direct, &verified, 0.3, Some(*update_btn)).1, BannerAction::Install);

        direct.install = InstallStatus::Installing(verified.version);
        let installing = frame(&direct, &verified, 0.4, None).0.accesskit_update.unwrap().nodes;
        assert!(installing.iter().any(|(_, n)| has_text(n, "Updating to v0.1.7…") && n.live() == Some(Live::Polite)));
        assert!(!installing.iter().any(|(_, n)| n.label() == Some("Skip this version")));

        direct.install = InstallStatus::Failed(InstallError::PermissionDenied);
        let failed = frame(&direct, &verified, 0.5, None).0.accesskit_update.unwrap().nodes;
        assert!(failed.iter().any(|(_, n)| has_text(n, InstallError::PermissionDenied.message()) && n.live() == Some(Live::Polite)));
        assert!(failed.iter().any(|(_, n)| n.role() == Role::Link && has_text(n, "Download v0.1.7")));

        let mut brew = Checker::default();
        brew.install_method = InstallMethod::Homebrew;
        let nodes = frame(&brew, &release, 1.0, None).0.accesskit_update.unwrap().nodes;
        let (copy, _) = nodes.iter().find(|(_, n)| n.label() == Some("Copy brew upgrade --cask keyclash")).unwrap();
        let copied = frame(&brew, &release, 1.1, Some(*copy)).0;
        assert!(copied.commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(s) if s == "brew upgrade --cask keyclash")));
        assert!(copied.accesskit_update.unwrap().nodes.iter().any(|(_, n)| has_text(n, "Copied") && n.live() == Some(Live::Polite)));
        let expired = frame(&brew, &release, 3.2, None).0;
        assert!(!expired.accesskit_update.unwrap().nodes.iter().any(|(_, n)| has_text(n, "Copied")));
    }

    fn sc(app: &str, action: &str, t: Trigger, scope: Scope) -> Shortcut {
        Shortcut::new(app, action, t, scope, Origin::LiveMenu).bundle(Some(&format!("test.{}", app.to_lowercase())))
    }

    fn recorded_key_event(key: egui::Key, physical_key: Option<egui::Key>, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key { key, physical_key, pressed, repeat: false, modifiers }
    }

    #[test]
    fn recorder_looks_up_a_standalone_modifier_on_release() {
        use egui::Key;

        for (key, modifier) in [(Key::ControlLeft, CTRL), (Key::ControlRight, CTRL), (Key::AltLeft, OPT), (Key::AltRight, OPT),
            (Key::ShiftLeft, SHIFT), (Key::ShiftRight, SHIFT), (Key::SuperLeft, CMD), (Key::SuperRight, CMD), (Key::Fn, FN)]
        {
            for (logical, physical) in [(key, None), (Key::A, Some(key)), (key, Some(Key::A))] {
                let mut recorder = LookupRecorder::default();
                let mut press = vec![recorded_key_event(logical, physical, true, egui::Modifiers::NONE)];
                assert_eq!(recorder.capture(&mut press, 0, &[]), None);
                assert!(press.is_empty());
                let mut release = vec![recorded_key_event(logical, physical, false, egui::Modifiers::NONE)];
                assert_eq!(recorder.capture(&mut release, 0, &[]), Some(RecordedLookup::Modifiers(modifier)));
            }
        }
    }

    #[test]
    fn modifier_recording_includes_fn_when_egui_omits_its_event() {
        use egui::{Key, Modifiers};
        let mut recorder = LookupRecorder::default();
        let mut press = vec![recorded_key_event(Key::ControlLeft, None, true, Modifiers::CTRL)];
        assert_eq!(recorder.capture(&mut press, CTRL | FN, &[]), None);
        let mut release = vec![recorded_key_event(Key::ControlLeft, None, false, Modifiers::NONE)];
        let Some(RecordedLookup::Modifiers(mods)) = recorder.capture(&mut release, 0, &[]) else {
            panic!("the modifier lookup should complete on release");
        };
        let query = check_lookup(&modifier_text(mods)).unwrap();
        assert!(query.matches(&Trigger::ModHold { mods: CTRL | FN }));
        assert!(!query.matches(&Trigger::ModHold { mods: CTRL }));

        let mut tap = vec![
            recorded_key_event(Key::ControlLeft, None, true, Modifiers::CTRL),
            recorded_key_event(Key::ControlLeft, None, false, Modifiers::NONE),
        ];
        assert_eq!(recorder.capture(&mut tap, 0, &[(CTRL, FN), (CTRL, 0)]), Some(RecordedLookup::Modifiers(CTRL | FN)));
    }

    #[test]
    fn modifier_recording_waits_for_both_sides_and_clears_on_focus_loss() {
        use egui::{Key, Modifiers};
        let mut recorder = LookupRecorder::default();
        let event = |key, pressed| recorded_key_event(key, None, pressed, Modifiers::NONE);
        let mut both = vec![event(Key::ControlLeft, true), event(Key::ControlRight, true), event(Key::ControlLeft, false)];
        assert_eq!(recorder.capture(&mut both, 0, &[]), None);
        let mut last = vec![event(Key::ControlRight, false)];
        assert_eq!(recorder.capture(&mut last, 0, &[]), Some(RecordedLookup::Modifiers(CTRL)));
        let mut interrupted = vec![event(Key::ControlLeft, true), egui::Event::WindowFocused(false), event(Key::ControlLeft, false)];
        assert_eq!(recorder.capture(&mut interrupted, 0, &[]), None);
    }

    #[test]
    fn recorder_keeps_primary_key_when_modifiers_follow_it() {
        use egui::Key;

        let mut recorder = LookupRecorder::default();
        let mut press = vec![
            recorded_key_event(Key::ControlLeft, Some(Key::ControlLeft), true, egui::Modifiers::CTRL),
            recorded_key_event(Key::A, Some(Key::A), true, egui::Modifiers::CTRL),
            egui::Event::Text("a".into()),
            recorded_key_event(Key::ShiftLeft, Some(Key::ShiftLeft), true, egui::Modifiers::CTRL | egui::Modifiers::SHIFT),
        ];
        assert_eq!(recorder.capture(&mut press, 0, &[]), Some(RecordedLookup::Key(Key::A, egui::Modifiers::CTRL)));
        assert!(press.is_empty());
        let mut release = vec![
            recorded_key_event(Key::ControlLeft, None, false, egui::Modifiers::SHIFT),
            recorded_key_event(Key::ShiftLeft, None, false, egui::Modifiers::NONE),
        ];
        assert_eq!(recorder.capture(&mut release, 0, &[]), None);
    }

    #[test]
    fn recorder_preserves_escape_repeat_and_release_events() {
        use egui::Key;

        let release = egui::Event::Key { key: Key::A, physical_key: Some(Key::A), pressed: false, repeat: false, modifiers: egui::Modifiers::NONE };
        let mut events = vec![
            egui::Event::Key { key: Key::Escape, physical_key: Some(Key::Escape), pressed: true, repeat: true, modifiers: egui::Modifiers::NONE },
            release.clone(),
        ];
        assert_eq!(LookupRecorder::default().capture(&mut events, 0, &[]), Some(RecordedLookup::Key(Key::Escape, egui::Modifiers::NONE)));
        assert_eq!(events, vec![release]);
    }

    #[test]
    fn shortcut_search_matches_exact_triggers_and_falls_back_to_text() {
        let shortcut = sc("Finder", "New Window", Trigger::combo(CMD, "N"), Scope::App);
        for input in [" \t ", "  Cmd+N\t", "window  FINDER", "window command"] {
            let query = input.to_lowercase();
            assert!(ShortcutSearch::new(&query).matches(&shortcut), "{input:?}");
        }
        for query in ["cmd+shift+n", "finder close"] {
            assert!(!ShortcutSearch::new(query).matches(&shortcut), "{query:?}");
        }
    }

    #[test]
    fn keys_sort_in_macos_modifier_order_with_mode_keys_last() {
        let all = [
            sc("AeroSpace", "resize", Trigger::combo(0, "-"), Scope::Mode),
            sc("A", "both", Trigger::combo(CMD | SHIFT, "T"), Scope::App),
            sc("A", "cmd", Trigger::combo(CMD, "T"), Scope::App),
            sc("A", "ctrl", Trigger::combo(CTRL, "T"), Scope::App),
            sc("macOS", "F11", Trigger::combo(0, "F11"), Scope::Global),
            sc("A", "opt", Trigger::combo(OPT, "B"), Scope::App),
        ];
        let mut rows: Vec<usize> = (0..all.len()).collect();
        sort_row_indices(&all, &mut rows, SortCol::Keys, false);
        let order: Vec<&str> = rows.iter().map(|&i| all[i].action.as_str()).collect();
        assert_eq!(order, ["F11", "ctrl", "opt", "cmd", "both", "resize"]);
        // A click on App sorts by app; a second click turns it around.
        sort_row_indices(&all, &mut rows, SortCol::App, true);
        assert_eq!(all[rows[0]].app, "macOS");
    }

    #[test]
    fn system_wide_leaves_out_mode_keys() {
        let mode = sc("AeroSpace", "resize", Trigger::combo(0, "-"), Scope::Mode);
        let global = sc("AeroSpace", "focus", Trigger::combo(OPT, "H"), Scope::Global);
        assert!(!ScopeFilter::Global.keeps(&mode));
        assert!(ScopeFilter::Global.keeps(&global));
        assert!(ScopeFilter::Mode.keeps(&mode));
        assert!(!ScopeFilter::App.keeps(&mode));
    }

    #[test]
    fn near_matches_count_apps_per_modifier_set() {
        let all = [
            sc("A", "new tab", Trigger::combo(CMD, "T"), Scope::App),
            sc("B", "new tab", Trigger::combo(CMD, "T"), Scope::App),
            sc("C", "x", Trigger::combo(OPT | CMD, "T"), Scope::App),
            sc("D", "reopen", Trigger::combo(CMD | SHIFT, "T"), Scope::App),
        ];
        let near = near_matches(&Trigger::combo(CMD | SHIFT, "T"), &all);
        assert_eq!(near, vec![(Trigger::combo(CMD, "T"), 2), (Trigger::combo(OPT | CMD, "T"), 1)]);
        assert!(near_matches(&Trigger::ModTap { mods: OPT, taps: 2 }, &all).is_empty());
    }

    #[test]
    fn by_app_search_without_matches_hides_the_previous_selection() {
        for custom_only in [false, true] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut output = ctx.run_ui(Default::default(), |ui| {
                assert_eq!(app_pane_owner(ui, 0, Some("previous.app"), custom_only), None);
            });
            output.textures_delta.clear();
            let tree = output.platform_output.accesskit_update.unwrap();
            let label = if custom_only { "No matching apps with custom shortcuts." } else { "No matching apps." };
            assert!(tree.nodes.iter().any(|(_, n)| n.label() == Some(label) || n.value() == Some(label)));
        }
    }

    #[test]
    fn shortcut_list_arrows_navigate_outside_text_fields() {
        let key = Trigger::combo(CMD, "A");
        let rows = [sc("First", "One", key.clone(), Scope::App), sc("Second", "Two", key, Scope::App)];
        let rows = rows.iter().collect::<Vec<_>>();
        let ctx = egui::Context::default();
        let id = egui::Id::unique("test-filter");
        let nr = HashSet::new();
        let view = ListView { rows: ListRows::Refs(&rows), cols: ListCols::fit(900.0, true, true, 13.5), font: 13.5, not_running: &nr, id: "test-list" };
        let mut selected = Some(0);
        let mut text = String::new();
        let mut frame = |focus: bool, key: Option<egui::Key>| {
            let events = key.into_iter().map(|key| egui::Event::Key {
                key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE,
            }).collect();
            let mut output = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                // Draw the list first so a preceding TextEdit cannot consume the event for it.
                shortcut_list(ui, &view, &mut selected);
                let edit = ui.add(egui::TextEdit::singleline(&mut text).id(id));
                if focus { edit.request_focus(); } else { edit.surrender_focus(); }
            });
            output.textures_delta.clear();
            selected
        };
        frame(true, None);
        assert_eq!(frame(true, Some(egui::Key::ArrowDown)), Some(0));
        frame(false, None);
        assert_eq!(frame(false, Some(egui::Key::ArrowDown)), Some(1));
        frame(true, None);
        assert_eq!(frame(true, Some(egui::Key::ArrowUp)), Some(1));
        frame(false, None);
        assert_eq!(frame(false, Some(egui::Key::ArrowUp)), Some(0));
    }

    #[test]
    fn shortcut_list_enter_clicks_the_focused_row_action() {
        use egui::accesskit::{Action, ActionRequest, TreeId};

        let row = sc("Editor", "Select All", Trigger::combo(CMD, "A"), Scope::App);
        let rows = [&row];
        let nr = HashSet::new();
        let view = ListView { rows: ListRows::Refs(&rows), cols: ListCols::fit(900.0, true, true, 13.5), font: 13.5, not_running: &nr, id: "test-list" };
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut selected = Some(0);
        let mut frame = |events| {
            let mut action = None;
            let mut output = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                action = shortcut_list(ui, &view, &mut selected);
            });
            output.textures_delta.clear();
            (action, output.platform_output)
        };
        let tree = frame(vec![]).1.accesskit_update.unwrap();
        let (copy, _) = tree.nodes.iter().find(|(_, node)| node.label() == Some("Copy keys")).unwrap();
        let (_, focused) = frame(vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Focus, target_tree: TreeId::ROOT, target_node: *copy, data: None,
        })]);
        assert_eq!(focused.accesskit_update.unwrap().focus, *copy);

        let (action, output) = frame(vec![egui::Event::Key {
            key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE,
        }]);
        assert!(!matches!(action, Some(RowAct::ShowApp(_))), "Enter opened By app with Copy keys focused");
        assert!(output.commands.iter().any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(text) if text == "⌘A")));
    }

    #[test]
    fn custom_only_checkbox_exposes_its_state_and_accepts_keyboard_input() {
        use egui::accesskit::Toggled;
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut custom_only = false;
        let mut focused = false;
        let mut frame = |key: Option<egui::Key>| {
            let events = key.into_iter().map(|key| egui::Event::Key {
                key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE,
            }).collect();
            let mut output = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                focused = custom_only_checkbox(ui, &mut custom_only).has_focus();
            });
            output.textures_delta.clear();
            output.platform_output.accesskit_update.unwrap()
        };
        let initial = frame(None);
        let (id, node) = initial.nodes.iter().find(|(_, n)| n.label() == Some("Custom only")).unwrap();
        assert_eq!(node.role(), egui::Role::CheckBox);
        assert_eq!(node.toggled(), Some(Toggled::False));
        assert_eq!(frame(Some(egui::Key::Tab)).focus, *id);
        let toggled = frame(Some(egui::Key::Space));
        let node = toggled.nodes.iter().find(|(node_id, _)| node_id == id).unwrap();
        assert_eq!(node.1.toggled(), Some(Toggled::True));
        assert!(custom_only && focused);
    }

    #[test]
    fn only_my_apps_keeps_tools_without_an_app() {
        let mine: HashSet<String> = ["test.a".to_string()].into_iter().collect();
        assert!(is_mine(&sc("A", "x", Trigger::combo(CMD, "T"), Scope::App), &mine));
        assert!(!is_mine(&sc("B", "x", Trigger::combo(CMD, "T"), Scope::App), &mine));
        assert!(is_mine(&Shortcut::new("skhd", "x", Trigger::combo(CMD, "T"), Scope::Global, Origin::ConfigFile), &mine));
    }

    #[test]
    fn export_escapes_cells() {
        let s = sc("A|B", "Say \"hi\"", Trigger::combo(CMD, "T"), Scope::App);
        let rows = vec![&s];
        assert!(list_markdown(&rows).contains("| ⌘T | A\\|B | Say \"hi\" | In app |"));
        let csv = list_csv(&rows);
        assert!(csv.lines().nth(1).unwrap().starts_with("\"⌘T\",\"cmd t\",\"A|B\",\"Say \"\"hi\"\"\",In app,"));
    }

    #[test]
    fn list_columns_give_the_action_the_rest() {
        let c = ListCols::fit(1150.0, true, true, 13.5);
        // The default window leaves the action about 360 points.
        assert!(c.action > 340.0, "{}", c.action);
        let no_works = ListCols::fit(1150.0, false, false, 13.5);
        assert!(no_works.action > c.action + 250.0);
        assert_eq!(c.names().len(), 6);
        assert_eq!(no_works.names().len(), 4);
    }

    #[test]
    fn chinese_mode_exposes_localized_controls_and_restores_english() {
        let _guard = crate::i18n::with_test_lang(crate::i18n::Lang::ZhHans);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut custom_only = false;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            custom_only_checkbox(ui, &mut custom_only);
        });
        output.textures_delta.clear();
        let update = output.platform_output.accesskit_update.unwrap();
        assert!(update.nodes.iter().any(|(_, n)| n.label() == Some("仅自定义")));
        assert_eq!(browse_count(5, true), "5 个自定义快捷键");
        assert_eq!(Kind::Clash.title(), "冲突");
        assert_eq!(Origin::LiveMenu.label(), "实时菜单");
        drop(_guard);
        assert_eq!(browse_count(5, true), "5 custom shortcuts");
        assert_eq!(Kind::Clash.title(), "Clash");
        assert_eq!(Origin::LiveMenu.label(), "Live menu");
    }

    fn test_app(shortcuts: Vec<Shortcut>, storage: PathBuf) -> AtlasApp {
        let mut show_kind = HashMap::new();
        for k in KINDS {
            show_kind.insert(k, k != Kind::Shared);
        }
        let quick = ScanResult { shortcuts, ..Default::default() };
        let mut app = AtlasApp {
            quick,
            deep: None,
            data: ScanResult::default(),
            conflicts: Vec::new(),
            live_conflicts: Vec::new(),
            filtered_conflicts: Vec::new(),
            conflict_filters: None,
            kind_counts: [0; 5],
            shared_standard_count: 0,
            conflicts_cache: None,
            all_cache: None,
            apps_list_cache: None,
            apps_owner_cache: None,
            apps_layout_cache: None,
            rx: None,
            loaded: true,
            scanning: false,
            scan_failed: false,
            tab: Tab::Conflicts,
            settings_open: false,
            updates: Default::default(),
            search: String::new(),
            show_kind,
            hide_standard: true,
            include_inactive: false,
            lookup: String::new(),
            lookup_edit: std::time::Instant::now(),
            lookup_spoken: String::new(),
            lookup_sel: None,
            lookup_sel_key: None,
            recording: false,
            lookup_recorder: LookupRecorder::default(),
            #[cfg(target_os = "macos")]
            lookup_modifier_events: None,
            scope_filter: ScopeFilter::All,
            sort_col: SortCol::Keys,
            sort_desc: false,
            only_mine: false,
            custom_only: false,
            all_sel: None,
            all_sel_key: None,
            focus_search: false,
            expanded: HashSet::new(),
            screenshot: None,
            frames: 0,
            shot: Arc::new(Mutex::new(None)),
            shot_asked: false,
            started: std::time::Instant::now(),
            last_trust_check: std::time::Instant::now(),
            install_msg: None,
            keyboard: Default::default(),
            selected_app: None,
            app_filter: String::new(),
            app_sort: AppSort::Name,
            app_reveal: false,
            pane_filter: String::new(),
            pane_for: None,
            uses_month: HashMap::new(),
            uses_key: None,
            uses_month_gen: 0,
            #[cfg(test)]
            test_now_secs: None,
            #[cfg(test)]
            test_usage_store: None,
            hk_rx: None,
            panel_open: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            panel: None,
            used: HashSet::new(),
            not_running: HashSet::new(),
            export_msg: None,
            remap_ui: crate::remap_ui::RemapUi::with_test_storage(storage),
            rescan_pending: false,
            raycast_import: Default::default(),
            learn_rx: None,
            learned: None,
            last_layout_check: std::time::Instant::now(),
            layout_changed: false,
            layout_fixed: true,
            use_view: Default::default(),
            scan_gen: 0,
            scanned_apps: 0,
            enabled_shortcuts: 0,
            in_app_remaps: Vec::new(),
            show_welcome: false,
            welcome_count: false,
            test_scan_launcher: None,
            logo: None,
        };
        app.apply();
        app
    }

    #[test]
    fn either_layout_override_keeps_the_gui_from_polling_macos() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut app = test_app(Vec::new(), dir.path().to_owned());
        app.apply_cli(&crate::Cli::parse(&[], None).unwrap());
        assert!(!app.layout_fixed);
        for args in [vec!["--layout".into(), "Dvorak".into()], vec!["--layout=Dvorak".into()]] {
            let cli = crate::Cli::parse(&args, None).unwrap();
            app.apply_cli(&cli);
            assert!(app.layout_fixed);
            let due = std::time::Instant::now() - std::time::Duration::from_secs(3);
            app.last_layout_check = due;
            app.follow_layout(&ctx);
            assert_eq!(app.last_layout_check, due);
        }
    }

    #[test]
    fn welcome_flag_exposes_first_run_controls_after_setup() {
        use egui::accesskit::Role;
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = test_app(Vec::new(), dir.path().to_owned());
        app.apply_cli(&crate::Cli::parse(&["--welcome".into()], None).unwrap());
        let mut output = ctx.run_ui(Default::default(), |ui| app.draw_main_ui(ui));
        output.textures_delta.clear();
        let nodes = output.platform_output.accesskit_update.unwrap().nodes;
        assert!(nodes.iter().any(|(_, n)| n.role() == Role::CheckBox && n.label() == Some(tr::count_label())));
        assert!(nodes.iter().any(|(_, n)| n.role() == Role::Button && n.label() == Some(tr::start())));
    }

    #[test]
    fn minimum_windows_fit_in_every_language() {
        use crate::i18n::{Lang, LanguagePref, resolve_with, with_test_lang};
        use egui::accesskit::{Node, Role};
        let storage = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        theme::setup(&ctx, Some(theme::Pref::Light));
        let render = |width, height, mut draw: &mut dyn FnMut(&mut egui::Ui)| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height))),
                ..Default::default()
            };
            ctx.run_ui(input.clone(), &mut draw).textures_delta.clear();
            let mut output = ctx.run_ui(input, draw);
            output.textures_delta.clear();
            output
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .into_iter()
                .map(|(_, n)| n)
                .collect::<Vec<_>>()
        };
        for pref in LanguagePref::ALL.into_iter().skip(1) {
            let _guard = with_test_lang(resolve_with(pref, Lang::En));
            theme::set_language_fonts(&ctx);
            let check = |nodes: Vec<&Node>, width: f64, height: f64| {
                for (i, n) in nodes.iter().enumerate() {
                    let a = n.bounds().unwrap();
                    assert!(
                        a.x0 >= 0. && a.x1 <= width && a.y0 >= 0. && a.y1 <= height && a.x1 > a.x0 && a.y1 > a.y0,
                        "{pref:?}: {:?} {a:?}",
                        n.label()
                    );
                    for other in &nodes[..i] {
                        let b = other.bounds().unwrap();
                        assert!(
                            a.x0 >= b.x1 || b.x0 >= a.x1 || a.y0 >= b.y1 || b.y0 >= a.y1,
                            "{pref:?}: {:?} {a:?} overlaps {:?} {b:?}",
                            n.label(),
                            other.label()
                        );
                    }
                }
            };
            let trigger = Trigger::combo(OPT | CMD, "J");
            let shortcuts = vec![
                Shortcut::new("macOS", "Show Desktop", trigger.clone(), Scope::Global, Origin::SystemSettings)
                    .bundle(Some(crate::sources::MACOS)),
                Shortcut::new("Editor", "Jump to Selection", trigger, Scope::App, Origin::MenuFile)
                    .bundle(Some("test.editor")).estimated(true),
                Shortcut::new("Keyboard Maestro", "Run Macro", Trigger::combo(OPT, "K"), Scope::Global, Origin::AppSettings)
                    .bundle(Some(crate::launchers::KM)),
                Shortcut::new("BetterTouchTool", "Move Window", Trigger::combo(OPT, "K"), Scope::Global, Origin::AppSettings)
                    .bundle(Some(crate::launchers::BTT)),
            ];
            let mut app = test_app(shortcuts, storage.path().to_owned());
            for tab in [
                Tab::Conflicts,
                Tab::All,
                Tab::Keyboard,
                Tab::Lookup,
                Tab::Apps,
                Tab::Sources,
                Tab::Usage,
            ] {
                app.tab = tab;
                let nodes = render(900., 560., &mut |ui| app.draw_main_ui(ui));
                let mut controls = nodes.iter().filter(|n| n.role() == Role::Tab).collect::<Vec<_>>();
                assert_eq!(controls.len(), 7, "{pref:?}");
                assert_eq!(controls.iter().filter(|n| n.is_selected() == Some(true)).count(), 1);
                for name in [tr::settings(), tr::scan_again()] {
                    controls.push(nodes.iter().find(|n| n.label() == Some(name)).unwrap());
                }
                if matches!(tab, Tab::Conflicts | Tab::All) {
                    controls.push(
                        nodes
                            .iter()
                            .find(|n| n.role() == Role::TextInput)
                            .expect("search field"),
                    );
                    controls.extend(nodes.iter().filter(|n| {
                        matches!(n.role(), Role::CheckBox | Role::RadioButton | Role::Button)
                            && n.label() != Some(tr::scan_again())
                            && n.label() != Some(tr::settings())
                    }));
                }
                // Cards can scroll vertically. The full link or bullet must fit horizontally
                // between the root margin and card padding, including below the fold.
                let check_card = |node: &Node| {
                    let b = node.bounds().unwrap();
                    assert!(b.x0 >= 36. && b.x1 <= 900. - 36. && b.x1 > b.x0, "{pref:?}: {node:?} outside card");
                };
                if tab == Tab::Conflicts {
                    for label in [tr::keyboard_settings(), tr::give_other_keys(), tr::open_keyboard_maestro(), tr::open_btt()] {
                        let text = format!("{label} ›");
                        let link = nodes.iter().find(|n| n.role() == Role::Link && n.label() == Some(&text))
                            .unwrap_or_else(|| panic!("{pref:?}: missing fix link {text}"));
                        check_card(link);
                    }
                }
                if tab == Tab::Sources {
                    for line in [tr::code_only_menus(), tr::unreadable_hotkeys(), tr::web_shortcuts(), tr::guess_explanation()] {
                        let bullet = nodes.iter().find(|n| n.label() == Some(line) || n.value() == Some(line))
                            .unwrap_or_else(|| panic!("{pref:?}: missing limitation {line}"));
                        check_card(bullet);
                        controls.push(bullet);
                    }
                }
                check(controls, 900., 560.);
            }
            let nodes = render(560., 420., &mut |ui| {
                egui::CentralPanel::default()
                    .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(20, 14)))
                    .show(ui, |ui| {
                        crate::welcome::settings_content(ui, false, &app.updates, &mut app.raycast_import);
                    });
            });
            // The import card can be below the fold, but neither row should overflow
            // the Settings card, even with the longest translated button labels.
            for (first, second) in [
                (tr::raycast_choose(), tr::raycast_path()),
                (tr::raycast_password(), tr::raycast_import()),
            ] {
                let bounds = |label: &str| {
                    nodes.iter().find(|n| n.label() == Some(label))
                        .unwrap_or_else(|| panic!("{pref:?}: missing {label}")).bounds().unwrap()
                };
                let (a, b) = (bounds(first), bounds(second));
                assert!(a.x0 >= 36. && a.x1 <= b.x0 && b.x1 <= 524., "{pref:?}: {first} {a:?}, {second} {b:?}");
            }
            let picker = nodes
                .iter()
                .find(|n| n.role() == Role::ComboBox)
                .expect("language picker");
            assert_eq!(picker.label(), Some(tr::language()));
            assert_eq!(picker.value(), Some(crate::i18n::pref().label()));
            let mut controls = vec![picker];
            for label in [
                tr::auto_appearance(),
                tr::light(),
                tr::dark(),
                tr::check_updates(),
                tr::automatic_checks(),
            ] {
                controls.push(nodes.iter().find(|n| n.label() == Some(label)).unwrap());
            }
            check(controls, 560., 420.);
        }
    }

    #[test]
    fn conflicts_resolver_scrolls_into_view_at_900x560_when_opened_from_scrolled_list() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("aerospace.toml");
        let keys = ["A", "B", "C", "D", "E", "F", "G", "H", "I", "K", "L", "M", "N", "O", "P"];
        let mut toml = String::from("[mode.main.binding]\n");
        let mut shortcuts = Vec::new();
        for (idx, k) in keys.iter().enumerate() {
            let low = k.to_lowercase();
            let act = format!("act {idx:02}");
            toml.push_str(&format!("alt-{low} = '{act}'\n"));
            shortcuts.push(
                Shortcut::new("AeroSpace", &act, Trigger::combo(OPT, *k), Scope::Global, Origin::ConfigFile)
                    .bundle(Some(crate::remap::AEROSPACE))
                    .detail(format!("{} · [mode.main.binding] alt-{low}", cfg.display())),
            );
            shortcuts.push(
                Shortcut::new("OtherTool", &act, Trigger::combo(OPT, *k), Scope::Global, Origin::AppSettings)
                    .bundle(Some("com.example.other")),
            );
        }
        std::fs::write(&cfg, &toml).unwrap();

        let mut app = test_app(shortcuts, dir.path().join("agent"));
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 560.0));

        let run = |app: &mut AtlasApp, events| {
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), events, ..Default::default() }, |ui| {
                app.draw_main_ui(ui);
            });
            out.textures_delta.clear();
            out
        };

        // Render and scroll deep into the 15-conflict list.
        run(&mut app, vec![]);
        let wheel = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -2400.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        };
        run(&mut app, vec![egui::Event::PointerMoved(egui::pos2(450.0, 350.0)), wheel]);
        let scrolled = run(&mut app, vec![]);
        let nodes = scrolled.platform_output.accesskit_update.unwrap().nodes;
        let (btn_id, _) = nodes
            .iter()
            .find(|(_, n)| n.label() == Some("Remap AeroSpace: act 14"))
            .expect("Bottom conflict Remap button");

        // Click the bottom row's Remap button via AccessKit and verify resolver snaps cleanly into [0, 560].
        let click = egui::accesskit::ActionRequest {
            action: egui::accesskit::Action::Click,
            target_tree: egui::accesskit::TreeId::ROOT,
            target_node: *btn_id,
            data: None,
        };
        run(&mut app, vec![egui::Event::AccessKitActionRequest(click)]);
        let opened = run(&mut app, vec![]);
        let open_nodes = opened.platform_output.accesskit_update.unwrap().nodes;
        for wanted in ["Apply change", "Cancel"] {
            let (_, node) = open_nodes.iter().find(|(_, n)| n.label() == Some(wanted)).unwrap_or_else(|| panic!("Missing {wanted}"));
            let b = node.bounds().unwrap_or_else(|| panic!("Missing bounds for {wanted}"));
            assert!(b.y0 >= 0.0 && b.y1 <= 560.0, "{wanted} out of 900x560 viewport: y0={} y1={}", b.y0, b.y1);
        }
    }

    #[test]
    fn keyboard_tab_resolver_stays_unclipped_at_900x560_and_1240x800_and_restores_map() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("aerospace.toml");
        std::fs::write(&cfg, "[mode.main.binding]\nalt-h = 'focus left'\n").unwrap();
        let aero = Shortcut::new("AeroSpace", "focus left", Trigger::combo(OPT, "H"), Scope::Global, Origin::ConfigFile)
            .bundle(Some(crate::remap::AEROSPACE))
            .detail(format!("{} · [mode.main.binding] alt-h", cfg.display()));
        let other = Shortcut::new("OtherTool", "Hide", Trigger::combo(OPT, "H"), Scope::Global, Origin::AppSettings)
            .bundle(Some("com.example.other"));

        let mut app = test_app(vec![aero.clone(), other], dir.path().join("agent"));
        app.tab = Tab::Keyboard;
        app.keyboard.locked = OPT;
        app.keyboard.selected = Some("J".into());
        app.remap_ui.open(aero.clone(), vec![aero.clone()], Some(Trigger::combo(OPT, "J")), &app.data.apps, &app.used);

        let ctx = egui::Context::default();
        ctx.enable_accesskit();

        for (w, h) in [(900.0, 560.0), (1240.0, 800.0)] {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, h));
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                app.draw_main_ui(ui);
            });
            out.textures_delta.clear();
            let nodes = out.platform_output.accesskit_update.unwrap().nodes;
            for wanted in ["Apply change", "Cancel"] {
                let (_, node) = nodes.iter().find(|(_, n)| n.label() == Some(wanted)).unwrap_or_else(|| panic!("Missing {wanted} at {w}x{h}"));
                let b = node.bounds().unwrap();
                assert!(b.y0 >= 0.0 && b.y1 <= f64::from(h), "{wanted} clipped at {w}x{h}: y0={} y1={}", b.y0, b.y1);
            }
        }

        // Seed an applied remap in isolated test storage so the Undo bar is visible once the
        // resolver closes, then close via Cancel (without triggering a live macOS background scan).
        let menus = crate::remap::MenuAccess::new(&[]);
        let seed_plan = crate::remap::propose(&aero, &crate::agent::shortcut_id(&aero), &Trigger::combo(OPT, "K"), &menus).unwrap();
        let storage = dir.path().join("agent");
        crate::remap::apply_in(&storage, &seed_plan).unwrap();

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 560.0));
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            app.draw_main_ui(ui);
        });
        out.textures_delta.clear();
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        let (cancel_id, _) = nodes.iter().find(|(_, n)| n.label() == Some("Cancel")).unwrap();
        let click = egui::accesskit::ActionRequest {
            action: egui::accesskit::Action::Click,
            target_tree: egui::accesskit::TreeId::ROOT,
            target_node: *cancel_id,
            data: None,
        };
        let mut out2 = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), events: vec![egui::Event::AccessKitActionRequest(click)], ..Default::default() },
            |ui| {
                app.draw_main_ui(ui);
            },
        );
        out2.textures_delta.clear();
        assert!(!app.remap_ui.is_open());
        app.remap_ui.sync_with_scan(&app.data.shortcuts, &app.data.apps, &app.used);

        // Render Keyboard map at 900x560 WITH the Undo bar present; both Undo bar and space bar must fit!
        let mut out3 = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            app.draw_main_ui(ui);
        });
        out3.textures_delta.clear();
        let map_nodes = out3.platform_output.accesskit_update.unwrap().nodes;
        assert!(map_nodes.iter().any(|(_, n)| n.label() == Some("Undo last remap")));
        let (_, space_node) = map_nodes
            .iter()
            .find(|(_, n)| n.label().is_some_and(|l| l.starts_with("opt option alt space:")))
            .expect("Space key on restored Keyboard map");
        let sb = space_node.bounds().unwrap();
        assert!(sb.y0 >= 0.0 && sb.y1 <= 560.0, "Space bar clipped at 900x560 with Undo bar: y0={} y1={}", sb.y0, sb.y1);
    }

    #[test]
    fn keyboard_can_reach_and_open_the_map_from_the_localized_clean_slate() {
        use crate::i18n::{Lang, with_test_lang};
        let _guard = with_test_lang(Lang::Fr);
        let dir = tempfile::tempdir().unwrap();
        let shortcut = Shortcut::new("Notes", "New Note", Trigger::combo(CMD, "N"), Scope::App, Origin::AppSettings);
        let mut app = test_app(vec![shortcut], dir.path().join("agent"));
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        theme::setup(&ctx, Some(theme::Pref::Dark));
        let mut frame = |key: Option<egui::Key>| {
            let events = key.into_iter().map(|key| egui::Event::Key {
                key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE,
            }).collect();
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900., 560.))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| app.draw_main_ui(ui));
            out.textures_delta.clear();
            out.platform_output.accesskit_update.unwrap()
        };
        let tree = frame(None);
        let (button, _) = tree.nodes.iter()
            .find(|(_, n)| n.role() == egui::accesskit::Role::Button && n.label() == Some("Afficher le clavier"))
            .expect("localized Keyboard map button");
        assert!((0..tree.nodes.len()).any(|_| frame(Some(egui::Key::Tab)).focus == *button),
            "Tab never reached the Keyboard map button");
        frame(Some(egui::Key::Enter));
        assert!(app.tab == Tab::Keyboard);
    }

    #[test]
    fn zero_conflicts_victory_state_shows_resolved_count_fits_900x560_and_opens_keyboard_map() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("aerospace.toml");
        std::fs::write(&cfg, "[mode.main.binding]\nalt-h = 'focus left'\n").unwrap();
        let aero = Shortcut::new("AeroSpace", "focus left", Trigger::combo(OPT, "H"), Scope::Global, Origin::ConfigFile)
            .bundle(Some(crate::remap::AEROSPACE))
            .detail(format!("{} · [mode.main.binding] alt-h", cfg.display()));
        let other = Shortcut::new("OtherTool", "Hide", Trigger::combo(OPT, "H"), Scope::Global, Origin::AppSettings)
            .bundle(Some("com.example.other"));

        let storage = dir.path().join("agent");
        let mut app = test_app(vec![aero.clone(), other.clone()], storage.clone());
        assert_eq!(app.verified_resolved_count(), 0);

        // Apply a real in-app remap in isolated test storage and record the verified RemapEvent::Applied
        // (matching `RemapUi::show` returning `Applied` before rescan).
        let menus = crate::remap::MenuAccess::new(&[]);
        let aero_id = crate::agent::shortcut_id(&aero);
        let plan = crate::remap::propose(&aero, &aero_id, &Trigger::combo(OPT, "J"), &menus).unwrap();
        let applied = crate::remap::apply_in(&storage, &plan).unwrap();
        let buckets = app.conflict_buckets_for(&aero_id);
        assert_eq!(buckets.len(), 1);
        app.in_app_remaps.push(VerifiedRemap {
            plan_id: applied.plan.plan_id,
            applied_at: applied.applied_at,
            buckets,
        });

        // Simulate rescan after resolving the last remaining conflict (⌥H -> ⌥J), plus an inactive caveat
        // so we test the tightest real-world 900x560 layout with production theme::setup.
        let aero_moved = Shortcut::new("AeroSpace", "focus left", Trigger::combo(OPT, "J"), Scope::Global, Origin::ConfigFile)
            .bundle(Some(crate::remap::AEROSPACE))
            .detail(format!("{} · [mode.main.binding] alt-j", cfg.display()));
        let closed_a = Shortcut::new("ClosedA", "Run", Trigger::combo(OPT, "K"), Scope::Global, Origin::AppSettings)
            .bundle(Some("com.example.closeda"));
        let closed_b = Shortcut::new("ClosedB", "Run", Trigger::combo(OPT, "K"), Scope::Global, Origin::AppSettings)
            .bundle(Some("com.example.closedb"));
        app.quick.ax_trusted = true;
        app.quick.apps = vec![
            AppInfo { name: "ClosedA".into(), bundle: Some("com.example.closeda".into()), path: "/Applications/ClosedA.app".into(), running: false, has_electron: false, background_only: false },
            AppInfo { name: "ClosedB".into(), bundle: Some("com.example.closedb".into()), path: "/Applications/ClosedB.app".into(), running: true, has_electron: false, background_only: false },
        ];
        app.quick.shortcuts = vec![aero_moved, other, closed_a, closed_b];
        app.apply();
        assert_eq!(app.verified_resolved_count(), 1);

        let ctx = egui::Context::default();
        theme::setup(&ctx, Some(theme::Pref::Light));
        ctx.enable_accesskit();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 560.0));
        // Render the same resolved state with Undo visible and the actual localized filter name.
        // Two frames let egui settle wrapping after the language and font change.
        for pref in crate::i18n::LanguagePref::ALL.into_iter().skip(1) {
            use crate::i18n::{Lang, resolve_with, with_test_lang};
            use egui::accesskit::{Live, Role};
            let _guard = with_test_lang(resolve_with(pref, Lang::En));
            theme::set_language_fonts(&ctx);
            let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            ctx.run_ui(input.clone(), |ui| app.draw_main_ui(ui)).textures_delta.clear();
            let mut out = ctx.run_ui(input, |ui| app.draw_main_ui(ui));
            out.textures_delta.clear();
            let nodes = out.platform_output.accesskit_update.unwrap().nodes;
            let find = |text: &str| {
                nodes.iter()
                    .map(|(_, node)| node)
                    .find(|n| n.label() == Some(text) || n.value() == Some(text))
                    .unwrap_or_else(|| panic!("{pref:?}: missing {text}"))
            };
            let heading = find(tr::zero_active_conflicts());
            assert_eq!(heading.role(), Role::Heading);
            assert_eq!(heading.level(), Some(2));
            assert_eq!(heading.live(), Some(Live::Polite));
            let button = find(tr::explore_keyboard());
            assert_eq!(button.role(), Role::Button);
            let summary = find(&tr::one_conflict_resolved(tr::checked_apps(4, 4)));
            let caveat = find(&tr::one_inactive_conflict(tr::include_inactive()));
            let mut bottom = 0.;
            for node in [find(tr::all_clear()), heading, summary, caveat, button] {
                let b = node.bounds().unwrap();
                assert!(b.x0 >= 20. && b.x1 <= 880. && b.y0 >= bottom && b.y1 <= 546.,
                    "{pref:?}: clipped or overlapping victory content {b:?} after {bottom}");
                bottom = b.y1;
            }
        }
        theme::set_language_fonts(&ctx);
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            app.draw_main_ui(ui);
        });
        out.textures_delta.clear();
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;

        fn node_text(n: &egui::accesskit::Node) -> Option<&str> { n.label().or_else(|| n.value()) }
        let (_, heading) = nodes
            .iter()
            .find(|(_, n)| node_text(n) == Some("0 active conflicts remaining"))
            .expect("Clean-slate victory heading");
        assert_eq!(heading.role(), egui::accesskit::Role::Heading);
        assert_eq!(heading.live(), Some(egui::accesskit::Live::Polite));
        assert!(
            nodes.iter().any(|(_, n)| node_text(n).is_some_and(|l| l.contains("1 conflict resolved") && l.contains("4 shortcuts across 4 apps"))),
            "Exact resolved and scanned summary missing"
        );

        let (btn_id, btn_node) = nodes
            .iter()
            .find(|(_, n)| node_text(n) == Some("Explore Keyboard map"))
            .expect("Explore Keyboard map button");
        let b = btn_node.bounds().unwrap();
        // Account for 14pt bottom CentralPanel margin (scroll clip bottom = 546).
        assert!(b.y0 >= 0.0 && b.y1 <= 546.0, "Victory CTA clipped by scroll viewport at 900x560: y0={} y1={}", b.y0, b.y1);

        // With the Accessibility permission banner visible, focusing the CTA scrolls it into view (<= 546).
        app.quick.ax_trusted = false;
        app.apply();
        let mut out_perm = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            app.draw_main_ui(ui);
        });
        out_perm.textures_delta.clear();
        let perm_nodes = out_perm.platform_output.accesskit_update.unwrap().nodes;
        let (perm_btn_id, _) = perm_nodes
            .iter()
            .find(|(_, n)| node_text(n) == Some("Explore Keyboard map"))
            .expect("Explore Keyboard map button with permission banner");
        let focus_req = egui::accesskit::ActionRequest {
            action: egui::accesskit::Action::Focus,
            target_tree: egui::accesskit::TreeId::ROOT,
            target_node: *perm_btn_id,
            data: None,
        };
        // Frame 1 delivers AccessKit Focus -> Frame 2 fires gained_focus() + scroll_to_rect -> Frame 3 paints scrolled.
        let mut out_f1 = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), events: vec![egui::Event::AccessKitActionRequest(focus_req)], ..Default::default() },
            |ui| {
                app.draw_main_ui(ui);
            },
        );
        out_f1.textures_delta.clear();
        let mut out_f2 = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            app.draw_main_ui(ui);
        });
        out_f2.textures_delta.clear();
        let mut out_f3 = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            app.draw_main_ui(ui);
        });
        out_f3.textures_delta.clear();
        let f_nodes = out_f3.platform_output.accesskit_update.unwrap().nodes;
        let (_, f_btn) = f_nodes
            .iter()
            .find(|(_, n)| node_text(n) == Some("Explore Keyboard map"))
            .expect("Focused Explore Keyboard map button");
        let fb = f_btn.bounds().unwrap();
        assert!(fb.y0 >= 0.0 && fb.y1 <= 546.0, "Focused Victory CTA did not scroll into 546pt clip rect: y0={} y1={}", fb.y0, fb.y1);

        // Restore trusted state and click the single secondary CTA to navigate cleanly to Keyboard map.
        app.quick.ax_trusted = true;
        app.apply();
        let click = egui::accesskit::ActionRequest {
            action: egui::accesskit::Action::Click,
            target_tree: egui::accesskit::TreeId::ROOT,
            target_node: *btn_id,
            data: None,
        };
        let mut out2 = ctx.run_ui(
            egui::RawInput { screen_rect: Some(screen), events: vec![egui::Event::AccessKitActionRequest(click)], ..Default::default() },
            |ui| {
                app.draw_main_ui(ui);
            },
        );
        out2.textures_delta.clear();
        assert!(app.tab == Tab::Keyboard);
    }

    #[test]
    fn partial_menu_read_empty_inventory_and_filtered_empty_never_falsely_claim_victory() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 560.0));
        fn node_text(n: &egui::accesskit::Node) -> Option<&str> { n.label().or_else(|| n.value()) }

        // 1. Empty inventory (0 shortcuts) must show empty-inventory guidance, NEVER "All clear".
        let mut empty_app = test_app(vec![], dir.path().join("agent-empty"));
        let mut out_e = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            empty_app.draw_main_ui(ui);
        });
        out_e.textures_delta.clear();
        let nodes_e = out_e.platform_output.accesskit_update.unwrap().nodes;
        assert!(nodes_e.iter().any(|(_, n)| node_text(n) == Some("No enabled shortcuts found.")));
        assert!(!nodes_e.iter().any(|(_, n)| node_text(n) == Some("All clear")));

        // 2. Partial menu read via LearnMsg::Learned (`complete: true` -> `complete: false`) drops an
        //    InsideApp duplicate into `retained_menu`: must NOT claim victory or "1 conflict resolved".
        let m1 = Shortcut::new("DemoApp", "Action One", Trigger::combo(CMD, "G"), Scope::App, Origin::LiveMenu)
            .bundle(Some("com.example.demo"));
        let m2 = Shortcut::new("DemoApp", "Action Two", Trigger::combo(CMD, "G"), Scope::App, Origin::LiveMenu)
            .bundle(Some("com.example.demo"));
        let mut partial_app = test_app(vec![], dir.path().join("agent-partial"));
        partial_app.quick.ax_trusted = true;
        let (tx, rx) = mpsc::channel();
        partial_app.learn_rx = Some(rx);
        tx.send(crate::learn::LearnMsg::Learned {
            name: "DemoApp".into(),
            bundle: "com.example.demo".into(),
            shortcuts: vec![m1.clone(), m2],
            complete: true,
            titles: None,
        })
        .unwrap();
        partial_app.poll_learn();
        assert_eq!(partial_app.conflicts.iter().filter(|c| c.kind != Kind::Shared).count(), 1);
        tx.send(crate::learn::LearnMsg::Learned {
            name: "DemoApp".into(),
            bundle: "com.example.demo".into(),
            shortcuts: vec![m1],
            complete: false,
            titles: None,
        })
        .unwrap();
        partial_app.poll_learn();
        let mut out_p = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            partial_app.draw_main_ui(ui);
        });
        out_p.textures_delta.clear();
        let nodes_p = out_p.platform_output.accesskit_update.unwrap().nodes;
        assert!(nodes_p.iter().any(|(_, n)| node_text(n) == Some("Some app menus were only partially read.")));
        assert!(!nodes_p.iter().any(|(_, n)| node_text(n) == Some("All clear")));
        assert_eq!(partial_app.verified_resolved_count(), 0);

        // 2b (R3-B1): Fresh partial watcher read BEFORE deep scan with 2 newly observed actions sharing ⌘H
        //     must NOT mark those fresh rows `retained_menu` and must STILL detect the real duplicate conflict!
        let f1 = Shortcut::new("FreshApp", "One", Trigger::combo(CMD, "H"), Scope::App, Origin::LiveMenu)
            .bundle(Some("com.example.fresh"));
        let f2 = Shortcut::new("FreshApp", "Two", Trigger::combo(CMD, "H"), Scope::App, Origin::LiveMenu)
            .bundle(Some("com.example.fresh"));
        let mut fresh_partial = test_app(vec![], dir.path().join("agent-fresh-partial"));
        let (txf, rxf) = mpsc::channel();
        fresh_partial.learn_rx = Some(rxf);
        txf.send(crate::learn::LearnMsg::Learned {
            name: "FreshApp".into(),
            bundle: "com.example.fresh".into(),
            shortcuts: vec![f1, f2],
            complete: false,
            titles: None,
        })
        .unwrap();
        fresh_partial.poll_learn();
        assert!(fresh_partial.data.shortcuts.iter().all(|s| !s.retained_menu));
        assert_eq!(
            fresh_partial.conflicts.iter().filter(|c| c.kind == Kind::InsideApp).count(),
            1,
            "Fresh partial watcher rows must still participate in duplicate conflict detection"
        );

        // 2c (R3-B2): Empty watcher observation with `complete: false` and observed menu titles
        //     must still suppress "All clear" while preserving existing shortcuts.
        let existing = Shortcut::new("Notes", "New Note", Trigger::combo(CMD, "N"), Scope::App, Origin::LiveMenu)
            .bundle(Some("com.apple.Notes"));
        let mut empty_obs_app = test_app(vec![existing], dir.path().join("agent-empty-obs"));
        empty_obs_app.quick.ax_trusted = true;
        let (txe, rxe) = mpsc::channel();
        empty_obs_app.learn_rx = Some(rxe);
        txe.send(crate::learn::LearnMsg::Learned {
            name: "OtherApp".into(),
            bundle: "com.example.other".into(),
            shortcuts: vec![],
            complete: false,
            titles: Some(HashSet::from(["File".into()])),
        })
        .unwrap();
        empty_obs_app.poll_learn();
        let mut out_eo = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            empty_obs_app.draw_main_ui(ui);
        });
        out_eo.textures_delta.clear();
        let nodes_eo = out_eo.platform_output.accesskit_update.unwrap().nodes;
        assert!(nodes_eo.iter().any(|(_, n)| node_text(n) == Some("Some app menus were only partially read.")));
        assert!(!nodes_eo.iter().any(|(_, n)| node_text(n) == Some("All clear")));

        // 3. Singular grammar for 1 shortcut across 1 app.
        let single = Shortcut::new("Notes", "New Note", Trigger::combo(CMD, "N"), Scope::App, Origin::LiveMenu)
            .bundle(Some("com.apple.Notes"));
        let mut single_app = test_app(vec![single], dir.path().join("agent-single"));
        let mut out_s = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            single_app.draw_main_ui(ui);
        });
        out_s.textures_delta.clear();
        let nodes_s = out_s.platform_output.accesskit_update.unwrap().nodes;
        assert!(nodes_s.iter().any(|(_, n)| node_text(n).is_some_and(|l| l.contains("1 shortcut across 1 app checked"))));

        // 4. Active conflicts hidden by search, closed tools, and mid-scan stay honest.
        let s1 = Shortcut::new("ToolA", "Run", Trigger::combo(OPT, "H"), Scope::Global, Origin::AppSettings)
            .bundle(Some("com.example.toola"));
        let s2 = Shortcut::new("ToolB", "Run", Trigger::combo(OPT, "H"), Scope::Global, Origin::AppSettings)
            .bundle(Some("com.example.toolb"));
        let mut app = test_app(vec![s1, s2], dir.path().join("agent"));
        app.search = "nonexistent-filter".into();
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            app.draw_main_ui(ui);
        });
        out.textures_delta.clear();
        let nodes = out.platform_output.accesskit_update.unwrap().nodes;
        assert!(nodes.iter().any(|(_, n)| node_text(n) == Some("No conflicts match these filters.")));
        assert!(!nodes.iter().any(|(_, n)| node_text(n).is_some_and(|l| l.contains("conflicts remaining"))));

        app.search.clear();
        app.quick.apps = vec![
            AppInfo { name: "ToolA".into(), bundle: Some("com.example.toola".into()), path: "/Applications/ToolA.app".into(), running: false, has_electron: false, background_only: false },
            AppInfo { name: "ToolB".into(), bundle: Some("com.example.toolb".into()), path: "/Applications/ToolB.app".into(), running: true, has_electron: false, background_only: false },
        ];
        app.apply();
        let mut out2 = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            app.draw_main_ui(ui);
        });
        out2.textures_delta.clear();
        let nodes2 = out2.platform_output.accesskit_update.unwrap().nodes;
        assert!(nodes2.iter().any(|(_, n)| node_text(n) == Some("0 active conflicts remaining")));
        assert!(nodes2.iter().any(|(_, n)| node_text(n).is_some_and(|l| l.contains("1 potential conflict in closed tools"))));
        assert!(!nodes2.iter().any(|(_, n)| node_text(n).is_some_and(|l| l.contains("resolved"))));

        app.scanning = true;
        let mut out3 = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            app.draw_main_ui(ui);
        });
        out3.textures_delta.clear();
        let nodes3 = out3.platform_output.accesskit_update.unwrap().nodes;
        assert!(nodes3.iter().any(|(_, n)| node_text(n) == Some("Checking for conflicts…")));
        assert!(!nodes3.iter().any(|(_, n)| node_text(n).is_some_and(|l| l.contains("conflicts remaining"))));

        // 5. First partial read and partial reread with ZERO retained rows (tracked via `incomplete_live_bundles`)
        //    must still block "All clear".
        let one_row = Shortcut::new("PartialApp", "Only Seen", Trigger::combo(CMD, "P"), Scope::App, Origin::LiveMenu)
            .bundle(Some("com.example.partial"));
        let mut deep_app = test_app(vec![], dir.path().join("agent-deep-partial"));
        deep_app.quick.ax_trusted = true;
        deep_app.deep = Some(ScanResult { ax_trusted: true, ..Default::default() });
        let (tx2, rx2) = mpsc::channel();
        deep_app.learn_rx = Some(rx2);
        // First partial read (0 retained rows, bundle recorded in `incomplete_live_bundles`).
        tx2.send(crate::learn::LearnMsg::Learned {
            name: "PartialApp".into(),
            bundle: "com.example.partial".into(),
            shortcuts: vec![one_row.clone()],
            complete: false,
            titles: None,
        })
        .unwrap();
        deep_app.poll_learn();
        let mut out_dp1 = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            deep_app.draw_main_ui(ui);
        });
        out_dp1.textures_delta.clear();
        let nodes_dp1 = out_dp1.platform_output.accesskit_update.unwrap().nodes;
        assert!(nodes_dp1.iter().any(|(_, n)| node_text(n) == Some("Some app menus were only partially read.")));
        assert!(!nodes_dp1.iter().any(|(_, n)| node_text(n) == Some("All clear")));

        // Complete read clears incomplete flag -> now "All clear".
        tx2.send(crate::learn::LearnMsg::Learned {
            name: "PartialApp".into(),
            bundle: "com.example.partial".into(),
            shortcuts: vec![one_row.clone()],
            complete: true,
            titles: None,
        })
        .unwrap();
        deep_app.poll_learn();
        // Partial reread observing the same shortcut (0 retained rows) must block "All clear" again.
        tx2.send(crate::learn::LearnMsg::Learned {
            name: "PartialApp".into(),
            bundle: "com.example.partial".into(),
            shortcuts: vec![one_row],
            complete: false,
            titles: None,
        })
        .unwrap();
        deep_app.poll_learn();
        let mut out_dp2 = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            deep_app.draw_main_ui(ui);
        });
        out_dp2.textures_delta.clear();
        let nodes_dp2 = out_dp2.platform_output.accesskit_update.unwrap().nodes;
        assert!(nodes_dp2.iter().any(|(_, n)| node_text(n) == Some("Some app menus were only partially read.")));
        assert!(!nodes_dp2.iter().any(|(_, n)| node_text(n) == Some("All clear")));

        // 6. Deleting/disabling a conflicting action or modifying a SameModifier pair externally
        //    never inflates verified in-app resolutions, and disabled-only apps don't inflate app count.
        let a_h = Shortcut::new("AppA", "Run", Trigger::combo(CMD, "H"), Scope::Global, Origin::AppSettings)
            .bundle(Some("com.example.a"));
        let a_j = Shortcut::new("AppA", "Run", Trigger::combo(CMD, "J"), Scope::Global, Origin::AppSettings)
            .bundle(Some("com.example.a"));
        let mut b_h = Shortcut::new("AppB", "Hide", Trigger::combo(CMD, "H"), Scope::Global, Origin::AppSettings)
            .bundle(Some("com.example.b"));
        let b_k = Shortcut::new("AppB", "Help", Trigger::combo(CMD, "K"), Scope::Global, Origin::AppSettings)
            .bundle(Some("com.example.b"));
        let mut del_app = test_app(vec![a_h.clone(), a_j.clone(), b_h.clone(), b_k.clone()], dir.path().join("agent-del"));
        del_app.quick.ax_trusted = true;
        b_h.enabled = false;
        del_app.quick.shortcuts = vec![a_h, a_j, b_h, b_k];
        del_app.apply();
        assert_eq!(del_app.verified_resolved_count(), 0);

        // R3-B4: SameModifier double-tap + hold with disabled hold and unrelated new shortcut -> 0 resolved.
        let mod_a = Shortcut::new("ModA", "Peek", Trigger::ModTap { mods: CMD, taps: 2 }, Scope::Global, Origin::AppSettings)
            .bundle(Some("com.example.moda"));
        let mut mod_b = Shortcut::new("ModB", "Hold", Trigger::ModHold { mods: CMD }, Scope::Global, Origin::AppSettings)
            .bundle(Some("com.example.modb"));
        let mod_b_k = Shortcut::new("ModB", "Other", Trigger::combo(CMD, "K"), Scope::Global, Origin::AppSettings)
            .bundle(Some("com.example.modb"));
        let mut same_mod = test_app(vec![mod_a.clone(), mod_b.clone(), mod_b_k.clone()], dir.path().join("agent-samemod"));
        mod_b.enabled = false;
        let mod_a_j = Shortcut::new("ModA", "Extra", Trigger::combo(CMD, "J"), Scope::Global, Origin::AppSettings)
            .bundle(Some("com.example.moda"));
        same_mod.quick.shortcuts = vec![mod_a, mod_a_j, mod_b, mod_b_k];
        same_mod.apply();
        assert_eq!(same_mod.verified_resolved_count(), 0);

        // Disabled-only second app must not inflate scanned app count ("1 shortcut across 1 app").
        let mut disabled_only = Shortcut::new("OffApp", "Off", Trigger::combo(CMD, "L"), Scope::App, Origin::AppSettings)
            .bundle(Some("com.example.off"));
        disabled_only.enabled = false;
        let enabled_only = Shortcut::new("OnApp", "On", Trigger::combo(CMD, "M"), Scope::App, Origin::AppSettings)
            .bundle(Some("com.example.on"));
        let mix_app = test_app(vec![enabled_only, disabled_only], dir.path().join("agent-mix"));
        assert_eq!(mix_app.enabled_shortcuts, 1);
        assert_eq!(mix_app.scanned_apps, 1);

        // 7a (R3-B3): 3 global actions sharing ⌘H resolved with 2 in-app remaps must count as 1 conflict resolved (not 2!).
        let g1 = Shortcut::new("G1", "Act", Trigger::combo(CMD, "H"), Scope::Global, Origin::ConfigFile).bundle(Some("com.example.g1"));
        let g2 = Shortcut::new("G2", "Act", Trigger::combo(CMD, "H"), Scope::Global, Origin::ConfigFile).bundle(Some("com.example.g2"));
        let g3 = Shortcut::new("G3", "Act", Trigger::combo(CMD, "H"), Scope::Global, Origin::ConfigFile).bundle(Some("com.example.g3"));
        let mut three_way = test_app(vec![g1.clone(), g2.clone(), g3.clone()], dir.path().join("agent-three"));
        let b1 = three_way.conflict_buckets_for(&crate::agent::shortcut_id(&g1));
        three_way.in_app_remaps.push(VerifiedRemap { plan_id: "p1".into(), applied_at: 1, buckets: b1 });
        let g1_j = Shortcut::new("G1", "Act", Trigger::combo(CMD, "J"), Scope::Global, Origin::ConfigFile).bundle(Some("com.example.g1"));
        three_way.quick.shortcuts = vec![g1_j.clone(), g2.clone(), g3.clone()];
        three_way.apply();
        assert_eq!(three_way.verified_resolved_count(), 0, "Clash still active on ⌘H while G2 & G3 remain");
        let b2 = three_way.conflict_buckets_for(&crate::agent::shortcut_id(&g2));
        three_way.in_app_remaps.push(VerifiedRemap { plan_id: "p2".into(), applied_at: 2, buckets: b2 });
        let g2_k = Shortcut::new("G2", "Act", Trigger::combo(CMD, "K"), Scope::Global, Origin::ConfigFile).bundle(Some("com.example.g2"));
        three_way.quick.shortcuts = vec![g1_j, g2_k, g3];
        three_way.apply();
        assert_eq!(three_way.verified_resolved_count(), 1, "3-way conflict resolved by 2 remaps is still 1 conflict");

        // 7b (R3-B3): Moving only an app-local shortcut on ⌘H while 2 globals still clash on ⌘H (1 closed) -> 0 resolved.
        let ga = Shortcut::new("GA", "Run", Trigger::combo(CMD, "H"), Scope::Global, Origin::AppSettings).bundle(Some("com.example.ga"));
        let gb = Shortcut::new("GB", "Run", Trigger::combo(CMD, "H"), Scope::Global, Origin::AppSettings).bundle(Some("com.example.gb"));
        let app_s = Shortcut::new("AppS", "Open", Trigger::combo(CMD, "H"), Scope::App, Origin::LiveMenu).bundle(Some("com.example.apps"));
        let mut mixed_h = test_app(vec![ga.clone(), gb.clone(), app_s.clone()], dir.path().join("agent-mixed-h"));
        let app_buckets = mixed_h.conflict_buckets_for(&crate::agent::shortcut_id(&app_s));
        mixed_h.in_app_remaps.push(VerifiedRemap { plan_id: "pa".into(), applied_at: 10, buckets: app_buckets });
        let app_s_j = Shortcut::new("AppS", "Open", Trigger::combo(CMD, "J"), Scope::App, Origin::LiveMenu).bundle(Some("com.example.apps"));
        mixed_h.quick.apps = vec![
            AppInfo { name: "GA".into(), bundle: Some("com.example.ga".into()), path: "/Applications/GA.app".into(), running: false, has_electron: false, background_only: false },
            AppInfo { name: "GB".into(), bundle: Some("com.example.gb".into()), path: "/Applications/GB.app".into(), running: true, has_electron: false, background_only: false },
        ];
        mixed_h.quick.shortcuts = vec![ga, gb, app_s_j];
        mixed_h.apply();
        assert_eq!(mixed_h.verified_resolved_count(), 0, "Global clash on ⌘H still exists even with GA closed");

        // 7c: Two independent InsideApp conflicts sharing ⌘H resolved in-app count as 2, and Undo drops to 1.
        let x1 = Shortcut::new("AppX", "Act1", Trigger::combo(CMD, "H"), Scope::App, Origin::LiveMenu).bundle(Some("com.example.x"));
        let x2 = Shortcut::new("AppX", "Act2", Trigger::combo(CMD, "H"), Scope::App, Origin::LiveMenu).bundle(Some("com.example.x"));
        let y1 = Shortcut::new("AppY", "Act1", Trigger::combo(CMD, "H"), Scope::App, Origin::LiveMenu).bundle(Some("com.example.y"));
        let y2 = Shortcut::new("AppY", "Act2", Trigger::combo(CMD, "H"), Scope::App, Origin::LiveMenu).bundle(Some("com.example.y"));
        let mut multi = test_app(vec![x1.clone(), x2.clone(), y1.clone(), y2.clone()], dir.path().join("agent-multi"));
        let bx = multi.conflict_buckets_for(&crate::agent::shortcut_id(&x1));
        let by = multi.conflict_buckets_for(&crate::agent::shortcut_id(&y1));
        multi.in_app_remaps.push(VerifiedRemap { plan_id: "px".into(), applied_at: 100, buckets: bx });
        multi.in_app_remaps.push(VerifiedRemap { plan_id: "py".into(), applied_at: 101, buckets: by });
        let x1_moved = Shortcut::new("AppX", "Act1", Trigger::combo(CMD, "J"), Scope::App, Origin::LiveMenu).bundle(Some("com.example.x"));
        let y1_moved = Shortcut::new("AppY", "Act1", Trigger::combo(CMD, "K"), Scope::App, Origin::LiveMenu).bundle(Some("com.example.y"));
        multi.quick.shortcuts = vec![x1_moved, x2.clone(), y1_moved.clone(), y2.clone()];
        multi.apply();
        assert_eq!(multi.verified_resolved_count(), 2);
        // Undo AppX remap -> resolved drops from 2 to 1.
        multi.in_app_remaps.retain(|r| !(r.plan_id == "px" && r.applied_at == 100));
        multi.quick.shortcuts = vec![x1, x2, y1_moved, y2];
        multi.apply();
        assert_eq!(multi.verified_resolved_count(), 1);
    }

    #[test]
    fn disconnected_scan_prevents_false_all_clear_unwedges_loading_and_preserves_rescan() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let _logs = crate::hotkey::capture_test_logs();
        fn node_text(n: &egui::accesskit::Node) -> Option<&str> {
            n.label().or_else(|| n.value())
        }
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();

        // (a) Msg::Quick with 1 conflict-free shortcut then drop tx -> must NOT announce "All clear" across frames.
        let mut partial_fail = test_app(vec![], dir.path().join("agent-a"));
        partial_fail.loaded = false;
        let (tx_a, rx_a) = mpsc::channel::<Msg>();
        let quick = ScanResult {
            shortcuts: vec![
                Shortcut::new("Safari", "New Tab", Trigger::combo(CMD, "T"), Scope::App, Origin::MenuFile)
                    .bundle(Some("com.apple.Safari")),
            ],
            ..Default::default()
        };
        tx_a.send(Msg::Quick(quick)).unwrap();
        drop(tx_a);
        partial_fail.rx = Some(rx_a);
        partial_fail.scanning = true;
        for _ in 0..2 {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| partial_fail.draw_main_ui(ui));
            out.textures_delta.clear();
            let nodes = out.platform_output.accesskit_update.unwrap().nodes;
            assert!(
                !nodes.iter().any(|(_, n)| node_text(n).is_some_and(|t| t.contains("All clear"))),
                "failed deep scan must never render All clear"
            );
        }
        assert!(partial_fail.scan_failed);
        assert!(!partial_fail.scanning);
        assert!(!partial_fail.is_clean_slate_conflicts());

        // (b) Drop tx before Msg::Quick -> must NOT wedge on "Reading shortcuts".
        let mut early_fail = test_app(vec![], dir.path().join("agent-b"));
        early_fail.loaded = false;
        let (tx_b, rx_b) = mpsc::channel::<Msg>();
        drop(tx_b);
        early_fail.rx = Some(rx_b);
        early_fail.scanning = true;
        let mut out_b = ctx.run_ui(egui::RawInput::default(), |ui| early_fail.draw_main_ui(ui));
        out_b.textures_delta.clear();
        let nodes_b = out_b.platform_output.accesskit_update.unwrap().nodes;
        assert!(
            !nodes_b.iter().any(|(_, n)| node_text(n).is_some_and(|t| t.contains("Reading shortcuts"))),
            "failed quick scan must not remain wedged on Reading shortcuts"
        );
        assert!(nodes_b.iter().any(|(_, n)| node_text(n) == Some(tr::scan_again())));
        assert!(early_fail.scan_failed);
        assert!(!early_fail.scanning);

        // (c) Permission grant while scanning queues rescan_pending, and disconnect launches via injected hook (no profile writes).
        let launches = Arc::new(AtomicUsize::new(0));
        let held_senders: Arc<Mutex<Vec<mpsc::Sender<Msg>>>> = Arc::new(Mutex::new(Vec::new()));
        let mut queued = test_app(vec![], dir.path().join("agent-c"));
        let launches_clone = launches.clone();
        let senders_clone = held_senders.clone();
        queued.test_scan_launcher = Some(Box::new(move |_| {
            launches_clone.fetch_add(1, Ordering::SeqCst);
            let (tx, rx) = mpsc::channel();
            senders_clone.lock().unwrap().push(tx);
            rx
        }));
        let (tx_c, rx_c) = mpsc::channel::<Msg>();
        queued.rx = Some(rx_c);
        queued.scanning = true;
        queued.rescan_pending = false;
        queued.on_permission_granted(&ctx);
        assert!(queued.rescan_pending);
        assert!(queued.data.ax_trusted);
        assert!(matches!(queued.install_msg, Some((true, _))));
        assert_eq!(launches.load(Ordering::SeqCst), 0);
        drop(tx_c);
        let mut out_c = ctx.run_ui(egui::RawInput::default(), |ui| queued.draw_main_ui(ui));
        out_c.textures_delta.clear();
        assert_eq!(launches.load(Ordering::SeqCst), 1);
        assert!(!queued.rescan_pending);
        assert!(queued.scanning);
        assert!(queued.rx.is_some());
        assert!(!queued.scan_failed);

        let logs = crate::hotkey::take_test_logs();
        assert!(
            logs.iter().any(|l| l.contains("disconnected unexpectedly")),
            "expected disconnect log in test sink, got: {logs:?}"
        );
    }

    #[test]
    fn save_download_in_surfaces_errors_and_writes_in_temp_dir() {
        let dir = tempfile::tempdir().unwrap();
        // Missing directory surfaces (false, error message) without touching ~/Downloads.
        let (ok, msg) = save_download_in(&dir.path().join("missing-dir"), "report.md", "hi");
        assert!(!ok, "expected failure, got: {msg}");
        assert!(!msg.is_empty());
        let (ok_write, ok_msg) = save_download_in(dir.path(), "report.md", "hi");
        assert!(ok_write, "expected success, got: {ok_msg}");
        assert_eq!(std::fs::read_to_string(dir.path().join("report.md")).unwrap(), "hi");
    }

    #[test]
    fn settings_escape_respects_open_popup() {
        let ctx = egui::Context::default();
        let esc = egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };

        // Without an open popup, Escape closes Settings.
        let mut closed_without_popup = false;
        let mut out = ctx.run_ui(esc.clone(), |ui| {
            closed_without_popup = settings_should_close(ui);
        });
        out.textures_delta.clear();
        assert!(closed_without_popup);

        // With an open popup (e.g. Language combo box), Escape must NOT close Settings.
        let popup_id = egui::Id::unique("test-settings-popup");
        egui::Popup::open_id(&ctx, popup_id);
        let mut closed_with_popup = true;
        let mut out2 = ctx.run_ui(esc, |ui| {
            closed_with_popup = settings_should_close(ui);
        });
        out2.textures_delta.clear();
        assert!(!closed_with_popup);
    }

    #[test]
    fn german_macos_settings_source_label_is_not_truncated() {
        let _guard = crate::i18n::with_test_lang(crate::i18n::Lang::De);
        let dir = tempfile::tempdir().unwrap();
        let shortcuts = vec![
            Shortcut::new("macOS", "Minimize", Trigger::combo(CMD, "M"), Scope::Global, Origin::SystemSettings),
            Shortcut::new("Stickies", "Collapse", Trigger::combo(CMD, "M"), Scope::App, Origin::MenuFile),
        ];
        let mut app = test_app(shortcuts, dir.path().join("de-source"));
        let ctx = egui::Context::default();
        crate::theme::setup(&ctx, Some(crate::theme::Pref::Dark));
        for size in [egui::vec2(1240.0, 820.0), egui::vec2(900.0, 560.0)] {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                    ..Default::default()
                },
                |ui| app.draw_main_ui(ui),
            );
            out.textures_delta.clear();
            let mut texts = Vec::new();
            fn collect(shape: &egui::Shape, out: &mut Vec<String>) {
                match shape {
                    egui::Shape::Text(t) => out.push(t.galley.text().to_owned()),
                    egui::Shape::Vec(v) => v.iter().for_each(|s| collect(s, out)),
                    _ => {}
                }
            }
            for cs in &out.shapes {
                collect(&cs.shape, &mut texts);
            }
            assert!(
                texts.iter().any(|t| t == "macOS-Einstellungen"),
                "expected untruncated 'macOS-Einstellungen' at {size:?}, saw: {:?}",
                texts.iter().filter(|t| t.contains("macOS-Einstellung")).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn mods_rank_matches_lexicographical_index_order() {
        fn reference_rank(m: u8) -> (u32, Vec<u8>) {
            let idx: Vec<u8> = [CTRL, OPT, SHIFT, CMD, FN]
                .iter()
                .enumerate()
                .filter(|(_, b)| m & **b != 0)
                .map(|(i, _)| i as u8)
                .collect();
            (idx.len() as u32, idx)
        }
        let bits = [CTRL, OPT, SHIFT, CMD, FN];
        let all_masks: Vec<u8> = (0u8..32)
            .map(|mask| {
                bits.iter()
                    .enumerate()
                    .filter(|(i, _)| mask & (1 << i) != 0)
                    .fold(0u8, |acc, (_, &b)| acc | b)
            })
            .collect();
        for &a in &all_masks {
            for &b in &all_masks {
                assert_eq!(
                    mods_rank(a).cmp(&mods_rank(b)),
                    reference_rank(a).cmp(&reference_rank(b)),
                    "order mismatch for masks {a:#x} vs {b:#x}"
                );
            }
        }
    }

    #[test]
    fn idle_tabs_and_pinned_peek_schedule_no_repaints() {
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let shortcuts = vec![
            sc("Alpha", "Save File", Trigger::combo(CMD, "S"), Scope::App),
            sc("Beta", "Toggle Window", Trigger::combo(OPT, "H"), Scope::Global),
            sc("Gamma", "Hide Window", Trigger::combo(OPT, "H"), Scope::Global),
            sc("Beta", "Find Next", Trigger::combo(CMD, "G"), Scope::App),
        ];
        let mut app = test_app(shortcuts, dir.path().join("agent"));
        app.quick.ax_trusted = true;
        app.apply();

        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1240.0, 820.0));
        for (tab, pointer) in [
            (Tab::Conflicts, None),
            (Tab::Keyboard, None),
            (Tab::All, None),
            (Tab::Apps, Some(egui::pos2(600.0, 400.0))),
            (Tab::Usage, None),
            (Tab::Sources, None),
        ] {
            let ctx = egui::Context::default();
            app.tab = tab;
            // Warm up layout/hover state across 2 frames, then check the steady-state idle frame.
            let mut time = 0.0;
            for frame_idx in 0..3 {
                time += 0.1;
                let events = if frame_idx == 0 {
                    pointer.into_iter().map(egui::Event::PointerMoved).collect()
                } else {
                    Vec::new()
                };
                let mut out = ctx.run_ui(
                    egui::RawInput { screen_rect: Some(screen), time: Some(time), events, ..Default::default() },
                    |ui| app.draw_main_ui(ui),
                );
                out.textures_delta.clear();
                if frame_idx == 2 {
                    let delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
                    assert_eq!(
                        delay,
                        Duration::MAX,
                        "Idle tab {:?} requested repaint after {:?}",
                        std::mem::discriminant(&tab),
                        delay
                    );
                }
            }
        }

        // Unpinned, idle Peek must not spin at 40ms.
        let front = crate::hotkey::FrontApp { bundle: "test.alpha".into(), name: "Alpha".into(), path: None, pid: 0 };
        let mut panel = crate::panel::Panel::open(front, &app.data.shortcuts, false, &app.not_running);
        panel.pinned = false;
        panel.first_frame = false;
        app.set_panel(Some(panel));

        let ctx = egui::Context::default();
        let mut last_delay = Duration::ZERO;
        let mut time = 0.0;
        for _ in 0..3 {
            time += 0.1;
            let mut out = ctx.run_ui(
                egui::RawInput { screen_rect: Some(screen), time: Some(time), ..Default::default() },
                |ui| {
                    app.poll_hotkey(ui.ctx());
                    if let Some(p) = app.panel.as_mut() {
                        p.draw(ui);
                    }
                },
            );
            out.textures_delta.clear();
            last_delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        }
        assert_eq!(
            last_delay,
            Duration::MAX,
            "Idle unpinned Peek must not schedule periodic repaints"
        );

        // Pinned, idle Peek polls at 500ms (2 Hz, 12.5x slower than 40ms) so it still follows mouse-switched apps.
        app.panel.as_mut().unwrap().pinned = true;
        let mut pinned_delay = Duration::ZERO;
        for _ in 0..3 {
            time += 0.1;
            let mut out_pinned = ctx.run_ui(
                egui::RawInput { screen_rect: Some(screen), time: Some(time), ..Default::default() },
                |ui| {
                    app.poll_hotkey(ui.ctx());
                    if let Some(p) = app.panel.as_mut() {
                        p.draw(ui);
                    }
                },
            );
            out_pinned.textures_delta.clear();
            pinned_delay = out_pinned.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        }
        assert_eq!(
            pinned_delay,
            Duration::from_millis(500),
            "Idle pinned Peek must schedule 500ms foreground-app follow poll"
        );

        // A held-opened Peek that is later pinned must clear `held` on ReleasedAll and drop to 500ms.
        let (hk_tx, hk_rx) = mpsc::channel();
        app.hk_rx = Some(hk_rx);
        app.panel.as_mut().unwrap().held = true;
        hk_tx.send(crate::hotkey::HotkeyMsg::ReleasedAll).unwrap();
        let mut rel_delay = Duration::ZERO;
        for _ in 0..3 {
            time += 0.1;
            let mut out_rel = ctx.run_ui(
                egui::RawInput { screen_rect: Some(screen), time: Some(time), ..Default::default() },
                |ui| {
                    app.poll_hotkey(ui.ctx());
                    if let Some(p) = app.panel.as_mut() {
                        p.draw(ui);
                    }
                },
            );
            out_rel.textures_delta.clear();
            rel_delay = out_rel.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        }
        assert!(!app.panel.as_ref().unwrap().held, "ReleasedAll must clear held on a pinned Peek");
        assert_eq!(rel_delay, Duration::from_millis(500));
        app.hk_rx = None;

        // Untrusted Accessibility polls at <=2s while focused, and stays idle when unfocused.
        app.set_panel(None);
        app.quick.ax_trusted = false;
        app.apply();
        app.tab = Tab::Sources;
        let ctx_perm = egui::Context::default();
        let mut out_unfocused = Duration::ZERO;
        for i in 0..3 {
            let mut out = ctx_perm.run_ui(
                egui::RawInput { screen_rect: Some(screen), time: Some(i as f64 * 0.1), focused: false, ..Default::default() },
                |ui| app.draw_main_ui(ui),
            );
            out.textures_delta.clear();
            out_unfocused = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        }
        assert_eq!(out_unfocused, Duration::MAX, "Unfocused untrusted window must not spin");
        let mut out_focused = ctx_perm.run_ui(
            egui::RawInput { screen_rect: Some(screen), time: Some(0.4), focused: true, ..Default::default() },
            |ui| app.draw_main_ui(ui),
        );
        out_focused.textures_delta.clear();
        assert!(
            out_focused.viewport_output[&egui::ViewportId::ROOT].repaint_delay <= Duration::from_secs(2),
            "Focused untrusted window must keep 2s permission poll active"
        );
        app.quick.ax_trusted = true;
        app.apply();
        let front = crate::hotkey::FrontApp { bundle: "test.alpha".into(), name: "Alpha".into(), path: None, pid: 0 };
        let mut panel = crate::panel::Panel::open(front, &app.data.shortcuts, false, &app.not_running);
        panel.pinned = true;
        panel.first_frame = false;
        app.set_panel(Some(panel));

        // Active Peek states (flash, live AX read, held mode) MUST still schedule repaints.
        app.panel.as_mut().unwrap().flash = Some((Trigger::combo(CMD, "S"), std::time::Instant::now()));
        let mut out_flash = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            app.poll_hotkey(ui.ctx());
        });
        out_flash.textures_delta.clear();
        assert!(out_flash.viewport_output[&egui::ViewportId::ROOT].repaint_delay < Duration::from_secs(1));

        let (_tx, rx) = mpsc::channel();
        let p = app.panel.as_mut().unwrap();
        p.flash = None;
        p.live_rx = Some(rx);
        let mut out_live = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            app.poll_hotkey(ui.ctx());
        });
        out_live.textures_delta.clear();
        assert!(out_live.viewport_output[&egui::ViewportId::ROOT].repaint_delay <= Duration::from_millis(50));

        let p = app.panel.as_mut().unwrap();
        p.live_rx = None;
        p.held = true;
        let mut out_held = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
            app.poll_hotkey(ui.ctx());
        });
        out_held.textures_delta.clear();
        assert!(out_held.viewport_output[&egui::ViewportId::ROOT].repaint_delay <= Duration::from_millis(50));
    }

    #[test]
    fn caches_invalidate_on_rescan_filter_language_favorites_layout_and_remap() {
        fn has_text(out: &egui::FullOutput, needle: &str) -> bool {
            let in_shapes = out.shapes.iter().any(|s| {
                if let egui::epaint::Shape::Text(t) = &s.shape {
                    t.galley.text().contains(needle)
                } else {
                    false
                }
            });
            let in_ak = out.platform_output.accesskit_update.as_ref().is_some_and(|u| {
                u.nodes.iter().any(|(_, n)| {
                    n.label().is_some_and(|l| l.contains(needle)) || n.value().is_some_and(|v| v.contains(needle))
                })
            });
            in_shapes || in_ak
        }

        struct RestoreLayout;
        impl Drop for RestoreLayout {
            fn drop(&mut self) {
                crate::layout::set(None);
            }
        }
        let _restore_layout = RestoreLayout;

        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("aerospace.toml");
        std::fs::write(&cfg, "[mode.main.binding]\nalt-h = 'focus left'\n").unwrap();
        let aero = Shortcut::new("AeroSpace", "focus left", Trigger::combo(OPT, "H"), Scope::Global, Origin::ConfigFile)
            .bundle(Some(crate::remap::AEROSPACE))
            .detail(format!("{} · [mode.main.binding] alt-h", cfg.display()));
        let other = Shortcut::new("OtherTool", "Hide", Trigger::combo(OPT, "H"), Scope::Global, Origin::AppSettings)
            .bundle(Some("com.example.other"));
        let editor_save = sc("Editor", "Save Document", Trigger::combo(CMD, "S"), Scope::App);
        let editor_find = sc("Editor", "Find Next", Trigger::combo(CMD, "G"), Scope::App);
        let editor_desktop = sc("Editor", "Custom F11", Trigger::combo(0, "F11"), Scope::App);
        let macos_desktop = Shortcut::new("macOS", "Show Desktop", Trigger::combo(0, "F11"), Scope::Global, Origin::SystemSettings)
            .bundle(Some(crate::sources::MACOS));

        let storage = dir.path().join("agent");
        let mut app = test_app(
            vec![aero.clone(), other.clone(), editor_save.clone(), editor_find.clone(), editor_desktop, macos_desktop],
            storage.clone(),
        );
        app.quick.ax_trusted = true;
        app.apply();

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1240.0, 820.0));
        let draw_tab = |app: &mut AtlasApp, tab: Tab| {
            app.tab = tab;
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                app.draw_main_ui(ui);
            });
            out.textures_delta.clear();
            out
        };

        // Prime all tab caches.
        let out_c = draw_tab(&mut app, Tab::Conflicts);
        assert!(has_text(&out_c, "focus left"));
        let out_a = draw_tab(&mut app, Tab::All);
        assert!(has_text(&out_a, "Save Document"));
        app.selected_app = Some("test.editor".into());
        let out_apps = draw_tab(&mut app, Tab::Apps);
        assert!(has_text(&out_apps, "Save Document"));
        app.keyboard.locked = CMD;
        let out_kb = draw_tab(&mut app, Tab::Keyboard);
        assert!(has_text(&out_kb, "Save Document"));

        // 1. Filter edit immediately updates All, Conflicts, Apps, and Peek caches.
        app.search = "Find Next".into();
        let out_all_f = draw_tab(&mut app, Tab::All);
        assert!(has_text(&out_all_f, "Find Next") && !has_text(&out_all_f, "Save Document"));
        let out_conf_f = draw_tab(&mut app, Tab::Conflicts);
        assert!(!has_text(&out_conf_f, "focus left"));
        app.search.clear();

        app.pane_filter = "Find Next".into();
        let out_apps_f = draw_tab(&mut app, Tab::Apps);
        assert!(has_text(&out_apps_f, "Find Next") && !has_text(&out_apps_f, "Save Document"));
        app.pane_filter.clear();

        let front = crate::hotkey::FrontApp { bundle: "test.editor".into(), name: "Editor".into(), path: None, pid: 0 };
        let mut panel = crate::panel::Panel::open(front, &app.data.shortcuts, false, &app.not_running);
        let draw_panel = |panel: &mut crate::panel::Panel| {
            let mut out = ctx.run_ui(egui::RawInput { screen_rect: Some(screen), ..Default::default() }, |ui| {
                panel.draw(ui);
            });
            out.textures_delta.clear();
            out
        };
        assert!(has_text(&draw_panel(&mut panel), "Save Document"));
        panel.set_query("Find Next");
        let out_panel_f = draw_panel(&mut panel);
        assert!(has_text(&out_panel_f, "Find Next") && !has_text(&out_panel_f, "Save Document"));
        panel.set_query("");

        // 2. Rescan immediately updates All, Apps, and Keyboard caches.
        let added = sc("Editor", "Brand New Command", Trigger::combo(CMD, "B"), Scope::App);
        app.quick.shortcuts.push(added.clone());
        app.apply();
        assert!(has_text(&draw_tab(&mut app, Tab::All), "Brand New Command"));
        assert!(has_text(&draw_tab(&mut app, Tab::Apps), "Brand New Command"));
        assert!(has_text(&draw_tab(&mut app, Tab::Keyboard), "Brand New Command"));

        // 3. Language switch immediately invalidates cached localized text (including Apps tab blocker text).
        assert_eq!(
            app.apps_owner_cache
                .as_ref()
                .and_then(|c| c.taken.get(&Trigger::combo(0, "F11")))
                .map(|v| v[0].text.as_str()),
            Some("macOS: Show Desktop")
        );
        {
            let _zh = crate::i18n::with_test_lang(crate::i18n::Lang::ZhHans);
            assert!(has_text(&draw_tab(&mut app, Tab::Conflicts), "冲突"));
            assert!(has_text(&draw_tab(&mut app, Tab::All), "仅自定义"));
            let _ = draw_tab(&mut app, Tab::Apps);
            assert_eq!(
                app.apps_owner_cache
                    .as_ref()
                    .and_then(|c| c.taken.get(&Trigger::combo(0, "F11")))
                    .map(|v| v[0].text.as_str()),
                Some("macOS: 显示桌面")
            );
            assert!(has_text(&draw_tab(&mut app, Tab::Keyboard), "空格"));
            assert!(has_text(&draw_panel(&mut panel), "菜单"));
        }
        assert!(has_text(&draw_tab(&mut app, Tab::Keyboard), "space"));

        // 4. Favorite & hide toggles bump favorites::generation() and invalidate Keyboard, Apps, and Panel.
        let fav_before = crate::favorites::generation();
        app.keyboard.starred_only = true;
        let out_kb_unstarred = draw_tab(&mut app, Tab::Keyboard);
        assert!(!has_text(&out_kb_unstarred, "Save Document"));
        crate::favorites::toggle(&editor_save);
        assert!(crate::favorites::generation() > fav_before);
        let out_kb_starred = draw_tab(&mut app, Tab::Keyboard);
        assert!(has_text(&out_kb_starred, "Save Document"));
        let out_panel_starred = draw_panel(&mut panel);
        assert!(has_text(&out_panel_starred, "★ STARRED") || has_text(&out_panel_starred, ", starred"));

        let hide_before = crate::favorites::generation();
        crate::favorites::toggle_hidden(&editor_find);
        assert!(crate::favorites::generation() > hide_before);
        let out_panel_hidden = draw_panel(&mut panel);
        assert!(!has_text(&out_panel_hidden, "Find Next"));

        // Clean up global in-memory favorites/hidden state.
        crate::favorites::toggle(&editor_save);
        crate::favorites::toggle_hidden(&editor_find);
        app.keyboard.starred_only = false;

        // 5. Layout change bumps layout::generation() and updates Keyboard key labels & All search cache immediately.
        let layout_before = crate::layout::generation();
        let colemak = crate::layout::Layout {
            id: "test.colemak".into(),
            name: "Colemak".into(),
            keys: [(14, "F".into()), (3, "T".into())].into_iter().collect(),
            shifted: HashMap::new(),
        };
        app.search = "cmd s".into();
        let _ = draw_tab(&mut app, Tab::All);
        let all_layout_before = app.all_cache.as_ref().unwrap().key.layout_gen;
        crate::layout::set(Some(colemak));
        assert!(crate::layout::generation() > layout_before);
        let _ = draw_tab(&mut app, Tab::All);
        assert!(app.all_cache.as_ref().unwrap().key.layout_gen > all_layout_before);
        app.search.clear();
        let out_kb_colemak = draw_tab(&mut app, Tab::Keyboard);
        assert!(has_text(&out_kb_colemak, "Layout: Colemak"));
        crate::layout::set(None);

        // 6. Remap apply and undo invalidate Conflicts and Keyboard caches immediately.
        let menus = crate::remap::MenuAccess::new(&[]);
        let aero_id = crate::agent::shortcut_id(&aero);
        let plan = crate::remap::propose(&aero, &aero_id, &Trigger::combo(OPT, "J"), &menus).unwrap();
        let applied = crate::remap::apply_in(&storage, &plan).unwrap();
        let aero_moved = Shortcut::new("AeroSpace", "focus left", Trigger::combo(OPT, "J"), Scope::Global, Origin::ConfigFile)
            .bundle(Some(crate::remap::AEROSPACE))
            .detail(format!("{} · [mode.main.binding] alt-j", cfg.display()));
        app.quick.shortcuts = vec![aero_moved, other.clone(), editor_save.clone()];
        app.apply();
        let out_resolved = draw_tab(&mut app, Tab::Conflicts);
        assert!(has_text(&out_resolved, "All clear"));

        crate::remap::undo_expected_in(&storage, &applied.plan.plan_id, applied.applied_at).unwrap();
        app.quick.shortcuts = vec![aero, other, editor_save];
        app.apply();
        let out_undone = draw_tab(&mut app, Tab::Conflicts);
        assert!(has_text(&out_undone, "focus left"));
    }

    #[test]
    fn conflicts_tab_traversal_reaches_all_26_cards_without_accesskit() {
        let dir = tempfile::tempdir().unwrap();
        let letters = ["A","B","C","D","E","F","G","H","I","J","K","L","M","N","O","P","Q","R","S","T","U","V","W","X","Y","Z"];
        let mut shortcuts = Vec::new();
        for (i, k) in letters.iter().enumerate() {
            shortcuts.push(
                Shortcut::new("ToolA", &format!("ActA {i:02}"), Trigger::combo(OPT, *k), Scope::Global, Origin::AppSettings)
                    .bundle(Some("com.example.toola")),
            );
            shortcuts.push(
                Shortcut::new("ToolB", &format!("ActB {i:02}"), Trigger::combo(OPT, *k), Scope::Global, Origin::AppSettings)
                    .bundle(Some("com.example.toolb")),
            );
        }
        let mut app = test_app(shortcuts, dir.path().join("agent"));
        app.quick.ax_trusted = true;
        app.apply();
        app.tab = Tab::Conflicts;

        let ctx = egui::Context::default();
        // AccessKit intentionally stays disabled.
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 560.0));
        let mut time = 0.0;
        let mut draw = |events| {
            time += 0.05;
            let mut out = ctx.run_ui(
                egui::RawInput { screen_rect: Some(screen), time: Some(time), events, ..Default::default() },
                |ui| app.draw_main_ui(ui),
            );
            out.textures_delta.clear();
            out
        };
        draw(vec![]);
        draw(vec![]);

        let mut visited: HashSet<egui::Id> = HashSet::new();
        let mut first_id = None;
        for _ in 0..300 {
            draw(vec![egui::Event::Key {
                key: egui::Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]);
            if let Some(id) = ctx.memory(|m| m.focused()) {
                if first_id.is_none() {
                    first_id = Some(id);
                } else if Some(id) == first_id && visited.len() > 30 {
                    break;
                }
                visited.insert(id);
            }
        }
        // 26 conflict cards × 2 fix links = 52 card links + header/toolbar controls (~18).
        assert!(
            visited.len() >= 65,
            "Expected Tab traversal at 900x560 without AccessKit to reach all 26 conflict cards, got only {} focus targets",
            visited.len()
        );
    }

    #[test]
    fn monthly_usage_cache_evicts_expired_apps_across_30_day_cutoff_when_paused() {
        let dir = tempfile::tempdir().unwrap();
        let closed_sc = Shortcut::new("ClosedEditor", "Export PDF", Trigger::combo(CMD | SHIFT, "E"), Scope::App, Origin::MenuFile)
            .bundle(Some("com.example.closededitor"));
        let open_sc = Shortcut::new("OpenApp", "New Document", Trigger::combo(CMD, "N"), Scope::App, Origin::MenuFile)
            .bundle(Some("com.example.openapp"));
        let mut app = test_app(vec![closed_sc.clone(), open_sc], dir.path().join("agent"));
        app.quick.ax_trusted = true;
        app.quick.apps = vec![
            AppInfo {
                name: "ClosedEditor".into(),
                bundle: Some("com.example.closededitor".into()),
                path: "/Applications/ClosedEditor.app".into(),
                running: false,
                has_electron: false,
                background_only: false,
            },
            AppInfo {
                name: "OpenApp".into(),
                bundle: Some("com.example.openapp".into()),
                path: "/Applications/OpenApp.app".into(),
                running: true,
                has_electron: false,
                background_only: false,
            },
        ];
        app.apply();

        // Noon UTC avoids midnight boundary shifts across timezones.
        let t0: u64 = 1_794_225_600;
        let recorded_day = crate::usage::Range::Today.from_day(t0).unwrap();
        let mut store = crate::usage::Store { version: 1, since: t0, days: Default::default() };
        store.add(&recorded_day, "com.example.closededitor", &closed_sc.trigger);
        app.test_usage_store = Some(store);

        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1240.0, 820.0));
        let draw_all = |app: &mut AtlasApp| {
            let mut out = ctx.run_ui(
                egui::RawInput { screen_rect: Some(screen), ..Default::default() },
                |ui| app.draw_main_ui(ui),
            );
            out.textures_delta.clear();
            out
        };
        let has_text = |out: &egui::FullOutput, needle: &str| {
            let mut found = false;
            fn visit(shape: &egui::Shape, needle: &str, found: &mut bool) {
                match shape {
                    egui::Shape::Text(t) if t.galley.text().contains(needle) => *found = true,
                    egui::Shape::Vec(v) => v.iter().for_each(|s| visit(s, needle, found)),
                    _ => {}
                }
            }
            for cs in &out.shapes {
                visit(&cs.shape, needle, &mut found);
            }
            found
        };

        assert!(!crate::usage::counting(), "counting must be paused/inactive in test");
        let gen_before = crate::usage::generation();

        app.tab = Tab::All;
        app.only_mine = true;
        // 29 days later: recorded_day equals the inclusive 30-day cutoff, so ClosedEditor stays in "Only my apps".
        app.test_now_secs = Some(t0 + 29 * 86_400);
        let out_day_29 = draw_all(&mut app);
        assert!(app.uses_month.contains_key("com.example.closededitor"));
        assert!(has_text(&out_day_29, "ClosedEditor"));
        assert!(has_text(&out_day_29, "OpenApp"));

        // Advance clock by 1 day across the 30-day cutoff with counting paused (usage::generation unchanged).
        app.test_now_secs = Some(t0 + 30 * 86_400);
        assert_eq!(crate::usage::generation(), gen_before);
        let out_day_30 = draw_all(&mut app);
        assert!(!app.uses_month.contains_key("com.example.closededitor"), "Expired app must be evicted from uses_month");
        assert!(!has_text(&out_day_30, "ClosedEditor"), "Expired app must be removed from Only my apps");
        assert!(has_text(&out_day_30, "OpenApp"), "Running app must remain in Only my apps");
    }
}
