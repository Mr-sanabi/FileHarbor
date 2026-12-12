# FileHarbor

Working codename for a Windows application that helps find and review unwanted files in a virtual catalog.

## Project status

The first working desktop demo connects a real file scanner, SQLite storage, and a Svelte interface inside pywebview. It supports live category counts and sizes, a file-type distribution chart, sorting, paginated file lists, and adding/removing quarantine marks.

Quarantine is a review list: files are never moved or deleted by this demo. Discovery reads filesystem metadata and supported launcher manifests, without opening cataloged file contents. Sending files to the Recycle Bin and complete crash-time recovery are future work.

## Project layout

| Folder | What lives there |
| --- | --- |
| `fileharbor/` | Python desktop entry point, scan and quarantine logic, and SQLite storage. |
| `frontend/` | Svelte interface and the bridge it uses to call Python. |
| `tests/` | Python unit tests and local test fixtures. |
| `tools/` | Desktop smoke check, catalog benchmark, and GitHub setup script. |
| `docs/` | [Architecture](docs/ARCHITECTURE.md), [known issues](docs/KNOWN_ISSUES.md), and [performance notes](docs/PERFORMANCE.md). |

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

### Run the terminal workspace

Open Windows Terminal and run this from the project directory with Python 3.11 or newer:

```powershell
.\.venv\Scripts\python.exe -m fileharbor.terminal
```

The workspace opens in the current terminal. Use ↑ and ↓ to select **Scan computer**, **Stop scan**, or **Exit**, and press Enter to run the selected command. The chart and catalog preview update as scan results become available. This mode uses only the Python standard library.

The terminal and graphical modes use the same local catalog. Close one before opening the other. To scan a specific directory with a separate database, pass `--scan-root` and `--database`:

```powershell
.\.venv\Scripts\python.exe -m fileharbor.terminal --scan-root 'D:\path\to\fixtures' --database '.\.cache\terminal-test.sqlite3'
```

### Diagnose graphical performance

For diagnosing intermittent brightness/pointer-smoothness issues, close the app and compare a normal launch with:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\start-demo.ps1 -SoftwareRendering
```

This disables WebView2 GPU acceleration for that launch only, preserving existing WebView2 arguments. It is a diagnostic comparison, not a confirmed fix; software rendering may itself be slower. Launch without the switch to return to the default. Windows display and driver settings are unchanged. See [Microsoft's development-only browser flags](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/webview-features-flags).

### First session

1. Click **Scan computer**. Discovery runs only after this action, across fixed and removable local Windows drives. Network drives are excluded.
2. Watch categories, total counts, sizes, and the distribution chart fill as metadata is indexed.
3. Choose a category, then sort by size or modification date. Lists are paginated in groups of 200.
4. Select rows and choose **Add to quarantine**. One selection is saved as one operation.
5. Open **Quarantine** to review the selection and remove marks if needed.

### Folders are whole catalog items

On Windows, FileHarbor groups ordinary folders at the top level of scanned drives and directly inside collections such as Downloads, Desktop, and Documents. Windows system exclusions still apply. For example, `Downloads\Project\Assets\image.png` contributes to the `Project` row, while `Downloads\setup.exe` remains a separate file. Folder sizes sum the ordinary files found by the scan. Recognized games remain separate and do not count twice. The Modified column shows the newest cataloged file's modification date within a folder.

Find these rows in **All items** and **Folders** after a new scan. Folder rows are informational. Existing marks on their files stay in **Quarantine**.

### Games are whole catalog items

Recognized Steam and Epic Games installations appear once in **Games**, with the launcher, total measured size, and number of contained files. Their component files are not separate cleanup candidates. An incomplete size measurement is labeled. Catalog counts refer to items: a game is one item regardless of how many files it contains.

After updating, restart the desktop window and run a new scan. Existing databases migrate additively. If old quarantine marks point to internal files of a recognized game, the marks are cleared with a notice; the complete game is not automatically selected. Other marks remain intact. Removal from quarantine only removes the mark.

Whole-drive scans locate Steam through its registry/library metadata and Epic through ProgramData manifests. Scoped development scans use metadata under their scan roots. Recognized game roots are measured separately, including games beneath otherwise excluded Program Files directories. Only launcher metadata is opened; game contents are inspected through filesystem metadata. Unknown launchers or unreadable/malformed installation metadata are not universally recognized.

See [KNOWN_ISSUES.md](docs/KNOWN_ISSUES.md) for fix coverage and [PERFORMANCE.md](docs/PERFORMANCE.md) for measurements and the code-review route.

**Stop scan** cancels discovery while retaining the records found so far for the current session. Closing the window stops the worker before normal-exit cleanup. After a normal exit, only quarantined records are retained; after an unexpected exit, committed catalog records are available and a recovery notice is shown. Automatic continuation of a previously interrupted scan, restoration of the previous UI selection, and recovery of uncommitted batches are not implemented.

The demo skips inaccessible paths and reports their count. Initial exclusions are the current Windows, Program Files, Program Files (x86), ProgramData, and current user's AppData directories; each drive's Recycle Bin, System Volume Information, and Recovery directories; and this project's runtime/cache/database folders. Symlinks and Windows junctions are not followed. No file extensions are excluded. Changing exclusion settings through the UI is deferred.

For a limited development scan, use a CLI override (there is no directory picker in the demo):

```powershell
.\start-demo.ps1 -ScanRoot 'D:\Desktop organizer'
```

To rebuild after frontend changes, run `npm run build` in `frontend/`. `npm run dev` also allows frontend development in a browser; Python operations need the desktop bridge. Browser mode shows an explanatory message rather than synthetic catalog data.

### Verify the demo

```powershell
.\.venv\Scripts\python.exe -m unittest -v
Set-Location frontend
npm run build
Set-Location ..
.\.venv\Scripts\python.exe tools\smoke_desktop.py
```

The 38 unit tests use temporary data inside this project. The desktop smoke check exercises 26 scenarios through a real window: live updates, pagination/scroll behavior, Steam/Epic groups, quarantine, sorting, compact layout and shutdown. It uses generated fixtures, closes itself, and has a 75-second watchdog. Fixture presence and sizes are checked; metadata-only traversal is checked separately. Screenshots/results are saved under `.cache/`.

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

See [ARCHITECTURE.md](docs/ARCHITECTURE.md) for the selected responsibilities, visual direction, current implementation status, and open design work.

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
