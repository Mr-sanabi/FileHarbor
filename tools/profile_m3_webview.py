"""Profile FileHarbor's Windows WebView2 tree on a disposable directory."""

import faulthandler
from functools import wraps
import json
from pathlib import Path
from statistics import median
import sys
from tempfile import TemporaryDirectory
from threading import Event
from time import perf_counter_ns, sleep
from unittest.mock import patch

from smoke_tree_desktop import ROOT, StandardScanner, TreeWebApi, fixture, launcher, webview


PROBE = r"""(() => {
    const calls = [];
    const wrapped = window.pywebview.api.tree_children;
    window.pywebview.api.tree_children = function (...args) {
        const started = performance.now();
        return wrapped.apply(this, args).then(page => {
            calls.push({
                key: [...args, page.revision],
                elapsed: performance.now() - started,
                at: performance.now(),
            });
            return page;
        });
    };
    const rows = selector => [...document.querySelectorAll('.tree-scroll tbody tr[aria-rowindex]' + (selector || ''))];
    const profile = window.fileHarborProfile = {
        calls, pending: null, interactions: {}, clicked: null, firstRow: null, ready: null,
        start(kind) {
            this.pending = { kind, at: performance.now(), before: rows().map(row => row.ariaRowIndex).join(',') };
        },
        resetStart() {
            this.clicked = performance.now();
            this.firstRow = null;
            this.ready = null;
        },
    };
    const frame = complete => requestAnimationFrame(() => requestAnimationFrame(() => complete(performance.now())));
    const selected = () => rows('[aria-selected=true]')[0];
    const viewChanged = pending => {
        const pane = document.querySelector('.tree-scroll');
        const viewport = pane.getBoundingClientRect();
        const realRows = rows().filter(row => row.textContent.includes('entry-'));
        const indexChanged = rows().map(row => row.ariaRowIndex).join(',') !== pending.before;
        return indexChanged && realRows.some(row => {
            const box = row.getBoundingClientRect();
            return box.bottom > viewport.top + 24 && box.top < viewport.bottom;
        });
    };
    const observer = new MutationObserver(() => {
        if (profile.clicked !== null && profile.firstRow === null &&
            rows().some(row => row.textContent.includes('entry-'))) {
            const dom = performance.now(), clicked = profile.clicked;
            const page = calls.at(-1);
            profile.firstRow = { domMs: dom - clicked, apiResolvedToDomMs: page ? dom - page.at : null };
            const active = profile.firstRow;
            frame(next => { active.frameMs = next - clicked; });
        }
        if (profile.clicked !== null && profile.ready === null &&
            document.querySelector('footer').innerText.includes('Scan complete')) {
            const clicked = profile.clicked;
            const current = profile.ready = { domMs: performance.now() - clicked };
            frame(next => { current.frameMs = next - clicked; });
        }
        const pending = profile.pending;
        if (!pending) return;
        if ((pending.kind === 'keyboard' && pending.keydown && selected()?.ariaRowIndex !== pending.selected &&
            selected() != null) || (pending.kind.includes('scroll') && viewChanged(pending))) {
            const active = profile.interactions[pending.kind] = { domMs: performance.now() - pending.at };
            profile.pending = null;
            frame(next => { active.frameMs = next - pending.at; });
        }
    });
    observer.observe(document.querySelector('#app'), {
        childList: true, subtree: true, characterData: true, attributes: true,
        attributeFilter: ['aria-selected', 'aria-rowindex'],
    });
    document.addEventListener('keydown', event => {
        if (event.key !== 'ArrowDown' || !profile.pending || profile.pending.kind !== 'keyboard') return;
        profile.pending.keydown = true;
        profile.pending.selected = selected()?.ariaRowIndex;
        profile.pending.at = performance.now();
    }, { capture: true });
    return true;
})()"""


def range_ms(values):
    return [min(values), median(values), max(values)] if values else None


def run():
    cache = ROOT / ".cache"
    cache.mkdir(exist_ok=True)
    paced, reports, page_samples = Event(), [], []
    paced.set()

    with TemporaryDirectory(prefix="m3-webview-", dir=cache) as directory:
        base = Path(directory)
        _, large, _ = fixture(base)
        original_entries = StandardScanner.entries
        original_children = TreeWebApi.tree_children
        original_start = webview.start
        original_temp = launcher.TemporaryDirectory

        def choose(_window, dialog_type, **_kwargs):
            assert dialog_type == webview.FileDialog.FOLDER
            return (str(large),)

        def entries(self, path, cancelled):
            for entry in original_entries(self, path, cancelled):
                if paced.is_set() and Path(path) == large and cancelled.wait(0.002):
                    return
                yield entry

        @wraps(original_children)
        def measured_children(self, generation, parent_id, offset, limit, sort, descending):
            began = perf_counter_ns()
            page = original_children(self, generation, parent_id, offset, limit, sort, descending)
            elapsed = (perf_counter_ns() - began) / 1e6
            page_samples.append(([generation, parent_id, offset, limit, sort, descending, page["revision"]], elapsed, page))
            return page

        def exercise():
            window = webview.windows[-1]
            row = "tbody tr[aria-rowindex]"
            toolbar = ".toolbar button"

            def evaluate(expression):
                return window.evaluate_js(expression)

            def wait(expression, label, timeout=18):
                until = perf_counter_ns() + timeout * 1e9
                while perf_counter_ns() < until:
                    if evaluate(expression):
                        return
                    sleep(0.05)
                raise TimeoutError(label)

            def cdp(method, parameters=None):
                from System import Action
                tasks = []
                window.native.Invoke(Action(lambda: tasks.append(
                    window.native.webview.CoreWebView2.CallDevToolsProtocolMethodAsync(
                        method, json.dumps(parameters or {}),
                    )
                )))
                if not tasks[0].Wait(7000):
                    raise TimeoutError(method)
                return json.loads(tasks[0].Result)

            def counters():
                names = {"LayoutDuration", "RecalcStyleDuration", "ScriptDuration", "TaskDuration", "Nodes"}
                return {item["name"]: item["value"] for item in cdp("Performance.getMetrics")["metrics"]
                        if item["name"] in names}

            def delta(before, after):
                return {key: (value - before[key]) * 1000 for key, value in after.items()
                        if key in before and key != "Nodes"}

            def footer(label):
                return f"document.querySelector('footer').innerText.includes({json.dumps(label)})"

            try:
                window.events.loaded.wait(15)
                wait(
                    f"!!window.pywebview?.api.tree_children && "
                    f"document.querySelector('{toolbar}')?.disabled === false",
                    "bridge and directory picker readiness",
                )
                assert evaluate(PROBE)
                cdp("Performance.enable")
                evaluate(f"window.fileHarborProfile.resetStart(); document.querySelector('{toolbar}').click()")
                wait("fileHarborProfile.firstRow?.frameMs", "paced first row")
                evaluate(f"document.querySelectorAll('{row}')[3].click()")
                wait(f"document.querySelectorAll('{row}')[3].getAttribute('aria-selected') === 'true'", "row selection")
                evaluate("window.fileHarborProfile.start('keyboard')")
                cdp("Input.dispatchKeyEvent", {"type": "keyDown", "key": "ArrowDown", "code": "ArrowDown",
                                               "windowsVirtualKeyCode": 40})
                cdp("Input.dispatchKeyEvent", {"type": "keyUp", "key": "ArrowDown", "code": "ArrowDown",
                                               "windowsVirtualKeyCode": 40})
                wait("fileHarborProfile.interactions.keyboard?.frameMs", "keyboard next row")
                assert evaluate(footer("Scanning"))
                evaluate("""
                  window.fileHarborProfile.start('near-scroll');
                  document.querySelector('.tree-scroll').scrollTop = 500;
                """)
                wait("fileHarborProfile.interactions['near-scroll']?.frameMs", "scroll during scanning")
                assert evaluate(footer("Scanning"))
                initial = evaluate("fileHarborProfile.firstRow")
                evaluate(f"document.querySelectorAll('{toolbar}')[1].click()")
                wait(footer("Scan stopped"), "cancel")
                paced.clear()
                before = counters()
                evaluate(f"window.fileHarborProfile.resetStart(); document.querySelectorAll('{toolbar}')[1].click()")
                wait("fileHarborProfile.firstRow?.frameMs && fileHarborProfile.ready?.frameMs", "completed data")
                after = counters()
                evaluate("""
                  window.fileHarborProfile.start('unloaded-scroll');
                  document.querySelector('.tree-scroll').scrollTop = 24000;
                """)
                wait("fileHarborProfile.interactions['unloaded-scroll']?.frameMs", "scroll to unloaded range")
                report = evaluate("""({
                    calls: fileHarborProfile.calls,
                    firstRow: fileHarborProfile.firstRow,
                    ready: fileHarborProfile.ready,
                    interactions: fileHarborProfile.interactions,
                    rows: document.querySelectorAll('tbody tr[aria-rowindex]').length,
                })""")
                report["paced_first_row"] = initial
                report["refresh_browser_counters_ms"] = delta(before, after)
                reports.append(report)
            finally:
                window.destroy()

        def start_for_test(*args, **kwargs):
            kwargs["storage_path"] = str(base / "webview-profile")
            return original_start(exercise, *args, **kwargs)

        with (cache / "m3-webview-trace.log").open("w") as trace:
            faulthandler.dump_traceback_later(120, file=trace, exit=True)
            try:
                with (
                    patch.object(webview.Window, "create_file_dialog", choose),
                    patch.object(StandardScanner, "entries", entries),
                    patch.object(TreeWebApi, "tree_children", measured_children),
                    patch.object(launcher, "TemporaryDirectory", side_effect=lambda **kw: original_temp(dir=base, **kw)),
                    patch.object(sys, "argv", ["fileharbor.main"]),
                    patch.object(webview, "start", side_effect=start_for_test),
                ):
                    launcher.main()
            finally:
                faulthandler.cancel_dump_traceback_later()

    if not reports:
        raise RuntimeError("The WebView2 profile ended before completing its scenarios")
    report = reports[0]
    samples = []
    python_calls = len(page_samples)
    javascript_calls = len(report["calls"])
    for key, backend_ms, page in page_samples:
        match = next((index for index, call in enumerate(report["calls"]) if call["key"] == key), None)
        if match is None:
            continue
        bridge_ms = report["calls"].pop(match)["elapsed"]
        started = perf_counter_ns()
        payload = json.dumps(page).encode()
        encode_ms = (perf_counter_ns() - started) / 1e6
        samples.append({
            "rows": len(page["items"]), "json_bytes": len(payload), "round_trip_ms": bridge_ms,
            "backend_ms": backend_ms, "bridge_residual_ms": bridge_ms - backend_ms,
            "sample_encode_ms_after_run": encode_ms,
        })
    report.pop("calls")
    report["page_calls"] = {"python": python_calls, "javascript": javascript_calls, "matched": len(samples)}
    report["pages"] = samples
    report["page_min_median_max_ms"] = {
        name: range_ms([sample[name] for sample in samples])
        for name in ("round_trip_ms", "backend_ms", "bridge_residual_ms", "sample_encode_ms_after_run")
    }
    (cache / "m3-webview-profile.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    run()
