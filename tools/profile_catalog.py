"""Measure synthetic catalog insertion and page reads without scanning a disk."""

import argparse
import json
from pathlib import Path
import statistics
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from fileharbor import storage
from fileharbor.application import Application, BATCH_SIZE


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--records", type=int, default=300000)
    parser.add_argument("--batch-size", type=int, default=BATCH_SIZE)
    args = parser.parse_args()
    if args.records < 1 or args.batch_size < 1:
        parser.error("Record count and batch size must be positive.")
    with tempfile.TemporaryDirectory(prefix=".demo-test-", dir=ROOT) as directory:
        database = Path(directory) / "catalog.sqlite3"
        connection = storage.open_database(database)
        started = time.perf_counter()
        try:
            for offset in range(0, args.records, args.batch_size):
                storage.save_files(connection, (
                    {"path": f"D:/synthetic/{index:08d}.zip", "category": "archives" if index % 2 else "documents", "size_bytes": (index * 7919) % 50000000, "modified_at": 1700000000 + index}
                    for index in range(offset, min(offset + args.batch_size, args.records))
                ))
            insert_seconds = time.perf_counter() - started
        finally:
            connection.close()
        application = Application(database, [Path(directory) / "unused"])
        timings = {}
        try:
            for name, options in [("all_size", {}), ("archives_size", {"category": "archives"}), ("date_page_100", {"sort_by": "modified_at", "page": 100})]:
                samples = []
                for _ in range(4):
                    started = time.perf_counter()
                    snapshot = application.get_snapshot(options)
                    samples.append(time.perf_counter() - started)
                    assert snapshot["overall"]["file_count"] == args.records
                timings[name] = round(statistics.median(samples) * 1000, 2)
            result = {"records": args.records, "batch_size": args.batch_size,
                      "insert_seconds": round(insert_seconds, 3),
                      "snapshot_median_ms": timings, "database_bytes": database.stat().st_size}
        finally:
            application.close()
    output = ROOT / ".cache" / "catalog-profile.json"
    output.parent.mkdir(exist_ok=True)
    output.write_text(json.dumps(result, indent=2), encoding="utf-8")
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
