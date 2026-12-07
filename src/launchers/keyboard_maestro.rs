use super::{KM, keys, result, row};
use crate::keys::mods_from_carbon;
use crate::model::{AppContext, FN, Scope, Shortcut, SourceNote};
use plist::{Dictionary, Value};
use std::path::Path;

const APP: &str = "Keyboard Maestro";
const CARBON_FN: i64 = 1 << 17;

pub(super) fn read(path: &Path) -> Option<(Vec<Shortcut>, SourceNote)> {
    if !path.exists() {
        return None;
    }
    Some(match Value::from_file(path).ok().and_then(|v| parse(&v, path)) {
        Some(rows) => result(APP, rows, "Enabled hot keys in Keyboard Maestro Macros.plist", true),
        None => result(APP, vec![], "Could not read Keyboard Maestro Macros.plist", false),
    })
}

fn text<'a>(d: &'a Dictionary, field: &str) -> Option<&'a str> {
    d.get(field)?.as_string()
}

fn children<'a>(d: &'a Dictionary, field: &str) -> impl Iterator<Item = &'a Dictionary> {
    d.get(field).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_dictionary)
}

fn enabled(d: &Dictionary) -> bool {
    ["IsActive", "IsEnabled"].into_iter().all(|field| match d.get(field) {
        None => true,
        Some(v) => v.as_boolean() == Some(true) || v.as_signed_integer() == Some(1),
    })
}

fn targeting(group: &Dictionary) -> Option<(Option<AppContext>, bool)> {
    let Some(value) = group.get("Targeting") else { return Some((None, false)) };
    let target = value.as_dictionary()?;
    let mode = text(target, "Targeting")?;
    if mode == "All" {
        return Some((None, false));
    }
    if !matches!(mode, "Included" | "Excluded") {
        // Conditions based on running apps cannot be expressed as a foreground app list.
        return Some((None, true));
    }
    let apps = target.get("TargetingApps")?.as_array()?;
    let mut bundles = apps
        .iter()
        .map(|a| text(a.as_dictionary()?, "BundleIdentifier").filter(|id| !id.trim().is_empty()))
        .collect::<Option<Vec<_>>>()?;
    bundles.sort_unstable_by_key(|id| id.to_ascii_lowercase());
    bundles.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    let bundles: Vec<_> = bundles.into_iter().map(str::to_owned).collect();
    match mode {
        "Included" if bundles.is_empty() => None,
        "Included" => Some((Some(AppContext::Only(bundles)), false)),
        _ if bundles.is_empty() => Some((None, false)),
        _ => Some((Some(AppContext::Except(bundles)), false)),
    }
}

fn parse(root: &Value, path: &Path) -> Option<Vec<Shortcut>> {
    // The live file wraps the macro groups. Keyboard Maestro exports use an array.
    let groups = match root {
        Value::Array(groups) => groups,
        Value::Dictionary(d) => d.get("MacroGroups")?.as_array()?,
        _ => return None,
    };
    let mut rows = Vec::new();
    for group in groups.iter().filter_map(Value::as_dictionary).filter(|g| enabled(g)) {
        let Some((context, conditional)) = targeting(group) else { continue };
        let group_name = text(group, "Name").map(str::trim).filter(|s| !s.is_empty()).unwrap_or("Unnamed macro group");
        let is_mode = conditional || !matches!(text(group, "Activate"), None | Some("Normal"));
        for item in children(group, "Macros").filter(|m| enabled(m)) {
            let name = text(item, "Name").map(str::trim).filter(|s| !s.is_empty()).unwrap_or("Unnamed macro");
            for trigger in children(item, "Triggers").filter(|t| enabled(t)) {
                if text(trigger, "MacroTriggerType") != Some("HotKey") {
                    continue;
                }
                let Some(code) = trigger.get("KeyCode").and_then(Value::as_signed_integer) else { continue };
                let Some(flags) = trigger.get("Modifiers").and_then(Value::as_signed_integer) else { continue };
                // Keyboard Maestro stores the Carbon event mask. Its right-side modifier
                // bits have the same canonical names as their left-side counterparts.
                if flags & !(i64::from(u16::MAX) | CARBON_FN) != 0 {
                    continue;
                }
                let flags = flags | ((flags & 0x2000) >> 4) | ((flags & 0xc000) >> 3);
                let mods = mods_from_carbon(flags) | if flags & CARBON_FN != 0 { FN } else { 0 };
                let Some(trigger) = keys(code, mods) else { continue };
                let mut shortcut = row(APP, KM, name, trigger, path)
                    .registered_by(super::KM_ENGINE)
                    .detail(format!("{} · {group_name} › {name}", path.display()));
                if let Some(context) = context.clone() {
                    shortcut = shortcut.in_apps(context);
                }
                if is_mode {
                    shortcut.scope = Scope::Mode;
                }
                rows.push(shortcut);
            }
        }
    }
    Some(rows)
}
