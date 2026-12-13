"""Measure the M2 scanner on disposable files in the workspace."""

import argparse
import ctypes
from ctypes import wintypes
import json
import os
from pathlib import Path
import platform
import sys
from tempfile import TemporaryDirectory
from time import perf_counter, process_time, sleep


ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from fileharbor.tree_session import TreeScanSession


def memory():
    if os.name != "nt":
        return None

    class ProcessMemory(ctypes.Structure):
        _fields_ = [
            ("size", wintypes.DWORD),
            ("page_faults", wintypes.DWORD),
            ("peak_working_set", ctypes.c_size_t),
            ("working_set", ctypes.c_size_t),
            ("peak_paged_pool", ctypes.c_size_t),
            ("paged_pool", ctypes.c_size_t),
            ("peak_nonpaged_pool", ctypes.c_size_t),
            ("nonpaged_pool", ctypes.c_size_t),
            ("pagefile", ctypes.c_size_t),
            ("peak_pagefile", ctypes.c_size_t),
        ]

    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    counters = ProcessMemory()
    counters.size = ctypes.sizeof(counters)
    current_process = kernel.GetCurrentProcess
    current_process.argtypes = []
    current_process.restype = wintypes.HANDLE
    query = kernel.K32GetProcessMemoryInfo
    query.argtypes = [wintypes.HANDLE, ctypes.POINTER(ProcessMemory), wintypes.DWORD]
    query.restype = wintypes.BOOL
    if not query(current_process(), ctypes.byref(counters), counters.size):
        return None
    return {
        "working_set_bytes": counters.working_set,
        "peak_working_set_bytes": counters.peak_working_set,
    }


def profile(path, arguments):
    session = TreeScanSession(
        workers=arguments.workers, queue_size=arguments.queue, batch_size=arguments.batch,
    )
    initial_memory = memory()
    start_cpu = process_time()
    start_wall = perf_counter()
    first_rows_ms = None
    deadline = start_wall + 120
    try:
        generation = session.start(str(path))["generation"]
        while True:
            status = session.status()
            root = status["root"]
            if first_rows_ms is None and root and root["child_count"]:
                page = session.children(generation, root["id"], limit=1)
                if page["items"]:
                    first_rows_ms = round((perf_counter() - start_wall) * 1000, 3)
            if status["phase"] != "scanning":
                break
            if perf_counter() >= deadline:
                raise TimeoutError("Scan did not complete within 120 seconds")
            sleep(0.005)
        cpu = process_time() - start_cpu
        duration = perf_counter() - start_wall
        peak = memory()
        if status["phase"] != "completed" or status["errors"] or status["skipped"]:
            raise RuntimeError(f"Unexpected scan result: {status}")
        if (status["files"], status["folders"], root["size"]) != (
            arguments.files, arguments.directories, arguments.files * arguments.bytes_per_file,
        ):
            raise RuntimeError(f"Fixture totals did not match scan results: {status}")
        page = session.children(generation, root["id"], sort="size", descending=True)
    finally:
        session.close()
    return {
        "files": status["files"],
        "directories": status["folders"],
        "logical_bytes": root["size"],
        "allocated_bytes": root["allocated"],
        "scan_ms": round(duration * 1000, 3),
        "cpu_ms": round(cpu * 1000, 3),
        "mean_cpu_percent_of_one_core": round(100 * cpu / duration, 1),
        "first_visible_backend_page_ms": first_rows_ms,
        "initial_memory": initial_memory,
        "final_memory": peak,
        "root_page_rows": len(page["items"]),
        "root_page_json_bytes": len(json.dumps(page, separators=(",", ":"), ensure_ascii=False).encode("utf-8")),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--files", type=int, default=20_000)
    parser.add_argument("--directories", type=int, default=64)
    parser.add_argument("--bytes-per-file", type=int, default=1024)
    parser.add_argument("--workers", type=int, default=4)
    parser.add_argument("--queue", type=int, default=8)
    parser.add_argument("--batch", type=int, default=128)
    arguments = parser.parse_args()
    if arguments.files < 1 or arguments.directories < 0 or arguments.bytes_per_file < 0:
        parser.error("Use positive file count and nonnegative directory count and size")
    with TemporaryDirectory(prefix=".demo-test-", dir=ROOT) as folder:
        root = Path(folder)
        directories = [root / f"dir-{index:04d}" for index in range(arguments.directories)]
        for directory in directories:
            directory.mkdir()
        content = b"x" * arguments.bytes_per_file
        # Half of the files occupy a single directory to exercise deep pagination.
        for index in range(arguments.files):
            parent = root if not directories or index % 2 == 0 else directories[(index // 2) % len(directories)]
            (parent / f"file-{index:06d}.bin").write_bytes(content)
        result = profile(root, arguments)
    print(json.dumps({
        "environment": {
            "os": platform.platform(),
            "python": platform.python_version(),
            "processor": os.environ.get("PROCESSOR_IDENTIFIER") or platform.processor(),
            "logical_cpus": os.cpu_count(),
            "cache": "Fixture freshly created. No system/file cache flush performed.",
        },
        "settings": vars(arguments),
        "result": result,
    }, indent=2))


if __name__ == "__main__":
    main()
