# FileHarbor

Working codename for a Windows application that helps find and review unwanted files in a virtual catalog.

## Project status

The application is being designed. This repository currently contains its GitHub setup files; scanning, storage, and the interface have not been implemented yet.

## Planned behavior

- Discover files and display virtual categories without moving the original files.
- Sort by file type, size, and last modification date.
- Show discovered file counts and total sizes while scanning.
- Keep deletion candidates in a virtual quarantine for manual review.
- Send reviewed files to the Windows Recycle Bin.
- Store catalog metadata and quarantine state in SQLite.

Crash recovery is a requirement whose implementation is still being designed.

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
