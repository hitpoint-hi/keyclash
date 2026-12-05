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
    /// Bundle ids with a partial or unavailable live read.
    pub incomplete_live_bundles: HashSet<String>,
    /// Bundle ids with remembered menus, and when (seconds since 1970).
    pub remembered: Vec<(String, u64)>,
    /// Legacy remembered rows may come from partial scans. Only verified menus replace static rows.
    pub verified_remembered: HashSet<String>,
    pub ax_trusted: bool,
}

/// Fast sources: files on disk only. Runs before the first frame.
pub fn quick_scan() -> ScanResult {
    let t0 = std::time::Instant::now();
    let lap = |what: &str| if std::env::var("SA_TIME").is_ok() { eprintln!("{what}: {:?}", t0.elapsed()) };
    let mut apps = installed_apps();
    lap("apps");
    let running: HashSet<String> = running_apps()
        .into_iter()
        .map(|(_, p)| std::fs::canonicalize(&p).map(|c| c.to_string_lossy().to_string()).unwrap_or(p))
        .collect();
    for a in apps.iter_mut() {
        a.running = running.contains(&a.path);
    }
    let mut r = ScanResult { ax_trusted: crate::ax::is_trusted(), ..Default::default() };

    lap("running");
    let apps_ref = &apps;
    let ((sys, sys_note), (set, set_note), cfg, launcher_sources) = std::thread::scope(|sc| {
        let h_sys = sc.spawn(|| {
            let (mut s, n) = system_shortcuts();
            s.extend(fn_key_usage());
            (s, n)
        });
        let h_set = sc.spawn(|| settings_shortcuts(apps_ref));
        let h_launchers = sc.spawn(|| crate::launchers::read(&home()));
        let h_cfg = sc.spawn(|| {
            let mut cfg = Vec::new();
            cfg.extend(aerospace());
            cfg.extend(omniwm());
            cfg.extend(skhd(&[]));
            cfg.extend(karabiner());
            cfg.extend(wispr_flow());
            cfg.extend(editor_keybindings(apps_ref));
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
    let rect = rectangle_defaults(&apps, &set);
    r.shortcuts.extend(set);
    r.notes.push(set_note);
    let rn = rect.len();
    r.shortcuts.extend(rect);
    if rn > 0 {
        r.notes.push(SourceNote { name: "Rectangle built-in defaults".into(), count: rn, status: "not stored in settings; taken from Rectangle's defaults (guess)".into(), ok: true });
    }
    let mut cfg = cfg;
    for s in cfg.iter_mut() {
        // Use the installed app's own name and id when we can match it.
        if let Some(a) = apps.iter().find(|a| a.name.eq_ignore_ascii_case(&s.app) || a.name.starts_with(&s.app)) {
            s.bundle = a.bundle.clone();
            s.app = a.name.clone();
        }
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

    let (menus, n) = menu_file_shortcuts(&mut apps);
    lap("menus");
    r.shortcuts.extend(menus);
    r.notes.push(n);

    // Menus read live in earlier runs.
    let cache = load_cache();
    let mut remembered = 0;
    for app in &apps {
        let Some((when, list)) = cache.menus_for(app) else { continue };
        let Some(b) = &app.bundle else { continue };
        r.remembered.push((b.clone(), when));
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
        r.notes.push(SourceNote { name: "Remembered live menus".into(), count: remembered, status: format!("{} installed app versions read on an earlier scan", r.remembered.len()), ok: true });
    }
    r.apps = apps;
    r
}

/// Slow sources: Electron bundles, sandboxed settings and live menus. Runs in the background.
pub fn deep_scan(base: &ScanResult) -> ScanResult {
    let mut r = ScanResult { apps: base.apps.clone(), ax_trusted: crate::ax::is_trusted(), ..Default::default() };
    let (el, n) = electron_shortcuts(&r.apps);
    r.shortcuts.extend(el);
    r.notes.push(n);

    let already: HashSet<String> = std::fs::read_dir(home().join("Library/Preferences"))
        .map(|rd| rd.flatten().filter_map(|e| e.path().file_stem().map(|s| s.to_string_lossy().to_string())).collect())
        .unwrap_or_default();
    let (cs, n) = container_settings_shortcuts(&r.apps, &already);
    r.shortcuts.extend(cs);
    r.notes.push(n);

    let (live, bundles, incomplete, n) = live_menu_shortcuts(&r.apps);
    r.notes.push(n);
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
pub fn remember_in(quick: &mut ScanResult, bundle: &str, list: &[Shortcut], now: u64, complete: bool) {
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
        quick.remembered.retain(|(b, _)| b != bundle);
        quick.verified_remembered.insert(bundle.to_owned());
    }
    if !quick.remembered.iter().any(|(b, _)| b == bundle) {
        quick.remembered.push((bundle.to_owned(), now));
    }
}

/// Merge observations from the background watcher into an already visible scan.
pub fn add_live(deep: &mut ScanResult, bundle: &str, list: Vec<Shortcut>, complete: bool) {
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
    now: u64,
    complete: bool,
) {
    if let Some(deep) = deep.as_ref()
        && deep.live_bundles.iter().any(|id| id == bundle)
    {
        let known: Vec<_> = deep.shortcuts.iter().filter(|s| {
            s.origin == Origin::LiveMenu && s.bundle.as_deref() == Some(bundle)
        }).cloned().collect();
        remember_in(quick, bundle, &known, now, true);
    }
    remember_in(quick, bundle, &rows, now, complete);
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

/// Complete live reads replace older menu evidence. A partial read may only
/// replace a binding it has seen at the same menu location or with the same keys.
pub fn merge(quick: &ScanResult, deep: Option<&ScanResult>) -> ScanResult {
    let mut r = quick.clone();
    if let Some(d) = deep {
        r.shortcuts.extend(d.shortcuts.iter().cloned());
        r.notes.extend(d.notes.iter().cloned());
        r.live_bundles = d.live_bundles.clone();
        r.incomplete_live_bundles = d.incomplete_live_bundles.clone();
        r.ax_trusted = d.ax_trusted;
    }
    let live: HashSet<_> = r.live_bundles.iter().map(String::as_str).collect();
    let live_rows = || deep.into_iter().flat_map(|d| &d.shortcuts).filter(|s| s.origin == Origin::LiveMenu);
    let observed = MenuObservations::new(live_rows());
    let live_keys: HashSet<_> = live_rows().map(menu_key).collect();
    let recent = MenuObservations::from_rows(
        quick.shortcuts.iter().filter(|s| s.origin == Origin::RememberedMenu).chain(live_rows()),
    );
    r.shortcuts.retain_mut(|s| {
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

    fn item(action: &str, origin: Origin) -> Shortcut {
        Shortcut::new("Word", action, Trigger::combo(CMD, "K"), Scope::App, origin).bundle(Some("com.microsoft.Word"))
    }

    fn actions(r: &ScanResult) -> Vec<(String, Origin)> {
        r.shortcuts.iter().map(|s| (s.action.clone(), s.origin)).collect()
    }

    #[test]
    fn a_learned_menu_replaces_the_menu_file_before_the_deep_scan_ends() {
        let mut quick = ScanResult { shortcuts: vec![item("From file", Origin::MenuFile), item("Old memory", Origin::RememberedMenu)], ..Default::default() };
        remember_in(&mut quick, "com.microsoft.Word", &[item("Insert Link", Origin::LiveMenu)], 7, true);
        let merged = merge(&quick, None);
        assert_eq!(actions(&merged), [("Insert Link".to_string(), Origin::RememberedMenu)]);
        assert_eq!(quick.remembered, [("com.microsoft.Word".to_string(), 7)]);
    }

    #[test]
    fn partial_menu_keeps_known_rows_without_duplicating_observed_items() {
        let quick = ScanResult {
            shortcuts: vec![
                item("Find", Origin::RememberedMenu),
                item("Save", Origin::RememberedMenu),
                item("Print", Origin::MenuFile),
            ],
            remembered: vec![("com.microsoft.Word".into(), 7)],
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
        remember_in(&mut quick, bundle, &[find.clone(), print.clone()], 7, true);
        add_live(&mut deep, bundle, vec![find.clone(), print], true);
        remember_in(&mut quick, bundle, &[find.clone()], 8, false);
        add_live(&mut deep, bundle, vec![find], false);
        let merged = merge(&quick, Some(&deep));
        assert_eq!(actions(&merged), [("Print".into(), Origin::LiveMenu), ("Find".into(), Origin::LiveMenu)]);
        assert!(merged.shortcuts[0].retained_menu);
        assert!(crate::remap::writer_for(&merged.shortcuts[0]).is_err());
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

        learn_menu(&mut quick, Some(&mut deep), bundle, vec![find.clone()], 8, false);
        learn_menu(&mut quick, Some(&mut deep), bundle, vec![find], 9, false);
        let merged = merge(&quick, Some(&deep));
        assert_eq!(actions(&merged), [("Print".into(), Origin::LiveMenu), ("Find".into(), Origin::LiveMenu)]);
        assert_eq!(merged.shortcuts[0].trigger, Trigger::combo(CMD, "K"));
        assert!(merged.shortcuts[0].retained_menu);
    }

    #[test]
    fn partial_observations_still_support_remapping_and_confirmed_duplicates() {
        let bundle = "com.microsoft.Word";
        let old = item("Find", Origin::RememberedMenu).detail("Edit › Find");
        let untouched = item("Print", Origin::RememberedMenu).detail("File › Print");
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
        assert!(fresh.iter().all(|s| !s.retained_menu && !s.estimated && crate::remap::writer_for(s).is_ok()));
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
        remember_in(&mut quick, "com.microsoft.Word", &new, 7, true);
        add_live(&mut deep, "com.microsoft.Word", new.to_vec(), true);
        let merged = merge(&quick, Some(&deep));
        assert_eq!(actions(&merged), [("Insert Link".to_string(), Origin::LiveMenu), ("Find".to_string(), Origin::LiveMenu)]);
        assert_eq!(deep.live_bundles.len(), 1);
    }
}
