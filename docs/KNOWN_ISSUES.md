# Reported demo issues

The learner authorized fixes after the initial demo review. Entries below distinguish verified changes from remaining limitations.

## FH-001: Installed games and applications appear as individual cleanup files

- **Priority:** High.
- **Status:** Implemented and verified for recognized Steam and Epic Games installations.
- **Example:** A large installed game, such as the learner's Forza Horizon example, contains many internal files. The current catalog categorizes and displays those files individually.
- **Problem:** Internal installation files are presented as independent cleanup candidates, although the user's intended cleanup unit is the complete installed game or application.
- **Expected behavior:** Present the installation as one coherent unit for review and cleanup. Do not treat its constituent files as independent unwanted-file candidates.
- **Fix:** Read Steam library/app manifests and Epic `.item` manifests. Each recognized installation becomes one Games item with an aggregate size, launcher, and contained-file count. Its internal files and recognized launcher manifests are excluded from standalone cleanup rows. Counts now describe catalog items, not the physical file count inside games.
- **Quarantine:** Whole installations can be marked. Old marks on internal game files are cleared with a notice, never promoted into selecting the complete installation. Other quarantine marks survive the additive schema migration.
- **Limits:** Requires readable, supported launcher metadata and a new scan. Other launchers, portable programs, missing/malformed manifests, and general Windows application detection are not covered. No game uninstall or real deletion is implemented.

## FH-002: A new page retains the previous page's scroll position

- **Status:** Fixed and verified in the native window.
- **Fix:** Reset the list after an accepted page/category/sort response and Svelte DOM update. Background refreshes preserve the user's scroll. Backend page clamping also resets the position.
- **Verification:** Next and previous pages, category and sort changes, and live-update scroll preservation are covered by the desktop smoke check with more than 200 items.

## FH-003: Catalog interaction feels slow while scanning

- **Status:** Measured bottlenecks improved; real-library feedback remains useful.
- **Findings:** Repeated schema writes on read connections, unindexed sorting, redundant aggregates, a Python lock held across full catalog reads, complete snapshots on every progress poll, and per-row formatter construction.
- **Fix:** Separate connection opening from schema initialization; indexed page queries; short read transactions outside the writer's Python lock; lightweight revision/progress polling; cached formatters; larger bounded write batches. Ordinary files are published before measuring a large game.
- **Evidence and tradeoffs:** See [PERFORMANCE.md](performance/PERFORMANCE.md). Reading a 300,000-row catalog improved substantially in the diagnostic; indexes increase storage and write cost. This does not establish a faster full-disk traversal.

## FH-004: One desktop smoke run did not complete

- **Status:** Observed once during development; not reproduced on the next instrumented run.
- **Action:** Stopped only the owned test process. Added per-step diagnostics, a distinct test-window title, and a 75-second traceback/exit watchdog so the test cannot wait indefinitely. Subsequent 26-step native run passed.
- **Limit:** The original cause is undetermined. A repeat should be investigated using `.cache/desktop-smoke-trace.log`; a passing retry alone does not establish the cause.

## FH-005: Intermittent brightness shift and reduced pointer smoothness

- **Status:** Resolved in the current demo. The user confirmed that the freezes no longer occur with the restored hover feedback. The underlying display behavior was not measured.
- **Trigger:** Sometimes hovering the In quarantine card appears to change brightness, followed by pointer movement feeling like 60 Hz. The user confirmed that scanning is unrelated and the freezes persist after moving away from the card. Whether brightness affects the entire display still needs confirmation.
- **Inspection:** The original quarantine card changed border color and navigation buttons changed background and text color. A shared button rule animated those properties over 140 ms. The chart used an immediate opacity change, a separate effect. The app defines no whole-window brightness effect, and these hover rules do not call Python.
- **Diagnostic:** `start-demo.ps1 -SoftwareRendering` passes WebView2's `--disable-gpu` flag through a process-local environment variable. Compare with a normal launch, closing the app between runs. This is an optional development test, not a confirmed fix or a production default; software rendering can also be slower. No Windows, driver, HDR, or VRR settings are changed.
- **Isolation:** Software rendering uses `.cache/webview-software` so its browser arguments do not conflict with a running normal WebView2 profile. The initial shared-profile test failed to initialize with `0x8007139F`.
- **Follow-up:** The user reported that software rendering did not remove the freezes. Removed the In quarantine card's hover border-color change for a separate comparison.
- **Hover comparison:** The user confirmed that removing the quarantine card's hover highlight prevented that card from triggering freezes, while categories still triggered them. Removed hover background/text changes from navigation buttons and hover opacity changes from the category distribution bar for the next comparison. Active-category styling and click behavior remain. The underlying rendering cause is still unconfirmed.
- **Restored feedback:** The user confirmed that the category changes also removed the freezes. The card and sidebar now switch to their original hover colors instantly. The chart now highlights a segment with an inset line and keeps its opacity constant. The user verified the combined change in the running app. The original color transitions and opacity changes are the suspected triggers for their respective controls.
- **Hover check:** WebView2 applied the three restored styles immediately and reverted them when the simulated hover was cleared. The check used the compiled CSS with a test attribute after a DevTools call timed out. Quarantine and chart navigation worked on local fixtures.
- **Software-rendering checks:** Launcher argument/default checks passed. The native diagnostic run passed all 26 interaction checks with screenshot capture omitted. The preceding run stalled at a DevTools screenshot capture and was stopped by the watchdog. That capture-path failure remains unresolved.

## M3 tree scan follow-up

- **C: namespace coverage.** Microsoft Store Python exposes a virtualized view of some paths. Use a non-Store Python for comparisons with tools that enumerate the native namespace. MFT handles WOF-backed files by querying the visible stream. In the validation run, the two strategies agreed on skip markings for shared file paths. Run `python -B tools/compare_m3_paths.py 'C:\'` under one elevated token for both strategies. Use `--include-paths` to diagnose large exclusive branches locally. [Measurements](performance/BENCHMARKS.md#сравнение-после-исправления-wof)
- **D: driver compatibility.** The driver returned Windows error 50 for raw MFT access. Descending NTFS record IOCTL produced a complete tree in the previous elevated series. The same retry now covers late failures after raw records were consumed, with a fresh index. Tests cover early and late dispatch. Live verification of the new late retry remains open.
- **Consistency and performance.** The scanner reads a live volume. ACL failures, reparse and offline boundaries, and mutations between reads can produce partial results or different metadata. The validation run on C: took 33.117 seconds. Two earlier backend runs finished within 30 seconds with less than 0.4 seconds of margin. Full-window MFT timing and repeated runs under different load remain open. [Benchmarks](performance/BENCHMARKS.md)
