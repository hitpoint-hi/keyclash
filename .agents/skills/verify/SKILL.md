---
name: verify
description: "Verify Keyclash on macOS with disposable-HOME isolation: Rust and AccessKit tests, 0-warning release build, rendered native screenshots, CLI/MCP agent checks, and static site SEO tests. Use after Rust, egui, CLI, MCP, localization, or site changes. Never tags, releases, or deploys."
---

# Verify Keyclash

Run all commands from the Keyclash repository root on macOS in a fail-fast shell (`set -euo pipefail`). Keep real user preferences, shortcut caches, and `~/.config/*` untouched by running every journey against a disposable `HOME`.

## 1. Isolate `HOME` and seed profile sentinels

Create a private temporary root outside the repository and seed `menus.json` and `hotkey.log` sentinels before running tests so any accidental write to the active profile is caught:

```sh
set -euo pipefail
VERIFY_HOME="$(mktemp -d -t keyclash-verify)"
REAL_CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
REAL_RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
PROFILE_DIR="$VERIFY_HOME/Library/Application Support/Keyclash"
mkdir -p "$PROFILE_DIR" "$VERIFY_HOME/shots"
printf '{"sentinel":true}\n' > "$PROFILE_DIR/menus.json"
printf 'sentinel-log\n' > "$PROFILE_DIR/hotkey.log"
MENUS_HASH="$(shasum -a 256 "$PROFILE_DIR/menus.json" | awk '{print $1}')"
LOG_HASH="$(shasum -a 256 "$PROFILE_DIR/hotkey.log" | awk '{print $1}')"
```

## 2. Rust, AccessKit, integration tests, and release build

Run the full Rust suites under the isolated `HOME` (single-threaded for the binary suite because theme/panel/layout tests share process globals) and require zero compiler warnings:

```sh
set -euo pipefail
HOME="$VERIFY_HOME" CFFIXED_USER_HOME="$VERIFY_HOME" \
  XDG_CONFIG_HOME="$VERIFY_HOME/.config" \
  CARGO_HOME="$REAL_CARGO_HOME" RUSTUP_HOME="$REAL_RUSTUP_HOME" \
  env -u KEYCLASH_DATA_DIR -u KEYCLASH_RENDERER -u KEYCLASH_LANG -u SA_USAGE_FILE \
  cargo test --locked --bin keyclash -- --test-threads=1

HOME="$VERIFY_HOME" CFFIXED_USER_HOME="$VERIFY_HOME" \
  XDG_CONFIG_HOME="$VERIFY_HOME/.config" \
  CARGO_HOME="$REAL_CARGO_HOME" RUSTUP_HOME="$REAL_RUSTUP_HOME" \
  env -u KEYCLASH_DATA_DIR -u KEYCLASH_RENDERER -u KEYCLASH_LANG -u SA_USAGE_FILE \
  cargo test --locked --test cli_validation

HOME="$VERIFY_HOME" CFFIXED_USER_HOME="$VERIFY_HOME" \
  XDG_CONFIG_HOME="$VERIFY_HOME/.config" \
  CARGO_HOME="$REAL_CARGO_HOME" RUSTUP_HOME="$REAL_RUSTUP_HOME" \
  env -u KEYCLASH_DATA_DIR -u KEYCLASH_RENDERER -u KEYCLASH_LANG -u SA_USAGE_FILE \
  cargo test --locked --test custom_only

cargo build --release --locked
```

Confirm profile silence immediately after the Rust tests:

```sh
set -euo pipefail
test "$(shasum -a 256 "$PROFILE_DIR/menus.json" | awk '{print $1}')" = "$MENUS_HASH"
test "$(shasum -a 256 "$PROFILE_DIR/hotkey.log" | awk '{print $1}')" = "$LOG_HASH"
test ! -e "$PROFILE_DIR/menus.lock"
```

## 3. Rendered native app and accessibility tree

When UI, layout, theme, or localization changed, render native screenshots into `$VERIFY_HOME/shots/` using the release binary under the isolated `HOME` (clearing inherited `KEYCLASH_RENDERER`, `KEYCLASH_LANG`, and `SA_USAGE_FILE`) and visually inspect every PNG before declaring a pass (check for clipping, overlap, and contrast at the default `1240×820` capture size):

```sh
set -euo pipefail
HOME="$VERIFY_HOME" CFFIXED_USER_HOME="$VERIFY_HOME" \
  XDG_CONFIG_HOME="$VERIFY_HOME/.config" \
  KEYCLASH_DATA_DIR="$VERIFY_HOME/shot-data" \
  env -u KEYCLASH_RENDERER -u KEYCLASH_LANG -u SA_USAGE_FILE \
  target/release/keyclash --screenshot "$VERIFY_HOME/shots/conflicts-light.png" --theme light

HOME="$VERIFY_HOME" CFFIXED_USER_HOME="$VERIFY_HOME" \
  XDG_CONFIG_HOME="$VERIFY_HOME/.config" \
  KEYCLASH_DATA_DIR="$VERIFY_HOME/shot-data" \
  env -u KEYCLASH_RENDERER -u KEYCLASH_LANG -u SA_USAGE_FILE \
  target/release/keyclash --welcome --screenshot "$VERIFY_HOME/shots/welcome-dark.png" --theme dark
```

Add targeted captures for the surface you changed (`--tab <conflicts|lookup|keyboard|all|apps|use|sources|settings>`, `--lang <locale>`, `--layout <name>`, `--panel <bundle-id>`, or `--renderer glow`).

- **Minimum-window & accessibility tree:** Confirm the AccessKit unit tests inside `src/ui.rs` pass (live regions, heading roles, keyboard navigation, localized controls, and `900×560` minimum-window layout assertions). Visually verify `900×560` with an interactive window resize when changing tight layouts, and inspect the native macOS accessibility tree interactively when available.
- **Native detector limit:** Impeccable's web detector does not validate Rust/egui; report that limit explicitly whenever referencing detector results.

## 4. CLI, MCP agent, and pre-migration isolation

Run the full CLI + JSON-RPC MCP round-trip under the disposable `HOME` (preventing reads of the caller's real `~/Library/Preferences/pbs.plist` and clearing inherited language, renderer, and usage-file overrides):

```sh
set -euo pipefail
HOME="$VERIFY_HOME" CFFIXED_USER_HOME="$VERIFY_HOME" \
  env -u KEYCLASH_RENDERER -u KEYCLASH_LANG -u SA_USAGE_FILE \
  PYTHONDONTWRITEBYTECODE=1 python3 scripts/check-agent.py target/release/keyclash
```

For changes touching `src/main.rs`, `src/layout.rs`, `src/sources.rs`, `src/agent.rs`, or `src/mcp.rs`, verify these invariants (also covered by `tests/cli_validation.rs`):

- Malformed or conflicting flags (`--tool=help --bogus --bundle=...`, `--layout='   ' --export=...`) exit `1` before `move_old_data()` migration or any file write.
- Unreadable (`chmod 000`) or malformed `settings.json` under `--tool lookup '{"keys":false}'` writes pure JSON on `stderr` and routes the read diagnostic to `hotkey.log`.

## 5. Static site SEO and script tests

Run whenever `site/` or `scripts/` changed (and before opening any PR):

```sh
set -euo pipefail
PYTHONDONTWRITEBYTECODE=1 python3 scripts/check-site-seo.py
PYTHONDONTWRITEBYTECODE=1 python3 -m unittest discover -s scripts -p 'test_*.py' -v
```

## 6. Evidence and cleanup

Remove the disposable directory after inspecting any screenshots and check repository cleanliness:

```sh
set -euo pipefail
rm -rf "$VERIFY_HOME"
git diff --check
git status -sb
```

Report the exact `git rev-parse HEAD`, exit status and counts for each suite, inspected screenshot filenames, profile-silence verification, and any untested native paths (for example, live Accessibility TCC prompts, physical global hotkeys, or signed in-place updater swaps). Keep release scripts (`scripts/release.sh`), site deploys (`scripts/deploy-site.sh`), git tags, and Homebrew tap workflows out of verification runs.
