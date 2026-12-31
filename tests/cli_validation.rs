use serde_json::Value;
use std::fs;
use std::process::Command;

#[test]
fn equals_form_tool_rejects_unknown_flags_and_conflicting_commands_without_writing() {
    let dir = tempfile::tempdir().unwrap();
    let probe_dir = dir.path().join("probe");
    let existing_bundle = probe_dir.join("Keyclash.app");
    fs::create_dir_all(&existing_bundle).unwrap();
    let bundle_sentinel = existing_bundle.join("sentinel.txt");
    fs::write(&bundle_sentinel, "do-not-overwrite-bundle").unwrap();

    let report_file = dir.path().join("report.md");
    fs::write(&report_file, "do-not-overwrite-report").unwrap();

    // Repro 1: --tool=help --bogus --bundle=probe must fail without touching probe/Keyclash.app.
    let out1 = Command::new(env!("CARGO_BIN_EXE_keyclash"))
        .env("HOME", dir.path())
        .env_remove("KEYCLASH_DATA_DIR")
        .args([
            "--tool=help",
            "--bogus",
            &format!("--bundle={}", probe_dir.display()),
        ])
        .output()
        .unwrap();
    assert!(!out1.status.success(), "expected failure, stdout={}", String::from_utf8_lossy(&out1.stdout));
    let err1: Value = serde_json::from_slice(&out1.stderr)
        .unwrap_or_else(|e| panic!("expected JSON error on stderr ({e}): {}", String::from_utf8_lossy(&out1.stderr)));
    assert!(err1.get("error").and_then(Value::as_str).is_some());
    assert_eq!(fs::read_to_string(&bundle_sentinel).unwrap(), "do-not-overwrite-bundle");

    // Repro 2: --tool=summary --export=report.md must fail without touching report.md.
    let out2 = Command::new(env!("CARGO_BIN_EXE_keyclash"))
        .env("HOME", dir.path())
        .env_remove("KEYCLASH_DATA_DIR")
        .args([
            "--tool=summary",
            &format!("--export={}", report_file.display()),
        ])
        .output()
        .unwrap();
    assert!(!out2.status.success(), "expected failure, stdout={}", String::from_utf8_lossy(&out2.stdout));
    let err2: Value = serde_json::from_slice(&out2.stderr)
        .unwrap_or_else(|e| panic!("expected JSON error on stderr ({e}): {}", String::from_utf8_lossy(&out2.stderr)));
    assert!(err2.get("error").and_then(Value::as_str).is_some());
    assert_eq!(fs::read_to_string(&report_file).unwrap(), "do-not-overwrite-report");
}

#[test]
fn invalid_layout_fails_before_migration_and_command_dispatch_even_with_later_valid_layout() {
    let dir = tempfile::tempdir().unwrap();
    let probe_dir = dir.path().join("probe");
    let existing_bundle = probe_dir.join("Keyclash.app");
    fs::create_dir_all(&existing_bundle).unwrap();
    let bundle_sentinel = existing_bundle.join("sentinel.txt");
    fs::write(&bundle_sentinel, "keep-existing-bundle").unwrap();

    // Repro 1: --layout=NotARealLayout-62577 --bundle=probe must fail without touching probe/Keyclash.app.
    let out1 = Command::new(env!("CARGO_BIN_EXE_keyclash"))
        .env("HOME", dir.path())
        .env_remove("KEYCLASH_DATA_DIR")
        .args([
            "--layout=NotARealLayout-62577",
            &format!("--bundle={}", probe_dir.display()),
        ])
        .output()
        .unwrap();
    assert!(!out1.status.success(), "expected failure, stdout={}", String::from_utf8_lossy(&out1.stdout));
    assert_eq!(fs::read_to_string(&bundle_sentinel).unwrap(), "keep-existing-bundle");

    // Repro 2: running from inside a .app bundle with --tool summary --layout=NotARealLayout-62577
    // must fail with tool-mode JSON error and must NOT run move_old_data() migration.
    let app_bin_dir = dir.path().join("Keyclash.app/Contents/MacOS");
    fs::create_dir_all(&app_bin_dir).unwrap();
    let app_bin = app_bin_dir.join("keyclash");
    fs::copy(env!("CARGO_BIN_EXE_keyclash"), &app_bin).unwrap();

    let legacy_dir = dir.path().join("Library/Application Support/Shortcut Atlas");
    fs::create_dir_all(&legacy_dir).unwrap();
    let legacy_file = legacy_dir.join("legacy-sentinel.json");
    fs::write(&legacy_file, "{\"legacy\":true}").unwrap();
    let migrated_file = dir.path().join("Library/Application Support/Keyclash/legacy-sentinel.json");

    let out2 = Command::new(&app_bin)
        .env("HOME", dir.path())
        .env_remove("KEYCLASH_DATA_DIR")
        .args(["--tool", "summary", "--layout=NotARealLayout-62577"])
        .output()
        .unwrap();
    assert!(!out2.status.success(), "expected failure, stdout={}", String::from_utf8_lossy(&out2.stdout));
    let stderr2 = String::from_utf8_lossy(&out2.stderr);
    let last_line2 = stderr2.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("");
    let err2: Value = serde_json::from_str(last_line2)
        .unwrap_or_else(|e| panic!("expected JSON error on stderr ({e}): {stderr2}"));
    assert!(err2.get("error").and_then(Value::as_str).is_some());
    assert!(legacy_file.is_file(), "legacy profile file must remain unmigrated");
    assert!(!migrated_file.exists(), "move_old_data() must not run before layout validation");

    // Repro 3: invalid first layout followed by a valid layout must fail with exit 1.
    let out3 = Command::new(env!("CARGO_BIN_EXE_keyclash"))
        .env("HOME", dir.path())
        .env_remove("KEYCLASH_DATA_DIR")
        .args([
            "--layout=NotARealLayout-62577",
            "--layout=Dvorak",
            "--tool",
            "summary",
        ])
        .output()
        .unwrap();
    assert!(!out3.status.success(), "expected failure, stdout={}", String::from_utf8_lossy(&out3.stdout));
    let err3: Value = serde_json::from_slice(&out3.stderr)
        .unwrap_or_else(|e| panic!("expected JSON error on stderr ({e}): {}", String::from_utf8_lossy(&out3.stderr)));
    assert!(err3.get("error").and_then(Value::as_str).is_some());
}
