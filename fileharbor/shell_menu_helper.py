"""Serve FileHarbor context menus on one ordinary Windows Shell STA."""

from contextlib import contextmanager
import ctypes
from ctypes import wintypes
from multiprocessing.connection import Listener
import os
from pathlib import Path
import sys
from threading import Event, Thread
from types import SimpleNamespace

# The launcher uses isolated Python. Import only the application beside this entry point.
if __package__ in (None, ""):
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from fileharbor.explorer import show_in_explorer
from fileharbor.ordinary_menu import (
    ACCESS_DENIED, CHANGED, MISSING_ITEM, OWNER_CLASS, REFUSED_ELEVATION,
    REPORTED_ERROR, menu_window_title, read_message, send_message,
)
from fileharbor.shell_menu import (
    HRESULT, POINTER, _bind, _check, _identity, _parse_item, _rename_dialog, _show_on_sta, native_context_available,
)


class SourceClosed(Exception):
    pass


@contextmanager
def _menu_owner(source_window, request, x, y, announce_owner):
    user = ctypes.WinDLL("user32", use_last_error=True)
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    create = _bind(user, "CreateWindowExW", wintypes.HWND, wintypes.DWORD, wintypes.LPCWSTR,
                   wintypes.LPCWSTR, wintypes.DWORD, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int,
                   wintypes.HWND, wintypes.HMENU, wintypes.HINSTANCE, POINTER)
    destroy = _bind(user, "DestroyWindow", wintypes.BOOL, wintypes.HWND)
    module = _bind(kernel, "GetModuleHandleW", wintypes.HINSTANCE, wintypes.LPCWSTR)
    foreground = _bind(user, "SetForegroundWindow", wintypes.BOOL, wintypes.HWND)
    foreground_window = _bind(user, "GetForegroundWindow", wintypes.HWND)
    show = _bind(user, "ShowWindow", wintypes.BOOL, wintypes.HWND, ctypes.c_int)
    post = _bind(user, "PostMessageW", wintypes.BOOL, wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM)
    get_dpi = _bind(user, "GetWindowDpiAwarenessContext", POINTER, wintypes.HWND)
    set_dpi = _bind(user, "SetThreadDpiAwarenessContext", POINTER, POINTER)
    previous_dpi = set_dpi(get_dpi(source_window))
    try:
        # A visible, one-pixel tool window owns the native menu and receives its messages.
        owner = create(0x00000080, OWNER_CLASS, menu_window_title(source_window, request), 0x80000000,
                       x, y, 1, 1, None, None, module(None), None)
        if not owner:
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            announce_owner(owner)
            show(owner, 5)  # SW_SHOW
            if not foreground(owner) and foreground_window() != owner:
                raise OSError("Windows could not focus the context menu. Click FileHarbor and try again.")
            yield owner
        finally:
            post(owner, 0, 0, 0)  # WM_NULL after tracking a popup on a foreground window.
            destroy(owner)
    finally:
        if previous_dpi:
            set_dpi(previous_dpi)


def _ask_name(owner, current):
    import clr

    clr.AddReference("System.Windows.Forms")
    clr.AddReference("System.Drawing")
    from System import IntPtr
    from System.Windows.Forms import NativeWindow

    window = NativeWindow()
    window.AssignHandle(IntPtr(owner))
    try:
        return _rename_dialog(window, current)
    finally:
        window.ReleaseHandle()


@contextmanager
def _ole_apartment():
    ole = ctypes.WinDLL("ole32", use_last_error=True)
    initialize = _bind(ole, "OleInitialize", HRESULT, POINTER)
    uninitialize = _bind(ole, "OleUninitialize", None)
    _check(initialize(None), "Could not initialize the Windows Shell")
    try:
        yield
    finally:
        uninitialize()


def run_menu(arguments, announce_owner):
    if not native_context_available():
        return REFUSED_ELEVATION
    request, source, x, y, source_pid, directory, extended, device, inode, created, path = arguments
    source, x, y, source_pid = map(int, (source, x, y, source_pid))
    identity = tuple(map(int, (device, inode, created)))
    if not os.path.isabs(path) or directory not in ("0", "1") or extended not in ("0", "1"):
        raise ValueError("Invalid scanned item")
    directory, extended = directory == "1", extended == "1"
    user = ctypes.WinDLL("user32", use_last_error=True)
    window_pid = _bind(user, "GetWindowThreadProcessId", wintypes.DWORD, wintypes.HWND, ctypes.POINTER(wintypes.DWORD))

    def validate():
        pid = wintypes.DWORD()
        if not window_pid(source, ctypes.byref(pid)) or pid.value != source_pid:
            raise SourceClosed

    validate()
    if _identity(path) != identity:
        raise OSError("The item has changed. Refresh the scan before using its menu.")
    with _parse_item(path) as item, _menu_owner(source, request, x, y, announce_owner) as owner:
        result = _show_on_sta(owner, item, path, directory, SimpleNamespace(X=x, Y=y), extended,
                              validate, identity, lambda name: _ask_name(owner, name), preserve_clipboard=True)
        if result == "explorer":
            validate()
            if _identity(path) != identity:
                raise OSError("The item has changed. Refresh the scan before using its menu.")
            show_in_explorer(path, directory)
        return CHANGED if result == "changed" else 0


def handle_request(arguments, announce_owner):
    try:
        return {"result": run_menu(arguments, announce_owner)}
    except SourceClosed:
        return {"result": 0}
    except PermissionError:
        return {"result": ACCESS_DENIED}
    except FileNotFoundError:
        return {"result": MISSING_ITEM}
    except (OSError, ValueError) as error:
        return {"result": REPORTED_ERROR, "message": str(error)}


def main(arguments):
    if not native_context_available():
        return REFUSED_ELEVATION
    address, key, caller_pid = arguments
    user = ctypes.WinDLL("user32", use_last_error=True)
    message_pointer = ctypes.POINTER(wintypes.MSG)
    next_message = _bind(user, "PeekMessageW", wintypes.BOOL,
                         message_pointer, wintypes.HWND, wintypes.UINT, wintypes.UINT, wintypes.UINT)
    translate = _bind(user, "TranslateMessage", wintypes.BOOL, message_pointer)
    dispatch = _bind(user, "DispatchMessageW", ctypes.c_ssize_t, message_pointer)
    message = wintypes.MSG()
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    client_pid = _bind(kernel, "GetNamedPipeClientProcessId", wintypes.BOOL,
                       wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD))
    connected = Event()

    def expire_unclaimed_helper():
        # A venv launcher can exit before its separately started server. Bound
        # the latter's wait even if FileHarbor closes before opening the pipe.
        if not connected.wait(9):
            os._exit(0)

    Thread(target=expire_unclaimed_helper, name="fileharbor-shell-start-timeout", daemon=True).start()
    try:
        with _ole_apartment(), Listener(address, family="AF_PIPE") as listener:
            with listener.accept() as connection:
                pid = wintypes.DWORD()
                if not client_pid(connection.fileno(), ctypes.byref(pid)) or pid.value != int(caller_pid):
                    return REFUSED_ELEVATION
                # The worker is dedicated to this FileHarbor window.
                listener.close()
                connection.send_bytes(bytes.fromhex(key))
                connected.set()

                def announce(owner):
                    send_message(connection, {"owner": owner})
                    if read_message(connection) != "show":
                        raise ValueError("FileHarbor did not grant menu focus")

                while True:
                    if connection.poll(0.05):
                        request = read_message(connection)
                        send_message(connection, handle_request(request, announce))
                    # Keep this STA responsive to Shell and clipboard messages while idle.
                    while next_message(ctypes.byref(message), None, 0, 0, 1):  # PM_REMOVE
                        if message.message == 0x0012:  # WM_QUIT
                            return 0
                        translate(ctypes.byref(message))
                        dispatch(ctypes.byref(message))
    except (EOFError, BrokenPipeError):
        return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
