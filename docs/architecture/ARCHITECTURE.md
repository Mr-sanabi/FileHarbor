# FileHarbor architecture

The desktop application is a Windows executable built with Rust and native
Win32 controls. FileHarbor opens a local NTFS volume for read-only MFT
analysis and keeps the selected tree in memory for the lifetime of the window.

| Module | Responsibility |
|---|---|
| `rust-native/src/main.rs` | Command-line options, standalone GUI startup, diagnostic scan export and dispatch to the ordinary Shell helper. |
| `rust-native/src/scan.rs` and `scan/` | Volume and record validation, selected subtree resolution, metadata, namespace boundaries, hard-link accounting and aggregation. |
| `rust-native/src/ui.rs` | Native controls, cancellable scan and search jobs, owner-data list, themes, timer, sorting and system images. |
| `rust-native/src/search.rs` and `search/` | Folder-scoped format filtering and subtree-scoped duplicate detection using Windows SHA-256. |
| `rust-native/src/shell.rs` and `shell/` | Selected item validation and classic Shell menu, rename, and navigation in the ordinary Windows desktop session. |
| `rust-native/src/benchmark.rs` | Optional monotonic readiness events and scan-phase metrics for the benchmark runner. |

## Tree and scan lifecycle

IOCTL enumerates MFT FILE records and serves as the default reader. Raw
extent reads are an explicit option for compatible NTFS volumes. A request
uses the chosen reader exclusively and reports failures.

The scanner validates record geometry, update sequences and full parent
references. It excludes DOS aliases and reserved NTFS records and stops at
reparse and offline boundaries. Known logical and allocated sizes are
aggregated separately. Hard-link paths each contribute logical bytes while
allocated bytes are assigned to a single path. WOF and ambiguous stream
metadata use selective, read-only Windows metadata queries. Live volume
changes can leave partial results, errors and skips.

One cancellable worker builds and aggregates the model before publishing
it to the window. The owner-data list asks for the rows currently being
shown. Sorting is applied to displayed branches. Format filtering and
duplicate search use a separate cancellable job over the published tree.
The duplicate worker verifies paths and metadata before and after reading
content. File identities prevent hard-link aliases from increasing the
physical copy count.

## Windows permissions

Scanning needs an elevated token to open the NTFS volume. The elevated
window delegates open, reveal, and context-menu actions to an ordinary
process. When necessary it creates the helper with the interactive
Explorer process as its parent and verifies the token before resuming the
helper. The scanned NTFS identity must match the selected path at dispatch
and in the helper. The helper verifies its own token and checks the target
again before invoking a Shell action.
File content reads for duplicate detection leave source files untouched.

## History

The [Python edition archive](../archive/PYTHON_VAULT.md) preserves the
previous WebView2, Standard scanner, and terminal catalog architecture at
the migration baseline. [Historical performance notes](../performance/BENCHMARKS.md)
retain measurements from the earlier versions.
