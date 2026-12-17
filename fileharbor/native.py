"""Standalone Win32 file analyzer. Run with python -m fileharbor.native."""

import argparse
import ctypes as C
from ctypes import wintypes as W
from dataclasses import dataclass
import os
from time import monotonic
import traceback

from .benchmark_events import BenchmarkEvents
from .ntfs_scanner import MFT_READERS
from .tree_session import PAGE_LIMIT, TreeScanSession

if os.name == "nt":
    from . import native_win32 as win
    from .explorer import show_in_explorer
    from .shell_menu import _check, _identity, _parse_item, _show_on_sta, native_context_available


TITLE = "FileHarbor | Win32"
WINDOW_CLASS = "FileHarborNativeTree"
LVM = 0x1000
WM_APP_TOGGLE = 0x8001
WM_APP_KEY = 0x8002
SELECTED = 0x2
FOCUSED = 0x1
CHILD = 0x50000000  # WS_CHILD | WS_VISIBLE
TABSTOP = 0x10000
INDENT = 18
NAME_INSET = 8
COLUMN_TITLES = ("Name", "Size", "Allocated", "% of parent")

# Win32 COLORREF values are stored in BGR order.
DARK_COLORS = {
    "background": 0x24201E,
    "surface": 0x1D1917,
    "header": 0x302924,
    "button": 0x352E29,
    "pressed": 0x53463F,
    "border": 0x524741,
    "text": 0xF5EFEA,
    "muted": 0xB9B0A8,
    "disabled": 0x9B8E85,
    "selected": 0x5E4937,
    "inactive": 0x413931,
    "selected_text": 0xFFFFFF,
    "track": 0x362D26,
    "fill": 0x6C5530,
    "bar_text": 0xFFFFFF,
}
LIGHT_SYSTEM_COLORS = {
    "background": 15, "surface": 5, "header": 15, "button": 5, "pressed": 15,
    "border": 16, "text": 8, "muted": 8, "disabled": 17,
    "selected": 13, "inactive": 15, "selected_text": 14, "bar_text": 8,
}
LIGHT_BAR_COLORS = {"track": 0xE9EDEB, "fill": 0xADD6AD}


def format_size(size):
    if size is None:
        return "—"
    if size < 1024:
        return f"{size:,} B"
    value = size / 1024
    for unit in ("KiB", "MiB", "GiB", "TiB"):
        if value < 1024 or unit == "TiB":
            return f"{value:,.1f} {unit}"
        value /= 1024


@dataclass(slots=True)
class Row:
    node_id: int
    name: str
    depth: int
    size: int | None
    allocated: int | None
    percent: float | None
    directory: bool
    expandable: bool
    partial: bool
    allocated_partial: bool
    expanded: bool = False

    @classmethod
    def from_node(cls, node, parent=None, *, root_name=None):
        size = node["size"]
        if parent is None:
            depth, percent = 0, 100.0
        else:
            depth = parent.depth + 1
            percent = 100.0 * size / parent.size if size is not None and parent.size else None
        return cls(node["id"], root_name or node["name"], depth, size, node["allocated"], percent,
                   node["kind"] == "directory", bool(node["child_count"]), node["partial"], node["allocated_partial"])

    def text(self, column):
        if column == 0:
            return self.name
        if column in (1, 2):
            size, partial = (self.size, self.partial) if column == 1 else (self.allocated, self.allocated_partial)
            prefix = "≥ " if partial and size is not None else ""
            return prefix + format_size(size)
        return "—" if self.percent is None else f"{self.percent:.1f}%"


class NativeTree:
    def __init__(self, *, mft_reader=None, benchmark=None):
        self.benchmark = benchmark
        self.session = TreeScanSession(mft_reader=mft_reader, benchmark=benchmark)
        self.scan_started_at = 0.0
        self.hwnd = self.list = None
        self.rows = []
        self.generation = 0
        self.phase = "idle"
        self.path = ""
        self.icon_cache = {}
        self.images = None
        self.column_widths = [540, 112, 112, 150]
        self.font = win.GetStockObject(17)  # DEFAULT_GUI_FONT
        self.dark = True
        self.brushes = {}
        self.proc = win.WndProc(self.window_message)
        self.header_proc = win.SubclassProc(self.header_message)

    def run(self, path):
        instance = win.GetModuleHandle(None)
        config = win.CommonControls(C.sizeof(win.CommonControls), 1)  # ICC_LISTVIEW_CLASSES
        if not win.InitCommonControls(C.byref(config)):
            raise C.WinError(C.get_last_error())
        window_class = win.WindowClass(
            0, self.proc, 0, 0, instance, win.LoadIcon(None, 32512), win.LoadCursor(None, 32512),
            16, None, WINDOW_CLASS,  # COLOR_BTNFACE + 1
        )
        if not win.RegisterClass(C.byref(window_class)):
            raise C.WinError(C.get_last_error())
        try:
            default = -2147483648  # CW_USEDEFAULT
            self.hwnd = win.create_window(WINDOW_CLASS, TITLE, 0x00CF0000, (default, default, 980, 680))
            self.create_controls()
            self.apply_theme()
            self.layout()
            if not win.SetTimer(self.hwnd, 1, 150, None):
                raise C.WinError(C.get_last_error())
            win.ShowWindow(self.hwnd, 5)
            win.SetFocus(self.choose_button)
            if self.benchmark is not None:
                win.UpdateWindow(self.hwnd)
                self.benchmark.emit("window_ready")
            if path:
                self.start_scan(path)
            message = W.MSG()
            while (result := win.GetMessage(C.byref(message), None, 0, 0)) > 0:
                if message.message == 0x100 and message.hWnd == self.list:  # WM_KEYDOWN
                    key = message.wParam
                    if key in (0x25, 0x27, 0x0D, 0x5D) or (key == 0x79 and win.GetKeyState(0x10) < 0):
                        win.SendMessage(self.hwnd, WM_APP_KEY, key, 0)
                        continue
                if not win.IsDialogMessage(self.hwnd, C.byref(message)):
                    win.TranslateMessage(C.byref(message))
                    win.DispatchMessage(C.byref(message))
            if result == -1:
                raise C.WinError(C.get_last_error())
            return int(message.wParam)
        finally:
            if self.hwnd:
                win.DestroyWindow(self.hwnd)

    def close(self):
        self.session.close()
        for brush in self.brushes.values():
            win.DeleteObject(brush)

    def color(self, name):
        if self.dark:
            return DARK_COLORS[name]
        if name in LIGHT_BAR_COLORS:
            return LIGHT_BAR_COLORS[name]
        return win.GetSysColor(LIGHT_SYSTEM_COLORS[name])

    def brush(self, name):
        if not self.dark and name in LIGHT_SYSTEM_COLORS:
            return win.GetSysColorBrush(LIGHT_SYSTEM_COLORS[name])
        color = self.color(name)
        if color not in self.brushes:
            self.brushes[color] = win.CreateSolidBrush(color)
        return self.brushes[color]

    def apply_theme(self):
        win.set_frame_theme(self.hwnd, self.dark, self.color("background"), self.color("text"))
        win.SetWindowTheme(self.list, "DarkMode_Explorer" if self.dark else None, None)
        self.send_list(1, 0, self.color("surface"))  # LVM_SETBKCOLOR
        self.send_list(36, 0, self.color("text"))  # LVM_SETTEXTCOLOR
        self.send_list(38, 0, self.color("surface"))  # LVM_SETTEXTBKCOLOR
        win.SetText(self.theme_button, "Light theme" if self.dark else "Dark theme")
        for hwnd in (self.hwnd, self.list, self.header, self.path_label, self.status_label, *self.buttons):
            win.InvalidateRect(hwnd, None, True)

    def create_controls(self):
        def control(kind, title, style, control_id=None, *, ex_style=0):
            hwnd = win.create_window(kind, title, CHILD | style, (0, 0, 0, 0),
                                     self.hwnd, control_id, ex_style=ex_style)
            win.SendMessage(hwnd, 0x30, self.font, 0)  # WM_SETFONT
            return hwnd

        button_style = TABSTOP | 0xB  # BS_OWNERDRAW
        self.choose_button = control("BUTTON", "Choose folder…", button_style, 101)
        self.refresh_button = control("BUTTON", "Refresh", button_style, 102)
        self.stop_button = control("BUTTON", "Stop", button_style, 103)
        self.theme_button = control("BUTTON", "", button_style, 105)
        self.buttons = (self.choose_button, self.refresh_button, self.stop_button, self.theme_button)
        self.path_label = control("STATIC", "", 0x8000 | 0x1000)  # SS_PATHELLIPSIS | SS_NOPREFIX
        # Report view, owner data, single selection, persistent selection, static header.
        self.list = control("SysListView32", "File tree", TABSTOP | 0x1000 | 0x800 | 0xD,
                            104, ex_style=0x200)
        self.status_label = control("STATIC", "Choose a folder to scan.", 0x4000 | 0x1000)
        win.SendMessage(self.list, 0x2005, 1, 0)  # CCM_SETUNICODEFORMAT
        self.send_list(54, 0, 0x00010020)  # LVM_SETEXTENDEDLISTVIEWSTYLE, double buffer + full row
        for index, title in enumerate(COLUMN_TITLES):
            column = win.Column(0x7, 1 if index in (1, 2) else 0, self.column_widths[index], title)
            self.send_list(97, index, C.addressof(column))  # LVM_INSERTCOLUMNW
        self.header = self.send_list(31)  # LVM_GETHEADER
        if not self.header or not win.SetWindowSubclass(self.header, self.header_proc, 1, 0):
            raise OSError("Could not initialize the file tree header")
        win.EnableWindow(self.refresh_button, False)
        win.EnableWindow(self.stop_button, False)

    def send_list(self, offset, wparam=0, lparam=0):
        return win.SendMessage(self.list, LVM + offset, wparam, lparam)

    def layout(self):
        area = W.RECT()
        win.GetClientRect(self.hwnd, C.byref(area))
        width, height = area.right, area.bottom
        margin = 12
        win.MoveWindow(self.choose_button, margin, 10, 124, 29, True)
        win.MoveWindow(self.refresh_button, 144, 10, 74, 29, True)
        win.MoveWindow(self.stop_button, 226, 10, 60, 29, True)
        win.MoveWindow(self.theme_button, max(298, width - 110), 10, 98, 29, True)
        win.MoveWindow(self.path_label, 302, 16, max(0, width - 424), 20, True)
        win.MoveWindow(self.list, margin, 48, max(0, width - 2 * margin), max(0, height - 79), True)
        win.MoveWindow(self.status_label, margin, max(48, height - 22), max(0, width - 2 * margin), 18, True)
        self.column_widths[0] = max(120, width - 2 * margin - 24 - sum(self.column_widths[1:]))
        self.send_list(30, 0, self.column_widths[0])

    def start_scan(self, path):
        if self.benchmark is not None:
            self.benchmark.emit("scan_started")
        self.scan_started_at = monotonic()
        status = self.session.start(path)
        self.generation, self.path, self.phase = status["generation"], status["path"], status["phase"]
        self.replace_rows([], reset=True)
        win.SetText(self.path_label, self.path)
        win.SetText(self.status_label, "Scanning…")
        win.EnableWindow(self.refresh_button, True)
        win.EnableWindow(self.stop_button, True)
        win.SetFocus(self.list)

    def poll_scan(self):
        if self.phase != "scanning":
            return
        status = self.session.status()
        phase = status["phase"]
        reader = status["mft_reader"]
        scanner = f"MFT ({reader})" if reader else status["scanner"] or "Standard"
        if phase == "scanning":
            elapsed = monotonic() - self.scan_started_at
            win.SetText(self.status_label, f'{scanner} · Scanning… {elapsed:.1f} s · {status["files"]:,} files'
                        f' · {status["folders"]:,} folders')
            return
        self.phase = phase
        win.EnableWindow(self.stop_button, False)
        if status["root"] is not None:
            root = Row.from_node(status["root"], root_name=self.path)
            root.expanded = root.expandable
            self.replace_rows([root, *self.children(root)] if root.expanded else [root], reset=True)
            self.select_row(0)
        if phase == "failed":
            win.SetText(self.status_label, f'{scanner} · Scan failed. {status["error"] or "Unable to read the folder."}')
            if self.benchmark is not None:
                win.PostMessage(self.hwnd, 0x10, 0, 0)  # WM_CLOSE
            return
        caption = "Scan stopped" if phase == "cancelled" else "Scan complete"
        elapsed = monotonic() - self.scan_started_at
        win.SetText(self.status_label, f'{scanner} · {caption} · {elapsed:.1f} s · {status["files"]:,} files'
                    f'   ·   {status["folders"]:,} folders'
                    f'   ·   {status["errors"]:,} errors   ·   {status["skipped"]:,} skipped')
        if self.benchmark is not None:
            win.UpdateWindow(self.list)
            win.UpdateWindow(self.status_label)
            if phase == "completed" and self.rows:
                self.benchmark.emit("ui_ready")
            win.PostMessage(self.hwnd, 0x10, 0, 0)  # WM_CLOSE

    def children(self, row):
        offset = 0
        while True:
            page = self.session.children(self.generation, row.node_id, offset, PAGE_LIMIT, "size", True)
            yield from (Row.from_node(node, row) for node in page["items"])
            offset += len(page["items"])
            if offset >= page["total"]:
                break

    def replace_rows(self, rows, *, reset=False):
        self.rows = rows
        self.send_list(47, len(rows), 0 if reset else 3)  # LVM_SETITEMCOUNT
        win.InvalidateRect(self.list, None, False)

    def selected_row(self):
        return self.send_list(12, -1, SELECTED)  # LVM_GETNEXTITEM, LVNI_SELECTED

    def select_row(self, index):
        self.send_list(43, -1, C.addressof(win.ListItem(state_mask=SELECTED | FOCUSED)))
        self.send_list(43, index, C.addressof(win.ListItem(state=SELECTED | FOCUSED, state_mask=SELECTED | FOCUSED)))
        self.send_list(19, index)

    def toggle(self, index):
        if not 0 <= index < len(self.rows):
            return
        row = self.rows[index]
        if not row.expandable:
            return
        start = index + 1
        if row.expanded:
            end = start
            while end < len(self.rows) and self.rows[end].depth > row.depth:
                end += 1
            del self.rows[start:end]
        else:
            self.rows[start:start] = list(self.children(row))
        row.expanded = not row.expanded
        self.replace_rows(self.rows)
        self.select_row(index)

    def navigate(self, key):
        index = self.selected_row()
        if not 0 <= index < len(self.rows):
            return
        row = self.rows[index]
        if key == 0x0D or (key == 0x27 and not row.expanded) or (key == 0x25 and row.expanded):
            self.toggle(index)
        elif key == 0x27 and row.expanded:
            self.select_row(index + 1)
        elif key == 0x25 and row.depth:
            parent = index - 1
            while self.rows[parent].depth >= row.depth:
                parent -= 1
            self.select_row(parent)

    def icon_index(self, row):
        extension = os.path.splitext(row.name)[1].casefold()
        key = ("folder" if row.directory else extension, row.directory)
        if key not in self.icon_cache:
            info = win.FileInfo()
            sample = "folder" if row.directory else "file" + extension
            attrs = 0x10 if row.directory else 0x80  # DIRECTORY / NORMAL
            images = win.GetFileInfo(sample, attrs, C.byref(info), C.sizeof(info), 0x4011)
            if images:
                self.images = images
                self.icon_cache[key] = info.index
            else:
                self.icon_cache[key] = -1
        return self.icon_cache[key]

    def row_rect(self, index):
        box = W.RECT()  # LVIR_BOUNDS
        self.send_list(14, index, C.addressof(box))
        return box

    def glyph_x(self, row, left):
        return left + NAME_INSET + row.depth * INDENT

    def header_message(self, hwnd, message, wparam, lparam, _subclass_id, _data):
        if message == 0x82:  # WM_NCDESTROY
            win.RemoveWindowSubclass(hwnd, self.header_proc, 1)
        if self.dark and message == 0x14:  # WM_ERASEBKGND
            return 1
        if self.dark and message == 0xF:  # WM_PAINT
            paint = win.Paint()
            dc = win.BeginPaint(hwnd, C.byref(paint))
            if dc:
                try:
                    self.draw_header(dc)
                finally:
                    win.EndPaint(hwnd, C.byref(paint))
            return 0
        if self.dark and message == 0x318:  # WM_PRINTCLIENT
            self.draw_header(wparam)
            return 0
        return win.DefSubclassProc(hwnd, message, wparam, lparam)

    def draw_header(self, dc):
        bounds = W.RECT()
        win.GetClientRect(self.header, C.byref(bounds))
        win.FillRect(dc, C.byref(bounds), self.brush("header"))
        win.SetBkMode(dc, 1)
        win.SetTextColor(dc, self.color("muted"))
        old_font = win.SelectObject(dc, self.font)
        for index, title in enumerate(COLUMN_TITLES):
            rect = W.RECT()
            if win.SendMessage(self.header, 0x1207, index, C.addressof(rect)):  # HDM_GETITEMRECT
                align = 2 if index in (1, 2) else 0
                self.draw_text(dc, title, rect.left + 9, rect, rect.right - 11, align)
                edge = W.RECT(rect.right - 1, rect.top + 4, rect.right, rect.bottom - 3)
                win.FillRect(dc, C.byref(edge), self.brush("border"))
        edge = W.RECT(bounds.left, bounds.bottom - 1, bounds.right, bounds.bottom)
        win.FillRect(dc, C.byref(edge), self.brush("border"))
        win.SelectObject(dc, old_font)

    def draw_button(self, item):
        state = item.state
        background = "pressed" if state & 1 else "button"  # ODS_SELECTED
        foreground = "disabled" if state & 4 else "text"  # ODS_DISABLED
        win.FillRect(item.dc, C.byref(item.rect), self.brush(background))
        win.FrameRect(item.dc, C.byref(item.rect), self.brush("border"))
        label = C.create_unicode_buffer(win.GetTextLength(item.hwnd) + 1)
        win.GetText(item.hwnd, label, len(label))
        win.SetBkMode(item.dc, 1)
        win.SetTextColor(item.dc, self.color(foreground))
        old_font = win.SelectObject(item.dc, self.font)
        self.draw_text(item.dc, label.value, item.rect.left + 4, item.rect, item.rect.right - 4, 1)
        win.SelectObject(item.dc, old_font)
        if state & 0x10 and not state & 0x200:  # ODS_FOCUS / ODS_NOFOCUSRECT
            rect = W.RECT(item.rect.left + 3, item.rect.top + 3, item.rect.right - 3, item.rect.bottom - 3)
            win.DrawFocusRect(item.dc, C.byref(rect))

    def draw_row(self, draw, row):
        dc = draw.dc
        box = self.row_rect(draw.index)
        state = self.send_list(44, draw.index, SELECTED | FOCUSED)
        active = win.GetFocus() == self.list
        selected = state & SELECTED
        background = ("selected" if active else "inactive") if selected else "surface"
        color = "selected_text" if selected and active else "text"
        win.FillRect(dc, C.byref(box), self.brush(background))
        win.SetBkMode(dc, 1)  # TRANSPARENT
        win.SetTextColor(dc, self.color(color))

        name_width, size_width, allocation_width, percent_width = (
            self.send_list(29, index) for index in range(len(COLUMN_TITLES))
        )
        name_right = box.left + name_width
        glyph = self.glyph_x(row, box.left)
        icon = glyph + 16
        if row.expandable and glyph + 14 < name_right:
            marker = W.RECT(glyph, box.top, glyph + 14, box.bottom)
            win.DrawText(dc, "▾" if row.expanded else "▸", -1, C.byref(marker), 0x25)
        if icon + 16 < name_right:
            index = self.icon_index(row)
            if index >= 0:
                win.ImageListDraw(self.images, index, dc, icon, box.top + (box.bottom - box.top - 16) // 2, 1)
        self.draw_text(dc, row.text(0), icon + 22, box, name_right - 8)

        size_right = name_right + size_width
        allocation_right = size_right + allocation_width
        self.draw_text(dc, row.text(1), name_right + 8, box, size_right - 12, 2)
        self.draw_text(dc, row.text(2), size_right + 8, box, allocation_right - 12, 2)
        track = W.RECT(allocation_right + 10, box.top + 2, allocation_right + percent_width - 11, box.bottom - 2)
        if row.percent is not None and not selected and track.left < track.right:
            win.FillRect(dc, C.byref(track), self.brush("track"))
            bar = W.RECT(track.left, track.top,
                         track.left + round((track.right - track.left) * min(100, row.percent) / 100), track.bottom)
            win.FillRect(dc, C.byref(bar), self.brush("fill"))
            win.SetTextColor(dc, self.color("bar_text"))
        self.draw_text(dc, row.text(3), track.left, box, track.right, 1)
        if state & FOCUSED and active:
            win.DrawFocusRect(dc, C.byref(box))

    @staticmethod
    def draw_text(dc, value, left, box, right, align=0):
        if left < right:
            text = W.RECT(left, box.top, right, box.bottom)
            win.DrawText(dc, value, -1, C.byref(text), 0x8824 | align)  # single line, centered vertically, ellipsis

    def notify(self, address):
        header = win.Notification.from_address(address)
        if header.sender != self.list:
            return 0
        if header.code == -177:  # LVN_GETDISPINFOW
            item = win.DisplayInfo.from_address(address).item
            if (0 <= item.index < len(self.rows) and 0 <= item.column < len(COLUMN_TITLES)
                    and item.mask & 1 and item.text and item.text_capacity):
                value = self.rows[item.index].text(item.column).encode("utf-16-le", errors="surrogatepass")
                value = value[:2 * (item.text_capacity - 1)]
                if value and 0xD8 <= value[-1] <= 0xDB:  # avoid splitting a surrogate pair
                    value = value[:-2]
                C.memmove(item.text, value + b"\0\0", len(value) + 2)
        elif header.code == -12:  # NM_CUSTOMDRAW
            draw = win.CustomDraw.from_address(address)
            if draw.stage == 1:  # CDDS_PREPAINT
                return 0x20  # CDRF_NOTIFYITEMDRAW
            if draw.stage == 0x10001 and draw.index < len(self.rows):
                self.draw_row(draw, self.rows[draw.index])
                return 4  # CDRF_SKIPDEFAULT
        elif header.code in (-2, -3):  # NM_CLICK / NM_DBLCLK
            action = win.ItemActivation.from_address(address)
            if 0 <= action.index < len(self.rows):
                row = self.rows[action.index]
                glyph = self.glyph_x(row, self.row_rect(action.index).left)
                on_glyph = glyph <= action.point.x < glyph + 16
                if row.expandable and ((header.code == -2 and on_glyph) or (header.code == -3 and not on_glyph)):
                    win.PostMessage(self.hwnd, WM_APP_TOGGLE, action.index, self.generation)
        return 0

    def context_menu(self, coordinates):
        if coordinates == -1:
            index = self.selected_row()
            if not 0 <= index < len(self.rows):
                return
            box = self.row_rect(index)
            point = W.POINT(max(0, self.glyph_x(self.rows[index], box.left) + 16), box.bottom)
            win.ClientToScreen(self.list, C.byref(point))
        else:
            point = W.POINT(C.c_short(coordinates & 0xFFFF).value, C.c_short(coordinates >> 16).value)
            hit = win.HitTest(W.POINT(point.x, point.y))
            win.ScreenToClient(self.list, C.byref(hit.point))
            index = self.send_list(57, 0, C.addressof(hit))  # LVM_SUBITEMHITTEST
            if not 0 <= index < len(self.rows):
                return
            self.select_row(index)
        if not native_context_available():
            raise OSError("Open FileHarbor without administrator privileges to use the Windows Shell menu.")
        node_id = self.rows[index].node_id
        generation = self.generation
        path, directory = self.session.explorer_target(generation, node_id)
        original = _identity(path)

        def validate():
            if self.session.explorer_target(generation, node_id) != (path, directory):
                raise OSError("The scan has changed. Select the item again.")

        with _parse_item(path) as item:
            result = _show_on_sta(self.hwnd, item, path, directory, win.ShellPoint(point.x, point.y),
                                  win.GetKeyState(0x10) < 0, validate, original,
                                  lambda current: win.rename_dialog(self.hwnd, current), preserve_clipboard=True)
        if result == "explorer":
            show_in_explorer(path, directory)
        elif result == "changed":
            self.start_scan(self.path)

    def window_message(self, hwnd, message, wparam, lparam):
        try:
            if message == 0x14:  # WM_ERASEBKGND
                area = W.RECT()
                win.GetClientRect(hwnd, C.byref(area))
                win.FillRect(wparam, C.byref(area), self.brush("background"))
                return 1
            if message == 0x138:  # WM_CTLCOLORSTATIC
                color_name = "muted" if lparam == getattr(self, "status_label", None) else "text"
                win.SetTextColor(wparam, self.color(color_name))
                win.SetBkMode(wparam, 1)
                return self.brush("background")
            if message == 0x2B and wparam in (101, 102, 103, 105):  # WM_DRAWITEM
                self.draw_button(win.DrawItem.from_address(lparam))
                return 1
            if message == 2:  # WM_DESTROY
                self.hwnd = None
                win.PostQuitMessage(0)
                return 0
            if message == 5 and self.list:  # WM_SIZE
                self.layout()
                return 0
            if message == 0x24:  # WM_GETMINMAXINFO
                limits = win.MinMaxInfo.from_address(lparam)
                limits.min_track_size = W.POINT(560, 300)
                return 0
            if message == 0x111 and lparam:  # WM_COMMAND from a child control
                command = wparam & 0xFFFF
                if command == 101:
                    path = win.choose_directory(hwnd)
                    if path:
                        self.start_scan(path)
                elif command == 102 and self.path:
                    self.start_scan(self.path)
                elif command == 103:
                    self.session.cancel(self.generation)
                    win.EnableWindow(self.stop_button, False)
                elif command == 105:
                    self.dark = not self.dark
                    self.apply_theme()
                return 0
            if message == 0x113:  # WM_TIMER
                self.poll_scan()
                return 0
            if message == 0x4E and self.list:  # WM_NOTIFY
                return self.notify(lparam)
            if message == 0x7B and wparam == self.list:  # WM_CONTEXTMENU
                self.context_menu(lparam)
                return 0
            if message == WM_APP_TOGGLE and lparam == self.generation:
                self.toggle(wparam)
                return 0
            if message == WM_APP_KEY:
                if wparam in (0x5D, 0x79):
                    self.context_menu(-1)
                else:
                    self.navigate(wparam)
                return 0
        except Exception as error:
            traceback.print_exc()
            if message in (0x7B, 0x111) or (message == WM_APP_KEY and wparam in (0x5D, 0x79)):
                win.MessageBox(hwnd, str(error), TITLE, 0x30)
            elif getattr(self, "status_label", None):
                win.SetText(self.status_label, str(error))
            return 0
        return win.DefWindowProc(hwnd, message, wparam, lparam)


def main(argv=None):
    parser = argparse.ArgumentParser(description="FileHarbor native Win32 tree prototype")
    parser.add_argument("--scan-root", help="directory to scan on startup")
    parser.add_argument("--mft-reader", choices=MFT_READERS,
                        help="Use the selected MFT reader exclusively, without Standard fallback.")
    args = parser.parse_args(argv)
    if os.name != "nt":
        parser.exit(1, "The FileHarbor Win32 prototype requires Windows.\n")
    benchmark = BenchmarkEvents.from_environment()
    if benchmark is not None and not (args.scan_root and args.mft_reader):
        parser.error("Benchmark requires a scan root and strict MFT")
    _check(win.OleInitialize(None), "Could not initialize Windows Shell support")
    try:
        app = NativeTree(mft_reader=args.mft_reader, benchmark=benchmark)
        try:
            return app.run(args.scan_root)
        finally:
            app.close()
    finally:
        win.OleUninitialize()


if __name__ == "__main__":
    raise SystemExit(main())
