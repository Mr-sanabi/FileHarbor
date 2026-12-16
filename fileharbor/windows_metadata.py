"""Metadata-only Windows enumeration and allocation lookup."""

import ctypes
from ctypes import wintypes
from contextlib import contextmanager
import os


DIRECTORY = 0x10
REPARSE = 0x400
COMPRESSED = 0x800
SPARSE = 0x200
COMPRESSED_OR_SPARSE = COMPRESSED | SPARSE
OFFLINE_OR_RECALL = 0x1000 | 0x40000 | 0x400000
FILE_READ_ATTRIBUTES = 0x80
GENERIC_READ = 0x80000000
SHARE_READ = 1
SHARE_ALL = SHARE_READ | 2 | 4
OPEN_EXISTING = 3
OPEN_NO_RECALL = 0x00100000
OPEN_REPARSE_POINT = 0x00200000
BACKUP_SEMANTICS = 0x02000000
INVALID_HANDLE_VALUE = ctypes.c_void_p(-1).value
FILE_ID_TYPE = 0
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


class BasicInfo(ctypes.Structure):
    _fields_ = [
        ("creation", ctypes.c_int64),
        ("accessed", ctypes.c_int64),
        ("modified", ctypes.c_int64),
        ("changed", ctypes.c_int64),
        ("attributes", wintypes.DWORD),
    ]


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


class FileIdValue(ctypes.Union):
    _fields_ = [
        ("ntfs", ctypes.c_int64),
        ("extended", ctypes.c_ubyte * 16),
    ]


class FileIdDescriptor(ctypes.Structure):
    _fields_ = [
        ("size", wintypes.DWORD),
        ("kind", ctypes.c_int),
        ("id", FileIdValue),
    ]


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


def _filetime_ms(ticks):
    return ticks // 10_000 - 11_644_473_600_000 if ticks else None


def modified_ms(data):
    ticks = (data.ftLastWriteTime.dwHighDateTime << 32) + data.ftLastWriteTime.dwLowDateTime
    return _filetime_ms(ticks)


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
        self._open_by_id = bind(
            "OpenFileById", handle, handle, ctypes.POINTER(FileIdDescriptor),
            dword, dword, pointer, dword,
        )
        self._get_info = bind(
            "GetFileInformationByHandleEx", boolean, handle, ctypes.c_int, pointer, dword
        )
        self._get_final_path = bind("GetFinalPathNameByHandleW", dword, handle, wintypes.LPWSTR, dword, dword)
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

    def _open_attributes(self, path, flags=0):
        handle = self._open(
            extended_path(path),
            FILE_READ_ATTRIBUTES,
            SHARE_ALL,
            None,
            OPEN_EXISTING,
            OPEN_REPARSE_POINT | OPEN_NO_RECALL | flags,
            None,
        )
        if handle == INVALID_HANDLE_VALUE:
            raise ctypes.WinError(ctypes.get_last_error())
        return handle

    def _allocation(self, handle, attributes, standard):
        if attributes & COMPRESSED_OR_SPARSE:
            # FileStandardInfo can report the uncompressed allocation on
            # NTFS. Query the actual stored size on the same safe handle.
            return self._info(handle, 8, CompressionInfo()).compressed_size
        return standard.allocation

    def _identity(self, handle):
        identifier = self._info(handle, 18, FileIdInfo())
        return identifier.volume, bytes(identifier.file_id)

    @contextmanager
    def open_content(self, path, expected_size, expected_modified):
        """Open an unchanged local file without following its final reparse point."""
        import msvcrt

        expected_path = extended_path(path)
        handle = self._open(
            expected_path, GENERIC_READ, SHARE_READ, None, OPEN_EXISTING,
            OPEN_REPARSE_POINT | OPEN_NO_RECALL, None,
        )
        if handle == INVALID_HANDLE_VALUE:
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            basic = self._info(handle, 0, BasicInfo())
            standard = self._info(handle, 1, StandardInfo())
            if (basic.attributes & (DIRECTORY | REPARSE | OFFLINE_OR_RECALL)
                    or standard.delete_pending or standard.logical != expected_size
                    or (expected_modified is not None and _filetime_ms(basic.modified) != expected_modified)):
                raise OSError("File changed since the scan or is unavailable")
            # Also reject an ancestor that was replaced with a junction since the scan.
            final_path = ctypes.create_unicode_buffer(max(260, len(expected_path) + 1))
            length = self._get_final_path(handle, final_path, len(final_path), 0)
            if length >= len(final_path):
                final_path = ctypes.create_unicode_buffer(length)
                length = self._get_final_path(handle, final_path, len(final_path), 0)
            if (not 0 < length < len(final_path)
                    or os.path.normcase(final_path.value) != os.path.normcase(expected_path)):
                raise OSError("File location changed since the scan")
            identity = self._identity(handle) if standard.links > 1 else None
            try:
                allocated = self._allocation(handle, basic.attributes, standard)
            except OSError:
                allocated = None
            descriptor = msvcrt.open_osfhandle(handle, os.O_RDONLY | os.O_BINARY)
            handle = None  # The descriptor now owns the Windows handle.
            try:
                stream = os.fdopen(descriptor, "rb")
            except BaseException:
                os.close(descriptor)
                raise
            with stream:
                yield stream, identity, allocated if allocated is not None and allocated >= 0 else None
                after = self._info(msvcrt.get_osfhandle(descriptor), 0, BasicInfo())
                if after.modified != basic.modified or after.changed != basic.changed:
                    raise OSError("File changed while being read")
        finally:
            if handle is not None:
                self._close(handle)

    def file_metrics(self, path, expected_size):
        """Return stream allocation and identity from an attribute-only handle."""
        handle = self._open_attributes(path)
        try:
            attributes = self._info(handle, 9, AttributeTagInfo()).attributes
            if attributes & (DIRECTORY | REPARSE | OFFLINE_OR_RECALL):
                raise OSError("File was replaced or must not be opened")
            standard = self._info(handle, 1, StandardInfo())
            if standard.logical != expected_size or standard.delete_pending:
                raise OSError("File changed during scan")
            allocation = self._allocation(handle, attributes, standard)
            identity = self._identity(handle) if standard.links > 1 else None
            return allocation, identity
        finally:
            self._close(handle)

    def ntfs_metrics(self, volume_handle, file_reference):
        """Return logical bytes, allocated bytes, modified epoch ms and attributes."""
        if not 0 < file_reference < 1 << 64:
            raise OSError("Invalid NTFS file reference")
        descriptor = FileIdDescriptor(
            ctypes.sizeof(FileIdDescriptor), FILE_ID_TYPE, FileIdValue(ntfs=file_reference)
        )
        handle = self._open_by_id(
            volume_handle,
            ctypes.byref(descriptor),
            FILE_READ_ATTRIBUTES,
            SHARE_ALL,
            None,
            OPEN_REPARSE_POINT | OPEN_NO_RECALL,
        )
        if handle == INVALID_HANDLE_VALUE:
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            basic = self._info(handle, 0, BasicInfo())
            if basic.attributes & (DIRECTORY | REPARSE | OFFLINE_OR_RECALL):
                raise OSError("File was replaced or must not be opened")
            standard = self._info(handle, 1, StandardInfo())
            if standard.delete_pending or standard.directory or standard.logical < 0:
                raise OSError("File changed during scan")
            allocation = self._allocation(handle, basic.attributes, standard)
            if allocation < 0:
                raise OSError("File allocation is unavailable")
            return standard.logical, allocation, _filetime_ms(basic.modified), basic.attributes
        finally:
            self._close(handle)

    def path_identity(self, path):
        """Return the volume serial and 128-bit file ID of a file or directory."""
        handle = self._open_attributes(path, BACKUP_SEMANTICS)
        try:
            attributes = self._info(handle, 9, AttributeTagInfo()).attributes
            if attributes & (REPARSE | OFFLINE_OR_RECALL):
                raise OSError("Path was replaced or must not be opened")
            if self._info(handle, 1, StandardInfo()).delete_pending:
                raise OSError("Path changed during scan")
            return self._identity(handle)
        finally:
            self._close(handle)
