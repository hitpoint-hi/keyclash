//! Keyclash: every keyboard shortcut on this Mac, across all apps, and where they clash.

use crate::i18n::messages as tr;
mod agent;
mod ax;
mod bundle;
mod conflicts;
mod electron;
mod favorites;
mod fix;
mod hotkey;
mod i18n;
mod icons;
mod keyboard;
mod keys;
mod launchers;
mod layout;
mod learn;
mod model;
mod mcp;
mod nib;
mod panel;
mod report;
mod remap;
mod remap_ui;
mod scan;
mod settings;
mod sources;
mod theme;
mod ui;
mod updates;
mod usage;
mod use_tab;
mod welcome;
mod window;

use std::io::{self, Write};
use std::path::PathBuf;

fn write_stdout(write: impl FnOnce(&mut io::StdoutLock<'_>) -> io::Result<()>) {
    let mut out = io::stdout().lock();
    if let Err(error) = write(&mut out).and_then(|()| out.flush()) {
        if error.kind() == io::ErrorKind::BrokenPipe {
            std::process::exit(0);
        }
        eprintln!("{}", tr::output_failed(&error));
        std::process::exit(1);
    }
}

/// Extract a required value for `--flag <value>` or `--flag=<value>`.
/// Returns `Err` when the flag is present with a missing, empty, or flag-like (`--*`) value.
fn flag_value_from_args(args: &[String], flag: &str) -> Result<Option<String>, String> {
    let eq_prefix = format!("{flag}=");
    let mut found = None;
    let mut i = 1;
    while i < args.len() {
        let arg = &args[i];
        if arg == flag {
            let value = args
                .get(i + 1)
                .filter(|v| !v.is_empty() && !v.starts_with("--"))
                .ok_or_else(|| format!("{flag} requires a value."))?;
            found = Some(value.clone());
            i += 2;
        } else if let Some(value) = arg.strip_prefix(&eq_prefix) {
            if value.is_empty() || value.starts_with("--") {
                return Err(format!("{flag} requires a value."));
            }
            found = Some(value.to_string());
            i += 1;
        } else {
            i += 1;
        }
    }
    Ok(found)
}

fn forced_layout_from_args(args: &[String]) -> Result<Option<String>, String> {
    flag_value_from_args(args, "--layout")
}

/// Parse `--tool <name> [JSON]` while rejecting unrecognized `--*` flags and preserving
/// known global flags (`--deep`, `--custom-only`, `--lang`, `--layout`, `--lang=*`, `--layout=*`).
fn parse_tool_args(args: &[String]) -> Result<Option<(String, String)>, String> {
    if !args.iter().skip(1).any(|a| a == "--tool") {
        return Ok(None);
    }
    let mut parsed: Option<(String, String)> = None;
    let mut i = 1;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "--deep" | "--custom-only" => i += 1,
            "--lang" | "--layout" => i += 2,
            a if a.starts_with("--lang=") || a.starts_with("--layout=") => i += 1,
            "--tool" => {
                if parsed.is_some() {
                    return Err("Pass --tool only once.".into());
                }
                let name = args
                    .get(i + 1)
                    .filter(|v| !v.is_empty() && !v.starts_with("--"))
                    .ok_or_else(|| "Use --tool <name> '[JSON arguments]'.".to_string())?;
                i += 2;
                let input = if let Some(next) = args.get(i).filter(|s| !s.starts_with("--")) {
                    i += 1;
                    next.clone()
                } else {
                    "{}".to_string()
                };
                parsed = Some((name.clone(), input));
            }
            other if other.starts_with("--") => {
                return Err(format!("Unknown flag: {other}"));
            }
            other => {
                return Err(format!("Unexpected argument: {other}"));
            }
        }
    }
    Ok(parsed)
}

fn exit_err(message: impl std::fmt::Display) -> ! {
    eprintln!("{message}");
    std::process::exit(1);
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().collect();
    // Validate `--lang` / `KEYCLASH_LANG` upfront so invalid values fail fast on every subcommand.
    let forced_lang = match i18n::forced_pref_from_args(&args, std::env::var("KEYCLASH_LANG").ok().as_deref()) {
        Ok(pref) => pref,
        Err(message) => exit_err(message),
    };
    let screenshot = match flag_value_from_args(&args, "--screenshot") {
        Ok(path) => path.map(PathBuf::from),
        Err(message) => exit_err(message),
    };
    let bundle_dir = match flag_value_from_args(&args, "--bundle") {
        Ok(dir) => dir,
        Err(message) => exit_err(message),
    };
    let export_path = match flag_value_from_args(&args, "--export") {
        Ok(path) => path,
        Err(message) => exit_err(message),
    };
    let forced_layout = match forced_layout_from_args(&args) {
        Ok(layout) => layout,
        Err(message) => exit_err(message),
    };

    // The installed app takes the files of earlier versions into its data folder.
    if bundle::running_as_app() {
        sources::move_old_data();
    }

    // Reports and agent protocols retain their canonical English output.
    if !args.iter().any(|a| matches!(a.as_str(), "--report" | "--mcp" | "--tool")) {
        i18n::init(forced_lang, settings::get().language);
    }

    // `--bundle <folder>`: make Keyclash.app in that folder from this program (for a download).
    if let Some(dir) = bundle_dir {
        let app = PathBuf::from(dir).join(format!("{}.app", bundle::APP_NAME));
        match bundle::make_bundle(&app) {
            Ok(()) => write_stdout(|out| writeln!(out, "{}", tr::made(&app.display()))),
            Err(e) => exit_err(e),
        }
        return Ok(());
    }

    // `--install`: make ~/Applications/Keyclash.app from this program and open it.
    if args.iter().any(|a| a == "--install") {
        match bundle::install_and_open() {
            Ok(p) => write_stdout(|out| writeln!(out, "{}", tr::installed_and_opened(&p.display()))),
            Err(e) => exit_err(tr::install_failed(&e)),
        }
        return Ok(());
    }

    // `--layout-dump [name]`: print the key on each character key of the selected layout, or of an installed one.
    if let Some(i) = args.iter().position(|a| a == "--layout-dump") {
        let found = match args.get(i + 1).filter(|s| !s.starts_with("--")) {
            Some(name) => layout::read_named(name),
            None => layout::read_current(),
        };
        match found {
            Some(l) => write_stdout(|out| {
                writeln!(out, "{} ({})", l.name, l.id)?;
                for code in layout::CHARACTER_KEYS {
                    let us = keys::keycode_name(code).unwrap_or("?");
                    let now = l.keys.get(&code).map(String::as_str).unwrap_or("(none)");
                    writeln!(out, "{code:>3}  US {us:<3} -> {now}{}", if us == now { "" } else { "   *" })?;
                }
                Ok(())
            }),
            None => exit_err(tr::layout_missing()),
        }
        return Ok(());
    }

    // Key names follow the keyboard layout. `--layout <name>` uses an installed layout for this run.
    let active_layout = match forced_layout {
        Some(name) => match layout::read_named(&name) {
            Some(l) => Some(l),
            None => exit_err(tr::layout_missing()),
        },
        None => layout::read_current(),
    };
    layout::set(active_layout);

    let deep = args.iter().any(|a| a == "--deep");
    if args.iter().any(|a| a == "--mcp") {
        mcp::serve(deep);
        return Ok(());
    }

    if args.iter().skip(1).any(|a| a == "--tool") {
        let result = (|| {
            let (name, input_raw) = parse_tool_args(&args)?
                .ok_or_else(|| "Use --tool <name> '[JSON arguments]'.".to_string())?;
            if name == "help" {
                return Ok(agent::tool_specs());
            }
            if !agent::TOOL_NAMES.contains(&name.as_str()) {
                return Err(format!("Unknown tool: {name}. Use --tool help."));
            }
            let input: serde_json::Value =
                serde_json::from_str(&input_raw).map_err(|e| format!("Invalid JSON arguments: {e}"))?;
            agent::Session::new(deep).call(&name, &input)
        })();
        match result {
            Ok(value) => write_stdout(|out| writeln!(out, "{}", serde_json::to_string_pretty(&value).expect("JSON value"))),
            Err(message) => {
                eprintln!("{}", serde_json::json!({ "error": message }));
                std::process::exit(1);
            }
        }
        return Ok(());
    }

    let custom_only = args.iter().any(|a| a == "--custom-only");
    if args.iter().any(|a| a == "--report") {
        let result = agent::run_scan(deep);
        if args.iter().any(|a| a == "--json") {
            let json = serde_json::to_string_pretty(&agent::report_json(&result, deep, custom_only)).expect("JSON report");
            write_stdout(|out| writeln!(out, "{json}"));
        } else {
            let report = report::text(&result, args.iter().any(|a| a == "--dump"), custom_only);
            write_stdout(|out| write!(out, "{report}"));
        }
        return Ok(());
    }

    // `--export <file.md>`: write the clash list as Markdown (no window). Add `--deep` for live menus.
    if let Some(path) = export_path {
        let r = agent::run_scan(deep);
        let md = report::markdown(&r, custom_only);
        match std::fs::write(&path, md) {
            Ok(()) => write_stdout(|out| writeln!(out, "{}", tr::wrote(&path))),
            Err(e) => exit_err(tr::file_write_failed(&path, &e)),
        }
        return Ok(());
    }

    let renderer_choice = match window::renderer_choice_from_args(
        &args,
        std::env::var("KEYCLASH_RENDERER").ok().as_deref(),
    ) {
        Ok(choice) => choice,
        Err(message) => exit_err(message),
    };
    let metal_available = renderer_choice == window::RendererChoice::Auto && window::has_metal_device();
    let plan = window::renderer_plan(renderer_choice, metal_available);
    let icon = bundle::viewport_icon(bundle::running_as_app());
    let mut last_err = None;
    for (idx, &renderer) in plan.iter().enumerate() {
        let mut viewport = eframe::egui::ViewportBuilder::default()
            .with_inner_size([1240.0, 820.0])
            .with_min_inner_size([900.0, 560.0])
            .with_title("Keyclash");
        if let Some(icon) = icon.clone() {
            viewport = viewport.with_icon(icon);
        }
        let options = eframe::NativeOptions { viewport, renderer, ..Default::default() };
        let shot = screenshot.clone();
        match eframe::run_native(
            "Keyclash",
            options,
            Box::new(move |cc| Ok(Box::new(ui::AtlasApp::new(cc, shot)))),
        ) {
            Ok(()) => return Ok(()),
            Err(err) if idx + 1 < plan.len() && window::should_fallback_to_glow(&err) => {
                eprintln!("{}", tr::metal_unavailable(&err));
                last_err = Some(err);
            }
            Err(err) => return Err(err),
        }
    }
    Err(last_err.expect("renderer plan is never empty"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|x| (*x).to_string()).collect()
    }

    #[test]
    fn flag_value_rejects_missing_empty_or_flag_like_values() {
        for flag in ["--export", "--bundle", "--screenshot", "--layout"] {
            assert_eq!(flag_value_from_args(&s(&["keyclash"]), flag), Ok(None));
            assert_eq!(flag_value_from_args(&s(&["keyclash", flag, "out.md"]), flag), Ok(Some("out.md".into())));
            assert_eq!(
                flag_value_from_args(&s(&["keyclash", &format!("{flag}=out.md")]), flag),
                Ok(Some("out.md".into()))
            );
            assert!(flag_value_from_args(&s(&["keyclash", flag]), flag).is_err());
            assert!(flag_value_from_args(&s(&["keyclash", flag, "--deep"]), flag).is_err());
            assert!(flag_value_from_args(&s(&["keyclash", &format!("{flag}=")]), flag).is_err());
            assert!(flag_value_from_args(&s(&["keyclash", &format!("{flag}=--deep")]), flag).is_err());
        }
        assert_eq!(forced_layout_from_args(&s(&["keyclash", "--layout=Dvorak"])), Ok(Some("Dvorak".into())));
        assert_eq!(forced_layout_from_args(&s(&["keyclash", "--layout", "German"])), Ok(Some("German".into())));
        assert!(forced_layout_from_args(&s(&["keyclash", "--layout", "--report"])).is_err());
    }

    #[test]
    fn tool_arg_parser_allows_known_global_flags_and_rejects_unknown_flags() {
        assert_eq!(parse_tool_args(&s(&["keyclash", "--report"])), Ok(None));
        assert_eq!(
            parse_tool_args(&s(&["keyclash", "--tool", "summary"])),
            Ok(Some(("summary".into(), "{}".into())))
        );
        assert_eq!(
            parse_tool_args(&s(&[
                "keyclash", "--deep", "--custom-only", "--lang", "ja", "--layout=Dvorak",
                "--tool", "conflicts", "{\"active_only\":true}", "--lang=en", "--layout", "US"
            ])),
            Ok(Some(("conflicts".into(), "{\"active_only\":true}".into())))
        );
        assert_eq!(
            parse_tool_args(&s(&["keyclash", "--tool", "summary", "--deep"])),
            Ok(Some(("summary".into(), "{}".into())))
        );
        assert!(parse_tool_args(&s(&["keyclash", "--tool", "summary", "--unknown"])).is_err());
        assert!(parse_tool_args(&s(&["keyclash", "--bogus", "--tool", "summary"])).is_err());
        assert!(parse_tool_args(&s(&["keyclash", "--tool"])).is_err());
        assert!(parse_tool_args(&s(&["keyclash", "--tool", "--deep"])).is_err());
    }
}
