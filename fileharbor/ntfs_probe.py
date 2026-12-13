"""Isolated NTFS diagnostics for a caller-authorized local test volume.

The probe makes a bounded read of one MFT record. A select-and-scan workflow
cannot use the result in place of access-checked directory enumeration.
"""

from dataclasses import dataclass
import os
import re
import struct


_SEQUENCE_STRIDE = 512
_MAX_RECORD_BYTES = 64 * 1024
_REFERENCE_INDEX_MASK = (1 << 48) - 1
_FSCTL_GET_NTFS_VOLUME_DATA = 0x90064
_FSCTL_GET_NTFS_FILE_RECORD = 0x90068
_RECORD_OUTPUT_HEADER = struct.Struct("<QI")


class NtfsProbeUnavailable(ValueError):
    """The probe cannot safely interpret this volume or record."""


@dataclass(frozen=True, slots=True)
class FileReference:
    record_number: int
    sequence: int

    @classmethod
    def unpack(cls, value):
        return cls(value & _REFERENCE_INDEX_MASK, value >> 48)


@dataclass(frozen=True, slots=True)
class RecordName:
    parent: FileReference
    text: str
    namespace: int


@dataclass(frozen=True, slots=True)
class FileRecord:
    sequence: int
    directory: bool
    names: tuple[RecordName, ...]


@dataclass(frozen=True, slots=True)
class VolumeGeometry:
    serial: int
    bytes_per_sector: int
    bytes_per_cluster: int
    bytes_per_record: int
    version: tuple[int, int]


def decode_volume_geometry(data: bytes) -> VolumeGeometry:
    # NTFS_VOLUME_DATA_BUFFER (96 bytes) followed by NTFS_EXTENDED_VOLUME_DATA.
    # The first eight bytes of the extension include its size and NTFS version.
    if len(data) < 104:
        raise NtfsProbeUnavailable("NTFS volume geometry or version is incomplete")

    serial = struct.unpack_from("<Q", data)[0]
    sector, cluster, record = struct.unpack_from("<III", data, 40)
    extension_size, major, minor = struct.unpack_from("<IHH", data, 96)
    if not 8 <= extension_size <= len(data) - 96 or (major, minor) not in ((3, 0), (3, 1)):
        raise NtfsProbeUnavailable("Unsupported NTFS volume data version")

    if (
        not _SEQUENCE_STRIDE <= sector <= cluster
        or sector & (sector - 1)
        or cluster & (cluster - 1)
        or not _SEQUENCE_STRIDE <= record <= _MAX_RECORD_BYTES
        or record & (record - 1)
    ):
        raise NtfsProbeUnavailable("Unsupported NTFS volume geometry")
    return VolumeGeometry(serial, sector, cluster, record, (major, minor))


def decode_file_record(data: bytes, *, protected: bool) -> FileRecord:
    """Decode names from a standalone in-use record segment.

    Set protected for disk bytes with update-sequence marks intact. Use false
    only if the caller knows the source already restored the sector tails.
    """
    size = len(data)
    if (
        not _SEQUENCE_STRIDE <= size <= _MAX_RECORD_BYTES
        or size % _SEQUENCE_STRIDE
        or data[:4] != b"FILE"
    ):
        raise NtfsProbeUnavailable("Invalid FILE record segment")

    sequence, first_attribute, flags, used, allocated, base = struct.unpack_from(
        "<H2xHHIIQ", data, 16
    )
    if (
        not 42 <= first_attribute <= used - 4
        or first_attribute % 8
        or used > allocated
        or allocated != size
    ):
        raise NtfsProbeUnavailable("Invalid FILE record bounds")
    if not flags & 1:
        raise NtfsProbeUnavailable("FILE record is not in use")
    if base:
        raise NtfsProbeUnavailable("Extension FILE records require attribute-list resolution")
    if protected:
        data = _apply_update_sequence(data, first_attribute)

    names = []
    offset = first_attribute
    while offset + 4 <= used:
        (attribute_type,) = struct.unpack_from("<I", data, offset)
        if attribute_type == 0xFFFFFFFF:
            return FileRecord(sequence, bool(flags & 2), tuple(names))
        if offset + 16 > used:
            raise NtfsProbeUnavailable("Truncated attribute header")
        length, form, attribute_name_length = struct.unpack_from("<IBB", data, offset + 4)
        minimum = 64 if form == 1 else 24
        if length < minimum or length % 8 or offset + length > used or form not in (0, 1):
            raise NtfsProbeUnavailable("Invalid attribute bounds or form")
        if attribute_type == 0x20:
            raise NtfsProbeUnavailable("Attribute lists require resolving other FILE records")
        if attribute_type == 0x30:
            if form != 0 or attribute_name_length:
                raise NtfsProbeUnavailable("Unexpected FILE_NAME attribute form")
            value_length, value_offset = struct.unpack_from("<IH", data, offset + 16)
            if value_offset < 24 or value_length < 66 or value_offset + value_length > length:
                raise NtfsProbeUnavailable("Invalid FILE_NAME attribute bounds")
            start = offset + value_offset
            parent = FileReference.unpack(struct.unpack_from("<Q", data, start)[0])
            name_length, namespace = struct.unpack_from("<BB", data, start + 64)
            name_end = 66 + 2 * name_length
            if not name_length or name_end > value_length or namespace > 3:
                raise NtfsProbeUnavailable("Invalid FILE_NAME name or namespace")
            name = data[start + 66:start + name_end].decode("utf-16-le", errors="surrogatepass")
            names.append(RecordName(parent, name, namespace))
        offset += length
    raise NtfsProbeUnavailable("Missing FILE record attribute terminator")


def _apply_update_sequence(data, first_attribute):
    offset, count = struct.unpack_from("<HH", data, 4)
    end = offset + 2 * count
    if (
        count != len(data) // _SEQUENCE_STRIDE + 1
        or offset < 42
        or offset % 2
        or end > min(first_attribute, _SEQUENCE_STRIDE - 2)
    ):
        raise NtfsProbeUnavailable("Invalid update-sequence array")
    sequence = data[offset:offset + 2]
    restored = bytearray(data)
    for sector in range(1, count):
        tail = sector * _SEQUENCE_STRIDE - 2
        if data[tail:tail + 2] != sequence:
            raise NtfsProbeUnavailable("FILE record update-sequence mismatch")
        replacement = offset + 2 * sector
        restored[tail:tail + 2] = data[replacement:replacement + 2]
    return bytes(restored)


def decode_record_reply(data: bytes, geometry: VolumeGeometry, record_number: int) -> tuple[FileReference, bytes]:
    if len(data) < _RECORD_OUTPUT_HEADER.size:
        raise NtfsProbeUnavailable("Truncated NTFS record reply")
    packed_reference, length = _RECORD_OUTPUT_HEADER.unpack_from(data)
    reference = FileReference.unpack(packed_reference)
    if reference.record_number != record_number:
        # FSCTL can return the closest in-use record at or below the request.
        raise NtfsProbeUnavailable("The requested record number was not returned")
    end = _RECORD_OUTPUT_HEADER.size + length
    if length != geometry.bytes_per_record or end > len(data):
        raise NtfsProbeUnavailable("Invalid NTFS record reply length")
    return reference, data[_RECORD_OUTPUT_HEADER.size:end]


def read_test_volume_record(drive: str, record_number: int) -> tuple[VolumeGeometry, FileReference, bytes]:
    """Read one exact record from an explicitly chosen test volume.

    This function invokes Windows on the current access token. It returns the
    original IOCTL bytes together with their reference, without assuming
    whether Windows has restored update-sequence words.
    """
    if not re.fullmatch(r"[a-zA-Z]:", drive):
        raise ValueError("Select an explicit local drive letter such as X:")
    if type(record_number) is not int or not 0 <= record_number <= _REFERENCE_INDEX_MASK:
        raise ValueError("Invalid NTFS record number")
    if os.name != "nt":
        raise NtfsProbeUnavailable("Direct NTFS volume access requires Windows")

    import ctypes
    from ctypes import wintypes

    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.GetDriveTypeW.argtypes = [wintypes.LPCWSTR]
    kernel.GetDriveTypeW.restype = wintypes.UINT
    if kernel.GetDriveTypeW(drive + "\\") not in (2, 3):  # removable or fixed
        raise NtfsProbeUnavailable("The selected drive is not a local fixed or removable volume")
    kernel.CreateFileW.argtypes = [
        wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, ctypes.c_void_p,
        wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE,
    ]
    kernel.CreateFileW.restype = wintypes.HANDLE
    kernel.DeviceIoControl.argtypes = [
        wintypes.HANDLE, wintypes.DWORD, ctypes.c_void_p, wintypes.DWORD,
        ctypes.c_void_p, wintypes.DWORD, ctypes.POINTER(wintypes.DWORD), ctypes.c_void_p,
    ]
    kernel.DeviceIoControl.restype = wintypes.BOOL
    kernel.CloseHandle.argtypes = [wintypes.HANDLE]
    kernel.CloseHandle.restype = wintypes.BOOL
    # GENERIC_READ, share with readers and writers, OPEN_EXISTING.
    device = kernel.CreateFileW(f"\\\\.\\{drive}", 0x80000000, 3, None, 3, 0, None)
    if device == ctypes.c_void_p(-1).value:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        def ioctl(code, payload, capacity):
            output = ctypes.create_string_buffer(capacity)
            transferred = wintypes.DWORD()
            source = ctypes.create_string_buffer(payload) if payload else None
            if not kernel.DeviceIoControl(
                device, code, source, len(payload), output, capacity, ctypes.byref(transferred), None
            ):
                raise ctypes.WinError(ctypes.get_last_error())
            if transferred.value > capacity:
                raise NtfsProbeUnavailable("Invalid NTFS reply size")
            return output.raw[:transferred.value]

        geometry = decode_volume_geometry(ioctl(_FSCTL_GET_NTFS_VOLUME_DATA, b"", 4096))
        request = struct.pack("<Q", record_number)
        # The documented buffer calculation includes C structure tail padding.
        reply = ioctl(_FSCTL_GET_NTFS_FILE_RECORD, request, 15 + geometry.bytes_per_record)
        reference, record = decode_record_reply(reply, geometry, record_number)
        return geometry, reference, record
    finally:
        kernel.CloseHandle(device)
