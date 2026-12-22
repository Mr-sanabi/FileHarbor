import argparse
import ctypes as C
from ctypes import wintypes as W
import json
from pathlib import Path
import subprocess
from time import monotonic, sleep


def bind(dll, name, result, *arguments):
    function = getattr(dll, name)
    function.restype = result
    function.argtypes = arguments
    return function


user = C.WinDLL("user32", use_last_error=True)
kernel = C.WinDLL("kernel32", use_last_error=True)
psapi = C.WinDLL("psapi", use_last_error=True)
WindowCallback = C.WINFUNCTYPE(W.BOOL, W.HWND, W.LPARAM)
enum_windows = bind(user, "EnumWindows", W.BOOL, WindowCallback, W.LPARAM)
window_pid = bind(user, "GetWindowThreadProcessId", W.DWORD, W.HWND, C.POINTER(W.DWORD))
class_name = bind(user, "GetClassNameW", C.c_int, W.HWND, W.LPWSTR, C.c_int)
control = bind(user, "GetDlgItem", W.HWND, W.HWND, C.c_int)
enabled = bind(user, "IsWindowEnabled", W.BOOL, W.HWND)
post = bind(user, "PostMessageW", W.BOOL, W.HWND, W.UINT, W.WPARAM, W.LPARAM)
send = bind(user, "SendMessageTimeoutW", W.LPARAM, W.HWND, W.UINT, W.WPARAM,
            W.LPARAM, W.UINT, W.UINT, C.POINTER(C.c_size_t))
gui_resources = bind(user, "GetGuiResources", W.DWORD, W.HANDLE, W.DWORD)
open_process = bind(kernel, "OpenProcess", W.HANDLE, W.DWORD, W.BOOL, W.DWORD)
close_handle = bind(kernel, "CloseHandle", W.BOOL, W.HANDLE)
handle_count = bind(kernel, "GetProcessHandleCount", W.BOOL, W.HANDLE, C.POINTER(W.DWORD))
snapshot = bind(kernel, "CreateToolhelp32Snapshot", W.HANDLE, W.DWORD, W.DWORD)


class Memory(C.Structure):
    _fields_ = [("cb", W.DWORD), ("faults", W.DWORD)] + [
        (name, C.c_size_t) for name in (
            "peak_working_set", "working_set", "peak_paged_pool", "paged_pool",
            "peak_nonpaged_pool", "nonpaged_pool", "pagefile", "peak_pagefile",
            "private_bytes",
        )
    ]


class Thread(C.Structure):
    _fields_ = [(name, W.DWORD) for name in ("size", "usage", "id", "pid")] + [
        ("base_priority", W.LONG), ("delta_priority", W.LONG), ("flags", W.DWORD),
    ]


read_memory = bind(psapi, "GetProcessMemoryInfo", W.BOOL, W.HANDLE, C.POINTER(Memory), W.DWORD)
first_thread = bind(kernel, "Thread32First", W.BOOL, W.HANDLE, C.POINTER(Thread))
next_thread = bind(kernel, "Thread32Next", W.BOOL, W.HANDLE, C.POINTER(Thread))


def checked(value):
    if not value:
        raise C.WinError(C.get_last_error())
    return value


def thread_count(pid):
    handle = snapshot(4, 0)
    if handle == C.c_void_p(-1).value:
        raise C.WinError(C.get_last_error())
    try:
        thread = Thread(size=C.sizeof(Thread))
        checked(first_thread(handle, C.byref(thread)))
        count = 0
        while True:
            count += thread.pid == pid
            thread.size = C.sizeof(Thread)
            if not next_thread(handle, C.byref(thread)):
                if C.get_last_error() != 18:
                    raise C.WinError(C.get_last_error())
                return count
    finally:
        close_handle(handle)


def measure(handle, pid):
    memory = Memory(cb=C.sizeof(Memory))
    count = W.DWORD()
    checked(read_memory(handle, C.byref(memory), memory.cb))
    checked(handle_count(handle, C.byref(count)))
    return dict(private_bytes=memory.private_bytes, working_set=memory.working_set,
                lifetime_peak_working_set=memory.peak_working_set, handles=count.value,
                threads=thread_count(pid), gdi=gui_resources(handle, 0),
                user=gui_resources(handle, 1))


def find_window(pid):
    windows = []

    @WindowCallback
    def visit(hwnd, _):
        owner = W.DWORD()
        window_pid(hwnd, C.byref(owner))
        if owner.value == pid:
            name = C.create_unicode_buffer(128)
            class_name(hwnd, name, len(name))
            if name.value == "FileHarborRustNative":
                windows.append(hwnd)
        return True

    checked(enum_windows(visit, 0))
    return windows[0] if windows else None


def message(hwnd, kind, wparam=0, lparam=0):
    result = C.c_size_t()
    checked(send(hwnd, kind, wparam, lparam, 2, 2000, C.byref(result)))


def text(hwnd):
    buffer = C.create_unicode_buffer(1024)
    message(hwnd, 0xD, len(buffer), C.addressof(buffer))
    return buffer.value


def wait(condition, label, timeout=90):
    until = monotonic() + timeout
    while monotonic() < until:
        result = condition()
        if result:
            return result
        sleep(0.02)
    raise TimeoutError(label)


def main(executable, rounds):
    app = subprocess.Popen([str(executable.resolve()), "--mft-reader", "ioctl"])
    process_handle = None
    window = None
    try:
        process_handle = checked(open_process(0x410, False, app.pid))
        window = wait(lambda: find_window(app.pid), "FileHarbor window", 15)
        def find_controls():
            controls = tuple(control(window, item) for item in (102, 104, 106))
            return controls if all(controls) else None

        scan, path, status = wait(find_controls, "FileHarbor controls", 15)

        def record(cycle, phase, seconds=None):
            entry = measure(process_handle, app.pid)
            print(json.dumps(dict(pid=app.pid, cycle=cycle, phase=phase, seconds=seconds,
                                  status=text(status), **entry)), flush=True)

        def scan_ready():
            return enabled(scan) and text(scan) in ("Scan", "Refresh", "Rescan")

        def run_scan(root, cancel=False):
            buffer = C.create_unicode_buffer(root)
            message(path, 0xC, 0, C.addressof(buffer))
            # An empty path keeps the button disabled.
            wait(scan_ready, f"scan button enabled for {root}", 8)
            started = monotonic()
            checked(post(window, 0x111, 102, scan))
            wait(lambda: enabled(scan) and text(scan) == "Stop", f"scan started for {root}", 8)
            if cancel:
                # Let the worker enter the actual scan, then measure the Stop response.
                sleep(0.5)
                assert enabled(scan) and text(scan) == "Stop", text(status)
                started = monotonic()
                checked(post(window, 0x111, 102, scan))
            wait(scan_ready, f"scan ended for {root}")
            elapsed = monotonic() - started
            expected = "Stopped" if cancel else " files"
            assert expected in text(status) and text(path) == root, (root, text(status))
            sleep(1)
            return elapsed

        record(0, "started")
        for cycle in range(1, rounds + 1):
            record(cycle, "C-ready", run_scan("C:\\"))
            record(cycle, "D-cancelled", run_scan("D:\\", cancel=True))
            record(cycle, "D-ready", run_scan("D:\\"))
        record(rounds + 1, "C-ready", run_scan("C:\\"))
        checked(post(window, 0x10, 0, 0))
        assert app.wait(timeout=2) == 0
    finally:
        if app.poll() is None:
            if window:
                post(window, 0x10, 0, 0)
            try:
                app.wait(timeout=2)
            except subprocess.TimeoutExpired:
                app.kill()
                app.wait(timeout=5)
        if process_handle:
            close_handle(process_handle)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("executable", type=Path)
    parser.add_argument("--rounds", default=8, type=int)
    args = parser.parse_args()
    main(args.executable, args.rounds)
