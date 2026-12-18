# Rust + Win32 migration validation

The migration was measured against the Rust prototype preserved in
`0c02a26`. Both release builds used strict MFT IOCTL with the same elevated
Windows session. The runner alternated builds across five rounds per C: and
D:. The scans used live volumes and kept the Windows caches intact.
All 20 runs reached the tree-ready signal and exited successfully.

| Volume | Build | Ready min / median / max (s) | Median peak working set (MiB) |
|---|---|---:|---:|
| C: | Rust prototype | 9.60 / 10.02 / 10.16 | 1,501.4 |
| C: | Rust Win32 | 9.87 / 9.93 / 10.11 | 1,518.2 |
| D: | Rust prototype | 3.25 / 3.28 / 3.40 | 633.7 |
| D: | Rust Win32 | 3.33 / 3.35 / 3.53 | 642.2 |

The migrated build's median was 0.9% faster on C: and 2.1% slower on D:.
Median peak working set rose 1.1% on C: and 1.3% on D:. The tree retains
timestamps and NTFS identities for duplicate detection and Shell action
validation. Compacting the metadata brought C: from about 1,550 MiB in
the initial migration build to 1,518 MiB in the final series.

The previous Python GUI series measured 41.09 s and 13.72 s for WebView2,
and 40.96 s and 11.88 s for native Win32 on C: and D: respectively.
That series ran on a different day. It provides historical context for the
stack decision. The table above compares builds in the same series.

## Functional validation

- The final Rust and archived Python MFT/IOCTL trees matched on the
  12-node NTFS fixture, including paths, logical and allocated totals,
  hard links, Unicode, sparse and compressed files, reparse skips and
  partial results.
- The Rust suite passed 16 tests. It includes SHA-256, duplicate search,
  hard-link accounting, file replacement detection, and Windows name
  validation.
- The Win32 smoke checks cover the timer, theme toggle, tree navigation,
  extension and Images filtering, recursive duplicates, the ordinary Shell
  helper, refresh and cancellation.

Run `tools/benchmark-native.ps1 -BaselineExecutable <path>` from an elevated
PowerShell to reproduce the comparison. The runner saves individual measurements,
phase timings, counts, errors and skips in .cache/native-benchmarks/.
