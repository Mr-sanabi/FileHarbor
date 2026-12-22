# M6.C validation

Base commit: `c5b49e5` from `origin/main`. Validated on Windows on local
NTFS C: and D: drives. Release resources, the MFT scanner, and the build
script are unchanged from the base.

| Checkpoint | Result |
|---|---|
| D1 Compatibility | The live window rejected missing folders and file paths before scanning. A read-only FAT fixture appeared as a disabled, labeled drive in Open. A typed path to that volume produced an NTFS compatibility message. |
| D2 Functional acceptance | A controlled NTFS folder passed Scan, Rescan, Stop, state restoration, Images, preset and custom extension searches, and Duplicates. Shift+F10, the menu key, right-click, and Show in Explorer opened the expected Windows UI. Rename, cancelled rename, and Delete passed on disposable files. |
| D3 UI polishing | Checked startup and results at 96, 120 and 144 DPI in a test build, narrow and wide resize, and the Win32 Tab traversal order. Repeated resize also passed in both themes in the regular build. Unsupported drive cards no longer display a Scan action. The Directory picker opened and could be cancelled. |
| D4 Documentation | English README and draft v1.0.0 release notes are ready. The README reserves space for the demo. |
| D5 Validation | All 76 Rust tests, formatting, and the release build passed. On the final build both readers returned the same five nodes with no errors or skips on the NTFS fixture. |

## Release integration

`release/1.0` and `m6/product-polishing` were merged on December 22, 2026,
and the final app icon was added. These checks ran on the merged build.

| Check | Result |
|---|---|
| Rust tests | All 77 tests and formatting passed. |
| DLL search | With copies of 76 system DLLs next to the executable, the window loaded none of them. Eight broken DLLs were ignored as well. |
| Icon | The title bar and taskbar icons match the supplied PNG files pixel for pixel at 100% scaling. Windows renders the icon of the executable at 16 to 256 px. |
| Main window | Scan, navigation, sorting, filters, menus, themes, Images, Duplicates, the start screen and the folder picker passed with real mouse and keyboard input. |
| File actions | Open, Show in Explorer, Properties, Rename, Cut, Paste and Delete passed on a disposable folder. A changed selection and a redirected parent folder were rejected. |
| Unsupported paths | A missing folder, a file path and a read-only FAT volume each showed their own message. The FAT drive could not be selected. |
| Scaling | At 125%, 150% and 200%, the layout, fonts and icon sizes followed the DPI. A test build forwarded the DPI message to the release code; no display settings were changed. |
| Repeated scans | 13 scans of C: and D:, four of them stopped, ran in one session. Handles, GDI and USER objects did not grow. |

## Remaining release checks

- Confirm **Restart as administrator** and the UAC prompt by hand.
- Check extraction and first launch on clean Windows 10 and Windows 11
  systems after the release artifacts are available.
- The directory picker was opened and cancelled. Selecting a different
  folder through the dialog and moving a live window between monitors
  with different DPI settings were outside this validation run.
- Add the actual demo and download links before publication. Review
  [Release notes](RELEASE_NOTES.md) alongside the release artifacts.
- Large Rescan working sets can still exceed the historical 600 MB goal.
  One C: Rescan during acceptance peaked at about 663 MB. See the
  [historical comparisons](README.md#integrated-refresh-and-toolbar-validation)
  for paired runs.

No tag, push, or publication was performed.
