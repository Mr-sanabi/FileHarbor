"""Compare the backends on the same local NTFS subtree without either GUI."""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Event
from time import perf_counter

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from fileharbor.ntfs_scanner import MFT_READERS, prepare_ntfs_scanner

FIELDS = ("kind", "size", "allocated", "files", "folders", "partial", "allocated_partial", "hardlink_alias")
DEFAULT_BINARY = ROOT / "rust-native" / "target" / "release" / "fileharbor-native-rust.exe"


def tree_nodes(tree, root):
    nodes = []
    for node_id in range(1, len(tree.nodes)):
        relative = os.path.relpath(tree.path(node_id), root)
        node = tree.dto(node_id)
        nodes.append({"path": "" if relative == "." else relative, **{key: node[key] for key in FIELDS}})
    return nodes


def python_report(root, reader):
    start = perf_counter()
    prepared = prepare_ntfs_scanner(str(root), Event(), reader=reader)
    elapsed = perf_counter() - start
    return {"scanner": "MFT", "reader": reader, "elapsed_seconds": elapsed,
            "errors": prepared.errors, "skipped": prepared.skipped, "nodes": tree_nodes(prepared.model, root)}


def rust_report(root, reader, binary, report_path, timeout):
    subprocess.run([str(binary), "--scan-root", str(root), "--mft-reader", reader,
                    "--scan-json", str(report_path)], check=True, timeout=timeout)
    with report_path.open(encoding="utf-8") as file:
        return json.load(file)


def compare(python, rust, reader):
    for label, report in (("Python", python), ("Rust", rust)):
        if (report.get("scanner"), report.get("reader")) != ("MFT", reader):
            raise ValueError(f"{label} did not complete with MFT ({reader})")
    differences = []
    for key in ("errors", "skipped"):
        if python[key] != rust[key]:
            differences.append({"field": key, "python": python[key], "rust": rust[key]})

    def by_path(report):
        nodes = {node["path"]: node for node in report["nodes"]}
        if len(nodes) != len(report["nodes"]) or "" not in nodes:
            raise ValueError("Report contains duplicate paths or has no root")
        return nodes

    left, right = by_path(python), by_path(rust)
    for path in sorted(left.keys() ^ right.keys()):
        differences.append({"path": path, "only_in": "Python" if path in left else "Rust"})
    for path in sorted(left.keys() & right.keys()):
        for key in FIELDS:
            if left[path][key] != right[path][key]:
                differences.append({"path": path, "field": key, "python": left[path][key], "rust": right[path][key]})
    return differences


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    scope = parser.add_mutually_exclusive_group(required=True)
    scope.add_argument("--scan-root", type=Path, help="Local NTFS directory or drive")
    scope.add_argument("--fixture", action="store_true", help="Create and check a stable local NTFS fixture")
    parser.add_argument("--mft-reader", choices=MFT_READERS, default="ioctl")
    parser.add_argument("--rust-exe", type=Path, default=DEFAULT_BINARY)
    parser.add_argument("--rust-timeout", type=float, default=300.0)
    args = parser.parse_args(argv)
    binary = args.rust_exe.absolute()
    if not binary.is_file():
        parser.error(f"Rust release executable does not exist: {binary}")
    cache = ROOT / ".cache"
    cache.mkdir(exist_ok=True)
    try:
        with TemporaryDirectory(prefix="mft-comparison-", dir=cache) as temp:
            if args.fixture:
                from tests.test_ntfs_scanner import make_live_fixture, standard_tree

                root = Path(temp) / "fixture"
                root.mkdir()
                make_live_fixture(root)
                expected = sorted(tree_nodes(standard_tree(str(root), Event()), root), key=lambda row: row["path"])
            else:
                root = args.scan_root.absolute()
            python = python_report(root, args.mft_reader)
            rust = rust_report(root, args.mft_reader, binary, Path(temp) / "rust.json", args.rust_timeout)
            differences = compare(python, rust, args.mft_reader)
            if args.fixture and sorted(python["nodes"], key=lambda row: row["path"]) != expected:
                differences.append({"fixture": "Python MFT and Win32 metadata disagree on the stable fixture"})
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        parser.exit(1, f"MFT comparison failed: {error}\n")
    summary = {"scanner": "MFT", "reader": args.mft_reader, "differences": len(differences),
               "first_differences": differences[:15]}
    for label, report in (("python", python), ("rust", rust)):
        summary[label] = {key: report[key] for key in ("elapsed_seconds", "errors", "skipped")}
        summary[label]["nodes"] = len(report["nodes"])
        summary[label]["root"] = next(node for node in report["nodes"] if not node["path"])
    print(json.dumps(summary, indent=2))
    return bool(differences)


if __name__ == "__main__":
    raise SystemExit(main())
