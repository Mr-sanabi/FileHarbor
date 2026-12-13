"""Compare the in-memory tree before and after the M3 slot split."""

import argparse
import hashlib
import json
from pathlib import Path
import statistics
import subprocess
import sys
import time
import types


ROOT = Path(__file__).resolve().parents[1]


def worker(source, count):
    sys.path.insert(0, str(ROOT))
    from fileharbor.tree_scan import Entry
    from tools.profile_tree_scan import memory

    module = types.ModuleType("model_under_test")
    sys.modules[module.__name__] = module
    exec(source, module.__dict__)
    startup = memory()
    tree = module.ScanTree("D:/fixture", Entry("fixture", True, 0, 0, 0))
    directories = 1024 if count > 20_000 else 64
    cpu_start = time.process_time()
    wall_start = time.perf_counter()
    for index in range(directories):
        tree.add(1, Entry(f"directory-{index:04d}", True, 0, 0, 100_000 + index))
    for index in range(count):
        parent = 2 if index < count // 2 else 3 + index % (directories - 1)
        identity = (55, index // 2) if index % 200 < 2 else None
        allocation = None if index % 105 == 0 else 4096
        tree.add(parent, Entry(
            f"report-{index:09d}.dat", False, 1024 + index % 100, allocation,
            120_000 + index, identity,
        ))
    for directory_id in range(directories + 1, 0, -1):
        tree.finish_directory(directory_id, directory_id % 13 == 0)
    tree.take_changes()
    build_ms = (time.perf_counter() - wall_start) * 1000
    cpu_ms = (time.process_time() - cpu_start) * 1000
    after_build = memory()

    sort_start = time.perf_counter()
    fields = sorted(module.SORT_FIELDS)
    pages = [tree.page(2, 0, 128, field, False) for field in fields]
    sort_ms = (time.perf_counter() - sort_start) * 1000
    after_sort = memory()
    digest = hashlib.sha256()
    for node_id in range(1, len(tree.nodes)):
        digest.update(json.dumps(tree.dto(node_id), ensure_ascii=True).encode())
    digest.update(json.dumps(pages).encode())
    return {
        "files": count,
        "directories": directories,
        "build_ms": build_ms,
        "cpu_ms": cpu_ms,
        "seven_first_pages_ms": sort_ms,
        "working_set_bytes": after_build["working_set_bytes"],
        "working_set_growth_bytes": after_build["working_set_bytes"] - startup["working_set_bytes"],
        "peak_build_bytes": after_build["peak_working_set_bytes"],
        "peak_sort_bytes": after_sort["peak_working_set_bytes"],
        "file_object_bytes": sys.getsizeof(tree.nodes[-1]),
        "dto_and_page_sha256": digest.hexdigest(),
    }


def compare(baseline, count, repeats):
    sources = {
        "baseline": subprocess.check_output(
            ["git", "show", f"{baseline}:fileharbor/tree_model.py"],
            cwd=ROOT, encoding="utf-8",
        ),
        "candidate": (ROOT / "fileharbor" / "tree_model.py").read_text(encoding="utf-8"),
    }
    results = {mode: [] for mode in sources}
    for repeat in range(repeats):
        modes = tuple(sources) if repeat % 2 == 0 else tuple(reversed(sources))
        for mode in modes:
            process = subprocess.run(
                [sys.executable, "-B", str(Path(__file__).resolve()), "--worker", str(count)],
                input=sources[mode], cwd=ROOT, encoding="utf-8", capture_output=True, check=True,
            )
            results[mode].append(json.loads(process.stdout))
    hashes = {row["dto_and_page_sha256"] for runs in results.values() for row in runs}
    if len(hashes) != 1:
        raise RuntimeError(f"Tree outputs do not match: {hashes}")
    medians = {}
    for mode, runs in results.items():
        medians[mode] = {
            key: statistics.median(row[key] for row in runs)
            for key, value in runs[0].items() if isinstance(value, (int, float))
        }
    return {"runs": results, "medians": medians, "dto_and_page_sha256": hashes.pop()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--baseline", default="bcc113b")
    parser.add_argument("--files", type=int, nargs="+", default=[20_000, 350_000])
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--worker", type=int, help=argparse.SUPPRESS)
    arguments = parser.parse_args()
    if sys.platform != "win32":
        parser.error("this benchmark uses Windows working-set counters")
    if arguments.repeats < 1 or min(arguments.files) < 1:
        parser.error("file and repeat counts must be positive")
    if arguments.worker is not None:
        print(json.dumps(worker(sys.stdin.read(), arguments.worker)))
        return
    results = [compare(arguments.baseline, count, arguments.repeats) for count in arguments.files]
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
