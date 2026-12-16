"""Host the Windows Shell's item menu on the WinForms STA."""

from contextlib import contextmanager, ExitStack
import ctypes
from ctypes import wintypes
import os
from uuid import UUID


POINTER = ctypes.c_void_p
OUT_POINTER = ctypes.POINTER(POINTER)
HRESULT = ctypes.c_long
LRESULT = ctypes.c_ssize_t
UINT_PTR = ctypes.c_size_t
IID_SHELL_FOLDER = UUID("000214E6-0000-0000-C000-000000000046").bytes_le
IID_CONTEXT_MENU = UUID("000214E4-0000-0000-C000-000000000046").bytes_le
IID_CONTEXT_MENU2 = UUID("000214F4-0000-0000-C000-000000000046").bytes_le
IID_CONTEXT_MENU3 = UUID("BCFCE0A0-EC17-11D0-8D10-00A0C90F2719").bytes_le

FIRST_COMMAND = 1
LAST_COMMAND = 0x7FFF
EXPLORER_COMMAND = LAST_COMMAND + 1
CMF_CANRENAME = 0x10
CMF_ITEMMENU = 0x80
CMF_EXTENDEDVERBS = 0x100
CMIC_MASK_NOASYNC = 0x100
CMIC_MASK_UNICODE = 0x4000
CMIC_MASK_PTINVOKE = 0x20000000
TPM_RETURNCMD = 0x100
TPM_RIGHTBUTTON = 2
WM_DRAWITEM = 0x2B
WM_MEASUREITEM = 0x2C
WM_INITMENUPOPUP = 0x117
WM_MENUCHAR = 0x120


class CommandInfo(ctypes.Structure):
    _fields_ = [
        ("size", wintypes.DWORD), ("mask", wintypes.DWORD), ("owner", wintypes.HWND),
        ("verb", POINTER), ("parameters", POINTER), ("directory", POINTER),
        ("show", ctypes.c_int), ("hotkey", wintypes.DWORD), ("icon", wintypes.HANDLE),
        ("title", POINTER), ("verb_w", POINTER), ("parameters_w", POINTER),
        ("directory_w", wintypes.LPCWSTR), ("title_w", POINTER), ("point", wintypes.POINT),
    ]


def _bind(library, name, result, *parameters):
    function = getattr(library, name)
    function.restype = result
    function.argtypes = parameters
    return function


def _method(interface, index, result, *parameters):
    table = ctypes.cast(interface, ctypes.POINTER(ctypes.POINTER(POINTER))).contents
    return ctypes.WINFUNCTYPE(result, POINTER, *parameters)(table[index])


def _check(result, message):
    if result < 0:
        raise OSError(f"{message} (0x{result & 0xFFFFFFFF:08X})")
    return result


def _release(interface):
    _method(interface, 2, wintypes.ULONG)(interface)  # IUnknown::Release


def _query(interface, iid):
    result = POINTER()
    status = _method(interface, 0, HRESULT, POINTER, OUT_POINTER)(interface, iid, ctypes.byref(result))
    return result if status == 0 and result else None


def native_context_available():
    if os.name != "nt":
        return False
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    current_process = _bind(kernel, "GetCurrentProcess", wintypes.HANDLE)
    try:
        return is_ordinary_process(current_process())
    except OSError:
        return False


def is_ordinary_process(process):
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    security = ctypes.WinDLL("advapi32", use_last_error=True)
    close = _bind(kernel, "CloseHandle", wintypes.BOOL, wintypes.HANDLE)
    open_token = _bind(security, "OpenProcessToken", wintypes.BOOL, wintypes.HANDLE,
                       wintypes.DWORD, OUT_POINTER)
    get_token = _bind(security, "GetTokenInformation", wintypes.BOOL,
                      wintypes.HANDLE, ctypes.c_int, POINTER, wintypes.DWORD, ctypes.POINTER(wintypes.DWORD))
    token = POINTER()
    if not open_token(process, 0x0008, ctypes.byref(token)):  # TOKEN_QUERY
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        elevated, size = wintypes.DWORD(), wintypes.DWORD()
        if not get_token(token, 20, ctypes.byref(elevated), ctypes.sizeof(elevated), ctypes.byref(size)):
            raise ctypes.WinError(ctypes.get_last_error())
        return not elevated.value  # TokenElevation
    finally:
        close(token)


@contextmanager
def _parse_item(path):
    # The bridge worker parses before calling into the GUI thread. The PIDL is
    # allocated data; all menu and folder COM interfaces stay on the GUI STA.
    ole = ctypes.WinDLL("ole32", use_last_error=True)
    shell = ctypes.WinDLL("shell32", use_last_error=True)
    initialize = _bind(ole, "CoInitializeEx", HRESULT, POINTER, wintypes.DWORD)
    uninitialize = _bind(ole, "CoUninitialize", None)
    free = _bind(ole, "CoTaskMemFree", None, POINTER)
    parse = _bind(shell, "SHParseDisplayName", HRESULT, wintypes.LPCWSTR, POINTER,
                  OUT_POINTER, wintypes.ULONG, POINTER)
    _check(initialize(None, 2), "Could not initialize the Windows Shell")
    item = POINTER()
    try:
        _check(parse(path, None, ctypes.byref(item), 0, None), "Windows could not resolve the selected item")
        yield item
    finally:
        free(item)
        uninitialize()


def _track_menu(menu, context, owner, point):
    controls = ctypes.WinDLL("comctl32", use_last_error=True)
    user = ctypes.WinDLL("user32", use_last_error=True)
    callback_type = ctypes.WINFUNCTYPE(
        LRESULT, wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM, UINT_PTR, UINT_PTR,
    )
    install = _bind(controls, "SetWindowSubclass", wintypes.BOOL,
                    wintypes.HWND, callback_type, UINT_PTR, UINT_PTR)
    remove = _bind(controls, "RemoveWindowSubclass", wintypes.BOOL, wintypes.HWND, callback_type, UINT_PTR)
    forward = _bind(controls, "DefSubclassProc", LRESULT,
                    wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM)
    track = _bind(user, "TrackPopupMenuEx", wintypes.UINT,
                  wintypes.HMENU, wintypes.UINT, ctypes.c_int, ctypes.c_int, wintypes.HWND, POINTER)

    with ExitStack() as resources:
        context3 = _query(context, IID_CONTEXT_MENU3)
        handler = context3 or _query(context, IID_CONTEXT_MENU2)
        if handler is None:
            return track(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, point.X, point.Y, owner, None)
        resources.callback(_release, handler)
        handle_menu_msg = _method(handler, 6, HRESULT, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM)
        handle_menu_msg2 = (_method(handler, 7, HRESULT, wintypes.UINT, wintypes.WPARAM,
                                    wintypes.LPARAM, ctypes.POINTER(LRESULT)) if context3 else None)

        @callback_type
        def menu_messages(hwnd, message, wparam, lparam, _id, _data):
            if message == WM_INITMENUPOPUP or (message in (WM_DRAWITEM, WM_MEASUREITEM) and wparam == 0):
                if handle_menu_msg(handler, message, wparam, lparam) == 0:
                    return 0
            elif message == WM_MENUCHAR and handle_menu_msg2 is not None:
                value = LRESULT()
                if handle_menu_msg2(handler, message, wparam, lparam, ctypes.byref(value)) == 0:
                    return value.value
            return forward(hwnd, message, wparam, lparam)

        if not install(owner, menu_messages, 1, 0):
            raise ctypes.WinError(ctypes.get_last_error())
        resources.callback(remove, owner, menu_messages, 1)
        return track(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, point.X, point.Y, owner, None)


def _verb_name(context, offset):
    get_name = _method(context, 5, HRESULT, UINT_PTR, wintypes.UINT, POINTER, POINTER, wintypes.UINT)
    name = ctypes.create_unicode_buffer(128)
    if get_name(context, offset, 4, None, name, len(name)) == 0 and name.value:
        return name.value.casefold()
    narrow_name = ctypes.create_string_buffer(128)
    if get_name(context, offset, 0, None, narrow_name, len(narrow_name)) == 0:
        return narrow_name.value.decode("ascii", errors="replace").casefold()
    return ""


def _rename_dialog(window, current):
    from System.Drawing import Point, Size  # type: ignore[import-not-found]
    from System.Windows.Forms import Button, DialogResult, Form, FormBorderStyle, FormStartPosition, TextBox

    dialog = Form()
    try:
        dialog.Text = "Rename"
        dialog.StartPosition = FormStartPosition.CenterParent
        dialog.FormBorderStyle = FormBorderStyle.FixedDialog
        dialog.ShowInTaskbar = False
        dialog.MinimizeBox = dialog.MaximizeBox = False
        dialog.ClientSize = Size(400, 80)
        name, accept, cancel = TextBox(), Button(), Button()
        name.Text, name.Location, name.Width = current, Point(12, 12), 376
        accept.Text, accept.Location, accept.DialogResult = "OK", Point(232, 44), DialogResult.OK
        cancel.Text, cancel.Location, cancel.DialogResult = "Cancel", Point(313, 44), DialogResult.Cancel
        for control in (name, accept, cancel):
            dialog.Controls.Add(control)
        dialog.AcceptButton, dialog.CancelButton = accept, cancel
        name.SelectAll()
        return str(name.Text) if dialog.ShowDialog(window) == DialogResult.OK else None
    finally:
        dialog.Dispose()


def _identity(path):
    data = os.lstat(path)
    if os.name == "nt" and not data.st_ino:
        raise PermissionError("Windows could not verify the selected item. Check file permissions or sharing.")
    return data.st_dev, data.st_ino, data.st_ctime_ns


def _show_on_sta(owner, item, path, directory, point, extended, validate, original_identity, ask_name, *, preserve_clipboard=False):
    shell = ctypes.WinDLL("shell32", use_last_error=True)
    user = ctypes.WinDLL("user32", use_last_error=True)
    bind_parent = _bind(shell, "SHBindToParent", HRESULT, POINTER, POINTER, OUT_POINTER, OUT_POINTER)
    create_menu = _bind(user, "CreatePopupMenu", wintypes.HMENU)
    destroy_menu = _bind(user, "DestroyMenu", wintypes.BOOL, wintypes.HMENU)
    insert = _bind(user, "InsertMenuW", wintypes.BOOL,
                   wintypes.HMENU, wintypes.UINT, wintypes.UINT, UINT_PTR, wintypes.LPCWSTR)

    def check_target():
        validate()
        if _identity(path) != original_identity:
            raise OSError("The item has changed. Refresh the scan before using its menu.")

    check_target()
    with ExitStack() as resources:
        parent, child = POINTER(), POINTER()
        _check(bind_parent(item, IID_SHELL_FOLDER, ctypes.byref(parent), ctypes.byref(child)),
               "Windows could not open the item's parent")
        resources.callback(_release, parent)
        children = (POINTER * 1)(child)
        context = POINTER()
        get_ui_object = _method(parent, 10, HRESULT, wintypes.HWND, wintypes.UINT, POINTER,
                                POINTER, POINTER, OUT_POINTER)
        _check(get_ui_object(parent, owner, 1, children, IID_CONTEXT_MENU, None, ctypes.byref(context)),
               "Windows could not create the item's context menu")
        resources.callback(_release, context)
        menu = create_menu()
        if not menu:
            raise ctypes.WinError(ctypes.get_last_error())
        resources.callback(destroy_menu, menu)
        query_menu = _method(context, 3, HRESULT, wintypes.HMENU, wintypes.UINT,
                             wintypes.UINT, wintypes.UINT, wintypes.UINT)
        flags = CMF_CANRENAME | CMF_ITEMMENU | (CMF_EXTENDEDVERBS if extended else 0)
        count = _check(query_menu(context, menu, 0, FIRST_COMMAND, LAST_COMMAND, flags),
                       "Windows could not populate the item's context menu") & 0xFFFF
        if count and not insert(menu, 0, 0x400 | 0x800, 0, None):  # MF_BYPOSITION | MF_SEPARATOR
            raise ctypes.WinError(ctypes.get_last_error())
        if not insert(menu, 0, 0x400, EXPLORER_COMMAND, "Open folder in Explorer" if directory else "Show in Explorer"):
            raise ctypes.WinError(ctypes.get_last_error())

        command = _track_menu(menu, context, owner, point)
        if not command:
            return None
        check_target()
        if command == EXPLORER_COMMAND:
            return "explorer"
        if not FIRST_COMMAND <= command <= LAST_COMMAND:
            raise ValueError("Windows returned an invalid menu command")

        offset = command - FIRST_COMMAND
        verb = _verb_name(context, offset)
        if verb == "rename":
            current = os.path.basename(path)
            name = ask_name(current)
            if name is None or name == current:
                return None
            if not name or name in (".", "..") or any(char in '/\\:*?"<>|' or ord(char) < 32 for char in name):
                raise ValueError("Enter a valid file or folder name")
            check_target()
            rename = _method(parent, 12, HRESULT, wintypes.HWND, POINTER, wintypes.LPCWSTR, wintypes.UINT, OUT_POINTER)
            _check(rename(parent, owner, child, name, 0x8001, None), "Windows could not rename the item")
        else:
            info = CommandInfo()
            info.size = ctypes.sizeof(info)
            info.mask = CMIC_MASK_UNICODE | CMIC_MASK_PTINVOKE
            preserve_copy = preserve_clipboard and verb in {"copy", "cut"}
            if preserve_copy:
                info.mask |= CMIC_MASK_NOASYNC
            info.owner = owner
            info.verb = info.verb_w = offset
            info.directory_w = os.path.dirname(path)
            info.show = 1  # SW_SHOWNORMAL
            info.point = wintypes.POINT(point.X, point.Y)
            invoke = _method(context, 4, HRESULT, ctypes.POINTER(CommandInfo))
            check_target()
            _check(invoke(context, ctypes.byref(info)), "Windows could not run the selected command")
            if preserve_copy:
                clipboard_owner = _bind(user, "GetClipboardOwner", wintypes.HWND)()
                window_pid = _bind(user, "GetWindowThreadProcessId", wintypes.DWORD, wintypes.HWND,
                                   ctypes.POINTER(wintypes.DWORD))
                pid = wintypes.DWORD()
                if clipboard_owner and window_pid(clipboard_owner, ctypes.byref(pid)) and pid.value == os.getpid():
                    ole = ctypes.WinDLL("ole32", use_last_error=True)
                    flush = _bind(ole, "OleFlushClipboard", HRESULT)
                    _check(flush(), "Windows could not preserve the clipboard after closing the menu")
        return "changed" if verb in {"rename", "delete", "paste", "pastelink"} else None


def show_context_menu(window, path, directory, x, y, extended, validate):
    from System import Action
    from System.Drawing import Point

    original_identity = _identity(path)
    with _parse_item(path) as item:
        result = None
        failure = None

        def invoke():
            nonlocal result, failure
            try:
                native = window.native
                point = native.webview.PointToScreen(Point(x, y))
                result = _show_on_sta(native.Handle.ToInt64(), item, path, directory, point, extended,
                                      validate, original_identity, lambda name: _rename_dialog(native, name))
            except Exception as error:
                failure = error

        window.native.Invoke(Action(invoke))
        if failure is not None:
            raise failure
        return result
