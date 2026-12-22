"""Compare FileHarbor release builds on same-root Refresh from elevated Windows."""

import argparse
import ctypes as C
import importlib.util
import json
import os
from pathlib import Path
import re
import statistics
import subprocess
from time import monotonic, sleep


spec = importlib.util.spec_from_file_location(
    "native_session", Path(__file__).with_name("stress-native-session.py")
)
ui = importlib.util.module_from_spec(spec)
spec.loader.exec_module(ui)


def run(executable, root, stop_delay, cancel):
    env = dict(os.environ, FILEHARBOR_REFRESH_METRICS="1")
    app = subprocess.Popen([str(executable.resolve()), "--mft-reader", "ioctl"], env=env)
    window = handle = None
    try:
        handle = ui.checked(ui.open_process(0x410, False, app.pid))
        window = ui.wait(lambda: ui.find_window(app.pid), "FileHarbor window", 15)
        scan, path, status, view = [
            ui.wait(lambda: ui.control(window, identity), f"control {identity}", 10)
            for identity in (102, 104, 106, 105)
        ]
        text = C.create_unicode_buffer(root)
        ui.message(path, 0xC, 0, C.addressof(text))

        def click():
            ui.checked(ui.post(window, 0x111, 102, scan))

        def label(*values):
            ui.wait(lambda: ui.text(scan) in values, "/".join(values), 90)

        def rows():
            count = C.c_size_t()
            ui.checked(ui.send(view, 0x1004, 0, 0, 2, 2000, C.byref(count)))
            return count.value

        click()
        label("Refresh", "Rescan")
        initial_rows = rows()
        assert initial_rows > 0, ui.text(status)
        initial = ui.measure(handle, app.pid)
        start = monotonic()
        click()
        label("Stop")
        stopped_at = None
        if cancel:
            sleep(stop_delay)
            assert ui.text(scan) == "Stop", ui.text(status)
            stopped_at = monotonic()
            click()
        label("Refresh", "Rescan")
        finished = monotonic()
        message = ui.text(status)
        assert ("Stopped" if cancel else " files") in message, message
        if cancel:
            assert rows() == initial_rows, (rows(), initial_rows)
        snapshot = re.search(r"packed (\d+) bytes", message)
        return {
            "initial_peak_bytes": initial["lifetime_peak_working_set"],
            "peak_bytes": ui.measure(handle, app.pid)["lifetime_peak_working_set"],
            "refresh_ms": round((finished - start) * 1000, 1),
            "stop_ms": None if stopped_at is None else round((finished - stopped_at) * 1000, 1),
            "packed_bytes": int(snapshot[1]) if snapshot else None,
        }
    finally:
        if window:
            ui.post(window, 0x10, 0, 0)
        try:
            app.wait(timeout=10)
        except subprocess.TimeoutExpired:
            app.kill()
            app.wait(timeout=5)
            raise
        finally:
            if handle:
                ui.close_handle(handle)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--root", default="C:\\")
    parser.add_argument("--rounds", default=3, type=int)
    parser.add_argument("--stop-delay", default=1.0, type=float)
    args = parser.parse_args()
    if args.rounds < 1 or args.stop_delay < 0:
        parser.error("--rounds must be positive and --stop-delay must be nonnegative")
    builds = [("baseline", args.baseline), ("candidate", args.candidate)]
    samples = []
    for cycle in range(args.rounds):
        order = builds if cycle % 2 == 0 else builds[::-1]
        for cancel in (False, True):
            for name, executable in order:
                result = run(executable, args.root, args.stop_delay, cancel)
                sample = dict(build=name, cancel=cancel, round=cycle + 1, **result)
                samples.append(sample)
                print(json.dumps(sample), flush=True)
    for name, _ in builds:
        for cancel in (False, True):
            group = [s for s in samples if s["build"] == name and s["cancel"] == cancel]
            fields = ("initial_peak_bytes", "peak_bytes", "refresh_ms", "stop_ms", "packed_bytes")
            medians = {}
            for field in fields:
                values = [sample[field] for sample in group if sample[field] is not None]
                medians[field] = statistics.median(values) if values else None
            print(json.dumps(dict(build=name, cancel=cancel, median=medians)), flush=True)


if __name__ == "__main__":
    main()
