# Keyclash

Keyclash finds keyboard shortcuts on your Mac, shows where system-wide shortcuts clash, and helps you find a free key combination.

[Download the latest release](https://github.com/hitpoint-hi/keyclash/releases/latest) · [keyclash.app](https://keyclash.app)

<img src="assets/icon-512.png" alt="Keyclash app icon" width="96">

## What it does

- **Conflicts.** Find system-wide shortcuts that share the same keys or block an app menu shortcut. See where to change the keys and which alternatives are free.
- **Keyboard map and lookup.** Hold or select modifiers to see which combinations are free, used, or blocked. Type or record a shortcut to see what uses it.
- **All shortcuts and By app.** Browse scanned shortcuts, filter by scope, or see what Keyclash found for a specific app. Export the filtered All shortcuts list as Markdown or CSV.
- **Peek.** Press Command twice to see shortcuts for the app in front. Search the list, star a shortcut, or press Return to run the selected shortcut.
- **Use.** Turn on counting to see shortcut presses by app and day. A press count alone cannot tell you whether the action ran.
- **Agent tools.** Export a JSON inventory or connect through MCP. Preview, apply, and undo supported shortcut changes. See the [agent guide](docs/AGENT-GUIDE.md).

## Install

Keyclash is signed with an Apple Developer ID and notarized by Apple.

1. Install Keyclash with either method.
   - **Homebrew.** Run `brew install --cask hitpoint-hi/tap/keyclash`.
   - **ZIP download.** Download [Keyclash.zip](https://github.com/hitpoint-hi/keyclash/releases/latest/download/Keyclash.zip). Unzip it and move **Keyclash** to Applications.
2. Open Keyclash and click **Start** on the welcome page.
3. Click **Ask macOS for permission** and enable Keyclash in Accessibility. Keyclash uses this permission to read live menus and open Peek with the keyboard. Keyclash can still scan files without it.
4. If **Where we looked** shows blocked app settings, you can enable Keyclash under **System Settings → Privacy & Security → Full Disk Access**. Then click **Scan again**.

Keyclash runs on Apple Silicon and Intel Macs. Testing so far covers one Apple Silicon Mac on macOS 27.

## Updates

Keyclash checks GitHub on startup and once a day while the app is open. When a new version is available, **View release** opens its download page. **Dismiss** hides the notice for that version. You can check manually or turn off automatic checks under **Settings → Updates**.

Quit Keyclash before you update.

- **Homebrew.** Run `brew upgrade --cask keyclash`.
- **ZIP download.** Replace Keyclash in Applications with the copy from the new ZIP.

If you upgrade from 0.1.0, macOS may ask for Accessibility permission again because the app signature changed.

## Report a missed shortcut or bug

- [Report a missed shortcut](https://github.com/hitpoint-hi/keyclash/issues/new?template=missed-shortcut.yml) if Keyclash missed a binding or showed it incorrectly.
- [Report a bug](https://github.com/hitpoint-hi/keyclash/issues/new?template=bug-report.yml) with the steps that led to the problem.

## Where the shortcuts come from

- macOS keyboard shortcut settings and defaults
- App settings files (plist and JSON), also of sandboxed apps
- Config files of AeroSpace, OmniWM, skhd, Karabiner-Elements and Wispr Flow
- Menu files inside app bundles, and the code of Electron apps
- Live menus of open apps, read through the Accessibility permission

The "Where we looked" tab shows the count from each source.

## Privacy

- Shortcut scans, counts, and backups stay on this Mac. Update checks request public release information from GitHub without sending your shortcut data. Turn off automatic checks in **Settings → Updates**.
- When you connect an external agent, that client receives the tool results. Its provider and privacy settings control further transmission.
- The key listener reads each key press and gives it back unchanged.
- It also sees that a mouse button went down, so a ⌘-click does not open Peek. It does not read where you click or which button. It does not count or store clicks.
- The use counter is off until you turn it on. It counts only key presses with ⌘, ⌃, ⌥ or 🌐. It does not record what you type.

Keyclash keeps its data in `~/Library/Application Support/Keyclash/`:

| File | Content |
|---|---|
| `settings.json` | The panel key, the use counter choice, and that you read the welcome page |
| `usage.json` | Press counts per day, app and key combination. No typed text. |
| `favorites.json` | Starred shortcuts |
| `menus.json` | Menus read from apps on earlier scans |
| `menus.lock` | Coordinates concurrent menu-cache updates |
| `hotkey.log` | Short log of the key listener |
| `agent/` | Remapping proposals, recovery history, and config backups. These can contain config commands. |

## Build and run

Keyclash is a Rust app (egui / eframe) for macOS.

```sh
cargo run                                   # open the window
cargo test                                  # run the unit tests
cargo run -- --report                       # print the clashes, no window
cargo run -- --report --dump                # print each shortcut as a tab-separated row
cargo run -- --report --json                # JSON inventory, conflicts, source status, and free keys
cargo run -- --report --json --custom-only  # only shortcuts from user settings and config files
cargo run -- --export clashes.md --custom-only  # save custom shortcut clashes as Markdown
cargo run -- --tool help                    # list the ten agent tools and their arguments
cargo run -- --mcp                          # local MCP server over stdin/stdout
cargo run -- --install                      # make ~/Applications/Keyclash.app and open it
cargo run -- --bundle dist                  # make dist/Keyclash.app, for a download
cargo run -- --screenshot shots/now.png     # draw the window to a PNG and exit
cargo run -- --screenshot x.png --tab lookup --lookup "cmd shift t"   # a tab, with lookup text
cargo run -- --screenshot x.png --tab apps --app bobko.aerospace        # By app with one app selected
```

Use **Custom only** in Look up keys, All shortcuts, or By app to audit shortcuts from user settings and config files.
The `--custom-only` flag also works with plain `--report` and `--report --dump`.

Only the installed app counts key presses.

After building, run `python3 scripts/check-agent.py target/debug/keyclash` to check the CLI
and the MCP propose/apply/undo flow. This check reads installed shortcut sources but writes
only a disposable skhd config and a separate Keyclash data folder.

For isolated QA, set `KEYCLASH_DATA_DIR` to a temporary directory before starting the app.
Settings, favorites, counts, menus, and logs then use that directory. Migration from the normal profile is disabled.
Earlier menu records without an app identity remain stored but need a new live read before reuse.

For design work, read [PRODUCT.md](PRODUCT.md), [DESIGN.md](DESIGN.md), and [Impeccable setup](.impeccable/README.md).
Run `scripts/setup-design.sh` to link the shared skill and repair the Codex hooks.

## More

- [Website source](site/)
- [IDEAS.md](IDEAS.md): the backlog
- [assets/make_icon.swift](assets/make_icon.swift): the script that draws the icon

## License

Keyclash is released under the [MIT License](LICENSE).
