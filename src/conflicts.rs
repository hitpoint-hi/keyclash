//! Group shortcuts by what you press and decide which groups are real clashes.

use crate::keys::trigger_text;
use crate::model::*;
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// Two or more system-wide shortcuts on the same keys: only one can win.
    Clash,
    /// A system-wide shortcut takes the keys before an app's own menu item sees them.
    Blocks,
    /// Tools that all use one modifier key by itself (tap, double-tap or hold).
    SameModifier,
    /// One app has two menu items on the same keys.
    InsideApp,
    /// Different apps use the same keys in their own menus. Normal: each works in its own app.
    Shared,
}

impl Kind {
    pub fn title(self) -> &'static str {
        match self {
            Kind::Clash => crate::i18n::pick("Clash", "冲突"),
            Kind::Blocks => crate::i18n::pick("Blocks an app", "拦截应用"),
            Kind::SameModifier => crate::i18n::pick("Same key by itself", "同修饰键单按"),
            Kind::InsideApp => crate::i18n::pick("Twice in one app", "应用内重复"),
            Kind::Shared => crate::i18n::pick("Shared by apps", "多应用共用"),
        }
    }
    pub fn explain(self) -> &'static str {
        match self {
            Kind::Clash => crate::i18n::pick(
                "Two system-wide shortcuts use these keys. Only one of them will run.",
                "有两个全局快捷键使用同一组按键，实际只会触发其中一个。",
            ),
            Kind::Blocks => crate::i18n::pick(
                "An active system-wide shortcut can take these keys before another app receives them.",
                "某个生效中的全局快捷键会先截获这组按键，导致前台应用收不到它。",
            ),
            Kind::SameModifier => crate::i18n::pick(
                "Several tools listen to this modifier key by itself. Taps and holds can trigger each other.",
                "多个工具都在监听单独按下或长按这个修饰键，彼此可能会误触发。",
            ),
            Kind::InsideApp => crate::i18n::pick(
                "Two shortcuts use these keys in the same app. The active window or app settings can decide which one runs.",
                "同一个应用中有两个快捷键使用这组按键，具体执行哪一个取决于当前窗口或应用设置。",
            ),
            Kind::Shared => crate::i18n::pick(
                "Each app uses these keys only while it is in front. This is normal.",
                "各应用仅在处于前台时使用这组按键，属于正常现象。",
            ),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Conflict {
    pub kind: Kind,
    pub trigger: Trigger,
    pub label: String,
    /// Indexes into the shortcut list.
    pub members: Vec<usize>,
    pub owners: usize,
    pub active_now: bool,
}

impl Conflict {
    fn covers(&self, other: &Self) -> bool {
        self.kind == other.kind && self.trigger == other.trigger
            && other.members.iter().all(|i| self.members.contains(i))
    }
}

fn owner_set(list: &[Shortcut], idx: &[usize]) -> HashSet<String> {
    idx.iter().map(|&i| list[i].owner()).collect()
}

/// Shortcuts that count: turned on, and not only inside a special mode.
fn active(s: &Shortcut) -> bool {
    s.enabled && s.scope != Scope::Mode
}

fn bundle_is_closed(closed: &HashSet<String>, bundle: &str) -> bool {
    closed.contains(bundle) || closed.iter().any(|id| id.eq_ignore_ascii_case(bundle))
}

/// A system-wide app shortcut can be idle while its app is closed. macOS handles Services.
pub fn idle_tool(s: &Shortcut, not_running: &HashSet<String>) -> bool {
    if s.origin == Origin::SystemSettings { return false; }
    let owner = s.runtime_owner.as_deref().or(s.bundle.as_deref());
    ((s.scope == Scope::Global || s.app_context.is_some())
        && owner.is_some_and(|b| bundle_is_closed(not_running, b)))
        || matches!(&s.app_context, Some(AppContext::Only(targets)) if targets.iter().all(|b| bundle_is_closed(not_running, b)))
}

pub fn find(list: &[Shortcut]) -> Vec<Conflict> {
    find_filtered(list, false, None)
}

/// Classify live rows independently. Removing a closed global can reveal a different kind
/// of conflict on the same keys. Keep that conflict visible alongside potential conflicts.
pub fn for_view(list: &[Shortcut], custom_only: bool, closed: &HashSet<String>, include_inactive: bool) -> Vec<Conflict> {
    let mut live = find_filtered(list, custom_only, Some(closed));
    for c in &mut live { c.active_now = true; }
    if !include_inactive { return live; }

    let mut all = find_filtered(list, custom_only, None);
    let mut by_trigger = BTreeMap::new();
    for (i, c) in all.iter().enumerate() {
        by_trigger.entry((c.trigger.clone(), c.kind)).or_insert_with(Vec::new).push(i);
    }
    for c in live {
        let mut covered = false;
        for &i in by_trigger.get(&(c.trigger.clone(), c.kind)).into_iter().flatten() {
            if all[i].covers(&c) {
                all[i].active_now = true;
                covered = true;
            }
        }
        if !covered { all.push(c); }
    }
    sort_groups(&mut all);
    all
}

fn sort_groups(groups: &mut [Conflict]) {
    groups.sort_by(|a, b| a.kind.cmp(&b.kind).then(b.owners.cmp(&a.owners)).then(a.label.cmp(&b.label)));
}

/// Each group can respond to the same combination of physical left/right keys.
/// Only split a group on modifier families for which a source distinguishes sides.
fn physical_groups(list: &[Shortcut], indices: &[usize], mods: u8) -> BTreeSet<Vec<usize>> {
    let mut groups = BTreeSet::from([indices.to_vec()]);
    for bit in [CMD, OPT, CTRL, SHIFT] {
        if mods & bit == 0 || !indices.iter().any(|&i| {
            let c = list[i].modifiers;
            (c.left | c.right | (c.optional_left ^ c.optional_right)) & bit != 0
        }) { continue; }
        groups = groups.into_iter().flat_map(|group| {
            (1..=3).map(move |side| group.iter().copied().filter(|&i|
                list[i].modifiers.accepts_side(list[i].trigger.mods(), bit, side)).collect::<Vec<_>>())
        }).filter(|group| group.len() >= 2).collect();
    }
    groups.iter().filter(|group| !groups.iter().any(|other| {
        other.len() > group.len() && group.iter().all(|i| other.contains(i))
    })).cloned().collect()
}

fn find_filtered(list: &[Shortcut], custom_only: bool, closed: Option<&HashSet<String>>) -> Vec<Conflict> {
    let included = |s: &Shortcut| active(s) && (!custom_only || s.is_custom())
        && !closed.is_some_and(|nr| idle_tool(s, nr));
    let mut by_trigger: BTreeMap<Trigger, Vec<usize>> = BTreeMap::new();
    for (i, s) in list.iter().enumerate() {
        if included(s) {
            for chord in s.modifiers.chords(&s.trigger) {
                by_trigger.entry(chord).or_default().push(i);
            }
        }
    }
    let mut out = Vec::new();
    for (t, idx) in &by_trigger {
        if idx.len() < 2 {
            continue;
        }
        for members in physical_groups(list, idx, t.mods()) {
            classify_chord(list, t, &members, closed, &mut out);
        }
    }

    // Modifier keys used by themselves (tap, double-tap, hold) across tools.
    let mut by_mod: BTreeMap<u8, Vec<usize>> = BTreeMap::new();
    for (i, s) in list.iter().enumerate() {
        if !included(s) {
            continue;
        }
        if let Some(m) = s.trigger.bare_modifier() {
            for bit in [CMD, SHIFT, OPT, CTRL, FN] {
                if m & bit != 0 {
                    by_mod.entry(bit).or_default().push(i);
                }
            }
        }
    }
    for (bit, idx) in by_mod {
        for idx in physical_groups(list, &idx, bit) {
            let owners = owner_set(list, &idx);
            let triggers: HashSet<&Trigger> = idx.iter().map(|&i| &list[i].trigger).collect();
            // Exact same trigger is already listed above.
            let global_owners = || idx.iter().map(|&i| &list[i]).filter(|s| s.scope == Scope::Global)
                .map(Shortcut::owner).collect::<HashSet<_>>().len();
            if owners.len() >= 2 && triggers.len() >= 2 && (closed.is_none() || global_owners() >= 2) {
                out.push(Conflict {
                    kind: Kind::SameModifier,
                    trigger: Trigger::ModTap { mods: bit, taps: 1 },
                    label: format!("{} key by itself", crate::keys::mod_words(bit)),
                    members: idx,
                    owners: owners.len(),
                    active_now: false,
                });
            }
        }
    }
    // Several optional-modifier states can witness the exact same conflict.
    let mut seen = BTreeSet::new();
    out.retain(|c| seen.insert((c.kind, c.members.clone(), c.trigger.bare_modifier().filter(|_| c.kind == Kind::SameModifier))));
    sort_groups(&mut out);
    out
}

fn classify_chord(list: &[Shortcut], t: &Trigger, idx: &[usize], closed: Option<&HashSet<String>>, out: &mut Vec<Conflict>) {
    let start = out.len();
    let every: Vec<_> = idx.iter().copied().filter(|&i| list[i].bundle.as_deref() == Some("*")).collect();
    if idx.iter().any(|&i| list[i].app_context.is_some()) {
        contextual_conflicts(list, t, idx, closed, out);
    } else {
        out.extend(classify(list, t, idx, false, closed));
    }
    let mut menus_by_owner = BTreeMap::new();
    for &i in idx {
        let row = &list[i];
        if row.scope == Scope::App && row.app_context.is_none() && row.bundle.as_deref() != Some("*") {
            menus_by_owner.entry(row.owner()).or_insert_with(Vec::new).push(i);
        }
    }
    for (owner, mut members) in menus_by_owner {
        if closed.is_some_and(|nr| bundle_is_closed(nr, &owner)) { continue; }
        let overrides: Vec<_> = every.iter().copied().filter(|&i| members.iter().any(|&j|
            !list[j].retained_menu && !crate::scan::override_matches(&list[i], &list[j]))).collect();
        members.extend(overrides);
        members.sort_unstable();
        if let Some(duplicate) = classify(list, t, &members, true, closed)
            && !out[start..].iter().any(|c| c.covers(&duplicate))
        {
            out.push(duplicate);
        }
    }
}

fn classify(list: &[Shortcut], t: &Trigger, idx: &[usize], same_app: bool, closed: Option<&HashSet<String>>) -> Option<Conflict> {
    if idx.len() < 2 {
        return None;
    }
    let global: Vec<usize> = idx.iter().copied().filter(|&i| list[i].scope == Scope::Global).collect();
    let app: Vec<usize> = idx.iter().copied().filter(|&i| list[i].scope == Scope::App).collect();
    let g_owners = owner_set(list, &global);
    let all_owners = owner_set(list, idx);
    let mut members = idx.to_vec();
    let kind = if g_owners.len() >= 2 {
        Kind::Clash
    } else if g_owners.len() == 1 && !app.is_empty() && all_owners.len() >= 2 {
        let blocks = |g: usize, i: usize| !list[g].passthrough && list[g].owner() != list[i].owner()
            && !(list[g].bundle.as_deref() == Some(crate::sources::MACOS)
                && list[i].app_context.is_none() && mirrored_by_menus(&list[g].action, &list[i].action));
        let blocked: Vec<_> = app.iter().copied().filter(|&i| global.iter().any(|&g| blocks(g, i))).collect();
        if blocked.is_empty() {
            Kind::Shared
        } else {
            members.retain(|i| blocked.contains(i) || (list[*i].scope == Scope::Global && blocked.iter().any(|&a| blocks(*i, a))));
            Kind::Blocks
        }
    } else if all_owners.len() >= 2 && !same_app {
        Kind::Shared
    } else {
        Kind::InsideApp
    };
    if kind == Kind::Shared && idx.iter().any(|&i| list[i].bundle.as_deref() == Some("*")) {
        let ordinary: Vec<_> = idx.iter().copied().filter(|&i| list[i].bundle.as_deref() != Some("*")).collect();
        return classify(list, t, &ordinary, same_app, closed);
    }
    if kind == Kind::InsideApp {
        if all_owners.len() == 1 && closed.is_some_and(|nr| all_owners.iter().any(|id| bundle_is_closed(nr, id))) {
            return None;
        }
        // An incomplete read can retain an older title for the same item.
        members.retain(|&i| !list[i].retained_menu);
        let distinct_actions = members.iter().enumerate().any(|(at, &i)| members[at + 1..].iter().any(|&j| {
            let (a, b) = (&list[i], &list[j]);
            let a_every = a.bundle.as_deref() == Some("*");
            let b_every = b.bundle.as_deref() == Some("*");
            if a.owner() != b.owner() && !a_every && !b_every { return true; }
            !a.action.eq_ignore_ascii_case(&b.action)
                && !((a_every || crate::scan::menu_override(a)) && crate::scan::override_matches(a, b))
                && !((b_every || crate::scan::menu_override(b)) && crate::scan::override_matches(b, a))
        }));
        if !distinct_actions { return None; }
    }
    let owners = owner_set(list, &members).len();
    Some(Conflict { kind, trigger: t.clone(), label: trigger_text(t), members, owners, active_now: false })
}

/// Compare scoped hotkeys only with shortcuts that can run in the same foreground app.
fn contextual_conflicts(list: &[Shortcut], trigger: &Trigger, indices: &[usize], closed: Option<&HashSet<String>>, out: &mut Vec<Conflict>) {
    let mut groups = Vec::new();
    let ordinary: Vec<_> = indices.iter().copied().filter(|&i| list[i].app_context.is_none()).collect();
    groups.extend(classify(list, trigger, &ordinary, false, closed));

    // Even a global shortcut with exclusions can run in any app outside that finite list.
    let globals: Vec<_> = indices.iter().copied().filter(|&i| list[i].scope == Scope::Global).collect();
    groups.extend(classify(list, trigger, &globals, false, closed));

    let mut bundles = BTreeSet::new();
    for &i in indices {
        match &list[i].app_context {
            Some(AppContext::Only(targets)) => bundles.extend(targets.iter().map(|b| b.to_ascii_lowercase())),
            None if list[i].scope == Scope::App => {
                bundles.extend(list[i].bundle.as_deref().filter(|b| *b != "*").map(str::to_ascii_lowercase));
            }
            _ => {}
        }
    }
    // An all-apps menu override also applies outside the apps named in this group.
    bundles.insert(String::new());
    for bundle in bundles {
        let target_closed = closed.is_some_and(|nr| bundle_is_closed(nr, &bundle));
        let matches: Vec<_> = indices.iter().copied().filter(|&i| {
            let row = &list[i];
            row.applies_in(&bundle) && !(target_closed && matches!(row.app_context, Some(AppContext::Only(_))))
        }).collect();
        if matches.iter().any(|&i| list[i].scope == Scope::App)
            && matches.iter().any(|&i| list[i].app_context.is_some())
        {
            groups.extend(classify(list, trigger, &matches, true, closed));
        }
    }

    // The same global bindings can affect several foreground apps. Keep one
    // conflict for those bindings and include every app where they overlap.
    let mut global_groups = BTreeMap::new();
    let mut candidates = Vec::new();
    for group in groups {
        if matches!(group.kind, Kind::Clash | Kind::Blocks) {
            let global_members: Vec<_> = group.members.iter().copied()
                .filter(|&i| list[i].scope == Scope::Global).collect();
            global_groups.entry((group.kind, global_members)).or_insert_with(Vec::new).extend(group.members);
        } else {
            candidates.push(group);
        }
    }
    for ((kind, _), mut members) in global_groups {
        members.sort_unstable();
        members.dedup();
        let owners = owner_set(list, &members).len();
        candidates.push(Conflict { kind, trigger: trigger.clone(), label: trigger_text(trigger), members, owners, active_now: false });
    }

    let mut seen = HashSet::new();
    for group in &candidates {
        if seen.insert((group.kind, group.members.clone()))
            && !candidates.iter().any(|larger| larger.kind == group.kind
                && larger.members.len() > group.members.len()
                && group.members.iter().all(|i| larger.members.contains(i)))
        {
            out.push(group.clone());
        }
    }
}

/// macOS shortcuts that every app also shows as its own menu item (Minimize, next window, Help).
/// macOS and the app do the same thing with them, so they do not block anything.
pub fn mirrored_by_menus(system: &str, menu: &str) -> bool {
    let menu = menu.to_ascii_lowercase();
    let system = system.to_ascii_lowercase();
    let alias = match system.as_str() {
        "move focus to next window" => return matches!(menu.as_str(), "cycle through windows" | "next window" | "move focus to next window"),
        "show help menu" => return menu == "help" || menu == "show help menu" || menu.ends_with(" help"),
        "zoom (window management)" => return menu == "zoom",
        "minimize" | "fill" | "center" | "return to previous size" | "quarters" => return menu == system,
        "tile left half" => "left",
        "tile right half" => "right",
        "tile top half" => "top",
        "tile bottom half" => "bottom",
        "tile top left quarter" => "top left",
        "tile top right quarter" => "top right",
        "tile bottom left quarter" => "bottom left",
        "tile bottom right quarter" => "bottom right",
        "arrange left and right" => "left & right",
        "arrange right and left" => "right & left",
        "arrange top and bottom" => "top & bottom",
        "arrange bottom and top" => "bottom & top",
        "arrange in quarters" => "quarters",
        "full screen tile left" => "left of screen",
        "full screen tile right" => "right of screen",
        _ => return false,
    };
    menu == system || menu == alias
}

/// Shortcuts every Mac app shares; hidden from the "Shared by apps" list unless asked.
pub fn is_standard(t: &Trigger) -> bool {
    let Trigger::Combo { mods, key } = t else { return false };
    let k = key.as_str();
    match *mods {
        CMD => matches!(k, "Q" | "W" | "H" | "M" | "C" | "V" | "X" | "A" | "Z" | "N" | "O" | "S" | "P" | "F" | "G" | "E" | "J" | "," | "?" | "/" | "T" | "R" | "+" | "=" | "-" | "0" | "`" | "I" | "B" | "U" | "L" | "D" | "K" | "Y" | "[" | "]" | ";" | ":" | "." | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9"),
        m if m == CMD | SHIFT => matches!(k, "Z" | "S" | "G" | "T" | "N" | "W" | "?" | "/" | "[" | "]" | "{" | "}" | "V" | "A" | "P" | "O" | "D" | "F" | "L" | "K" | "R" | "E" | "C" | "+" | "=" | "-" | ":" | ";"),
        m if m == CMD | OPT => matches!(k, "H" | "M" | "W" | "V" | "I" | "C" | "S" | "T" | "F" | "Escape" | "D" | "Z" | "N" | "P" | "L"),
        m if m == CMD | CTRL => matches!(k, "F" | "Space" | "D" | "Q"),
        m if m == CMD | OPT | SHIFT => matches!(k, "V" | "W" | "S"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sc(app: &str, action: &str, t: Trigger, scope: Scope) -> Shortcut {
        Shortcut::new(app, action, t, scope, Origin::ConfigFile).bundle(Some(app))
    }

    fn kind_of(list: &[Shortcut], t: &Trigger) -> Option<Kind> {
        find(list).into_iter().find(|c| &c.trigger == t).map(|c| c.kind)
    }

    #[test]
    fn every_app_menu_is_a_duplicate_only_for_different_titles_in_that_app() {
        let chord = Trigger::combo(CTRL | SHIFT, "G");
        let row = |owner: &str, title: &str| sc(owner, title, chord.clone(), Scope::App).bundle(Some(owner));
        let rows = [row("*", "Select Next Tab"), row("Screenshot", "Capture"), row("Finder", "Select Next Tab")];
        let groups = for_view(&rows, false, &HashSet::from(["Screenshot".into()]), true);
        let twice: Vec<_> = groups.iter().filter(|c| c.kind == Kind::InsideApp).collect();
        assert_eq!(twice.len(), 1);
        assert_eq!(twice[0].members, [0, 1]);
        assert!(!twice[0].active_now);
        assert!(for_view(&rows, false, &HashSet::new(), false).iter().any(|c| c.kind == Kind::InsideApp && c.active_now));
        let peek = crate::panel::app_items(&rows, "Screenshot");
        assert_eq!(peek.iter().map(|s| s.owner()).collect::<Vec<_>>(), ["*", "Screenshot"]);
    }

    #[test]
    fn retained_menus_do_not_make_an_every_app_override_a_duplicate() {
        let chord = Trigger::combo(CTRL | SHIFT, "G");
        let every = sc("*", "Capture", chord.clone(), Scope::App);
        let current = sc("Screenshot", "Capture", chord.clone(), Scope::App);
        let mut retained = sc("Screenshot", "Select Area", chord, Scope::App);
        retained.retained_menu = true;

        assert!(find(&[every, current, retained]).is_empty());
    }

    #[test]
    fn contextual_groups_match_every_app_menu_paths_and_omit_them_from_shared() {
        let chord = Trigger::combo(CTRL | SHIFT, "G");
        let every = sc("*", "File->Capture", chord.clone(), Scope::App);
        let menu = |app| sc(app, "Capture", chord.clone(), Scope::App).detail("File › Capture");
        let scoped = menu("Screenshot").in_apps(AppContext::Only(vec!["Screenshot".into()]));
        let groups = find(&[every, menu("Screenshot"), menu("Preview"), scoped]);
        assert_eq!(groups.iter().map(|g| (g.kind, g.members.as_slice())).collect::<Vec<_>>(), [
            (Kind::Shared, &[1, 2][..]),
        ]);
    }

    #[test]
    fn an_either_side_binding_does_not_join_disjoint_sides_in_one_group() {
        let chord = Trigger::combo(CMD, "J");
        let rows = [("Left", CMD, 0), ("Either", 0, 0), ("Right", 0, CMD)].map(|(name, left, right)|
            sc(name, name, chord.clone(), Scope::Global).with_modifiers(ModifierConstraints { left, right, ..Default::default() }));
        let members: BTreeSet<_> = find(&rows).into_iter().map(|g| g.members).collect();
        assert_eq!(members, BTreeSet::from([vec![0, 1], vec![1, 2]]));
    }

    #[test]
    fn clashes_omit_strict_subsets_of_physical_groups() {
        let chord = Trigger::combo(CMD, "J");
        let row = |name| sc(name, name, chord.clone(), Scope::Global);
        let left = row("Left").with_modifiers(ModifierConstraints { left: CMD, ..Default::default() });
        let groups = find(&[left, row("Either1"), row("Either2")]);
        assert_eq!(groups.iter().map(|g| (g.kind, g.members.as_slice())).collect::<Vec<_>>(), [
            (Kind::Clash, &[0, 1, 2][..]),
        ]);
    }

    #[test]
    fn same_modifier_conflicts_omit_strict_subsets_of_physical_groups() {
        let left = sc("Left", "Hold", Trigger::ModHold { mods: CMD }, Scope::Global)
            .with_modifiers(ModifierConstraints { left: CMD, ..Default::default() });
        let either1 = sc("Either1", "Tap", Trigger::ModTap { mods: CMD, taps: 1 }, Scope::Global);
        let either2 = sc("Either2", "Double tap", Trigger::ModTap { mods: CMD, taps: 2 }, Scope::Global);
        let groups = find(&[left, either1, either2]);
        assert_eq!(groups.iter().map(|g| (g.kind, g.members.as_slice())).collect::<Vec<_>>(), [
            (Kind::SameModifier, &[0, 1, 2][..]),
        ]);
    }

    #[test]
    fn kinds() {
        let t = Trigger::combo(CTRL | OPT, "F");
        let two_tools = [sc("Rectangle", "Center Third", t.clone(), Scope::Global), sc("OmniWM", "Expand", t.clone(), Scope::Global)];
        assert_eq!(kind_of(&two_tools, &t), Some(Kind::Clash));
        let tool_and_menu = [sc("OmniWM", "Toggle", t.clone(), Scope::Global), sc("Photos", "Grid", t.clone(), Scope::App)];
        assert_eq!(kind_of(&tool_and_menu, &t), Some(Kind::Blocks));
        let menus = [sc("Mail", "A", t.clone(), Scope::App), sc("Notes", "B", t.clone(), Scope::App)];
        assert_eq!(kind_of(&menus, &t), Some(Kind::Shared));
        // A shortcut that only works inside a tool's own mode or window does not count.
        let mode = [sc("Maccy", "Pin", t.clone(), Scope::Mode), sc("Notes", "B", t.clone(), Scope::App)];
        assert_eq!(kind_of(&mode, &t), None);
    }

    #[test]
    fn an_excluded_app_does_not_split_or_join_a_block() {
        let trigger = Trigger::combo(OPT, "Space");
        let list = [
            sc("Keyboard Maestro", "Open palette", trigger.clone(), Scope::Global)
                .in_apps(AppContext::Except(vec!["com.apple.Safari".into()])),
            sc("com.apple.TextEdit", "Open", trigger.clone(), Scope::App),
            sc("com.apple.Safari", "Open", trigger.clone(), Scope::App),
            sc("com.apple.dt.Xcode", "Open", trigger, Scope::App),
        ];
        let conflicts = find(&list);
        let blocks: Vec<_> = conflicts.iter().filter(|c| c.kind == Kind::Blocks).collect();
        assert_eq!(blocks.iter().map(|c| c.members.as_slice()).collect::<Vec<_>>(), [&[0, 1, 3][..]]);
        assert_eq!(blocks[0].owners, 3);
    }

    #[test]
    fn contextual_clashes_with_the_same_global_members_coalesce() {
        let trigger = Trigger::combo(OPT, "Space");
        let list = [
            sc("Keyboard Maestro", "Open palette", trigger.clone(), Scope::Global)
                .in_apps(AppContext::Except(vec!["com.apple.Safari".into()])),
            sc("Raycast", "Open Raycast", trigger.clone(), Scope::Global),
            sc("com.apple.TextEdit", "Open", trigger.clone(), Scope::App),
            sc("com.apple.Safari", "Open", trigger.clone(), Scope::App),
            sc("com.apple.dt.Xcode", "Open", trigger, Scope::App),
        ];
        let conflicts = find(&list);
        let clashes: Vec<_> = conflicts.iter().filter(|c| c.kind == Kind::Clash).collect();
        assert_eq!(clashes.iter().map(|c| c.members.as_slice()).collect::<Vec<_>>(), [&[0, 1, 2, 4][..]]);
        assert_eq!(clashes[0].owners, 4);
    }

    #[test]
    fn contextual_conflicts_omit_strict_subsets() {
        let trigger = Trigger::combo(OPT, "Space");
        let global = sc("Keyboard Maestro", "Open palette", trigger.clone(), Scope::Global);
        let except = sc("Keyboard Maestro", "Search", trigger.clone(), Scope::Global)
            .in_apps(AppContext::Except(vec!["com.apple.Safari".into()]));

        let raycast = sc("Raycast", "Open Raycast", trigger.clone(), Scope::Global);
        let clashes = find(&[global.clone(), raycast, except.clone()]);
        assert_eq!(clashes.iter().map(|c| (c.kind, c.members.as_slice())).collect::<Vec<_>>(), [
            (Kind::Clash, &[0, 1, 2][..]),
        ]);

        let editor = sc("com.apple.TextEdit", "Open", trigger, Scope::App);
        let blocks = find(&[global, except, editor]);
        let blocked_members: Vec<_> = blocks.iter().filter(|c| c.kind == Kind::Blocks)
            .map(|c| c.members.as_slice()).collect();
        assert_eq!(blocked_members, [&[0, 1, 2][..]]);
    }

    #[test]
    fn partially_overlapping_exclusions_keep_distinct_blocks() {
        let trigger = Trigger::combo(OPT, "Space");
        let list = [
            sc("Keyboard Maestro", "Open palette", trigger.clone(), Scope::Global)
                .in_apps(AppContext::Except(vec!["com.apple.Safari".into(), "com.apple.Preview".into()])),
            sc("Keyboard Maestro", "Search", trigger.clone(), Scope::Global)
                .in_apps(AppContext::Except(vec!["com.apple.TextEdit".into(), "com.apple.Preview".into()])),
            sc("com.apple.Safari", "Open", trigger.clone(), Scope::App),
            sc("com.apple.TextEdit", "Open", trigger.clone(), Scope::App),
            sc("com.apple.Preview", "Open", trigger.clone(), Scope::App),
            sc("com.apple.dt.Xcode", "Open", trigger, Scope::App),
        ];
        let conflicts = find(&list);
        let mut blocks: Vec<_> = conflicts.iter().filter(|c| c.kind == Kind::Blocks)
            .map(|c| c.members.as_slice()).collect();
        blocks.sort_unstable();
        assert_eq!(blocks, [&[0, 1, 5][..], &[0, 3][..], &[1, 2][..]]);
    }

    #[test]
    fn macos_minimize_does_not_block_app_menus() {
        let t = Trigger::combo(CMD, "M");
        let list = [sc(crate::sources::MACOS, "Minimize", t.clone(), Scope::Global), sc("Mail", "Minimize", t.clone(), Scope::App)];
        assert_eq!(kind_of(&list, &t), Some(Kind::Shared));
        // The Window menu of every app repeats the macOS tiling keys under the same name.
        let t = Trigger::combo(CTRL | FN, "C");
        let list = [sc(crate::sources::MACOS, "Center", t.clone(), Scope::Global), sc("Finder", "Center", t.clone(), Scope::App)];
        assert_eq!(kind_of(&list, &t), Some(Kind::Shared));
        // A macOS shortcut that apps do not mirror still blocks.
        let t = Trigger::combo(CMD | SHIFT, "4");
        let list = [sc(crate::sources::MACOS, "Screenshot", t.clone(), Scope::Global), sc("Photos", "Rate", t.clone(), Scope::App)];
        assert_eq!(kind_of(&list, &t), Some(Kind::Blocks));
    }

    #[test]
    fn macos_help_matches_the_app_help_item() {
        let key = Trigger::combo(CMD | SHIFT, "/");
        let mut list = [
            sc(crate::sources::MACOS, "Show Help menu", key.clone(), Scope::Global),
            sc("Safari", "Safari Help", key.clone(), Scope::App),
        ];
        assert_eq!(kind_of(&list, &key), Some(Kind::Shared));
        list[1].action = "Custom Action".into();
        assert_eq!(kind_of(&list, &key), Some(Kind::Blocks));
    }

    #[test]
    fn macos_window_tiling_matches_the_corresponding_menu_item() {
        for (system, menu) in [
            ("Tile Left Half", "Left"),
            ("Tile Right Half", "Right"),
            ("Tile Top Half", "Top"),
            ("Tile Bottom Half", "Bottom"),
            ("Tile Top Left Quarter", "Top Left"),
            ("Tile Top Right Quarter", "Top Right"),
            ("Tile Bottom Left Quarter", "Bottom Left"),
            ("Tile Bottom Right Quarter", "Bottom Right"),
            ("Arrange Left and Right", "Left & Right"),
            ("Arrange Right and Left", "Right & Left"),
            ("Arrange Top and Bottom", "Top & Bottom"),
            ("Arrange Bottom and Top", "Bottom & Top"),
            ("Arrange in Quarters", "Quarters"),
            ("Full Screen Tile Left", "Left of Screen"),
            ("Full Screen Tile Right", "Right of Screen"),
            ("Fill", "Fill"),
            ("Center", "Center"),
            ("Return to Previous Size", "Return to Previous Size"),
        ] {
            assert!(mirrored_by_menus(system, menu), "{system} should mirror {menu}");
        }
        let key = Trigger::combo(CTRL | FN, "Left");
        let list = [
            sc(crate::sources::MACOS, "Tile Left Half", key.clone(), Scope::Global),
            sc("Safari", "Right", key.clone(), Scope::App),
        ];
        assert_eq!(kind_of(&list, &key), Some(Kind::Blocks));
    }

    #[test]
    fn same_app_duplicates_survive_sharing_and_follow_the_owners_running_state() {
        let key = Trigger::combo(CMD, "A");
        let list = [
            sc("Pond", "Select All", key.clone(), Scope::App),
            sc("Mail", "Select All", key.clone(), Scope::App),
            sc("Pond", "Select All Saves", key, Scope::App),
        ];
        let closed = HashSet::from(["Pond".into()]);
        let all = for_view(&list, false, &closed, true);
        let inside = all.iter().find(|c| c.kind == Kind::InsideApp).unwrap();
        assert_eq!(inside.members, [0, 2]);
        assert!(!inside.active_now);
        let live = for_view(&list, false, &closed, false);
        assert_eq!(live.len(), 1);
        assert_eq!((live[0].kind, live[0].owners, live[0].active_now), (Kind::Shared, 2, true));
        assert!(for_view(&list, false, &HashSet::new(), false).iter().any(|c| c.kind == Kind::InsideApp));
    }

    #[test]
    fn screenshot_reassigned_to_minimize_blocks_only_for_a_different_action() {
        let key = Trigger::combo(CMD, "M");
        let mut list = [
            sc(crate::sources::MACOS, "Save picture of screen as a file", key.clone(), Scope::Global),
            sc("Mail", "Minimize", key.clone(), Scope::App),
            sc("Other", "Open map", key, Scope::App),
        ];
        assert_eq!(find(&list)[0].kind, Kind::Blocks);
        assert_eq!(find(&list)[0].members, [0, 1, 2]);
        list[0].action = "Minimize".into();
        assert_eq!(find(&list)[0].members, [0, 2]);
    }

    #[test]
    fn contextual_conflicts_require_a_running_foreground_target() {
        let key = Trigger::combo(OPT, "K");
        let mut scan = crate::scan::ScanResult {
            shortcuts: vec![sc("Tool", "Run", key.clone(), Scope::Global),
                sc("Launcher", "Run macro", key, Scope::App).in_apps(AppContext::Only(vec!["com.example.Missing".into(), "com.example.Closed".into()]))],
            apps: vec![AppInfo { bundle: Some("com.example.closed".into()), ..Default::default() }],
            ..Default::default()
        };
        let all = for_view(&scan.shortcuts, false, &scan.not_running(), true);
        assert!(all.iter().any(|c| c.kind == Kind::Blocks && !c.active_now));
        assert!(for_view(&scan.shortcuts, false, &scan.not_running(), false).is_empty());
        scan.apps[0].running = true;
        assert!(for_view(&scan.shortcuts, false, &scan.not_running(), false).iter().any(|c| c.kind == Kind::Blocks));
    }

    #[test]
    fn double_tap_and_hold_of_one_modifier() {
        let list = [
            sc("Zethos", "Quick entry", Trigger::ModTap { mods: OPT, taps: 2 }, Scope::Global),
            sc("Other", "Talk", Trigger::ModHold { mods: OPT }, Scope::Global),
        ];
        assert!(find(&list).iter().any(|c| c.kind == Kind::SameModifier));
    }

    #[test]
    fn inactive_tools_do_not_make_a_current_clash_or_block() {
        let trigger = Trigger::combo(OPT, "K");
        let list = [
            sc("Tool A", "Action A", trigger.clone(), Scope::Global),
            sc("Tool B", "Action B", trigger.clone(), Scope::Global),
            sc("Editor", "Action", trigger, Scope::App),
        ];
        let closed = HashSet::from(["Tool A".into(), "Editor".into()]);
        let all = for_view(&list, false, &closed, true);
        assert!(all.iter().any(|c| c.kind == Kind::Clash && !c.active_now));
        let live = for_view(&list, false, &closed, false);
        assert_eq!(live.len(), 1);
        assert_eq!((live[0].kind, live[0].members.as_slice(), live[0].active_now), (Kind::Blocks, &[1, 2][..], true));
        assert!(for_view(&list, false, &HashSet::new(), false).iter().any(|c| c.kind == Kind::Clash));
    }

    #[test]
    fn a_running_global_blocks_a_closed_apps_menu() {
        let key = Trigger::combo(OPT, "K");
        let global = sc("Tool", "Run", key.clone(), Scope::Global);
        let menu = sc("com.apple.Mail", "Flag", key, Scope::App);
        let closed = HashSet::from(["com.apple.Mail".into()]);
        assert!(!idle_tool(&menu, &closed));
        for tool in [global.clone(), global.in_apps(AppContext::Except(vec!["com.apple.Safari".into()]))] {
            let live = for_view(&[tool, menu.clone()], false, &closed, false);
            assert_eq!(live.len(), 1);
            assert_eq!((live[0].kind, live[0].members.as_slice(), live[0].active_now), (Kind::Blocks, &[0, 1][..], true));
        }
    }

    #[test]
    fn closed_bundle_ids_match_case_insensitively() {
        let key = Trigger::combo(OPT, "P");
        let closed = HashSet::from(["COM.EXAMPLE.Tool".into(), "com.example.HOPPER".into()]);
        let global = sc("com.example.tool", "Run", key.clone(), Scope::Global);
        assert!(idle_tool(&global, &closed));
        let list = [
            sc("com.example.Hopper", "First action", key.clone(), Scope::App),
            sc("com.example.Hopper", "Second action", key, Scope::App),
        ];
        let all = for_view(&list, false, &closed, true);
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].kind, all[0].active_now), (Kind::InsideApp, false));
    }
}
