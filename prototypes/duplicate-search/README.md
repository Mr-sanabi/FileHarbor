# Duplicate search prototype and benchmarks

Compares three versions of the duplicate search:

- **baseline**: commit `7d03aea`, with a full hash and a state for every same-size file
- **4K+4K**: the isolated prototype in `src/prototype.rs`
- **current**: the sources in `rust-native/src`

The sources are copied at run time and never modified.

```powershell
.\run.ps1 synthetic C:\Temp\new-directory  # generated data, about 2 minutes
.\run.ps1 check C:\Temp\new-directory      # random comparison with the baseline, about 1 minute
.\run.ps1 real 2 'D:\directory'            # 2 rounds on real directories, read only
```

`cargo` must be on PATH. The new directory must not exist. It is deleted after a successful run.
Real directories are opened file by file before the measurement, at about 250 files per second in
the largest completed run.

## Current algorithm

1. Sort `(size, index)` pairs instead of keeping a size map and a state per file.
2. Read files of up to 64 KiB whole. Hash the first and last 4 KiB of larger files.
3. Read a hard-linked file once, and do not hash it in full if it matches only its own links.
4. Run full SHA-256 on all larger files whose samples match. A sample never proves equality.
5. After the last read, check every file read by the search again, including unmatched files.

The prototype samples every file above 8 KiB and skips the last check of unmatched files. It also
has no recheck. Two separate reads made small files slower than the baseline with a cold cache,
so the current version reads them whole.

## Real directories

December 20, 2026, NVMe SSD, two rounds. Each cell shows both runs, baseline -> current.
"Cold" runs follow a purge of the Windows file cache and vary more. Heap includes the 1 MiB
read buffer. "Kept" is the memory held by a finished search.

| Directory | Files | Cold, s | Warm, s | Read, MB | Heap peak, MB | Kept, MB |
|---|---:|---:|---:|---:|---:|---:|
| `steamapps\common`, 269 GB | 32,147 | 24.9, 30.1 -> 13.8, 24.6 | 18.2, 18.4 -> 5.6, 5.6 | 13,291 -> 1,861 | 9.0 -> 4.7 | 4.6 -> 2.0 |
| `Program Files (x86)`, 16 GB | 22,947 | 12.1, 12.4 -> 6.8, 7.0 | 8.9, 9.6 -> 3.5, 3.9 | 9,992 -> 901 | 8.2 -> 3.1 | 4.4 -> 1.0 |
| `Program Files`, 10 GB | 23,850 | 7.0, 7.3 -> 6.7, 6.9 | 3.1, 3.3 -> 2.9, 3.1 | 670 -> 393 | 8.5 -> 2.4 | 4.4 -> 0.7 |
| Source trees with many copies, 0.4 GB | 11,287 | 4.9, 5.3 -> 5.1, 5.2 | 2.5, 2.6 -> 2.5, 2.5 | 345 -> 348 | 4.6 -> 2.8 | 2.4 -> 1.4 |

All versions returned the same groups, order, and skipped and changed files in these runs. In an
earlier run on `Program Files (x86)`, before the 64 KiB rule, a baseline run differed from the
first baseline run. The cause was not recorded, and the repeated measurement did not show it.

`C:\Windows\WinSxS` (168,306 files) was not measured. The benchmark was still opening files for
its test tree when it was stopped after 3.5 minutes, and that step alone was estimated at
11 minutes, over the 10-minute limit. No search had started. An earlier attempt also ended at
its 10-minute limit, and so did one on the whole Steam directory.

## Synthetic data

Median of three runs, baseline -> current.

| Data | Cold, ms | Warm, ms | Read, MB |
|---|---:|---:|---:|
| 12 different files of 32 MiB | 211 -> 6.2 | 211 -> 2.0 | 403 -> 0.1 |
| 3 files with 4 hard links each | 209 -> 3.5 | 215 -> 1.9 | 403 -> 0.02 |
| 6 pairs of real copies | 203 -> 207 | 206 -> 211 | 403 -> 403 |
| 12 files that differ in the middle | 209 -> 215 | 221 -> 212 | 403 -> 403 |
| 6000 files of up to 30 KB | 2646 -> 2643 | 1183 -> 1083 | 94 -> 94 |

With 30,000 different files of one size, peak heap fell from 21.8 to 5.3 MB and kept memory from
8.2 to 0.1 MB. Time did not improve, because opening the files dominates. This was measured
before the 64 KiB rule, which does not affect files of 8 bytes.

## Equality check

`check` changes, replaces, removes and locks files in 150 random trees before each search and
recheck. The result must equal the baseline, including order. One difference is expected: if only
the link count of an unpublished file changes, the baseline reports the file as changed, while
the current version reads it again. Changes during a search are covered by the unit tests.

HDDs were not tested.
