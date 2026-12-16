"""Open a scanned directory or select a scanned file in Windows Explorer."""

import ctypes
from ctypes import wintypes
import os

from .shell_menu import _bind, _check, _parse_item, HRESULT, POINTER


def show_in_explorer(path, directory):
    if os.name != "nt":
        raise OSError("Windows Explorer is unavailable on this system")
    if directory:
        if not os.path.isdir(path):
            raise FileNotFoundError("The directory is no longer available")
        os.startfile(path, "explore")
        return
    if not os.path.isfile(path):
        raise FileNotFoundError("The file is no longer available")

    shell = ctypes.WinDLL("shell32", use_last_error=True)
    select = _bind(shell, "SHOpenFolderAndSelectItems", HRESULT, POINTER, wintypes.UINT, POINTER, wintypes.DWORD)
    with _parse_item(path) as item:
        _check(select(item, 0, None, 0), "Windows Explorer could not select the file")
