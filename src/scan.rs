//! Runs every source and merges the results.

use crate::model::*;
use crate::sources::*;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Default)]
pub struct ScanResult {
    pub shortcuts: Vec<Shortcut>,
    pub apps: Vec<AppInfo>,
    pub notes: Vec<SourceNote>,
    /// Bundle ids whose menus were read live in this scan.
    pub live_bundles: Vec<String>,
    pub menu_titles: HashMap<String, crate::ax::MenuTitles>,
    /// Bundle ids with a partial or unavailable live read.
    pub incomplete_live_bundles: HashSet<String>,
    /// Bundle ids whose latest remembered/watcher read was incomplete (`complete: false`),
    /// kept separate from `incomplete_live_bundles` so freshly observed rows are never marked `retained_menu`.
    pub incomplete_remembered: HashSet<String>,
    /// Legacy remembered rows may come from partial scans. Only verified menus replace static rows.
    pub verified_remembered: HashSet<String>,
    pub ax_trusted: bool,
    pub running_helpers: HashSet<String>,
}

impl ScanResult {
    pub fn not_running(&self) -> HashSet<String> {
        let open: HashSet<_> = self.apps.iter().filter(|a| a.running)
            .filter_map(|a| a.bundle.as_ref().map(|b| b.to_ascii_lowercase())).collect();
        let mut closed: HashSet<_> = self.apps.iter().filter_map(|a| a.bundle.as_ref())
            .map(|b| b.to_ascii_lowercase()).filter(|b| !open.contains(b)).collect();
        for id in [crate::launchers::KM_ENGINE, KARABINER_DAEMON, "skhd"] {
            if !self.running_helpers.contains(id) {
                closed.insert(id.to_ascii_lowercase());
            }
        }
        for s in &self.shortcuts {
            if let Some(AppContext::Only(targets)) = &s.app_context {
                closed.extend(targets.iter().map(|b| b.to_ascii_lowercase()).filter(|b| !open.contains(b)));
            }
        }
        // Config readers use stable owner IDs for the debug/development variants too.
        for (owner, variant) in [(crate::remap::AEROSPACE, "bobko.aerospace.debug"),
            (crate::remap::OMNIWM, "com.barut.OmniWM.dev")] {
            if has_app(&self.apps, owner) || has_app(&self.apps, variant) {
                let owner = owner.to_ascii_lowercase();
                if open.contains(&owner) || open.contains(&variant.to_ascii_lowercase()) {
                    closed.remove(&owner);
                } else {
                    closed.insert(owner);
                }
            }
        }
        closed
    }
}

fn quick_settings(apps: &[AppInfo], library: &std::path::Path) -> [(Vec<Shortcut>, SourceNote); 2] {
    let flat = settings_shortcuts_at(apps, &library.join("Preferences"));
    // A custom menu shortcut can be in the flat plist while the app stores hotkeys in its container.
    let already = flat.0.iter().filter(|s| s.scope != Scope::App)
        .filter_map(|s| s.bundle.as_ref().map(|b| b.to_ascii_lowercase())).collect();
    let sandbox = container_settings_at(apps, &already, &library.join("Containers"));
    [flat, sandbox]
}

/// Fast sources: files on disk only. Runs before the first frame.
pub fn quick_scan() -> ScanResult {
    let t0 = std::time::Instant::now();
    let lap = |what: &str| if std::env::var("SA_TIME").is_ok() { eprintln!("{what}: {:?}", t0.elapsed()) };
    let mut apps = installed_apps();
    lap("apps");
    let processes = running_programs();
    let running: HashSet<_> = processes.iter().filter_map(|(_, p)| app_of_program(p))
        .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.into())).collect();
    for app in &mut apps {
        app.running = running.contains(std::path::Path::new(&app.path));
    }
    let running_helpers = processes.iter().filter_map(|(_, p)| helper_id(p).map(str::to_owned)).collect();
    let mut r = ScanResult { running_helpers, ax_trusted: crate::ax::is_trusted(), ..Default::default() };

    lap("running");
    let apps_ref = &apps;
    let ((sys, sys_note), settings, cfg, launcher_sources) = std::thread::scope(|sc| {
        let h_sys = sc.spawn(|| {
            let (mut s, n) = system_shortcuts();
            s.extend(fn_key_usage());
            (s, n)
        });
        let h_set = sc.spawn(|| quick_settings(apps_ref, &home().join("Library")));
        let h_launchers = sc.spawn(|| crate::launchers::read_with_data_dir(&home(), &data_dir(), apps_ref));
        let h_cfg = sc.spawn(|| {
            let h = home();
            let mut cfg = tool_config_shortcuts(apps_ref, &h, &xdg_config(&h));
            cfg.extend(skhd());
            cfg.extend(builtin_app_hotkeys(apps_ref));
            cfg
        });
        (h_sys.join().unwrap_or_default(), h_set.join().unwrap_or_default(), h_cfg.join().unwrap_or_default(), h_launchers.join().unwrap_or_default())
    });
    lap("settings + configs");
    r.shortcuts.extend(sys);
    r.notes.push(sys_note);
    let (services, services_note) = services_shortcuts(&apps);
    r.shortcuts.extend(services);
    r.notes.push(services_note);
    let rect = rectangle_defaults(&apps);
    for (rows, note) in settings {
        r.shortcuts.extend(rows);
        r.notes.push(note);
    }
    let rn = rect.len();
    r.shortcuts.extend(rect);
    if rn > 0 {
        r.notes.push(SourceNote { name: "Rectangle built-in defaults".into(), count: rn, status: "not stored in settings; taken from Rectangle's defaults (guess)".into(), ok: true });
    }
    let nc = cfg.len();
    r.shortcuts.extend(cfg);
    r.notes.push(SourceNote { name: "Tool config files".into(), count: nc, status: "AeroSpace, OmniWM, skhd, Karabiner, Wispr Flow, editor key bindings".into(), ok: true });

    for (rows, note) in launcher_sources {
        r.shortcuts.extend(rows);
        r.notes.push(note);
    }

    let dictation = chatgpt_dictation(&apps);
    if !dictation.is_empty() {
        r.notes.push(SourceNote { name: "ChatGPT dictation settings".into(), count: dictation.len(), status: "read from desktop keybindings.json".into(), ok: true });
        r.shortcuts.extend(dictation);
    }

    if let Some((shortcuts, note)) = spaceman_hotkeys(&apps) {
        r.shortcuts.extend(shortcuts);
        r.notes.push(note);
    }

    let js = json_settings_hotkeys(&apps);
    if !js.is_empty() {
        let owners: HashSet<&str> = js.iter().map(|s| s.app.as_str()).collect();
        let mut names: Vec<&str> = owners.into_iter().collect();
        names.sort();
        r.notes.push(SourceNote { name: "App JSON settings".into(), count: js.len(), status: format!("hotkeys stored as text: {}", names.join(", ")), ok: true });
        r.shortcuts.extend(js);
    }

    let (menus, n) = menu_file_shortcuts(&apps);
    lap("menus");
    r.shortcuts.extend(menus);
    r.notes.push(n);

    // Menus read live in earlier runs.
    let cache = load_cache();
    let mut remembered = 0;
    let mut remembered_apps = 0usize;
    for app in &apps {
        let Some((_when, list)) = cache.menus_for(app) else { continue };
        let Some(b) = &app.bundle else { continue };
        remembered_apps += 1;
        if cache.is_verified(b) {
            r.verified_remembered.insert(b.clone());
        }
        for s in list {
            let mut s = s.clone();
            s.origin = Origin::RememberedMenu;
            r.shortcuts.push(s);
            remembered += 1;
        }
    }
    if remembered > 0 {
        r.notes.push(SourceNote { name: "Remembered live menus".into(), count: remembered, status: format!("{remembered_apps} installed app versions read on an earlier scan"), ok: true });
    }
    r.apps = apps;
    r
}

/// Slow sources: Electron bundles and live menus. Runs in the background.
pub fn deep_scan(base: &ScanResult) -> ScanResult {
    let mut r = ScanResult { apps: base.apps.clone(), ax_trusted: crate::ax::is_trusted(), ..Default::default() };
    let apps = &r.apps;
    let ((el, el_note), (LiveMenus { rows: live, complete: bundles, incomplete, titles }, live_note)) =
        std::thread::scope(|sc| {
            let h_el = sc.spawn(|| electron_shortcuts(apps));
            let live = live_menu_shortcuts(apps);
            let el = h_el.join().unwrap_or_else(|_| {
                crate::hotkey::log("deep_scan: electron_shortcuts worker panicked");
                (Vec::new(), SourceNote { name: "Electron app code".into(), count: 0, status: "Electron scan failed".into(), ok: false })
            });
            (el, live)
        });
    r.shortcuts.extend(el);
    r.notes.push(el_note);

    r.menu_titles = titles;
    r.notes.push(live_note);
    if !bundles.is_empty() || !live.is_empty() {
        let now = now_secs();
        let mut by_bundle: HashMap<&str, Vec<Shortcut>> = HashMap::new();
        for shortcut in &live {
            if let Some(bundle) = shortcut.bundle.as_deref() {
                by_bundle.entry(bundle).or_default().push(shortcut.clone());
            }
        }
        update_menu_cache(|cache| {
            for (bundle, rows) in by_bundle {
                let Some(app) = r.apps.iter().find(|a| a.bundle.as_deref() == Some(bundle)) else { continue };
                if bundles.iter().any(|b| b == bundle) {
                    cache.remember(app, now, rows);
                } else {
                    cache.remember_partial(app, now, rows);
                }
            }
        });
    }
    r.live_bundles = bundles;
    r.incomplete_live_bundles = incomplete;
    r.shortcuts.extend(live);
    r
}

/// Keep recently observed menus available during and after a deep scan.
fn remember_in(quick: &mut ScanResult, bundle: &str, list: &[Shortcut], complete: bool) {
    let mut remember = list.to_vec();
    for item in &mut remember {
        item.origin = Origin::RememberedMenu;
    }
    let observations = MenuObservations::new(remember.iter());
    reconcile_menus(&mut quick.shortcuts, &observations, complete, |s| {
        s.origin == Origin::RememberedMenu && s.bundle.as_deref() == Some(bundle)
    });
    quick.shortcuts.extend(remember);
    if complete {
        quick.verified_remembered.insert(bundle.to_owned());
        quick.incomplete_remembered.remove(bundle);
    } else {
        quick.incomplete_remembered.insert(bundle.to_owned());
    }
}

/// Merge observations from the background watcher into an already visible scan.
fn add_live(deep: &mut ScanResult, bundle: &str, list: Vec<Shortcut>, complete: bool) {
    let observations = MenuObservations::new(list.iter());
    reconcile_menus(&mut deep.shortcuts, &observations, complete, |s| {
        s.origin == Origin::LiveMenu && s.bundle.as_deref() == Some(bundle)
    });
    deep.shortcuts.extend(list);
    if complete {
        deep.incomplete_live_bundles.remove(bundle);
        if !deep.live_bundles.iter().any(|b| b == bundle) {
            deep.live_bundles.push(bundle.to_owned());
        }
    } else {
        deep.live_bundles.retain(|b| b != bundle);
        deep.incomplete_live_bundles.insert(bundle.to_owned());
    }
}

/// Apply a background read to both inventories. A complete live read superseded
/// the remembered rows while it was visible. Keep that replacement when a later
/// partial read makes the remembered rows eligible to appear again.
pub fn learn_menu(
    quick: &mut ScanResult,
    deep: Option<&mut ScanResult>,
    bundle: &str,
    rows: Vec<Shortcut>,
    complete: bool,
) {
    if let Some(deep) = deep.as_ref()
        && deep.live_bundles.iter().any(|id| id == bundle)
    {
        let known: Vec<_> = deep.shortcuts.iter().filter(|s| {
            s.origin == Origin::LiveMenu && s.bundle.as_deref() == Some(bundle)
        }).cloned().collect();
        remember_in(quick, bundle, &known, true);
    }
    remember_in(quick, bundle, &rows, complete);
    if let Some(deep) = deep {
        add_live(deep, bundle, rows, complete);
    }
}

pub fn is_app_menu(s: &Shortcut) -> bool {
    s.scope == Scope::App
        && matches!(s.origin, Origin::LiveMenu | Origin::RememberedMenu | Origin::MenuFile | Origin::ElectronBundle)
}

type MenuKey<'a> = (Option<&'a str>, &'a str, &'a Trigger);
type MenuLocation<'a> = (Option<&'a str>, &'a str, &'a str);

fn menu_key(s: &Shortcut) -> MenuKey<'_> {
    (s.bundle.as_deref(), s.action.trim(), &s.trigger)
}

fn menu_location(s: &Shortcut) -> Option<MenuLocation<'_>> {
    let path = s.detail.split(" · ").next()?;
    let (parent, title) = path.rsplit_once(" › ")?;
    if parent.trim().is_empty() || title != s.action.trim() {
        return None;
    }
    Some((s.bundle.as_deref(), parent, title))
}

pub struct MenuObservations<'a> {
    keys: HashSet<MenuKey<'a>>,
    locations: HashSet<MenuLocation<'a>>,
    leaf_locations: HashSet<MenuLocation<'a>>,
}

impl<'a> MenuObservations<'a> {
    pub fn new(items: impl Iterator<Item = &'a Shortcut>) -> Self {
        Self::from_rows(items.filter(|item| !item.retained_menu))
    }

    fn from_rows(items: impl Iterator<Item = &'a Shortcut>) -> Self {
        let mut result = Self { keys: HashSet::new(), locations: HashSet::new(), leaf_locations: HashSet::new() };
        for item in items {
            result.keys.insert(menu_key(item));
            if let Some((bundle, parent, title)) = menu_location(item) {
                result.locations.insert((bundle, parent, title));
                let leaf = parent.rsplit(" › ").next().unwrap_or(parent);
                result.leaf_locations.insert((bundle, leaf, title));
            }
        }
        result
    }

    fn contains(&self, item: &Shortcut) -> bool {
        self.keys.contains(&menu_key(item))
            || menu_location(item).is_some_and(|location| {
                self.locations.contains(&location)
                    || (item.origin == Origin::MenuFile && self.leaf_locations.contains(&location))
            })
    }
}

/// Keep unobserved items from partial reads. Replace a known item when the same
/// menu path and title were observed, even if the item's keys have changed.
pub fn reconcile_menus(
    known: &mut Vec<Shortcut>,
    observations: &MenuObservations<'_>,
    complete: bool,
    is_target_menu: impl Fn(&Shortcut) -> bool,
) {
    known.retain_mut(|item| {
        if !is_target_menu(item) {
            return true;
        }
        if complete || observations.contains(item) {
            return false;
        }
        item.retained_menu = true;
        true
    });
}

pub fn menu_override(s: &Shortcut) -> bool {
    s.origin == Origin::AppSettings && s.scope == Scope::App && s.detail.starts_with("Custom menu shortcut")
}

/// App Shortcuts accepts both a leaf title and a sequence of menu titles.
fn override_path(action: &str) -> String {
    action.replace('\u{1b}', "->").split("->").map(str::trim)
        .filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" › ")
}

pub fn override_matches(binding: &Shortcut, menu: &Shortcut) -> bool {
    if binding.action == menu.action { return true; }
    let path = override_path(&binding.action);
    if !path.contains(" › ") { return path == menu.action.trim(); }
    let menu_path = menu.detail.split(" · ").next().unwrap_or_default();
    path == menu_path || (menu.origin == Origin::MenuFile && menu_path.contains(" › ")
        && path.ends_with(&format!(" › {menu_path}")))
}

pub fn observed_override(row: &Shortcut, titles: &crate::ax::MenuTitles) -> bool {
    !menu_override(row) || row.bundle.as_deref() == Some("*") || titles.contains(&override_path(&row.action))
}

/// Complete live reads replace older menu evidence. A partial read may only
/// replace a binding it has seen at the same menu location or with the same keys.
pub fn merge(quick: &ScanResult, deep: Option<&ScanResult>) -> ScanResult {
    let mut r = quick.clone();
    if let Some(d) = deep {
        r.shortcuts.extend(d.shortcuts.iter().cloned());
        r.notes.extend(d.notes.iter().cloned());
        r.live_bundles = d.live_bundles.clone();
        r.menu_titles.extend(d.menu_titles.clone());
        r.incomplete_live_bundles = d.incomplete_live_bundles.clone();
        for b in &d.live_bundles {
            r.incomplete_remembered.remove(b);
        }
        r.ax_trusted = d.ax_trusted;
    }
    let live: HashSet<_> = r.live_bundles.iter().map(String::as_str).collect();
    let live_rows = || deep.into_iter().flat_map(|d| &d.shortcuts).filter(|s| s.origin == Origin::LiveMenu);
    let observed = MenuObservations::new(live_rows());
    let live_keys: HashSet<_> = live_rows().map(menu_key).collect();
    let recent = MenuObservations::from_rows(
        quick.shortcuts.iter().filter(|s| s.origin == Origin::RememberedMenu).chain(live_rows()),
    );
    let mut overrides: HashMap<String, Vec<&Shortcut>> = HashMap::new();
    for s in quick.shortcuts.iter().filter(|s| menu_override(s)) {
        if let Some(bundle) = &s.bundle {
            overrides.entry(bundle.to_ascii_lowercase()).or_default().push(s);
        }
    }
    r.shortcuts.retain_mut(|s| {
        if let Some(bundle) = s.bundle.as_deref() {
            let id = bundle.to_ascii_lowercase();
            if menu_override(s) && r.menu_titles.get(&id).is_some_and(|titles| !observed_override(s, titles)) {
                return false;
            }
            if matches!(s.origin, Origin::MenuFile | Origin::ElectronBundle)
                && overrides.get(&id).is_some_and(|bindings| bindings.iter().any(|b| b.trigger != s.trigger && override_matches(b, s))) {
                return false;
            }
        }
        if !is_app_menu(s) || s.origin == Origin::LiveMenu {
            return true;
        }
        let bundle = s.bundle.as_deref().unwrap_or("");
        if live.contains(bundle) || observed.contains(s) || live_keys.contains(&menu_key(s)) {
            return false;
        }
        if r.incomplete_live_bundles.contains(bundle) {
            s.retained_menu = true;
        }
        s.origin == Origin::RememberedMenu
            || (!r.verified_remembered.contains(bundle) && !recent.contains(s))
    });
    // One name per app: every source uses the name of the installed app with the same id.
    // A remembered or live menu can carry the name the app gives itself, which two apps can share.
    let names: HashMap<&str, &str> = r.apps.iter().filter_map(|a| Some((a.bundle.as_deref()?, a.name.as_str()))).collect();
    for s in &mut r.shortcuts {
        if let Some(name) = s.bundle.as_deref().and_then(|b| names.get(b)) {
            if s.app != *name {
                s.app = name.to_string();
            }
        }
    }
    r
}

#[cfg(test)]
mod learn_tests {
    use super::*;

    #[test]
    fn running_omniwm_dev_keeps_the_stable_owner_active() {
        let mut scan = ScanResult {
            apps: vec![AppInfo {
                bundle: Some("com.barut.OmniWM.dev".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(scan.not_running().contains("com.barut.omniwm"));

        scan.apps[0].running = true;
        assert!(!scan.not_running().contains("com.barut.omniwm"));
    }

    #[test]
    fn quick_settings_reads_container_when_flat_plist_has_no_shortcuts() {
        let root = tempfile::tempdir().unwrap();
        let id = "example.sandbox";
        let app = AppInfo { bundle: Some(id.into()), ..Default::default() };
        let container = root.path().join(format!("Containers/{id}/Data/Library/Preferences"));
        let prefs = root.path().join("Preferences");
        std::fs::create_dir_all(&container).unwrap();
        std::fs::create_dir(&prefs).unwrap();
        let file = format!("{id}.plist");
        let mut values = plist::Dictionary::new();
        values.insert("hotkeyKeyCode".into(), 5.into());
        values.insert("hotkeyModifiers".into(), 768.into());
        let values = plist::Value::Dictionary(values);
        values.to_file_xml(container.join(&file)).unwrap();
        for bytes in [b"<plist><dict/></plist>".as_slice(), b"not a plist"] {
            std::fs::write(prefs.join(&file), bytes).unwrap();
            let [(flat, _), (sandbox, _)] = quick_settings(std::slice::from_ref(&app), root.path());
            assert!(flat.is_empty());
            assert_eq!(sandbox.len(), 1);
            assert_eq!(sandbox[0].owner(), id);
        }
        let mut menus = plist::Dictionary::new();
        menus.insert("Print".into(), "@p".into());
        let mut flat_override = plist::Dictionary::new();
        flat_override.insert("NSUserKeyEquivalents".into(), plist::Value::Dictionary(menus));
        plist::Value::Dictionary(flat_override).to_file_xml(prefs.join(&file)).unwrap();
        let [(flat, _), (sandbox, _)] = quick_settings(std::slice::from_ref(&app), root.path());
        assert_eq!(flat[0].action, "Print");
        assert_eq!(sandbox.len(), 1, "the flat menu override masked the container hotkey");

        values.to_file_xml(prefs.join(&file)).unwrap();
        let [(flat, _), (sandbox, _)] = quick_settings(&[app], root.path());
        assert_eq!(flat.len(), 1);
        assert!(sandbox.is_empty());
    }

    fn item(action: &str, origin: Origin) -> Shortcut {
        Shortcut::new("Word", action, Trigger::combo(CMD, "K"), Scope::App, origin).bundle(Some("com.microsoft.Word"))
    }

    fn actions(r: &ScanResult) -> Vec<(String, Origin)> {
        r.shortcuts.iter().map(|s| (s.action.clone(), s.origin)).collect()
    }

    #[test]
    fn per_app_overrides_replace_only_the_target_menu_and_require_a_live_title() {
        let binding = |title: &str| item(title, Origin::AppSettings)
            .detail("Custom menu shortcut (System Settings › Keyboard › App Shortcuts)");
        let menu = |path: &str| Shortcut::new("Word", "Save", Trigger::combo(CMD, "S"), Scope::App, Origin::MenuFile)
            .bundle(Some("com.microsoft.Word")).detail(format!("{path} › Save · MainMenu.nib"));
        let quick = ScanResult { shortcuts: vec![binding("File->Save"), binding("Gone"), menu("File"), menu("Tools")],
            ..Default::default() };
        let quick_rows = merge(&quick, None).shortcuts;
        assert_eq!(quick_rows.len(), 3);
        assert!(quick_rows.iter().any(|s| s.detail.starts_with("Tools › Save")));
        assert!(!quick_rows.iter().any(|s| s.detail.starts_with("File › Save")));
        let mut deep = ScanResult::default();
        deep.incomplete_live_bundles.insert("com.microsoft.Word".into());
        assert!(merge(&quick, Some(&deep)).shortcuts.iter().any(|s| s.action == "Gone"));
        deep.incomplete_live_bundles.clear();
        deep.live_bundles.push("com.microsoft.Word".into());
        // AX saw this title without a key equivalent. It still validates the override.
        deep.menu_titles.insert("com.microsoft.word".into(), HashSet::from(["Save".into(), "File › Save".into()]));
        let rows = merge(&quick, Some(&deep)).shortcuts;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].action, "File->Save");
        let mut live = menu("File");
        live.trigger = rows[0].trigger.clone();
        live.origin = Origin::LiveMenu;
        assert!(crate::conflicts::find(&[rows[0].clone(), live]).is_empty());
        assert!(override_matches(&binding("Save"), &menu("File")));
        assert!(override_matches(&binding("\u{1b}File\u{1b}Save"), &menu("File")));
    }

    #[test]
    fn a_learned_menu_replaces_the_menu_file_before_the_deep_scan_ends() {
        let mut quick = ScanResult { shortcuts: vec![item("From file", Origin::MenuFile), item("Old memory", Origin::RememberedMenu)], ..Default::default() };
        remember_in(&mut quick, "com.microsoft.Word", &[item("Insert Link", Origin::LiveMenu)], true);
        let merged = merge(&quick, None);
        assert_eq!(actions(&merged), [("Insert Link".to_string(), Origin::RememberedMenu)]);
        assert!(quick.verified_remembered.contains("com.microsoft.Word"));
    }

    #[test]
    fn partial_menu_keeps_known_rows_without_duplicating_observed_items() {
        let quick = ScanResult {
            shortcuts: vec![
                item("Find", Origin::RememberedMenu),
                item("Save", Origin::RememberedMenu),
                item("Print", Origin::MenuFile),
            ],
            ..Default::default()
        };
        let deep = ScanResult {
            shortcuts: vec![item("Find", Origin::LiveMenu)],
            ..Default::default()
        };
        let result = merge(&quick, Some(&deep));
        assert_eq!(actions(&result), [
            ("Save".into(), Origin::RememberedMenu),
            ("Print".into(), Origin::MenuFile),
            ("Find".into(), Origin::LiveMenu),
        ]);
        assert_eq!(actions(&merge(&quick, Some(&ScanResult::default()))), actions(&quick));
    }

    #[test]
    fn a_partial_read_does_not_invent_a_same_app_conflict_when_an_item_is_retitled() {
        let quick = ScanResult { shortcuts: vec![item("Show Sidebar", Origin::RememberedMenu)], ..Default::default() };
        let mut deep = ScanResult::default();
        add_live(&mut deep, "com.microsoft.Word", vec![item("Hide Sidebar", Origin::LiveMenu)], false);
        let merged = merge(&quick, Some(&deep));
        assert_eq!(merged.shortcuts.len(), 2);
        assert!(crate::conflicts::find(&merged.shortcuts).is_empty());
    }

    #[test]
    fn a_partial_read_keeps_one_copy_of_each_previously_observed_entry() {
        let bundle = "com.microsoft.Word";
        let find = item("Find", Origin::LiveMenu).detail("Edit › Find");
        let print = item("Print", Origin::LiveMenu).detail("File › Print");
        let mut quick = ScanResult::default();
        let mut deep = ScanResult::default();
        remember_in(&mut quick, bundle, &[find.clone(), print.clone()], true);
        add_live(&mut deep, bundle, vec![find.clone(), print], true);
        remember_in(&mut quick, bundle, &[find.clone()], false);
        add_live(&mut deep, bundle, vec![find], false);
        let merged = merge(&quick, Some(&deep));
        assert_eq!(actions(&merged), [("Print".into(), Origin::LiveMenu), ("Find".into(), Origin::LiveMenu)]);
        assert!(merged.shortcuts[0].retained_menu);
        assert!(crate::remap::writer_for(&merged.shortcuts[0], &crate::remap::MenuAccess::new(&[])).is_err());
    }

    #[test]
    fn a_retained_rebinding_supersedes_the_archive_key_in_a_submenu() {
        let mut cached = item("Find Next", Origin::RememberedMenu).detail("Edit › Find › Find Next");
        cached.trigger = Trigger::combo(CMD, "J");
        cached.retained_menu = true;
        let archive = item("Find Next", Origin::MenuFile).detail("Find › Find Next · MainMenu.nib");
        let quick = ScanResult { shortcuts: vec![archive, cached], ..Default::default() };
        let merged = merge(&quick, None);
        assert_eq!(actions(&merged), [("Find Next".into(), Origin::RememberedMenu)]);
        assert_eq!(merged.shortcuts[0].trigger, Trigger::combo(CMD, "J"));
    }

    #[test]
    fn a_retained_live_row_supersedes_the_archive_key_without_a_remembered_copy() {
        let bundle = "com.microsoft.Word";
        let live = item("Print", Origin::LiveMenu).detail("File › Print");
        let find = item("Find", Origin::LiveMenu).detail("Edit › Find");
        let mut deep = ScanResult::default();
        add_live(&mut deep, bundle, vec![find.clone(), live], true);
        add_live(&mut deep, bundle, vec![find], false);

        for key in ["J", "K"] {
            let mut archive = item("Print", Origin::MenuFile).detail("File › Print · MainMenu.nib");
            archive.trigger = Trigger::combo(CMD, key);
            let quick = ScanResult { shortcuts: vec![archive], ..Default::default() };
            let merged = merge(&quick, Some(&deep));
            assert_eq!(actions(&merged), [("Print".into(), Origin::LiveMenu), ("Find".into(), Origin::LiveMenu)]);
            assert!(merged.shortcuts[0].retained_menu);
            assert_eq!(merged.shortcuts[0].trigger, Trigger::combo(CMD, "K"));
        }
    }

    #[test]
    fn a_later_partial_read_does_not_restore_a_binding_superseded_by_the_deep_scan() {
        let bundle = "com.microsoft.Word";
        let print = item("Print", Origin::LiveMenu).detail("File › Print");
        let find = item("Find", Origin::LiveMenu).detail("Edit › Find");
        let mut cached = item("Print", Origin::RememberedMenu).detail("File › Print");
        cached.trigger = Trigger::combo(CMD, "J");
        let mut quick = ScanResult { shortcuts: vec![cached], ..Default::default() };
        let mut deep = ScanResult::default();
        add_live(&mut deep, bundle, vec![print, find.clone()], true);
        assert_eq!(merge(&quick, Some(&deep)).shortcuts[0].trigger, Trigger::combo(CMD, "K"));

        learn_menu(&mut quick, Some(&mut deep), bundle, vec![find.clone()], false);
        learn_menu(&mut quick, Some(&mut deep), bundle, vec![find], false);
        let merged = merge(&quick, Some(&deep));
        assert_eq!(actions(&merged), [("Print".into(), Origin::LiveMenu), ("Find".into(), Origin::LiveMenu)]);
        assert_eq!(merged.shortcuts[0].trigger, Trigger::combo(CMD, "K"));
        assert!(merged.shortcuts[0].retained_menu);
    }

    #[test]
    fn partial_observations_still_support_remapping_and_confirmed_duplicates() {
        let bundle = "org.example.fixture.editor";
        let old = item("Find", Origin::RememberedMenu).bundle(Some(bundle)).detail("Edit › Find");
        let untouched = item("Print", Origin::RememberedMenu).bundle(Some(bundle)).detail("File › Print");
        let quick = ScanResult { shortcuts: vec![old, untouched], ..Default::default() };
        let item_at_j = |action, path| Shortcut::new("Word", action, Trigger::combo(CMD, "J"), Scope::App, Origin::LiveMenu)
            .bundle(Some(bundle)).detail(path);
        let mut partial = ScanResult::default();
        add_live(&mut partial, bundle, vec![item_at_j("Find", "Edit › Find"), item_at_j("Jump", "Edit › Jump")], false);
        let merged = merge(&quick, Some(&partial));
        assert_eq!(actions(&merged), [
            ("Print".into(), Origin::RememberedMenu), ("Find".into(), Origin::LiveMenu), ("Jump".into(), Origin::LiveMenu),
        ]);
        assert!(merged.shortcuts[0].retained_menu);
        let fresh = &merged.shortcuts[1..];
        assert!(fresh.iter().all(|s| !s.retained_menu && !s.estimated && crate::remap::writer_for(s, &crate::remap::MenuAccess::new(&[])).is_ok()));
        let conflicts = crate::conflicts::find(&merged.shortcuts);
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].kind, crate::conflicts::Kind::InsideApp);
        assert_eq!(conflicts[0].trigger, Trigger::combo(CMD, "J"));
    }

    #[test]
    fn a_learned_menu_replaces_an_older_live_read() {
        let mut quick = ScanResult { shortcuts: vec![item("From file", Origin::MenuFile)], ..Default::default() };
        let mut deep = ScanResult { shortcuts: vec![item("Early read", Origin::LiveMenu)], live_bundles: vec!["com.microsoft.Word".into()], ..Default::default() };
        let new = [item("Insert Link", Origin::LiveMenu), item("Find", Origin::LiveMenu)];
        remember_in(&mut quick, "com.microsoft.Word", &new, true);
        add_live(&mut deep, "com.microsoft.Word", new.to_vec(), true);
        let merged = merge(&quick, Some(&deep));
        assert_eq!(actions(&merged), [("Insert Link".to_string(), Origin::LiveMenu), ("Find".to_string(), Origin::LiveMenu)]);
        assert_eq!(deep.live_bundles.len(), 1);
    }
}
