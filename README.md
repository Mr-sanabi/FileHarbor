# FileHarbor

FileHarbor is a native Windows disk-space analyzer written in Rust. It reads
the NTFS Master File Table (MFT) and displays a tree with logical and allocated
sizes, file and folder counts, and each directory's share of its parent.

## Build and run

Use 64-bit Windows 10 or 11, Rust 1.85 or newer, and a Windows linker for your
Rust toolchain. The MSVC toolchain uses the Visual Studio C++ Build Tools and
Windows SDK. Run from the repository root:

```powershell
.\build.ps1
```

Launch FileHarbor from PowerShell. If the application is running with ordinary
permissions when you choose **Scan / Refresh**, it offers to restart as
administrator and scan the selected location. Windows may ask you to confirm
the restart. The scanner opens the NTFS volume for read-only access.

```powershell
.\rust-native\target\release\fileharbor-native-rust.exe
```

Choose **Browse…**, then choose a local NTFS drive or folder and click
**Scan / Refresh**. The folder picker runs with ordinary Explorer permissions.
To start immediately at a known path:

```powershell
.\rust-native\target\release\fileharbor-native-rust.exe --mft-reader ioctl --scan-root D:\
```

IOCTL is the default MFT reader. `--mft-reader raw` selects raw extent
reading where the volume supports it. Reader errors appear in the status
line. **Stop** cancels the current operation, and the elapsed timer freezes
when the operation ends.

## Explore results

- Click a column header to sort. Use the expansion control or the arrow
  keys to browse a branch. A **≥** marks a partial size.
- Select a directory to filter its immediate children by extension or
  choose **Images**. **Duplicates** searches its subtree using file size and
  SHA-256. Hard-link paths for one physical file count as one copy. WOF files
  are listed for size reporting and counted separately as skipped in duplicate
  searches. Windows Shell actions are disabled for WOF files.
- Right-click a tree or result row, or press Shift+F10, for the classic
  Windows Shell menu. **Show in Explorer** opens the containing folder or
  selects the file. Shell actions run with the ordinary Explorer token.
- Use **Light theme** or **Dark theme** to change the window while keeping
  the current result.

## Verify

```powershell
cargo test --locked --manifest-path .\rust-native\Cargo.toml
cargo fmt --check --manifest-path .\rust-native\Cargo.toml
```

For live release benchmarks, use an elevated PowerShell:

```powershell
.\tools\benchmark-native.ps1
```

The runner measures five scans per drive, including UI readiness, scanner
phases and peak working set. Pass `-BaselineExecutable` with the path to the
earlier Rust executable to compare two builds in alternating order. It
writes CSV, Markdown, and readiness events under `.cache/native-benchmarks/`.

The previous Python desktop and terminal catalog are preserved in Git at
commit `0c02a26`. Its README contains the original setup instructions.
