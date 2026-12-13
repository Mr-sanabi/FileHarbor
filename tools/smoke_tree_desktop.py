"""Verify the M2 application on real fixture directories in Windows WebView2."""

import base64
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
from fileharbor.tree_scan import StandardScanner
from fileharbor.tree_web_api import TreeWebApi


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
    pace = threading.Event()
    pace.set()

    with tempfile.TemporaryDirectory(prefix="fileharbor-tree-smoke-", dir=cache) as directory:
        base = Path(directory)
        small, large, long_name = fixture(base)
        choices = iter((small, large, base / "Missing"))
        original_entries = StandardScanner.entries
        original_children = TreeWebApi.tree_children
        original_status = TreeWebApi.tree_status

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

        def exercise():
            window = webview.windows[-1]
            row = "tbody tr[aria-rowindex]"
            toolbar = ".toolbar button"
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
                    f"document.querySelectorAll('{toolbar}').length === 2 && "
                    f"!document.querySelector('{toolbar}').disabled && "
                    "Array.from(document.querySelectorAll('th .sort-button'), b => "
                    "b.firstChild.textContent.trim()).join('|') === "
                    "'Name|Size|Allocated|Files|Folders|% of Parent|Modified'",
                    "Native startup preserves the two controls and seven columns",
                )
                wait(f"!document.querySelector('{row}')", "Startup has no sample or stale scan")
                started = time.perf_counter()
                evaluate(choose)
                wait("document.querySelector('tbody').innerText.includes('wide.bin')", "First real small-fixture entries")
                measurements["small_first_row_ms"] = (time.perf_counter() - started) * 1_000
                wait(
                    f"{footer_has('Scan complete')} && {footer_has('2 files')} && {footer_has('3 folders')}",
                    "Small scan completes with exact subtree counts",
                )
                wait(footer_has("Scanner: Standard"), "The status bar identifies the effective Standard scanner")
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

                (small / "updated.txt").write_bytes(b"new")
                generation = latest_status["generation"]
                evaluate(refresh)
                wait(f"document.querySelector('tbody').innerText.includes('updated.txt') && {footer_has('Scan complete')}", "Refresh observes a real filesystem mutation")
                assert latest_status["generation"] > generation
                assert latest_status["root"]["size"] == 8_221

                started = time.perf_counter()
                evaluate(choose)
                wait(f"{footer_has('Scanning')} && document.querySelectorAll('{toolbar}')[1].innerText.trim() === 'Stop'", "Large scan exposes live progress and Stop")
                wait("document.querySelector('tbody').innerText.includes('entry-')", "Paged real entries become visible before completion")
                measurements["paced_large_first_row_ms"] = (time.perf_counter() - started) * 1_000
                evaluate(refresh)
                wait(footer_has("Scan stopped"), "Stop ends the active generation with partial result")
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
                wait(f"{footer_has('Missing')} && !document.querySelector('{row}') && "
                     f"document.querySelectorAll('{toolbar}')[1].innerText.trim() === 'Refresh'",
                     "Invalid directory reports failure without previous rows")
                assert latest_status["phase"] == "failed"
            except Exception:
                failures.append(traceback.format_exc())
            finally:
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
