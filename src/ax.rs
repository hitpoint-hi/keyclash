//! Live menus of running apps, read through the macOS Accessibility API:
//! menu bar -> menus -> items, with AXMenuItemCmdChar / Modifiers / VirtualKey / Glyph
//! fetched in one call per item (four attributes).

#![allow(non_upper_case_globals)]

use std::ffi::{c_void, CString};
use std::ptr;

type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFArrayRef = *const c_void;
type CFIndex = isize;

#[repr(C)]
struct CFArrayCallBacks {
    _private: [u8; 0],
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXValueGetTypeID() -> usize;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut c_void) -> bool;
    fn AXUIElementCopyAttributeValue(e: CFTypeRef, attr: CFStringRef, out: *mut CFTypeRef) -> i32;
    fn AXUIElementCopyMultipleAttributeValues(e: CFTypeRef, attrs: CFArrayRef, options: u32, out: *mut CFArrayRef) -> i32;
    fn AXUIElementSetMessagingTimeout(e: CFTypeRef, seconds: f32) -> i32;
    fn AXIsProcessTrustedWithOptions(options: CFTypeRef) -> bool;
    fn AXUIElementPerformAction(e: CFTypeRef, action: CFStringRef) -> i32;
    static kAXTrustedCheckOptionPrompt: CFStringRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeArrayCallBacks: CFArrayCallBacks;
    static kCFTypeDictionaryKeyCallBacks: CFArrayCallBacks;
    static kCFTypeDictionaryValueCallBacks: CFArrayCallBacks;
    static kCFBooleanTrue: CFTypeRef;
    fn CFDictionaryCreate(
        alloc: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        n: CFIndex,
        kcb: *const CFArrayCallBacks,
        vcb: *const CFArrayCallBacks,
    ) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;
    fn CFArrayGetCount(a: CFArrayRef) -> CFIndex;
    fn CFArrayGetValueAtIndex(a: CFArrayRef, i: CFIndex) -> CFTypeRef;
    fn CFArrayCreate(alloc: CFTypeRef, values: *const CFTypeRef, n: CFIndex, cb: *const CFArrayCallBacks) -> CFArrayRef;
    fn CFStringCreateWithCString(alloc: CFTypeRef, s: *const i8, enc: u32) -> CFStringRef;
    fn CFStringGetLength(s: CFStringRef) -> CFIndex;
    fn CFStringGetCString(s: CFStringRef, buf: *mut i8, size: CFIndex, enc: u32) -> bool;
    fn CFNumberGetValue(n: CFTypeRef, kind: isize, out: *mut c_void) -> bool;
}

const UTF8: u32 = 0x0800_0100;

pub fn is_trusted() -> bool {
    unsafe { AXIsProcessTrusted() }
}

/// Ask macOS for Accessibility permission. macOS shows its own dialog and adds
/// this app to Privacy & Security › Accessibility, where the person turns it on.
pub fn request_trust() -> bool {
    unsafe {
        let keys = [kAXTrustedCheckOptionPrompt];
        let values = [kCFBooleanTrue];
        let opts = Cf(CFDictionaryCreate(
            ptr::null(),
            keys.as_ptr(),
            values.as_ptr(),
            1,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        ));
        AXIsProcessTrustedWithOptions(opts.0)
    }
}

struct Cf(CFTypeRef);
impl Drop for Cf {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) }
        }
    }
}

fn cfstr(s: &str) -> Cf {
    let c = CString::new(s).unwrap();
    Cf(unsafe { CFStringCreateWithCString(ptr::null(), c.as_ptr(), UTF8) })
}

pub(crate) unsafe fn cf_string(v: CFTypeRef) -> Option<String> {
    unsafe {
        if v.is_null() || CFGetTypeID(v) != CFStringGetTypeID() {
            return None;
        }
        let len = CFStringGetLength(v);
        let cap = len * 4 + 1;
        let mut buf = vec![0i8; cap as usize];
        if !CFStringGetCString(v, buf.as_mut_ptr(), cap, UTF8) {
            return None;
        }
        let bytes: Vec<u8> = buf.iter().take_while(|&&b| b != 0).map(|&b| b as u8).collect();
        String::from_utf8(bytes).ok()
    }
}

unsafe fn to_i64(v: CFTypeRef) -> Option<i64> {
    unsafe {
        if v.is_null() || CFGetTypeID(v) != CFNumberGetTypeID() {
            return None;
        }
        let mut out: i64 = 0;
        // kCFNumberSInt64Type = 4
        CFNumberGetValue(v, 4, &mut out as *mut i64 as *mut c_void).then_some(out)
    }
}

/// Missing children are normal for leaves. A failed request can hide part of the menu.
unsafe fn read_children(e: CFTypeRef, attr: &Cf) -> Result<Option<Cf>, ()> {
    unsafe {
        let mut out: CFTypeRef = ptr::null();
        let status = AXUIElementCopyAttributeValue(e, attr.0, &mut out);
        let value = Cf(out);
        match status {
            AX_ATTRIBUTE_UNSUPPORTED | AX_NO_VALUE => Ok(None),
            0 if !out.is_null() && CFGetTypeID(out) == CFArrayGetTypeID() => Ok(Some(value)),
            _ => Err(()),
        }
    }
}

unsafe fn children(e: CFTypeRef, attr: &Cf) -> Option<Cf> {
    unsafe { read_children(e, attr).ok().flatten() }
}

#[derive(Debug, Clone)]
pub struct LiveItem {
    pub path: String,
    pub title: String,
    pub cmd_char: Option<String>,
    pub modifiers: Option<i64>,
    pub virtual_key: Option<i64>,
    pub glyph: Option<i64>,
}

pub type MenuTitles = std::collections::HashSet<String>;

pub struct MenuRead {
    /// Leaf names and full paths from an exhaustive traversal, including items without shortcuts.
    pub titles: Option<MenuTitles>,
    pub items: Vec<LiveItem>,
    /// True when the read found shortcuts and no AX failure or unexpected truncation.
    /// The expected browser menu limits do not make a read incomplete.
    pub complete: bool,
}

const AX_ATTRIBUTE_UNSUPPORTED: i32 = -25205;
const AX_NO_VALUE: i32 = -25212;
const AX_VALUE_ERROR: u32 = 5;

/// Missing shortcut attributes and leaf children are normal. Transport errors are not.
unsafe fn attribute_failed(value: CFTypeRef) -> bool {
    unsafe {
        if value.is_null() || CFGetTypeID(value) != AXValueGetTypeID() {
            return false;
        }
        let mut error: i32 = 0;
        AXValueGetValue(value, AX_VALUE_ERROR, (&mut error as *mut i32).cast())
            && !matches!(error, AX_ATTRIBUTE_UNSUPPORTED | AX_NO_VALUE)
    }
}

struct Walker {
    a_children: Cf,
    multi: Cf,
    items: Vec<LiveItem>,
    titles: MenuTitles,
    titles_truncated: bool,
    app_budget: usize,
    complete: bool,
}

const ATTRS: [&str; 6] = [
    "AXTitle",
    "AXMenuItemCmdChar",
    "AXMenuItemCmdModifiers",
    "AXMenuItemCmdVirtualKey",
    "AXMenuItemCmdGlyph",
    "AXChildren",
];

const MAX_MENU_DEPTH: usize = 5;

impl Walker {
    fn new(max_items: usize) -> Self {
        let attr_strings: Vec<Cf> = ATTRS.iter().map(|a| cfstr(a)).collect();
        let raw: Vec<CFTypeRef> = attr_strings.iter().map(|c| c.0).collect();
        let multi = Cf(unsafe { CFArrayCreate(ptr::null(), raw.as_ptr(), raw.len() as CFIndex, &kCFTypeArrayCallBacks) });
        Self { a_children: cfstr("AXChildren"), multi, items: Vec::new(), titles: MenuTitles::new(), titles_truncated: false, app_budget: max_items, complete: true }
    }

    fn finish(self) -> MenuRead {
        let titles = (self.complete && !self.titles_truncated && !self.titles.is_empty()).then_some(self.titles);
        MenuRead { complete: self.complete && !self.items.is_empty(), items: self.items, titles }
    }

    fn record_children(&mut self, result: Result<Option<Cf>, ()>) -> Option<Cf> {
        match result {
            Ok(children) => children,
            Err(()) => {
                self.complete = false;
                None
            }
        }
    }

    fn within_depth(&mut self, depth: usize, browser: bool) -> bool {
        if depth <= MAX_MENU_DEPTH {
            return true;
        }
        self.titles_truncated = true;
        if !browser {
            self.complete = false;
        }
        false
    }

    fn take_item(&mut self, menu_budget: &mut Option<usize>) -> bool {
        // An item outside the browser's per-menu budget does not need an app-wide slot.
        if *menu_budget == Some(0) {
            self.titles_truncated = true;
            return false;
        }
        if self.app_budget == 0 {
            self.complete = false;
            return false;
        }
        self.app_budget -= 1;
        if let Some(remaining) = menu_budget {
            *remaining -= 1;
        }
        true
    }

    unsafe fn walk_menu(&mut self, menu: CFTypeRef, path: &str, depth: usize, menu_budget: &mut Option<usize>) {
        unsafe {
            if !self.within_depth(depth, menu_budget.is_some()) {
                return;
            }
            let Some(kids) = self.record_children(read_children(menu, &self.a_children)) else {
                return;
            };
            let n = CFArrayGetCount(kids.0);
            for i in 0..n {
                if !self.take_item(menu_budget) {
                    return;
                }
                let item = CFArrayGetValueAtIndex(kids.0, i);
                let mut vals: CFArrayRef = ptr::null();
                let result = AXUIElementCopyMultipleAttributeValues(item, self.multi.0, 0, &mut vals);
                let vals = Cf(vals);
                if result != 0 || vals.0.is_null() || CFGetTypeID(vals.0) != CFArrayGetTypeID() || CFArrayGetCount(vals.0) != ATTRS.len() as CFIndex {
                    self.complete = false;
                    continue;
                }
                let g = |k: isize| CFArrayGetValueAtIndex(vals.0, k);
                if (0..ATTRS.len() as CFIndex).any(|index| attribute_failed(g(index))) {
                    self.complete = false;
                }
                let title = cf_string(g(0)).unwrap_or_default();
                if !title.trim().is_empty() {
                    self.titles.insert(title.trim().to_owned());
                    self.titles.insert(format!("{path} › {}", title.trim()));
                }
                let cmd_char = cf_string(g(1)).filter(|s| !s.is_empty());
                let modifiers = to_i64(g(2));
                let virtual_key = to_i64(g(3));
                let glyph = to_i64(g(4)).filter(|&x| x != 0);
                if cmd_char.is_some() || glyph.is_some() {
                    self.items.push(LiveItem {
                        path: path.to_string(),
                        title: title.clone(),
                        cmd_char,
                        modifiers,
                        virtual_key,
                        glyph,
                    });
                }
                // Submenu: AXChildren holds one AXMenu.
                let sub = g(5);
                if !sub.is_null() && CFGetTypeID(sub) == CFArrayGetTypeID() && CFArrayGetCount(sub) > 0 {
                    let child_path = if path.is_empty() { title.clone() } else { format!("{path} › {title}") };
                    let n2 = CFArrayGetCount(sub);
                    for j in 0..n2 {
                        let m = CFRetain(CFArrayGetValueAtIndex(sub, j));
                        let m = Cf(m);
                        self.walk_menu(m.0, &child_path, depth + 1, menu_budget);
                    }
                }
            }
        }
    }
}

/// Read shortcuts from a running app. A per-menu limit enables browser traversal limits.
pub fn read_app_menus(pid: i32, max_items: usize, per_menu_limit: Option<usize>) -> Option<MenuRead> {
    unsafe {
        let app = Cf(AXUIElementCreateApplication(pid));
        if app.0.is_null() {
            return None;
        }
        AXUIElementSetMessagingTimeout(app.0, 1.5);
        let menubar_attr = cfstr("AXMenuBar");
        let mut bar: CFTypeRef = ptr::null();
        if AXUIElementCopyAttributeValue(app.0, menubar_attr.0, &mut bar) != 0 || bar.is_null() {
            return None;
        }
        let bar = Cf(bar);
        let mut w = Walker::new(max_items);
        let title_attr = cfstr("AXTitle");
        let top = children(bar.0, &w.a_children)?;
        let n = CFArrayGetCount(top.0);
        // Index 0 is the Apple menu, the same in every app.
        for i in 1..n {
            let top_item = CFArrayGetValueAtIndex(top.0, i);
            let mut t: CFTypeRef = ptr::null();
            let title = if AXUIElementCopyAttributeValue(top_item, title_attr.0, &mut t) == 0 {
                let t = Cf(t);
                cf_string(t.0).unwrap_or_default()
            } else {
                w.complete = false;
                String::new()
            };
            let Some(menus) = w.record_children(read_children(top_item, &w.a_children)) else {
                continue;
            };
            // Browsers: at most `per_menu_limit` items per top-level menu.
            let mut menu_budget = per_menu_limit;
            for j in 0..CFArrayGetCount(menus.0) {
                let m = CFArrayGetValueAtIndex(menus.0, j);
                w.walk_menu(m, &title, 0, &mut menu_budget);
            }
        }
        Some(w.finish())
    }
}

/// Run a menu item of a running app, as a click on it would: walk the menu bar by titles
/// ("Edit", "Find", "Find Next…") and press the last one. False when an item is not found
/// (the menu changed since it was read) or the app refuses.
pub fn press_menu_item(pid: i32, path: &[String]) -> bool {
    if pid <= 0 || path.is_empty() {
        crate::hotkey::log(&format!("press_menu_item: invalid pid ({pid}) or empty path"));
        return false;
    }
    unsafe {
        let app = Cf(AXUIElementCreateApplication(pid));
        if app.0.is_null() {
            crate::hotkey::log(&format!("press_menu_item: AXUIElementCreateApplication({pid}) returned null"));
            return false;
        }
        AXUIElementSetMessagingTimeout(app.0, 1.5);
        let mut bar: CFTypeRef = ptr::null();
        let bar_status = AXUIElementCopyAttributeValue(app.0, cfstr("AXMenuBar").0, &mut bar);
        if bar_status != 0 || bar.is_null() {
            crate::hotkey::log(&format!("press_menu_item: pid {pid} AXMenuBar failed (status {bar_status})"));
            return false;
        }
        let bar = Cf(bar);
        let kids_attr = cfstr("AXChildren");
        let title_attr = cfstr("AXTitle");
        // The element to search in: the menu bar, then each open menu.
        let mut parent = Cf(CFRetain(bar.0));
        for (depth, want) in path.iter().enumerate() {
            let Some(kids) = children(parent.0, &kids_attr) else {
                crate::hotkey::log(&format!("press_menu_item: pid {pid} missing children at depth {depth} looking for {want:?}"));
                return false;
            };
            let mut found: Option<Cf> = None;
            // Index 0 of the menu bar is the Apple menu: the app menu is index 1 and has the app's name.
            for i in 0..CFArrayGetCount(kids.0) {
                let item = CFArrayGetValueAtIndex(kids.0, i);
                let mut t: CFTypeRef = ptr::null();
                if AXUIElementCopyAttributeValue(item, title_attr.0, &mut t) != 0 {
                    continue;
                }
                let t = Cf(t);
                if cf_string(t.0).is_some_and(|s| s.trim() == want.trim()) {
                    found = Some(Cf(CFRetain(item)));
                    break;
                }
            }
            let Some(item) = found else {
                crate::hotkey::log(&format!("press_menu_item: pid {pid} menu item {want:?} not found at depth {depth}"));
                return false;
            };
            if depth + 1 == path.len() {
                let status = AXUIElementPerformAction(item.0, cfstr("AXPress").0);
                if status != 0 {
                    crate::hotkey::log(&format!("press_menu_item: pid {pid} AXPress failed for {want:?} (status {status})"));
                    return false;
                }
                return true;
            }
            // A menu bar item or a submenu item holds one AXMenu: search in it next.
            let Some(menus) = children(item.0, &kids_attr) else {
                crate::hotkey::log(&format!("press_menu_item: pid {pid} submenu missing under {want:?}"));
                return false;
            };
            if CFArrayGetCount(menus.0) == 0 {
                crate::hotkey::log(&format!("press_menu_item: pid {pid} submenu empty under {want:?}"));
                return false;
            }
            parent = Cf(CFRetain(CFArrayGetValueAtIndex(menus.0, 0)));
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CMD, Origin, Scope, Shortcut, Trigger};
    use crate::sources::{BROWSER_MENU_LIMIT, BROWSERS, MAX_LIVE_ITEMS};

    fn walker_with_shortcut(max_items: usize) -> Walker {
        let mut walker = Walker::new(max_items);
        walker.items.push(LiveItem {
            path: "Edit".into(),
            title: "Copy".into(),
            cmd_char: Some("C".into()),
            modifiers: None,
            virtual_key: None,
            glyph: None,
        });
        walker
    }

    fn reconcile_cached_shortcut(read: MenuRead) -> Vec<Shortcut> {
        let bundle = "com.apple.Safari";
        let live = crate::sources::live_items_to_shortcuts("Safari", bundle, read.items);
        let old = Shortcut::new("Safari", "Old shortcut", Trigger::combo(CMD, "K"), Scope::App, Origin::RememberedMenu)
            .bundle(Some(bundle));
        let mut cached = vec![old];
        let observed = crate::scan::MenuObservations::new(live.iter());
        crate::scan::reconcile_menus(&mut cached, &observed, read.complete, crate::scan::is_app_menu);
        cached
    }

    #[test]
    fn browser_item_cap_keeps_read_complete_and_leaves_budget_for_other_menus() {
        let mut walker = walker_with_shortcut(201);
        let mut bookmarks = BROWSERS.contains(&"company.thebrowser.Browser").then_some(BROWSER_MENU_LIMIT);
        for _ in 0..200 {
            assert!(walker.take_item(&mut bookmarks));
        }
        assert!(!walker.take_item(&mut bookmarks));
        assert!(walker.take_item(&mut Some(BROWSER_MENU_LIMIT)));
        let read = walker.finish();
        assert!(read.complete, "the browser item cap is expected");
        assert!(reconcile_cached_shortcut(read).is_empty());
    }

    #[test]
    fn browser_depth_cap_keeps_read_complete() {
        let mut walker = walker_with_shortcut(MAX_LIVE_ITEMS);
        assert!(walker.within_depth(5, true));
        assert!(!walker.within_depth(6, true));
        assert!(walker.finish().complete, "the browser depth cap is expected");
    }

    #[test]
    fn browser_subtree_error_keeps_cached_shortcuts_unverified() {
        let mut walker = walker_with_shortcut(MAX_LIVE_ITEMS);
        assert!(walker.record_children(Err(())).is_none());
        assert!(!walker.within_depth(6, true));
        let read = walker.finish();
        assert!(!read.complete);

        let cached = reconcile_cached_shortcut(read);
        assert_eq!(cached.len(), 1);
        assert!(cached[0].retained_menu);
    }

    #[test]
    fn non_browser_subtree_error_is_incomplete() {
        let mut walker = walker_with_shortcut(MAX_LIVE_ITEMS);
        assert!(walker.record_children(Err(())).is_none());
        assert!(!walker.finish().complete);
    }

    #[test]
    fn non_browser_depth_cap_is_incomplete() {
        let mut walker = walker_with_shortcut(MAX_LIVE_ITEMS);
        assert!(!walker.within_depth(6, false));
        assert!(!walker.finish().complete);
    }

    #[test]
    fn app_wide_item_cap_is_incomplete_even_for_browsers() {
        for mut menu_budget in [None, Some(BROWSER_MENU_LIMIT)] {
            let mut walker = walker_with_shortcut(1);
            assert!(walker.take_item(&mut menu_budget));
            assert!(!walker.take_item(&mut menu_budget));
            assert!(!walker.finish().complete);
        }
    }

    #[test]
    fn browser_truncation_omits_titles_so_custom_menu_overrides_stay_visible() {
        let seed_titles = |walker: &mut Walker| {
            walker.titles.insert("Copy".into());
            walker.titles.insert("Edit › Copy".into());
        };

        // Untruncated complete read exposes titles as an exhaustive set.
        let mut complete_walker = walker_with_shortcut(MAX_LIVE_ITEMS);
        seed_titles(&mut complete_walker);
        let full_read = complete_walker.finish();
        assert!(full_read.complete);
        assert!(full_read.titles.is_some());

        // Browser per-menu item cap keeps the read complete, but must not claim exhaustive titles.
        let mut cap_walker = walker_with_shortcut(201);
        seed_titles(&mut cap_walker);
        let mut bookmarks = Some(BROWSER_MENU_LIMIT);
        for _ in 0..BROWSER_MENU_LIMIT {
            assert!(cap_walker.take_item(&mut bookmarks));
        }
        assert!(!cap_walker.take_item(&mut bookmarks));
        let cap_read = cap_walker.finish();
        assert!(cap_read.complete);
        assert!(cap_read.titles.is_none());

        // Browser depth cap keeps the read complete, and likewise must not claim exhaustive titles.
        let mut depth_walker = walker_with_shortcut(MAX_LIVE_ITEMS);
        seed_titles(&mut depth_walker);
        assert!(!depth_walker.within_depth(MAX_MENU_DEPTH + 1, true));
        let depth_read = depth_walker.finish();
        assert!(depth_read.complete);
        assert!(depth_read.titles.is_none());

        // Verify downstream observable behavior: a custom override for an item past the cap survives merge.
        let bundle = "com.apple.Safari";
        let custom_override = Shortcut::new("Safari", "Deep Bookmark", Trigger::combo(CMD, "J"), Scope::App, Origin::AppSettings)
            .bundle(Some(bundle))
            .detail("Custom menu shortcut (App Shortcuts)");
        let quick = crate::scan::ScanResult {
            shortcuts: vec![custom_override.clone()],
            ..Default::default()
        };
        let mut deep = crate::scan::ScanResult {
            live_bundles: vec![bundle.into()],
            ..Default::default()
        };
        if let Some(titles) = cap_read.titles {
            deep.menu_titles.insert(bundle.to_ascii_lowercase(), titles);
        }
        let merged = crate::scan::merge(&quick, Some(&deep));
        assert!(merged.shortcuts.iter().any(|s| s.action == custom_override.action && s.origin == Origin::AppSettings));
    }
}
