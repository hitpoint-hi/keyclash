//! Watch for a double press of the Command key anywhere on the Mac,
//! then tell the window which app was in front so the shortcuts panel can show its keys.
//!
//! The global event tap runs only for Peek or use counting. Peek can fall back to
//! polling modifier state when the tap is unavailable.

use crate::keys::{NS_COMMAND, NS_CONTROL, NS_FN, NS_OPTION, NS_SHIFT};
use std::process::Command;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

/// Longest gap between the two presses: 0.5 s, measured from the first press.
const KEY_BETWEEN_DELAY: f64 = 0.5;
/// 0.5 s: how long the second press is held
/// before the panel shows.
const KEY_HOLDING_DELAY: f64 = 0.5;
/// Poll interval of the modifier state.
const POLL: Duration = Duration::from_millis(12);
/// Wait between checks while the event tap runs and no double press is in progress.
const IDLE_WAIT: Duration = Duration::from_millis(250);

const COMBINED_SESSION_STATE: i32 = 0;
const EVENT_KEY_DOWN: u32 = 10;
const K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY: u32 = 1 << 0;
const K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS: u32 = 1 << 4;
const K_CG_NULL_WINDOW_ID: u32 = 0;
const K_CF_NUMBER_SINT32_TYPE: isize = 3;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceFlagsState(state: i32) -> u64;
    fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
    fn CGWindowListCopyWindowInfo(option: u32, relative_to_window: u32) -> *const std::ffi::c_void;
    static kCGWindowLayer: *const std::ffi::c_void;
    static kCGWindowOwnerPID: *const std::ffi::c_void;
}

fn modifier_flags() -> i64 {
    let f = unsafe { CGEventSourceFlagsState(COMBINED_SESSION_STATE) } as i64;
    f & (NS_SHIFT | NS_CONTROL | NS_OPTION | NS_COMMAND | NS_FN)
}

/// Modifier keys held right now, for highlighting in the panel.
pub fn current_mods() -> u8 {
    if desired_mask() == 0 {
        return 0;
    }
    crate::keys::mods_from_nsevent(modifier_flags())
}

fn seconds_since_key_down() -> f64 {
    unsafe { CGEventSourceSecondsSinceLastEventType(COMBINED_SESSION_STATE, EVENT_KEY_DOWN) }
}


#[derive(Clone, Debug)]
pub struct FrontApp {
    pub bundle: String,
    pub pid: i32,
    pub name: String,
    /// The app bundle on disk, for its icon. None when unknown.
    pub path: Option<String>,
}

pub enum HotkeyMsg {
    /// Command was pressed twice and released quickly: show (or hide) the panel; it stays open.
    Toggle(Option<FrontApp>),
    /// Command was pressed twice and held: show the panel while it is held.
    ShowHeld(Option<FrontApp>),
    /// All modifier keys were released after a held opening.
    ReleasedAll,
    /// Escape or another key was pressed while the panel is open. The keys, when they are a shortcut.
    KeyPressed(Option<crate::model::Trigger>),
}

/// RAII guard for owned CoreFoundation objects.
struct CfRef(*const std::ffi::c_void);

impl Drop for CfRef {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

#[derive(Clone, Default)]
struct FrontState {
    current: Option<FrontApp>,
    last_other: Option<FrontApp>,
    seq: u64,
}

fn front_state() -> &'static std::sync::Mutex<FrontState> {
    static S: std::sync::OnceLock<std::sync::Mutex<FrontState>> = std::sync::OnceLock::new();
    S.get_or_init(Default::default)
}

static WORKSPACE_OBSERVING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn record_front(app: Option<FrontApp>) {
    let mut state = front_state().lock().unwrap_or_else(|e| e.into_inner());
    state.seq = state.seq.wrapping_add(1);
    if let Some(ref f) = app {
        if counts_as_target(f) {
            state.last_other = Some(f.clone());
        }
    }
    state.current = app;
}

#[cfg(target_os = "macos")]
fn front_app_from_ns(app: &objc2_app_kit::NSRunningApplication) -> Option<FrontApp> {
    let pid: i32 = unsafe { objc2::msg_send![app, processIdentifier] };
    if pid <= 0 {
        return None;
    }
    let bundle = app.bundleIdentifier()?.to_string();
    if bundle.is_empty() {
        return None;
    }
    let name = app.localizedName().map(|n| n.to_string()).unwrap_or_default();
    let path = app
        .bundleURL()
        .and_then(|u| u.path())
        .map(|p| p.to_string())
        .filter(|p| p.ends_with(".app"));
    Some(FrontApp { bundle, pid, name, path })
}

#[cfg(target_os = "macos")]
fn running_app_by_pid(pid: i32) -> Option<objc2::rc::Retained<objc2_app_kit::NSRunningApplication>> {
    if pid <= 0 {
        return None;
    }
    unsafe {
        objc2::msg_send![
            <objc2_app_kit::NSRunningApplication as objc2::ClassType>::class(),
            runningApplicationWithProcessIdentifier: pid
        ]
    }
}

#[cfg(target_os = "macos")]
fn front_app_live() -> Option<FrontApp> {
    objc2::rc::autoreleasepool(|_| {
        let app = objc2_app_kit::NSWorkspace::sharedWorkspace().frontmostApplication()?;
        front_app_from_ns(&app)
    })
}

#[cfg(not(target_os = "macos"))]
fn front_app_live() -> Option<FrontApp> {
    None
}

/// Main-thread observer for `NSWorkspaceDidActivateApplicationNotification`.
/// Keeps `current_front` and `last_other` up to date on every app switch without polling.
#[cfg(target_os = "macos")]
pub struct WorkspaceObserver {
    observer: objc2::rc::Retained<objc2::runtime::AnyObject>,
}

#[cfg(target_os = "macos")]
impl WorkspaceObserver {
    pub fn start() -> Option<Self> {
        use objc2_app_kit::{
            NSRunningApplication, NSWorkspace, NSWorkspaceApplicationKey,
            NSWorkspaceDidActivateApplicationNotification,
        };
        use objc2_foundation::NSNotification;
        use std::ptr::NonNull;

        objc2::MainThreadMarker::new()?;
        objc2::rc::autoreleasepool(|_| {
            let workspace = NSWorkspace::sharedWorkspace();
            let initial = workspace.frontmostApplication().and_then(|a| front_app_from_ns(&a));
            record_front(initial);
            let block = block2::RcBlock::new(move |note: NonNull<NSNotification>| {
                objc2::rc::autoreleasepool(|_| {
                    let note = unsafe { note.as_ref() };
                    let front = match note
                        .userInfo()
                        .and_then(|info| unsafe { info.objectForKey(NSWorkspaceApplicationKey) })
                        .and_then(|obj| obj.downcast::<NSRunningApplication>().ok())
                    {
                        Some(app) => front_app_from_ns(&app),
                        None => front_app_live(),
                    };
                    record_front(front);
                });
            });
            let center = workspace.notificationCenter();
            let raw = unsafe {
                center.addObserverForName_object_queue_usingBlock(
                    Some(NSWorkspaceDidActivateApplicationNotification),
                    None,
                    None,
                    &block,
                )
            };
            let observer = unsafe { objc2::rc::Retained::cast_unchecked::<objc2::runtime::AnyObject>(raw) };
            WORKSPACE_OBSERVING.store(true, std::sync::atomic::Ordering::Release);
            Some(Self { observer })
        })
    }
}

#[cfg(target_os = "macos")]
impl Drop for WorkspaceObserver {
    fn drop(&mut self) {
        WORKSPACE_OBSERVING.store(false, std::sync::atomic::Ordering::Release);
        {
            let mut state = front_state().lock().unwrap_or_else(|e| e.into_inner());
            state.seq = state.seq.wrapping_add(1);
            state.current = None;
        }
        objc2::rc::autoreleasepool(|_| {
            let center = objc2_app_kit::NSWorkspace::sharedWorkspace().notificationCenter();
            unsafe { center.removeObserver(&self.observer) };
        });
    }
}

/// The app in front, from the `NSWorkspace` activation observer (with live `NSWorkspace` fallback).
pub fn front_app() -> Option<FrontApp> {
    if WORKSPACE_OBSERVING.load(std::sync::atomic::Ordering::Acquire) {
        let state = front_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(app) = state.current.clone() {
            return Some(app);
        }
    }
    front_app_live()
}

/// An open app by its bundle id, from `NSRunningApplication`. None when it is not open.
pub fn running_app(bundle: &str) -> Option<FrontApp> {
    if bundle.is_empty() {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        objc2::rc::autoreleasepool(|_| {
            let id = objc2_foundation::NSString::from_str(bundle);
            let list = objc2_app_kit::NSRunningApplication::runningApplicationsWithBundleIdentifier(&id);
            list.iter().find_map(|app| front_app_from_ns(&app))
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// The bundle identifier of a running process via `NSRunningApplication`, or None.
pub(crate) fn bundle_of_pid(pid: i32) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        if pid <= 0 {
            return None;
        }
        objc2::rc::autoreleasepool(|_| {
            let app = running_app_by_pid(pid)?;
            let bundle = app.bundleIdentifier()?.to_string();
            (!bundle.is_empty()).then_some(bundle)
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = pid;
        None
    }
}

fn is_self(app: &FrontApp) -> bool {
    app.pid == std::process::id() as i32 || app.bundle == crate::bundle::BUNDLE_ID
}

pub fn should_return_focus(origin: &FrontApp) -> bool {
    !is_self(origin)
}

/// The front app counts unless it is this app or on the ignore list
/// (SystemUIServer, Control Center, Notification Center, Spotlight, … — sources::IGNORED);
/// otherwise the last app that counted is kept.
fn counts_as_target(app: &FrontApp) -> bool {
    !is_self(app) && !crate::sources::IGNORED.contains(&app.bundle.as_str())
}

/// When this app becomes active itself, it gives focus back to the other active app.
pub fn give_focus_back(app: &FrontApp) {
    if front_app_live().is_some_and(|f| is_self(&f)) {
        if let Err(e) = Command::new("/usr/bin/open").args(["-b", &app.bundle]).spawn() {
            log(&format!("give_focus_back: could not activate {}: {e}", app.bundle));
        }
    }
}

/// The key code that types `key` (the reverse of `keys::keycode_key`).
fn keycode_for(key: &str) -> Option<u16> {
    (0..128).find(|&c| crate::keys::keycode_key(c).as_deref() == Some(key)).map(|c| c as u16)
}

/// Send the keys of a shortcut, as if they were pressed. With a pid, only that app gets them;
/// without one, they go through the system, so a system-wide hotkey of another tool runs.
/// The use counter does not count them. Needs the Accessibility permission. False when the keys
/// cannot be typed (a modifier-only trigger, or a key with no key code).
pub fn post_keys(t: &crate::model::Trigger, pid: Option<i32>) -> bool {
    if !crate::ax::is_trusted() {
        log("post_keys: Accessibility permission not granted");
        return false;
    }
    let crate::model::Trigger::Combo { mods, key } = t else { return false };
    let Some(code) = keycode_for(key) else { return false };
    let flags = crate::keys::mods_to_nsevent(*mods) as u64;
    for down in [true, false] {
        unsafe {
            let e = CGEventCreateKeyboardEvent(std::ptr::null(), code, down);
            if e.is_null() {
                return false;
            }
            CGEventSetFlags(e, flags);
            CGEventSetIntegerValueField(e, FIELD_USER_DATA, OWN_EVENT);
            match pid {
                Some(p) if p > 0 => CGEventPostToPid(p, e),
                _ => CGEventPost(0, e),
            }
            CFRelease(e);
        }
    }
    true
}

#[cfg(test)]
std::thread_local! {
    static TEST_LOG_SINK: std::cell::RefCell<Option<Vec<String>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) struct TestLogGuard;

#[cfg(test)]
impl Drop for TestLogGuard {
    fn drop(&mut self) {
        TEST_LOG_SINK.with(|cell| *cell.borrow_mut() = None);
    }
}

#[cfg(test)]
pub(crate) fn capture_test_logs() -> TestLogGuard {
    TEST_LOG_SINK.with(|cell| *cell.borrow_mut() = Some(Vec::new()));
    TestLogGuard
}

#[cfg(test)]
pub(crate) fn take_test_logs() -> Vec<String> {
    TEST_LOG_SINK.with(|cell| cell.borrow_mut().as_mut().map(std::mem::take).unwrap_or_default())
}

/// One line in the data folder, hotkey.log (kept short).
pub fn log(msg: &str) {
    #[cfg(test)]
    {
        let captured = TEST_LOG_SINK.with(|cell| {
            if let Some(buf) = cell.borrow_mut().as_mut() {
                buf.push(msg.to_owned());
                true
            } else {
                false
            }
        });
        if captured {
            return;
        }
        // Never write to the user's real profile directory from unit tests when un-isolated.
        if std::env::var_os("KEYCLASH_DATA_DIR").is_none_or(|v| v.is_empty()) {
            return;
        }
    }
    use std::io::Write;
    let p = crate::sources::data_dir().join("hotkey.log");
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if std::fs::metadata(&p).map(|m| m.len() > 200_000).unwrap_or(false) {
        let _ = std::fs::remove_file(&p);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = writeln!(f, "{} {msg}", crate::sources::now_secs());
    }
}

/// Log every modifier change (set by the file `debug-keys` next to the log).
static DEBUG_KEYS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ListenerState {
    Off,
    Waiting,
    NeedsAccessibility,
    InputMonitoringDenied,
    Listening,
}

static LISTENER: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(ListenerState::Off as u8);

pub fn listener_state() -> ListenerState {
    if desired_mask() == 0 {
        return ListenerState::Off;
    }
    use std::sync::atomic::Ordering::Acquire;
    match LISTENER.load(Acquire) {
        n if n == ListenerState::Listening as u8 => ListenerState::Listening,
        n if n == ListenerState::NeedsAccessibility as u8 => ListenerState::NeedsAccessibility,
        n if n == ListenerState::InputMonitoringDenied as u8 => ListenerState::InputMonitoringDenied,
        _ => ListenerState::Waiting,
    }
}

pub(crate) fn mark_listener_off() {
    use std::sync::atomic::Ordering::Release;
    LISTENER.store(ListenerState::Off as u8, Release);
}

fn set_listener_state(state: ListenerState, ctx: &eframe::egui::Context) {
    use std::sync::atomic::Ordering::AcqRel;
    if LISTENER.swap(state as u8, AcqRel) != state as u8 {
        log(match state {
            ListenerState::Off => "event tap off",
            ListenerState::Waiting => "event tap waiting",
            ListenerState::NeedsAccessibility => "event tap needs Accessibility",
            ListenerState::InputMonitoringDenied => "event tap unavailable; check Input Monitoring",
            ListenerState::Listening => "event tap running",
        });
        ctx.request_repaint();
    }
}

/// What the tap (or the poll) saw.
enum Obs {
    Flags(i64, Instant),
    /// A key press, with the shortcut it makes (None for plain typing).
    KeyDown(Option<crate::model::Trigger>),
    /// A mouse button went down. Only the event type is read: not the place, not the button.
    Click,
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventTapCreate(
        tap: u32,
        place: u32,
        options: u32,
        mask: u64,
        callback: extern "C" fn(*const std::ffi::c_void, u32, *const std::ffi::c_void, *mut std::ffi::c_void) -> *const std::ffi::c_void,
        user: *mut std::ffi::c_void,
    ) -> *const std::ffi::c_void;
    fn CGEventTapEnable(tap: *const std::ffi::c_void, enable: bool);
    fn CGEventGetFlags(event: *const std::ffi::c_void) -> u64;
    fn CGEventGetIntegerValueField(event: *const std::ffi::c_void, field: u32) -> i64;
    fn CGEventSetIntegerValueField(event: *const std::ffi::c_void, field: u32, value: i64);
    fn CGEventCreateKeyboardEvent(source: *const std::ffi::c_void, key: u16, down: bool) -> *const std::ffi::c_void;
    fn CGEventSetFlags(event: *const std::ffi::c_void, flags: u64);
    fn CGEventPostToPid(pid: i32, event: *const std::ffi::c_void);
    fn CGEventPost(tap: u32, event: *const std::ffi::c_void);
    /// True when macOS lets this app read key events (Input Monitoring).
    fn CGPreflightListenEventAccess() -> bool;
}

/// True when macOS gives key events to this app's listener: the app has the Accessibility permission.
///
/// The tap is the standard type, not listen-only. A listen-only tap makes macOS ask for a second
/// permission (Input Monitoring). When that request is refused, macOS keeps a "denied" record, and then
/// no tap of this app gets key events, also with Accessibility on (seen on macOS 27 on 2026-11-09;
/// `tccutil reset ListenEvent <app id>` removes the record). So the app asks for one permission only,
/// and the callback gives each event back unchanged.
fn may_listen() -> bool {
    crate::ax::is_trusted()
}

/// `CGEventField` numbers: the key is a repeat of a held key, the key code, the process the key goes to.
const FIELD_AUTOREPEAT: u32 = 8;
const FIELD_KEYCODE: u32 = 9;
const FIELD_TARGET_PID: u32 = 40;
/// `kCGEventSourceUserData`: Keyclash marks the keys it sends itself, so the use counter skips them.
const FIELD_USER_DATA: u32 = 42;
const OWN_EVENT: i64 = 0x6B63_6C73; // "kcls"

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFRunLoopDefaultMode: *const std::ffi::c_void;
    fn CFMachPortCreateRunLoopSource(alloc: *const std::ffi::c_void, port: *const std::ffi::c_void, order: isize) -> *const std::ffi::c_void;
    fn CFRunLoopGetCurrent() -> *const std::ffi::c_void;
    fn CFRunLoopAddSource(rl: *const std::ffi::c_void, source: *const std::ffi::c_void, mode: *const std::ffi::c_void);
    fn CFRunLoopRemoveSource(rl: *const std::ffi::c_void, source: *const std::ffi::c_void, mode: *const std::ffi::c_void);
    fn CFRunLoopRunInMode(mode: *const std::ffi::c_void, seconds: f64, return_after_source: bool) -> i32;
    fn CFMachPortInvalidate(port: *const std::ffi::c_void);
    fn CFRelease(cf: *const std::ffi::c_void);
    fn CFArrayGetCount(array: *const std::ffi::c_void) -> isize;
    fn CFArrayGetValueAtIndex(array: *const std::ffi::c_void, idx: isize) -> *const std::ffi::c_void;
    fn CFDictionaryGetValue(dict: *const std::ffi::c_void, key: *const std::ffi::c_void) -> *const std::ffi::c_void;
    fn CFNumberGetValue(number: *const std::ffi::c_void, the_type: isize, value_ptr: *mut std::ffi::c_void) -> bool;
    fn CFGetTypeID(cf: *const std::ffi::c_void) -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFDictionaryGetTypeID() -> usize;
}

/// Modifier changes are relevant to Peek gestures.
const EVENT_FLAGS_CHANGED: u32 = 12;
/// Mouse-down events (left, right, other) tell a ⌘-click from a press of ⌘ alone.
const EVENT_LEFT_MOUSE_DOWN: u32 = 1;
const EVENT_RIGHT_MOUSE_DOWN: u32 = 3;
const EVENT_OTHER_MOUSE_DOWN: u32 = 25;
const TAP_MASK: u64 = (1 << EVENT_KEY_DOWN)
    | (1 << EVENT_FLAGS_CHANGED)
    | (1 << EVENT_LEFT_MOUSE_DOWN)
    | (1 << EVENT_RIGHT_MOUSE_DOWN)
    | (1 << EVENT_OTHER_MOUSE_DOWN);
fn input_tap_mask(peek: bool, count: bool) -> u64 {
    if peek { TAP_MASK } else if count { 1 << EVENT_KEY_DOWN } else { 0 }
}

fn desired_mask() -> u64 {
    input_tap_mask(crate::settings::panel_flag() != 0, crate::usage::listener_enabled())
}

const SESSION_TAP: u32 = 1;
const TAP_DISABLED_BY_TIMEOUT: u32 = 0xFFFF_FFFE;
const TAP_DISABLED_BY_USER: u32 = 0xFFFF_FFFF;

struct TapContext {
    tx: std::sync::mpsc::Sender<Obs>,
    port: *const std::ffi::c_void,
}
/// Events that the tap got since the app started: key presses, modifier changes. For the log.
static KEY_EVENTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static FLAG_EVENTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

extern "C" fn tap_callback(
    _proxy: *const std::ffi::c_void,
    etype: u32,
    event: *const std::ffi::c_void,
    user: *mut std::ffi::c_void,
) -> *const std::ffi::c_void {
    let tap = unsafe { &*(user as *const TapContext) };
    let peek = crate::settings::panel_flag() != 0;
    let count = crate::usage::listener_enabled();
    if !peek && !count {
        return event;
    }
    match etype {
        EVENT_FLAGS_CHANGED if peek => {
            FLAG_EVENTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let f = unsafe { CGEventGetFlags(event) } as i64;
            let _ = tap.tx.send(Obs::Flags(f & (NS_SHIFT | NS_CONTROL | NS_OPTION | NS_COMMAND | NS_FN), Instant::now()));
        }
        EVENT_KEY_DOWN => {
            KEY_EVENTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let (code, flags) = unsafe { (CGEventGetIntegerValueField(event, FIELD_KEYCODE), CGEventGetFlags(event) as i64) };
            if count {
                let own = unsafe { CGEventGetIntegerValueField(event, FIELD_USER_DATA) } == OWN_EVENT;
                if !own && unsafe { CGEventGetIntegerValueField(event, FIELD_AUTOREPEAT) } == 0 {
                    let pid = unsafe { CGEventGetIntegerValueField(event, FIELD_TARGET_PID) };
                    crate::usage::key_down(code, flags, pid as i32);
                }
            }
            if peek {
                let _ = tap.tx.send(Obs::KeyDown(crate::usage::trigger_of(code, flags)));
            }
        }
        EVENT_LEFT_MOUSE_DOWN | EVENT_RIGHT_MOUSE_DOWN | EVENT_OTHER_MOUSE_DOWN if peek => {
            let _ = tap.tx.send(Obs::Click);
        }
        TAP_DISABLED_BY_TIMEOUT | TAP_DISABLED_BY_USER => {
            log(if etype == TAP_DISABLED_BY_TIMEOUT {
                "event tap disabled by timeout; re-enabling"
            } else {
                "event tap disabled by user input; re-enabling"
            });
            unsafe { CGEventTapEnable(tap.port, true) };
        }
        _ => {}
    }
    // Give every event back unchanged.
    event
}

/// Reconcile the event tap with the enabled features. Poll settings without observing input
/// when no tap is needed. A finite run-loop slice lets this thread release the port on edits.
fn start_tap(tx: std::sync::mpsc::Sender<Obs>, ctx: eframe::egui::Context) {
    std::thread::spawn(move || {
        let mut tap = TapContext { tx, port: std::ptr::null() };
        let mut attempted_mask = 0;
        let mut retry_at = Instant::now();
        loop {
            let mask = desired_mask();
            if mask == 0 {
                attempted_mask = 0;
                set_listener_state(ListenerState::Off, &ctx);
                std::thread::sleep(IDLE_WAIT);
                continue;
            }
            if mask == attempted_mask && Instant::now() < retry_at {
                std::thread::sleep(IDLE_WAIT);
                continue;
            }
            attempted_mask = mask;
            if !may_listen() {
                set_listener_state(ListenerState::NeedsAccessibility, &ctx);
            } else {
                set_listener_state(ListenerState::Waiting, &ctx);
                // A standard tap can work with Accessibility alone. Preflight only helps
                // explain a failed attempt, because it checks the separate listen permission.
                if unsafe { run_tap(&mut tap, mask, &ctx) } {
                    attempted_mask = 0;
                    continue;
                }
                let state = if !may_listen() {
                    ListenerState::NeedsAccessibility
                } else if !unsafe { CGPreflightListenEventAccess() } {
                    ListenerState::InputMonitoringDenied
                } else {
                    ListenerState::Waiting
                };
                set_listener_state(state, &ctx);
            }
            retry_at = Instant::now() + Duration::from_secs(3);
            if desired_mask() != mask {
                attempted_mask = 0;
            }
        }
    });
}

/// True if the installed tap ran until the settings or Accessibility changed.
unsafe fn run_tap(tap: &mut TapContext, mask: u64, ctx: &eframe::egui::Context) -> bool {
    unsafe {
        let user: *mut TapContext = tap;
        let port = CGEventTapCreate(SESSION_TAP, 0, 0, mask, tap_callback, user.cast());
        if port.is_null() {
            return false;
        }
        let source = CFMachPortCreateRunLoopSource(std::ptr::null(), port, 0);
        if !source.is_null() {
            (*user).port = port;
            let run_loop = CFRunLoopGetCurrent();
            CFRunLoopAddSource(run_loop, source, kCFRunLoopDefaultMode);
            CGEventTapEnable(port, true);
            set_listener_state(ListenerState::Listening, ctx);
            while desired_mask() == mask && may_listen() {
                CFRunLoopRunInMode(kCFRunLoopDefaultMode, IDLE_WAIT.as_secs_f64(), false);
            }
            CGEventTapEnable(port, false);
            CFRunLoopRemoveSource(run_loop, source, kCFRunLoopDefaultMode);
            CFRelease(source);
            let state = if desired_mask() == 0 { ListenerState::Off } else { ListenerState::Waiting };
            set_listener_state(state, ctx);
        }
        CFMachPortInvalidate(port);
        CFRelease(port);
        (*user).port = std::ptr::null();
        !source.is_null()
    }
}

/// The last app in front that is not Keyclash.
pub fn last_other_app() -> Option<FrontApp> {
    front_state().lock().unwrap_or_else(|e| e.into_inner()).last_other.clone()
}

fn target_app_with(
    observing: bool,
    live_front: impl FnOnce() -> Option<FrontApp>,
    visible_fallback: impl FnOnce() -> Option<FrontApp>,
) -> Option<FrontApp> {
    let before_seq = {
        let state = front_state().lock().unwrap_or_else(|e| e.into_inner());
        if observing {
            if let Some(ref cur) = state.current {
                if counts_as_target(cur) {
                    return Some(cur.clone());
                }
                if let Some(ref last) = state.last_other {
                    return Some(last.clone());
                }
            }
        }
        state.seq
    };
    if let Some(f) = live_front().filter(counts_as_target) {
        let mut state = front_state().lock().unwrap_or_else(|e| e.into_inner());
        if state.seq == before_seq {
            state.last_other = Some(f.clone());
            state.current = Some(f.clone());
            state.seq = state.seq.wrapping_add(1);
            return Some(f);
        }
        if let Some(ref cur) = state.current {
            if counts_as_target(cur) {
                return Some(cur.clone());
            }
        }
        if let Some(ref last) = state.last_other {
            return Some(last.clone());
        }
        return Some(f);
    }
    let fallback_seq = {
        let state = front_state().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref last) = state.last_other {
            return Some(last.clone());
        }
        state.seq
    };
    // Nothing recorded yet (Keyclash was in front since it started): take the app behind it.
    let f = visible_fallback()?;
    let mut state = front_state().lock().unwrap_or_else(|e| e.into_inner());
    if state.seq == fallback_seq && state.last_other.is_none() {
        state.last_other = Some(f.clone());
        state.seq = state.seq.wrapping_add(1);
        return Some(f);
    }
    state.last_other.clone().or(Some(f))
}

/// The app the panel is for: the app in front now,
/// or the last app that counted when Keyclash or an ignored app is in front.
pub fn target_app() -> Option<FrontApp> {
    target_app_with(
        WORKSPACE_OBSERVING.load(std::sync::atomic::Ordering::Acquire),
        front_app_live,
        first_visible_target,
    )
}

#[cfg(target_os = "macos")]
fn cf_dict_i32(dict: *const std::ffi::c_void, key: *const std::ffi::c_void) -> Option<i32> {
    if dict.is_null() || key.is_null() {
        return None;
    }
    let val = unsafe { CFDictionaryGetValue(dict, key) };
    if val.is_null() || unsafe { CFGetTypeID(val) != CFNumberGetTypeID() } {
        return None;
    }
    let mut out: i32 = 0;
    let ok = unsafe { CFNumberGetValue(val, K_CF_NUMBER_SINT32_TYPE, (&mut out as *mut i32).cast()) };
    ok.then_some(out)
}

/// The frontmost visible app that counts as a target, using on-screen layer-0 windows
/// from CoreGraphics with a regular unhidden `NSWorkspace` running-apps fallback.
fn first_visible_target() -> Option<FrontApp> {
    #[cfg(target_os = "macos")]
    {
        objc2::rc::autoreleasepool(|_| {
            let list = CfRef(unsafe {
                CGWindowListCopyWindowInfo(
                    K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS,
                    K_CG_NULL_WINDOW_ID,
                )
            });
            if !list.0.is_null() {
                let count = unsafe { CFArrayGetCount(list.0) };
                let dict_type = unsafe { CFDictionaryGetTypeID() };
                let mut seen_pids = std::collections::HashSet::new();
                for i in 0..count {
                    let entry = unsafe { CFArrayGetValueAtIndex(list.0, i) };
                    if entry.is_null() || unsafe { CFGetTypeID(entry) != dict_type } {
                        continue;
                    }
                    let layer = cf_dict_i32(entry, unsafe { kCGWindowLayer });
                    if layer != Some(0) {
                        continue;
                    }
                    let Some(pid) = cf_dict_i32(entry, unsafe { kCGWindowOwnerPID }) else { continue };
                    if pid <= 0 || !seen_pids.insert(pid) {
                        continue;
                    }
                    if let Some(app) = running_app_by_pid(pid).and_then(|a| front_app_from_ns(&a)).filter(counts_as_target) {
                        return Some(app);
                    }
                }
            }
            let running = objc2_app_kit::NSWorkspace::sharedWorkspace().runningApplications();
            running.iter().find_map(|app| {
                if app.activationPolicy() != objc2_app_kit::NSApplicationActivationPolicy::Regular || app.isHidden() {
                    return None;
                }
                front_app_from_ns(&app).filter(counts_as_target)
            })
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// Start the watcher. `panel_open` tells it to also report key presses.
pub fn start(tx: Sender<HotkeyMsg>, ctx: eframe::egui::Context, panel_open: std::sync::Arc<std::sync::atomic::AtomicBool>) {
    DEBUG_KEYS.store(
        crate::sources::data_dir().join("debug-keys").exists(),
        std::sync::atomic::Ordering::Relaxed,
    );
    crate::usage::start();
    let (otx, orx) = std::sync::mpsc::channel::<Obs>();
    start_tap(otx, ctx.clone());
    std::thread::spawn(move || {
        let mut det = Detector::default();
        let trigger_file = crate::sources::data_dir().join("open-panel");
        let mut keydown_mark = 0.0;
        // `pressed`: the keys were pressed (not the test hook), so the use counter gets ⌘ ⌘.
        let send = |a: Action, pressed: bool| {
            // Letting go of the keys needs no app; opening the panel reads the app in front right now.
            let front = if a == Action::ReleasedAll { None } else { target_app() };
            if let (true, Some(mods)) = (pressed && a != Action::ReleasedAll, crate::settings::get().panel_key.mods()) {
                crate::usage::trigger_pressed(crate::model::Trigger::ModTap { mods, taps: 2 }, front.as_ref().map(|f| f.bundle.clone()));
            }
            match a {
                Action::Toggle => {
                    log(&format!("double press: toggle panel for {:?}", front.as_ref().map(|f| f.bundle.clone())));
                    let _ = tx.send(HotkeyMsg::Toggle(front));
                }
                Action::ShowHeld => {
                    log(&format!("double press held: show panel for {:?}", front.as_ref().map(|f| f.bundle.clone())));
                    let _ = tx.send(HotkeyMsg::ShowHeld(front));
                }
                Action::ReleasedAll => {
                    let _ = tx.send(HotkeyMsg::ReleasedAll);
                }
            }
            ctx.request_repaint();
        };
        let mut hook_checked = Instant::now();
        let mut seen_events = (0u64, 0u64);
        loop {
            // The panel key from the settings (the person can change it while the app runs).
            let panel_key = crate::settings::panel_flag();
            let key_changed = panel_key != det.key;
            if key_changed {
                while orx.try_recv().is_ok() {}
                if std::mem::take(&mut det.held_open) {
                    send(Action::ReleasedAll, false);
                }
                keydown_mark = 0.0;
            }
            det.set_key(panel_key);
            let mut observations = Vec::new();
            if panel_key == 0 {
                std::thread::sleep(IDLE_WAIT);
            } else if listener_state() == ListenerState::Listening {
                // The tap wakes this thread on every key event. Without one, the only timed work is
                // the hold delay after a second press; otherwise sleep longer.
                let wait = if det.waiting_for_hold() { POLL } else { IDLE_WAIT };
                if let Ok(observation) = orx.recv_timeout(wait) {
                    observations.push(observation);
                    observations.extend(orx.try_iter());
                }
            } else {
                std::thread::sleep(POLL);
                while orx.try_recv().is_ok() {}
                let flags = modifier_flags();
                let since_key = seconds_since_key_down();
                let key_down = since_key < keydown_mark - 0.001 || since_key < POLL.as_secs_f64();
                observations = det.poll_sample(flags, key_down, Instant::now());
                keydown_mark = since_key;
            }
            det.replay(observations, |action| send(action, true), |keys| {
                if panel_open.load(std::sync::atomic::Ordering::Relaxed) {
                    let _ = tx.send(HotkeyMsg::KeyPressed(keys));
                    ctx.request_repaint();
                }
            });
            if let Some(a) = det.tick(Instant::now()) {
                send(a, true);
            }
            // Test hook: the file `open-panel` next to the log acts like ⌘ ⌘ (it is removed at once).
            if hook_checked.elapsed() >= IDLE_WAIT {
                hook_checked = Instant::now();
                if DEBUG_KEYS.load(std::sync::atomic::Ordering::Relaxed) {
                    let now = (KEY_EVENTS.load(std::sync::atomic::Ordering::Relaxed), FLAG_EVENTS.load(std::sync::atomic::Ordering::Relaxed));
                    if now != seen_events {
                        seen_events = now;
                        log(&format!("tap events so far: {} key presses, {} modifier changes; counter on {}", now.0, now.1, crate::usage::counting() && !crate::usage::paused()));
                    }
                }
                if trigger_file.exists() && std::fs::remove_file(&trigger_file).is_ok() {
                    send(Action::Toggle, false);
                }
            }
        }
    });
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Action {
    Toggle,
    ShowHeld,
    ReleasedAll,
}

/// The double-press rule on its own, so it can be tested without a keyboard.
struct Detector {
    pub flags: i64,
    /// The NSEvent flag of the modifier key that opens the panel. 0: no key opens it.
    pub key: i64,
    was_cmd_only: bool,
    was_any: bool,
    first_press: Option<Instant>,
    second_press: Option<Instant>,
    held_open: bool,
}

impl Default for Detector {
    fn default() -> Self {
        Detector { flags: 0, key: NS_COMMAND, was_cmd_only: false, was_any: false, first_press: None, second_press: None, held_open: false }
    }
}

impl Detector {
    fn poll_sample(&mut self, flags: i64, key_down: bool, now: Instant) -> Vec<Obs> {
        let mut observations = Vec::new();
        if flags != self.flags {
            observations.push(Obs::Flags(flags, now));
        }
        if key_down {
            // A poll cannot order events in one sample. Cancel before replaying a release.
            self.key_pressed();
            observations.push(Obs::KeyDown(None));
        }
        observations
    }

    fn replay(
        &mut self,
        observations: Vec<Obs>,
        mut send: impl FnMut(Action),
        mut key: impl FnMut(Option<crate::model::Trigger>),
    ) {
        for observation in observations {
            match observation {
                Obs::Flags(flags, at) => {
                    if DEBUG_KEYS.load(std::sync::atomic::Ordering::Relaxed) {
                        log(&format!("flags {flags:#x}"));
                    }
                    self.flags(flags, at).into_iter().for_each(&mut send);
                }
                Obs::Click => self.key_pressed(),
                Obs::KeyDown(trigger) => {
                    self.key_pressed();
                    key(trigger);
                }
            }
        }
    }

    /// Use another panel key. A press sequence that is in progress stops.
    pub fn set_key(&mut self, key: i64) {
        if key != self.key {
            self.key = key;
            self.first_press = None;
            self.second_press = None;
            self.was_cmd_only = false;
        }
    }

    /// True between the second press and the hold delay: `tick` must run soon.
    pub fn waiting_for_hold(&self) -> bool {
        self.second_press.is_some()
    }

    /// A non-modifier key: not a clean double press.
    pub fn key_pressed(&mut self) {
        self.first_press = None;
        self.second_press = None;
    }

    /// The modifier state changed to `f` at `now`.
    pub fn flags(&mut self, f: i64, now: Instant) -> Vec<Action> {
        let mut out = Vec::new();
        self.flags = f;
        let cmd_only = self.key != 0 && f == self.key;
        let any = f != 0;
        // The panel key pressed down by itself (edge).
        if cmd_only && !self.was_cmd_only && !self.was_any {
            match self.first_press {
                Some(t) if now.duration_since(t).as_secs_f64() <= KEY_BETWEEN_DELAY => {
                    self.first_press = None;
                    self.second_press = Some(now);
                }
                _ => self.first_press = Some(now),
            }
        }
        // Second press let go early: open and stay.
        if let Some(t) = self.second_press {
            if !cmd_only {
                self.second_press = None;
                if !any && now.duration_since(t).as_secs_f64() < KEY_HOLDING_DELAY {
                    out.push(Action::Toggle);
                }
            }
        }
        if self.held_open && !any {
            self.held_open = false;
            out.push(Action::ReleasedAll);
        }
        if any && !cmd_only {
            self.first_press = None;
        }
        self.was_cmd_only = cmd_only;
        self.was_any = any;
        out
    }

    /// Time passes: second press held long enough shows the panel while held.
    pub fn tick(&mut self, now: Instant) -> Option<Action> {
        let t = self.second_press?;
        if self.key != 0 && self.flags == self.key && now.duration_since(t).as_secs_f64() >= KEY_HOLDING_DELAY {
            self.second_press = None;
            self.held_open = true;
            return Some(Action::ShowHeld);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_and_release_in_the_same_poll_cancel_pending_peek() {
        let mut detector = Detector::default();
        let now = Instant::now();
        detector.flags(NS_COMMAND, now);
        detector.flags(0, now);
        detector.flags(NS_COMMAND, now);
        let observations = detector.poll_sample(0, true, now);
        detector.replay(observations, |action| panic!("unexpected action: {action:?}"), |_| {});
    }

    #[test]
    fn queued_shortcuts_do_not_toggle_peek() {
        let mut detector = Detector::default();
        let mut actions = Vec::new();
        let flag = |flags| Obs::Flags(flags, Instant::now());
        detector.replay(vec![
            flag(NS_COMMAND), Obs::KeyDown(None), flag(0),
            flag(NS_COMMAND), Obs::KeyDown(None), flag(0),
        ], |action| actions.push(action), |_| {});
        assert!(actions.is_empty(), "{actions:?}");

        detector.replay(vec![flag(NS_COMMAND), flag(0), flag(NS_COMMAND), flag(0)],
            |action| actions.push(action), |_| {});
        assert_eq!(actions, [Action::Toggle]);
    }


    #[test]
    fn listener_observes_only_events_for_enabled_features() {
        assert_eq!(input_tap_mask(false, false), 0);
        assert_eq!(input_tap_mask(false, true), 1 << EVENT_KEY_DOWN);
        assert_eq!(input_tap_mask(true, false), TAP_MASK);
        assert_eq!(input_tap_mask(true, true), TAP_MASK);
    }

    #[test]
    fn closing_peek_opened_from_keyclash_keeps_keyclash_active() {
        let origin = FrontApp { bundle: crate::bundle::BUNDLE_ID.into(), pid: 1234, name: "Keyclash".into(), path: None };
        assert!(!should_return_focus(&origin), "Closing Peek must not switch away from the Keyclash window that opened it");
    }

    #[test]
    fn closing_peek_can_return_to_the_external_app_that_opened_it() {
        let origin = FrontApp { bundle: "com.apple.Safari".into(), pid: std::process::id() as i32 + 1, name: "Safari".into(), path: None };
        assert!(should_return_focus(&origin));
    }

    #[test]
    fn native_running_app_and_pid_lookups_guard_invalid_inputs() {
        assert!(running_app("").is_none());
        assert!(running_app("com.example.definitely-not-running-keyclash-test").is_none());
        assert!(bundle_of_pid(0).is_none());
        assert!(bundle_of_pid(-1).is_none());
        assert!(running_app_by_pid(0).is_none());
        assert!(running_app_by_pid(-42).is_none());
    }

    struct FrontStateTestGuard {
        _lock: std::sync::MutexGuard<'static, ()>,
        saved_state: FrontState,
        saved_observing: bool,
    }

    impl FrontStateTestGuard {
        fn lock() -> Self {
            static TEST_LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
            let lock = TEST_LOCK
                .get_or_init(|| std::sync::Mutex::new(()))
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let saved_state = front_state().lock().unwrap_or_else(|e| e.into_inner()).clone();
            let saved_observing = WORKSPACE_OBSERVING.load(std::sync::atomic::Ordering::Acquire);
            Self { _lock: lock, saved_state, saved_observing }
        }
    }

    impl Drop for FrontStateTestGuard {
        fn drop(&mut self) {
            WORKSPACE_OBSERVING.store(self.saved_observing, std::sync::atomic::Ordering::Release);
            *front_state().lock().unwrap_or_else(|e| e.into_inner()) = self.saved_state.clone();
        }
    }

    #[test]
    fn record_front_tracks_current_front_and_skips_ignored_for_last_other() {
        let _guard = FrontStateTestGuard::lock();
        let target = FrontApp {
            bundle: "com.apple.Safari".into(),
            pid: std::process::id() as i32 + 100,
            name: "Safari".into(),
            path: Some("/Applications/Safari.app".into()),
        };
        let ignored = FrontApp {
            bundle: crate::sources::IGNORED[0].into(),
            pid: std::process::id() as i32 + 101,
            name: "SystemUIServer".into(),
            path: None,
        };
        let own = FrontApp {
            bundle: crate::bundle::BUNDLE_ID.into(),
            pid: std::process::id() as i32,
            name: "Keyclash".into(),
            path: None,
        };

        record_front(Some(target.clone()));
        assert_eq!(front_state().lock().unwrap_or_else(|e| e.into_inner()).current.as_ref().map(|a| a.bundle.as_str()), Some("com.apple.Safari"));
        assert_eq!(last_other_app().as_ref().map(|a| a.bundle.as_str()), Some("com.apple.Safari"));

        record_front(Some(ignored));
        assert_eq!(front_state().lock().unwrap_or_else(|e| e.into_inner()).current.as_ref().map(|a| a.bundle.as_str()), Some(crate::sources::IGNORED[0]));
        assert_eq!(last_other_app().as_ref().map(|a| a.bundle.as_str()), Some("com.apple.Safari"));

        record_front(Some(own));
        assert_eq!(front_state().lock().unwrap_or_else(|e| e.into_inner()).current.as_ref().map(|a| a.bundle.as_str()), Some(crate::bundle::BUNDLE_ID));
        assert_eq!(last_other_app().as_ref().map(|a| a.bundle.as_str()), Some("com.apple.Safari"));

        // Unrepresentable activation (e.g., an unbundled binary) clears `current` while preserving `last_other`.
        record_front(None);
        assert!(front_state().lock().unwrap_or_else(|e| e.into_inner()).current.is_none());
        assert_eq!(last_other_app().as_ref().map(|a| a.bundle.as_str()), Some("com.apple.Safari"));
        assert_eq!(target_app_with(true, || None, || None).as_ref().map(|a| a.bundle.as_str()), Some("com.apple.Safari"));
    }

    #[test]
    fn front_state_never_overwrites_newer_activation_under_concurrency() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Barrier};

        let _guard = FrontStateTestGuard::lock();
        WORKSPACE_OBSERVING.store(true, Ordering::Release);
        let mk = |n: u32| FrontApp {
            bundle: format!("com.example.app.{n}"),
            pid: std::process::id() as i32 + 1000 + n as i32,
            name: format!("App {n}"),
            path: None,
        };

        // 1. Deterministic seq-guard test: a slow fallback lookup started before a newer activation
        //    must not overwrite the newer `last_other` or `current`.
        record_front(Some(mk(1)));
        let chosen = target_app_with(
            false,
            || {
                // Newer activation arrives while the live lookup is in flight.
                record_front(Some(mk(2)));
                Some(mk(1))
            },
            || None,
        );
        assert_eq!(chosen.as_ref().map(|a| a.bundle.as_str()), Some("com.example.app.2"));
        assert_eq!(last_other_app().as_ref().map(|a| a.bundle.as_str()), Some("com.example.app.2"));
        assert_eq!(
            front_state().lock().unwrap_or_else(|e| e.into_inner()).current.as_ref().map(|a| a.bundle.as_str()),
            Some("com.example.app.2"),
        );

        // 1b. Deterministic seq-guard test for `visible_fallback`: if a real activation arrives
        //     while `first_visible_target()` is running, the fallback must not overwrite it.
        {
            let mut st = front_state().lock().unwrap_or_else(|e| e.into_inner());
            st.current = None;
            st.last_other = None;
            st.seq = st.seq.wrapping_add(1);
        }
        let chosen_vis = target_app_with(
            false,
            || None,
            || {
                record_front(Some(mk(3)));
                Some(mk(1))
            },
        );
        assert_eq!(chosen_vis.as_ref().map(|a| a.bundle.as_str()), Some("com.example.app.3"));
        assert_eq!(last_other_app().as_ref().map(|a| a.bundle.as_str()), Some("com.example.app.3"));

        // 2. Concurrent stress test: writer advances monotonic app ids while concurrent readers call
        //    `target_app_with` (both observing and non-observing fallback) and `front_app`.
        //    `last_other` must remain monotonically non-decreasing (never reverted to an older app).
        record_front(Some(mk(0)));
        let done = Arc::new(AtomicBool::new(false));
        let start = Arc::new(Barrier::new(4));
        let parse_id = |b: &str| b.strip_prefix("com.example.app.").and_then(|s| s.parse::<u32>().ok());

        std::thread::scope(|sc| {
            let done_w = Arc::clone(&done);
            let start_w = Arc::clone(&start);
            sc.spawn(move || {
                start_w.wait();
                for i in 1..=5_000u32 {
                    if i % 7 == 0 {
                        record_front(None);
                    } else if i % 5 == 0 {
                        record_front(Some(FrontApp {
                            bundle: crate::bundle::BUNDLE_ID.into(),
                            pid: std::process::id() as i32,
                            name: "Keyclash".into(),
                            path: None,
                        }));
                    } else {
                        record_front(Some(mk(i)));
                    }
                }
                done_w.store(true, Ordering::Release);
            });

            // Observing reader verifying monotonic `last_other` and atomic `target_app_with`.
            let done_r1 = Arc::clone(&done);
            let start_r1 = Arc::clone(&start);
            sc.spawn(move || {
                start_r1.wait();
                let mut max_seen = 0u32;
                while !done_r1.load(Ordering::Acquire) {
                    if let Some(t) = target_app_with(true, || None, || None) {
                        if let Some(id) = parse_id(&t.bundle) {
                            assert!(id >= max_seen, "target_app regressed from {max_seen} to {id}");
                            max_seen = id;
                        }
                    }
                    if let Some(f) = front_app() {
                        let _ = f.bundle;
                    }
                }
            });

            // Slow live-fallback contender: captures current snapshot, yields so newer activations
            // race ahead, then tries to return the older snapshot through `target_app_with(false)`.
            let done_r2 = Arc::clone(&done);
            let start_r2 = Arc::clone(&start);
            sc.spawn(move || {
                start_r2.wait();
                while !done_r2.load(Ordering::Acquire) {
                    let _ = target_app_with(
                        false,
                        || {
                            let snap = front_state().lock().unwrap_or_else(|e| e.into_inner()).current.clone();
                            std::thread::yield_now();
                            snap
                        },
                        || None,
                    );
                }
            });

            // Monotonic `last_other_app` observer.
            let done_r3 = Arc::clone(&done);
            let start_r3 = Arc::clone(&start);
            sc.spawn(move || {
                start_r3.wait();
                let mut max_seen = 0u32;
                while !done_r3.load(Ordering::Acquire) {
                    if let Some(last) = last_other_app() {
                        let id = parse_id(&last.bundle).expect("last_other should be a target app");
                        assert!(id >= max_seen, "last_other regressed from {max_seen} to {id}");
                        max_seen = id;
                    }
                }
            });
        });

        // Final `last_other` must be the last monotonic target written (4999).
        assert_eq!(last_other_app().as_ref().map(|a| a.bundle.as_str()), Some("com.example.app.4999"));
    }

    #[test]
    fn native_macos_queries_succeed_without_panicking() {
        let _guard = FrontStateTestGuard::lock();
        // Finder is normally running in a macOS GUI session; in headless CI it may not be.
        if let Some(finder) = running_app("com.apple.finder") {
            assert_eq!(finder.bundle, "com.apple.finder");
            assert!(finder.pid > 0);
            assert_eq!(bundle_of_pid(finder.pid).as_deref(), Some("com.apple.finder"));
        }
        // Exercise front_app() and first_visible_target() live paths cleanly.
        let _ = front_app();
        if let Some(vis) = first_visible_target() {
            assert!(vis.pid > 0);
            assert!(!vis.bundle.is_empty());
            assert!(counts_as_target(&vis));
        }
    }

    fn at(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    #[test]
    fn quick_double_tap_toggles() {
        let t0 = Instant::now();
        let mut d = Detector::default();
        assert!(d.flags(NS_COMMAND, at(t0, 0)).is_empty());
        assert!(d.flags(0, at(t0, 80)).is_empty());
        assert!(d.flags(NS_COMMAND, at(t0, 200)).is_empty());
        assert_eq!(d.flags(0, at(t0, 280)), vec![Action::Toggle]);
    }

    #[test]
    fn a_click_inside_a_double_press_is_not_peek() {
        // Two ⌘-clicks: press, click, let go, two times.
        let t0 = Instant::now();
        let mut d = Detector::default();
        let mut out = Vec::new();
        out.extend(d.flags(NS_COMMAND, at(t0, 0)));
        d.key_pressed();
        out.extend(d.flags(0, at(t0, 80)));
        out.extend(d.flags(NS_COMMAND, at(t0, 200)));
        d.key_pressed();
        out.extend(d.flags(0, at(t0, 280)));
        assert!(out.is_empty(), "{out:?}");
        // A click only in the second press also stops it.
        let mut d = Detector::default();
        d.flags(NS_COMMAND, at(t0, 1000));
        d.flags(0, at(t0, 1080));
        d.flags(NS_COMMAND, at(t0, 1200));
        d.key_pressed();
        assert!(d.flags(0, at(t0, 1280)).is_empty());
    }

    #[test]
    fn double_press_and_hold_shows_then_hides() {
        let t0 = Instant::now();
        let mut d = Detector::default();
        d.flags(NS_COMMAND, at(t0, 0));
        d.flags(0, at(t0, 80));
        d.flags(NS_COMMAND, at(t0, 200));
        assert_eq!(d.tick(at(t0, 400)), None);
        assert_eq!(d.tick(at(t0, 720)), Some(Action::ShowHeld));
        assert_eq!(d.flags(0, at(t0, 900)), vec![Action::ReleasedAll]);
    }

    #[test]
    fn the_panel_key_from_the_settings_is_used() {
        let t0 = Instant::now();
        // Option is the panel key: Option twice opens the panel, Command twice does not.
        let mut d = Detector::default();
        d.set_key(NS_OPTION);
        d.flags(NS_OPTION, at(t0, 0));
        d.flags(0, at(t0, 80));
        d.flags(NS_OPTION, at(t0, 200));
        assert_eq!(d.flags(0, at(t0, 280)), vec![Action::Toggle]);
        d.flags(NS_COMMAND, at(t0, 1000));
        d.flags(0, at(t0, 1080));
        d.flags(NS_COMMAND, at(t0, 1200));
        assert!(d.flags(0, at(t0, 1280)).is_empty());
        // The panel key is off: no key opens the panel, also when it is held.
        let mut d = Detector::default();
        d.set_key(0);
        d.flags(NS_COMMAND, at(t0, 0));
        d.flags(0, at(t0, 80));
        d.flags(NS_COMMAND, at(t0, 200));
        assert_eq!(d.tick(at(t0, 900)), None);
        assert!(d.flags(0, at(t0, 950)).is_empty());
    }

    #[test]
    fn slow_presses_or_other_keys_do_nothing() {
        let t0 = Instant::now();
        let mut d = Detector::default();
        d.flags(NS_COMMAND, at(t0, 0));
        d.flags(0, at(t0, 80));
        d.flags(NS_COMMAND, at(t0, 700));
        assert!(d.flags(0, at(t0, 760)).is_empty());
        // ⌘C typed twice is not a double press.
        let mut d = Detector::default();
        d.flags(NS_COMMAND, at(t0, 0));
        d.key_pressed();
        d.flags(0, at(t0, 80));
        d.flags(NS_COMMAND, at(t0, 200));
        assert!(d.flags(0, at(t0, 260)).is_empty());
    }

    #[test]
    fn releasing_another_modifier_while_holding_panel_key_does_not_open_peek() {
        let t0 = Instant::now();
        // Releasing Shift while still holding Command, then tapping Command once, is not a double-tap.
        let mut d = Detector::default();
        assert!(d.flags(NS_COMMAND | NS_SHIFT, at(t0, 0)).is_empty());
        assert!(d.flags(NS_COMMAND, at(t0, 60)).is_empty());
        assert!(d.flags(0, at(t0, 120)).is_empty());
        assert!(d.flags(NS_COMMAND, at(t0, 220)).is_empty());
        assert!(d.flags(0, at(t0, 280)).is_empty());

        // Doing ⌘+⇧ -> release ⇧ -> release ⌘ twice in quick succession must not toggle Peek.
        let mut d = Detector::default();
        assert!(d.flags(NS_COMMAND | NS_SHIFT, at(t0, 0)).is_empty());
        assert!(d.flags(NS_COMMAND, at(t0, 50)).is_empty());
        assert!(d.flags(0, at(t0, 100)).is_empty());
        assert!(d.flags(NS_COMMAND | NS_SHIFT, at(t0, 160)).is_empty());
        assert!(d.flags(NS_COMMAND, at(t0, 210)).is_empty());
        assert!(d.flags(0, at(t0, 260)).is_empty());

        // Holding ⌘ after releasing ⇧ from ⌘+⇧ must not trigger ShowHeld either.
        let mut d = Detector::default();
        assert!(d.flags(NS_COMMAND | NS_SHIFT, at(t0, 0)).is_empty());
        assert!(d.flags(NS_COMMAND, at(t0, 50)).is_empty());
        assert!(d.flags(0, at(t0, 100)).is_empty());
        assert!(d.flags(NS_COMMAND | NS_SHIFT, at(t0, 160)).is_empty());
        assert!(d.flags(NS_COMMAND, at(t0, 210)).is_empty());
        assert_eq!(d.tick(at(t0, 800)), None);
        assert!(d.flags(0, at(t0, 850)).is_empty());

        // A genuine clean double-tap after that still toggles Peek.
        assert!(d.flags(NS_COMMAND, at(t0, 1000)).is_empty());
        assert!(d.flags(0, at(t0, 1060)).is_empty());
        assert!(d.flags(NS_COMMAND, at(t0, 1180)).is_empty());
        assert_eq!(d.flags(0, at(t0, 1240)), vec![Action::Toggle]);
    }
}
