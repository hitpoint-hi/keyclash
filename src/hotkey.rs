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
/// How often the app in front is recorded as the fallback target.
const FRONT_APP_CHECK: Duration = Duration::from_secs(2);

const COMBINED_SESSION_STATE: i32 = 0;
const EVENT_KEY_DOWN: u32 = 10;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceFlagsState(state: i32) -> u64;
    fn CGEventSourceSecondsSinceLastEventType(state: i32, event_type: u32) -> f64;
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

/// The app in front, from `lsappinfo` (no permission needed).
pub fn front_app() -> Option<FrontApp> {
    let asn = Command::new("/usr/bin/lsappinfo").arg("front").output().ok()?;
    let asn = String::from_utf8_lossy(&asn.stdout).trim().to_string();
    if asn.is_empty() {
        return None;
    }
    let info = Command::new("/usr/bin/lsappinfo")
        .args(["info", &asn])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&info.stdout);
    parse_lsappinfo(&text)
}

/// An open app by its id, from `lsappinfo` (no permission needed). None when it is not open.
pub fn running_app(bundle: &str) -> Option<FrontApp> {
    let info = Command::new("/usr/bin/lsappinfo").args(["info", bundle]).output().ok()?;
    parse_lsappinfo(&String::from_utf8_lossy(&info.stdout))
}

/// `lsappinfo info` text: `"Safari" ASN:… (in front)`, `bundleID="com.apple.Safari"`, `pid = 69062 …`.
fn parse_lsappinfo(text: &str) -> Option<FrontApp> {
    let after = |key: &str| text.find(key).map(|i| &text[i + key.len()..]);
    let bundle = after("bundleID=\"").and_then(|r| r.split('"').next()).map(String::from);
    let pid = after("pid = ").and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next()).and_then(|d| d.parse().ok());
    let name = text.trim_start().strip_prefix('"').and_then(|r| r.split('"').next()).map(String::from);
    let path = after("bundle path=\"").and_then(|r| r.split('"').next()).filter(|p| p.ends_with(".app")).map(String::from);
    Some(FrontApp { bundle: bundle?, pid: pid?, name: name.unwrap_or_default(), path })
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
    if front_app().is_some_and(|f| is_self(&f)) {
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

fn last_other() -> &'static std::sync::Mutex<Option<FrontApp>> {
    static L: std::sync::OnceLock<std::sync::Mutex<Option<FrontApp>>> = std::sync::OnceLock::new();
    L.get_or_init(Default::default)
}

/// The last app in front that is not Keyclash.
pub fn last_other_app() -> Option<FrontApp> {
    last_other().lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The app the panel is for: the app in front now,
/// or the last app that counted when Keyclash or an ignored app is in front.
pub fn target_app() -> Option<FrontApp> {
    match front_app() {
        Some(f) if counts_as_target(&f) => {
            *last_other().lock().unwrap_or_else(|e| e.into_inner()) = Some(f.clone());
            Some(f)
        }
        _ => last_other_app().or_else(|| {
            // Nothing recorded yet (Keyclash was in front since it started): take the app behind it.
            let f = first_visible_target()?;
            *last_other().lock().unwrap_or_else(|e| e.into_inner()) = Some(f.clone());
            Some(f)
        }),
    }
}

/// `lsappinfo visibleProcessList` text, front to back: `ASN:0x0-0x19019-"Google_Chrome": ASN:…`.
fn visible_asns(text: &str) -> Vec<String> {
    text.split_whitespace()
        .filter(|t| t.starts_with("ASN:"))
        .filter_map(|t| t.split("-\"").next())
        .map(|a| format!("{a}:"))
        .collect()
}

/// The frontmost visible app that counts as a target. It walks the running
/// apps in the same way when the app in front is ignored.
fn first_visible_target() -> Option<FrontApp> {
    let out = Command::new("/usr/bin/lsappinfo").arg("visibleProcessList").output().ok()?;
    for asn in visible_asns(&String::from_utf8_lossy(&out.stdout)).into_iter().take(8) {
        let Ok(info) = Command::new("/usr/bin/lsappinfo").args(["info", &asn]).output() else { continue };
        if let Some(f) = parse_lsappinfo(&String::from_utf8_lossy(&info.stdout)).filter(counts_as_target) {
            return Some(f);
        }
    }
    None
}

/// Start the watcher. `panel_open` tells it to also report key presses.
pub fn start(tx: Sender<HotkeyMsg>, ctx: eframe::egui::Context, panel_open: std::sync::Arc<std::sync::atomic::AtomicBool>) {
    // The last app in front that counts, kept for when Keyclash itself (or Spotlight…) is in front.
    // The app in front is also read at the moment of ⌘ ⌘ (`target_app`), so this slow check is only the fallback.
    std::thread::spawn(move || loop {
        if let Some(f) = front_app() {
            if counts_as_target(&f) {
                *last_other().lock().unwrap_or_else(|e| e.into_inner()) = Some(f);
            }
        }
        std::thread::sleep(FRONT_APP_CHECK);
    });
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
    fn reads_lsappinfo() {
        let t = "\"Safari\" ASN:0x0-0x38e58e2: (in front) \n    bundleID=\"com.apple.Safari\"\n    bundle path=\"/Applications/Safari.app\"\n    pid = 69062 type=\"Foreground\"\n";
        let f = parse_lsappinfo(t).unwrap();
        assert_eq!((f.bundle.as_str(), f.pid, f.name.as_str()), ("com.apple.Safari", 69062, "Safari"));
    }
    #[test]
    fn reads_visible_process_list() {
        let t = "ASN:0x0-0x19019-\"Google_Chrome\": ASN:0x0-0x3f12f0f-\"Shortcut_Atlas\": ASN:0x0-0x2589587-\"T3_Code_(Nightly)\": ";
        assert_eq!(visible_asns(t), vec!["ASN:0x0-0x19019:", "ASN:0x0-0x3f12f0f:", "ASN:0x0-0x2589587:"]);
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
