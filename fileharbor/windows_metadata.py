"""Metadata-only Windows enumeration and allocation lookup."""

import ctypes
from ctypes import wintypes
import os


DIRECTORY = 0x10
REPARSE = 0x400
COMPRESSED_OR_SPARSE = 0x800 | 0x200
OFFLINE_OR_RECALL = 0x1000 | 0x40000 | 0x400000
FILE_READ_ATTRIBUTES = 0x80
SHARE_ALL = 1 | 2 | 4
OPEN_EXISTING = 3
OPEN_NO_RECALL = 0x00100000
OPEN_REPARSE_POINT = 0x00200000
INVALID_HANDLE_VALUE = ctypes.c_void_p(-1).value
FIND_EX_INFO_BASIC = 1
FIND_EX_SEARCH_NAME_MATCH = 0
FIND_FIRST_EX_LARGE_FETCH = 2
# ERROR_INVALID_FUNCTION, ERROR_NOT_SUPPORTED, ERROR_INVALID_PARAMETER.
UNSUPPORTED_FIND_OPTIONS = (1, 50, 87)


class FindData(ctypes.Structure):
    _fields_ = [
        ("dwFileAttributes", wintypes.DWORD),
        ("ftCreationTime", wintypes.FILETIME),
        ("ftLastAccessTime", wintypes.FILETIME),
        ("ftLastWriteTime", wintypes.FILETIME),
        ("nFileSizeHigh", wintypes.DWORD),
        ("nFileSizeLow", wintypes.DWORD),
        ("dwReserved0", wintypes.DWORD),
        ("dwReserved1", wintypes.DWORD),
        ("cFileName", wintypes.WCHAR * 260),
        ("cAlternateFileName", wintypes.WCHAR * 14),
    ]


class AttributeData(ctypes.Structure):
    _fields_ = FindData._fields_[:6]


class StandardInfo(ctypes.Structure):
    _fields_ = [
        ("allocation", ctypes.c_int64),
        ("logical", ctypes.c_int64),
        ("links", wintypes.DWORD),
        ("delete_pending", ctypes.c_ubyte),
        ("directory", ctypes.c_ubyte),
    ]


class FileIdInfo(ctypes.Structure):
    _fields_ = [("volume", ctypes.c_uint64), ("file_id", ctypes.c_ubyte * 16)]


class AttributeTagInfo(ctypes.Structure):
    _fields_ = [("attributes", wintypes.DWORD), ("tag", wintypes.DWORD)]


class CompressionInfo(ctypes.Structure):
    _fields_ = [
        ("compressed_size", ctypes.c_int64),
        ("format", wintypes.WORD),
        ("unit_shift", ctypes.c_ubyte),
        ("chunk_shift", ctypes.c_ubyte),
        ("cluster_shift", ctypes.c_ubyte),
        ("reserved", ctypes.c_ubyte * 3),
    ]


def extended_path(path):
    if path.startswith("\\\\?\\"):
        return path
    if path.startswith("\\\\"):
        return "\\\\?\\UNC\\" + path[2:]
    return "\\\\?\\" + path


def logical_size(data):
    return (data.nFileSizeHigh << 32) + data.nFileSizeLow


def modified_ms(data):
    ticks = (data.ftLastWriteTime.dwHighDateTime << 32) + data.ftLastWriteTime.dwLowDateTime
    return ticks // 10_000 - 11_644_473_600_000 if ticks else None


class WindowsMetadata:
    def __init__(self):
        kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        handle, dword, boolean = wintypes.HANDLE, wintypes.DWORD, wintypes.BOOL
        path, pointer = wintypes.LPCWSTR, ctypes.c_void_p

        def bind(name, result, *arguments):
            function = getattr(kernel, name)
            function.argtypes = arguments
            function.restype = result
            return function

        self._get_attributes = bind("GetFileAttributesExW", boolean, path, ctypes.c_int, pointer)
        self._find_first = bind("FindFirstFileW", handle, path, ctypes.POINTER(FindData))
        self._find_first_ex = bind(
            "FindFirstFileExW", handle, path, ctypes.c_int, ctypes.POINTER(FindData),
            ctypes.c_int, pointer, dword,
        )
        self._find_next = bind("FindNextFileW", boolean, handle, ctypes.POINTER(FindData))
        self._find_close = bind("FindClose", boolean, handle)
        self._open = bind("CreateFileW", handle, path, dword, dword, pointer, dword, dword, handle)
        self._get_info = bind(
            "GetFileInformationByHandleEx", boolean, handle, ctypes.c_int, pointer, dword
        )
        self._close = bind("CloseHandle", boolean, handle)

    def attributes(self, path):
        data = AttributeData()
        if not self._get_attributes(extended_path(path), 0, ctypes.byref(data)):
            raise ctypes.WinError(ctypes.get_last_error())
        return data

    def list_directory(self, path):
        # Recheck the directory immediately before traversal. Enumeration provides
        # entry attributes without requesting access to each file's data stream.
        attributes = self.attributes(path).dwFileAttributes
        if not attributes & DIRECTORY or attributes & (REPARSE | OFFLINE_OR_RECALL):
            raise OSError("Directory is unavailable or a reparse point")
        data = FindData()
        pattern = extended_path(os.path.join(path, "*"))
        pointer = ctypes.byref(data)
        handle = self._find_first_ex(
            pattern, FIND_EX_INFO_BASIC, pointer, FIND_EX_SEARCH_NAME_MATCH,
            None, FIND_FIRST_EX_LARGE_FETCH,
        )
        if handle == INVALID_HANDLE_VALUE and ctypes.get_last_error() in UNSUPPORTED_FIND_OPTIONS:
            handle = self._find_first(pattern, pointer)
        if handle == INVALID_HANDLE_VALUE:
            error = ctypes.get_last_error()
            if error == 2:
                # ERROR_FILE_NOT_FOUND can mean a genuinely empty directory. A
                # second attribute query distinguishes disappearance as best effort.
                self.attributes(path)
                return
            raise ctypes.WinError(error)
        try:
            while True:
                if data.cFileName not in (".", ".."):
                    yield data
                if not self._find_next(handle, ctypes.byref(data)):
                    error = ctypes.get_last_error()
                    if error != 18:  # ERROR_NO_MORE_FILES
                        raise ctypes.WinError(error)
                    return
        finally:
            self._find_close(handle)

    def _info(self, handle, kind, value):
        if not self._get_info(handle, kind, ctypes.byref(value), ctypes.sizeof(value)):
            raise ctypes.WinError(ctypes.get_last_error())
        return value

    def file_metrics(self, path, expected_size):
        """Return stream allocation and identity from an attribute-only handle."""
        handle = self._open(
            extended_path(path),
            FILE_READ_ATTRIBUTES,
            SHARE_ALL,
            None,
            OPEN_EXISTING,
            OPEN_REPARSE_POINT | OPEN_NO_RECALL,
            None,
        )
        if handle == INVALID_HANDLE_VALUE:
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            attributes = self._info(handle, 9, AttributeTagInfo()).attributes
            if attributes & (DIRECTORY | REPARSE | OFFLINE_OR_RECALL):
                raise OSError("File was replaced or must not be opened")
            standard = self._info(handle, 1, StandardInfo())
            if standard.logical != expected_size or standard.delete_pending:
                raise OSError("File changed during scan")
            allocation = standard.allocation
            if attributes & COMPRESSED_OR_SPARSE:
                # FileStandardInfo can report the uncompressed allocation on
                # NTFS. Query the actual stored size on the same safe handle.
                allocation = self._info(handle, 8, CompressionInfo()).compressed_size
            identity = None
            if standard.links > 1:
                identifier = self._info(handle, 18, FileIdInfo())
                identity = identifier.volume, bytes(identifier.file_id)
            return allocation, identity
        finally:
            self._close(handle)
