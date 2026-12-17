"""Opt-in measurements for a single MFT scan."""

from contextlib import contextmanager
from dataclasses import dataclass
from time import perf_counter_ns


@dataclass(slots=True)
class MftTiming:
    mft_read_ns: int = 0
    parse_ns: int = 0
    tree_ns: int = 0
    aggregation_ns: int = 0
    scan_elapsed_ns: int = 0

    def wrap_read(self, read):
        def timed_read(*args):
            started = perf_counter_ns()
            try:
                return read(*args)
            finally:
                self.mft_read_ns += perf_counter_ns() - started

        return timed_read

    @contextmanager
    def measure(self, phase, *, excluding=None):
        nested_before = getattr(self, excluding) if excluding is not None else 0
        started = perf_counter_ns()
        try:
            yield
        finally:
            elapsed = perf_counter_ns() - started
            if excluding is not None:
                elapsed -= getattr(self, excluding) - nested_before
            setattr(self, phase, getattr(self, phase) + elapsed)
