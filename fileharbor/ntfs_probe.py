"""Bounded read-only NTFS record inspection and metadata decoding."""

from contextlib import contextmanager, nullcontext
from dataclasses import dataclass
from functools import lru_cache
import os
import re
import struct


_SEQUENCE_STRIDE = 512
_MAX_RECORD_BYTES = 64 * 1024
_MFT_BATCH_BYTES = 1024 * 1024
_MAX_MFT_RECORDS = 2_000_000
_REFERENCE_INDEX_MASK = (1 << 48) - 1
_FSCTL_GET_NTFS_VOLUME_DATA = 0x90064
_FSCTL_GET_NTFS_FILE_RECORD = 0x90068
_RECORD_OUTPUT_HEADER = struct.Struct("<QI")
DATA_COMPRESSED = 0x0001
DATA_SPARSE = 0x8000


class NtfsProbeUnavailable(ValueError):
    """The probe cannot safely interpret this volume or record."""


class NtfsRawReadUnsupported(NtfsProbeUnavailable):
    """A raw read failed and the structural scan can restart via record IOCTL."""


@dataclass(frozen=True, slots=True)
class FileReference:
    record_number: int
    sequence: int

    @classmethod
    def unpack(cls, value):
        return cls(value & _REFERENCE_INDEX_MASK, value >> 48)

    def packed(self):
        return (self.sequence << 48) | self.record_number


_name_parent = lru_cache(maxsize=65_536)(FileReference.unpack)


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
    attributes: int | None = None
    modified: int | None = None
    links: int = 0
    size: int | None = None
    allocation: int | None = None
    data_runs: tuple[tuple[int, int], ...] = ()
    base_reference: FileReference | None = None
    attributes_complete: bool = True
    has_attribute_list: bool = False
    extension_references: tuple[FileReference, ...] | None = None
    resident_data: bool = False
    data_flags: int = 0
    reparse_tag: int | None = None

    @property
    def reparse_point(self):
        return self.reparse_tag is not None


@dataclass(frozen=True, slots=True)
class VolumeGeometry:
    serial: int
    bytes_per_sector: int
    bytes_per_cluster: int
    bytes_per_record: int
    version: tuple[int, int]
    total_clusters: int = 0
    mft_valid_bytes: int = 0
    mft_start_cluster: int = 0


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
    clusters = struct.unpack_from("<Q", data, 16)[0]
    valid, start = struct.unpack_from("<QQ", data, 56)
    return VolumeGeometry(serial, sector, cluster, record, (major, minor), clusters, valid, start)


def decode_file_record(data: bytes, *, protected: bool, include_runs=False, structural=False) -> FileRecord:
    """Decode metadata from a standalone in-use record segment.

    Set protected for disk bytes with update-sequence marks intact. Use false
    only if the caller knows the source already restored the sector tails.
    Structural mode keeps names and references for incomplete multi-record files.
    """
    size = len(data)
    if (
        not _SEQUENCE_STRIDE <= size <= _MAX_RECORD_BYTES
        or size % _SEQUENCE_STRIDE
        or data[:4] != b"FILE"
    ):
        raise NtfsProbeUnavailable("Invalid FILE record segment")

    sequence, links, first_attribute, flags, used, allocated, base = struct.unpack_from(
        "<HHHHIIQ", data, 16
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
    if structural and include_runs:
        raise ValueError("MFT extent bootstrapping requires complete attributes")
    if base and not structural:
        raise NtfsProbeUnavailable("Extension FILE records require attribute-list resolution")
    base_reference = FileReference.unpack(base) if base else None
    if base_reference is not None and not base_reference.sequence:
        raise NtfsProbeUnavailable("Invalid extension base reference")
    if protected:
        data = _apply_update_sequence(data, first_attribute, used)

    names = []
    attributes, modified, logical_bytes, allocated_bytes = None, None, None, None
    runs = ()
    has_attribute_list = False
    extension_references = None
    resident_data = False
    data_flags = 0
    reparse_tag = None
    offset = first_attribute
    while offset + 4 <= used:
        (attribute_type,) = struct.unpack_from("<I", data, offset)
        if attribute_type == 0xFFFFFFFF:
            complete = base_reference is None and not has_attribute_list
            return FileRecord(
                sequence, bool(flags & 2), tuple(names),
                attributes | 0x400 if reparse_tag is not None and attributes is not None else attributes, modified,
                links, logical_bytes if complete else None, allocated_bytes if complete else None, runs,
                base_reference, complete, has_attribute_list, extension_references,
                resident_data and complete, data_flags if complete else 0, reparse_tag,
            )
        if offset + 16 > used:
            raise NtfsProbeUnavailable("Truncated attribute header")
        length, form, attribute_name_length = struct.unpack_from("<IBB", data, offset + 4)
        minimum = 64 if form == 1 else 24
        if length < minimum or length % 8 or offset + length > used or form not in (0, 1):
            raise NtfsProbeUnavailable("Invalid attribute bounds or form")
        if attribute_type == 0x20:
            if not structural:
                raise NtfsProbeUnavailable("Attribute lists require resolving other FILE records")
            if has_attribute_list or base_reference is not None or attribute_name_length:
                raise NtfsProbeUnavailable("Unexpected ATTRIBUTE_LIST attribute")
            has_attribute_list = True
            if form == 0:
                start, value_length = _resident_bounds(data, offset, length, 26, "ATTRIBUTE_LIST")
                extension_references = _decode_attribute_references(
                    data[start:start + value_length],
                )
        elif attribute_type == 0xC0:
            if form == 0:
                start, _ = _resident_bounds(data, offset, length, 8, "REPARSE_POINT")
                tag = struct.unpack_from("<I", data, start)[0]
            else:
                # The tag lives outside this FILE record. Keep the reparse guard.
                tag = 0
            reparse_tag = tag if reparse_tag is None or reparse_tag == tag else 0
        elif attribute_type == 0x10:
            if form or attribute_name_length or attributes is not None:
                raise NtfsProbeUnavailable("Unexpected STANDARD_INFORMATION attribute")
            start, _ = _resident_bounds(data, offset, length, 36, "STANDARD_INFORMATION")
            stamp = struct.unpack_from("<Q", data, start + 8)[0]
            modified = stamp // 10_000 - 11_644_473_600_000 if stamp else None
            attributes = struct.unpack_from("<I", data, start + 32)[0]
        elif attribute_type == 0x30:
            if form != 0 or attribute_name_length:
                raise NtfsProbeUnavailable("Unexpected FILE_NAME attribute form")
            value_length, value_offset = struct.unpack_from("<IH", data, offset + 16)
            if value_offset < 24 or value_length < 66 or value_offset + value_length > length:
                raise NtfsProbeUnavailable("Invalid FILE_NAME attribute bounds")
            start = offset + value_offset
            parent = _name_parent(struct.unpack_from("<Q", data, start)[0])
            name_length, namespace = struct.unpack_from("<BB", data, start + 64)
            name_end = 66 + 2 * name_length
            if not name_length or name_end > value_length or namespace > 3:
                raise NtfsProbeUnavailable("Invalid FILE_NAME name or namespace")
            name = data[start + 66:start + name_end].decode("utf-16-le", errors="surrogatepass")
            names.append(RecordName(parent, name, namespace))
        elif (
            attribute_type == 0x80 and not attribute_name_length
            and base_reference is None and not has_attribute_list
        ):
            if logical_bytes is not None:
                raise NtfsProbeUnavailable("Multiple unnamed DATA segments require resolution")
            attribute_flags = struct.unpack_from("<H", data, offset + 12)[0]
            if attribute_flags & ~(DATA_COMPRESSED | DATA_SPARSE):
                raise NtfsProbeUnavailable("Unsupported unnamed DATA flags")
            data_flags = attribute_flags
            if form == 0:
                # Windows may retain compression or sparse flags on DATA
                # after it becomes resident. Keep the flags for metric selection.
                if attribute_flags and not structural:
                    raise NtfsProbeUnavailable("Unexpected resident DATA flags")
                _, logical_bytes = _resident_bounds(data, offset, length, 0, "DATA")
                resident_data = True
                # FILE_STANDARD_INFO convention for resident data is not
                # inferred from the on-disk resident value length.
            else:
                lowest, highest, mapping = struct.unpack_from("<QqH", data, offset + 16)
                if lowest or not -1 <= highest < _REFERENCE_INDEX_MASK or not 64 <= mapping < length:
                    raise NtfsProbeUnavailable("Invalid or extended unnamed DATA mapping")
                allocated_bytes, logical_bytes, initialized = struct.unpack_from("<QQQ", data, offset + 40)
                if initialized > logical_bytes or logical_bytes >= 1 << 63 or allocated_bytes >= 1 << 63:
                    raise NtfsProbeUnavailable("Invalid unnamed DATA lengths")
                if highest == -1:
                    # An empty nonresident stream ends its mapping pairs immediately.
                    if (include_runs or attribute_flags or allocated_bytes or logical_bytes
                            or initialized or data[offset + mapping] != 0):
                        raise NtfsProbeUnavailable("Invalid empty unnamed DATA mapping")
                elif attribute_flags:
                    if mapping < 72 or include_runs:
                        raise NtfsProbeUnavailable("Unsupported sparse or compressed DATA mapping")
                    allocated_bytes = struct.unpack_from("<Q", data, offset + 64)[0]
                    if allocated_bytes >= 1 << 63:
                        raise NtfsProbeUnavailable("Invalid compressed or sparse allocation")
                elif allocated_bytes < logical_bytes:
                    raise NtfsProbeUnavailable("Invalid uncompressed DATA allocation")
                if include_runs:
                    runs = _decode_data_runs(data[offset + mapping:offset + length], highest + 1)
        offset += length
    raise NtfsProbeUnavailable("Missing FILE record attribute terminator")


def _decode_attribute_references(data):
    offset = 0
    references = {}
    while offset < len(data):
        if len(data) - offset < 26:
            raise NtfsProbeUnavailable("Truncated attribute list entry")
        kind, length, name_length, name_offset = struct.unpack_from("<IHBB", data, offset)
        if (
            not 0 < kind < 0xFFFFFFFF or not 26 <= length <= len(data) - offset or length % 8
            or (name_length and (name_offset < 26 or name_offset + 2 * name_length > length))
        ):
            raise NtfsProbeUnavailable("Invalid attribute list entry bounds")
        reference = FileReference.unpack(struct.unpack_from("<Q", data, offset + 16)[0])
        if not reference.sequence:
            raise NtfsProbeUnavailable("Invalid attribute list sequence")
        references[reference] = None
        offset += length
    return tuple(references)


def _resident_bounds(data, offset, length, minimum, name):
    value_length, value_offset = struct.unpack_from("<IH", data, offset + 16)
    if value_offset < 24 or value_length < minimum or value_offset + value_length > length:
        raise NtfsProbeUnavailable(f"Invalid {name} attribute bounds")
    return offset + value_offset, value_length


def _decode_data_runs(data, expected_clusters):
    """Read the non-sparse MFT stream's signed relative LCN mapping pairs."""
    cursor, cluster, coverage = 0, 0, 0
    runs = []
    while cursor < len(data):
        sizes = data[cursor]
        cursor += 1
        if not sizes:
            if coverage != expected_clusters:
                raise NtfsProbeUnavailable("MFT mapping does not cover its declared VCN range")
            return tuple(runs)
        length_bytes, delta_bytes = sizes & 15, sizes >> 4
        end = cursor + length_bytes + delta_bytes
        if not 1 <= length_bytes <= 8 or not 1 <= delta_bytes <= 8 or end > len(data):
            raise NtfsProbeUnavailable("Invalid or sparse MFT mapping pair")
        middle = cursor + length_bytes
        clusters = int.from_bytes(data[cursor:middle], "little")
        cluster += int.from_bytes(data[middle:end], "little", signed=True)
        coverage += clusters
        if not clusters or cluster < 0 or coverage > expected_clusters:
            raise NtfsProbeUnavailable("MFT mapping pair outside its cluster range")
        runs.append((cluster, clusters))
        cursor = end
    raise NtfsProbeUnavailable("Missing MFT mapping terminator")


def _apply_update_sequence(data, first_attribute, used=None):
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
    if count == 3 and used is not None:
        # A 1 KiB FILE segment has two protected sector tails. Both
        # marks must match even when decoding touches only one sector.
        if data[510:512] != sequence or data[1022:1024] != sequence:
            raise NtfsProbeUnavailable("FILE record update-sequence mismatch")
        if used <= 510:
            return data
        restored = bytearray(data)
        restored[510:512] = data[offset + 2:offset + 4]
        if used > 1022:
            restored[1022:1024] = data[offset + 4:offset + 6]
        return restored
    restore = used is None or used > _SEQUENCE_STRIDE - 2
    restored = bytearray(data) if restore else None
    for sector in range(1, count):
        tail = sector * _SEQUENCE_STRIDE - 2
        if data[tail:tail + 2] != sequence:
            raise NtfsProbeUnavailable("FILE record update-sequence mismatch")
        if restored is not None:
            replacement = offset + 2 * sector
            restored[tail:tail + 2] = data[replacement:replacement + 2]
    return restored if restored is not None else data


def decode_record_reply(
    data: bytes, geometry: VolumeGeometry, record_number: int, *, downward=False,
) -> tuple[FileReference, bytes]:
    if len(data) < _RECORD_OUTPUT_HEADER.size:
        raise NtfsProbeUnavailable("Truncated NTFS record reply")
    packed_reference, length = _RECORD_OUTPUT_HEADER.unpack_from(data)
    reference = FileReference.unpack(packed_reference)
    if reference.record_number > record_number or (not downward and reference.record_number != record_number):
        # FSCTL can return the closest in-use record at or below the request.
        raise NtfsProbeUnavailable("The requested record number was not returned")
    end = _RECORD_OUTPUT_HEADER.size + length
    if length != geometry.bytes_per_record or end > len(data):
        raise NtfsProbeUnavailable("Invalid NTFS record reply length")
    return reference, data[_RECORD_OUTPUT_HEADER.size:end]


@contextmanager
def _open_volume(drive):
    if not re.fullmatch(r"[a-zA-Z]:", drive):
        raise ValueError("Select an explicit local drive letter such as X:")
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

        yield kernel, device, ioctl
    finally:
        kernel.CloseHandle(device)


def _read_record_ioctl(ioctl, geometry, record_number, *, downward=False):
    request = struct.pack("<Q", record_number)
    # The documented buffer calculation includes C structure tail padding.
    reply = ioctl(_FSCTL_GET_NTFS_FILE_RECORD, request, 15 + geometry.bytes_per_record)
    return decode_record_reply(reply, geometry, record_number, downward=downward)


def read_test_volume_record(drive: str, record_number: int) -> tuple[VolumeGeometry, FileReference, bytes]:
    """Read one exact record, retaining the original IOCTL record bytes."""
    if type(record_number) is not int or not 0 <= record_number <= _REFERENCE_INDEX_MASK:
        raise ValueError("Invalid NTFS record number")
    with _open_volume(drive) as (_, _, ioctl):
        geometry = decode_volume_geometry(ioctl(_FSCTL_GET_NTFS_VOLUME_DATA, b"", 4096))
        reference, record = _read_record_ioctl(ioctl, geometry, record_number)
        return geometry, reference, record


@contextmanager
def read_mft_records(drive, cancelled, *, record_limit=None, structural=False, volume=None,
                     ioctl_only=False, raw_only=False, timing=None):
    """Yield volume geometry and decoded in-use MFT records."""
    if record_limit is not None and (type(record_limit) is not int or record_limit < 1):
        raise ValueError("Invalid NTFS sample limit")
    allow_ioctl = structural and record_limit is None and not raw_only
    if ioctl_only and not allow_ioctl:
        raise ValueError("Record IOCTL requires an unlimited structural scan")

    with (_open_volume(drive) if volume is None else nullcontext(volume)) as (kernel, device, ioctl):
        if timing is not None:
            ioctl = timing.wrap_read(ioctl)
        geometry = decode_volume_geometry(ioctl(_FSCTL_GET_NTFS_VOLUME_DATA, b"", 4096))
        sector, record = geometry.bytes_per_sector, geometry.bytes_per_record
        cluster, valid = geometry.bytes_per_cluster, geometry.mft_valid_bytes
        count = valid // record
        if (
            sector != _SEQUENCE_STRIDE or cluster % record or record % sector
            or not 6 <= count <= _MAX_MFT_RECORDS or valid % record
            or not 0 < geometry.mft_start_cluster < geometry.total_clusters
        ):
            raise NtfsProbeUnavailable("Unsupported geometry or oversized MFT")
        cancelled_check(cancelled)

        if not ioctl_only:
            read_bytes = _raw_mft_reader(kernel, device, geometry, cancelled, allow_ioctl=allow_ioctl)
            if timing is not None:
                read_bytes = timing.wrap_read(read_bytes)
            reference, ioctl_header = _read_record_ioctl(ioctl, geometry, 0)
            try:
                header_bytes = read_bytes(geometry.mft_start_cluster * cluster, record)
            except NtfsRawReadUnsupported:
                if raw_only:
                    raise
                # The driver supports record IOCTL but rejected the raw header read.
                del read_bytes
            else:
                header = _validated_mft_header(geometry, reference, ioctl_header, header_bytes)
                yield geometry, _iter_records(
                    geometry, header.data_runs, header_bytes, read_bytes, cancelled, record_limit, structural,
                )
                current = decode_volume_geometry(ioctl(_FSCTL_GET_NTFS_VOLUME_DATA, b"", 4096))
                if current != geometry or read_bytes(geometry.mft_start_cluster * cluster, record) != header_bytes:
                    raise NtfsProbeUnavailable("MFT geometry or extent map changed during the scan")
                return

        yield geometry, _iter_ioctl_records(geometry, ioctl, cancelled)
        current = decode_volume_geometry(ioctl(_FSCTL_GET_NTFS_VOLUME_DATA, b"", 4096))
        if current != geometry:
            raise NtfsProbeUnavailable("MFT geometry changed during record enumeration")


def _raw_mft_reader(kernel, device, geometry, cancelled, *, allow_ioctl):
    import ctypes
    from ctypes import wintypes

    sector, cluster = geometry.bytes_per_sector, geometry.bytes_per_cluster
    kernel.SetFilePointerEx.argtypes = [wintypes.HANDLE, ctypes.c_int64, ctypes.c_void_p, wintypes.DWORD]
    kernel.SetFilePointerEx.restype = wintypes.BOOL
    kernel.ReadFile.argtypes = [
        wintypes.HANDLE, ctypes.c_void_p, wintypes.DWORD,
        ctypes.POINTER(wintypes.DWORD), ctypes.c_void_p,
    ]
    kernel.ReadFile.restype = wintypes.BOOL
    storage = ctypes.create_string_buffer(_MFT_BATCH_BYTES + sector - 1)

    def raw_io_error():
        code = ctypes.get_last_error()
        error = ctypes.WinError(code)
        if allow_ioctl and code in (1, 50):
            raise NtfsRawReadUnsupported("Driver does not support raw MFT reads") from error
        raise error

    def read_bytes(offset, length):
        cancelled_check(cancelled)
        if (
            offset < 0 or offset % sector or not 0 < length <= _MFT_BATCH_BYTES
            or length % sector or offset + length > geometry.total_clusters * cluster
            or offset + length >= 1 << 63
        ):
            raise NtfsProbeUnavailable("MFT read outside the aligned volume range")
        if not kernel.SetFilePointerEx(device, offset, None, 0):
            raw_io_error()
        actual = wintypes.DWORD()
        aligned = (ctypes.addressof(storage) + sector - 1) & -sector
        if not kernel.ReadFile(device, aligned, length, ctypes.byref(actual), None):
            raw_io_error()
        if actual.value != length:
            raise NtfsProbeUnavailable("Short read from the MFT extent")
        return ctypes.string_at(aligned, length)

    return read_bytes


def _validated_mft_header(geometry, reference, ioctl_bytes, disk_bytes):
    observed = decode_file_record(ioctl_bytes, protected=False, include_runs=True)
    header = decode_file_record(disk_bytes, protected=True, include_runs=True)
    # Windows can leave the sequence bits in the returned reference zero.
    # Compare both FILE headers even when the outer reference omits a sequence.
    if (
        reference.record_number != 0
        or (reference.sequence and reference.sequence != header.sequence)
        or observed != header
        or not header.data_runs
        or header.data_runs[0][0] != geometry.mft_start_cluster
        or header.size != geometry.mft_valid_bytes
    ):
        raise NtfsProbeUnavailable("MFT extent map does not match the volume metadata")
    _validate_extents(header.data_runs, geometry)
    return header


def cancelled_check(cancelled):
    if cancelled.is_set():
        raise NtfsProbeUnavailable("NTFS scan cancelled")


def _validate_extents(runs, geometry):
    physical = sorted((start, start + count) for start, count in runs)
    previous_end, clusters = 0, 0
    for start, end in physical:
        if start < previous_end or end > geometry.total_clusters:
            raise NtfsProbeUnavailable("Overlapping or out-of-volume MFT extents")
        previous_end = end
        clusters += end - start
    if clusters * geometry.bytes_per_cluster < geometry.mft_valid_bytes:
        raise NtfsProbeUnavailable("MFT extents do not cover the initialized stream")


def _iter_records(geometry, runs, header, read_bytes, cancelled, record_limit=None, structural=False):
    record, cluster = geometry.bytes_per_record, geometry.bytes_per_cluster
    remaining = geometry.mft_valid_bytes
    if record_limit is not None:
        remaining = min(remaining, record * record_limit)
    number = 0
    for start, count in runs:
        extent = min(remaining, count * cluster)
        for offset in range(0, extent, _MFT_BATCH_BYTES):
            batch = read_bytes(start * cluster + offset, min(_MFT_BATCH_BYTES, extent - offset))
            for record_offset in range(0, len(batch), record):
                cancelled_check(cancelled)
                data = batch[record_offset:record_offset + record]
                if number == 0 and data != header:
                    raise NtfsProbeUnavailable("MFT base changed before the scan")
                if data[:4] == b"FILE":
                    if struct.unpack_from("<H", data, 22)[0] & 1:
                        yield number, decode_file_record(data, protected=True, structural=structural)
                elif any(data):
                    raise NtfsProbeUnavailable("Non-FILE record in the initialized MFT")
                number += 1
        remaining -= extent
        if not remaining:
            return
    raise NtfsProbeUnavailable("Truncated MFT stream")


def _iter_ioctl_records(geometry, ioctl, cancelled):
    ordinal = geometry.mft_valid_bytes // geometry.bytes_per_record - 1
    while ordinal >= 0:
        cancelled_check(cancelled)
        reference, data = _read_record_ioctl(ioctl, geometry, ordinal, downward=True)
        record = decode_file_record(data, protected=False, structural=True)
        if reference.sequence and reference.sequence != record.sequence:
            raise NtfsProbeUnavailable("NTFS record sequence changed during record enumeration")
        yield reference.record_number, record
        ordinal = reference.record_number - 1
