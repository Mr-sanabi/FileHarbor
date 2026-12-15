"""Compare independent MFT and Standard trees on the same live NTFS volume."""

import argparse
from collections import Counter
import json
import os
from threading import Event, Timer
from time import perf_counter, sleep

from profile_m3 import memory, ntfs_scanner, tree_session


def scan_standard(path, timeout):
    session = tree_session.TreeScanSession()
    start = perf_counter()
    try:
        session.start(path)
        while (status := session.status())["phase"] == "scanning":
            if perf_counter() - start >= timeout:
                session.cancel(status["generation"])
                raise TimeoutError("Standard comparison scan exceeded its time limit")
            sleep(0.1)
        if status["phase"] != "completed":
            raise RuntimeError(status["error"])
        return session._run.model, {
            "elapsed_seconds": perf_counter() - start,
            "errors": status["errors"],
            "skipped": status["skipped"],
        }
    finally:
        session.close()


def children(model, node):
    return {model.nodes[child].name: child for child in node.children or ()}


def compare(raw, standard, include_paths=False):
    counts = Counter()
    branches = []

    def missing(node, side, other_parent, name, model):
        state = "skipped" if other_parent.skip else "partial" if other_parent.incomplete else "complete"
        files = node.files
        folders = node.folders + int(node.directory)
        counts[f"{side}_only_files"] += files
        counts[f"{side}_only_folders"] += folders
        counts[f"{side}_only_files_other_parent_{state}"] += files
        if include_paths and files + folders >= 20:
            path = os.path.join(model.path(node.parent), name)
            branches.append((files + folders, path, side, state))

    pending = [(1, 1)]
    while pending:
        raw_id, standard_id = pending.pop()
        raw_node, standard_node = raw.nodes[raw_id], standard.nodes[standard_id]
        raw_names = children(raw, raw_node)
        standard_names = children(standard, standard_node)
        counts["shared_folders"] += 1
        if raw_node.skip != standard_node.skip:
            counts["shared_folder_skip_mismatch"] += 1
        for name, child in raw_names.items():
            candidate = raw.nodes[child]
            peer = standard_names.pop(name, None)
            if peer is None:
                missing(candidate, "mft", standard_node, name, raw)
                continue
            observed = standard.nodes[peer]
            if candidate.directory != observed.directory:
                counts["kind_mismatch"] += 1
            elif candidate.directory:
                pending.append((child, peer))
            else:
                counts["shared_files"] += 1
                counts["shared_file_skip_mismatch"] += candidate.skip != observed.skip
                counts["shared_mft_unknown_size"] += bool(candidate.missing_size)
                counts["shared_standard_unknown_size"] += bool(observed.missing_size)
                if not (candidate.missing_size or observed.missing_size):
                    counts["shared_size_mismatch"] += candidate.size != observed.size
                counts["shared_mft_unknown_allocation"] += bool(candidate.missing_allocation)
                counts["shared_standard_unknown_allocation"] += bool(observed.missing_allocation)
                if not (candidate.missing_allocation or observed.missing_allocation):
                    counts["shared_allocation_mismatch"] += candidate.allocated != observed.allocated
        for name, child in standard_names.items():
            missing(standard.nodes[child], "standard", raw_node, name, standard)
    result = {"counts": counts}
    if include_paths:
        result["largest_exclusive_branches"] = sorted(branches, reverse=True)[:30]
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("path", help="Local NTFS drive root or directory")
    parser.add_argument("--include-paths", action="store_true", help="Include names of large exclusive branches")
    parser.add_argument("--timeout", type=int, default=360, help="Time limit in seconds for each scan")
    args = parser.parse_args()
    if args.timeout < 1:
        parser.error("--timeout must be positive")
    path = os.path.abspath(args.path)
    start = perf_counter()
    cancelled = Event()
    deadline = Timer(args.timeout, cancelled.set)
    deadline.start()
    try:
        prepared = ntfs_scanner.prepare_ntfs_scanner(path, cancelled)
    finally:
        deadline.cancel()
    mft_info = {
        "elapsed_seconds": perf_counter() - start,
        "errors": prepared.errors,
        "skipped": prepared.skipped,
        "memory": memory(),
    }
    standard, standard_info = scan_standard(path, args.timeout)
    raw = prepared.model
    for model, report in ((raw, mft_info), (standard, standard_info)):
        report["files"] = model.nodes[1].files
        report["folders"] = model.nodes[1].folders
    print(json.dumps({"mft": mft_info, "standard": standard_info, **compare(raw, standard, args.include_paths)}, indent=2))


if __name__ == "__main__":
    main()
