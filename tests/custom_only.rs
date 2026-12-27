use serde_json::Value;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::os::unix::fs::symlink;
use std::time::{SystemTime, UNIX_EPOCH};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let fixture = Self(
            std::env::temp_dir().join(format!("keyclash-custom-{}-{nonce}", std::process::id())),
        );
        fs::create_dir_all(fixture.0.join("config/skhd")).unwrap();
        fs::create_dir_all(fixture.0.join("data")).unwrap();
        symlink("/usr/bin/true", fixture.0.join("skhd")).unwrap();
        fixture.set_peek_key("command");
        fs::write(
            fixture.0.join("config/skhd/skhdrc"),
            "cmd + shift - f18 : echo App default (guess) fixture\n",
        )
        .unwrap();
        fixture
    }

    fn set_peek_key(&self, key: &str) {
        fs::write(
            self.0.join("data/settings.json"),
            format!(r#"{{"panel_key":"{key}"}}"#),
        )
        .unwrap();
    }

    fn json_report(&self, custom_only: bool) -> Value {
        let mut cli = Command::new(env!("CARGO_BIN_EXE_keyclash"));
        let path = std::env::var_os("PATH").unwrap_or_default();
        let path = std::iter::once(self.0.clone()).chain(std::env::split_paths(&path));
        cli.env("PATH", std::env::join_paths(path).unwrap())
            .env("KEYCLASH_LANG", "ja")
            .env("KEYCLASH_DATA_DIR", self.0.join("data"))
            .env("XDG_CONFIG_HOME", self.0.join("config"))
            .args(["--report", "--json"]);
        if custom_only {
            cli.arg("--custom-only");
        }
        let output = cli.output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn report_flag_uses_binding_provenance_and_keeps_user_changes() {
    let fixture = Fixture::new();
    let full = fixture.json_report(false);
    let custom = fixture.json_report(true);
    let is_peek = |row: &Value| {
        row["bundle"] == "app.keyclash.Keyclash" && row["action"] == "Peek at this app's shortcuts"
    };
    let full_rows = full["all_shortcuts"].as_array().unwrap();
    let custom_rows = custom["all_shortcuts"].as_array().unwrap();
    assert!(full.get("custom_only").is_none());
    assert_eq!(custom["custom_only"], true);
    assert!(full_rows.iter().any(is_peek));
    assert!(!custom_rows.iter().any(is_peek));
    assert!(custom_rows.iter().any(|row| {
        row["found_in"] == "Config file" && row["action"] == "echo App default (guess) fixture"
    }));
    for row in custom_rows {
        assert!(matches!(
            row["found_in"].as_str(),
            Some("macOS settings" | "App settings" | "Config file" | "Key remapper")
        ));
    }

    fixture.set_peek_key("option");
    let changed = fixture.json_report(true);
    assert!(changed["all_shortcuts"].as_array().unwrap().iter().any(is_peek));
}
