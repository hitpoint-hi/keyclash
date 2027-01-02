# Planted-Bug Test Audit (`TEST_GAPS.md`)

Audit executed per the [`planted-bug-test-audit`](https://quotamaxxing.dev/#planted-bug-test-audit) playbook against Keyclash (`hitpoint-hi/keyclash`).

## Summary

- **Starting commit:** `128278211e60fda4570d3028ef44ea34958836bf`
- **Baseline test counts (isolated `HOME`, 0 warnings, 0 profile writes):**
  - `--bin keyclash`: `349 passed, 0 failed, 0 ignored`
  - `--test cli_validation`: `7 passed, 0 failed, 0 ignored`
  - `--test custom_only`: `1 passed, 0 failed, 0 ignored`
  - **Total baseline:** `357 passed, 0 failed`
- **Final test counts:** `361 passed, 0 failed` (`+4` observable-behavior regression tests in `#[cfg(test)]` modules)
- **Before score:** `6/10 caught`, `4/10 survived`
- **After score:** `10/10 caught`, `0/10 survived`
- **Pre-existing production edge cases noted (left untouched in this zero-production-diff PR):**
  - `src/remap.rs:898` (`Storage::undo_locked`): `undo_expected` compares `(plan_id, applied_at)` where `applied_at` uses 1-second Unix timestamp granularity (`now_secs()`). A same-second apply → undo → reapply of the same deterministic `plan_id` produces an identical `(plan_id, applied_at)` token; the new regression test verifies distinct timestamps (`+10s`), and narrowing that same-second collision window (e.g., via monotonic counter or nanosecond/UUID apply token) should be handled in a separate follow-up PR.

## Worst Miss & Visible User Impact

- **Worst miss:** **Bug #9 (`src/usage.rs:44`, `Store::rows`)** — changing the day-key range filter from `d.as_str() >= f` to `d.as_str() > f`.
- **Visible user impact:** Because `Range::Today` computes `from_day = Some(today)`, an exclusive `>` comparison silently drops **every shortcut press recorded today**, making the **Use -> Today** view show zero activity even while counting is enabled and working. For `Week` and `Month`, it also silently drops the earliest day of the requested window (affecting both the Use tab and the `usage` agent/MCP tool).
- **Why it survived:** The existing `counts_add_per_day_and_range` test recorded presses on `2026-11-01` and `2026-11-09`, then queried `Some("2026-11-03")` — never querying an exact boundary day (`from_day == recorded_day`) or `Range::Today.from_day(now)`.

## 10-Bug Audit Matrix

All 10 bugs were chosen from production code and frozen before reading any `#[cfg(test)]` module or `tests/` file. No bug was swapped out after testing. Each miss was closed in tests only, and every new test was empirically verified to fail when its bug was re-planted and pass when production code was restored.

| # | Module & File:Line | Behavior | Planted Bug | Before | After | Catching / New Test |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | `src/conflicts.rs:80` (`idle_tool`) | Multi-target `AppContext::Only(targets)` hotkey stays active while at least one target app is running | Change `targets.iter().all(...)` to `targets.iter().any(...)` | CAUGHT | CAUGHT | `conflicts::tests::contextual_conflicts_require_a_running_foreground_target` |
| 2 | `src/remap.rs:898` (`Storage::undo_locked`) | `undo_expected` verifies `applied_at` (1-second granularity) alongside deterministic `plan_id` so a stale UI undo from an earlier timestamp cannot revert a newer external remap of the same plan (same-second collisions remain a pre-existing edge case noted above) | Drop `&& last.applied_at == want_at` from the `expected` match check | **MISSED** | CAUGHT | **New:** `remap::tests::undo_expected_rejects_a_reapplied_plan_with_a_newer_timestamp` |
| 3 | `src/launchers/raycast_import.rs:683` (`parse_v2_payload`) | Skip hotkeys belonging to disabled Raycast 2.x extensions (`internalExtensions` / `nodeExtensions`) | Bypass `if v2_command_extension_disabled(...) { continue; }` | CAUGHT | CAUGHT | `launchers::tests::raycast_v2_rayconfig_import_extracts_hotkeys_scrubs_secrets_and_merges_with_plist` |
| 4 | `src/launchers/raycast.rs:101` (`read`) | Explicit live `com.raycast.macos.plist` key (including cleared/empty `raycastGlobalHotkey`) blocks stale `"Open Raycast"` from imported `.rayconfig` snapshot | Change `if primary.saw_global_key \|\| have_global` to `if have_global` | CAUGHT | CAUGHT | `launchers::tests::raycast_v2_rayconfig_import_extracts_hotkeys_scrubs_secrets_and_merges_with_plist` |
| 5 | `src/scan.rs:416` (`merge`) | Mark unobserved remembered/static menu items `retained_menu = true` when a live menu read was incomplete | Omit `s.retained_menu = true;` inside `if r.incomplete_live_bundles.contains(bundle)` | CAUGHT | CAUGHT | `scan::learn_tests::a_partial_read_does_not_invent_a_same_app_conflict_when_an_item_is_retitled`, `scan::learn_tests::partial_observations_still_support_remapping_and_confirmed_duplicates` |
| 6 | `src/ax.rs:213` (`Walker::finish`) | Browser menu cap (`per_menu_limit` or `MAX_MENU_DEPTH`) omits `MenuRead::titles` so truncated reads do not cause `merge()` to drop custom `NSUserKeyEquivalents` overrides | Drop `&& !self.titles_truncated` when building `MenuRead::titles` | **MISSED** | CAUGHT | **New:** `ax::tests::browser_truncation_omits_titles_so_custom_menu_overrides_stay_visible` |
| 7 | `src/hotkey.rs:732` (`Detector::flags`) | Peek double-tap requires a clean panel-key press from zero modifiers (`!self.was_any`), not releasing another modifier while holding the panel key | Drop `&& !self.was_any` from the clean-press edge guard | **MISSED** | CAUGHT | **New:** `hotkey::tests::releasing_another_modifier_while_holding_panel_key_does_not_open_peek` |
| 8 | `src/panel.rs:810` (`shortcut_from_egui`) | Text-editing chords (`⌘A`, `⌘C`, `⌘V`, `⌘←`, etc.) stay inside Peek's focused search filter instead of closing Peek to run/pass to the target app | Remove `if filter_focused && crate::usage::text_editing_key(&trigger).is_some() { return None; }` | CAUGHT | CAUGHT | `panel::tests::editing_chords_stay_in_the_focused_filter`, `panel::tests::focused_peek_filter_handles_select_all_and_replacement_text`, `panel::tests::horizontal_arrows_move_between_columns_or_edit_the_focused_filter` |
| 9 | `src/usage.rs:44` (`Store::rows`) | Inclusive day-key boundary filtering (`d.as_str() >= f`) so `Range::Today` and range start days include recorded presses | Change `d.as_str() >= f` to `d.as_str() > f` | **MISSED** | CAUGHT | **New:** `usage::tests::range_start_day_is_inclusive_including_today` |
| 10 | `src/agent.rs:187` (`report_json`) | `--report --json --custom-only` computes `used_triggers` from the full scan (`&r.shortcuts`) so built-in chords hidden by `--custom-only` are never offered as free keys | Change `used_triggers(&r.shortcuts)` to `used_triggers(&rows)` | CAUGHT | CAUGHT | `agent::tests::custom_only_filters_json_inventory_and_conflicts_but_checks_all_keys_for_availability` |

## Zero-Production-Diff Proof

Every planted mutation was reverted immediately after testing. The final diff against `128278211e60fda4570d3028ef44ea34958836bf` touches **zero** production lines — only `TEST_GAPS.md` and appended test functions inside existing `#[cfg(test)] mod tests` blocks in:

- `src/ax.rs` (lines after `#[cfg(test)]` at line 430)
- `src/hotkey.rs` (lines after `#[cfg(test)]` at line 774)
- `src/remap.rs` (lines after `#[cfg(test)]` at line 1008)
- `src/usage.rs` (lines after `#[cfg(test)]` at line 497)

Verify with:

```sh
git diff 128278211e60fda4570d3028ef44ea34958836bf --stat
git diff 128278211e60fda4570d3028ef44ea34958836bf -- src/
```

## Rollback

To roll back after merge:

```sh
git revert <commit-sha>
```

Or to discard the branch locally before merge:

```sh
git checkout main && git branch -D test/planted-bug-test-audit
```
