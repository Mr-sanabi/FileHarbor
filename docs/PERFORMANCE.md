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
