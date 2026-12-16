"""Start the context menu helper with the interactive Explorer process token."""

from contextlib import contextmanager, ExitStack
import ctypes
from ctypes import wintypes
from hmac import compare_digest
import json
import os
from pathlib import Path
from secrets import token_bytes
from subprocess import list2cmdline
import sys
from threading import Event, Lock, Thread
from time import monotonic
from uuid import uuid4

from .shell_menu import OUT_POINTER, POINTER, _bind, _identity, is_ordinary_process


class StartupInfo(ctypes.Structure):
    _fields_ = [
        ("size", wintypes.DWORD), ("reserved", wintypes.LPWSTR), ("desktop", wintypes.LPWSTR),
        ("title", wintypes.LPWSTR), ("x", wintypes.DWORD), ("y", wintypes.DWORD),
        ("width", wintypes.DWORD), ("height", wintypes.DWORD), ("columns", wintypes.DWORD),
        ("rows", wintypes.DWORD), ("fill", wintypes.DWORD), ("flags", wintypes.DWORD),
        ("show", wintypes.WORD), ("reserved_size", wintypes.WORD), ("reserved_data", POINTER),
        ("stdin", wintypes.HANDLE), ("stdout", wintypes.HANDLE), ("stderr", wintypes.HANDLE),
    ]


class StartupInfoEx(ctypes.Structure):
    _fields_ = [("startup", StartupInfo), ("attributes", POINTER)]


class ProcessInfo(ctypes.Structure):
    _fields_ = [("process", wintypes.HANDLE), ("thread", wintypes.HANDLE),
                ("process_id", wintypes.DWORD), ("thread_id", wintypes.DWORD)]


HELPER = Path(__file__).with_name("shell_menu_helper.py").resolve()
CHANGED = 10
REPORTED_ERROR = 11
REFUSED_ELEVATION = 12
ACCESS_DENIED = 13
MISSING_ITEM = 14
OWNER_CLASS = "STATIC"
MAX_MESSAGE = 256 * 1024
STARTUP_SECONDS = 8


def menu_window_title(source, request):
    return f"FileHarbor context menu {source} {request}"


def send_message(connection, message):
    connection.send_bytes(json.dumps(message).encode("utf-8"))


def read_message(connection):
    return json.loads(connection.recv_bytes(MAX_MESSAGE))


@contextmanager
def _explorer_environment(process, close):
    security = ctypes.WinDLL("advapi32", use_last_error=True)
    profiles = ctypes.WinDLL("userenv", use_last_error=True)
    open_token = _bind(security, "OpenProcessToken", wintypes.BOOL, wintypes.HANDLE, wintypes.DWORD, OUT_POINTER)
    create = _bind(profiles, "CreateEnvironmentBlock", wintypes.BOOL, OUT_POINTER, wintypes.HANDLE, wintypes.BOOL)
    destroy = _bind(profiles, "DestroyEnvironmentBlock", wintypes.BOOL, POINTER)
    token, environment = POINTER(), POINTER()
    if not open_token(process, 0x0002 | 0x0008, ctypes.byref(token)):  # TOKEN_DUPLICATE | TOKEN_QUERY
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        if not create(ctypes.byref(environment), token, False):
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            yield environment
        finally:
            destroy(environment)
    finally:
        close(token)


def _start_as_explorer(arguments):
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    user = ctypes.WinDLL("user32", use_last_error=True)
    shell_window = _bind(user, "GetShellWindow", wintypes.HWND)
    window_pid = _bind(user, "GetWindowThreadProcessId", wintypes.DWORD, wintypes.HWND, ctypes.POINTER(wintypes.DWORD))
    open_process = _bind(kernel, "OpenProcess", wintypes.HANDLE, wintypes.DWORD, wintypes.BOOL, wintypes.DWORD)
    close = _bind(kernel, "CloseHandle", wintypes.BOOL, wintypes.HANDLE)
    initialize = _bind(kernel, "InitializeProcThreadAttributeList", wintypes.BOOL, POINTER, wintypes.DWORD,
                       wintypes.DWORD, ctypes.POINTER(ctypes.c_size_t))
    update = _bind(kernel, "UpdateProcThreadAttribute", wintypes.BOOL, POINTER, wintypes.DWORD,
                   ctypes.c_size_t, POINTER, ctypes.c_size_t, POINTER, POINTER)
    delete = _bind(kernel, "DeleteProcThreadAttributeList", None, POINTER)
    create = _bind(kernel, "CreateProcessW", wintypes.BOOL, wintypes.LPCWSTR, wintypes.LPWSTR, POINTER,
                   POINTER, wintypes.BOOL, wintypes.DWORD, POINTER, wintypes.LPCWSTR,
                   ctypes.POINTER(StartupInfoEx), ctypes.POINTER(ProcessInfo))
    resume = _bind(kernel, "ResumeThread", wintypes.DWORD, wintypes.HANDLE)
    terminate = _bind(kernel, "TerminateProcess", wintypes.BOOL, wintypes.HANDLE, wintypes.UINT)

    desktop, pid = shell_window(), wintypes.DWORD()
    if not desktop or not window_pid(desktop, ctypes.byref(pid)):
        raise OSError("Windows Explorer is not running on this desktop")
    with ExitStack() as resources:
        # Windows inherits the specified parent's token with this attribute.
        # Only the interactive shell is eligible, and its token must be ordinary.
        parent = open_process(0x0080 | 0x1000, False, pid.value)  # CREATE_PROCESS | QUERY_LIMITED_INFORMATION
        if not parent:
            raise ctypes.WinError(ctypes.get_last_error())
        resources.callback(close, parent)
        if not is_ordinary_process(parent):
            raise OSError("Windows Explorer is running with elevated rights")
        environment = resources.enter_context(_explorer_environment(parent, close))

        size = ctypes.c_size_t()
        initialize(None, 1, 0, ctypes.byref(size))
        if not size.value:
            raise ctypes.WinError(ctypes.get_last_error())
        attribute_storage = ctypes.create_string_buffer(size.value)
        if not initialize(attribute_storage, 1, 0, ctypes.byref(size)):
            raise ctypes.WinError(ctypes.get_last_error())
        resources.callback(delete, attribute_storage)
        parent_handle = wintypes.HANDLE(parent)
        if not update(attribute_storage, 0, 0x00020000, ctypes.byref(parent_handle),
                      ctypes.sizeof(parent_handle), None, None):  # PROC_THREAD_ATTRIBUTE_PARENT_PROCESS
            raise ctypes.WinError(ctypes.get_last_error())

        executable = sys.executable
        command = ctypes.create_unicode_buffer(list2cmdline([executable, "-I", "-B", str(HELPER), *arguments]))
        startup, child = StartupInfoEx(), ProcessInfo()
        startup.startup.size = ctypes.sizeof(startup)
        startup.attributes = ctypes.addressof(attribute_storage)
        # No inherited handles. Verify the launcher token before any code runs.
        flags = 0x00080000 | 0x08000000 | 0x00000400 | 0x00000004
        if not create(executable, command, None, None, False, flags, environment, str(HELPER.parent.parent),
                      ctypes.byref(startup), ctypes.byref(child)):
            raise ctypes.WinError(ctypes.get_last_error())
        resources.callback(close, child.thread)
        try:
            if not is_ordinary_process(child.process):
                raise OSError("The context menu helper received an elevated token")
            if resume(child.thread) == 0xFFFFFFFF:
                raise ctypes.WinError(ctypes.get_last_error())
        except OSError:
            terminate(child.process, REFUSED_ELEVATION)
            close(child.process)
            raise
        return child.process


class OrdinaryMenuHost:
    """One ordinary Shell STA per FileHarbor window."""

    def __init__(self):
        self._lock = Lock()
        self._ready = Event()
        self._closed = Event()
        self._starting = False
        self._session = None
        self._error = None

    def warm_up(self):
        with self._lock:
            if self._closed.is_set() or self._starting or self._session is not None:
                return
            self._starting = True
            self._error = None
            self._ready.clear()
        Thread(target=self._connect, name="fileharbor-shell-start", daemon=True).start()

    def _connect(self):
        import _winapi
        from multiprocessing.connection import PipeConnection

        kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        close = _bind(kernel, "CloseHandle", wintypes.BOOL, wintypes.HANDLE)
        terminate = _bind(kernel, "TerminateProcess", wintypes.BOOL, wintypes.HANDLE, wintypes.UINT)
        wait = _bind(kernel, "WaitForSingleObject", wintypes.DWORD, wintypes.HANDLE, wintypes.DWORD)
        server_pid = _bind(kernel, "GetNamedPipeServerProcessId", wintypes.BOOL,
                           wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD))
        open_process = _bind(kernel, "OpenProcess", wintypes.HANDLE, wintypes.DWORD, wintypes.BOOL, wintypes.DWORD)
        launcher = process = connection = None
        error = None
        try:
            address = rf"\\.\pipe\FileHarbor-{uuid4().hex}"
            key = token_bytes(32)
            launcher = _start_as_explorer([address, key.hex(), str(os.getpid())])
            deadline = monotonic() + STARTUP_SECONDS
            while not self._closed.is_set():
                if wait(launcher, 0) != 258:  # WAIT_TIMEOUT
                    raise OSError("The ordinary context menu helper exited during startup")
                try:
                    _winapi.WaitNamedPipe(address, 50)
                    descriptor = _winapi.CreateFile(
                        address, _winapi.GENERIC_READ | _winapi.GENERIC_WRITE, 0, _winapi.NULL,
                        _winapi.OPEN_EXISTING, _winapi.FILE_FLAG_OVERLAPPED, _winapi.NULL,
                    )
                except OSError as failure:
                    if failure.winerror not in (2, 121, 231):  # missing, timed out, or busy
                        raise
                    if monotonic() >= deadline:
                        raise OSError("The ordinary context menu helper did not start in time") from failure
                    self._closed.wait(0.025)
                    continue
                try:
                    _winapi.SetNamedPipeHandleState(descriptor, _winapi.PIPE_READMODE_MESSAGE, None, None)
                except OSError:
                    _winapi.CloseHandle(descriptor)
                    raise
                connection = PipeConnection(descriptor)
                pid = wintypes.DWORD()
                if not server_pid(connection.fileno(), ctypes.byref(pid)):
                    raise ctypes.WinError(ctypes.get_last_error())
                # The venv launcher and actual pipe server can have different PIDs.
                process = open_process(0x0001 | 0x1000, False, pid.value)
                if not process:
                    raise ctypes.WinError(ctypes.get_last_error())
                if not is_ordinary_process(process):
                    raise OSError("The context menu helper received an elevated token")
                while not self._closed.is_set():
                    remaining = deadline - monotonic()
                    if remaining <= 0:
                        raise OSError("The ordinary context menu helper did not authenticate in time")
                    if connection.poll(min(0.1, remaining)):
                        if not compare_digest(connection.recv_bytes(len(key)), key):
                            raise OSError("The ordinary context menu helper did not authenticate")
                        break
                with self._lock:
                    if not self._closed.is_set():
                        self._session = (connection, process, pid.value)
                        connection = process = None
                break
        except Exception as failure:
            error = failure
        finally:
            with self._lock:
                live = self._session is not None
                self._error = error
                self._starting = False
                self._ready.set()
            if connection is not None:
                connection.close()
            if process:
                if wait(process, 100) == 258:
                    terminate(process, 0)
                close(process)
            if launcher:
                if not live and wait(launcher, 100) == 258:
                    terminate(launcher, 0)
                close(launcher)

    def _disconnect(self):
        with self._lock:
            session, self._session = self._session, None
        if session is not None:
            connection, process, _ = session
            kernel = ctypes.WinDLL("kernel32", use_last_error=True)
            terminate = _bind(kernel, "TerminateProcess", wintypes.BOOL, wintypes.HANDLE, wintypes.UINT)
            close = _bind(kernel, "CloseHandle", wintypes.BOOL, wintypes.HANDLE)
            wait = _bind(kernel, "WaitForSingleObject", wintypes.DWORD, wintypes.HANDLE, wintypes.DWORD)
            try:
                connection.close()
            finally:
                if wait(process, 100) == 258:
                    terminate(process, 0)
                close(process)

    def close(self):
        self._closed.set()
        self._ready.set()
        self._disconnect()

    def request(self, arguments):
        self.warm_up()
        if not self._ready.wait(STARTUP_SECONDS + 1):
            raise OSError("The ordinary context menu helper did not start in time")
        with self._lock:
            session, error = self._session, self._error
        if session is None:
            raise OSError(str(error) if error else "The ordinary context menu helper is unavailable")
        connection, _, helper_pid = session
        user = ctypes.WinDLL("user32", use_last_error=True)
        window_pid = _bind(user, "GetWindowThreadProcessId", wintypes.DWORD,
                           wintypes.HWND, ctypes.POINTER(wintypes.DWORD))
        allow_foreground = _bind(user, "AllowSetForegroundWindow", wintypes.BOOL, wintypes.DWORD)
        try:
            send_message(connection, arguments)
            message = read_message(connection)
            if "owner" in message:
                pid = wintypes.DWORD()
                if not window_pid(message["owner"], ctypes.byref(pid)) or pid.value != helper_pid:
                    raise OSError("The ordinary menu helper returned an invalid window")
                allow_foreground(helper_pid)
                send_message(connection, "show")
                message = read_message(connection)
            result = message["result"]
        except (EOFError, OSError, TypeError, ValueError, KeyError) as failure:
            self._disconnect()
            raise OSError("The ordinary context menu helper disconnected. Open the menu again.") from failure
        if result == REPORTED_ERROR:
            raise OSError(message["message"])
        return result


def show_ordinary_context_menu(host, window, path, directory, x, y, extended, validate):
    from System import Action
    from System.Drawing import Point

    native = window.native
    anchor = []

    def locate():
        point = native.webview.PointToScreen(Point(x, y))
        anchor.extend((native.Handle.ToInt64(), point.X, point.Y))

    native.Invoke(Action(locate))
    validate()
    identity = _identity(path)
    request = uuid4().hex
    arguments = [request, *map(str, (*anchor, os.getpid(), int(directory), int(extended), *identity)), path]
    try:
        result = host.request(arguments)
    except OSError as error:
        raise OSError(f"Could not open the Windows menu with ordinary rights: {error}") from error
    if result in (0, REPORTED_ERROR):
        return None
    if result == CHANGED:
        return "changed"
    if result == REFUSED_ELEVATION:
        raise OSError("Windows could not start the context menu helper with ordinary rights")
    if result == ACCESS_DENIED:
        raise PermissionError("The ordinary Windows session could not access the selected item. Check file permissions or sharing.")
    if result == MISSING_ITEM:
        raise FileNotFoundError("The selected item is no longer available to the ordinary Windows session")
    raise OSError(f"The Windows context menu helper exited unexpectedly (code {result})")
