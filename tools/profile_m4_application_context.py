"""Read-only benchmark and registry cross-check for the M4 application heuristic."""

import argparse
from collections import Counter
import json
import os
from pathlib import Path
from statistics import median
from sys import getsizeof, platform
from time import perf_counter, sleep

from fileharbor.application_context import application_owner, classify_application_roots
from fileharbor.file_filter import FILTER_PAGE_SIZE, FileFilter
from fileharbor.tree_session import TreeScanSession


def registered_locations():
    import winreg

    locations = set()
    uninstall = r"Software\Microsoft\Windows\CurrentVersion\Uninstall"
    for hive in (winreg.HKEY_LOCAL_MACHINE, winreg.HKEY_CURRENT_USER):
        for view in (winreg.KEY_WOW64_32KEY, winreg.KEY_WOW64_64KEY):
            try:
                with winreg.OpenKey(hive, uninstall, access=winreg.KEY_READ | view) as parent:
                    for index in range(winreg.QueryInfoKey(parent)[0]):
                        try:
                            with winreg.OpenKey(parent, winreg.EnumKey(parent, index)) as key:
                                value, _ = winreg.QueryValueEx(key, "InstallLocation")
                            if isinstance(value, str):
                                path = Path(os.path.expandvars(value.strip().strip('"')))
                                if path.is_absolute():
                                    locations.add(path)
                        except OSError:
                            continue
            except OSError:
                continue
    return locations


def directory_id(tree, relative):
    node_id = 1
    for component in relative.parts:
        node_id = next((child for child in tree.nodes[node_id].children or ()
                        if tree.nodes[child].directory and tree.nodes[child].name.casefold() == component.casefold()), None)
        if node_id is None:
            return None
    return node_id


def cross_check(tree, roots, registered):
    root = Path(tree.root_path)
    registered_ids = set()
    for path in registered:
        if not path.is_relative_to(root):
            continue
        node_id = directory_id(tree, path.relative_to(root))
        if node_id is not None and not tree.nodes[node_id].skip:
            registered_ids.add(node_id)
    enclosing = {application_owner(tree, roots, node_id) for node_id in registered_ids}
    covered = {node_id for node_id in registered_ids if application_owner(tree, roots, node_id) is not None}
    return {
        "visible_registry_locations": len(registered_ids),
        "registry_locations_with_exact_match": len(registered_ids & roots.keys()),
        "registry_locations_covered_by_app": len(covered),
        "roots_with_registry_corroboration": len(enclosing - {None}),
    }, registered_ids, covered


def measure_filter(tree, roots, kind, extension, repeats):
    first, full, counts = [], [], set()
    for _ in range(repeats):
        started = perf_counter()
        query = FileFilter(tree, 1, kind, extension, roots)
        count = 0
        while True:
            page = query.read(FILTER_PAGE_SIZE)
            count += len(page["items"])
            if count and len(first) == len(full):
                first.append((perf_counter() - started) * 1000)
            if page["done"]:
                break
        if len(first) == len(full):
            first.append((perf_counter() - started) * 1000)
        full.append((perf_counter() - started) * 1000)
        counts.add(count)
    if len(counts) != 1:
        raise RuntimeError("The completed tree returned different match counts")
    return {"matches": counts.pop(), "first_batch_ms": round(median(first), 2), "full_ms": round(median(full), 2)}


def benchmark(path, registered, repeats, details=False):
    stage = {}

    class BetaScanSession(TreeScanSession):
        def _scan(self, run):
            super()._scan(run)
            if run.model is not None and run.phase == "scanning" and not run.cancelled.is_set():
                stage["tree"] = run.model
                start = perf_counter()
                stage["roots"] = classify_application_roots(run.model, run.cancelled)
                stage["elapsed"] = perf_counter() - start

    session = BetaScanSession()
    start = perf_counter()
    try:
        session.start(str(path))
        status = session.status()
        while status["phase"] == "scanning":
            if perf_counter() - start > 240:
                raise TimeoutError(f"Scan of {path} exceeded four minutes")
            sleep(0.02)
            status = session.status()
        total = perf_counter() - start
        if status["phase"] != "completed":
            raise RuntimeError(f"Scan of {path} failed: {status['error']}")
    finally:
        session.close()

    tree, roots = stage["tree"], stage["roots"]
    comparisons, registered_ids, covered = cross_check(tree, roots, registered)
    results = {}
    for label, kind, extension in (("pdf", "extension", "pdf"), ("images", "images", "")):
        results[label] = {
            "same_filter_without_app_rules": measure_filter(tree, {}, kind, extension, repeats),
            "hide_application_files": measure_filter(tree, roots, kind, extension, repeats),
        }
    report = {
        "volume": str(path), "scanner": status["scanner"], "files": status["files"], "folders": status["folders"],
        "errors": status["errors"], "skipped": status["skipped"], "scan_total_ms": round(total * 1000, 2),
        "classification_ms": round(stage["elapsed"] * 1000, 2),
        "root_index_bytes": getsizeof(roots) + sum(getsizeof(key) for key in roots),
        "recognized_roots_by_rule": dict(Counter(roots.values())),
        "registry_cross_check": comparisons, "filter": results,
    }
    if details:
        confirmed_roots = {application_owner(tree, roots, registered_id) for registered_id in covered}
        report["roots_without_registry_corroboration"] = [
            tree.path(node_id) for node_id in roots if node_id not in confirmed_roots
        ]
        report["uncovered_registry_locations"] = [tree.path(node_id) for node_id in sorted(registered_ids - covered)]
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, nargs="+")
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--details", action="store_true", help="Include local application paths in the report")
    parser.add_argument("--output", type=Path, help="Write the report as UTF-8 JSON")
    options = parser.parse_args()
    if platform != "win32" or options.repeats < 1:
        parser.error("The benchmark requires Windows and a positive repeat count")
    registered = registered_locations()
    result = []
    for path in options.root:
        result.append(benchmark(path.resolve(), registered, options.repeats, options.details))
        if options.output:
            options.output.write_text(json.dumps(result, indent=2, ensure_ascii=False), encoding="utf-8")
    if not options.output:
        print(json.dumps(result, indent=2, ensure_ascii=True))


if __name__ == "__main__":
    main()
