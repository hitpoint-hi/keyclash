//! Read-only sources for launcher and automation hotkeys.

mod better_touch_tool;
mod keyboard_maestro;
mod raycast;

use crate::keys::{clean_trigger, keycode_key};
use crate::model::{Origin, Scope, Shortcut, SourceNote, Trigger};
use std::path::Path;

pub const BTT: &str = "com.hegenberg.BetterTouchTool";
pub const KM: &str = "com.stairways.keyboardmaestro.editor";
pub const RAYCAST: &str = "com.raycast.macos";

pub fn read(home: &Path) -> Vec<(Vec<Shortcut>, SourceNote)> {
    let library = home.join("Library");
    let support = library.join("Application Support");
    let preferences = library.join("Preferences");
    [
        keyboard_maestro::read(&support.join("Keyboard Maestro/Keyboard Maestro Macros.plist")),
        better_touch_tool::read(
            &support.join("BetterTouchTool"),
            &preferences.join(format!("{BTT}.plist")),
        ),
        raycast::read(
            &preferences.join(format!("{RAYCAST}.plist")),
            &support.join(RAYCAST),
        ),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn keys(code: i64, mods: u8) -> Option<Trigger> {
    let key = keycode_key(code)?;
    Some(clean_trigger(mods, key))
}

fn row(app: &str, bundle: &str, action: &str, trigger: Trigger, path: &Path) -> Shortcut {
    Shortcut::new(app, action, trigger, Scope::Global, Origin::AppSettings)
        .bundle(Some(bundle))
        .detail(path.display().to_string())
}

fn result(
    name: &str,
    rows: Vec<Shortcut>,
    status: impl Into<String>,
    ok: bool,
) -> (Vec<Shortcut>, SourceNote) {
    let count = rows.len();
    (rows, SourceNote { name: name.into(), count, status: status.into(), ok })
}

#[cfg(test)]
mod tests;
