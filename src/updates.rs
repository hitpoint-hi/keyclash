//! Read the public release manifest off the UI thread. All check preferences stay on this Mac.

use crate::settings::{self, Settings};
use eframe::egui;
use serde::Deserialize;
use std::fmt;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MANIFEST_URL: &str = "https://keyclash.app/version.json";
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const CASKROOMS: [&str; 2] = ["/opt/homebrew/Caskroom/keyclash", "/usr/local/Caskroom/keyclash"];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(try_from = "String")]
pub struct Version([u32; 3]);

impl Version {
    fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('.');
        let mut version = [0; 3];
        for part in &mut version {
            let digits = parts.next()?;
            if !digits.bytes().all(|digit| digit.is_ascii_digit())
                || (digits.len() > 1 && digits.starts_with('0'))
            {
                return None;
            }
            *part = digits.parse().ok()?;
        }
        parts.next().is_none().then_some(Self(version))
    }
}

impl TryFrom<String> for Version {
    type Error = &'static str;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        Self::parse(&text).ok_or("expected a stable X.Y.Z release")
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch] = self.0;
        write!(f, "{major}.{minor}.{patch}")
    }
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    pub version: Version,
    pub dmg_url: String,
    pub release_notes_url: String,
    #[serde(default)]
    highlights: Vec<String>,
}

impl Manifest {
    pub fn short_highlight(&self) -> Option<&str> {
        self.highlights.first().map(|s| s.trim()).filter(|s| {
            !s.is_empty() && s.chars().count() <= 80 && !s.chars().any(char::is_control)
        })
    }

    pub fn download_label(&self) -> String {
        let path = self.dmg_url.split(['?', '#']).next().unwrap_or_default();
        let suffix = if path.ends_with(".dmg") { " DMG" } else { "" };
        if crate::i18n::is_zh() {
            format!("下载 v{}{suffix}", self.version)
        } else {
            format!("Download v{}{suffix}", self.version)
        }
    }
}

fn trusted_url(text: &str) -> bool {
    const SITE: &str = "https://keyclash.app/";
    const RELEASES: &str = "https://github.com/hitpoint-hi/keyclash/releases/";
    if text.chars().any(|c| c.is_whitespace() || c.is_control() || c == '\\') {
        return false;
    }
    // Check the canonical URL too: a dot segment can leave the official releases path.
    let Ok(url) = url::Url::parse(text) else { return false };
    if text.starts_with(SITE) && url.as_str().starts_with(SITE) {
        return true;
    }
    // Keep path separators literal so the server and the browser agree on the release directory.
    let path = url.path().to_ascii_lowercase();
    text.starts_with(RELEASES) && url.as_str().starts_with(RELEASES)
        && !path.contains("%2f") && !path.contains("%5c")
}

pub fn parse_manifest(json: &[u8]) -> Result<Manifest, ()> {
    let manifest: Manifest = serde_json::from_slice(json).map_err(|_| ())?;
    if !trusted_url(&manifest.dmg_url) || !trusted_url(&manifest.release_notes_url) {
        return Err(());
    }
    Ok(manifest)
}

type CheckResult = Result<Option<Manifest>, ()>;

fn newer_release(json: &[u8], installed: Version) -> CheckResult {
    let manifest = parse_manifest(json)?;
    Ok((manifest.version > installed).then_some(manifest))
}

fn fetch_latest() -> CheckResult {
    let installed = Version::parse(crate::bundle::VERSION).ok_or(())?;
    let output = Command::new("/usr/bin/curl")
        .args([
            "-q", "--fail", "--silent", "--proto", "=https", "--connect-timeout", "4",
            "--max-time", "4", "--max-filesize", "65536", "--user-agent", "Keyclash", MANIFEST_URL,
        ])
        .output()
        .map_err(|_| ())?;
    if !output.status.success() {
        return Err(());
    }
    newer_release(&output.stdout, installed)
}

fn app_bundle(exe: &Path) -> Option<&Path> {
    let bundle = exe.parent()?.parent()?.parent()?;
    (bundle.extension()? == "app" && exe.parent()? == bundle.join("Contents/MacOS")).then_some(bundle)
}

pub fn is_dev_build(exe: &Path, debug_build: bool) -> bool {
    debug_build || app_bundle(exe).is_none()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallMethod {
    Homebrew,
    Direct,
}

impl InstallMethod {
    fn detect(exe: &Path, resolved: &Path, is_dir: impl Fn(&Path) -> bool) -> Self {
        let bundles = [app_bundle(exe), app_bundle(resolved)];
        for root in CASKROOMS.map(Path::new) {
            if bundles.iter().flatten().any(|bundle| bundle.starts_with(root))
                || (bundles.contains(&Some(Path::new("/Applications/Keyclash.app"))) && is_dir(root))
            {
                return Self::Homebrew;
            }
        }
        Self::Direct
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Check {
    Automatic,
    Manual,
}

fn next_check(kind: Check, settings: &Settings, dev_build: bool, now: u64) -> Option<Duration> {
    if kind == Check::Manual {
        return Some(Duration::ZERO);
    }
    if dev_build || !settings.automatic_update_checks {
        return None;
    }
    let elapsed = settings.last_update_check_unix.and_then(|last| now.checked_sub(last));
    Some(elapsed.map_or(Duration::ZERO, |s| CHECK_INTERVAL.saturating_sub(Duration::from_secs(s))))
}

#[derive(Debug, PartialEq, Eq)]
pub enum Status {
    Idle,
    Checking(Check),
    Current,
    Available(Manifest, Check),
    Failed,
}

pub struct Checker {
    pub status: Status,
    pub install_method: InstallMethod,
    dev_build: bool,
    pending: Option<mpsc::Receiver<CheckResult>>,
}

impl Default for Checker {
    fn default() -> Self {
        let exe = std::env::current_exe().unwrap_or_default();
        let resolved = exe.canonicalize().unwrap_or_else(|_| exe.clone());
        Self {
            status: Status::Idle,
            install_method: InstallMethod::detect(&exe, &resolved, Path::is_dir),
            dev_build: is_dev_build(&resolved, cfg!(debug_assertions)),
            pending: None,
        }
    }
}

impl Checker {
    pub fn banner(&self, settings: &Settings) -> Option<&Manifest> {
        let Status::Available(release, kind) = &self.status else { return None };
        if *kind == Check::Automatic && (self.dev_build || !settings.automatic_update_checks) {
            return None;
        }
        (settings.dismissed_update.as_deref() != Some(&release.version.to_string())).then_some(release)
    }

    pub fn check(&mut self, kind: Check, ctx: &egui::Context, settings_window: egui::ViewportId) {
        if let Status::Checking(source) = &mut self.status {
            // Share an in-flight request with an explicit check, including its error feedback.
            if kind == Check::Manual {
                *source = Check::Manual;
            }
            return;
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        let Some(wait) = next_check(kind, &settings::get(), self.dev_build, now) else { return };
        if !wait.is_zero() {
            // Mac sleep can pause the repaint timer while the wall clock advances.
            ctx.request_repaint_after(wait.min(Duration::from_secs(15 * 60)));
            return;
        }
        // Persist the attempt before dispatch so quitting or going offline doesn't cause a retry loop.
        settings::update(|s| s.last_update_check_unix = Some(now));
        let (send, receive) = mpsc::channel();
        let egui_ctx = ctx.clone();
        let worker = std::thread::Builder::new().name("release check".into()).spawn(move || {
            let _ = send.send(fetch_latest());
            egui_ctx.request_repaint_of(egui::ViewportId::ROOT);
            egui_ctx.request_repaint_of(settings_window);
        });
        if worker.is_ok() {
            self.pending = Some(receive);
            self.status = Status::Checking(kind);
        } else {
            self.finish(kind, Err(()));
        }
        ctx.request_repaint_of(egui::ViewportId::ROOT);
        ctx.request_repaint_of(settings_window);
    }

    pub fn receive(&mut self) {
        let (Some(pending), Status::Checking(kind)) = (&self.pending, &self.status) else { return };
        let result = match pending.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err(()),
        };
        self.pending = None;
        self.finish(*kind, result);
    }

    fn finish(&mut self, kind: Check, result: CheckResult) {
        self.status = match result {
            Ok(Some(release)) => Status::Available(release, kind),
            Ok(None) => Status::Current,
            Err(()) if kind == Check::Manual => Status::Failed,
            Err(()) => Status::Idle,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture(version: &str) -> serde_json::Value {
        json!({
            "version": version,
            "dmg_url": "https://keyclash.app/Keyclash.zip",
            "release_notes_url": "https://github.com/hitpoint-hi/keyclash/releases/tag/v0.1.6"
        })
    }

    #[test]
    fn compares_stable_release_numbers_numerically() {
        for (installed, remote, newer) in [
            ("0.1.5", "0.1.6", true), ("0.1.5", "0.1.5", false),
            ("0.1.5", "0.1.4", false), ("0.1.9", "0.1.10", true),
        ] {
            let json = fixture(remote).to_string();
            let found = newer_release(json.as_bytes(), Version::parse(installed).unwrap()).unwrap();
            assert_eq!(found.is_some(), newer);
        }
        for invalid in ["", "v0.1.6", "0.1", "0.1.6.1", "0.1.6-beta", "0.1.6+build",
                        "0.01.6", "00.1.6", "0.1.06", "+1.0.0", "1..0", " 0.1.6"] {
            assert!(parse_manifest(fixture(invalid).to_string().as_bytes()).is_err(), "{invalid}");
        }
    }

    #[test]
    fn checked_in_manifest_links_to_its_versioned_archive_and_release() {
        let manifest = parse_manifest(include_bytes!("../site/version.json")).unwrap();
        let version = manifest.version;
        let releases = "https://github.com/hitpoint-hi/keyclash/releases";
        assert_eq!(manifest.dmg_url, format!("{releases}/download/v{version}/Keyclash-{version}.zip"));
        assert_eq!(manifest.release_notes_url, format!("{releases}/tag/v{version}"));
    }

    #[test]
    fn validates_both_links_before_exposing_a_manifest() {
        for field in ["dmg_url", "release_notes_url"] {
            for url in [
                "http://keyclash.app/file", "file:///Applications/file", "https://example.com/file",
                "https://keyclash.app.evil.test/file", "https://keyclash.app@evil.test/file",
                "https://github.com/hitpoint-hi/keyclash/releases.evil/file",
                "https://github.com/hitpoint-hi/keyclash/releases/../../../elsewhere",
                "https://github.com/hitpoint-hi/keyclash/releases/%2e%2e/issues",
                "https://github.com/hitpoint-hi/keyclash/releases/..%2Fissues",
                "https://keyclash.app/a b", "https://keyclash.app/a\nb", "https://keyclash.app/a\0b",
                "https://keyclash.app/\\unexpected",
            ] {
                let mut value = fixture("0.1.6");
                value[field] = json!(url);
                assert!(parse_manifest(value.to_string().as_bytes()).is_err(), "{field}: {url}");
            }
        }
        assert!(parse_manifest(b"{broken").is_err());
        assert!(parse_manifest(br#"{"version":"0.1.6"}"#).is_err());
    }

    #[test]
    fn only_shows_a_short_single_line_highlight_if_supplied() {
        let mut value = fixture("0.1.6");
        let read = |v: &serde_json::Value| parse_manifest(v.to_string().as_bytes()).unwrap();
        assert_eq!(read(&value).short_highlight(), None);
        for highlights in [json!([]), json!(["  "]), json!(["new\nfeature"]), json!(["a".repeat(81)])] {
            value["highlights"] = highlights;
            assert_eq!(read(&value).short_highlight(), None);
        }
        value["highlights"] = json!([" New shortcuts ", "Another change"]);
        assert_eq!(read(&value).short_highlight(), Some("New shortcuts"));
    }

    #[test]
    fn uses_the_saved_attempt_time_across_restarts_and_manual_checks_bypass_it() {
        let mut settings: Settings = serde_json::from_str("{}").unwrap();
        let day = CHECK_INTERVAL.as_secs();
        assert_eq!(next_check(Check::Automatic, &settings, false, day), Some(Duration::ZERO));
        settings.last_update_check_unix = Some(day);
        let restored: Settings = serde_json::from_slice(&serde_json::to_vec(&settings).unwrap()).unwrap();
        for (now, wait) in [(day, day), (2 * day - 1, 1), (2 * day, 0), (3 * day, 0), (day - 1, 0)] {
            assert_eq!(next_check(Check::Automatic, &restored, false, now), Some(Duration::from_secs(wait)));
            assert_eq!(next_check(Check::Manual, &restored, false, now), Some(Duration::ZERO));
        }
        assert_eq!(next_check(Check::Automatic, &settings, true, day), None);
        settings.automatic_update_checks = false;
        assert_eq!(next_check(Check::Automatic, &settings, false, day), None);
        assert_eq!(next_check(Check::Manual, &settings, true, day), Some(Duration::ZERO));
    }

    #[test]
    fn a_skip_survives_restart_and_only_hides_that_release() {
        let skipped = Settings { dismissed_update: Some("0.1.6".into()), ..Default::default() };
        let restored = serde_json::from_slice(&serde_json::to_vec(&skipped).unwrap()).unwrap();
        let mut checker = Checker { dev_build: false, ..Default::default() };
        let available = |v| parse_manifest(fixture(v).to_string().as_bytes()).unwrap();
        checker.finish(Check::Automatic, Ok(Some(available("0.1.6"))));
        assert!(checker.banner(&restored).is_none());
        checker.finish(Check::Automatic, Ok(Some(available("0.1.7"))));
        assert!(checker.banner(&restored).is_some());
        checker.dev_build = true;
        assert!(checker.banner(&restored).is_none());
        checker.finish(Check::Manual, Ok(Some(available("0.1.7"))));
        assert!(checker.banner(&restored).is_some());
    }

    #[test]
    fn offline_and_bad_responses_are_quiet_until_a_manual_check() {
        let mut checker = Checker::default();
        for kind in [Check::Automatic, Check::Manual] {
            for result in [Err(()), newer_release(b"{bad", Version([0, 1, 5]))] {
                let (send, recv) = mpsc::channel();
                checker.pending = Some(recv);
                checker.status = Status::Checking(kind);
                send.send(result).unwrap();
                checker.receive();
                assert_eq!(checker.status, if kind == Check::Automatic { Status::Idle } else { Status::Failed });
                assert!(checker.banner(&Settings::default()).is_none());
            }
        }
    }

    #[test]
    fn recognizes_caskroom_bundles_symlinks_and_moved_casks_in_applications() {
        let apps = Path::new("/Applications/Keyclash.app/Contents/MacOS/keyclash");
        let custom = Path::new("/Users/test/Apps/Keyclash.app/Contents/MacOS/keyclash");
        for root in CASKROOMS.map(Path::new) {
            let target = root.join("0.1.5/Keyclash.app/Contents/MacOS/keyclash");
            assert_eq!(InstallMethod::detect(&target, &target, |_| false), InstallMethod::Homebrew);
            assert_eq!(InstallMethod::detect(custom, &target, |_| false), InstallMethod::Homebrew);
            assert_eq!(InstallMethod::detect(apps, apps, |p| p == root), InstallMethod::Homebrew);
        }
        assert_eq!(InstallMethod::detect(apps, apps, |_| false), InstallMethod::Direct);
        assert_eq!(InstallMethod::detect(custom, custom, |_| true), InstallMethod::Direct);
        assert!(!is_dev_build(apps, false));
        assert!(is_dev_build(apps, true));
        for path in ["/tmp/target/release/keyclash", "/tmp/sample.app/keyclash", "/tmp/Contents/MacOS/keyclash"] {
            assert!(is_dev_build(Path::new(path), false));
        }
    }
}
