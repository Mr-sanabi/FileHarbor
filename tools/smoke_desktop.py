"""Windows integration check of the real Svelte -> pywebview -> Python flow.

Run after building frontend/: .venv\Scripts\python.exe tools\smoke_desktop.py
Only generated fixtures inside the project are scanned. Screenshots and results
are written to the ignored .cache/ directory. A visible test window closes itself.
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
from fileharbor import main as launcher, scanner, storage
from fileharbor.application import Application
from tests.test_installations import steam_fixture, epic_fixture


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
        manifest.update({f"Documents/paged-{index:03d}.txt": 1 for index in range(205)})
        for name, size in manifest.items():
            target = fixtures / name
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_bytes(b"x" * size)
        steam_game = steam_fixture(fixtures / "SteamLibrary")
        epic_game = fixtures / "EpicGames/Example"
        epic_fixture(fixtures / "Epic/EpicGamesLauncher/Data/Manifests", epic_game, "Epic Demo")
        (epic_game / "game-content.zip").write_bytes(b"g" * 800)
        expected_items = len(manifest) + 2
        application = Application(temporary / "catalog.sqlite3", [fixtures])
        window = None

        def wait(expression, label, timeout=25):
            print(f"Checking: {label}", flush=True)
            deadline = time.monotonic() + timeout
            while time.monotonic() < deadline:
                try:
                    if window.evaluate_js(expression):
                        checks.append(label)
                        print(f"Passed: {label}", flush=True)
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
            window.set_title("FileHarbor - automated fixture check")
            try:
                wait("!!document.querySelector('[data-testid=scan-button]') && !document.querySelector('[data-testid=scan-button]').disabled", "Desktop bridge ready")
                screenshot("demo-empty.png")
                window.evaluate_js("document.querySelector('[data-testid=scan-button]').click()")
                wait("document.querySelectorAll('tbody tr').length >= 40", "Live scan renders initial rows")
                window.evaluate_js("document.querySelector('.table-scroll').scrollTop = 600")
                time.sleep(1.0)
                wait("document.querySelector('.table-scroll').scrollTop > 400", "Background updates preserve list scroll")
                wait(f"document.querySelectorAll('.stat-value')[1].innerText === '{expected_items}'", "Real scan includes whole installations")
                wait("document.querySelectorAll('tbody tr').length === 200", "Catalog is paginated")
                assert application.get_snapshot()["overall"]["total_bytes"] == sum(manifest.values()) + 809
                screenshot("demo-catalog.png")
                window.evaluate_js("document.querySelector('.table-scroll').scrollTop = 600; document.querySelector('[aria-label=\"Next page\"]').click()")
                wait("document.querySelector('.page-number').innerText.startsWith('2') && document.querySelector('.table-scroll').scrollTop === 0", "Next page starts at top")
                window.evaluate_js("document.querySelector('.table-scroll').scrollTop = 600; document.querySelector('[aria-label=\"Previous page\"]').click()")
                wait("document.querySelector('.page-number').innerText.startsWith('1') && document.querySelector('.table-scroll').scrollTop === 0", "Previous page starts at top")
                window.evaluate_js("document.querySelector('.table-scroll').scrollTop = 600; Array.from(document.querySelectorAll('nav button')).find(b => b.innerText.startsWith('Documents')).click()")
                wait("document.querySelector('h1').innerText === 'Documents' && document.querySelector('.table-scroll').scrollTop === 0", "Category switch starts at top")
                window.evaluate_js("document.querySelector('.table-scroll').scrollTop = 600; const sort = document.querySelector('select'); sort.value = 'date-asc'; sort.dispatchEvent(new Event('change', {bubbles:true}));")
                wait("document.querySelector('.table-scroll').scrollTop === 0", "New sort starts at top")
                window.evaluate_js("Array.from(document.querySelectorAll('nav button')).find(b => b.innerText.startsWith('Games')).click()")
                wait("document.querySelectorAll('tbody tr').length === 2 && document.querySelector('tbody').innerText.includes('Epic Demo') && document.querySelector('tbody').innerText.includes('A Steam Game')", "Steam and Epic display as two whole items")
                screenshot("demo-games.png")
                window.evaluate_js("Array.from(document.querySelectorAll('tbody tr')).find(row => row.innerText.includes('A Steam Game')).querySelector('input').click()")
                wait("!!document.querySelector('[data-testid=quarantine-action]')", "Whole game selection ready")
                window.evaluate_js("document.querySelector('[data-testid=quarantine-action]').click()")
                wait("!!document.querySelector('.quarantine-mark')", "Whole installation can be marked")
                window.evaluate_js("Array.from(document.querySelectorAll('nav button')).find(b => b.innerText.startsWith('Quarantine')).click()")
                wait("document.querySelectorAll('tbody tr').length === 1 && document.querySelector('tbody').innerText.includes('A Steam Game')", "Quarantine contains the whole game only")
                window.evaluate_js("document.querySelector('tbody input').click()")
                wait("!!document.querySelector('[data-testid=quarantine-action]')", "Whole game removal ready")
                window.evaluate_js("document.querySelector('[data-testid=quarantine-action]').click()")
                wait("!!document.querySelector('[data-testid=empty-state]')", "Whole game mark removed")
                window.evaluate_js("Array.from(document.querySelectorAll('nav button')).find(b => b.innerText.startsWith('Archives')).click()")
                wait("document.querySelectorAll('tbody tr').length === 3 && document.querySelector('tbody').innerText.includes('project-backup.zip')", "Archive category filters files")
                window.evaluate_js("const select = document.querySelector('select'); select.value = 'size-desc'; select.dispatchEvent(new Event('change', {bubbles:true}));")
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
                assert (steam_game / "assets.zip").read_bytes() == b"abc"
                assert (epic_game / "game-content.zip").stat().st_size == 800
                checks.append("Original fixture files unchanged")
            except Exception:
                failures.append(traceback.format_exc())
            finally:
                window.destroy()

        try:
            original_start = webview.start

            def start_for_test(*args, **kwargs):
                return original_start(exercise, *args, **kwargs)

            arguments = ["fileharbor.main", "--scan-root", str(fixtures), "--database", str(temporary / "catalog.sqlite3")]
            original_discover = scanner.discover_files

            def paced_discovery(*args, **kwargs):
                for record in original_discover(*args, **kwargs):
                    yield record
                    time.sleep(0.012)

            with (cache / "desktop-smoke-trace.log").open("w") as trace:
                faulthandler.dump_traceback_later(75, file=trace, exit=True)
                try:
                    with patch.object(launcher, "Application", return_value=application), patch.object(sys, "argv", arguments), patch.object(webview, "start", side_effect=start_for_test), patch.object(scanner, "discover_files", side_effect=paced_discovery):
                        launcher.main()
                finally:
                    faulthandler.cancel_dump_traceback_later()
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
