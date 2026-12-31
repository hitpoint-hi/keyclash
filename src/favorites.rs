//! Starred shortcuts: the few keys you actually want to use.
//! A star is kept per item, keyed by (app_id, title, value), in a JSON file.
//! Peek shows the starred group at the start of the list.

use crate::keys::trigger_text;
use crate::model::Shortcut;
use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

struct KeySet {
    file: &'static str,
    store: OnceLock<Mutex<HashSet<String>>>,
}

impl KeySet {
    const fn new(file: &'static str) -> Self {
        Self { file, store: OnceLock::new() }
    }

    fn path(&self) -> std::path::PathBuf {
        crate::sources::data_dir().join(self.file)
    }

    fn store(&self) -> &Mutex<HashSet<String>> {
        self.store.get_or_init(|| {
            let set = crate::sources::read_json(&self.path()).unwrap_or_default();
            Mutex::new(set)
        })
    }

    fn contains(&self, s: &Shortcut) -> bool {
        self.store().lock().map(|g| g.contains(&key(s))).unwrap_or(false)
    }

    fn toggle(&self, s: &Shortcut) {
        if let Ok(mut g) = self.store().lock() {
            let k = key(s);
            if !g.remove(&k) {
                g.insert(k);
            }
            let path = self.path();
            match serde_json::to_vec_pretty(&*g) {
                Ok(b) => {
                    if let Err(e) = crate::sources::write_atomic(&path, &b) {
                        let msg = format!("keyclash: could not save {}: {e}", path.display());
                        eprintln!("{msg}");
                        crate::hotkey::log(&msg);
                    }
                }
                Err(e) => {
                    let msg = format!("keyclash: could not encode {}: {e}", path.display());
                    eprintln!("{msg}");
                    crate::hotkey::log(&msg);
                }
            }
        }
    }

    fn len(&self) -> usize {
        self.store().lock().map(|g| g.len()).unwrap_or(0)
    }
}

static FAVORITES: KeySet = KeySet::new("favorites.json");
/// Rows the person hid from the Peek panel. Same key as a star.
static HIDDEN: KeySet = KeySet::new("hidden.json");

/// The key of a star: app id, title, keys.
pub fn key(s: &Shortcut) -> String {
    format!("{}|{}|{}", s.owner(), s.action, trigger_text(&s.trigger))
}

pub fn is_starred(s: &Shortcut) -> bool {
    FAVORITES.contains(s)
}

pub fn toggle(s: &Shortcut) {
    FAVORITES.toggle(s);
}

pub fn count() -> usize {
    FAVORITES.len()
}

// ------------------------------------------------------------ hidden rows

pub fn is_hidden(s: &Shortcut) -> bool {
    HIDDEN.contains(s)
}

pub fn toggle_hidden(s: &Shortcut) {
    HIDDEN.toggle(s);
}
