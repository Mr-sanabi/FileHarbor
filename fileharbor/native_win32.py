"""Win32 bindings used by the standalone file tree."""

import ctypes as C
from ctypes import wintypes as W
import struct
from typing import NamedTuple
from uuid import UUID

from .shell_menu import HRESULT, LRESULT, OUT_POINTER, POINTER, UINT_PTR, _bind, _check, _method, _release

user = C.WinDLL("user32", use_last_error=True)
UpdateWindow = _bind(user, "UpdateWindow", W.BOOL, W.HWND)
gdi = C.WinDLL("gdi32", use_last_error=True)
kernel = C.WinDLL("kernel32", use_last_error=True)
controls = C.WinDLL("comctl32", use_last_error=True)
shell = C.WinDLL("shell32", use_last_error=True)
ole = C.WinDLL("ole32", use_last_error=True)
dwm = C.WinDLL("dwmapi", use_last_error=True)
theme = C.WinDLL("uxtheme", use_last_error=True)

WndProc = C.WINFUNCTYPE(LRESULT, W.HWND, W.UINT, W.WPARAM, W.LPARAM)
DialogProc = WndProc
SubclassProc = C.WINFUNCTYPE(LRESULT, W.HWND, W.UINT, W.WPARAM, W.LPARAM, UINT_PTR, UINT_PTR)


class ShellPoint(NamedTuple):
    """Screen coordinates in the shape used by the shared Shell menu."""

    X: int
    Y: int


class WindowClass(C.Structure):
    _fields_ = [
        ("style", W.UINT), ("proc", WndProc), ("class_extra", C.c_int),
        ("window_extra", C.c_int), ("instance", W.HINSTANCE), ("icon", W.HICON),
        ("cursor", W.HANDLE), ("background", W.HBRUSH),
        ("menu_name", W.LPCWSTR), ("class_name", W.LPCWSTR),
    ]


class CommonControls(C.Structure):
    _fields_ = [("size", W.DWORD), ("classes", W.DWORD)]


class MinMaxInfo(C.Structure):
    _fields_ = [("reserved", W.POINT), ("max_size", W.POINT), ("max_position", W.POINT),
                ("min_track_size", W.POINT), ("max_track_size", W.POINT)]


class Column(C.Structure):
    _fields_ = [("mask", W.UINT), ("format", C.c_int), ("width", C.c_int),
                ("text", W.LPWSTR), ("text_length", C.c_int), ("subitem", C.c_int)]


class ListItem(C.Structure):
    _fields_ = [
        ("mask", W.UINT), ("index", C.c_int), ("column", C.c_int),
        ("state", W.UINT), ("state_mask", W.UINT), ("text", POINTER),
        ("text_capacity", C.c_int), ("image", C.c_int), ("param", W.LPARAM),
    ]


class Notification(C.Structure):
    _fields_ = [("sender", W.HWND), ("control_id", UINT_PTR), ("code", C.c_int)]


class DisplayInfo(C.Structure):
    _fields_ = [("header", Notification), ("item", ListItem)]


class CustomDraw(C.Structure):
    _fields_ = [
        ("header", Notification), ("stage", W.DWORD), ("dc", W.HDC), ("rect", W.RECT),
        ("index", UINT_PTR), ("state", W.UINT), ("param", W.LPARAM),
    ]


class DrawItem(C.Structure):
    _fields_ = [
        ("kind", W.UINT), ("control_id", W.UINT), ("index", W.UINT),
        ("action", W.UINT), ("state", W.UINT), ("hwnd", W.HWND),
        ("dc", W.HDC), ("rect", W.RECT), ("data", UINT_PTR),
    ]


class Paint(C.Structure):
    _fields_ = [
        ("dc", W.HDC), ("erase", W.BOOL), ("rect", W.RECT),
        ("restore", W.BOOL), ("update", W.BOOL), ("reserved", W.BYTE * 32),
    ]


class ItemActivation(C.Structure):
    _fields_ = [
        ("header", Notification), ("index", C.c_int), ("column", C.c_int),
        ("new_state", W.UINT), ("old_state", W.UINT), ("changed", W.UINT),
        ("point", W.POINT), ("param", W.LPARAM), ("keys", W.UINT),
    ]


class HitTest(C.Structure):
    _fields_ = [("point", W.POINT), ("flags", W.UINT), ("index", C.c_int),
                ("column", C.c_int), ("group", C.c_int)]


class FileInfo(C.Structure):
    _fields_ = [("icon", W.HICON), ("index", C.c_int), ("attributes", W.DWORD),
                ("display_name", W.WCHAR * 260), ("type_name", W.WCHAR * 80)]


CreateWindow = _bind(user, "CreateWindowExW", W.HWND, W.DWORD, W.LPCWSTR, W.LPCWSTR, W.DWORD,
                     C.c_int, C.c_int, C.c_int, C.c_int, W.HWND, W.HMENU, W.HINSTANCE, POINTER)
RegisterClass = _bind(user, "RegisterClassW", W.ATOM, C.POINTER(WindowClass))
DefWindowProc = _bind(user, "DefWindowProcW", LRESULT, W.HWND, W.UINT, W.WPARAM, W.LPARAM)
SendMessage = _bind(user, "SendMessageW", LRESULT, W.HWND, W.UINT, W.WPARAM, W.LPARAM)
PostMessage = _bind(user, "PostMessageW", W.BOOL, W.HWND, W.UINT, W.WPARAM, W.LPARAM)
SetText = _bind(user, "SetWindowTextW", W.BOOL, W.HWND, W.LPCWSTR)
ShowWindow = _bind(user, "ShowWindow", W.BOOL, W.HWND, C.c_int)
DestroyWindow = _bind(user, "DestroyWindow", W.BOOL, W.HWND)
MoveWindow = _bind(user, "MoveWindow", W.BOOL, W.HWND, C.c_int, C.c_int, C.c_int, C.c_int, W.BOOL)
GetClientRect = _bind(user, "GetClientRect", W.BOOL, W.HWND, C.POINTER(W.RECT))
EnableWindow = _bind(user, "EnableWindow", W.BOOL, W.HWND, W.BOOL)
SetFocus = _bind(user, "SetFocus", W.HWND, W.HWND)
GetFocus = _bind(user, "GetFocus", W.HWND)
SetTimer = _bind(user, "SetTimer", UINT_PTR, W.HWND, UINT_PTR, W.UINT, POINTER)
GetMessage = _bind(user, "GetMessageW", W.BOOL, C.POINTER(W.MSG), W.HWND, W.UINT, W.UINT)
TranslateMessage = _bind(user, "TranslateMessage", W.BOOL, C.POINTER(W.MSG))
DispatchMessage = _bind(user, "DispatchMessageW", LRESULT, C.POINTER(W.MSG))
IsDialogMessage = _bind(user, "IsDialogMessageW", W.BOOL, W.HWND, C.POINTER(W.MSG))
PostQuitMessage = _bind(user, "PostQuitMessage", None, C.c_int)
MessageBox = _bind(user, "MessageBoxW", C.c_int, W.HWND, W.LPCWSTR, W.LPCWSTR, W.UINT)
LoadCursor = _bind(user, "LoadCursorW", W.HANDLE, W.HINSTANCE, POINTER)
LoadIcon = _bind(user, "LoadIconW", W.HICON, W.HINSTANCE, POINTER)
InvalidateRect = _bind(user, "InvalidateRect", W.BOOL, W.HWND, C.POINTER(W.RECT), W.BOOL)
BeginPaint = _bind(user, "BeginPaint", W.HDC, W.HWND, C.POINTER(Paint))
EndPaint = _bind(user, "EndPaint", W.BOOL, W.HWND, C.POINTER(Paint))
GetKeyState = _bind(user, "GetKeyState", W.SHORT, C.c_int)
ScreenToClient = _bind(user, "ScreenToClient", W.BOOL, W.HWND, C.POINTER(W.POINT))
ClientToScreen = _bind(user, "ClientToScreen", W.BOOL, W.HWND, C.POINTER(W.POINT))
GetSysColor = _bind(user, "GetSysColor", W.DWORD, C.c_int)
GetSysColorBrush = _bind(user, "GetSysColorBrush", W.HBRUSH, C.c_int)
FillRect = _bind(user, "FillRect", C.c_int, W.HDC, C.POINTER(W.RECT), W.HBRUSH)
FrameRect = _bind(user, "FrameRect", C.c_int, W.HDC, C.POINTER(W.RECT), W.HBRUSH)
DrawText = _bind(user, "DrawTextW", C.c_int, W.HDC, W.LPCWSTR, C.c_int, C.POINTER(W.RECT), W.UINT)
DrawFocusRect = _bind(user, "DrawFocusRect", W.BOOL, W.HDC, C.POINTER(W.RECT))
SetTextColor = _bind(gdi, "SetTextColor", W.DWORD, W.HDC, W.DWORD)
SetBkMode = _bind(gdi, "SetBkMode", C.c_int, W.HDC, C.c_int)
SelectObject = _bind(gdi, "SelectObject", W.HGDIOBJ, W.HDC, W.HGDIOBJ)
GetStockObject = _bind(gdi, "GetStockObject", W.HGDIOBJ, C.c_int)
CreateSolidBrush = _bind(gdi, "CreateSolidBrush", W.HBRUSH, W.DWORD)
DeleteObject = _bind(gdi, "DeleteObject", W.BOOL, W.HGDIOBJ)
GetModuleHandle = _bind(kernel, "GetModuleHandleW", W.HMODULE, W.LPCWSTR)
InitCommonControls = _bind(controls, "InitCommonControlsEx", W.BOOL, C.POINTER(CommonControls))
SetWindowSubclass = _bind(controls, "SetWindowSubclass", W.BOOL, W.HWND, SubclassProc, UINT_PTR, UINT_PTR)
RemoveWindowSubclass = _bind(controls, "RemoveWindowSubclass", W.BOOL, W.HWND, SubclassProc, UINT_PTR)
DefSubclassProc = _bind(controls, "DefSubclassProc", LRESULT, W.HWND, W.UINT, W.WPARAM, W.LPARAM)
ImageListDraw = _bind(controls, "ImageList_Draw", W.BOOL, W.HANDLE, C.c_int, W.HDC, C.c_int, C.c_int, W.UINT)
GetFileInfo = _bind(shell, "SHGetFileInfoW", UINT_PTR, W.LPCWSTR, W.DWORD,
                    C.POINTER(FileInfo), W.UINT, W.UINT)
OleInitialize = _bind(ole, "OleInitialize", HRESULT, POINTER)
OleUninitialize = _bind(ole, "OleUninitialize", None)
CoCreateInstance = _bind(ole, "CoCreateInstance", HRESULT, POINTER, POINTER, W.DWORD, POINTER, OUT_POINTER)
CoTaskMemFree = _bind(ole, "CoTaskMemFree", None, POINTER)
DialogBox = _bind(user, "DialogBoxIndirectParamW", C.c_ssize_t, W.HINSTANCE, POINTER, W.HWND, DialogProc, W.LPARAM)
EndDialog = _bind(user, "EndDialog", W.BOOL, W.HWND, C.c_ssize_t)
GetDlgItem = _bind(user, "GetDlgItem", W.HWND, W.HWND, C.c_int)
GetTextLength = _bind(user, "GetWindowTextLengthW", C.c_int, W.HWND)
GetText = _bind(user, "GetWindowTextW", C.c_int, W.HWND, W.LPWSTR, C.c_int)
SetWindowTheme = _bind(theme, "SetWindowTheme", HRESULT, W.HWND, W.LPCWSTR, W.LPCWSTR)
SetWindowAttribute = _bind(dwm, "DwmSetWindowAttribute", HRESULT, W.HWND, W.DWORD, POINTER, W.DWORD)


def set_frame_theme(hwnd, dark, caption, text):
    dark_mode = W.BOOL(dark)
    if SetWindowAttribute(hwnd, 20, C.byref(dark_mode), C.sizeof(dark_mode)) < 0:
        SetWindowAttribute(hwnd, 19, C.byref(dark_mode), C.sizeof(dark_mode))
    for attribute, color in ((35, caption), (36, text)):  # Caption and text colors on Windows 11
        value = W.DWORD(color if dark else 0xFFFFFFFF)  # DWMWA_COLOR_DEFAULT
        SetWindowAttribute(hwnd, attribute, C.byref(value), C.sizeof(value))


def create_window(kind, title, style, rect, parent=None, control_id=None, *, ex_style=0):
    hwnd = CreateWindow(ex_style, kind, title, style, *rect, parent, control_id, GetModuleHandle(None), None)
    if not hwnd:
        raise C.WinError(C.get_last_error())
    return hwnd


def choose_directory(owner):
    clsid = UUID("DC1C5A9C-E88A-4DDE-A5A1-60F82A20AEF7").bytes_le  # FileOpenDialog
    iid = UUID("D57C7288-D4AD-4768-BE02-9D969532D960").bytes_le  # IFileOpenDialog
    dialog = POINTER()
    _check(CoCreateInstance(clsid, None, 1, iid, C.byref(dialog)), "Could not open the folder picker")
    try:
        options = W.DWORD()
        _check(_method(dialog, 10, HRESULT, C.POINTER(W.DWORD))(dialog, C.byref(options)),
               "Could not read the folder picker options")
        flags = options.value | 0x20 | 0x40  # FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM
        _check(_method(dialog, 9, HRESULT, W.DWORD)(dialog, flags), "Could not configure the folder picker")
        result = _method(dialog, 3, HRESULT, W.HWND)(dialog, owner)
        if result & 0xFFFFFFFF == 0x800704C7:  # ERROR_CANCELLED
            return None
        _check(result, "Could not show the folder picker")
        item = POINTER()
        _check(_method(dialog, 20, HRESULT, OUT_POINTER)(dialog, C.byref(item)), "Could not get the folder")
        try:
            path = POINTER()
            _check(_method(item, 5, HRESULT, W.DWORD, OUT_POINTER)(item, 0x80058000, C.byref(path)),
                   "Could not get the folder path")  # SIGDN_FILESYSPATH
            try:
                return C.wstring_at(path)
            finally:
                CoTaskMemFree(path)
        finally:
            _release(item)
    finally:
        _release(dialog)


def rename_dialog(owner, current):
    def item(style, x, y, width, height, control_id, kind, title):
        while len(template) % 4:
            template.append(0)
        template.extend(struct.pack("<IIhhhhHHH", style, 0, x, y, width, height, control_id, 0xFFFF, kind))
        template.extend((title + "\0").encode("utf-16-le"))
        template.extend(b"\0\0")

    template = bytearray(struct.pack("<IIHhhhhHH", 0x80C808C0, 0, 3, 0, 0, 246, 64, 0, 0))
    template.extend("Rename\0".encode("utf-16-le"))
    template.extend(struct.pack("<H", 9))
    template.extend("Segoe UI\0".encode("utf-16-le"))
    item(0x50810080, 8, 8, 230, 15, 100, 0x81, "")
    item(0x50010001, 130, 38, 51, 15, 1, 0x80, "OK")
    item(0x50010000, 187, 38, 51, 15, 2, 0x80, "Cancel")
    name = None

    @DialogProc
    def handler(hwnd, message, wparam, _lparam):
        nonlocal name
        if message == 0x110:  # WM_INITDIALOG
            field = GetDlgItem(hwnd, 100)
            SetText(field, current)
            SendMessage(field, 0xB1, 0, -1)  # EM_SETSEL
            return 1
        if message == 0x111 and (command := wparam & 0xFFFF) in (1, 2):
            if command == 1:
                field = GetDlgItem(hwnd, 100)
                buffer = C.create_unicode_buffer(GetTextLength(field) + 1)
                GetText(field, buffer, len(buffer))
                name = buffer.value
            EndDialog(hwnd, command)
            return 1
        return 0

    buffer = C.create_string_buffer(bytes(template))
    if DialogBox(GetModuleHandle(None), buffer, owner, handler, 0) == -1:
        raise C.WinError(C.get_last_error())
    return name
