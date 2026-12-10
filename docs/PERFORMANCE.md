# Catalog responsiveness investigation

## Reproducible scope

The diagnostic uses 300,000 synthetic metadata records in a temporary project-local database. It does not scan real computer files. Each page timing is the median of four complete `Application.get_snapshot` calls. These are measurements from this development machine, not universal timing guarantees.

```powershell
.\.venv\Scripts\python.exe tools\profile_catalog.py
```

Results are saved in `.cache/catalog-profile.json`. The record count and batch size can be changed through `--records` and `--batch-size`.

## Recorded results

| Operation | Original demo | Updated implementation |
| --- | ---: | ---: |
| All items, largest first | 232.45 ms | 36.27 ms |
| Archives, largest first | 223.69 ms | 43.76 ms |
| Date sort, page 101 | 576.19 ms | 34.77 ms |
| Insert all 300,000 records | 4.270 s | 10.393 s |
| Database size | 28,078,080 bytes | 50,847,744 bytes |
| Maximum batch size used | 250 | 1,000 |

Page reads improved roughly 5–16 times in this diagnostic. The updated schema includes installation fields and sorting indexes. Index maintenance increases bulk-write cost and database size. A larger batch limit reduces transaction overhead; actual filesystem scans still flush after approximately 0.3 seconds when records arrive. This comparison therefore measures the combined changes, including different batch sizes.

Grouping a game also avoids inserting each of its components into the catalog. Its files still need metadata traversal to measure the directory, so no claim is made about overall whole-computer scan duration.

## Why the original version stalled interactions

1. Every read used `open_database`, which also executed initialization statements.
2. Sorting a large table could require a temporary sort before returning only 200 rows.
3. Full page reads and multiple aggregates held the same Python lock used by the scanner.
4. Every progress poll requested all page data, even when only the scan status changed.
5. Date and number formatting repeatedly constructed locale formatters while rendering rows.

## What changed

- `storage.connect_database` opens an already initialized database without schema writes. `open_database` performs additive migration and index setup during session initialization.
- General size/date indexes and a category/size index support the primary queries. A partial quarantine index covers only marked items, reducing overhead for ordinary files.
- `Application.get_snapshot` reads a consistent SQLite transaction without holding the application's writer lock. SQLite continues to manage its own read/write locks; it is not being bypassed.
- `get_status` reads only in-memory progress and the catalog revision. The frontend fetches a full snapshot only after data changes or a user navigation action.
- `App.svelte` resets scroll only after accepted navigation/sort results and DOM updates. Polling preserves scroll and selection identity.
- Locale formatters are reused. Quarantine actions validate selected paths as well as IDs because SQLite can reuse IDs after catalog cleanup.

No durability setting was weakened, and WAL mode was not enabled as part of this fix.

## Code review route

Start with `frontend/src/lib/api.ts` and `fileharbor/main.py` to see the small bridge. Then read `Application.get_status`, `get_snapshot`, and `_scan` in `fileharbor/application.py` to see how progress, pages, and the worker interact. In the same package, `scanner.py` traverses metadata, `installations.py` recognizes launcher boundaries and aggregates a game into one item, and `storage.py` handles SQL and transactions.

The regression tests cover old-schema quarantine preservation, whole-game grouping, stale selection rejection, progress access during a slow page read, early publication of loose files, and native-window pagination behavior. Whole-application uninstall and full crash-time restoration remain separate future work.

## Fresh scan baseline

`profile_scan.py` creates real synthetic files inside `.cache` and uses a fresh temporary database for every run. Compare two layouts with the same file count, directory count, and bytes: ordinary files and the same files beneath a grouped Downloads folder. Fixture creation is outside the timer. The harness verifies the final row count and byte total and does not read or enumerate the rest of the disk.

```powershell
.\.venv\Scripts\python.exe tools\profile_scan.py
.\.venv\Scripts\python.exe tools\profile_scan.py --poll-ms 650
```

By default, the harness runs each layout three times with 12,000 files in 120 directories. It outputs every sample and the median as JSON. Timing starts just before `Application.start_scan()`. First rows means the first nonempty application snapshot containing names and nonzero sizes. Completion means the first observed completed worker state. The default 10 ms observation interval approximates backend availability. Use 650 ms to model the cadence of the current UI polling. Neither interval measures WebView2 rendering or physical click timing. Repeated runs reuse the generated filesystem tree, so this is not a cold-cache disk benchmark.

| Layout | Catalog rows | First rows, median | Completion observed, median |
| --- | ---: | ---: | ---: |
| Loose files, 10 ms poll | 12,000 | 22.7 ms | 270.4 ms |
| Grouped folders, 10 ms poll | 120 | 184.7 ms | 184.7 ms |
| Loose files, 650 ms poll | 12,000 | 660.7 ms | 660.7 ms |
| Grouped folders, 650 ms poll | 120 | 654.3 ms | 654.3 ms |

On this fixture, grouping reduces total catalog work but delays the first results because folder summaries are published after the ordinary traversal. This establishes a separate latency target from overall completion time. It does not predict the timing of a whole-computer scan, particularly of installed games.

## NTFS MFT feasibility

- **Enumeration versus usable rows.** [FSCTL_ENUM_USN_DATA](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ni-winioctl-fsctl_enum_usn_data) enumerates records for an entire NTFS volume. [USN_RECORD_V2](https://learn.microsoft.com/en-us/windows/win32/api/winioctl/ns-winioctl-usn_record_v2) provides the name and file and parent references. Build and validate the parent chain to recover the full path, or resolve paths through handles. Enumeration does not supply the logical byte size or file last-write time. FileHarbor needs [EndOfFile](https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-file_standard_info) and [LastWriteTime](https://learn.microsoft.com/en-us/windows/win32/api/winbase/ns-winbase-file_basic_info) or equivalent fresh metadata before it can count a usable result. Time this step as part of the comparison.
- **Equivalence and scope.** Reapply exclusions and skip semantics to reconstructed paths before publication. Keep the existing folder and installation grouping and compare both counts and logical bytes against the current walker on a static fixture. Include directory junctions, hard links and denied or disappearing entries in parity checks. A file reference can correspond to several paths through [hard links](https://learn.microsoft.com/en-us/windows/win32/fileio/hard-links-and-junctions), so a reference-only list does not guarantee equivalent path counts or quarantine identity.
- **Permissions and fallback.** Microsoft documents administrative privileges for [direct volume access](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-createfilew#physical-disks-and-volumes). A possible future fast path should use read-only enumeration and fall back to the existing walker if elevation is declined, the volume is not NTFS, or the API fails. An elevated enumeration must preserve the current exclusions. Exposing system files would be a separate user-approved mode.

No volume-level MFT measurement was run. The synthetic fixtures were ordinary project directories, so calling the volume API would have enumerated the containing volume rather than an isolated test volume. The baseline leaves the production scanner and catalog unchanged.
