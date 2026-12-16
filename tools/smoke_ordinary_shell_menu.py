"""Exercise the out-of-process native menu, optionally from an elevated host."""

import ctypes
from ctypes import wintypes
import json
import os
from pathlib import Path
import sys
from threading import Thread
from time import monotonic, sleep
import traceback
from uuid import uuid4


ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from fileharbor.ordinary_menu import OWNER_CLASS, OrdinaryMenuHost, menu_window_title
from fileharbor.shell_menu import _bind, _identity, is_ordinary_process, native_context_available


class GuiThreadInfo(ctypes.Structure):
    _fields_ = [("size", wintypes.DWORD), ("flags", wintypes.DWORD)] + [
        (name, wintypes.HWND) for name in ("active", "focus", "capture", "menu_owner", "move_size", "caret")
    ] + [("caret_bounds", wintypes.RECT)]


def observe_menu(owner_title, report):
    user = ctypes.WinDLL("user32", use_last_error=True)
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    find = _bind(user, "FindWindowW", wintypes.HWND, wintypes.LPCWSTR, wintypes.LPCWSTR)
    thread_id = _bind(user, "GetWindowThreadProcessId", wintypes.DWORD, wintypes.HWND, ctypes.POINTER(wintypes.DWORD))
    thread_info = _bind(user, "GetGUIThreadInfo", wintypes.BOOL, wintypes.DWORD, ctypes.POINTER(GuiThreadInfo))
    foreground = _bind(user, "GetForegroundWindow", wintypes.HWND)
    post = _bind(user, "PostMessageW", wintypes.BOOL, wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM)
    open_process = _bind(kernel, "OpenProcess", wintypes.HANDLE, wintypes.DWORD, wintypes.BOOL, wintypes.DWORD)
    close = _bind(kernel, "CloseHandle", wintypes.BOOL, wintypes.HANDLE)
    deadline = monotonic() + 8
    while monotonic() < deadline:
        owner = find(OWNER_CLASS, owner_title)
        if owner:
            pid = wintypes.DWORD()
            worker = thread_id(owner, ctypes.byref(pid))
            info = GuiThreadInfo(size=ctypes.sizeof(GuiThreadInfo))
            if worker and thread_info(worker, ctypes.byref(info)) and info.flags & 4 and info.menu_owner == owner:
                process = open_process(0x1000, False, pid.value)
                if process:
                    try:
                        report.update(menu_visible=True, menu_foreground=foreground() == owner,
                                      helper_ordinary=is_ordinary_process(process), helper_pid=pid.value)
                    finally:
                        close(process)
                post(owner, 0x001F, 0, 0)  # WM_CANCELMODE, only on the owned test popup.
                return
        sleep(0.02)
    report["observation_error"] = "The helper's native menu was not visible within 8 seconds"


def run():
    import clr

    clr.AddReference("System.Windows.Forms")
    clr.AddReference("System.Drawing")
    from System import Action
    from System.Drawing import Point, Size
    from System.Windows.Forms import Application, Form, FormStartPosition, Label, Timer

    report = {"host_ordinary": native_context_available(), "host_pid": os.getpid()}
    window = Form()
    window.Text = "FileHarbor elevated context menu test"
    window.ClientSize = Size(400, 110)
    window.StartPosition = FormStartPosition.CenterScreen
    window.TopMost = True
    label = Label()
    label.Text = "Click this window to let Windows hand over menu focus."
    label.AutoSize = True
    label.Location = Point(12, 12)
    window.Controls.Add(label)
    user = ctypes.WinDLL("user32", use_last_error=True)
    foreground = _bind(user, "GetForegroundWindow", wintypes.HWND)
    timer = Timer()
    timer.Interval = 100

    def opened(_sender, _event):
        window.Activate()
        source = window.Handle.ToInt64()
        point = window.PointToScreen(Point(10, 10))
        host = OrdinaryMenuHost()
        prewarm_started = monotonic()
        host.warm_up()

        def verify():
            target = ROOT / "docs" / "features" / "M4_APPLICATION_CONTEXT.md"
            try:
                if not host._ready.wait(9):
                    raise TimeoutError("The helper did not finish starting")
                report["prewarm_ms"] = round((monotonic() - prewarm_started) * 1000, 1)
                report["menus"] = []
                for _ in range(3):
                    window.Invoke(Action(window.Activate))
                    request = uuid4().hex
                    arguments = [request, *map(str, (source, point.X, point.Y, os.getpid(), 0, 0, *_identity(str(target)))), str(target)]
                    owner_title = menu_window_title(source, request)
                    outcome = {}
                    started = monotonic()

                    def observe():
                        observe_menu(owner_title, outcome)
                        if outcome.get("menu_visible"):
                            outcome["visible_ms"] = round((monotonic() - started) * 1000, 1)
                        else:
                            host.close()

                    observer = Thread(target=observe, daemon=True)
                    observer.start()
                    try:
                        outcome["result"] = host.request(arguments)
                    finally:
                        observer.join(9)
                        report["menus"].append(outcome)
                pids = {menu.get("helper_pid") for menu in report["menus"]}
                report["reused_helper"] = len(pids) == 1 and None not in pids and os.getpid() not in pids
            except Exception:
                report["error"] = traceback.format_exc()
            finally:
                host.close()
                window.BeginInvoke(Action(window.Close))

        window.FormClosed += lambda _sender, _event: host.close()
        focus_deadline = monotonic() + 25

        def verify_when_focused(_sender, _event):
            if foreground() == source:
                timer.Stop()
                window.TopMost = False
                report["host_foreground"] = True
                Thread(target=verify, daemon=True).start()
            elif monotonic() >= focus_deadline:
                timer.Stop()
                report["observation_error"] = "The test window did not receive foreground focus"
                window.Close()

        timer.Tick += verify_when_focused
        timer.Start()

    window.Shown += opened
    Application.Run(window)
    menus = report.get("menus", [])
    success = (len(menus) == 3 and report.get("reused_helper") and not report.get("error")
               and all(menu.get("result") == 0 and menu.get("menu_foreground") and menu.get("helper_ordinary")
                       for menu in menus))
    report["passed"] = bool(success)
    cache = ROOT / ".cache"
    cache.mkdir(exist_ok=True)
    mode = "ordinary" if report["host_ordinary"] else "elevated"
    (cache / f"ordinary-shell-smoke-{mode}.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(json.dumps(report, indent=2))
    if not success:
        raise SystemExit(1)


if __name__ == "__main__":
    run()
