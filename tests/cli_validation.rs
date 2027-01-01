use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_keyclash");
const DATA: &str = "Library/Application Support/Keyclash";
const LEGACY: &str = "Library/Application Support/Shortcut Atlas";

struct Fixture {
    root: tempfile::TempDir,
    bin: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        Self { root: tempfile::tempdir().unwrap(), bin: BIN.into() }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.path().join(relative)
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(&self.bin)
            .current_dir(self.root.path())
            .env("HOME", self.root.path())
            .env("CFFIXED_USER_HOME", self.root.path())
            .env("XDG_CONFIG_HOME", self.path(".config"))
            .env_remove("KEYCLASH_DATA_DIR")
            .env_remove("KEYCLASH_RENDERER")
            .env_remove("KEYCLASH_LANG")
            .args(args)
            .output()
            .unwrap()
    }

    fn failure(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        assert!(out.stdout.is_empty(), "{args:?}");
        let error = String::from_utf8(out.stderr).unwrap();
        assert!(!error.trim().is_empty(), "{args:?}");
        error
    }

    fn tool_error(&self, args: &[&str]) -> String {
        let stderr = self.failure(args);
        let json: Value = serde_json::from_str(&stderr).unwrap_or_else(|e| panic!("{args:?}: {e}: {stderr}"));
        json["error"].as_str().filter(|s| !s.is_empty()).unwrap().to_owned()
    }

    fn success(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }
}

#[test]
fn rejected_commands_leave_existing_outputs_and_settings_untouched() {
    let f = Fixture::new();
    fs::create_dir_all(f.path("probe/Keyclash.app")).unwrap();
    fs::create_dir_all(f.path(DATA)).unwrap();
    let settings = f.path(DATA).join("settings.json");
    let sentinels = [f.path("probe/Keyclash.app/keep"), f.path("report.md"), f.path("shot.png"), settings];
    for path in &sentinels {
        fs::write(path, "untouched").unwrap();
    }
    for args in [
        &["--tool=help", "--bogus", "--bundle=probe"][..],
        &["--tool=summary", "--export=report.md"],
        &["--bundle=probe", "--tool", "help"],
        &["--export", "report.md", "--tool="],
        &["--layout=NotARealLayout", "--layout=Dvorak", "--tool", "summary"],
        &["--layout", "Dvorak", "--layout=NotARealLayout", "--tool=summary"],
        &["--renderer=glow", "--renderer=bad", "--tool", "summary"],
        &["--tool=summary", "{}", "extra"],
    ] {
        f.tool_error(args);
    }
    for args in [
        &["--layout=   ", "--bundle=probe"][..],
        &["--layout", "   ", "--export=report.md"],
        &["--layout=NotARealLayout", "--bundle=probe"],
        &["--layout-dump=   "],
        &["--layout-dump=NotARealLayout", "--layout-dump=Dvorak"],
        &["--layout-dump=Dvorak", "--bundle=probe"],
        &["--export=report.md", "--export", "report.md"],
        &["--export", "--deep"],
        &["--welcome=true", "--screenshot=shot.png"],
        &["--heat=false", "--screenshot=shot.png"],
        &["--renderer=glow", "--renderer", "bad", "--export=report.md"],
        &["--bogus", "--bundle=probe"],
        &["--bundle", "probe", "extra"],
    ] {
        f.failure(args);
    }
    for path in sentinels {
        assert_eq!(fs::read_to_string(&path).unwrap(), "untouched", "{path:?}");
    }
    assert_eq!(fs::read_dir(f.path(DATA)).unwrap().count(), 1);
    assert!(!f.path("--deep").exists());
}

#[test]
fn bundled_binary_validates_before_migration() {
    let mut f = Fixture::new();
    f.bin = f.path("Keyclash.app/Contents/MacOS/keyclash");
    fs::create_dir_all(f.bin.parent().unwrap()).unwrap();
    fs::copy(BIN, &f.bin).unwrap();
    // Carbon can emit a sandbox warning on stderr for an incomplete .app in a temp directory.
    fs::write(
        f.path("Keyclash.app/Contents/Info.plist"),
        r#"<?xml version="1.0" encoding="UTF-8"?>
        <plist version="1.0"><dict>
        <key>CFBundleIdentifier</key><string>org.example.KeyclashValidation</string>
        <key>CFBundleExecutable</key><string>keyclash</string>
        <key>CFBundlePackageType</key><string>APPL</string>
        <key>CFBundleName</key><string>KeyclashValidation</string>
        </dict></plist>"#,
    )
    .unwrap();
    fs::create_dir_all(f.path(LEGACY)).unwrap();
    let old = f.path(LEGACY).join("legacy.json");
    fs::write(&old, "legacy").unwrap();

    f.tool_error(&["--tool", "summary", "--layout=NotARealLayout"]);
    f.tool_error(&["--layout=NotARealLayout", "--layout=Dvorak", "--tool", "summary"]);
    f.tool_error(&["--tool=lookup", "{bad"]);
    f.tool_error(&["--tool", "summary", "--lang=en", "--lang", "--bogus"]);
    f.failure(&["--layout-dump="]);
    f.failure(&["--layout-dump=   "]);
    f.failure(&["--layout-dump=--json"]);
    f.failure(&["--layout-dump=NotARealLayout"]);
    f.failure(&["--layout-dump", "--bundle=probe"]);
    f.failure(&["--layout-dump", "--layout-dump"]);
    f.failure(&["--layout-dump=NotARealLayout", "--layout-dump=Dvorak"]);
    f.failure(&["--layout-dump=Dvorak", "--layout=NotARealLayout"]);
    f.failure(&["--layout=   ", "--bundle=probe"]);
    assert!(!f.path("probe").exists());
    assert!(!f.path(DATA).exists());
    assert_eq!(fs::read_to_string(&old).unwrap(), "legacy");

    // A valid command proves that the copied executable actually triggers migration.
    f.success(&["--tool=help"]);
    assert!(!old.exists());
    assert_eq!(fs::read_to_string(f.path(DATA).join("legacy.json")).unwrap(), "legacy");
}

#[test]
fn bare_layout_dump_uses_the_current_layout_and_leaves_following_flags_alone() {
    let f = Fixture::new();
    let summary: Value = serde_json::from_str(&f.success(&["--tool", "summary"])).unwrap();
    let id = summary["keyboard_layout_id"].as_str().unwrap();
    let current = f.success(&["--layout-dump"]);
    assert!(current.lines().next().unwrap().ends_with(&format!("({id})")));
    assert!(current.contains(" US A "));
    assert_eq!(f.success(&["--layout-dump", "--lang=ja"]), current);
}

#[test]
fn language_is_validated_first_and_localizes_later_errors() {
    let f = Fixture::new();
    let error = f.tool_error(&["--tool", "summary", "--lang=en", "--lang", "--bogus"]);
    assert!(error.contains("--lang"), "{error}");
    for bad in ["--lang=", "--lang=bad", "--lang", "--lang=--report"] {
        f.tool_error(&["--tool=summary", "--lang=en", bad]);
    }
    assert!(f.failure(&["--lang=ja", "--renderer=bad"]).contains("不明なレンダラー"));
    assert!(f.failure(&["--layout=bad", "--lang", "ja"]).contains("キーボード配列"));
    assert!(f.tool_error(&["--lang=ja", "--layout=bad", "--tool=help"]).contains("キーボード配列"));
    assert!(!f.path(DATA).exists());
}

#[test]
fn settings_diagnostics_stay_out_of_tool_stderr() {
    let f = Fixture::new();
    let data = f.path(DATA);
    fs::create_dir_all(&data).unwrap();
    let settings = data.join("settings.json");
    let args = ["--tool", "lookup", r#"{"keys":false}"#];

    fs::write(&settings, "{}").unwrap();
    fs::set_permissions(&settings, fs::Permissions::from_mode(0o000)).unwrap();
    let denied = f.tool_error(&args);
    assert!(denied.contains("keys"), "{denied}");
    assert!(settings.is_file());
    fs::set_permissions(&settings, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(fs::read_to_string(&settings).unwrap(), "{}");
    let log = fs::read_to_string(data.join("hotkey.log")).unwrap();
    assert!(log.contains("Could not read") && log.contains("settings.json"), "{log}");

    fs::write(&settings, "{broken").unwrap();
    assert_eq!(f.tool_error(&args), denied);
    assert!(!settings.exists());
    let kept =
        fs::read_dir(&data).unwrap().flatten().find(|e| e.file_name().to_string_lossy().starts_with("settings.json.bad-")).unwrap();
    assert_eq!(fs::read_to_string(kept.path()).unwrap(), "{broken");
    let log = fs::read_to_string(data.join("hotkey.log")).unwrap();
    assert!(log.contains("does not parse") && log.contains("settings.json.bad-"), "{log}");
}

#[test]
fn export_write_failure_is_an_error() {
    let f = Fixture::new();
    let target = Path::new("/nonexistent/dir/report.md");
    assert!(!target.parent().unwrap().exists());
    assert!(f.failure(&["--export", target.to_str().unwrap()]).contains("report.md"));
}

#[test]
fn valid_cli_forms_use_the_requested_layout_and_tool_arguments() {
    let f = Fixture::new();
    let help: Value = serde_json::from_str(&f.success(&["--tool=help"])).unwrap();
    assert!(help.as_array().unwrap().iter().any(|tool| tool["name"] == "summary"));
    let summary: Value = serde_json::from_str(&f.success(&["--tool", "summary"])).unwrap();
    assert!(summary["keyboard_layout"].is_string());
    for args in [
        &["--layout", "Dvorak", "--tool", "summary"][..],
        &["--layout=Dvorak", "--tool", "summary"],
        &["--tool=summary", "{}", "--layout=Dvorak", "--lang=ja"],
    ] {
        let result: Value = serde_json::from_str(&f.success(args)).unwrap();
        assert_eq!(result["keyboard_layout_id"], "com.apple.keylayout.Dvorak");
    }
    for args in [&["--layout-dump", "Dvorak"][..], &["--layout-dump=Dvorak"]] {
        assert!(f.success(args).contains("com.apple.keylayout.Dvorak"));
    }
    f.success(&["--export=report.md", "--custom-only"]);
    assert!(!fs::read_to_string(f.path("report.md")).unwrap().is_empty());
}
