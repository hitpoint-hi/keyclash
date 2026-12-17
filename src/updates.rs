//! Read the public release manifest off the UI thread. All check preferences stay on this Mac.

use crate::settings::{self, Settings};
use eframe::egui;
use serde::Deserialize;
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MANIFEST_URL: &str = "https://keyclash.app/version.json";
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const CASKROOMS: [&str; 2] = ["/opt/homebrew/Caskroom/keyclash", "/usr/local/Caskroom/keyclash"];
/// Official Apple Developer ID designated requirement for downloaded Keyclash updates.
const DEVELOPER_ID_REQUIREMENT: &str = "=anchor apple generic and identifier \"app.keyclash.Keyclash\" and certificate 1[field.1.2.840.113635.100.6.2.6] and certificate leaf[field.1.2.840.113635.100.6.1.13] and certificate leaf[subject.OU] = \"6F3C6945FS\"";
const MAX_ARCHIVE_BYTES: &str = "104857600";
const RELAUNCH_SCRIPT: &str = r#"pid="$1"; app="$2"; i=0; while kill -0 "$pid" 2>/dev/null; do if [ "$i" -ge 600 ]; then exit 1; fi; sleep 0.1; i=$((i + 1)); done; /usr/bin/open "$app" || { sleep 0.5; /usr/bin/open "$app"; }"#;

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

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    pub version: Version,
    pub dmg_url: String,
    #[serde(default)]
    pub sha256: Option<String>,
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

    pub fn can_self_update(&self) -> bool {
        self.sha256.is_some()
            && self.dmg_url.split(['?', '#']).next().is_some_and(|p| p.ends_with(".zip"))
    }

    pub fn update_label(&self) -> String {
        if crate::i18n::is_zh() {
            format!("更新到 v{}", self.version)
        } else {
            format!("Update to v{}", self.version)
        }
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

fn valid_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn parse_manifest(json: &[u8]) -> Result<Manifest, ()> {
    let mut manifest: Manifest = serde_json::from_slice(json).map_err(|_| ())?;
    if !trusted_url(&manifest.dmg_url) || !trusted_url(&manifest.release_notes_url) {
        return Err(());
    }
    if let Some(hash) = manifest.sha256.as_mut() {
        if !valid_sha256(hash) {
            return Err(());
        }
        *hash = hash.to_ascii_lowercase();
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallError {
    Translocated,
    PermissionDenied,
    DownloadFailed,
    VerificationFailed,
    ReplaceFailed,
    RelaunchFailed,
}

impl InstallError {
    pub fn message(self) -> &'static str {
        match self {
            Self::Translocated => crate::i18n::pick(
                "Move Keyclash to Applications first, or download manually.",
                "请先将 Keyclash 移到“应用程序”文件夹，或手动下载。",
            ),
            Self::PermissionDenied => crate::i18n::pick(
                "Keyclash can’t update itself in this folder. Download manually instead.",
                "无法在此文件夹中自动更新，请手动下载。",
            ),
            Self::DownloadFailed => crate::i18n::pick(
                "Couldn’t download the update. Check your connection and try again.",
                "无法下载更新，请检查网络连接后重试。",
            ),
            Self::VerificationFailed => crate::i18n::pick(
                "Update verification failed. Your installed app wasn’t changed.",
                "更新校验失败，已安装的应用未被修改。",
            ),
            Self::ReplaceFailed => crate::i18n::pick(
                "Couldn’t replace Keyclash.app. Download manually instead.",
                "无法替换 Keyclash.app，请手动下载。",
            ),
            Self::RelaunchFailed => crate::i18n::pick(
                "Update installed. Quit and reopen Keyclash to use the new version.",
                "更新已安装，请退出并重新打开 Keyclash 以使用新版本。",
            ),
        }
    }

    pub fn retryable(self) -> bool {
        matches!(self, Self::DownloadFailed | Self::VerificationFailed | Self::ReplaceFailed)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallStatus {
    Idle,
    Installing(Version),
    ReadyToRelaunch,
    Failed(InstallError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BundleIdentity {
    dev: u64,
    ino: u64,
}

fn is_translocated(path: &Path) -> bool {
    path.components().any(|c| matches!(c, Component::Normal(part) if part == "AppTranslocation"))
}

fn is_executable_file(path: &Path) -> bool {
    use std::ffi::{CString, c_char, c_int};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;

    const X_OK: c_int = 1;
    unsafe extern "C" {
        fn access(path: *const c_char, mode: c_int) -> c_int;
    }

    let Ok(meta) = std::fs::symlink_metadata(path) else { return false };
    if !meta.file_type().is_file() || meta.permissions().mode() & 0o111 == 0 {
        return false;
    }
    let Ok(c_path) = CString::new(path.as_os_str().as_bytes()) else { return false };
    // SAFETY: `c_path` is a valid NUL-terminated C string passed to POSIX `access(2)`.
    unsafe { access(c_path.as_ptr(), X_OK) == 0 }
}

fn inspect_installed_bundle(bundle: &Path) -> Result<BundleIdentity, InstallError> {
    use std::os::unix::fs::MetadataExt;

    if is_translocated(bundle) {
        return Err(InstallError::Translocated);
    }
    if !bundle.is_absolute() {
        return Err(InstallError::ReplaceFailed);
    }
    let meta = std::fs::symlink_metadata(bundle).map_err(|_| InstallError::ReplaceFailed)?;
    if !meta.file_type().is_dir() {
        return Err(InstallError::ReplaceFailed);
    }
    let plist_path = bundle.join("Contents/Info.plist");
    let plist_meta = std::fs::symlink_metadata(&plist_path).map_err(|_| InstallError::ReplaceFailed)?;
    if !plist_meta.file_type().is_file() {
        return Err(InstallError::ReplaceFailed);
    }
    let value = plist::Value::from_file(&plist_path).map_err(|_| InstallError::ReplaceFailed)?;
    let bundle_id = value
        .as_dictionary()
        .and_then(|d| d.get("CFBundleIdentifier"))
        .and_then(|v| v.as_string());
    if bundle_id != Some(crate::bundle::BUNDLE_ID) {
        return Err(InstallError::ReplaceFailed);
    }
    Ok(BundleIdentity { dev: meta.dev(), ino: meta.ino() })
}

fn file_sha256(path: &Path) -> Result<String, InstallError> {
    let output = Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .arg(path)
        .output()
        .map_err(|_| InstallError::VerificationFailed)?;
    if !output.status.success() {
        return Err(InstallError::VerificationFailed);
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let digest = stdout
        .trim_start_matches('\\')
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if !valid_sha256(&digest) {
        return Err(InstallError::VerificationFailed);
    }
    Ok(digest)
}

fn verify_extracted_bundle(bundle: &Path, expected_version: Version, codesign_requirement: &str) -> Result<(), InstallError> {
    let meta = std::fs::symlink_metadata(bundle).map_err(|_| InstallError::VerificationFailed)?;
    if !meta.file_type().is_dir() {
        return Err(InstallError::VerificationFailed);
    }
    let exe = bundle.join("Contents/MacOS/keyclash");
    if !is_executable_file(&exe) {
        return Err(InstallError::VerificationFailed);
    }
    let plist_path = bundle.join("Contents/Info.plist");
    let plist_meta = std::fs::symlink_metadata(&plist_path).map_err(|_| InstallError::VerificationFailed)?;
    if !plist_meta.file_type().is_file() {
        return Err(InstallError::VerificationFailed);
    }
    let value = plist::Value::from_file(&plist_path).map_err(|_| InstallError::VerificationFailed)?;
    let dict = value.as_dictionary().ok_or(InstallError::VerificationFailed)?;
    let bundle_id = dict.get("CFBundleIdentifier").and_then(|v| v.as_string());
    let executable = dict.get("CFBundleExecutable").and_then(|v| v.as_string());
    let version = dict.get("CFBundleShortVersionString").and_then(|v| v.as_string()).and_then(Version::parse);
    if bundle_id != Some(crate::bundle::BUNDLE_ID) || executable != Some("keyclash") || version != Some(expected_version) {
        return Err(InstallError::VerificationFailed);
    }
    let verify = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict", "-R", codesign_requirement])
        .arg(bundle)
        .output()
        .map_err(|_| InstallError::VerificationFailed)?;
    if !verify.status.success() {
        return Err(InstallError::VerificationFailed);
    }
    Ok(())
}

fn create_private_tempdir_in(parent: &Path, prefix: &str) -> Result<tempfile::TempDir, InstallError> {
    use std::os::unix::fs::PermissionsExt;

    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix).permissions(std::fs::Permissions::from_mode(0o700));
    builder.tempdir_in(parent).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied || e.raw_os_error() == Some(30) {
            InstallError::PermissionDenied
        } else {
            InstallError::ReplaceFailed
        }
    })
}

fn bundle_dev_ino(path: &Path) -> Option<BundleIdentity> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(path).ok()?;
    Some(BundleIdentity { dev: meta.dev(), ino: meta.ino() })
}

/// Atomically exchange `new_app` (inside a private staging directory on the same volume) with
/// `target_bundle` using macOS `renamex_np(RENAME_SWAP)`. On success, the previous bundle now lives
/// at `new_app` and is cleaned up when the staging `TempDir` drops.
fn swap_bundles_atomically(new_app: &Path, target_bundle: &Path) -> Result<(), InstallError> {
    use std::ffi::{CString, c_char, c_int, c_uint};
    use std::os::unix::ffi::OsStrExt;

    const RENAME_SWAP: c_uint = 0x0000_0002;
    unsafe extern "C" {
        fn renamex_np(from: *const c_char, to: *const c_char, flags: c_uint) -> c_int;
    }

    let from = CString::new(new_app.as_os_str().as_bytes()).map_err(|_| InstallError::ReplaceFailed)?;
    let to = CString::new(target_bundle.as_os_str().as_bytes()).map_err(|_| InstallError::ReplaceFailed)?;
    // SAFETY: `from` and `to` are valid NUL-terminated paths passed to macOS `renamex_np(2)`.
    let rc = unsafe { renamex_np(from.as_ptr(), to.as_ptr(), RENAME_SWAP) };
    if rc == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    Err(if err.kind() == std::io::ErrorKind::PermissionDenied || err.raw_os_error() == Some(30) {
        InstallError::PermissionDenied
    } else {
        InstallError::ReplaceFailed
    })
}

fn commit_swap_or_preserve(
    stage: tempfile::TempDir,
    new_app: &Path,
    target_bundle: &Path,
    initial_identity: BundleIdentity,
    candidate_identity: BundleIdentity,
) -> Result<(), InstallError> {
    swap_bundles_atomically(new_app, target_bundle)?;
    // Confirm the displaced bundle now inside `stage` is the expected old Keyclash bundle before
    // letting `stage` drop and delete it. If something else raced into place, try to swap it back,
    // and only let `stage` clean up if `new_app` ends up holding our own candidate bundle again.
    if bundle_dev_ino(new_app) != Some(initial_identity) {
        if swap_bundles_atomically(new_app, target_bundle).is_err()
            || bundle_dev_ino(new_app) != Some(candidate_identity)
        {
            let _ = stage.keep();
        }
        return Err(InstallError::ReplaceFailed);
    }
    Ok(())
}

fn install_from_archive(
    archive: &Path,
    expected_sha256: &str,
    expected_version: Version,
    target_bundle: &Path,
    expected_identity: Option<BundleIdentity>,
    codesign_requirement: &str,
) -> Result<(), InstallError> {
    let initial_identity = match expected_identity {
        Some(id) => id,
        None => inspect_installed_bundle(target_bundle)?,
    };
    let parent = target_bundle.parent().ok_or(InstallError::ReplaceFailed)?;
    let stage = create_private_tempdir_in(parent, ".Keyclash-update-")?;
    let actual_sha = file_sha256(archive)?;
    if !actual_sha.eq_ignore_ascii_case(expected_sha256) {
        return Err(InstallError::VerificationFailed);
    }
    let extract_dir = stage.path().join("extracted");
    std::fs::create_dir(&extract_dir).map_err(|_| InstallError::ReplaceFailed)?;
    let extract = Command::new("/usr/bin/ditto")
        .args(["-x", "-k"])
        .arg(archive)
        .arg(&extract_dir)
        .output()
        .map_err(|_| InstallError::VerificationFailed)?;
    if !extract.status.success() {
        return Err(InstallError::VerificationFailed);
    }
    let new_app = extract_dir.join(format!("{}.app", crate::bundle::APP_NAME));
    verify_extracted_bundle(&new_app, expected_version, codesign_requirement)?;
    let _ = Command::new("/usr/bin/xattr")
        .args(["-dr", "com.apple.quarantine"])
        .arg(&new_app)
        .output();
    let candidate_identity = bundle_dev_ino(&new_app).ok_or(InstallError::ReplaceFailed)?;
    // Revalidate that the target bundle at `target_bundle` is still the exact Keyclash bundle we started with.
    if inspect_installed_bundle(target_bundle)? != initial_identity {
        return Err(InstallError::ReplaceFailed);
    }
    commit_swap_or_preserve(stage, &new_app, target_bundle, initial_identity, candidate_identity)
}

fn spawn_relaunch_after_exit(pid: u32, target_bundle: &Path) -> Result<(), InstallError> {
    if !target_bundle.is_absolute() {
        return Err(InstallError::RelaunchFailed);
    }
    Command::new("/bin/sh")
        .args(["-c", RELAUNCH_SCRIPT, "_", &pid.to_string()])
        .arg(target_bundle)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|_| InstallError::RelaunchFailed)
}

fn install_release(release: &Manifest, target_bundle: &Path) -> Result<(), InstallError> {
    let expected_sha256 = release.sha256.as_deref().ok_or(InstallError::VerificationFailed)?;
    let expected_identity = inspect_installed_bundle(target_bundle)?;
    let parent = target_bundle.parent().ok_or(InstallError::ReplaceFailed)?;
    let download_dir = create_private_tempdir_in(parent, ".Keyclash-download-")?;
    let zip_path = download_dir.path().join("update.zip");
    let download = Command::new("/usr/bin/curl")
        .args([
            "-q", "--fail", "--location", "--silent", "--show-error",
            "--proto", "=https", "--proto-redir", "=https",
            "--connect-timeout", "10", "--max-time", "180",
            "--max-filesize", MAX_ARCHIVE_BYTES,
            "--user-agent", "Keyclash", "-o",
        ])
        .arg(&zip_path)
        .arg(&release.dmg_url)
        .output()
        .map_err(|_| InstallError::DownloadFailed)?;
    if !download.status.success() {
        return Err(InstallError::DownloadFailed);
    }
    install_from_archive(
        &zip_path,
        expected_sha256,
        release.version,
        target_bundle,
        Some(expected_identity),
        DEVELOPER_ID_REQUIREMENT,
    )?;
    spawn_relaunch_after_exit(std::process::id(), target_bundle)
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
    pub install: InstallStatus,
    pub target_bundle: Option<PathBuf>,
    dev_build: bool,
    pending: Option<mpsc::Receiver<CheckResult>>,
    install_pending: Option<mpsc::Receiver<Result<(), InstallError>>>,
    relaunch_requested: bool,
}

impl Default for Checker {
    fn default() -> Self {
        let exe = std::env::current_exe().unwrap_or_default();
        let resolved = exe.canonicalize().unwrap_or_else(|_| exe.clone());
        Self {
            status: Status::Idle,
            install_method: InstallMethod::detect(&exe, &resolved, Path::is_dir),
            install: InstallStatus::Idle,
            target_bundle: app_bundle(&resolved).map(Path::to_path_buf),
            dev_build: is_dev_build(&resolved, cfg!(debug_assertions)),
            pending: None,
            install_pending: None,
            relaunch_requested: false,
        }
    }
}

impl Checker {
    pub fn banner(&self, settings: &Settings) -> Option<&Manifest> {
        let Status::Available(release, kind) = &self.status else { return None };
        // Keep active install progress, relaunch, and error feedback visible even if discovery
        // preferences are toggled while an update is underway or has failed.
        if self.install != InstallStatus::Idle {
            return Some(release);
        }
        if *kind == Check::Automatic && (self.dev_build || !settings.automatic_update_checks) {
            return None;
        }
        (settings.dismissed_update.as_deref() != Some(&release.version.to_string())).then_some(release)
    }

    pub fn can_install_in_place(&self, release: &Manifest) -> bool {
        self.install_method == InstallMethod::Direct
            && self.target_bundle.is_some()
            && release.can_self_update()
    }

    pub fn is_installing(&self) -> bool {
        matches!(self.install, InstallStatus::Installing(_) | InstallStatus::ReadyToRelaunch)
    }

    pub fn clear_install_failure(&mut self) {
        if matches!(self.install, InstallStatus::Failed(_)) {
            self.install = InstallStatus::Idle;
        }
    }

    pub fn take_relaunch(&mut self) -> bool {
        if self.install == InstallStatus::ReadyToRelaunch && !self.relaunch_requested {
            self.relaunch_requested = true;
            true
        } else {
            false
        }
    }

    pub fn start_install(&mut self, ctx: &egui::Context, settings_window: egui::ViewportId) {
        if self.is_installing() {
            return;
        }
        let Status::Available(release, _) = &self.status else { return };
        if !self.can_install_in_place(release) {
            return;
        }
        let Some(target) = self.target_bundle.clone() else { return };
        let release = release.clone();
        let version = release.version;
        let (send, receive) = mpsc::channel();
        let egui_ctx = ctx.clone();
        let worker = std::thread::Builder::new().name("release install".into()).spawn(move || {
            let _ = send.send(install_release(&release, &target));
            egui_ctx.request_repaint_of(egui::ViewportId::ROOT);
            egui_ctx.request_repaint_of(settings_window);
        });
        if worker.is_ok() {
            self.install_pending = Some(receive);
            self.install = InstallStatus::Installing(version);
        } else {
            self.install = InstallStatus::Failed(InstallError::ReplaceFailed);
        }
        ctx.request_repaint_of(egui::ViewportId::ROOT);
        ctx.request_repaint_of(settings_window);
    }

    pub fn check(&mut self, kind: Check, ctx: &egui::Context, settings_window: egui::ViewportId) {
        if self.is_installing() {
            return;
        }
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
        if let (Some(pending), Status::Checking(kind)) = (&self.pending, &self.status) {
            match pending.try_recv() {
                Ok(result) => {
                    self.pending = None;
                    self.finish(*kind, result);
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.pending = None;
                    self.finish(*kind, Err(()));
                }
            }
        }
        if let (Some(pending), InstallStatus::Installing(_)) = (&self.install_pending, &self.install) {
            match pending.try_recv() {
                Ok(Ok(())) => {
                    self.install_pending = None;
                    self.install = InstallStatus::ReadyToRelaunch;
                }
                Ok(Err(err)) => {
                    self.install_pending = None;
                    self.install = InstallStatus::Failed(err);
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.install_pending = None;
                    self.install = InstallStatus::Failed(InstallError::ReplaceFailed);
                }
            }
        }
    }

    fn finish(&mut self, kind: Check, result: CheckResult) {
        if matches!(self.install, InstallStatus::Failed(_)) {
            self.install = InstallStatus::Idle;
        }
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
        assert!(manifest.sha256.is_some(), "checked-in release manifest must include sha256");
        assert!(manifest.can_self_update());
    }

    #[test]
    fn validates_sha256_and_self_update_eligibility() {
        let valid_hash = "A".repeat(64);
        let mut value = fixture("0.1.7");
        value["sha256"] = json!(valid_hash);
        let parsed = parse_manifest(value.to_string().as_bytes()).unwrap();
        assert_eq!(parsed.sha256.as_deref(), Some("a".repeat(64).as_str()));
        assert!(parsed.can_self_update());

        // DMG archives and manifests without sha256 fall back to manual download.
        let mut dmg = value.clone();
        dmg["dmg_url"] = json!("https://keyclash.app/Keyclash.dmg");
        assert!(!parse_manifest(dmg.to_string().as_bytes()).unwrap().can_self_update());
        assert!(!parse_manifest(fixture("0.1.7").to_string().as_bytes()).unwrap().can_self_update());

        for bad in ["", "abc", &"z".repeat(64), &"a".repeat(63), &"a".repeat(65), &format!("{} ", "a".repeat(63))] {
            let mut invalid = fixture("0.1.7");
            invalid["sha256"] = json!(bad);
            assert!(parse_manifest(invalid.to_string().as_bytes()).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn in_place_install_verifies_and_replaces_bundle_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let make_app = |root: &Path, version: &str, bundle_id: &str, payload: &str, mode: u32, sign: bool| {
            let app = root.join("Keyclash.app");
            std::fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
            let exe = app.join("Contents/MacOS/keyclash");
            std::fs::write(&exe, format!("#!/bin/sh\necho {payload}\n")).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(mode)).unwrap();
            }
            std::fs::write(
                app.join("Contents/Info.plist"),
                format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>{bundle_id}</string>
<key>CFBundleExecutable</key><string>keyclash</string>
<key>CFBundleShortVersionString</key><string>{version}</string>
</dict></plist>"#
                ),
            )
            .unwrap();
            if sign {
                let status = Command::new("/usr/bin/codesign")
                    .args(["--force", "--deep", "--sign", "-", "--identifier", bundle_id])
                    .arg(&app)
                    .status()
                    .unwrap();
                assert!(status.success());
            }
            app
        };

        let install_root = dir.path().join("Applications");
        std::fs::create_dir(&install_root).unwrap();
        let installed = make_app(&install_root, "0.1.6", crate::bundle::BUNDLE_ID, "old-016", 0o755, true);
        let original_identity = inspect_installed_bundle(&installed).unwrap();

        let build_root = dir.path().join("build");
        std::fs::create_dir(&build_root).unwrap();
        let candidate = make_app(&build_root, "0.1.7", crate::bundle::BUNDLE_ID, "new-017", 0o755, true);
        let archive = dir.path().join("Keyclash-0.1.7.zip");
        assert!(
            Command::new("/usr/bin/ditto")
                .args(["-c", "-k", "--keepParent"])
                .arg(&candidate)
                .arg(&archive)
                .status()
                .unwrap()
                .success()
        );
        let good_sha = file_sha256(&archive).unwrap();
        let adhoc_req = format!("=identifier \"{}\"", crate::bundle::BUNDLE_ID);

        // App Translocation is rejected before touching disk.
        let translocated = Path::new("/private/var/folders/xx/AppTranslocation/ABC/d/Keyclash.app");
        assert_eq!(
            install_from_archive(&archive, &good_sha, Version([0, 1, 7]), translocated, None, &adhoc_req),
            Err(InstallError::Translocated)
        );

        // Signed bundle whose executable lacks +x permission is rejected before touching the installed app.
        let non_exec_root = dir.path().join("non_exec");
        std::fs::create_dir(&non_exec_root).unwrap();
        let non_exec_app = make_app(&non_exec_root, "0.1.7", crate::bundle::BUNDLE_ID, "non-exec", 0o644, true);
        let non_exec_archive = dir.path().join("Keyclash-non-exec.zip");
        assert!(
            Command::new("/usr/bin/ditto")
                .args(["-c", "-k", "--keepParent"])
                .arg(&non_exec_app)
                .arg(&non_exec_archive)
                .status()
                .unwrap()
                .success()
        );
        let non_exec_sha = file_sha256(&non_exec_archive).unwrap();
        assert_eq!(
            install_from_archive(&non_exec_archive, &non_exec_sha, Version([0, 1, 7]), &installed, Some(original_identity), &adhoc_req),
            Err(InstallError::VerificationFailed)
        );
        assert!(std::fs::read_to_string(installed.join("Contents/MacOS/keyclash")).unwrap().contains("old-016"));

        // Non-Keyclash directory or swapped target identity is rejected without modifying it.
        let decoy_root = dir.path().join("decoy");
        std::fs::create_dir(&decoy_root).unwrap();
        let decoy = make_app(&decoy_root, "0.1.6", "com.example.OtherApp", "decoy", 0o755, false);
        assert_eq!(
            install_from_archive(&archive, &good_sha, Version([0, 1, 7]), &decoy, None, &adhoc_req),
            Err(InstallError::ReplaceFailed)
        );
        assert!(std::fs::read_to_string(decoy.join("Contents/MacOS/keyclash")).unwrap().contains("decoy"));
        let stale_identity = BundleIdentity { dev: original_identity.dev, ino: original_identity.ino.wrapping_add(1) };
        assert_eq!(
            install_from_archive(&archive, &good_sha, Version([0, 1, 7]), &installed, Some(stale_identity), &adhoc_req),
            Err(InstallError::ReplaceFailed)
        );
        assert!(std::fs::read_to_string(installed.join("Contents/MacOS/keyclash")).unwrap().contains("old-016"));

        // Wrong SHA-256 leaves the installed bundle untouched.
        assert_eq!(
            install_from_archive(&archive, &"0".repeat(64), Version([0, 1, 7]), &installed, Some(original_identity), &adhoc_req),
            Err(InstallError::VerificationFailed)
        );
        assert!(std::fs::read_to_string(installed.join("Contents/MacOS/keyclash")).unwrap().contains("old-016"));

        // Version mismatch leaves the installed bundle untouched.
        assert_eq!(
            install_from_archive(&archive, &good_sha, Version([0, 1, 8]), &installed, Some(original_identity), &adhoc_req),
            Err(InstallError::VerificationFailed)
        );
        assert!(std::fs::read_to_string(installed.join("Contents/MacOS/keyclash")).unwrap().contains("old-016"));

        // Ad-hoc signature is rejected by the production Apple Developer ID requirement.
        assert_eq!(
            install_from_archive(&archive, &good_sha, Version([0, 1, 7]), &installed, Some(original_identity), DEVELOPER_ID_REQUIREMENT),
            Err(InstallError::VerificationFailed)
        );
        assert!(std::fs::read_to_string(installed.join("Contents/MacOS/keyclash")).unwrap().contains("old-016"));

        // Staging directories are explicitly restricted to owner-only (0o700).
        {
            use std::os::unix::fs::PermissionsExt;
            let private = create_private_tempdir_in(&install_root, ".Keyclash-perm-").unwrap();
            let mode = std::fs::metadata(private.path()).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700);
        }

        // Rollback preserves unexpected displaced bundles instead of deleting them in staging.
        {
            let race_root = dir.path().join("race");
            std::fs::create_dir(&race_root).unwrap();
            let target = race_root.join("Keyclash.app");
            std::fs::create_dir(&target).unwrap();
            std::fs::write(target.join("marker"), "third-party").unwrap();
            let target_id = bundle_dev_ino(&target).unwrap();

            // Unexpected target identity: swaps back cleanly when our candidate returns to staging.
            let stage = create_private_tempdir_in(&race_root, ".Keyclash-race1-").unwrap();
            let stage_path = stage.path().to_path_buf();
            let cand = stage.path().join("Keyclash.app");
            std::fs::create_dir(&cand).unwrap();
            let cand_id = bundle_dev_ino(&cand).unwrap();
            let wrong_initial = BundleIdentity { dev: target_id.dev, ino: target_id.ino.wrapping_add(1) };
            assert_eq!(
                commit_swap_or_preserve(stage, &cand, &target, wrong_initial, cand_id),
                Err(InstallError::ReplaceFailed)
            );
            assert_eq!(std::fs::read_to_string(target.join("marker")).unwrap(), "third-party");
            assert!(!stage_path.exists());

            // If rollback lands an unexpected directory in staging (identity != candidate), staging is preserved.
            let stage2 = create_private_tempdir_in(&race_root, ".Keyclash-race2-").unwrap();
            let stage2_path = stage2.path().to_path_buf();
            let cand2 = stage2.path().join("Keyclash.app");
            std::fs::create_dir(&cand2).unwrap();
            let cand2_id = bundle_dev_ino(&cand2).unwrap();
            let wrong_cand = BundleIdentity { dev: cand2_id.dev, ino: cand2_id.ino.wrapping_add(1) };
            assert_eq!(
                commit_swap_or_preserve(stage2, &cand2, &target, wrong_initial, wrong_cand),
                Err(InstallError::ReplaceFailed)
            );
            assert!(stage2_path.exists(), "staging must be preserved when rollback identity mismatches");
            assert_eq!(std::fs::read_to_string(target.join("marker")).unwrap(), "third-party");
        }

        // Valid archive + matching identity & requirement swaps the bundle atomically with no leftover files.
        assert_eq!(
            install_from_archive(&archive, &good_sha, Version([0, 1, 7]), &installed, Some(original_identity), &adhoc_req),
            Ok(())
        );
        assert!(std::fs::read_to_string(installed.join("Contents/MacOS/keyclash")).unwrap().contains("new-017"));
        let entries: Vec<_> = std::fs::read_dir(&install_root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["Keyclash.app"]);
    }

    #[test]
    fn active_install_and_errors_stay_visible_when_automatic_checks_are_turned_off() {
        let mut checker = Checker { dev_build: false, ..Default::default() };
        let release = parse_manifest(fixture("0.1.7").to_string().as_bytes()).unwrap();
        checker.finish(Check::Automatic, Ok(Some(release)));
        let auto_off = Settings { automatic_update_checks: false, ..Default::default() };
        assert!(checker.banner(&auto_off).is_none());

        checker.install = InstallStatus::Installing(Version([0, 1, 7]));
        assert!(checker.banner(&auto_off).is_some());

        checker.install = InstallStatus::Failed(InstallError::DownloadFailed);
        assert!(checker.banner(&auto_off).is_some());

        checker.clear_install_failure();
        assert!(checker.banner(&auto_off).is_none());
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
