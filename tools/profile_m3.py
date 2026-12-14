"""Reproduce the Windows scanner baseline and measure phases separately."""

import argparse
from collections import defaultdict
from contextlib import contextmanager, ExitStack
import ctypes
from ctypes import wintypes
from functools import wraps
from heapq import heappush, heapreplace
import json
import os
from pathlib import Path
import platform
from queue import Queue
from statistics import median
import subprocess
import sys
from tempfile import TemporaryDirectory
from threading import Lock, local
from time import perf_counter_ns, process_time_ns, sleep
from unittest.mock import patch

from profile_tree_scan import ROOT, memory

from fileharbor import ntfs_probe, ntfs_scanner, tree_session
from fileharbor.tree_model import ScanTree
from fileharbor.tree_scan import StandardScanner
from fileharbor.windows_metadata import DIRECTORY, OFFLINE_OR_RECALL, REPARSE, logical_size, modified_ms


class PhaseProbe:
    def __init__(self):
        self.buckets = []
        self.lock = Lock()
        self.thread = local()
        self.peak_queue = 0

    def record(self, name, ns):
        bucket = getattr(self.thread, "bucket", None)
        if bucket is None:
            bucket = self.thread.bucket = defaultdict(lambda: [0, 0])
            with self.lock:
                self.buckets.append(bucket)
        value = bucket[name]
        value[0] += 1
        value[1] += ns

    def wrap(self, fn, label):
        @wraps(fn)
        def timed(*args, **kwargs):
            name = label(*args) if callable(label) else label
            start = perf_counter_ns()
            try:
                return fn(*args, **kwargs)
            finally:
                self.record(name, perf_counter_ns() - start)

        return timed

    def totals(self):
        merged = defaultdict(lambda: [0, 0])
        for bucket in self.buckets:
            for name, (calls, elapsed) in bucket.items():
                merged[name][0] += calls
                merged[name][1] += elapsed
        return {
            name: {"calls": calls, "thread_elapsed_ms": elapsed / 1e6}
            for name, (calls, elapsed) in sorted(merged.items())
        }

    def scanner(self, scanner, prefix=""):
        native = scanner.windows
        if native is None:
            raise RuntimeError("The phase profile requires Windows")
        for name in (
            "_get_attributes", "_find_first", "_find_first_ex", "_find_next", "_find_close", "file_metrics",
            "_open", "_close",
        ):
            label = prefix + name.lstrip("_") if prefix else name
            setattr(native, name, self.wrap(getattr(native, name), label))
        info_label = prefix + "get_info" if prefix else "_get_info"
        native._get_info = self.wrap(native._get_info, lambda *args: f"{info_label}_{args[1]}")
        scanner.root = self.wrap(scanner.root, prefix + "root_initialization")
        return scanner

    def queue_type(self):
        probe = self

        class ProfileQueue(Queue):
            def __init__(self, maxsize=0):
                super().__init__(maxsize)
                self.not_empty.wait = probe.wrap(self.not_empty.wait, "queue_wait_for_result")
                self.not_full.wait = probe.wrap(self.not_full.wait, "queue_wait_for_capacity")

            def _put(self, item):
                super()._put(item)
                probe.peak_queue = max(probe.peak_queue, self._qsize())

        return ProfileQueue


def io_counters():
    if os.name != "nt":
        return {}
    fields = ("reads", "writes", "other_ops", "read_bytes", "write_bytes", "other_bytes")

    class Counters(ctypes.Structure):
        _fields_ = [(name, ctypes.c_uint64) for name in fields]

    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.GetCurrentProcess.restype = wintypes.HANDLE
    query = kernel.GetProcessIoCounters
    query.argtypes = [wintypes.HANDLE, ctypes.POINTER(Counters)]
    query.restype = wintypes.BOOL
    values = Counters()
    if not query(kernel.GetCurrentProcess(), ctypes.byref(values)):
        raise ctypes.WinError(ctypes.get_last_error())
    return {name: getattr(values, name) for name in fields}


def measure(path, args, probe=None):
    scanner = StandardScanner()
    if probe:
        scanner = probe.scanner(scanner)
    session = tree_session.TreeScanSession(
        scanner, workers=args.worker, queue_size=args.queue, batch_size=args.batch,
    )
    initial_memory = memory()
    io_start = io_counters()
    first_page = None
    start_cpu = process_time_ns()
    start_wall = perf_counter_ns()
    try:
        generation = session.start(str(path))["generation"]
        while True:
            status = session.status()
            root = status["root"]
            if first_page is None and root and root["child_count"]:
                page = session.children(generation, root["id"], limit=1)
                if page["items"]:
                    first_page = (perf_counter_ns() - start_wall) / 1e6
            if status["phase"] != "scanning":
                break
            if perf_counter_ns() - start_wall >= 120 * 1e9:
                session.cancel(generation)
                raise TimeoutError("Scan exceeded 120 seconds")
            sleep(0.005)
        wall_ms = (perf_counter_ns() - start_wall) / 1e6
        cpu_ms = (process_time_ns() - start_cpu) / 1e6
        io_end = io_counters()
        final_memory = memory()
        if status["phase"] != "completed" or status["errors"] or status["skipped"]:
            raise RuntimeError(f"Unexpected scan completion: {status}")
        if (status["files"], status["folders"], root["size"]) != (
            args.files, args.directories, args.files * args.bytes_per_file,
        ):
            raise RuntimeError(f"Unexpected fixture totals: {status}")
        start = perf_counter_ns()
        first_sorted_page = session.children(generation, root["id"], sort="size", descending=True)
        first_sorted_page_ms = (perf_counter_ns() - start) / 1e6
        start = perf_counter_ns()
        page = session.children(generation, root["id"], offset=256, sort="size", descending=True)
        next_sorted_page_ms = (perf_counter_ns() - start) / 1e6
        start = perf_counter_ns()
        payload = json.dumps(page, separators=(",", ":"), ensure_ascii=False).encode()
        json_ms = (perf_counter_ns() - start) / 1e6
        first_payload_bytes = len(json.dumps(first_sorted_page, separators=(",", ":"), ensure_ascii=False).encode())
    finally:
        if not session.close():
            raise RuntimeError("Scanner coordinator did not exit")
    return {
        "wall_ms": wall_ms, "cpu_ms": cpu_ms,
        "mean_cpu_percent_of_one_core": 100 * cpu_ms / wall_ms,
        "files_per_second": status["files"] * 1000 / wall_ms,
        "first_page_ms": first_page, "initial_memory": initial_memory,
        "final_memory": final_memory, "process_io": {key: io_end[key] - val for key, val in io_start.items()},
        "logical_bytes": root["size"], "allocated_bytes": root["allocated"],
        "first_sorted_page_ms": first_sorted_page_ms, "next_sorted_page_ms": next_sorted_page_ms,
        "first_page_json_bytes": first_payload_bytes,
        "next_page_json_encode_ms": json_ms, "next_page_json_bytes": len(payload),
        "peak_result_queue_items": probe.peak_queue if probe else None,
        "phases": probe.totals() if probe else None,
    }


def worker(args):
    if not args.phases:
        return measure(args.fixture, args)
    probe = PhaseProbe()
    with (
        patch.object(ScanTree, "add", probe.wrap(ScanTree.add, "model_add_inclusive")),
        patch.object(ScanTree, "_apply", probe.wrap(ScanTree._apply, "model_aggregate")),
        patch.object(ScanTree, "aggregate_prepared",
                     probe.wrap(ScanTree.aggregate_prepared, "model_aggregate_prepared")),
        patch.object(ScanTree, "finish_directory", probe.wrap(ScanTree.finish_directory, "directory_finalize")),
        patch.object(tree_session, "Queue", probe.queue_type()),
    ):
        return measure(args.fixture, args, probe)


def trials(args):
    with TemporaryDirectory(prefix=".demo-test-", dir=ROOT) as folder:
        fixture = Path(folder)
        directories = [fixture / f"dir-{number:04d}" for number in range(args.directories)]
        for directory in directories:
            directory.mkdir()
        content = b"x" * args.bytes_per_file
        for number in range(args.files):
            parent = fixture if not directories or number % 2 == 0 else directories[(number // 2) % len(directories)]
            (parent / f"file-{number:07d}.bin").write_bytes(content)
        records = {workers: [] for workers in args.workers}
        common = [
            sys.executable, "-B", __file__, "--fixture", str(fixture), "--files", str(args.files),
            "--directories", str(args.directories), "--bytes-per-file", str(args.bytes_per_file),
            "--queue", str(args.queue), "--batch", str(args.batch),
        ]
        subprocess.run([*common, "--worker", str(args.workers[0])], check=True, capture_output=True)
        for repeat in range(args.repeat):
            order = args.workers[repeat % len(args.workers):] + args.workers[:repeat % len(args.workers)]
            for workers in order:
                result = subprocess.check_output([*common, "--worker", str(workers)], text=True)
                records[workers].append(json.loads(result))
        phases = None
        if args.phases:
            phases = json.loads(subprocess.check_output(
                [*common, "--worker", str(args.workers[0]), "--phases"], text=True,
            ))
    return {
        "environment": {
            "os": platform.platform(), "python": platform.python_version(),
            "processor": os.environ.get("PROCESSOR_IDENTIFIER") or platform.processor(),
            "logical_cpus": os.cpu_count(),
            "cache": "New fixture, a complete initial warm-up, no cache flush.",
        },
        "settings": {key: value for key, value in vars(args).items() if key != "fixture"},
        "summary": {
            workers: {
                name: [min(values), median(values), max(values)]
                for name in ("wall_ms", "cpu_ms", "files_per_second", "first_page_ms")
                if (values := [entry[name] for entry in runs])
            }
            for workers, runs in records.items()
        },
        "trials": records, "phase_run": phases,
    }


def verify_sample(model, metadata, count):
    """Compare sampled MFT files with Win32 after the timed scan."""
    outcomes = defaultdict(int)
    allocation_examples = []
    stride = max(1, (len(model.nodes) - 1) // count)
    for node_id in range(1, len(model.nodes), stride):
        node = model.nodes[node_id]
        if node.directory or node.skip:
            continue
        outcomes["sampled_files"] += 1
        path = model.path(node_id)
        try:
            data = metadata.attributes(path)
            if data.dwFileAttributes & (DIRECTORY | REPARSE | OFFLINE_OR_RECALL):
                outcomes["win32_blocked_or_changed"] += 1
                continue
            size = logical_size(data)
            allocated, identity = metadata.file_metrics(path, size)
        except OSError:
            outcomes["win32_unavailable"] += 1
            continue
        outcomes["compared"] += 1
        group = model.hardlinks.get(node.identity)
        mft_allocated = group.allocation if group is not None else (None if node.missing_allocation else node.allocated)
        if node.missing_size:
            outcomes["mft_size_unknown"] += 1
        elif node.size != size:
            outcomes["size_mismatch"] += 1
        if mft_allocated is None:
            outcomes["mft_allocation_unknown"] += 1
        elif mft_allocated != allocated:
            difference = mft_allocated - allocated
            attributes = data.dwFileAttributes
            outcomes["allocation_mismatch"] += 1
            outcomes["allocation_difference_bytes"] += difference
            outcomes[f"allocation_mismatch_attributes_{attributes:#x}"] += 1
            outcomes[f"allocation_difference_attributes_{attributes:#x}"] += difference
            example = (abs(difference), size, mft_allocated, allocated, attributes)
            if len(allocation_examples) < 12:
                heappush(allocation_examples, example)
            elif example > allocation_examples[0]:
                heapreplace(allocation_examples, example)
        if bool(group) != bool(identity):
            outcomes["hardlink_mismatch"] += 1
            outcomes["hardlink_only_mft" if group is not None else "hardlink_only_win32"] += 1
            if group is not None and len(group.members) > 1:
                outcomes["hardlink_only_mft_multiple_paths"] += 1
        if node.modified != modified_ms(data):
            outcomes["modified_mismatch"] += 1
    return {**outcomes, "largest_allocation_differences": sorted(allocation_examples, reverse=True)}


def measure_volume(path, args, probe=None):
    prepare = ntfs_scanner.prepare_ntfs_scanner if args.experimental_mft else None
    if args.mft_only:
        def prepare(path, cancelled):
            try:
                return ntfs_scanner.prepare_ntfs_scanner(path, cancelled)
            except ntfs_probe.NtfsProbeUnavailable as failure:
                raise RuntimeError(str(failure)) from failure

    scanner = StandardScanner()
    if probe:
        scanner = probe.scanner(scanner)
        if prepare:
            prepare = probe.wrap(prepare, "mft_prepare_inclusive")
    session = tree_session.TreeScanSession(
        scanner, prepare_mft=prepare,
        workers=args.worker, queue_size=args.queue, batch_size=args.batch,
    )
    initial_memory = memory()
    initial_io = io_counters()
    started = perf_counter_ns()
    started_cpu = process_time_ns()
    first_page_ms = None
    try:
        generation = session.start(str(path))["generation"]
        while True:
            status = session.status()
            root = status["root"]
            if first_page_ms is None and root and root["child_count"]:
                page = session.children(generation, root["id"], limit=1)
                if page["items"]:
                    first_page_ms = (perf_counter_ns() - started) / 1e6
            if status["phase"] != "scanning":
                break
            if perf_counter_ns() - started > args.timeout * 1e9:
                session.cancel(generation)
                raise TimeoutError("Scan reached its time limit")
            sleep(0.1)
        wall_ms = (perf_counter_ns() - started) / 1e6
        cpu_ms = (process_time_ns() - started_cpu) / 1e6
        final_memory = memory()
        final_io = io_counters()
        phases = probe.totals() if probe else None
        verification = None
        if args.verify_sample and status["phase"] == "completed" and status["scanner"] == "MFT":
            verification = verify_sample(session._run.model, StandardScanner().windows, args.verify_sample)
        return {
            "phase": status["phase"], "files": status["files"], "directories": status["folders"],
            "scanner": status["scanner"], "scanner_fallback": status["scanner_fallback"],
            "error": status["error"],
            "errors": status["errors"], "skipped": status["skipped"],
            "warnings": status["warnings"],
            "logical_bytes": root["size"] if root else None,
            "allocated_bytes": root["allocated"] if root else None,
            "allocated_partial": root["allocated_partial"] if root else None,
            "wall_ms": wall_ms, "cpu_ms": cpu_ms, "first_page_ms": first_page_ms,
            "files_per_second": status["files"] * 1000 / wall_ms,
            "initial_memory": initial_memory, "final_memory": final_memory,
            "process_io": {key: final_io[key] - value for key, value in initial_io.items()},
            "workers": args.worker, "queue_size": args.queue, "batch_size": args.batch,
            "peak_result_queue_items": probe.peak_queue if probe else None,
            "phases": phases, "sample_verification": verification,
        }
    finally:
        if not session.close():
            raise RuntimeError("Scanner coordinator did not exit")


def profile_volume(path, args):
    probe = PhaseProbe()
    read_records = ntfs_probe._iter_records
    ioctl_records = ntfs_probe._iter_ioctl_records
    reader_context = ntfs_scanner.read_mft_records
    volume_context = ntfs_scanner._open_volume

    def timed_context(context, enter_label, exit_label):
        @contextmanager
        def measured(*args, **kwargs):
            stack = ExitStack()
            try:
                enter = probe.wrap(stack.enter_context, enter_label)
                yield enter(context(*args, **kwargs))
            except BaseException:
                if not stack.__exit__(*sys.exc_info()):
                    raise
            else:
                probe.wrap(stack.close, exit_label)()
        return measured

    def timed_reader(geometry, runs, header, read_bytes, *args, **kwargs):
        source = read_records(geometry, runs, header, probe.wrap(read_bytes, "mft_extent_read"), *args, **kwargs)
        yield from measure_iterator(source, "mft_iterate_inclusive")

    def timed_ioctl_reader(geometry, ioctl, cancelled):
        source = ioctl_records(geometry, probe.wrap(ioctl, "mft_record_ioctl"), cancelled)
        yield from measure_iterator(source, "mft_ioctl_iterate_inclusive")

    def measure_iterator(source, label):
        timed_next = probe.wrap(source.__next__, label)
        while True:
            try:
                record = timed_next()
            except StopIteration:
                return
            yield record

    with (
        patch.object(ntfs_probe, "_iter_records", timed_reader),
        patch.object(ntfs_probe, "_iter_ioctl_records", timed_ioctl_reader),
        patch.object(ntfs_probe, "decode_file_record", probe.wrap(ntfs_probe.decode_file_record, "mft_decode")),
        patch.object(ntfs_scanner, "read_mft_records", timed_context(
            reader_context, "mft_geometry_and_header", "mft_recheck",
        )),
        patch.object(ntfs_scanner, "_open_volume", timed_context(volume_context, "mft_open", "mft_close")),
        patch.object(ntfs_scanner, "_index_records", probe.wrap(ntfs_scanner._index_records, "mft_index_inclusive")),
        patch.object(ntfs_scanner, "_build_tree", probe.wrap(ntfs_scanner._build_tree, "mft_build_inclusive")),
        patch.object(ntfs_scanner.WindowsMetadata, "ntfs_metrics",
                     probe.wrap(ntfs_scanner.WindowsMetadata.ntfs_metrics, "mft_win32_metrics")),
        patch.object(ntfs_scanner, "_resolve_conflict",
                     probe.wrap(ntfs_scanner._resolve_conflict, "mft_win32_name_conflict")),
        patch.object(tree_session.TreeScanSession, "_build",
                     probe.wrap(tree_session.TreeScanSession._build, "build_inclusive")),
        patch.object(tree_session.TreeScanSession, "status",
                     probe.wrap(tree_session.TreeScanSession.status, "backend_status")),
        patch.object(tree_session.TreeScanSession, "children",
                     probe.wrap(tree_session.TreeScanSession.children, "backend_first_page")),
        patch.object(ScanTree, "add", probe.wrap(ScanTree.add, "model_add_inclusive")),
        patch.object(ScanTree, "_apply", probe.wrap(ScanTree._apply, "model_aggregate")),
        patch.object(ScanTree, "aggregate_prepared",
                     probe.wrap(ScanTree.aggregate_prepared, "model_aggregate_prepared")),
        patch.object(ScanTree, "finish_directory", probe.wrap(ScanTree.finish_directory, "directory_finalize")),
        patch.object(tree_session, "Queue", probe.queue_type()),
    ):
        return measure_volume(path, args, probe)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--files", type=int, default=20_000)
    parser.add_argument("--directories", type=int, default=64)
    parser.add_argument("--bytes-per-file", type=int, default=1024)
    parser.add_argument("--workers", type=int, nargs="+", default=[4, 1, 2, 8])
    parser.add_argument("--queue", type=int, default=8)
    parser.add_argument("--batch", type=int, default=128)
    parser.add_argument("--repeat", type=int, default=3)
    parser.add_argument("--phases", action="store_true")
    parser.add_argument("--scan-root", type=Path, help="Scan an existing path and report aggregate counts")
    parser.add_argument("--mft", "--experimental-mft", dest="experimental_mft", action="store_true",
                        help="Try the MFT provider with --scan-root")
    parser.add_argument("--mft-only", action="store_true", help="Measure the MFT attempt without Standard fallback")
    parser.add_argument("--verify-sample", type=int, default=0,
                        help="After timing, compare approximately this many positions in an MFT tree with Win32")
    parser.add_argument("--timeout", type=int, default=300)
    parser.add_argument("--fixture", type=Path, help=argparse.SUPPRESS)
    parser.add_argument("--worker", type=int, default=4, help=argparse.SUPPRESS)
    args = parser.parse_args()
    if min(args.files, args.queue, args.batch, args.repeat, args.worker, args.timeout, *args.workers) < 1:
        parser.error("Use positive settings for file count, queue, batch, repeat and workers")
    if min(args.directories, args.bytes_per_file) < 0:
        parser.error("Directory count and file size must be nonnegative")
    if args.mft_only:
        args.experimental_mft = True
    if args.experimental_mft and not args.scan_root:
        parser.error("MFT profiling requires --scan-root")
    if args.verify_sample < 0 or (args.verify_sample and not args.experimental_mft):
        parser.error("--verify-sample requires MFT profiling and a nonnegative sample size")
    if args.scan_root:
        result = profile_volume(args.scan_root, args) if args.phases else measure_volume(args.scan_root, args)
    else:
        result = worker(args) if args.fixture else trials(args)
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
