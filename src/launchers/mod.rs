//! Read-only sources for launcher and automation hotkeys.

mod better_touch_tool;
mod keyboard_maestro;
mod raycast;
pub mod raycast_import;

use crate::keys::{clean_trigger, keycode_key};
use crate::model::{AppInfo, Origin, Scope, Shortcut, SourceNote, Trigger};
use std::path::Path;

pub const BTT: &str = "com.hegenberg.BetterTouchTool";
pub const BTT_SETAPP: &str = "com.hegenberg.bettertouchtool-setapp";
pub const KM: &str = "com.stairways.keyboardmaestro.editor";
pub const KM_ENGINE: &str = "com.stairways.keyboardmaestro.engine";
pub const RAYCAST: &str = "com.raycast.macos";

#[cfg(test)]
pub fn read(home: &Path, apps: &[AppInfo]) -> Vec<(Vec<Shortcut>, SourceNote)> {
    let data_dir = home.join("Library/Application Support/Keyclash");
    read_with_data_dir(home, &data_dir, apps)
}

pub fn read_with_data_dir(home: &Path, data_dir: &Path, apps: &[AppInfo]) -> Vec<(Vec<Shortcut>, SourceNote)> {
    let library = home.join("Library");
    let support = library.join("Application Support");
    let preferences = library.join("Preferences");
    let mut sources = Vec::new();
    if crate::sources::has_app(apps, KM) {
        sources.extend(keyboard_maestro::read(&support.join("Keyboard Maestro/Keyboard Maestro Macros.plist")));
    }
    if let Some(bundle) = [BTT, BTT_SETAPP].into_iter().find(|id| crate::sources::has_app(apps, id)) {
        sources.extend(better_touch_tool::read(&support.join("BetterTouchTool"), &preferences, bundle));
    }
    if crate::sources::has_app(apps, RAYCAST) {
        sources.extend(raycast::read(&preferences, &support.join(RAYCAST), data_dir));
    }
    sources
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
