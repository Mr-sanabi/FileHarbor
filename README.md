# FileHarbor

FileHarbor is a native Windows disk-space analyzer written in Rust. It reads
the NTFS Master File Table (MFT) and displays a tree with logical and allocated
sizes, file and folder counts, and each directory's share of its parent.

## Build and run

Use 64-bit Windows 10 or 11 and Rust 1.85 or newer. Releases are built with
`x86_64-pc-windows-gnu`, which needs nothing else: it links with the LLD in
the toolchain. The MSVC toolchain also needs the Visual Studio C++ Build Tools
and the Windows SDK. Run from the repository root:

```powershell
.\build.ps1
```

Launch FileHarbor from PowerShell. If the application is running with ordinary
permissions when you choose **Scan / Refresh**, it offers to restart as
administrator and scan the selected location. Windows may ask you to confirm
the restart. The scanner opens the NTFS volume for read-only access.

```powershell
.\rust-native\target\release\FileHarbor.exe
```

Open **Select location** and choose a local NTFS drive under **Drives** or
choose a folder under **Directory**, then click **Scan** or **Refresh**.
The folder picker runs with ordinary Explorer permissions.
To start immediately at a known path:

```powershell
.\rust-native\target\release\FileHarbor.exe --mft-reader ioctl --scan-root D:\
```

IOCTL is the default MFT reader. `--mft-reader raw` selects raw extent
reading where the volume supports it. Reader errors appear in the status
line. **Stop** cancels the current operation, and the elapsed timer freezes
when the operation ends.

## Package a release

```powershell
.\tools\package-release.ps1
```

It needs a clean working tree and Rust 1.92.0 for `x86_64-pc-windows-gnu`. It
writes the archive and its SHA-256 to `dist\`. The same commit gives the same
archive on every run. `THIRD-PARTY-NOTICES.txt` lists what this toolchain
links into the executable, so update both together.

## Explore results

- Click a column header to sort. Use the expansion control or the arrow
  keys to browse a branch. A **≥** marks a partial size.
- Select a directory to filter its immediate children by extension or
  choose **Images**. **Duplicates** searches its subtree using file size and
  SHA-256. Files above 64 KiB are first compared by their first and last
  4 KiB, and only matches are hashed in full. Hard-link paths for one physical file count as one copy. WOF files
  are listed for size reporting and counted separately as skipped in duplicate
  searches. Windows Shell actions are disabled for WOF files.
- Right-click a tree or result row, or press Shift+F10, for the classic
  Windows Shell menu. **Show in Explorer** in the **More actions** menu opens
  the containing folder or selects the file. Shell actions run with the
  ordinary Explorer token.
- Use the theme icon to change the window while keeping the current result.

## Verify

```powershell
cd rust-native
cargo test --locked
cargo fmt --check
```

Run Cargo inside `rust-native`. Its `.cargo/config.toml` selects the linker
that keeps Windows from loading DLLs out of the folder of the executable, and
a build elsewhere stops with an error.

For live release benchmarks, use an elevated PowerShell:

```powershell
.\tools\benchmark-native.ps1
```

The runner measures five scans per drive, including UI readiness, scanner
phases and peak working set. Pass `-BaselineExecutable` with the path to the
earlier Rust executable to compare two builds in alternating order. It
writes CSV, Markdown, and readiness events under `.cache/native-benchmarks/`.

To measure repeated scans in one FileHarbor window, run this from an elevated
PowerShell with Python 3 installed:

```powershell
python .\tools\stress-native-session.py .\rust-native\target\release\FileHarbor.exe --rounds 8
```

Each round scans C:, cancels a scan of D:, and scans D: again. The runner
prints JSON readings one second after each result, including current and
peak working set, private bytes, threads, handles, and GDI and USER objects.

### M5.5 scan memory

Each row gives paired release medians with three runs per build and volume,
using MFT IOCTL on the same live volumes. C: contained about 1.18 million
files and D: about 177,000. MB means 1,000,000 bytes.

| Change | C: peak MB | C: model ready | D: peak MB | D: model ready |
|---|---:|---:|---:|---:|
| Release temporary MFT names earlier | 1,594 → 1,090 | 11.06 → 9.90 s | 204 → 141 | 1.64 → 1.52 s |
| Move directory names into the tree | 1,089 → 1,086 | 9.60 → 9.61 s | 141 → 141 | 1.41 → 1.45 s |
| Compact indexed metadata | 1,085 → 813 | 8.80 → 8.79 s | 137 → 106 | 1.68 → 1.30 s |
| Single-name namespace prototype | 811 → 669 | 9.12 → 8.41 s | 109 → 94 | 1.44 → 1.40 s |
| Store each directory name once in discovery order | 669 → 643 | 8.61 → 8.43 s | 94 → 90 | 1.39 → 1.40 s |
| Reserve nodes before whole-volume scans | 642 → 577 | 8.12 → 7.99 s | 90 → 81 | 1.37 → 1.24 s |

The single-name namespace prototype was replaced by the discovery-order
implementation before integration. In the five-round stress run after
whole-volume reservation, the highest working set after a C: result was
446.1 MB and the process peak was 600,322,048 bytes. The target is 600,000,000
bytes. The scan output also matched the stable NTFS fixture with both IOCTL
and raw readers.

The final eight-round trial tested a candidate that allocated storage for
conflicting names on demand. Against `1782742`, its paired C: medians were
1,595 → 566 MB peak and 10.94 → 8.46 s to model readiness. On D: they were
205 → 80 MB and 1.67 → 1.39 s. Across the eight rounds and the final C:
scan, its largest ready working set was 464.6 MB, and its process peak was
605,773,824 bytes. IOCTL and raw both matched the fixture. The committed
build retains the preceding whole-volume reservation change, whose measured
session peak was 600,322,048 bytes. M5 was closed by the owner with the
strict 600,000,000-byte target still unmet.

### M6 validation

On December 20, 2026, the M6 release passed 29 Rust tests and a live NTFS
session with eight cycles of scanning C:, cancelling D:, and scanning D:,
followed by a final C: scan and clean exit. The longest observed Stop
response was 63 ms. The session peaked at 624,234,496 bytes of working set.

Three paired IOCTL scans per drive and build passed against the M5
whole-volume reservation build. On C:, median UI readiness was 9.245 s
for M5 and 9.384 s for M6. On D:, it was 1.515 s and 1.568 s. The separate
folder smoke test covered Scan, Refresh, Images, Duplicates, an empty
folder, and an invalid path. A UI fixture covered the toolbar and search
cancellation at 100%, 125%, and 150% scaling. The later integrated checks
are recorded below.

The follow-up Refresh check on a controlled NTFS folder verified that
the expanded branch and selected row survive a successful Refresh and
a separate Stop. A native double-click message and a double-click
notification sent after the first click did not cancel the refresh.
Shift+F10 opened one native Shell menu for the selected row in Files.
Two model tests cover changed row indices and a replaced file at the
same path. On a live C: session, the initial scan peaked at 591,921,152
bytes and the same-root Refresh peaked at 921,960,448 bytes while both
trees were resident.

After integrating the three MFT fixes, 47 Rust tests and all 12 paired
release scans passed. On a stable NTFS fixture, IOCTL and raw returned
the same three nodes with zero errors and skips.

| Drive | Median UI readiness, M5 → integrated M6 | Median peak working set, M5 → integrated M6 |
|---|---:|---:|
| C: | 11.585 → 11.574 s | 580,919,296 → 581,304,320 bytes |
| D: | 1.776 → 1.863 s | 82,907,136 → 83,648,512 bytes |

These are standalone scans on live volumes, with three runs per build
and drive. They do not measure same-root Refresh.

### In-memory Refresh experiment

The separate prototype packs the previous tree into an in-memory buffer
on the scan worker, then releases the old tree before the new MFT scan.
Successful Refresh restores the saved layout. Stop restores the packed
tree. The experimental build is available locally under
`.cache/refresh-packed/`. The baseline for this experiment retained the
previous tree during Refresh.

On C:, two rounds in alternating build order measured the following
medians. Each scenario started a fresh FileHarbor process and completed
an initial scan before measuring Refresh. Stop was issued one second
after the button became available.

| Metric | Usual build | Prototype |
|---|---:|---:|
| Peak working set, successful Refresh | 920.7 MB | 671.4 MB |
| Refresh until results return | 9.579 s | 9.680 s |
| Stop until the previous result returns | 55 ms | 305 ms |
| Packed tree after successful Refresh | — | 80.6 MB |

Both cancellation runs restored the previous visible row count. The
prototype passed 48 Rust tests, including a round-trip test of tree data
and UTF-16 names. The successful Refresh peak fell by about 27%, with
about 0.10 s added to the median successful Refresh and 0.25 s added to
the median cancellation. The peak remained above 600 MB.

To repeat the comparison in elevated PowerShell:

```powershell
python -B tools/compare-refresh.py <baseline-exe> <candidate-exe> --rounds 2
```

### Integrated Refresh and toolbar validation

The standard build now packs the old tree in memory during Refresh. It
restores the prior result after Stop or a scan error. After success it
restores the layout for surviving nodes. The same worker creates the
snapshot and runs the scan. The table is temporarily empty during Refresh.

The combined build with the Windows resize, repaint and Columns fixes
passed 48 Rust tests. A live NTFS fixture verified expanded branch and row
selection after Refresh and Stop, and verified that a double-click does
not cancel. The folder smoke test covered Scan, Refresh, Images,
Duplicates, and empty or missing paths.

The native UI test also passed repeated resize in both themes, adding
the optional Logical size column, preset PNG and custom TXT search,
the menu key in Files and results, right click, Shift+F10, and opening
and cancelling the Directory picker. Show in Explorer opened the fixture
in a new Explorer window. Selection of a different path in the picker,
full keyboard tab order, and visual acceptance remain open.

Two paired C: runs per build and scenario, in alternating order, measured
these medians with the same MFT reader and scanner. The baseline was
`be8f80e`. MB uses 1,000,000 bytes.

| Metric | Baseline | Integrated build |
|---|---:|---:|
| Peak working set, successful Refresh | 922.0 MB | 673.5 MB |
| Refresh until results return | 10.344 s | 10.672 s |
| Stop until the previous result returns | 39 ms | 250.5 ms |
| Packed tree after successful Refresh | — | 80.8 MB |

The peak fell by about 27% and remains above the historical 600 MB target.

The previous Python desktop and terminal catalog are preserved in Git at
commit `0c02a26`. Its README contains the original setup instructions.
