# FileHarbor

Working codename for a Windows application that helps find and review unwanted files in a virtual catalog.

## Project status

The Windows desktop GUI opens a file-system tree in pywebview. **Select Directory** starts a metadata scan of a folder or drive. **Refresh** starts a new scan of the same path. The current tree lives in memory and closes with the app. A separate terminal demo uses the earlier flat SQLite catalog.

The desktop scan is read-only. Logical size counts each observed path. Allocated size counts the physical allocation of a hard-linked file once per scan and may be partial when Windows cannot supply metadata. It describes measured allocation only. See the [roadmap](docs/planning/ROADMAP.md) and [research integration report](docs/architecture/RESEARCH_INTEGRATION.md).

## Project layout

| Folder | What lives there |
| --- | --- |
| `fileharbor/` | Python desktop entry point, scan and quarantine logic, and SQLite storage. |
| `frontend/` | Svelte interface and the bridge it uses to call Python. |
| `tests/` | Python unit tests and local test fixtures. |
| `tools/` | Desktop smoke check, catalog benchmark, and GitHub setup script. |
| `docs/` | [Documentation index](docs/README.md) with the roadmap, architecture, benchmarks, research, and archive. |

`data/` holds the local catalog and quarantine database. It is generated at runtime and ignored by Git.

## Run the demo

Requirements: Windows, Python 3.11+ with SQLite support, Node.js 24 LTS (used for this build), and the Microsoft Edge WebView2 Runtime. pywebview uses the installed WebView2 runtime.

From the project directory, create the Python environment once (replace `python` with your interpreter path if needed):

```powershell
python -m venv .venv
.\.venv\Scripts\python.exe -m pip install -r requirements.txt
Set-Location frontend
npm ci
npm run build
Set-Location ..
```

Start the application:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\start-demo.ps1
```

The dependencies and frontend build are already prepared in the current development checkout. A fresh clone needs the setup commands above. Python dependency versions are listed in `requirements.txt`; the frontend has a committed npm lockfile. TypeScript 6.0.3 is pinned for compatibility with the current Svelte checker.

### Run the Win32 prototype

The standalone prototype uses Python 3.11+ and the Windows desktop APIs through `ctypes`. It runs without a frontend build, WebView2, or Python packages from `requirements.txt`.

```powershell
python -m fileharbor.native
python -m fileharbor.native --scan-root 'D:\path\to\folder'
```

Choose a folder or drive and wait for the Standard scan. Open branches using their arrows, double-click, or the Left and Right keys. The tree shows logical sizes and each item's share of its immediate parent. A dash marks an unavailable percentage, and `≥` marks a partial size.

The prototype starts with the dark theme. Use **Light theme** or **Dark theme** in the toolbar to switch while keeping the current tree. The folder picker and Shell menu use the Windows appearance.

Right-click a row or press Shift+F10 to open the classic Windows Shell menu. Start the prototype as a regular user to use this menu. File operations chosen in the menu act on the original items.

### Compare the three MFT versions

Build the WebView2 frontend as above and build the standalone Rust application in release mode. The Rust executable has no Python or WebView2 dependency.

```powershell
cargo build --release --manifest-path .\rust-native\Cargo.toml
```

In an elevated PowerShell, run any of the three commands from the repository root. Set `$scanRoot` to an absolute directory on a local NTFS volume. The same directory and reader should be used for each run.

```powershell
$scanRoot = 'D:\path\to\folder'
.\start-demo.ps1 -MftReader ioctl -ScanRoot $scanRoot
.\.venv\Scripts\python.exe -m fileharbor.native --mft-reader ioctl --scan-root $scanRoot
.\rust-native\target\release\fileharbor-native-rust.exe --mft-reader ioctl --scan-root $scanRoot
```

The Rust executable also opens without arguments and starts in `ioctl` mode. Run it as administrator, choose a folder with **Browse**, click **Scan / Refresh**, and expand directories in the results. It shows the logical and allocated sizes, the share of the parent, the selected MFT reader and the scan time.

The comparison launches are strict. `raw` reads MFT extents and `ioctl` enumerates MFT FILE records through Windows. Select the same reader explicitly in all three commands. If the selected reader fails, the scan reports an error. The regular WebView2 and Python Win32 launch commands still start in Standard mode. The original WebView2 `-Mft` option retains its existing automatic reader and reported Standard fallback.

For a stable test directory, compare the Python backend shared by its two interfaces with the independent Rust backend:

```powershell
.\.venv\Scripts\python.exe .\tools\compare_mft.py --scan-root $scanRoot --mft-reader ioctl
.\.venv\Scripts\python.exe .\tools\compare_mft.py --fixture --mft-reader ioctl
```

The comparison checks the directory tree by relative path, logical and allocated bytes, file and folder counts, incomplete measurements, hard-link aliases, errors, and skips. The temporary fixture also checks the results against ordinary Win32 metadata for Unicode names, hard links, compressed and sparse files, and a directory symlink. Backend times exclude rendering and JSON export. The Win32 windows can also time publishing the first tree rows. The WebView2 timer stops when the interface receives the completed scan status.

### Desktop benchmark

Build the frontend and the Rust release executable. Use a regular Windows CPython installation or a virtual environment created with it, with `requirements.txt` installed. Run in an elevated PowerShell from the project root:

```powershell
.\.venv\Scripts\python.exe -B .\tools\benchmark_fileharbor.py
```

The benchmark starts and closes each desktop application in turn. It runs five scans per version on each of `C:\` and `D:\` using strict MFT IOCTL. Results go to `.cache/benchmarks/<timestamp>/runs.csv` and `report.md`, alongside readiness events and process logs. The report includes first and repeat runs, per-phase timings, sampled peak working set for the application process tree, and differences in volume totals.

Use `--python-exe` to select a separate CPython executable for both Python applications if the launcher environment uses Microsoft Store Python. Store-launched GUI processes can leave the Windows job used for memory sampling. Use `--drives D --rounds 1` for a short verification series or `--output .cache/benchmarks/my-run` to select a new output directory.

### Run the terminal workspace

Open Windows Terminal and run this from the project directory with Python 3.11 or newer:

```powershell
.\.venv\Scripts\python.exe -m fileharbor.terminal
```

The workspace opens in the current terminal. Use ↑ and ↓ to select **Scan computer**, **Stop scan**, or **Exit**, and press Enter to run the selected command. The chart and catalog preview update as scan results become available. This mode uses only the Python standard library.

The terminal uses the legacy flat catalog. To scan a specific directory with a separate database, pass `--scan-root` and `--database`:

```powershell
.\.venv\Scripts\python.exe -m fileharbor.terminal --scan-root 'D:\path\to\fixtures' --database '.\.cache\terminal-test.sqlite3'
```

### Diagnose graphical performance

For diagnosing intermittent brightness/pointer-smoothness issues, close the app and compare a normal launch with:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\start-demo.ps1 -SoftwareRendering
```

This disables WebView2 GPU acceleration for that launch only, preserving existing WebView2 arguments. It is a diagnostic comparison, not a confirmed fix; software rendering may itself be slower. Launch without the switch to return to the default. Windows display and driver settings are unchanged. See [Microsoft's development-only browser flags](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/webview-features-flags).

### First desktop session

1. Click **Select Directory** and choose a folder or drive. The tree starts to populate while metadata is scanned.
2. Expand directories and sort their contents by clicking a column header. The status bar reports progress and problems encountered during the scan.
3. Click **Stop** to interrupt a scan. **Refresh** starts a fresh scan of the selected path.
4. A dash indicates missing or inapplicable data. Partial sizes include only measured contributions. Linked, redirected and remote-on-demand entries may be listed without traversal or allocation details.
5. After the scan completes, use **Find duplicates** to search the entire scan or the selected folder and its subfolders. Expand a group to review its paths. **Allocated** shows occupied disk space and counts a hard-linked file once.
6. Right-click a file or folder to open its Windows Shell menu. **Show in Explorer** is the first action for files and selects the file in its parent folder. Elevated windows show the menu through a helper with ordinary Windows permissions. Use **Refresh** after changing files through the menu.

For development, `start-demo.ps1 -ScanRoot '<fixture-folder>'` starts with a specified scope. Use a generated fixture for controlled testing. The Vite development server also provides a sample tree for frontend work.

The status bar names the scanner used for the current result. The default is **Standard**. To select the independent **MFT** scanner, run `start-demo.ps1 -Mft -ScanRoot '<local-NTFS-folder-or-drive>'` from an elevated PowerShell. MFT analyzes the selected NTFS namespace with read-only volume access. If the volume or its records cannot be read safely, FileHarbor can fall back to Standard and report the reason. The elevated analysis window exposes tree and window controls without opening the legacy catalog.

### Verify the desktop analyzer

```powershell
.\.venv\Scripts\python.exe -m unittest -v
Set-Location frontend
npm run build
Set-Location ..
.\.venv\Scripts\python.exe tools\smoke_tree_desktop.py
```

The smoke check opens WebView2 with generated local fixtures. It records interactive results and a screenshot under `.cache/`. Scanner-only measurements are documented in [BENCHMARKS.md](docs/performance/BENCHMARKS.md). The earlier [catalog measurements](docs/performance/PERFORMANCE.md) cover the legacy backend.

## Planned behavior

- Discover files and display virtual categories without moving the original files.
- Sort by file type, size, and last modification date.
- Show catalog item counts and total sizes while scanning.
- Keep deletion candidates in a virtual quarantine for manual review.
- Send reviewed files to the Windows Recycle Bin.
- Store catalog metadata and quarantine state in SQLite.

Crash recovery is a requirement whose implementation is still being designed.

## Desktop stack

The selected stack is Python + pywebview for the desktop host and application logic, Svelte + TypeScript for the frontend, and Tailwind CSS for styling. shadcn-svelte may be added when needed. Frontend and Python logic will remain separate, with shell-specific communication isolated for future host changes.

See [ARCHITECTURE.md](docs/architecture/ARCHITECTURE.md) for the selected responsibilities, visual direction, current implementation status, and open design work.

## Storage layer

[`fileharbor/storage.py`](fileharbor/storage.py) uses Python's standard-library `sqlite3` module. It stores file metadata, not file contents, and never opens, moves, or deletes source files.

The database contains a `files` table and a singleton `app_state` row for the clean-exit status. Catalog records include id, path, category, byte size, modification timestamp, quarantine mark, entry kind, display name, launcher source, contained-file count, and measurement completeness. Paths are matched by exact text; the scanner supplies consistent paths.

| Function | Responsibility |
| --- | --- |
| `open_database(path)` | Open the database and create the initial schema. The parent directory must exist. |
| `connect_database(path)` | Open an initialized database without schema writes. |
| `begin_session(connection)` | Read the prior exit status, mark this run incomplete, and return whether recovery is needed. |
| `save_files(connection, records)` | Save a batch in one transaction; repeated paths update metadata while preserving ids and quarantine marks. |
| `get_files(connection, ...)` | Return dictionaries, optionally filtered, sorted, and paginated with a limit and offset. |
| `get_summary(connection, ...)` | Return the selected file count and total size in bytes. |
| `set_quarantine(connection, ids, quarantined=True)` | Mark or unmark a selection in one transaction. Unknown ids are ignored. |
| `finish_session(connection)` | Remove non-quarantined database records and mark a normal exit in one transaction. |
| `clear_catalog(connection)` | Discard old scan records while preserving quarantine and the current incomplete-run marker. |
| `get_categories(connection)` | Return category counts and total sizes. |

Each write function commits its own operation or rolls it back on failure. Use these functions without an outer transaction. The caller must close the connection; `finish_session` does not close it. Call `begin_session` once before work and `finish_session` only after all application work has stopped.

Closing without `finish_session` preserves committed catalog records and leaves the incomplete-run marker. This detects an unclean exit; reconstructing a scan, unsaved work, and the prior UI state is not implemented. A failed batch is rolled back completely.

### Run the checks

Use Python 3.11 or newer with SQLite support:

```powershell
python -m unittest -v tests.test_storage
```

If Python is not on PATH, use the full interpreter path instead of `python`. The checks use synthetic file metadata and temporary databases inside the project directory. They cover batch persistence and rollback, same-name files at different paths, rescans, quarantine operations, summaries, sorting, and exit-state behavior.

## Create the private GitHub repository

Requirements: Windows PowerShell 5.1 or newer, [Git](https://git-scm.com/downloads/win), and [GitHub CLI](https://cli.github.com/).

Authenticate with the account that should own the repository:

```powershell
gh auth login --hostname github.com
```

From this directory, run:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\tools\setup-repository.ps1
```

The execution policy option applies to this PowerShell process. The script uses the parent of `tools/` as the project root.

The script creates a local repository on `main`, commits only the four bootstrap files, then creates a **private** repository named `FileHarbor` under the authenticated account and pushes the initial commit. It also checks the resulting visibility. It does not configure branch protection or CI.

Optional parameters:

```powershell
.\tools\setup-repository.ps1 -RepositoryName FileHarbor -GitName 'Your Name' -GitEmail 'you@example.com'
```

The Git author identity must be available from existing Git settings or supplied through these parameters. The script writes the chosen identity to this repository's local configuration; it does not change global Git settings. The README title remains the working codename if a different repository name is supplied.

The script is intended for a new local repository and stops if `.git` already exists. If GitHub creation or pushing fails after the local commit, the local repository remains available. Check:

```powershell
git status
git remote -v
```

If the GitHub repository was not created and there is no `origin`, retry only the publishing step, choosing another name if necessary:

```powershell
gh repo create FileHarbor --private --source . --remote origin --push
```

If `origin` is already configured for the intended private repository, retry the push:

```powershell
git push -u origin main
```

## Local data

`.gitignore` excludes learning notes, Python environments, local databases, SQLite sidecar files, logs, and environment files. The setup script stages only `README.md`, `.gitignore`, `.gitattributes`, and itself. Source-file contents and catalog data are not included in the initial commit.
