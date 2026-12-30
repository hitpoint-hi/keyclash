//! Text and Markdown shortcut reports.

use crate::i18n::messages as tr;
use crate::conflicts::{self, Conflict, Kind};
use crate::fix::{fix_for, free_keys_near, used_triggers};
use crate::keys::trigger_text;
use crate::model::*;
use crate::scan::ScanResult;
use std::borrow::Cow;
use std::fmt::Write;

/// Rows shown per group before the rest is counted.
const MAX_ROWS: usize = 12;

fn inactive_note(conflict: &Conflict) -> String {
    if conflict.active_now { String::new() } else { format!(" ({})",tr::inactive()) }
}

fn cell(s: &str) -> String {
    s.replace('|', "\\|").replace('\n', " ")
}

fn works(s: &Shortcut) -> Cow<'static, str> {
    match (s.scope, &s.app_context) {
        (Scope::Global, Some(AppContext::Except(bundles))) => tr::except_in(bundles.join(tr::list_separator())).into(),
        (Scope::App, Some(AppContext::Only(bundles))) => tr::only_in(bundles.join(tr::list_separator())).into(),
        (Scope::Global, _) => tr::system_wide().into(),
        (Scope::App, _) => tr::in_app().into(),
        (Scope::Mode, _) => tr::in_a_mode().into(),
    }
}

pub fn shortcut_rows(list: &[Shortcut], custom_only: bool) -> Cow<'_, [Shortcut]> {
    if custom_only {
        Cow::Owned(list.iter().filter(|s| s.is_custom()).cloned().collect())
    } else {
        Cow::Borrowed(list)
    }
}

pub fn text(scan: &ScanResult, dump: bool, custom_only: bool) -> String {
    let list = shortcut_rows(&scan.shortcuts, custom_only);
    let mut out = String::new();
    for n in &scan.notes {
        writeln!(out, "[source] {}: {} ({})", n.name, n.count, n.status).unwrap();
    }
    if dump {
        for s in list.iter() {
            writeln!(out, "{}\t{}\t{}\t{:?}\t{:?}\t{}", trigger_text(&s.trigger), s.app, s.action, s.scope, s.origin, s.detail).unwrap();
        }
        return out;
    }
    let conflicts = conflicts::for_view(&list, false, &scan.not_running(), true);
    for c in conflicts.iter().filter(|c| c.kind != Kind::Shared) {
        writeln!(out, "\n{} — {}{}", c.label, c.kind.title(), inactive_note(c)).unwrap();
        for &i in &c.members {
            let s = &list[i];
            writeln!(out, "    {:<22} {:<40} {:?} {:?}", s.app, s.action, s.scope, s.origin).unwrap();
        }
    }
    let scope = if custom_only { "custom " } else { "" };
    writeln!(out, "\n{} {scope}shortcuts, {} groups", list.len(), conflicts.len()).unwrap();
    out
}

pub fn markdown(scan: &ScanResult, custom_only: bool) -> String {
    let conflicts = conflicts::for_view(&scan.shortcuts, custom_only, &scan.not_running(), true);
    markdown_groups(&scan.shortcuts, custom_only, &conflicts.iter().collect::<Vec<_>>())
}

pub fn markdown_groups(list: &[Shortcut], custom_only: bool, conflicts: &[&Conflict]) -> String {
    let (name, id) = crate::layout::report_identity();
    markdown_with_layout(list, custom_only, conflicts, &name, id.as_deref())
}

fn markdown_with_layout(list: &[Shortcut], custom_only: bool, conflicts: &[&Conflict], name: &str, id: Option<&str>) -> String {
    let used = used_triggers(list);
    let rows = || list.iter().filter(|s| !custom_only || s.is_custom());
    let apps: std::collections::HashSet<String> = rows().map(|s| s.owner()).collect();
    let mut out = String::new();
    out.push_str(&format!("# {}\n\n{}", tr::report_title(), tr::report_layout(name)));
    if let Some(id) = id {
        out.push_str(&format!(" ({id})"));
    }
    let count = rows().filter(|s| s.enabled).count();
    let summary = if custom_only { tr::custom_inventory(count, apps.len()) } else { tr::inventory_summary(count, apps.len()) };
    out.push_str(&format!("\n\n{summary}.\n\n"));
    out.push_str(&format!("| {} | {} | {} |\n|---|---|---|\n", tr::kind(), tr::count(), tr::meaning()));
    for k in [Kind::Clash, Kind::Blocks, Kind::SameModifier, Kind::InsideApp, Kind::Shared] {
        let n = conflicts.iter().filter(|c| c.kind == k).count();
        out.push_str(&format!("| {} | {n} | {} |\n", k.title(), k.explain()));
    }
    for k in [Kind::Clash, Kind::Blocks, Kind::SameModifier, Kind::InsideApp] {
        let group: Vec<&Conflict> = conflicts.iter().copied().filter(|c| c.kind == k).collect();
        if group.is_empty() {
            continue;
        }
        out.push_str(&format!("\n## {} ({})\n\n{}\n", k.title(), group.len(), k.explain()));
        for c in group {
            let label = if k == Kind::SameModifier { tr::solo_modifier(crate::keys::mod_words(c.trigger.mods())) } else { c.label.clone() };
            out.push_str(&format!("\n### {}{}\n\n", label, inactive_note(c)));
            out.push_str(&format!("| {} | {} | {} | {} | {} |\n|---|---|---|---|---|\n", tr::app(), tr::action(), tr::works(), tr::found_in(), tr::how_to_change()));
            let mut members: Vec<&Shortcut> = c.members.iter().map(|&i| &list[i]).collect();
            members.sort_by_key(|s| (s.scope != Scope::Global, s.app.to_lowercase()));
            for s in members.iter().take(MAX_ROWS) {
                let keys = if k == Kind::SameModifier { format!("{}: ", trigger_text(&s.trigger)) } else { String::new() };
                let found = if s.estimated { format!("{} ({})", s.source_label(), tr::guess()) } else { s.source_label().to_string() };
                out.push_str(&format!(
                    "| {} | {keys}{} | {} | {} | {} |\n",
                    cell(&s.app),
                    cell(&s.display_action()),
                    cell(&works(s)),
                    found,
                    cell(&fix_for(s).how)
                ));
            }
            if members.len() > MAX_ROWS {
                out.push_str(&format!("\n{}\n",tr::more_apps(members.len() - MAX_ROWS)));
            }
            let free = free_keys_near(&c.trigger, &used, 5);
            if !free.is_empty() && matches!(k, Kind::Clash | Kind::Blocks) {
                let keys: Vec<String> = free.iter().map(trigger_text).collect();
                out.push_str(&format!("\n{} {}\n",tr::free_modifiers_heading(), keys.join(tr::list_separator())));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_includes_the_layout_name_and_input_source_id() {
        let md = markdown_with_layout(&[], true, &[], "German", Some("com.apple.keylayout.German"));
        assert!(md.starts_with("# Keyclash: keyboard shortcut clashes\n\nKeyboard layout: German (com.apple.keylayout.German)\n\n"));
    }

    #[test]
    fn header_uses_the_layout_name_when_the_id_is_unavailable() {
        let md = markdown_with_layout(&[], false, &[], "German", None);
        assert!(md.starts_with("# Keyclash: keyboard shortcut clashes\n\nKeyboard layout: German\n\n"));
    }

    #[test]
    fn lists_a_clash_with_how_to_change_it() {
        let t = Trigger::combo(CTRL | OPT, "F");
        let list = vec![
            Shortcut::new("Rectangle", "Center Third", t.clone(), Scope::Global, Origin::BuiltInDefault).bundle(Some("com.knollsoft.Rectangle")),
            Shortcut::new("OmniWM", "Expand", t.clone(), Scope::Global, Origin::ConfigFile).bundle(Some("com.barut.OmniWM")).detail("/Users/me/.config/omniwm/settings.toml · expand = \"Control+Option+F\""),
        ];
        let md = markdown(&ScanResult { shortcuts: list, ..Default::default() }, false);
        assert!(md.contains("## Clash (1)"));
        assert!(md.contains("### ⌃⌥F"));
        assert!(md.contains("| OmniWM | Expand | System-wide | Config file | Change the keys in /Users/me/.config/omniwm/settings.toml."));
        assert!(md.contains("Free with the same modifier keys: ⌃⌥"));
    }

    #[test]
    fn reports_label_the_inactive_clash_alongside_the_active_block() {
        let key = Trigger::combo(OPT, "K");
        let scan = ScanResult {
            shortcuts: vec![
                Shortcut::new("Tool", "Run", key.clone(), Scope::Global, Origin::ConfigFile),
                Shortcut::new("Closed", "Run", key.clone(), Scope::Global, Origin::ConfigFile).bundle(Some("closed")),
                Shortcut::new("Editor", "Open", key, Scope::App, Origin::MenuFile),
            ],
            apps: vec![AppInfo { bundle: Some("closed".into()), ..Default::default() }],
            ..Default::default()
        };
        let plain = text(&scan, false, false);
        assert!(plain.contains("⌥K — Clash (not active now)\n"));
        assert!(plain.contains("⌥K — Blocks an app\n"));
        let md = markdown(&scan, false);
        assert!(md.contains("### ⌥K (not active now)\n"));
        assert!(md.contains("### ⌥K\n"));
    }

    #[test]
    fn markdown_uses_the_live_custom_conflict_members_from_the_view() {
        let key = Trigger::combo(OPT, "K");
        let list = [
            Shortcut::new("Tool", "Open tool", key.clone(), Scope::Global, Origin::ConfigFile),
            Shortcut::new("Closed", "Closed tool", key.clone(), Scope::Global, Origin::ConfigFile).bundle(Some("closed")),
            Shortcut::new("Editor", "Configured menu", key.clone(), Scope::App, Origin::AppSettings),
            Shortcut::new("Default", "Default menu", key, Scope::App, Origin::MenuFile),
        ];
        let closed = std::collections::HashSet::from(["closed".into()]);
        let groups = conflicts::for_view(&list, true, &closed, false);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].members, [0, 2]);
        let md = markdown_groups(&list, true, &[&groups[0]]);
        assert!(md.contains("## Blocks an app (1)") && md.contains("Configured menu"));
        assert!(!md.contains("Closed tool") && !md.contains("Default menu"));
    }

    #[test]
    fn custom_only_filters_plain_text_dump_and_markdown() {
        let keys = Trigger::combo(CTRL | OPT, "F");
        let scan = ScanResult {
            shortcuts: vec![
                Shortcut::new("Rectangle", "Default action", keys.clone(), Scope::Global, Origin::BuiltInDefault),
                Shortcut::new("OmniWM", "Configured action", keys.clone(), Scope::Global, Origin::ConfigFile),
                Shortcut::new("Karabiner", "Remapped action", keys, Scope::Global, Origin::KeyRemap),
            ],
            ..Default::default()
        };
        for default in [text(&scan, false, false), text(&scan, true, false), markdown(&scan, false)] {
            assert!(default.contains("Default action"));
            assert!(default.contains("Configured action"));
        }
        let custom_text = text(&scan, false, true);
        let custom_dump = text(&scan, true, true);
        let custom_markdown = markdown(&scan, true);
        for custom in [&custom_text, &custom_dump, &custom_markdown] {
            assert!(!custom.contains("Default action"));
            assert!(custom.contains("Configured action"));
            assert!(custom.contains("Remapped action"));
        }
        assert!(custom_text.contains("2 custom shortcuts, 1 groups"));
        assert_eq!(custom_dump.lines().count(), 2);
        assert!(custom_dump.contains("\tOmniWM\tConfigured action\tGlobal\tConfigFile\t"));
        assert!(custom_markdown.contains("2 custom shortcuts from 2 apps and tools"));
    }
}
