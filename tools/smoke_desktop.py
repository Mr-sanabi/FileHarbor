"""Verify the M1 Svelte tree in the real Windows WebView2 host.

Build frontend/ first, then run .venv\Scripts\python.exe tools\smoke_desktop.py.
The host uses a temporary catalog and only the bundled frontend fixture.
"""

import base64
import faulthandler
import json
from pathlib import Path
import sys
import tempfile
import time
import traceback
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

import webview

from fileharbor import main as launcher


def run():
    cache = ROOT / ".cache"
    cache.mkdir(exist_ok=True)
    failures = []
    checks = []

    def exercise():
        window = webview.windows[-1]
        try:
            window.events.loaded.wait(15)

            def evaluate(expression):
                return window.evaluate_js(expression)

            def wait(expression, label):
                deadline = time.monotonic() + 10
                while time.monotonic() < deadline:
                    if evaluate(expression):
                        checks.append(label)
                        print(f"Passed: {label}", flush=True)
                        return
                    time.sleep(0.1)
                raise AssertionError(label)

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

            wait(
                """Array.from(document.querySelectorAll('th .sort-button'),
                    b => b.firstChild.textContent.trim()).join('|') ===
                    'Name|Size|Allocated|Files|Folders|% of Parent|Modified'""",
                "Seven requested columns render",
            )
            wait(
                "document.querySelector('.toolbar').children.length === 2 && "
                "document.querySelector('footer').innerText.includes('Sample data')",
                "Only the requested controls and sample status appear",
            )
            wait("document.querySelectorAll('tbody tr').length > 60", "Root expands over a full viewport")
            wait(
                "document.querySelector('.name-size-bar') && document.querySelector('.share-track')",
                "Size and share use two separate indicators",
            )
            evaluate("document.querySelector('tbody tr:nth-child(2) .expander').click()")
            wait(
                """Array.from(document.querySelectorAll('tbody tr[aria-level="3"]'))
                .some(row => row.innerText.includes('development.vhdx') &&
                    row.cells[1].innerText !== row.cells[2].innerText)""",
                "Expand shows children with separate logical and allocated sizes",
            )
            evaluate("document.querySelector('th .sort-button').click()")
            wait(
                """document.querySelector('th[aria-sort="ascending"]').cellIndex === 0 &&
                document.querySelector('tbody tr:nth-child(2)').innerText.includes('Archives') &&
                document.querySelector('tbody tr:nth-child(3)').innerText.includes('Disk images') &&
                document.querySelector('tbody tr:nth-child(4)').getAttribute('aria-level') === '3'""",
                "Ascending sort keeps expanded children with their parent",
            )
            evaluate("document.querySelector('th .sort-button').click()")
            wait(
                """document.querySelector('th[aria-sort="descending"]').cellIndex === 0 &&
                document.querySelector('tbody tr:nth-child(2)').innerText.includes('Workspace 64')""",
                "Repeated header activation reverses sibling order",
            )
            evaluate("""Array.from(document.querySelectorAll('button.expander'))
                .find(button => button.getAttribute('aria-label') === 'Collapse Disk images').click()""")
            wait(
                "!document.querySelector('tbody').innerText.includes('development.vhdx')",
                "Collapse removes descendant rows",
            )
            for name in (
                "Media workspace", "Studio", "2026", "Release 07", "Camera originals",
                "Session 12", "ProRes masters",
            ):
                expand_selector = json.dumps(f'[aria-label="Expand {name}"]')
                collapse_selector = json.dumps(f'[aria-label="Collapse {name}"]')
                evaluate(f"document.querySelector({expand_selector}).click()")
                wait(
                    f"!!document.querySelector({collapse_selector})",
                    f"Deep directory opens: {name}",
                )
            evaluate("""document.querySelector('tbody tr[aria-level="9"]').click()""")
            wait(
                """document.querySelector('tbody tr[aria-selected="true"]').getAttribute('aria-level')
                === '9' && document.querySelector('.status-selection').title.length > 50""",
                "Deep row selection exposes the full long name",
            )
            press('tbody tr[aria-selected="true"]', 'ArrowLeft')
            wait(
                """document.querySelector('tbody tr[aria-selected="true"]').innerText.includes('ProRes masters')""",
                "Keyboard returns from child to its parent",
            )
            press('tbody tr[aria-selected="true"]', 'ArrowLeft')
            wait("""!document.querySelector('tbody tr[aria-level="9"]')""", "Keyboard collapses the branch")
            evaluate("""Array.from(document.querySelectorAll('button.expander'))
                .find(button => button.getAttribute('aria-label') === 'Expand Empty workspace').click()""")
            wait(
                """Array.from(document.querySelectorAll('tbody tr'))
                .some(row => row.innerText.includes('placeholder.txt') && row.cells[5].innerText === '—')""",
                "Zero-sized parent has no invented percentage",
            )

            before = evaluate("document.querySelector('th').getBoundingClientRect().width")
            press('.column-resizer', 'ArrowRight')
            wait(
                f"Math.abs(document.querySelector('th').getBoundingClientRect().width - {before + 12}) < 1",
                "Keyboard column resize moves the shared boundary by its increment",
            )
            dimensions = evaluate("""(() => {
                const r = document.querySelector('.column-resizer').getBoundingClientRect();
                return [r.x + r.width / 2, r.y + r.height / 2];
            })()""")
            x, y = dimensions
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
                f"Math.abs(document.querySelector('th').getBoundingClientRect().width - {before + 132}) < 2",
                "Pointer column resize moves the shared boundary by the drag distance",
            )
            window.resize(960, 640)
            wait(
                """(() => {const pane = document.querySelector('.tree-scroll');
                return pane.scrollWidth > pane.clientWidth && pane.scrollHeight > pane.clientHeight &&
                    document.documentElement.scrollWidth <= window.innerWidth;})()""",
                "Narrow native window scrolls the table in both directions",
            )
            evaluate("document.querySelector('.tree-scroll').scrollTo(55, 220)")
            wait(
                """(() => {const pane = document.querySelector('.tree-scroll');
                return pane.scrollLeft > 0 && pane.scrollTop > 0 &&
                    Math.abs(document.querySelector('th').getBoundingClientRect().top -
                        pane.getBoundingClientRect().top) < 1;})()""",
                "Header sticks while both axes scroll",
            )
            evaluate("""(() => {
                const select = document.querySelector('.directory-select');
                select.value = 'downloads';
                select.dispatchEvent(new Event('change', {bubbles:true}));
            })()""")
            wait(
                """document.querySelector('tbody tr').innerText.includes('Downloads') &&
                document.querySelector('.directory-select').value === ''""",
                "Selecting a sample directory switches roots and resets the picker",
            )
            evaluate("""(() => { const old = document.querySelector('tbody').innerText;
                window.fixtureBeforeRefresh = old;
                document.querySelector('.toolbar button').click();
            })()""")
            wait(
                "document.querySelector('tbody').innerText === window.fixtureBeforeRefresh && "
                "!document.querySelector('.toolbar button').disabled",
                "Refresh returns the current sample directory",
            )
            evaluate("""(() => {
                const select = document.querySelector('.directory-select');
                select.value = 'projects';
                select.dispatchEvent(new Event('change', {bubbles:true}));
            })()""")
            window.resize(1320, 860)
            wait("document.querySelectorAll('tbody tr').length > 60", "Project sample restored")
            evaluate("document.querySelector('tbody tr:nth-child(2) .expander').click()")
            wait("document.querySelector('tbody').innerText.includes('development.vhdx')", "Screenshot displays an expanded branch")
            output = cdp("Page.captureScreenshot", {"format": "png"})
            (cache / "fileharbor-m1.png").write_bytes(base64.b64decode(output["data"]))
            checks.append("Captured the running WebView2 surface")
        except Exception:
            failures.append(traceback.format_exc())
        finally:
            window.destroy()

    original_start = webview.start

    def start_for_test(*args, **kwargs):
        return original_start(exercise, *args, **kwargs)

    with tempfile.TemporaryDirectory(prefix="fileharbor-smoke-", dir=cache) as directory:
        # Exercise the default temporary DB branch while keeping test files local.
        original_temp = launcher.TemporaryDirectory

        def redirected_temp(**kwargs):
            return original_temp(dir=directory, **kwargs)

        arguments = [
            "fileharbor.main", "--scan-root", directory,
        ]
        with (cache / "desktop-smoke-trace.log").open("w") as trace:
            faulthandler.dump_traceback_later(75, file=trace, exit=True)
            try:
                with (
                    patch.object(launcher, "TemporaryDirectory", side_effect=redirected_temp) as temp,
                    patch.object(sys, "argv", arguments),
                    patch.object(webview, "start", side_effect=start_for_test),
                ):
                    launcher.main()
                assert temp.call_count == 1
                assert not list(Path(directory).iterdir())
                checks.append("Default GUI uses and removes an isolated temporary catalog")
            finally:
                faulthandler.cancel_dump_traceback_later()

    result = {"checks": checks, "failures": failures}
    (cache / "desktop-smoke.json").write_text(json.dumps(result, indent=2), encoding="utf-8")
    print(json.dumps(result, indent=2))
    if failures:
        raise SystemExit(1)


if __name__ == "__main__":
    run()
