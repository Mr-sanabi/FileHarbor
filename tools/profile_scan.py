"""Time fresh FileHarbor scans of a synthetic tree, through the application API."""

import argparse
import json
from pathlib import Path
import statistics
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from fileharbor.application import Application


def create_fixture(root, layout, files, directories):
    collection = root / "Downloads"
    base = collection if layout == "grouped" else root
    dirs = [base / f"project-{index:04d}" / "nested" for index in range(directories)]
    for folder in dirs:
        folder.mkdir(parents=True)
    for index in range(files):
        size = index % 251 + 1
        (dirs[index % directories] / f"item-{index:06d}.txt").write_bytes(b"x" * size)
    return collection, sum(index % 251 + 1 for index in range(files))


def measure_scan(database, root, collection, expected_count, expected_bytes, poll_seconds):
    app = Application(database, [root], folder_roots=[collection])
    try:
        start = time.perf_counter()
        if not app.start_scan()["started"]:
            raise RuntimeError("The benchmark scan did not start.")
        first_rows = None
        revision = -1
        while True:
            status = app.get_status()
            phase = status["scan"]["phase"]
            if first_rows is None and (status["revision"] != revision or phase != "scanning"):
                page = app.get_snapshot()
                revision = page["revision"]
                if page["files"]:
                    if not all(Path(row["path"]).name and row["size_bytes"] > 0 for row in page["files"]):
                        raise RuntimeError("First results are missing a name or size.")
                    first_rows = time.perf_counter() - start
            if phase == "completed":
                finished = time.perf_counter() - start
                result = app.get_snapshot()
                expected = {"file_count": expected_count, "total_bytes": expected_bytes}
                if first_rows is None or result["overall"] != expected or result["scan"]["skipped"]:
                    raise RuntimeError("The scan results do not match the synthetic fixture.")
                return {"first_rows_seconds": first_rows, "completion_seconds": finished}
            if phase != "scanning":
                raise RuntimeError(f"Unexpected scan state: {status['scan']}")
            if time.perf_counter() - start > 120:
                raise TimeoutError("The benchmark scan exceeded 120 seconds.")
            time.sleep(poll_seconds)
    finally:
        app.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--files", type=int, default=12000)
    parser.add_argument("--directories", type=int, default=120)
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--poll-ms", type=int, default=10)
    args = parser.parse_args()
    if not 1 <= args.directories <= args.files or min(args.runs, args.poll_ms) < 1:
        parser.error("Use positive values and no more directories than files.")

    cache = ROOT / ".cache"
    cache.mkdir(exist_ok=True)
    results = {}
    with tempfile.TemporaryDirectory(prefix="scan-profile-", dir=cache) as directory:
        temporary = Path(directory)
        for layout in ("loose", "grouped"):
            root = temporary / layout
            collection, expected_bytes = create_fixture(root, layout, args.files, args.directories)
            expected_count = args.directories if layout == "grouped" else args.files
            samples = [
                measure_scan(temporary / f"{layout}-{run}.sqlite3", root, collection,
                             expected_count, expected_bytes, args.poll_ms / 1000)
                for run in range(args.runs)
            ]
            results[layout] = {
                "expected_catalog_rows": expected_count,
                "median": {key: statistics.median(sample[key] for sample in samples) for key in samples[0]},
                "samples": samples,
            }
    report = {"fixture": vars(args), "layouts": results}
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
