"""Verify the M2 application on real fixture directories in Windows WebView2."""

import base64
import ctypes
from ctypes import wintypes
import faulthandler
from functools import wraps
import json
from pathlib import Path
import sys
import tempfile
import threading
import time
import traceback
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

import webview

from fileharbor import main as launcher
from fileharbor import shell_menu
from fileharbor.tree_scan import StandardScanner
from fileharbor.tree_web_api import TreeWebApi


def observe_native_menu(owner):
    class ThreadInfo(ctypes.Structure):
        _fields_ = [("size", wintypes.DWORD), ("flags", wintypes.DWORD)] + [
            (name, wintypes.HWND) for name in ("active", "focus", "capture", "menu_owner", "move_size", "caret")
        ] + [("caret_bounds", wintypes.RECT)]

    user = ctypes.WinDLL("user32", use_last_error=True)
    user.GetWindowThreadProcessId.argtypes = (wintypes.HWND, ctypes.c_void_p)
    user.GetWindowThreadProcessId.restype = wintypes.DWORD
    user.GetGUIThreadInfo.argtypes = (wintypes.DWORD, ctypes.POINTER(ThreadInfo))
    user.PostMessageW.argtypes = (wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM)
    thread_id = user.GetWindowThreadProcessId(owner, None)
    opened = []
    started = time.perf_counter()

    def dismiss():
        while time.perf_counter() - started < 2:
            info = ThreadInfo(size=ctypes.sizeof(ThreadInfo))
            if user.GetGUIThreadInfo(thread_id, ctypes.byref(info)) and info.flags & 4 and info.menu_owner == owner:
                opened.append((time.perf_counter() - started) * 1000)
                break
            time.sleep(0.01)
        user.PostMessageW(owner, 0x001F, 0, 0)  # WM_CANCELMODE

    worker = threading.Thread(target=dismiss, daemon=True)
    worker.start()
    return worker, opened


def observe_properties(fixture_stem, dialogs):
    user = ctypes.WinDLL("user32", use_last_error=True)
    callback_type = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    user.EnumWindows.argtypes = (callback_type, wintypes.LPARAM)
    user.IsWindowVisible.argtypes = (wintypes.HWND,)
    user.GetWindowTextW.argtypes = (wintypes.HWND, wintypes.LPWSTR, ctypes.c_int)
    user.PostMessageW.argtypes = (wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM)

    @callback_type
    def close_owned_dialog(hwnd, unused):
        if user.IsWindowVisible(hwnd):
            title = ctypes.create_unicode_buffer(512)
            user.GetWindowTextW(hwnd, title, len(title))
            # Shell properties may be hosted outside FileHarbor. The random
            # fixture stem identifies the one dialog this test may close.
            if fixture_stem in title.value.casefold():
                dialogs.append(title.value)
                user.PostMessageW(hwnd, 0x0010, 0, 0)  # WM_CLOSE
                return False
        return True

    deadline = time.perf_counter() + 6
    while not dialogs and time.perf_counter() < deadline:
        user.EnumWindows(close_owned_dialog, 0)
        time.sleep(0.02)


def fixture(base):
    small = base / "Small"
    nested = small / "a-directory" / "深层"
    nested.mkdir(parents=True)
    (small / "z-empty").mkdir()
    long_name = "длинное-имя-" + ("segment-" * 12) + ".txt"
    (nested / long_name).write_bytes(b"x" * 17)
    (small / "wide.bin").write_bytes(b"x" * 8_201)
    large = base / "Large"
    large.mkdir()
    for index in range(2_400):
        (large / f"entry-{index:04}.txt").write_bytes(b"fixture")
    (large / "z-empty").mkdir()
    return small, large, long_name


def run():
    cache = ROOT / ".cache"
    cache.mkdir(exist_ok=True)
    failures, checks, measurements = [], [], {}
    pages = []
    latest_status = {}
    explorer_targets = []
    filter_calls = []
    finish_filter = threading.Event()
    resume_refresh = threading.Event()
    pace = threading.Event()
    pace.set()

    with (
        tempfile.TemporaryDirectory(prefix="fileharbor-tree-smoke-", dir=cache) as directory,
        tempfile.TemporaryDirectory(prefix=".demo-test-m4-context-", dir=ROOT) as classification_directory,
    ):
        base = Path(directory)
        small, large, long_name = fixture(base)
        context = Path(classification_directory) / "Context"
        app = context / "Viewer"
        manual = app / f"manual-{Path(classification_directory).name.rsplit('-', 1)[-1]}.pdf"
        (app / "resources").mkdir(parents=True)
        (context / "Archive").mkdir()
        for path in (app / "Viewer.exe", app / "engine.dll", manual,
                     app / "resources" / "nested.pdf", context / "report.pdf", context / "Archive" / "report.pdf"):
            path.write_bytes(path.name.encode())
        for path in (manual, app / "resources" / "nested.pdf", context / "report.pdf"):
            path.write_bytes(b"duplicate fixture")
        choices = iter((small, large, context, base / "Missing"))
        original_entries = StandardScanner.entries
        original_children = TreeWebApi.tree_children
        original_status = TreeWebApi.tree_status
        original_filter_read = TreeWebApi.tree_filter_read
        original_start_scan = TreeWebApi.tree_start
        original_track_menu = shell_menu._track_menu
        native_menus = []
        native_targets = []
        property_dialogs = []
        original_show_on_sta = shell_menu._show_on_sta
        small_scans = 0

        @wraps(original_show_on_sta)
        def capture_target(window, item, path, directory, *arguments):
            native_targets.append((path, directory))
            return original_show_on_sta(window, item, path, directory, *arguments)

        def track_observed(menu, context, owner, point):
            user = ctypes.WinDLL("user32", use_last_error=True)
            user.GetMenuItemCount.argtypes = (wintypes.HMENU,)
            user.GetMenuItemID.argtypes = (wintypes.HMENU, ctypes.c_int)
            user.GetMenuItemID.restype = wintypes.UINT
            assert user.GetMenuItemID(menu, 0) == shell_menu.EXPLORER_COMMAND
            commands = {
                shell_menu._verb_name(context, command - shell_menu.FIRST_COMMAND): command
                for position in range(user.GetMenuItemCount(menu))
                if shell_menu.FIRST_COMMAND <= (command := user.GetMenuItemID(menu, position)) <= shell_menu.LAST_COMMAND
            }
            worker, opened = observe_native_menu(owner)
            assert original_track_menu(menu, context, owner, point) == 0
            worker.join(timeout=3)
            assert opened, "The Windows Shell popup never entered native menu mode"
            native_menus.append(commands)
            measurements.setdefault("native_context_menu_ms", []).append(opened[0])
            if len(native_menus) < 3:
                return shell_menu.EXPLORER_COMMAND
            if len(native_menus) == 3:
                return commands["rename"]
            threading.Thread(target=observe_properties, args=(manual.stem.casefold(), property_dialogs), daemon=True).start()
            return commands["properties"]

        def pick(_window, dialog_type, **_kwargs):
            assert dialog_type == webview.FileDialog.FOLDER
            return (str(next(choices)),)

        def paced_entries(self, path, cancelled):
            for entry in original_entries(self, path, cancelled):
                if Path(path) == large and pace.is_set():
                    if cancelled.wait(0.002):
                        break
                yield entry

        @wraps(original_children)
        def measured_children(self, generation, parent_id, offset, limit, sort, descending):
            started = time.perf_counter()
            page = original_children(self, generation, parent_id, offset, limit, sort, descending)
            pages.append({
                "generation": generation,
                "offset": offset,
                "returned": len(page["items"]),
                "response_json_bytes": len(json.dumps(page).encode()),
                "backend_ms": (time.perf_counter() - started) * 1_000,
            })
            return page

        @wraps(original_status)
        def observed_status(self):
            status = original_status(self)
            latest_status.update(status)
            return status

        @wraps(original_start_scan)
        def delayed_refresh(self, path):
            nonlocal small_scans
            if Path(path) == small:
                small_scans += 1
                if small_scans == 2 and not resume_refresh.wait(10):
                    raise TimeoutError("The scan timer test did not release its refresh")
            return original_start_scan(self, path)

        @wraps(original_filter_read)
        def paced_filter_read(self, generation, filter_id, limit):
            filter_calls.append(filter_id)
            if len(filter_calls) == 2 and not finish_filter.wait(10):
                raise TimeoutError("The filter interaction did not release its next batch")
            return original_filter_read(self, generation, filter_id, limit)

        def exercise():
            window = webview.windows[-1]
            row = "tbody tr[aria-rowindex]"
            toolbar = ".toolbar button"
            elapsed = "document.querySelector('.scan-elapsed')?.textContent.trim()"
            choose = f"document.querySelector('{toolbar}').click()"
            refresh = f"document.querySelectorAll('{toolbar}')[1].click()"

            def evaluate(expression):
                return window.evaluate_js(expression)

            def wait(expression, label, timeout=12):
                print(f"Checking: {label}", flush=True)
                started = time.perf_counter()
                while time.perf_counter() - started < timeout:
                    if evaluate(expression):
                        checks.append(label)
                        return time.perf_counter() - started
                    time.sleep(0.05)
                raise AssertionError(f"{label}. Last state: {evaluate('document.body.innerText')}")

            def expand(name):
                selector = json.dumps(f'[aria-label="Expand {name}"]')
                evaluate(f"document.querySelector({selector}).click()")

            def press(selector, key):
                evaluate(
                    f"document.querySelector({json.dumps(selector)}).dispatchEvent("
                    f"new KeyboardEvent('keydown', {{key: {json.dumps(key)}, bubbles: true}}))"
                )

            def cdp(method, parameters):
                from System import Action
                tasks = []
                window.native.Invoke(Action(lambda: tasks.append(
                    window.native.webview.CoreWebView2.CallDevToolsProtocolMethodAsync(
                        method, json.dumps(parameters)
                    )
                )))
                if not tasks[0].Wait(7000):
                    raise TimeoutError(f"WebView2 DevTools operation timed out: {method}")
                return json.loads(tasks[0].Result)

            def footer_has(text):
                return f"document.querySelector('footer').innerText.includes({json.dumps(text)})"

            try:
                window.events.loaded.wait(15)
                wait(
                    f"document.querySelectorAll('{toolbar}').length === 4 && "
                    f"!document.querySelector('{toolbar}').disabled && "
                    "Array.from(document.querySelectorAll('th .sort-button'), b => "
                    "b.firstChild.textContent.trim()).join('|') === "
                    "'Name|Size|Allocated|Files|Folders|% of Parent|Modified'",
                    "Native startup shows scan and search controls and seven columns",
                )
                wait(f"!document.querySelector('{row}')", "Startup has no sample or stale scan")
                assert evaluate(elapsed) is None
                started = time.perf_counter()
                evaluate(choose)
                wait("document.querySelector('tbody').innerText.includes('wide.bin')", "First real small-fixture entries")
                measurements["small_first_row_ms"] = (time.perf_counter() - started) * 1_000
                wait(
                    f"{footer_has('Scan complete')} && {footer_has('2 files')} && {footer_has('3 folders')}",
                    "Small scan completes with exact subtree counts",
                )
                wait(footer_has("Scanner: Standard"), "The status bar identifies the effective Standard scanner")
                completed_time = evaluate(elapsed)
                time.sleep(0.25)
                assert completed_time and evaluate(elapsed) == completed_time
                checks.append("A completed scan leaves its elapsed time visible and frozen")
                assert latest_status["scanner"] == "Standard"
                wait(
                    """Array.from(document.querySelectorAll('tbody tr')).some(tr => {
                      const cells = Array.from(tr.cells, td => td.textContent.trim());
                      return cells[0] === 'wide.bin' && cells[1].includes('KiB') &&
                        cells[2] !== '—' && cells[3] === '1' && cells[4] === '0' &&
                        cells[5].includes('%') && cells[6] !== '—';
                    })""",
                    "Real logical and allocated sizes, counts, parent percentage and date render",
                )
                assert latest_status["root"]["size"] == 8_218
                assert latest_status["root"]["allocated"] is not None
                expand("a-directory")
                wait("document.querySelector('tbody').innerText.includes('深层')", "Opening branch reads real Unicode entry")
                expand("深层")
                wait(f"document.querySelector('tbody').innerText.includes({json.dumps(long_name)})", "Lazy nested directory displays long name")
                evaluate(f"""Array.from(document.querySelectorAll('{row}')).find(
                  tr => tr.innerText.includes({json.dumps(long_name)})).click()""")
                press("tbody tr[aria-selected=true]", "ArrowLeft")
                wait("document.querySelector('tbody tr[aria-selected=true]').innerText.includes('深层')", "Keyboard navigates to the logical parent")
                press("tbody tr[aria-selected=true]", "ArrowLeft")
                wait(f"!document.querySelector('tbody').innerText.includes({json.dumps(long_name)})", "Keyboard collapse removes the subtree")
                evaluate("document.querySelector('th .sort-button').click()")
                wait("document.querySelector('th[aria-sort=ascending]').cellIndex === 0 && "
                     """document.querySelector('tr[aria-rowindex="3"]')?.innerText.includes('a-directory')""",
                     "Sorting respects hierarchy and changes sibling order")

                selected_folder = f"Array.from(document.querySelectorAll('{row}')).find(tr => tr.innerText.includes('a-directory'))"
                deep_folder = f"Array.from(document.querySelectorAll('{row}')).find(tr => tr.innerText.includes('深层'))"
                wait(f"!!({deep_folder})", "The nested folder can be selected as its own search scope")
                evaluate(f"{deep_folder}.click()")
                evaluate(f"document.querySelectorAll('{toolbar}')[2].click()")
                evaluate("""(() => {
                  const input = document.querySelector('[aria-label="File extension"]');
                  input.value = '.TXT';
                  input.dispatchEvent(new Event('input', { bubbles: true }));
                  input.form.requestSubmit();
                })()""")
                expected_file = small / "a-directory" / "深层" / long_name
                wait(f"""Array.from(document.querySelectorAll('.filter-result')).some(tr =>
                    tr.cells[0].textContent.trim() === {json.dumps(long_name)} &&
                    tr.cells[1].textContent.trim() === {json.dumps(str(expected_file))})""",
                     "A case-insensitive query returns the file directly inside the selected folder")
                wait("document.querySelector('.filter-fields button[type=submit]').disabled",
                     "The first match is usable before the next filter batch completes")
                evaluate("""(() => {
                    const actual = window.pywebview.api.tree_context_menu;
                    window.menuFinished = 0;
                    window.pywebview.api.tree_context_menu = (...args) =>
                        actual(...args).finally(() => window.menuFinished++);
                })()""")
                evaluate("""document.querySelector('.filter-file').dispatchEvent(
                  new MouseEvent('contextmenu', {bubbles: true, clientX: 100, clientY: 100}))""")
                wait("window.menuFinished === 1", "Right-click on a format match opens and closes a native popup")
                evaluate(f"{selected_folder}.dispatchEvent(new MouseEvent('contextmenu', {{bubbles: true}}))")
                wait("window.menuFinished === 2", "Right-click on a directory opens and closes a native popup")
                assert (str(expected_file), False) in explorer_targets, explorer_targets
                assert (str(small / "a-directory"), True) in explorer_targets, explorer_targets
                assert len(native_menus) == 2 and all("properties" in commands for commands in native_menus), native_menus
                checks.append("Both popups place the Explorer action first, contain Shell properties, and route the scanned node")
                finish_filter.set()
                wait("!document.querySelector('.filter-fields button[type=submit]').disabled",
                     "The waiting filter batch finishes after Explorer interaction")
                evaluate(f"document.querySelectorAll('{toolbar}')[2].click()")

                (small / "updated.txt").write_bytes(b"new")
                generation = latest_status["generation"]
                evaluate(refresh)
                wait(f"{footer_has('Starting scan')} && {elapsed} === '00:00.0'",
                     "Refresh starts a fresh clock before Python accepts the scan")
                wait(f"{elapsed} !== '00:00.0'", "The clock advances during the bridge wait")
                resume_refresh.set()
                wait(f"document.querySelector('tbody').innerText.includes('updated.txt') && {footer_has('Scan complete')}", "Refresh observes a real filesystem mutation")
                assert latest_status["generation"] > generation
                assert latest_status["root"]["size"] == 8_221

                started = time.perf_counter()
                evaluate(choose)
                wait(f"{footer_has('Scanning')} && document.querySelectorAll('{toolbar}')[1].innerText.trim() === 'Stop'", "Large scan exposes live progress and Stop")
                wait("document.querySelector('tbody').innerText.includes('entry-')", "Paged real entries become visible before completion")
                wait(f"!!({elapsed}) && {elapsed} !== '00:00.0'", "Elapsed time advances during a live scan")
                measurements["paced_large_first_row_ms"] = (time.perf_counter() - started) * 1_000
                evaluate(refresh)
                wait(footer_has("Scan stopped"), "Stop ends the active generation with partial result")
                stopped_time = evaluate(elapsed)
                time.sleep(0.25)
                assert stopped_time and evaluate(elapsed) == stopped_time
                checks.append("A stopped scan freezes the elapsed time next to its partial result")
                assert latest_status["phase"] == "cancelled"
                assert latest_status["files"] < 2_400

                pace.clear()
                before = len(pages)
                started = time.perf_counter()
                evaluate(refresh)
                wait(f"document.querySelector('tbody').innerText.includes('entry-') && {footer_has('Scan complete')}", "Large generation restarts and completes")
                measurements["large_to_rendered_completion_ms"] = (time.perf_counter() - started) * 1_000
                assert latest_status["files"] == 2_400 and latest_status["folders"] == 1
                assert latest_status["root"]["size"] == 16_800
                wait(
                    f"""document.querySelector('table').getAttribute('aria-rowcount') === '2403' &&
                       document.querySelectorAll('{row}').length < 100""",
                    "A 2,401-entry branch uses a bounded rendered viewport",
                )
                assert pages[before:]
                assert max(page["returned"] for page in pages[before:]) <= 128
                press('tbody tr[tabindex="0"]', "End")
                wait(
                    "document.querySelector('tr[aria-selected=true]')?.getAttribute('aria-rowindex') === '2403'",
                    "End can navigate to and load the final logical row",
                )
                assert any(page["offset"] >= 2_000 for page in pages[before:])
                measurements["large_rendered_data_rows"] = evaluate(f"document.querySelectorAll('{row}').length")

                width = evaluate("document.querySelector('th').getBoundingClientRect().width")
                press(".column-resizer", "ArrowRight")
                wait(
                    f"Math.abs(document.querySelector('th').getBoundingClientRect().width - {width + 12}) < 1",
                    "Keyboard column resize moves shared header and cells",
                )
                x, y = evaluate("""(() => {
                    const r = document.querySelector('.column-resizer').getBoundingClientRect();
                    return [r.x + r.width / 2, r.y + r.height / 2]; })()""")
                cdp("Input.dispatchMouseEvent", {"type": "mouseMoved", "x": x, "y": y})
                cdp("Input.dispatchMouseEvent", {
                    "type": "mousePressed", "x": x, "y": y, "button": "left", "buttons": 1, "clickCount": 1,
                })
                cdp("Input.dispatchMouseEvent", {
                    "type": "mouseMoved", "x": x + 120, "y": y, "button": "left", "buttons": 1,
                })
                cdp("Input.dispatchMouseEvent", {
                    "type": "mouseReleased", "x": x + 120, "y": y, "button": "left", "buttons": 0, "clickCount": 1,
                })
                wait(
                    f"Math.abs(document.querySelector('th').getBoundingClientRect().width - {width + 132}) < 2",
                    "Pointer resize moves the shared column boundary",
                )
                window.resize(960, 640)
                evaluate("document.querySelector('.tree-scroll').scrollLeft = 60")
                wait(
                    """(() => {const pane = document.querySelector('.tree-scroll');
                      return pane.scrollLeft > 0 && pane.scrollTop > 0 && Math.abs(
                        document.querySelector('th').getBoundingClientRect().top -
                        pane.getBoundingClientRect().top) < 1;})()""",
                    "Both scrolling axes and sticky header survive native resize",
                )
                window.resize(1320, 860)
                evaluate("document.querySelector('.tree-scroll').scrollTo(0, 0)")
                wait("document.querySelector('tbody').innerText.includes('entry-')", "Returning to the first viewport leaves the real branch usable")
                try:
                    output = cdp("Page.captureScreenshot", {"format": "png"})
                    (cache / "fileharbor-m2.png").write_bytes(base64.b64decode(output["data"]))
                    checks.append("Captured running WebView2 with real scan rows")
                except Exception as error:
                    measurements["capture_error"] = str(error)

                evaluate(choose)
                wait(f"{footer_has('Context')} && {footer_has('Scan complete')}", "Application fixture scan is ready")
                evaluate(f"document.querySelectorAll('{toolbar}')[2].click()")
                evaluate("""(() => {
                    const input = document.querySelector('[aria-label="File extension"]');
                    input.value = 'pdf';
                    input.dispatchEvent(new Event('input', { bubbles: true }));
                    input.form.requestSubmit();
                })()""")
                wait(f"""document.querySelectorAll('.filter-result').length === 1 &&
                    document.querySelector('.filter-result td:last-child')?.textContent.trim() ===
                        {json.dumps(str(context / "report.pdf"))} &&
                    !document.querySelector('.filter-fields button[type=submit]').disabled""",
                     "A search from the scan root shows only its direct PDF")
                evaluate(f"""Array.from(document.querySelectorAll('{row}')).find(
                    tr => tr.innerText.includes('Viewer')).click()""")
                evaluate("""(() => {
                    const input = document.querySelector('[aria-label="File extension"]');
                    input.value = 'pdf';
                    input.dispatchEvent(new Event('input', { bubbles: true }));
                    input.form.requestSubmit();
                })()""")
                wait(f"""document.querySelectorAll('.filter-result').length === 1 &&
                    document.querySelector('.filter-result button')?.textContent.trim() === {json.dumps(manual.name)} &&
                    !document.querySelector('.filter-fields button[type=submit]').disabled""",
                     "Direct files in a potential application folder remain visible")

                duplicates_button = f"""Array.from(document.querySelectorAll('{toolbar}')).find(
                    button => button.textContent.trim() === 'Find duplicates').click()"""
                evaluate(duplicates_button)
                evaluate("document.querySelector('.duplicate-panel form').requestSubmit()")
                wait("""document.querySelectorAll('.duplicate-group').length === 1 &&
                    document.querySelector('.duplicate-group').textContent.includes('3 copies')""",
                     "Duplicate search groups identical content across the completed scan")
                evaluate("""(() => {
                    const scope = document.querySelector('[aria-label="Duplicate search scope"]');
                    scope.value = 'folder';
                    scope.dispatchEvent(new Event('change', { bubbles: true }));
                    scope.form.requestSubmit();
                })()""")
                wait("document.querySelector('.duplicate-group')?.textContent.includes('2 copies')",
                     "Selected-folder duplicate search includes nested files and excludes files outside it")
                evaluate("document.querySelector('.duplicate-group button').click()")
                wait(f"""document.querySelector('.duplicate-paths')?.textContent.includes(
                    {json.dumps(str(app / 'resources' / 'nested.pdf'))})""",
                     "Expanded duplicate group shows the stored paths")
                evaluate(f"""Array.from(document.querySelectorAll('.duplicate-paths button')).find(
                    button => button.title === {json.dumps(str(app / 'resources' / 'nested.pdf'))}).dispatchEvent(
                    new KeyboardEvent('keydown', {{bubbles: true, key: 'F10', shiftKey: true}}))""")
                wait("window.menuFinished === 3 && " + footer_has("Refresh to see filesystem changes."),
                     "Shift+F10 on a duplicate routes the Shell rename command and reports the change")
                assert native_targets[-1] == (str(app / "resources" / "nested.pdf"), False), native_targets
                assert (app / "resources" / "renamed.pdf").is_file() and not (app / "resources" / "nested.pdf").exists()
                evaluate(f"""Array.from(document.querySelectorAll('.duplicate-paths button')).find(
                    button => button.title === {json.dumps(str(manual))}).dispatchEvent(
                    new MouseEvent('contextmenu', {{bubbles: true, clientX: 100, clientY: 100}}))""")
                wait("window.menuFinished === 4", "The Shell runs Properties for a duplicate file")
                deadline = time.perf_counter() + 6
                while not property_dialogs and time.perf_counter() < deadline:
                    time.sleep(0.025)
                assert property_dialogs, "Shell Properties did not open a dialog for the fixture file"
                checks.append("Windows displayed the fixture's native Properties dialog")
                evaluate(duplicates_button)
                evaluate(choose)
                wait(f"{footer_has('Missing')} && !document.querySelector('{row}') && "
                     f"document.querySelectorAll('{toolbar}')[1].innerText.trim() === 'Refresh'",
                     "Invalid directory reports failure without previous rows")
                assert latest_status["phase"] == "failed"
            except Exception:
                failures.append(traceback.format_exc())
            finally:
                finish_filter.set()
                resume_refresh.set()
                window.destroy()

        original_start = webview.start
        original_temp = launcher.TemporaryDirectory

        def start_for_test(*args, **kwargs):
            kwargs["storage_path"] = str(base / "webview-profile")
            return original_start(exercise, *args, **kwargs)

        with (cache / "tree-desktop-smoke-trace.log").open("w") as trace:
            faulthandler.dump_traceback_later(120, file=trace, exit=True)
            try:
                with (
                    patch.object(webview.Window, "create_file_dialog", pick),
                    patch.object(StandardScanner, "entries", paced_entries),
                    patch.object(TreeWebApi, "tree_children", measured_children),
                    patch.object(TreeWebApi, "tree_status", observed_status),
                    patch.object(TreeWebApi, "tree_start", delayed_refresh),
                    patch.object(TreeWebApi, "tree_filter_read", paced_filter_read),
                    patch("fileharbor.file_filter.FILTER_BATCH_SIZE", 1),
                    patch("fileharbor.tree_web_api.show_in_explorer", side_effect=lambda *target: explorer_targets.append(target)),
                    patch.object(shell_menu, "_show_on_sta", capture_target),
                    patch.object(shell_menu, "_track_menu", track_observed),
                    patch.object(shell_menu, "_rename_dialog", return_value="renamed.pdf"),
                    patch.object(launcher, "TemporaryDirectory", side_effect=lambda **kw: original_temp(dir=base, **kw)),
                    patch.object(sys, "argv", ["fileharbor.main"]),
                    patch.object(webview, "start", side_effect=start_for_test),
                ):
                    launcher.main()
                assert not list(base.glob("fileharbor-gui-*"))
                checks.append("Default GUI removes its isolated temporary catalog")
            finally:
                faulthandler.cancel_dump_traceback_later()

    measurements["page_requests"] = len(pages)
    measurements["page_response_json_bytes"] = sum(page["response_json_bytes"] for page in pages)
    measurements["max_page_response_json_bytes"] = max((page["response_json_bytes"] for page in pages), default=0)
    report = {"checks": checks, "failures": failures, "measurements": measurements, "pages": pages}
    (cache / "tree-desktop-smoke.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps({key: value for key, value in report.items() if key != "pages"}, indent=2))
    if failures:
        raise SystemExit(1)


if __name__ == "__main__":
    run()
