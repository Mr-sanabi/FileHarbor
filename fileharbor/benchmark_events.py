"""Opt-in signals from the desktop applications to the benchmark runner."""

from dataclasses import asdict
import json
import os
from pathlib import Path
from time import perf_counter_ns


class BenchmarkEvents:
    def __init__(self, path):
        self.path = Path(path)

    @classmethod
    def from_environment(cls):
        path = os.environ.get("FILEHARBOR_BENCHMARK_EVENTS")
        return cls(path) if path else None

    def emit(self, event, **values):
        with self.path.open("a", encoding="utf-8") as stream:
            stream.write(json.dumps({"event": event, "ns": perf_counter_ns(), "pid": os.getpid(), **values}) + "\n")

    def model_ready(self, status, timing):
        root = status["root"]
        self.emit(
            "model_ready", scanner=status["scanner"], reader=status["mft_reader"],
            fallback=status["scanner_fallback"], files=status["files"], folders=status["folders"],
            errors=status["errors"], skipped=status["skipped"], logical_bytes=root["size"],
            allocated_bytes=root["allocated"], partial=root["partial"],
            allocated_partial=root["allocated_partial"], **asdict(timing),
        )
