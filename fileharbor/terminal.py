"""Run the FileHarbor workspace in the current Windows terminal."""

import argparse
from contextlib import contextmanager
import os
from pathlib import Path
import sys
import time
import unicodedata

from .application import Application
from .folder_groups import user_collection_roots
from .scanner import default_exclusions, local_roots


ROOT = Path(__file__).resolve().parents[1]
BASE = "\x1b[38;2;216;224;229;48;2;17;19;21m"
ACCENT = "\x1b[38;2;145;200;189m"
MUTED = "\x1b[38;2;151;164;174m"


@contextmanager
def terminal_screen():
    """Enable VT output and use the alternate screen until control returns to the shell."""
    import ctypes
    from ctypes import wintypes
    import msvcrt

    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.GetConsoleMode.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD)]
    kernel.SetConsoleMode.argtypes = [wintypes.HANDLE, wintypes.DWORD]
    output = msvcrt.get_osfhandle(sys.stdout.fileno())
    mode = wintypes.DWORD()
    if not kernel.GetConsoleMode(output, ctypes.byref(mode)):
        raise ctypes.WinError(ctypes.get_last_error())
    # ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING
    if not kernel.SetConsoleMode(output, mode.value | 0x0005):
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        write_screen("\x1b[?1049h\x1b[?25l" + BASE + "\x1b[2J")
        yield
    finally:
        try:
            write_screen("\x1b[0m\x1b[?1049l\x1b[?25h")
        finally:
            kernel.SetConsoleMode(output, mode.value)


def write_screen(text):
    sys.stdout.write(text)
    sys.stdout.flush()


def read_key(console):
    if console.kbhit():
        key = console.getwch()
        if key in ("\x00", "\xe0"):
            return {"H": "up", "P": "down"}.get(console.getwch())
        return {"\r": "enter", "\x03": "exit"}.get(key)
    return None


def cell(text, width, *, align_right=False):
    """Clip to terminal columns and keep on-disk names out of the VT command stream."""
    characters = []
    columns = 0
    for character in text:
        if unicodedata.category(character).startswith("C"):
            character = "?"
        size = 0 if unicodedata.combining(character) else (
            2 if unicodedata.east_asian_width(character) in ("W", "F") else 1
        )
        if columns + size > width:
            break
        characters.append(character)
        columns += size
    visible = "".join(characters)
    padding = " " * (width - columns)
    return padding + visible if align_right else visible + padding


def format_size(size):
    for unit in ("B", "KiB", "MiB", "GiB", "TiB", "PiB"):
        if size < 1024 or unit == "PiB":
            return f"{size:,.0f} B" if unit == "B" else f"{size:,.1f} {unit}"
        size /= 1024


def draw_workspace(columns, rows, focused, scan, snapshot, message):
    width = columns - 1  # Avoid the terminal's automatic wrap at the right edge.
    if width < 57 or rows < 14:
        lines = [cell("Enlarge the terminal to view FileHarbor.", width)]
    else:
        menu_width = 17
        content_width = width - menu_width - 3
        active = scan["phase"] == "scanning"
        options = ["Stop scan" if active else "Scan computer", "Exit"]
        labels = {"idle": "Ready", "scanning": "Scanning", "stopped": "Stopped",
                  "completed": "Complete", "failed": "Failed"}
        summary = snapshot["overall"] if snapshot else {"file_count": 0, "total_bytes": 0}
        status = (f"{labels[scan['phase']]}  |  {summary['file_count']:,} items  |  "
                  f"{format_size(summary['total_bytes'])}")
        detail = message or scan.get("error") or scan.get("current_item")
        if not detail and scan["skipped"]:
            detail = f"{scan['skipped']:,} inaccessible or skipped"
        lines = [ACCENT + " FileHarbor" + BASE,
                 MUTED + "-" * menu_width + "+" + "-" * (width - menu_width - 1) + BASE]
        content = [status, detail or "", "Size by category"]
        categories = snapshot["categories"][:3] if snapshot else []
        total_size = summary["total_bytes"]
        bar_width = min(24, content_width - 23)
        for category in categories:
            category_size = category["total_bytes"]
            length = min(bar_width, round(bar_width * category_size / total_size)) if total_size else 0
            if category_size:
                length = max(length, 1)
            content.append(f"{cell(category['category'].title(), 11)} [{'#' * length:<{bar_width}}] "
                           f"{format_size(category_size)}")
        if not categories:
            content.append(f"{cell('No data yet', 11)} [{' ' * bar_width}]")
        content.extend(["", "Catalog"])
        name_width = content_width - 24
        content.append(cell("Name", name_width) + " " + cell("Category", 11) + " " +
                       cell("Size", 11, align_right=True))
        files = snapshot["files"] if snapshot else []
        visible_rows = rows - len(content) - 3
        for entry in files[:visible_rows]:
            name = entry["display_name"] or Path(entry["path"]).name or entry["path"]
            content.append(cell(name, name_width) + " " + cell(entry["category"].title(), 11) + " " +
                           cell(format_size(entry["size_bytes"]), 11, align_right=True))
        if not files:
            content.append("Waiting for results..." if active else "No catalog results.")
        for index, line in enumerate(content):
            menu = ""
            if index < len(options):
                selected = index == focused
                menu = (ACCENT if selected else BASE) + cell((" > " if selected else "   ") +
                                                             options[index], menu_width)
            else:
                menu = " " * menu_width
            lines.append(menu + MUTED + "|" + BASE + " " + cell(line, content_width))
        footer = " Up/Down Move  Enter Run  Ctrl+C Exit"
        if summary["file_count"] > len(files[:visible_rows]):
            footer += f"  |  First {len(files[:visible_rows]):,} of {summary['file_count']:,} items"
        lines.append(MUTED + cell(footer, width) + BASE)
    return BASE + "\x1b[H" + "\x1b[K\r\n".join(lines) + "\x1b[K\x1b[J"


def run_workspace(application):
    import msvcrt

    focused = 0
    scan_requested = False
    snapshot = None
    revision = None
    message = ""
    last_frame = None
    while True:
        try:
            status = application.get_status()
            scan = status["scan"]
            if scan_requested and status["revision"] != revision:
                snapshot = application.get_snapshot()
                revision = snapshot["revision"]
                scan = snapshot["scan"]
            columns, rows = os.get_terminal_size(sys.stdout.fileno())
            frame = draw_workspace(columns, rows, focused, scan, snapshot, message)
            if frame != last_frame:
                write_screen(frame)
                last_frame = frame
            key = read_key(msvcrt)
            if key is None:
                time.sleep(0.08)
        except KeyboardInterrupt:
            key = "exit"

        if key == "exit" or (key == "enter" and focused == 1):
            if application.close():
                return
            message = "Waiting for the scanner to stop. Choose Exit to retry."
        elif key in ("up", "down"):
            focused = 1 - focused
        elif key == "enter":
            message = ""
            if scan["phase"] == "scanning":
                application.stop_scan()
            elif application.start_scan()["started"]:
                scan_requested = True
                snapshot = None
                revision = None


def main():
    parser = argparse.ArgumentParser(description="FileHarbor terminal workspace")
    parser.add_argument("--scan-root", action="append", type=Path,
                        help="Override scan roots for local development/testing; repeat for multiple roots.")
    parser.add_argument("--database", type=Path, default=ROOT / "data" / "catalog.sqlite3")
    args = parser.parse_args()
    if os.name != "nt" or not sys.stdin.isatty() or not sys.stdout.isatty():
        parser.error("Open the workspace in an interactive Windows terminal.")

    roots = args.scan_root or local_roots()
    with terminal_screen():
        application = Application(args.database, roots, default_exclusions(roots, ROOT),
                                  folder_roots=[*roots, *user_collection_roots()])
        try:
            run_workspace(application)
        except BaseException:
            application.abort()
            raise


if __name__ == "__main__":
    main()
