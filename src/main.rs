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

#[derive(Default)]
enum Command<'a> {
    #[default]
    Gui,
    Screenshot(&'a str),
    Bundle(&'a str),
    Install,
    LayoutDump(Option<&'a str>),
    Mcp,
    Tool(&'a str, serde_json::Value),
    Report,
    Export(&'a str),
}

#[derive(Default)]
struct Cli<'a> {
    command: Command<'a>,
    layouts: Vec<&'a str>,
    renderer: window::RendererChoice,
    deep: bool,
    json: bool,
    dump: bool,
    custom_only: bool,
    theme: Option<theme::Pref>,
    tab: ui::Tab,
    settings: bool,
    welcome: bool,
    heat: bool,
    lookup: Option<&'a str>,
    app: Option<&'a str>,
    panel: Option<&'a str>,
    query: Option<&'a str>,
    hold: u8,
    lock: u8,
}

fn modifiers(value: &str, flag: &str) -> Result<u8, String> {
    value.split_whitespace().try_fold(0, |mask, word| {
        keys::modifier_word(word).map(|bit| mask | bit).ok_or_else(|| tr::invalid_option_value(flag))
    })
}

impl<'a> Cli<'a> {
    fn parse(args: &'a [String], renderer_env: Option<&str>) -> Result<Self, String> {
        let mut cli = Self::default();
        // Preserve the first renderer override while checking every occurrence.
        let mut renderer = None;
        let mut args = args.iter().map(String::as_str).peekable();
        let valid_value = |s: &str| !s.trim().is_empty() && !s.trim_start().starts_with('-');
        while let Some(arg) = args.next() {
            let (flag, inline) = arg.split_once('=').map_or((arg, None), |(k, v)| (k, Some(v)));
            let mut value = || {
                inline.or_else(|| args.next())
                    .filter(|s| valid_value(s))
                    .ok_or_else(|| match flag {
                        "--renderer" => tr::renderer_usage().to_owned(),
                        "--tool" => "Use --tool <name> '[JSON arguments]'.".to_owned(),
                        _ => tr::invalid_option_value(flag),
                    })
            };
            let mut command = |next| {
                if !matches!(cli.command, Command::Gui) {
                    return Err(tr::extra_command(flag));
                }
                cli.command = next;
                Ok(())
            };
            match flag {
                "--lang" => {
                    // The language pass has already checked every occurrence.
                    value()?;
                }
                "--renderer" => {
                    renderer.get_or_insert(window::parse_renderer_choice(value()?)?);
                }
                "--layout" => cli.layouts.push(value()?),
                "--layout-dump" => {
                    let name = inline.or_else(|| args.next_if(|s| !s.starts_with('-')));
                    if name.is_some_and(|s| !valid_value(s)) {
                        return Err(tr::invalid_option_value(flag));
                    }
                    command(Command::LayoutDump(name))?;
                }
                "--bundle" => command(Command::Bundle(value()?))?,
                "--export" => command(Command::Export(value()?))?,
                "--screenshot" => command(Command::Screenshot(value()?))?,
                "--tool" => {
                    let name = value()?;
                    if name != "help" && !agent::TOOL_NAMES.contains(&name) {
                        return Err(format!("Unknown tool: {name}. Use --tool help."));
                    }
                    let input = args.next_if(|s| !s.starts_with('-')).unwrap_or("{}");
                    let input = serde_json::from_str(input).map_err(|e| format!("Invalid JSON arguments: {e}"))?;
                    command(Command::Tool(name, input))?;
                }
                "--theme" => {
                    let pref = theme::parse_pref(value()?).ok_or_else(|| tr::invalid_option_value(flag))?;
                    cli.theme.get_or_insert(pref);
                }
                "--tab" => {
                    let tab = value()?;
                    cli.settings = tab == "settings";
                    cli.tab = match tab {
                        "conflicts" | "settings" => ui::Tab::Conflicts,
                        "lookup" => ui::Tab::Lookup,
                        "keyboard" => ui::Tab::Keyboard,
                        "all" => ui::Tab::All,
                        "apps" => ui::Tab::Apps,
                        "use" => ui::Tab::Usage,
                        "sources" => ui::Tab::Sources,
                        _ => return Err(tr::invalid_option_value(flag)),
                    };
                }
                "--lookup" => cli.lookup = Some(value()?),
                "--app" => cli.app = Some(value()?),
                "--panel" => cli.panel = Some(value()?),
                "--query" => cli.query = Some(value()?),
                "--hold" => cli.hold = modifiers(value()?, flag)?,
                "--lock" => cli.lock = modifiers(value()?, flag)?,
                // Only the options above take values, including inline ones.
                _ if inline.is_some() => return Err(tr::unexpected_argument(arg)),
                // LaunchServices can supply a process serial number when opening the app.
                _ if flag.strip_prefix("-psn_").is_some_and(|rest| {
                    !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit() || b == b'_')
                }) => {}
                "--install" => command(Command::Install)?,
                "--mcp" => command(Command::Mcp)?,
                "--report" => command(Command::Report)?,
                "--deep" => cli.deep = true,
                "--json" => cli.json = true,
                "--dump" => cli.dump = true,
                "--custom-only" => cli.custom_only = true,
                "--welcome" => cli.welcome = true,
                "--heat" => cli.heat = true,
                _ => return Err(tr::unexpected_argument(arg)),
            }
        }
        cli.renderer = match renderer {
            Some(choice) => choice,
            None => renderer_env.map(str::trim).filter(|s| !s.is_empty())
                .map(window::parse_renderer_choice).transpose()?.unwrap_or_default(),
        };
        Ok(cli)
    }

    fn layout_fixed(&self) -> bool {
        !self.layouts.is_empty()
    }

    /// Resolve all names on the main thread. Keep a dump separate from the layout used by scans.
    fn prepare_layout(&self) -> Result<Option<layout::Layout>, String> {
        let read = |name: Option<&str>| {
            name.map_or_else(layout::read_current, layout::read_named).ok_or_else(|| tr::layout_missing().to_owned())
        };
        let mut forced = None;
        for name in &self.layouts {
            forced.get_or_insert(read(Some(name))?);
        }
        if let Command::LayoutDump(name) = self.command {
            return read(name).map(Some);
        }
        if !matches!(self.command, Command::Bundle(_) | Command::Install) {
            layout::set(forced.or_else(layout::read_current));
        }
        Ok(None)
    }
}

fn write_stdout(write: impl FnOnce(&mut io::StdoutLock<'_>) -> io::Result<()>) -> Result<(), String> {
    let mut out = io::stdout().lock();
    match write(&mut out).and_then(|()| out.flush()) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(e) => Err(tr::output_failed(&e)),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let tool = args.iter().skip(1).any(|a| a == "--tool" || a.starts_with("--tool="));
    if let Err(message) = run(&args) {
        if tool {
            eprintln!("{}", serde_json::json!({ "error": message }));
        } else {
            eprintln!("{message}");
        }
        std::process::exit(1);
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let lang = i18n::forced_pref_from_args(args, std::env::var("KEYCLASH_LANG").ok().as_deref())?;
    i18n::init_cli(lang);
    let cli = Cli::parse(&args[1..], std::env::var("KEYCLASH_RENDERER").ok().as_deref())?;
    let dump = cli.prepare_layout()?;

    // Even reading saved settings can move a damaged file aside. Validate everything first.
    if bundle::running_as_app() {
        sources::move_old_data();
    }
    match cli.command {
        Command::Report | Command::Mcp | Command::Tool(..) => i18n::init_cli(None),
        _ => i18n::init(lang, settings::get().language),
    }

    match cli.command {
        Command::Bundle(dir) => {
            let app = PathBuf::from(dir).join(format!("{}.app", bundle::APP_NAME));
            bundle::make_bundle(&app)?;
            write_stdout(|out| writeln!(out, "{}", tr::made(&app.display())))
        }
        Command::Install => {
            let p = bundle::install_and_open().map_err(|e| tr::install_failed(&e))?;
            write_stdout(|out| writeln!(out, "{}", tr::installed_and_opened(&p.display())))
        }
        Command::LayoutDump(_) => {
            let l = dump.expect("validated layout dump");
            write_stdout(|out| {
                writeln!(out, "{} ({})", l.name, l.id)?;
                for code in layout::CHARACTER_KEYS {
                    let us = keys::keycode_name(code).unwrap_or("?");
                    let now = l.keys.get(&code).map(String::as_str).unwrap_or("(none)");
                    writeln!(out, "{code:>3}  US {us:<3} -> {now}{}", if us == now { "" } else { "   *" })?;
                }
                Ok(())
            })
        }
        Command::Mcp => {
            mcp::serve(cli.deep);
            Ok(())
        }
        Command::Tool(name, ref input) => {
            let value = if name == "help" {
                agent::tool_specs()
            } else {
                agent::Session::new(cli.deep).call(name, input)?
            };
            write_stdout(|out| writeln!(out, "{}", serde_json::to_string_pretty(&value).expect("JSON value")))
        }
        Command::Report => {
            let result = agent::run_scan(cli.deep);
            if cli.json {
                let json = serde_json::to_string_pretty(&agent::report_json(&result, cli.deep, cli.custom_only)).expect("JSON report");
                write_stdout(|out| writeln!(out, "{json}"))
            } else {
                let report = report::text(&result, cli.dump, cli.custom_only);
                write_stdout(|out| write!(out, "{report}"))
            }
        }
        Command::Export(path) => {
            let md = report::markdown(&agent::run_scan(cli.deep), cli.custom_only);
            std::fs::write(path, md).map_err(|e| tr::file_write_failed(path, &e))?;
            write_stdout(|out| writeln!(out, "{}", tr::wrote(path)))
        }
        Command::Gui | Command::Screenshot(_) => run_gui(&cli).map_err(|e| e.to_string()),
    }
}

fn run_gui(cli: &Cli<'_>) -> eframe::Result {
    let renderer_choice = cli.renderer;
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
        match eframe::run_native(
            "Keyclash",
            options,
            Box::new(|cc| Ok(Box::new(ui::AtlasApp::new(cc, cli)))),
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
    use window::RendererChoice;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn renderer_choice_parses_cli_and_env_overrides() {
        let renderer = |values: &[&str], env| Cli::parse(&args(values), env).map(|cli| cli.renderer);
        assert_eq!(renderer(&[], None), Ok(RendererChoice::Auto));
        assert_eq!(renderer(&[], Some("opengl")), Ok(RendererChoice::Glow));
        assert_eq!(renderer(&["--renderer", "glow"], Some("wgpu")), Ok(RendererChoice::Glow));
        assert_eq!(renderer(&["--renderer=metal"], None), Ok(RendererChoice::Wgpu));
        assert!(renderer(&[], Some("vulkan")).is_err());
        assert!(renderer(&["--renderer=glow", "--renderer", "bad"], None).is_err());
        assert!(renderer(&["--renderer", "bad", "--renderer=glow"], None).is_err());
    }

    #[test]
    fn launch_services_serial_numbers_leave_gui_options_intact() {
        let launch = args(&["-psn_0_123456"]);
        assert!(matches!(Cli::parse(&launch, None).unwrap().command, Command::Gui));
        let launch = args(&["--welcome", "-psn_0_123456", "--renderer=glow"]);
        let cli = Cli::parse(&launch, None).unwrap();
        assert!(matches!(cli.command, Command::Gui) && cli.welcome && cli.renderer == RendererChoice::Glow);
        for invalid in ["-psn_", "-psn_foo", "-psn_=1", "-psn_0_1=2", "-psn_0-1", "--psn_0_1"] {
            assert!(Cli::parse(&args(&[invalid]), None).is_err(), "{invalid}");
        }
    }

    #[test]
    fn layout_dump_only_defaults_to_current_when_the_name_is_omitted() {
        for values in [&["--layout-dump"][..], &["--layout-dump", "--lang=ja"]] {
            assert!(matches!(Cli::parse(&args(values), None).unwrap().command, Command::LayoutDump(None)));
        }
        for values in [&["--layout-dump=Dvorak"][..], &["--layout-dump", "Dvorak"]] {
            assert!(matches!(Cli::parse(&args(values), None).unwrap().command, Command::LayoutDump(Some("Dvorak"))));
        }
        for invalid in [
            &["--layout-dump="][..], &["--layout-dump=   "], &["--layout-dump=--json"],
            &["--layout-dump", ""], &["--layout-dump", "   "], &["--layout-dump", "--bogus"],
        ] {
            assert!(Cli::parse(&args(invalid), None).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn required_values_cannot_be_missing_or_flags() {
        for flag in [
            "--lang", "--renderer", "--layout", "--tool", "--bundle", "--export",
            "--screenshot", "--theme", "--tab", "--lookup", "--app", "--panel", "--query", "--hold", "--lock",
        ] {
            for invalid in [
                vec![flag.to_owned()], args(&[flag, ""]), args(&[flag, "--deep"]), args(&[flag, "-h"]),
                vec![format!("{flag}=")], vec![format!("{flag}=--json")],
            ] {
                assert!(Cli::parse(&invalid, None).is_err(), "{invalid:?}");
            }
        }
    }

    #[test]
    fn switches_reject_equals_even_for_boolean_values() {
        for flag in ["--install", "--mcp", "--report", "--deep", "--json", "--dump", "--custom-only", "--welcome", "--heat"] {
            for value in ["", "true", "false"] {
                assert!(Cli::parse(&[format!("{flag}={value}")], None).is_err(), "{flag}");
            }
        }
    }

    #[test]
    fn exactly_one_command_can_be_selected() {
        let commands = [
            "--tool=help", "--report", "--mcp", "--bundle=dir", "--install", "--layout-dump", "--layout-dump=Dvorak",
            "--export=report.md", "--screenshot=shot.png",
        ];
        for first in commands {
            assert!(Cli::parse(&args(&[first]), None).is_ok(), "{first}");
            for second in commands {
                assert!(Cli::parse(&args(&[first, second]), None).is_err(), "{first} {second}");
            }
        }
    }

    #[test]
    fn invalid_gui_options_tools_and_stray_arguments_are_rejected() {
        for invalid in [
            &["--bogus"][..], &["unexpected"], &["--report", "extra"], &["--tool=missing"],
            &["--tool=help", "{bad"], &["--tool", "summary", "{}", "{}"], &["--tool", "help", "--deep", "{}"],
            &["--theme=bad"], &["--tab=bad"], &["--lock=cmd bad"], &["--hold", "bad"],
        ] {
            assert!(Cli::parse(&args(invalid), None).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn gui_options_and_report_modifiers_reach_their_parsed_fields() {
        let gui = args(&[
            "--screenshot", "shot.png", "--theme=light", "--tab", "settings", "--heat", "--welcome",
            "--panel=test.app", "--hold", "cmd shift", "--query=a=b", "--lock=option", "--app", "other.app",
            "--lookup=cmd shift t", "--custom-only",
        ]);
        let cli = Cli::parse(&gui, None).unwrap();
        assert!(matches!(cli.command, Command::Screenshot("shot.png")));
        assert_eq!(cli.theme, Some(theme::Pref::Light));
        assert!(cli.tab == ui::Tab::Conflicts && cli.settings && cli.welcome && cli.heat && cli.custom_only);
        assert_eq!(cli.panel, Some("test.app"));
        assert_eq!(cli.app, Some("other.app"));
        assert_eq!(cli.hold, model::CMD | model::SHIFT);
        assert_eq!(cli.lock, model::OPT);
        assert_eq!(cli.query, Some("a=b"));
        assert_eq!(cli.lookup, Some("cmd shift t"));
        let report = args(&["--report", "--dump", "--json", "--deep", "--custom-only"]);
        let cli = Cli::parse(&report, None).unwrap();
        assert!(matches!(cli.command, Command::Report) && cli.dump && cli.json && cli.deep && cli.custom_only);
    }
}
