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

/// Extract all required values for `--flag <value>` or `--flag=<value>`, validating every occurrence.
/// Returns `Err` when any occurrence has a missing, empty, or flag-like (`--*`) value.
fn flag_values_from_args(args: &[String], flag: &str) -> Result<Vec<String>, String> {
    let eq_prefix = format!("{flag}=");
    let mut found = Vec::new();
    let mut i = 1;
    while i < args.len() {
        let arg = &args[i];
        if arg == flag {
            let value = args
                .get(i + 1)
                .filter(|v| !v.is_empty() && !v.starts_with("--"))
                .ok_or_else(|| format!("{flag} requires a value."))?;
            found.push(value.clone());
            i += 2;
        } else if let Some(value) = arg.strip_prefix(&eq_prefix) {
            if value.is_empty() || value.starts_with("--") {
                return Err(format!("{flag} requires a value."));
            }
            found.push(value.to_string());
            i += 1;
        } else {
            i += 1;
        }
    }
    Ok(found)
}

/// Extract the last required value for `--flag <value>` or `--flag=<value>`, validating every occurrence.
fn flag_value_from_args(args: &[String], flag: &str) -> Result<Option<String>, String> {
    flag_values_from_args(args, flag).map(|mut values| values.pop())
}

fn forced_layouts_from_args(args: &[String]) -> Result<Vec<String>, String> {
    flag_values_from_args(args, "--layout")
}

pub(crate) fn forced_layout_from_args(args: &[String]) -> Result<Option<String>, String> {
    forced_layouts_from_args(args).map(|mut values| values.pop())
}

fn has_tool_flag(args: &[String]) -> bool {
    args.iter().skip(1).any(|a| a == "--tool" || a.starts_with("--tool="))
}

/// Parse `--tool <name> [JSON]` or `--tool=<name> [JSON]` while rejecting unrecognized `--*` flags
/// and preserving known global flags (`--deep`, `--custom-only`, `--lang`, `--layout`, `--lang=*`, `--layout=*`).
fn parse_tool_args(args: &[String]) -> Result<Option<(String, String)>, String> {
    if !has_tool_flag(args) {
        return Ok(None);
    }
    let mut parsed: Option<(String, String)> = None;
    let mut i = 1;
    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "--deep" | "--custom-only" => i += 1,
            "--lang" | "--layout" => {
                args.get(i + 1)
                    .filter(|v| !v.is_empty() && !v.starts_with("--"))
                    .ok_or_else(|| format!("{arg} requires a value."))?;
                i += 2;
            }
            a if a.starts_with("--lang=") || a.starts_with("--layout=") => {
                let value = a.split_once('=').map(|(_, v)| v).unwrap_or("");
                if value.is_empty() || value.starts_with("--") {
                    let flag = a.split_once('=').map(|(k, _)| k).unwrap_or(a);
                    return Err(format!("{flag} requires a value."));
                }
                i += 1;
            }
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
            a if a.starts_with("--tool=") => {
                if parsed.is_some() {
                    return Err("Pass --tool only once.".into());
                }
                let name = a.strip_prefix("--tool=").unwrap_or("");
                if name.is_empty() || name.starts_with("--") {
                    return Err("Use --tool <name> '[JSON arguments]'.".to_string());
                }
                i += 1;
                let input = if let Some(next) = args.get(i).filter(|s| !s.starts_with("--")) {
                    i += 1;
                    next.clone()
                } else {
                    "{}".to_string()
                };
                parsed = Some((name.to_string(), input));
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

fn parse_layout_dump_arg(args: &[String]) -> Result<Option<Option<String>>, String> {
    let mut found: Option<Option<String>> = None;
    let mut i = 1;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--layout-dump" {
            let next = args.get(i + 1).filter(|s| !s.starts_with("--"));
            if let Some(name) = next {
                if name.is_empty() {
                    return Err("--layout-dump requires a non-empty layout name.".into());
                }
                found = Some(Some(name.clone()));
                i += 2;
            } else {
                found = Some(None);
                i += 1;
            }
        } else if let Some(value) = arg.strip_prefix("--layout-dump=") {
            if value.is_empty() || value.starts_with("--") {
                return Err("--layout-dump requires a non-empty layout name.".into());
            }
            found = Some(Some(value.to_string()));
            i += 1;
        } else {
            i += 1;
        }
    }
    Ok(found)
}

#[derive(Debug, PartialEq, Eq)]
enum CliCommand {
    Bundle(PathBuf),
    Install,
    LayoutDump(Option<String>),
    Mcp,
    Tool { name: String, input: String },
    Report { json: bool, dump: bool },
    Export(PathBuf),
    Gui { screenshot: Option<PathBuf> },
}

#[derive(Debug, PartialEq, Eq)]
struct Cli {
    forced_lang: Option<i18n::LanguagePref>,
    forced_layouts: Vec<String>,
    deep: bool,
    custom_only: bool,
    command: CliCommand,
}

/// Validate the entire CLI invocation upfront so malformed or conflicting flags fail before any
/// command performs filesystem writes, profile migrations, or launches the GUI.
fn parse_cli(args: &[String], env_lang: Option<&str>) -> Result<Cli, String> {
    // Reject unexpected `--flag=...` on boolean flags so malformed equals-forms cannot slip past.
    for arg in args.iter().skip(1) {
        for bool_flag in ["--install", "--mcp", "--report", "--deep", "--custom-only", "--json", "--dump"] {
            if arg.starts_with(&format!("{bool_flag}=")) {
                return Err(format!("{bool_flag} does not take a value."));
            }
        }
    }

    let forced_lang = i18n::forced_pref_from_args(args, env_lang)?;
    let screenshot = flag_value_from_args(args, "--screenshot")?.map(PathBuf::from);
    let bundle_dir = flag_value_from_args(args, "--bundle")?.map(PathBuf::from);
    let export_path = flag_value_from_args(args, "--export")?.map(PathBuf::from);
    let forced_layouts = forced_layouts_from_args(args)?;
    let layout_dump = parse_layout_dump_arg(args)?;
    let tool = parse_tool_args(args)?;
    if args.iter().skip(1).any(|a| a == "--renderer" || a.starts_with("--renderer=")) {
        window::renderer_choice_from_args(args, None)?;
    }

    let install = args.iter().skip(1).any(|a| a == "--install");
    let mcp = args.iter().skip(1).any(|a| a == "--mcp");
    let report = args.iter().skip(1).any(|a| a == "--report");
    let json = args.iter().skip(1).any(|a| a == "--json");
    let dump = args.iter().skip(1).any(|a| a == "--dump");
    let deep = args.iter().skip(1).any(|a| a == "--deep");
    let custom_only = args.iter().skip(1).any(|a| a == "--custom-only");

    let mut commands = Vec::new();
    if let Some(dir) = bundle_dir {
        commands.push(CliCommand::Bundle(dir));
    }
    if install {
        commands.push(CliCommand::Install);
    }
    if let Some(name) = layout_dump {
        commands.push(CliCommand::LayoutDump(name));
    }
    if mcp {
        commands.push(CliCommand::Mcp);
    }
    if let Some((name, input)) = tool {
        commands.push(CliCommand::Tool { name, input });
    }
    if report {
        commands.push(CliCommand::Report { json, dump });
    }
    if let Some(path) = export_path {
        commands.push(CliCommand::Export(path));
    }
    if screenshot.is_some() && !commands.is_empty() {
        return Err("Conflicting commands: --screenshot cannot be combined with another subcommand.".into());
    }
    if commands.len() > 1 {
        return Err("Conflicting commands: pass only one subcommand at a time.".into());
    }
    let command = commands.pop().unwrap_or(CliCommand::Gui { screenshot });
    Ok(Cli { forced_lang, forced_layouts, deep, custom_only, command })
}

/// Resolve every supplied `--layout` / `--layout=` name upfront so an invalid earlier layout
/// cannot be masked by a later valid one, and failures occur before any side effect.
fn resolve_forced_layouts(
    names: &[String],
    mut lookup: impl FnMut(&str) -> Option<layout::Layout>,
) -> Result<Option<layout::Layout>, String> {
    let mut last = None;
    for name in names {
        let found = lookup(name).ok_or_else(|| tr::layout_missing().to_string())?;
        last = Some(found);
    }
    Ok(last)
}

fn exit_err(message: impl std::fmt::Display) -> ! {
    eprintln!("{message}");
    std::process::exit(1);
}

fn exit_cli_err(args: &[String], message: impl std::fmt::Display) -> ! {
    if has_tool_flag(args) {
        eprintln!("{}", serde_json::json!({ "error": message.to_string() }));
        std::process::exit(1);
    }
    exit_err(message)
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().collect();
    let cli = match parse_cli(&args, std::env::var("KEYCLASH_LANG").ok().as_deref()) {
        Ok(cli) => cli,
        Err(message) => exit_cli_err(&args, message),
    };

    // Validate & resolve EVERY `--layout` / `--layout=` argument BEFORE any profile migration
    // (`move_old_data`) or command dispatch (`--bundle`, `--install`, `--export`, `--tool`, ...).
    let forced_layout = match resolve_forced_layouts(&cli.forced_layouts, layout::read_named) {
        Ok(found) => found,
        Err(message) => exit_cli_err(&args, message),
    };

    // The installed app takes the files of earlier versions into its data folder.
    if bundle::running_as_app() {
        sources::move_old_data();
    }

    // Reports and agent protocols retain their canonical English output.
    if !matches!(cli.command, CliCommand::Report { .. } | CliCommand::Mcp | CliCommand::Tool { .. }) {
        i18n::init(cli.forced_lang, settings::get().language);
    }

    match cli.command {
        // `--bundle <folder>`: make Keyclash.app in that folder from this program (for a download).
        CliCommand::Bundle(dir) => {
            let app = dir.join(format!("{}.app", bundle::APP_NAME));
            match bundle::make_bundle(&app) {
                Ok(()) => write_stdout(|out| writeln!(out, "{}", tr::made(&app.display()))),
                Err(e) => exit_err(e),
            }
            return Ok(());
        }
        // `--install`: make ~/Applications/Keyclash.app from this program and open it.
        CliCommand::Install => {
            match bundle::install_and_open() {
                Ok(p) => write_stdout(|out| writeln!(out, "{}", tr::installed_and_opened(&p.display()))),
                Err(e) => exit_err(tr::install_failed(&e)),
            }
            return Ok(());
        }
        // `--layout-dump [name]`: print the key on each character key of the selected layout, or of an installed one.
        CliCommand::LayoutDump(name) => {
            let found = match name.as_deref() {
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
        command => {
            // Key names follow the keyboard layout. `--layout <name>` uses an installed layout for this run.
            layout::set(forced_layout.or_else(layout::read_current));

            match command {
                CliCommand::Mcp => {
                    mcp::serve(cli.deep);
                    return Ok(());
                }
                CliCommand::Tool { name, input } => {
                    let result = (|| {
                        if name == "help" {
                            return Ok(agent::tool_specs());
                        }
                        if !agent::TOOL_NAMES.contains(&name.as_str()) {
                            return Err(format!("Unknown tool: {name}. Use --tool help."));
                        }
                        let input: serde_json::Value =
                            serde_json::from_str(&input).map_err(|e| format!("Invalid JSON arguments: {e}"))?;
                        agent::Session::new(cli.deep).call(&name, &input)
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
                CliCommand::Report { json, dump } => {
                    let result = agent::run_scan(cli.deep);
                    if json {
                        let out_json = serde_json::to_string_pretty(&agent::report_json(&result, cli.deep, cli.custom_only)).expect("JSON report");
                        write_stdout(|out| writeln!(out, "{out_json}"));
                    } else {
                        let report = report::text(&result, dump, cli.custom_only);
                        write_stdout(|out| write!(out, "{report}"));
                    }
                    return Ok(());
                }
                // `--export <file.md>`: write the clash list as Markdown (no window). Add `--deep` for live menus.
                CliCommand::Export(path) => {
                    let r = agent::run_scan(cli.deep);
                    let md = report::markdown(&r, cli.custom_only);
                    match std::fs::write(&path, md) {
                        Ok(()) => write_stdout(|out| writeln!(out, "{}", tr::wrote(&path.display()))),
                        Err(e) => exit_err(tr::file_write_failed(&path.display(), &e)),
                    }
                    return Ok(());
                }
                CliCommand::Gui { screenshot } => {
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
                CliCommand::Bundle(_) | CliCommand::Install | CliCommand::LayoutDump(_) => unreachable!(),
            }
        }
    }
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
    fn tool_arg_parser_handles_space_and_equals_forms_and_rejects_unknown_flags() {
        assert_eq!(parse_tool_args(&s(&["keyclash", "--report"])), Ok(None));
        assert_eq!(
            parse_tool_args(&s(&["keyclash", "--tool", "summary"])),
            Ok(Some(("summary".into(), "{}".into())))
        );
        assert_eq!(
            parse_tool_args(&s(&["keyclash", "--tool=summary"])),
            Ok(Some(("summary".into(), "{}".into())))
        );
        assert_eq!(
            parse_tool_args(&s(&["keyclash", "--tool=conflicts", "{\"active_only\":true}"])),
            Ok(Some(("conflicts".into(), "{\"active_only\":true}".into())))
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
        assert!(parse_tool_args(&s(&["keyclash", "--tool="])).is_err());
        assert!(parse_tool_args(&s(&["keyclash", "--tool=--deep"])).is_err());
        assert!(parse_tool_args(&s(&["keyclash", "--tool=help", "--bogus", "--bundle=probe"])).is_err());
        assert!(parse_tool_args(&s(&["keyclash", "--tool=summary", "--export=report.md"])).is_err());
        assert!(parse_tool_args(&s(&["keyclash", "--tool", "summary", "--unknown"])).is_err());
        assert!(parse_tool_args(&s(&["keyclash", "--bogus", "--tool", "summary"])).is_err());
        assert!(parse_tool_args(&s(&["keyclash", "--tool"])).is_err());
        assert!(parse_tool_args(&s(&["keyclash", "--tool", "--deep"])).is_err());
    }

    #[test]
    fn parse_cli_rejects_conflicting_commands_and_malformed_equals_and_repeated_flags() {
        // Malformed tool + bundle/export (both space and equals forms) must fail upfront.
        assert!(parse_cli(&s(&["keyclash", "--tool", "help", "--bogus", "--bundle=probe"]), None).is_err());
        assert!(parse_cli(&s(&["keyclash", "--tool=help", "--bogus", "--bundle=probe"]), None).is_err());
        assert!(parse_cli(&s(&["keyclash", "--tool=summary", "--export=report.md"]), None).is_err());
        assert!(parse_cli(&s(&["keyclash", "--tool="]), None).is_err());
        assert!(parse_cli(&s(&["keyclash", "--layout-dump="]), None).is_err());
        assert!(parse_cli(&s(&["keyclash", "--layout-dump=--deep"]), None).is_err());
        assert!(parse_cli(&s(&["keyclash", "--renderer="]), None).is_err());
        assert!(parse_cli(&s(&["keyclash", "--renderer=bogus", "--bundle=probe"]), None).is_err());
        assert!(parse_cli(&s(&["keyclash", "--install=yes"]), None).is_err());
        assert!(parse_cli(&s(&["keyclash", "--report=json"]), None).is_err());
        // Repeated --lang / --layout with malformed second occurrence must fail upfront.
        assert!(parse_cli(&s(&["keyclash", "--tool", "summary", "--lang=en", "--lang", "--bogus"]), None).is_err());
        assert!(parse_cli(&s(&["keyclash", "--tool", "summary", "--lang=en", "--lang", "klingon"]), None).is_err());
        assert!(parse_cli(&s(&["keyclash", "--tool", "summary", "--layout=US", "--layout", "--bogus"]), None).is_err());
        assert!(parse_cli(&s(&["keyclash", "--export", "out.md", "--bundle", "dir"]), None).is_err());
        assert!(parse_cli(&s(&["keyclash", "--screenshot", "shot.png", "--report"]), None).is_err());

        // Valid invocations continue working.
        assert_eq!(
            parse_cli(&s(&["keyclash", "--tool", "summary", "--deep"]), None).unwrap().command,
            CliCommand::Tool { name: "summary".into(), input: "{}".into() }
        );
        assert_eq!(
            parse_cli(&s(&["keyclash", "--tool=summary", "--deep"]), None).unwrap().command,
            CliCommand::Tool { name: "summary".into(), input: "{}".into() }
        );
        let with_layout = parse_cli(&s(&["keyclash", "--layout", "U.S.", "--tool", "summary"]), None).unwrap();
        assert_eq!(with_layout.forced_layouts, vec!["U.S.".to_string()]);
        let with_eq_layout = parse_cli(&s(&["keyclash", "--layout=Dvorak", "--tool", "summary"]), None).unwrap();
        assert_eq!(with_eq_layout.forced_layouts, vec!["Dvorak".to_string()]);
        let with_two_layouts = parse_cli(&s(&["keyclash", "--layout=Bad", "--layout=Dvorak", "--tool", "summary"]), None).unwrap();
        assert_eq!(with_two_layouts.forced_layouts, vec!["Bad".to_string(), "Dvorak".to_string()]);
        let with_lang = parse_cli(&s(&["keyclash", "--lang=en", "--tool", "summary"]), None).unwrap();
        assert_eq!(with_lang.forced_lang, Some(i18n::LanguagePref::En));
        assert_eq!(
            parse_cli(&s(&["keyclash", "--layout-dump=Dvorak"]), None).unwrap().command,
            CliCommand::LayoutDump(Some("Dvorak".into()))
        );
        assert_eq!(
            parse_cli(&s(&["keyclash", "--bundle", "out_dir"]), None).unwrap().command,
            CliCommand::Bundle(PathBuf::from("out_dir"))
        );
        assert_eq!(
            parse_cli(&s(&["keyclash", "--export", "out.md"]), None).unwrap().command,
            CliCommand::Export(PathBuf::from("out.md"))
        );
        assert_eq!(
            parse_cli(&s(&["keyclash", "--screenshot", "shot.png"]), None).unwrap().command,
            CliCommand::Gui { screenshot: Some(PathBuf::from("shot.png")) }
        );
    }

    #[test]
    fn resolve_forced_layouts_checks_every_occurrence_not_only_the_last() {
        let dummy = |name: &str| layout::Layout {
            id: format!("test.{name}"),
            name: name.to_string(),
            keys: Default::default(),
            shifted: Default::default(),
        };
        let lookup = |name: &str| (name == "Dvorak" || name == "US").then(|| dummy(name));

        assert_eq!(resolve_forced_layouts(&[], lookup), Ok(None));
        assert_eq!(
            resolve_forced_layouts(&s(&["US", "Dvorak"]), lookup).unwrap().unwrap().name,
            "Dvorak"
        );
        // Invalid first layout followed by valid layout must fail.
        assert!(resolve_forced_layouts(&s(&["NotARealLayout", "Dvorak"]), lookup).is_err());
        assert!(resolve_forced_layouts(&s(&["Dvorak", "NotARealLayout"]), lookup).is_err());
    }
}
