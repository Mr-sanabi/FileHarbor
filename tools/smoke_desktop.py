"""Windows integration check of the real Svelte -> pywebview -> Python flow.

Run after building frontend/: .venv\Scripts\python.exe tools\smoke_desktop.py
Only generated fixtures inside the project are scanned. Screenshots and results
are written to the ignored .cache/ directory. A visible test window closes itself.
"""

import base64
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
from application import Application
import main as launcher
import storage


def run():
    cache = ROOT / ".cache"
    cache.mkdir(exist_ok=True)
    failures = []
    checks = []
    with tempfile.TemporaryDirectory(prefix=".demo-test-", dir=ROOT) as directory:
        temporary = Path(directory)
        fixtures = temporary / "files"
        fixtures.mkdir()
        manifest = {
            "Backups/project-backup.zip": 1048576,
            "Downloads/brand-assets.7z": 650000,
            "Downloads/old-export.zip": 250000,
            "Documents/project-notes.pdf": 25000,
            "Documents/quarterly-report.docx": 40000,
            "Documents/budget.xlsx": 18000,
            "Pictures/desktop-wallpaper.png": 410000,
            "Pictures/holiday.jpg": 280000,
            "Video/walkthrough.mp4": 2200000,
            "Audio/voice-note.mp3": 310000,
            "Downloads/setup.exe": 800000,
            "Projects/main.py": 4500,
            "Projects/settings.json": 800,
            "Other/unknown.data": 2400,
        }
        for name, size in manifest.items():
            target = fixtures / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(b"x" * size)
        application = Application(temporary / "catalog.sqlite3", [fixtures])
        window = None

        def wait(expression, label, timeout=25):
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                try:
                    if window.evaluate_js(expression):
                        checks.append(label)
                        return
                except Exception:
                    pass  # The document/bridge may still be loading.
                time.sleep(0.1)
            body = window.evaluate_js("document.body.innerText")
            raise AssertionError(f"Timed out: {label}\n{body}")

        def screenshot(name):
            # Capture just this WebView2 page, without other desktop windows.
            from System import Action
            tasks = []
            window.native.Invoke(Action(lambda: tasks.append(
                window.native.webview.CoreWebView2.CallDevToolsProtocolMethodAsync(
                    "Page.captureScreenshot", '{"format":"png"}'
                )
            )))
            result = json.loads(tasks[0].Result)
            (cache / name).write_bytes(base64.b64decode(result["data"]))

        def exercise():
            nonlocal window
            window = webview.windows[-1]
            try:
                wait("!!document.querySelector('[data-testid=scan-button]') && !document.querySelector('[data-testid=scan-button]').disabled", "Desktop bridge ready")
                screenshot("demo-empty.png")
                window.evaluate_js("document.querySelector('[data-testid=scan-button]').click()")
                wait(f"document.querySelectorAll('tbody tr').length === {len(manifest)}", "Real scan renders all fixture files")
                assert application.get_snapshot()["overall"]["total_bytes"] == sum(manifest.values())
                screenshot("demo-catalog.png")
                window.evaluate_js("Array.from(document.querySelectorAll('nav button')).find(b => b.innerText.startsWith('Archives')).click()")
                wait("document.querySelectorAll('tbody tr').length === 3 && document.querySelector('tbody').innerText.includes('project-backup.zip')", "Archive category filters files")
                wait("document.querySelector('tbody tr .file-name').innerText === 'project-backup.zip'", "Largest archive appears first")
                window.evaluate_js("const select = document.querySelector('select'); select.value = 'size-asc'; select.dispatchEvent(new Event('change', {bubbles:true}));")
                wait("document.querySelector('tbody tr .file-name').innerText === 'old-export.zip'", "Sort changes actual row order")
                window.evaluate_js("document.querySelector('tbody input').click()")
                wait("!!document.querySelector('[data-testid=quarantine-action]')", "File selection exposes quarantine action")
                window.evaluate_js("document.querySelector('[data-testid=quarantine-action]').click()")
                wait("!!document.querySelector('.quarantine-mark')", "Quarantine mark persists and renders")
                window.evaluate_js("Array.from(document.querySelectorAll('nav button')).find(b => b.innerText.startsWith('Quarantine')).click()")
                wait("document.querySelectorAll('tbody tr').length === 1 && document.querySelector('h1').innerText === 'Quarantine'", "Quarantine view shows selection")
                screenshot("demo-quarantine.png")
                window.evaluate_js("document.querySelector('tbody input').click()")
                wait("!!document.querySelector('[data-testid=quarantine-action]')", "Quarantine selection ready")
                window.evaluate_js("document.querySelector('[data-testid=quarantine-action]').click()")
                wait("!!document.querySelector('[data-testid=empty-state]') && document.querySelector('h1').innerText === 'Quarantine'", "Removing quarantine mark empties queue")
                assert application.get_snapshot()["quarantine"]["file_count"] == 0
                window.resize(960, 640)
                time.sleep(0.8)
                wait("document.documentElement.scrollWidth <= window.innerWidth + 1", "Minimum window width has no horizontal overflow")
                screenshot("demo-compact.png")
                assert all((fixtures / name).stat().st_size == size for name, size in manifest.items())
                checks.append("Original fixture files unchanged")
            except Exception:
                failures.append(traceback.format_exc())
            finally:
                window.destroy()

        try:
            original_start = webview.start

            def start_for_test(*args, **kwargs):
                return original_start(exercise, *args, **kwargs)

            arguments = ["main.py", "--scan-root", str(fixtures), "--database", str(temporary / "catalog.sqlite3")]
            with patch("main.Application", return_value=application), patch.object(sys, "argv", arguments), patch.object(webview, "start", side_effect=start_for_test):
                launcher.main()
        finally:
            application.close()
        connection = storage.open_database(temporary / "catalog.sqlite3")
        try:
            assert storage.get_summary(connection)["file_count"] == 0
            assert connection.execute("SELECT clean_shutdown FROM app_state").fetchone()[0] == 1
            checks.append("Normal window close cleans ordinary catalog and marks clean")
        finally:
            connection.close()
    result = {"checks": checks, "failures": failures}
    (cache / "desktop-smoke.json").write_text(json.dumps(result, indent=2), encoding="utf-8")
    print(json.dumps(result, indent=2))
    if failures:
        raise SystemExit(1)


if __name__ == "__main__":
    run()
