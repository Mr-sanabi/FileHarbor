# FileHarbor

Working codename for a Windows application that helps find and review unwanted files in a virtual catalog.

## Project status

The first application component is a SQLite storage layer for the virtual catalog and quarantine. Scanning, the interface, and Recycle Bin integration are not implemented yet.

## Planned behavior

- Discover files and display virtual categories without moving the original files.
- Sort by file type, size, and last modification date.
- Show discovered file counts and total sizes while scanning.
- Keep deletion candidates in a virtual quarantine for manual review.
- Send reviewed files to the Windows Recycle Bin.
- Store catalog metadata and quarantine state in SQLite.

Crash recovery is a requirement whose implementation is still being designed.

## Desktop stack

The selected stack is Python + pywebview for the desktop host and application logic, Svelte + TypeScript for the frontend, and Tailwind CSS for styling. shadcn-svelte may be added when needed. Frontend and Python logic will remain separate, with shell-specific communication isolated for future host changes.

See [ARCHITECTURE.md](ARCHITECTURE.md) for the selected responsibilities, visual direction, current implementation status, and open design work.

## Storage layer

`storage.py` uses Python's standard-library `sqlite3` module. It stores file metadata, not file contents, and never opens, moves, or deletes source files.

The database contains a `files` table and a singleton `app_state` row for the clean-exit status. Each file has an id, path, category, byte size, last modification timestamp, and quarantine mark. Paths are matched by exact text; the future scanner must supply consistent paths.

| Function | Responsibility |
| --- | --- |
| `open_database(path)` | Open the database and create the initial schema. The parent directory must exist. |
| `begin_session(connection)` | Read the prior exit status, mark this run incomplete, and return whether recovery is needed. |
| `save_files(connection, records)` | Save a batch in one transaction; repeated paths update metadata while preserving ids and quarantine marks. |
| `get_files(connection, ...)` | Return dictionaries, optionally filtered by category/quarantine and sorted by path, category, size, or date. |
| `get_summary(connection, ...)` | Return the selected file count and total size in bytes. |
| `set_quarantine(connection, ids, quarantined=True)` | Mark or unmark a selection in one transaction. Unknown ids are ignored. |
| `finish_session(connection)` | Remove non-quarantined database records and mark a normal exit in one transaction. |

Each write function commits its own operation or rolls it back on failure. Use these functions without an outer transaction. The caller must close the connection; `finish_session` does not close it. Call `begin_session` once before work and `finish_session` only after all application work has stopped.

Closing without `finish_session` preserves committed catalog records and leaves the incomplete-run marker. This detects an unclean exit; reconstructing a scan, unsaved work, and the prior UI state is not implemented. A failed batch is rolled back completely.

### Run the checks

Use Python 3.11 or newer with SQLite support:

```powershell
python -m unittest -v test_storage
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
powershell -NoProfile -ExecutionPolicy Bypass -File .\setup-repository.ps1
```

The execution policy option applies to this PowerShell process. The script always uses its own directory as the project root.

The script creates a local repository on `main`, commits only the four bootstrap files, then creates a **private** repository named `FileHarbor` under the authenticated account and pushes the initial commit. It also checks the resulting visibility. It does not configure branch protection or CI.

Optional parameters:

```powershell
.\setup-repository.ps1 -RepositoryName FileHarbor -GitName 'Your Name' -GitEmail 'you@example.com'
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
