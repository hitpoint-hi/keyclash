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

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().collect();
    // Validate `--lang` / `KEYCLASH_LANG` upfront so invalid values fail fast on every subcommand.
    let forced_lang = match i18n::forced_pref_from_args(&args, std::env::var("KEYCLASH_LANG").ok().as_deref()) {
        Ok(pref) => pref,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(1);
        }
    };
    let screenshot = args
        .iter()
        .position(|a| a == "--screenshot")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);

    // The installed app takes the files of earlier versions into its data folder.
    if bundle::running_as_app() {
        sources::move_old_data();
    }

    // Reports and agent protocols retain their canonical English output.
    if !args.iter().any(|a| matches!(a.as_str(), "--report" | "--mcp" | "--tool")) {
        i18n::init(forced_lang, settings::get().language);
    }

    // `--bundle <folder>`: make Keyclash.app in that folder from this program (for a download).
    if let Some(dir) = args.iter().position(|a| a == "--bundle").and_then(|i| args.get(i + 1)) {
        let app = PathBuf::from(dir).join(format!("{}.app", bundle::APP_NAME));
        match bundle::make_bundle(&app) {
            Ok(()) => write_stdout(|out| writeln!(out, "{}", tr::made(&app.display()))),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }

    // `--install`: make ~/Applications/Keyclash.app from this program and open it.
    if args.iter().any(|a| a == "--install") {
        match bundle::install_and_open() {
            Ok(p) => write_stdout(|out| writeln!(out, "{}", tr::installed_and_opened(&p.display()))),
            Err(e) => {
                eprintln!("{}", tr::install_failed(&e));
                std::process::exit(1);
            }
        }
        return Ok(());
    }

    // `--layout-dump [name]`: print the key on each character key of the selected layout, or of an installed one.
    if let Some(i) = args.iter().position(|a| a == "--layout-dump") {
        let found = match args.get(i + 1) {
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
            None => eprintln!("{}", tr::layout_missing()),
        }
        return Ok(());
    }

    // Key names follow the keyboard layout. `--layout <name>` uses an installed layout for this run.
    let forced_layout = args.iter().position(|a| a == "--layout").and_then(|i| args.get(i + 1));
    layout::set(match forced_layout {
        Some(name) => layout::read_named(name),
        None => layout::read_current(),
    });

    let deep = args.iter().any(|a| a == "--deep");
    if args.iter().any(|a| a == "--mcp") {
        mcp::serve(deep);
        return Ok(());
    }

    if let Some(i) = args.iter().position(|a| a == "--tool") {
        let result = (|| {
            let name = args.get(i + 1).ok_or("Use --tool <name> '[JSON arguments]'.")?;
            if name == "help" {
                return Ok(agent::tool_specs());
            }
            if !agent::TOOL_NAMES.contains(&name.as_str()) {
                return Err(format!("Unknown tool: {name}. Use --tool help."));
            }
            let input = args.get(i + 2).filter(|s| !s.starts_with("--")).map(String::as_str).unwrap_or("{}");
            let input: serde_json::Value = serde_json::from_str(input).map_err(|e| format!("Invalid JSON arguments: {e}"))?;
            agent::Session::new(deep).call(name, &input)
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
    if let Some(path) = args.iter().position(|a| a == "--export").and_then(|i| args.get(i + 1)) {
        let r = agent::run_scan(deep);
        let md = report::markdown(&r, custom_only);
        match std::fs::write(path, md) {
            Ok(()) => write_stdout(|out| writeln!(out, "{}", tr::wrote(&path))),
            Err(e) => eprintln!("{}", tr::file_write_failed(&path, &e)),
        }
        return Ok(());
    }

    let renderer_choice = match window::renderer_choice_from_args(
        &args,
        std::env::var("KEYCLASH_RENDERER").ok().as_deref(),
    ) {
        Ok(choice) => choice,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(1);
        }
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
