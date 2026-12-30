# Keyclash

**Find macOS keyboard shortcut conflicts, see which keys are free, and press Command twice to see the current app’s shortcuts.**

Keyclash is a free, MIT-licensed Mac utility for Apple Silicon and Intel. It is an independent project with no affiliation to the Steam game of the same name or to HotkeyClash.

[Download the latest release](https://github.com/hitpoint-hi/keyclash/releases/latest) · [Install with Homebrew](#install) · [keyclash.app](https://keyclash.app/)

<p>
  <img src="docs/screenshots/01-shortcut-conflict.png" width="32%" alt="Conflicts shows Rectangle and Wispr Flow using Option-M and lists free alternatives.">
  <img src="docs/screenshots/02-keyboard-map.png" width="32%" alt="The keyboard map marks free keys, app shortcuts, system-wide shortcuts, and conflicts for Shift-Command.">
  <img src="docs/screenshots/03-peek-in-safari.png" width="32%" alt="Peek in Safari filters the active app's shortcuts to actions that contain tab.">
</p>

## What it does

- **Conflicts & safe in-app remapping.** Find system-wide shortcuts that share the same keys or block an app menu shortcut. Click **Remap…** or a suggested free key to preview the exact diff, check for clashes in real time, apply safely with an automatic backup, and undo in one click for supported targets (macOS App Shortcuts via `NSUserKeyEquivalents`, AeroSpace, OmniWM, and `skhd`).
- **Keyboard map and lookup.** Hold or select modifiers to see which combinations are free, used, or blocked. Click any free key to remap an active conflict directly onto it, or type and record a shortcut to see what uses it.
- **All shortcuts and By app.** Browse scanned shortcuts, filter by scope, or see what Keyclash found for a specific app. Export the filtered All shortcuts list as Markdown or CSV.
- **Peek.** Press Command twice to see shortcuts for the app in front. Search the list, star a shortcut, or press Return to run the selected shortcut.
- **Use.** Turn on counting to see shortcut presses by app and day. A press count alone cannot tell you whether the action ran.
- **Agent tools.** Export a JSON inventory or connect through MCP. Preview, apply, and undo supported shortcut changes. See the [agent guide](docs/AGENT-GUIDE.md).

## Install

The current release is **v0.1.9**. It runs on macOS 11 or later. The universal app supports Apple Silicon and Intel, is signed with an Apple Developer ID, and is notarized by Apple. Testing so far covers one Apple Silicon Mac on macOS 27.

**Homebrew**

```sh
brew install --cask hitpoint-hi/tap/keyclash
```

**GitHub Releases**

Download [Keyclash.zip](https://github.com/hitpoint-hi/keyclash/releases/latest/download/Keyclash.zip). Unzip it and move Keyclash to Applications.

1. Open Keyclash. Click **Start** on the welcome page.
2. Click **Ask macOS for permission**. Enable Keyclash in Accessibility to read live menus and use Peek.
3. If **Where we looked** shows blocked app settings, you can enable Full Disk Access in **System Settings → Privacy & Security**. Then click **Scan again**.

## Language

Keyclash follows the first supported language in your macOS list. Choose English, 简体中文, 繁體中文, 日本語, 한국어, Español, Deutsch, or Français under **Settings → Language**. For one run, use `--lang` or `KEYCLASH_LANG` with `auto`, `en`, `zh-Hans`, `zh-Hant`, `ja`, `ko`, `es`, `de`, or `fr`. Regional tags such as `zh-TW` and `es-MX` also work.

## Updates

The installed app checks `keyclash.app/version.json` automatically at most once every 24 hours. When an update is available, direct installs can click **Update to vX.Y.Z** to download, verify (SHA-256 and Apple Developer ID signature), replace `Keyclash.app` in place, and relaunch. Homebrew installs show a button to copy `brew upgrade --cask keyclash`. **Skip this version** hides that release. You can check manually or turn off automatic checks under **Settings → Updates**.

Quit Keyclash before you update.

- **Homebrew.** Run `brew upgrade --cask keyclash`.
- **ZIP download.** Replace Keyclash in Applications with the copy from the new ZIP.

If you upgrade from 0.1.0, macOS may ask for Accessibility permission again because the app signature changed.

## Report a missed shortcut or bug

- [Report a missed shortcut](https://github.com/hitpoint-hi/keyclash/issues/new?template=missed-shortcut.yml) if Keyclash missed a binding or showed it incorrectly.
- [Report a bug](https://github.com/hitpoint-hi/keyclash/issues/new?template=bug-report.yml) with the steps that led to the problem.

## Where the shortcuts come from

- macOS keyboard shortcut settings, built-in defaults, and Globe/Fn settings.
- App preferences in plist and JSON files, including custom menu shortcuts stored under `NSUserKeyEquivalents`. Some sandboxed preferences require Full Disk Access.
- Configuration files for AeroSpace, OmniWM, skhd, Karabiner-Elements, and Wispr Flow. Keyclash also reads user bindings from Visual Studio Code, Cursor, and Windsurf.
- App-specific sources include Rectangle defaults, supported Spaceman defaults, ChatGPT desktop dictation, Maccy settings, and Zethos quick entry. Keyclash includes its own Peek shortcut.
- Read-only launcher sources include Keyboard Maestro macro hotkeys, BetterTouchTool keyboard shortcuts, and Raycast's plaintext preferences (launcher hotkey, double-tap modifiers, and Hyper Key) plus optional user-imported `.rayconfig` exports for Raycast 1.x and 2.x command and extension hotkeys.
- Menu files inside app bundles, shortcuts found in Electron app code, and live menus of open apps with Accessibility permission. Keyclash can reuse previously read menus for the same installed app version.

**Where we looked** shows the scan results for each source. A shortcut assignment can exist even when the app or action is inactive.

### New in v0.1.9

- **Resolve conflicts in Keyclash.** Pick a free key, preview the change, and remap a supported shortcut. You can undo it in one click. [#38](https://github.com/hitpoint-hi/keyclash/pull/38)
- **Eight languages.** The Mac app follows your macOS language settings or lets you choose English, 简体中文, 繁體中文, 日本語, 한국어, Español, Deutsch, or Français. [#41](https://github.com/hitpoint-hi/keyclash/pull/41)
- **More Raycast shortcuts.** Keyclash detects double-tap modifiers and Hyper Key. You can also import a `.rayconfig` export to check command and extension hotkeys. [#37](https://github.com/hitpoint-hi/keyclash/pull/37)
- **All clear.** The Conflicts tab shows a quiet confirmation when a complete scan finds no conflicts. [#39](https://github.com/hitpoint-hi/keyclash/pull/39)
- **Adaptive Dock icon.** macOS now adjusts the Keyclash icon to match your Dock appearance. [#36](https://github.com/hitpoint-hi/keyclash/pull/36)

### New in v0.1.8

- **In-place self-updates.** Direct installs can now click **Update to vX.Y.Z** in the update banner or **Settings → Updates** to download over HTTPS, verify the release SHA-256 and Apple Developer ID signature, atomically replace `Keyclash.app` in place, and relaunch—instead of downloading a separate copy to `~/Downloads`. Homebrew installs continue to offer a copyable `brew upgrade --cask keyclash` button. [#33](https://github.com/hitpoint-hi/keyclash/pull/33)

### New in v0.1.7

- **Simplified Chinese interface.** Added automatic language detection and Simplified Chinese support. [Issue #28](https://github.com/hitpoint-hi/keyclash/issues/28), [#31](https://github.com/hitpoint-hi/keyclash/pull/31)
- **OpenGL fallback for non-Metal Macs.** Keyclash detects whether a Metal device is available and automatically falls back to OpenGL (`glow`) on older non-Metal Macs so the main window, Settings, and Peek still open. Use `--renderer glow` or `KEYCLASH_RENDERER=glow` to force OpenGL directly. [Issue #26](https://github.com/hitpoint-hi/keyclash/issues/26), [#30](https://github.com/hitpoint-hi/keyclash/pull/30)
- **Security and site metadata.** Patched `serde_json` and `url` advisories and added `llms.txt` site metadata and PR CI checks. [#27](https://github.com/hitpoint-hi/keyclash/pull/27), [#29](https://github.com/hitpoint-hi/keyclash/pull/29)

### New in v0.1.6

- **Launcher and automation shortcuts.** Scan Keyboard Maestro macro hotkeys, BetterTouchTool keyboard shortcuts, and Raycast's launcher hotkey when it is stored in plaintext preferences. [#19](https://github.com/hitpoint-hi/keyclash/pull/19)
- **Installed tools only.** Keyclash ignores shortcut configs left by uninstalled tools. [#20](https://github.com/hitpoint-hi/keyclash/pull/20)
- **Fewer false conflicts.** The scanner treats omitted `NIBArchive` modifier masks as zero and limits nib scans to main menus. It skips cleared Rectangle defaults and respects Rectangle's Todo Mode setting. The quick scan reads sandboxed MacShot and Maccy preferences. Conflict checks use the running state of Keyboard Maestro Engine and shortcut daemons and show distinct same-app duplicates. [#21](https://github.com/hitpoint-hi/keyclash/pull/21), [#22](https://github.com/hitpoint-hi/keyclash/pull/22)
- **More accurate shortcuts and free keys.** Keyclash skips stale OmniWM `settings.toml` files when `settings.luau` is present. It reads editor JSONC configs and improves shortcut detection in nested JSON hotkey preferences and in 1Password 8. Free-key results match the active keyboard layout, including Colemak. Suggestions exclude reserved combinations. Peek supports selecting and replacing its filter text. [#21](https://github.com/hitpoint-hi/keyclash/pull/21), [#22](https://github.com/hitpoint-hi/keyclash/pull/22), [#23](https://github.com/hitpoint-hi/keyclash/pull/23)
- **Update banner.** Keyclash checks `keyclash.app/version.json` for releases. It saves the last check time across restarts and waits 24 hours before checking again automatically. The banner lets Homebrew users copy the upgrade command and ZIP users download the new version. **Skip this version** hides that release. [#24](https://github.com/hitpoint-hi/keyclash/pull/24)

### New in v0.1.5

- **Services and Quick Actions.** The scanner reads configured shortcuts in `NSServicesStatus` in `~/Library/Preferences/pbs.plist`. [Issue #10](https://github.com/hitpoint-hi/keyclash/issues/10)
- **Custom only.** Filter Look up keys, All shortcuts, and By app to shortcuts from user settings and config files. Use `--custom-only` in CLI reports and Markdown exports. [Issue #12](https://github.com/hitpoint-hi/keyclash/issues/12)
- **Keyboard layout in reports.** Reports include the active layout name and its input source ID when macOS provides it. [Issue #11](https://github.com/hitpoint-hi/keyclash/issues/11)

### Known gaps

Raycast keeps command and extension hotkeys (and on Raycast 2.x, the launcher hotkey) inside encrypted local databases. To include them in Keyclash, run **Export Settings & Data** in Raycast and import the `.rayconfig` file in **Settings → Raycast** (your export password is used once in memory and never saved; only shortcut bindings and command names are kept). Check Alfred and Hammerspoon shortcuts in those tools. [Issue #13](https://github.com/hitpoint-hi/keyclash/issues/13)

## Compare shortcut tools

| Feature | Keyclash | [HotkeyClash](https://github.com/Wunderlandmedia/HotkeyClash) | [KeyClu](https://github.com/Anze/KeyCluCask) | [CheatSheet](https://www.mediaatelier.com/en/LandingCheatSheet/) | [KeyCue](https://ergonis.com/en/keycue/features/) | [ShortcutDetective](https://www.irradiatedsoftware.com/labs/) | [macOS System Settings](https://support.apple.com/guide/mac-help/keyboard-shortcuts-mchlgtd_kbd01/mac) |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Main use | Scan for clashes and find free keys | Scan for clashes and test a live keypress | Browse shortcuts, with bookmarks | Show the active app’s shortcuts | Browse app, system, and macro shortcuts | Identify the app that received a keypress when detectable | View and edit macOS shortcuts |
| Free-key keyboard map | Yes | No | No | No | No | No | No |
| Active-app shortcut sheet | Double-Command Peek with search and Return to run | No | Double-Command and hold by default | Hold Command | Hold Command by default | No | No |
| Services shortcuts | Reads configured Services shortcuts | Reads Services shortcuts | No documented Services scan | No | No documented Services scan | Live press only | View and edit in Services |
| Examples of config sources | AeroSpace, OmniWM, skhd, Karabiner-Elements, Wispr Flow | Karabiner-Elements, skhd, Alfred, BetterTouchTool, Keyboard Maestro, Hammerspoon, Obsidian | skhd, custom lists | Active app menus | App menus and macro shortcuts | Live press only | macOS keyboard settings |
| CLI and export | CLI reports, JSON and Markdown, table export to Markdown or CSV | Markdown report export | CLI options and Markdown export for app shortcuts | No | Custom shortcut sets | No | No |
| Local MCP for supported remaps | Preview changes and undo them | No documented MCP | No documented MCP | No | No documented MCP | No | No |
| Availability | Free, MIT. macOS 11+ | Free, GPL-2.0. macOS 14+ | Free, BSD-3-Clause-Clear | Discontinued. The developer lists Sonoma and later as unsupported | Paid | Legacy v1.0. The vendor lists Mac OS X 10.6 as its minimum | Included with macOS |
| Homebrew | `brew install --cask hitpoint-hi/tap/keyclash` | `brew install --cask hotkeyclash` | `brew install --cask keyclu` | Discontinued | `brew install --cask keycue` | No documented cask | Built in |

## FAQ

### How does Keyclash differ from KeyClu, KeyCue, and HotkeyClash?

KeyClu and KeyCue focus on browsing shortcuts. HotkeyClash scans for clashes and can test which app receives a keypress. Keyclash combines a source-based conflict scan, a free-key map, and an active-app Peek panel. Its scan can show likely owners. It cannot prove which app received a press.

### Why does Keyclash ask for Accessibility and Full Disk Access?

Accessibility lets Keyclash read live menus, listen for the double-Command gesture, and send the selected shortcut when you press Return in Peek. The listener passes events through unchanged and stops when Peek and usage counting are both off. File scans work without Accessibility. Full Disk Access is optional and lets Keyclash read preferences in some sandboxed apps.

### Does Keyclash send my shortcut data anywhere?

Keyclash includes no analytics or telemetry. The optional update check reads `keyclash.app/version.json`. The site receives the usual connection information, including your IP address, and the request identifies Keyclash as the client. Disable automatic checks in **Settings → Updates**. An external agent you connect can receive the tool results.

### Does Keyclash read Raycast, Alfred, BetterTouchTool, Keyboard Maestro, or Hammerspoon shortcuts?

Keyclash reads enabled hotkeys from Keyboard Maestro's macro file and keyboard shortcuts from the supported BetterTouchTool local database schema. If no BetterTouchTool database is present, put a `.bttpreset` or JSON preset export in `~/Library/Application Support/BetterTouchTool/` to include its bindings as estimates. For Raycast, Keyclash reads plaintext launcher and Hyper Key preferences (`com.raycast.macos.plist` and `com.raycast.macos.v1.plist`) automatically, and you can import a `.rayconfig` file from Raycast's **Export Settings & Data** in **Settings → Raycast** to include Raycast 1.x and 2.x command, extension, quicklink, and window-management hotkeys. Check Alfred and Hammerspoon shortcuts in their own settings.

### Is this the Keyclash game on Steam?

Keyclash here is the macOS shortcut utility at [keyclash.app](https://keyclash.app/). The Steam game is a separate project.

## Privacy

- Shortcut scans, counts, and backups stay on this Mac. Update checks send no shortcut data. Turn off automatic checks in **Settings → Updates**.
- When you connect an external agent, that client receives the tool results. Its provider and privacy settings control further transmission.
- The key listener reads each key press and gives it back unchanged.
- It also sees that a mouse button went down, so a ⌘-click does not open Peek. It does not read where you click or which button. It does not count or store clicks.
- The use counter is off until you turn it on. It counts only key presses with ⌘, ⌃, ⌥ or 🌐. It does not record what you type.

Keyclash keeps its data in `~/Library/Application Support/Keyclash/`:

| File | Content |
|---|---|
| `settings.json` | The panel key, language preference, update check settings, use counter choice, and welcome state |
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
cargo run -- --lang zh-Hant                 # use Traditional Chinese for this run
cargo run -- --renderer glow                # force the OpenGL fallback renderer (auto, wgpu, or glow)
```

The commands above use the source on `main`. The `--custom-only` flag also works with plain `--report` and `--report --dump`.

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
