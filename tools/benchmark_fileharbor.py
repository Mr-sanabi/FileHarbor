"""Benchmark the three desktop applications with strict MFT IOCTL on C: and D:."""

import argparse
import csv
import ctypes
from datetime import datetime
import json
from pathlib import Path
import os
from statistics import median
import sys
from time import perf_counter_ns, sleep


ROOT = Path(__file__).resolve().parents[1]
RUST_EXE = ROOT / "rust-native/target/release/fileharbor-native-rust.exe"
VERSIONS = ("WebView2 + Python", "Win32 + Python", "Win32 + Rust")
STAGES = ("mft_read", "parse", "tree", "aggregation", "scan_elapsed")
TIMES = ("startup", "mft_read", "parse", "tree", "aggregation", "scan_elapsed",
         "model_ready", "ui_ready", "ui_after_model", "end_to_end")
METRICS = ("files", "folders", "logical_bytes", "allocated_bytes", "errors", "skipped",
           "partial", "allocated_partial")
FIELDS = ("sequence", "drive", "version", "round", "run_type", "status", "error", "scanner", "reader",
          "peak_working_set_bytes", "peak_process_count", "memory_samples", "processes_after_app_exit", *METRICS,
          *(f"{name}_ms" for name in TIMES))
SAMPLE_SECONDS = 0.025


def schedule(drives, rounds):
    for round_index in range(rounds):
        order = drives if round_index % 2 == 0 else drives[::-1]
        for drive in order:
            offset = round_index + ("CD".index(drive[0]))
            for position in range(len(VERSIONS)):
                yield drive, (offset + position) % len(VERSIONS), round_index + 1


def wait_for_result(app, events_path, deadline, row, image_name):
    events = {}
    sampled = {}
    offset = 0
    while True:
        pids = app.pids()
        if pids:
            for pid in pids:
                if not sampled.get(pid):
                    sampled[pid] = image_name(pid)
            row["memory_samples"] += 1
            row["peak_process_count"] = max(row["peak_process_count"], len(pids))
            row["peak_working_set_bytes"] = max(row["peak_working_set_bytes"], app.working_set(pids))
        if events_path.is_file():
            with events_path.open("rb") as stream:
                stream.seek(offset)
                for line in stream:
                    if not line.endswith(b"\n"):
                        break
                    offset += len(line)
                    event = json.loads(line)
                    events.setdefault(event["event"], event)
        if "window_ready" in events and events["window_ready"]["pid"] not in sampled:
            raise ValueError("The GUI process is outside the benchmark job. Use a non-Store Python via --python-exe.")
        code = app.exit_code()
        if code is not None:
            row["processes_after_app_exit"] = len(app.pids())
            if row["version"] == VERSIONS[0] and "ui_ready" in events and "msedgewebview2.exe" not in sampled.values():
                raise ValueError("The WebView2 processes are outside the benchmark job")
            return events, code
        if perf_counter_ns() >= deadline:
            raise TimeoutError(f"Application did not exit; events: {', '.join(events) or 'none'}")
        sleep(SAMPLE_SECONDS)


def read_result(row, events, launch_ns, exit_code):
    if "failed" in events:
        raise ValueError(events["failed"]["error"])
    if exit_code != 0:
        raise ValueError(f"Application exited with code {exit_code}; see process.log")
    window, start, model, ui = [events.get(name) for name in ("window_ready", "scan_started", "model_ready", "ui_ready")]
    if not all((window, start, model, ui)):
        raise ValueError(f"Missing readiness events; received {', '.join(events) or 'none'}")
    row.update(scanner=model["scanner"], reader=model["reader"])
    row.update({name: model[name] for name in METRICS})
    if (model["scanner"], model["reader"], model["fallback"]) != ("MFT", "ioctl", None):
        raise ValueError("Strict MFT IOCTL could not be verified")
    window_ns, start_ns, model_ns, ui_ns = (event["ns"] for event in (window, start, model, ui))
    if not launch_ns <= window_ns <= start_ns <= model_ns <= ui_ns:
        raise ValueError("Out-of-order monotonic event timestamps")
    if not row["memory_samples"] or not row["peak_working_set_bytes"]:
        raise ValueError("No process working set samples")
    elapsed = dict(startup=window_ns - launch_ns, model_ready=model_ns - start_ns,
                   ui_ready=ui_ns - start_ns, ui_after_model=ui_ns - model_ns, end_to_end=ui_ns - launch_ns)
    elapsed.update({stage: model[f"{stage}_ns"] for stage in STAGES})
    row.update({f"{name}_ms": value / 1_000_000 for name, value in elapsed.items()})


def measure(application_process, command, folder, row, timeout, image_name):
    events = folder / "events.jsonl"
    env = dict(os.environ, FILEHARBOR_BENCHMARK_EVENTS=str(events), PYTHONDONTWRITEBYTECODE="1")
    row.update(memory_samples=0, peak_working_set_bytes=0, peak_process_count=0)
    launch_ns = perf_counter_ns()
    app = application_process(command, ROOT, env, folder / "process.log")
    try:
        signals, exit_code = wait_for_result(app, events, launch_ns + int(timeout * 1_000_000_000), row, image_name)
        read_result(row, signals, launch_ns, exit_code)
    finally:
        app.close()


def range_text(values, decimals):
    return " / ".join(f"{value:,.{decimals}f}" for value in (min(values), median(values), max(values)))


def report(path, rows, expected):
    valid = [row for row in rows if row["status"] == "ok"]
    lines = [
        "# FileHarbor desktop MFT benchmark", "",
        f"Successful strict MFT IOCTL runs: **{len(valid)}/{expected}**.",
        "Each metric shows minimum / median / maximum. First runs are the first observation per version and drive in this series. Windows caches were left intact.",
        "Peak RAM is the sampled maximum of summed working sets for all processes in the application job, including WebView2 children. Shared pages may contribute to several working sets.",
        "Once the application closes, any remaining processes in its job are terminated before the next run.",
        "Parsing includes indexing. Tree construction covers building nodes and collecting metadata. Aggregation includes hard-link accounting and directory totals.",
        "Startup begins immediately before creating the application process. Model and UI times run from scan initiation. The UI signal requires populated tree rows.",
        "The scans read live volumes. Root totals and any differences are listed below.",
    ]
    output_drive = path.drive.upper() + "\\"
    if any(row["drive"] == output_drive for row in rows):
        lines.append(f"Benchmark logs and temporary WebView2 profiles were on `{output_drive}` and could be counted in that volume's totals.")
    lines.extend(["",
        "## Timings and peak RAM", "",
        "| Drive | Version | Runs | n | Metric | Min / median / max |",
        "|---|---|---|---:|---|---:|",
    ])
    for drive in sorted({row["drive"] for row in rows}):
        for version in VERSIONS:
            matched = [row for row in valid if (row["drive"], row["version"]) == (drive, version)]
            for group in ("all", "first", "repeat"):
                samples = [row for row in matched if group in ("all", row["run_type"])]
                if samples:
                    for name in TIMES:
                        numbers = range_text([row[f"{name}_ms"] for row in samples], 2)
                        lines.append(f"| {drive} | {version} | {group} | {len(samples)} | {name} (ms) | {numbers} |")
                    numbers = range_text([row["peak_working_set_bytes"] / 2**20 for row in samples], 2)
                    lines.append(f"| {drive} | {version} | {group} | {len(samples)} | Peak RAM (MiB) | {numbers} |")
    lines.extend(["", "## Volume totals across successful runs", "",
                  "| Drive | Version | Metric | Min / median / max |", "|---|---|---|---:|"])
    for drive in sorted({row["drive"] for row in valid}):
        for version in VERSIONS:
            matched = [row for row in valid if (row["drive"], row["version"]) == (drive, version)]
            for field in METRICS:
                values = [row[field] for row in matched]
                if values:
                    known = [value for value in values if value is not None]
                    display = range_text(known, 1 if known and median(known) % 1 else 0) if known else "Unknown"
                    if len(known) < len(values):
                        display += f" ({len(values) - len(known)} unknown)"
                    lines.append(f"| {drive} | {version} | {field} | {display} |")
    lines.extend(["", "## Differences within the same drive and round", ""])
    differences = []
    for drive, round_number in sorted({(row["drive"], row["round"]) for row in valid}):
        peers = [row for row in valid if (row["drive"], row["round"]) == (drive, round_number)]
        for field in METRICS:
            if len({row[field] for row in peers}) > 1:
                details = ", ".join(f'{row["version"]} = {row[field]}' for row in peers)
                differences.append(f"- {drive}, round {round_number}, {field} — {details}")
    lines.extend(differences or ["No differences between available peers."])
    failures = [row for row in rows if row["status"] != "ok"]
    if failures:
        lines.extend(["", "## Failed runs", ""])
        lines.extend(f'- Run {row["sequence"]}, {row["version"]}, {row["drive"]} — {row["error"]}' for row in failures)
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--drives", choices=("C", "D"), nargs="+", default=("C", "D"))
    parser.add_argument("--rounds", type=int, default=5)
    parser.add_argument("--timeout", type=float, default=300, help="Seconds allowed per application tree")
    parser.add_argument("--output", type=Path, help="New directory for CSV, report and run logs")
    parser.add_argument("--python-exe", type=Path, default=Path(sys.executable))
    parser.add_argument("--rust-exe", type=Path, default=RUST_EXE)
    args = parser.parse_args(argv)
    if args.rounds < 1 or args.timeout <= 0 or len(set(args.drives)) != len(args.drives):
        parser.error("Use positive rounds and timeout and list each drive at most once")
    if sys.platform != "win32" or not ctypes.windll.shell32.IsUserAnAdmin():
        parser.error("Run the benchmark from an elevated Windows PowerShell to read MFT")
    for target in (args.python_exe, args.rust_exe, ROOT / "frontend/dist/index.html"):
        if not target.is_file():
            parser.error(f"Required benchmark input is missing: {target}")
    from benchmark_process import ApplicationProcess, image_name

    drives = [f"{letter}:\\" for letter in args.drives]
    output = args.output or ROOT / ".cache" / "benchmarks" / datetime.now().strftime("%Y%m%d-%H%M%S-%f")
    output = output.resolve()
    output.mkdir(parents=True)
    commands = [
        [str(args.python_exe.resolve()), "-B", "-m", "fileharbor.main"],
        [str(args.python_exe.resolve()), "-B", "-m", "fileharbor.native"],
        [str(args.rust_exe.resolve())],
    ]
    runs = list(schedule(drives, args.rounds))
    rows = []
    print(f"Output: {output}", flush=True)
    with (output / "runs.csv").open("w", newline="", encoding="utf-8") as file:
        writer = csv.DictWriter(file, FIELDS)
        writer.writeheader()
        for index, (drive, version, round_number) in enumerate(runs, 1):
            folder = output / f"run-{index:02}"
            folder.mkdir()
            row = dict(sequence=index, drive=drive, version=VERSIONS[version], round=round_number,
                       run_type="first" if round_number == 1 else "repeat", status="ok", error="")
            print(f"[{index}/{len(runs)}] {row['version']} {drive} ({row['run_type']})", flush=True)
            command = [*commands[version], "--mft-reader", "ioctl", "--scan-root", drive]
            try:
                measure(ApplicationProcess, command, folder, row, args.timeout, image_name)
            except (OSError, ValueError, KeyError) as error:
                row.update(status="failed", error=str(error))
                print(f"  {error}", flush=True)
            rows.append(row)
            writer.writerow(row)
            file.flush()
            report(output / "report.md", rows, len(runs))
    return int(any(row["status"] != "ok" for row in rows))


if __name__ == "__main__":
    raise SystemExit(main())
