from contextlib import nullcontext
import ctypes
import struct
from threading import Event
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

from fileharbor import ntfs_scanner
from fileharbor.ntfs_probe import (
    FileReference,
    NtfsProbeUnavailable,
    VolumeGeometry,
    _decode_data_runs,
    _iter_ioctl_records,
    _iter_records,
    _validated_mft_header,
    decode_file_record,
)
from tests.test_ntfs_probe import (
    _attribute, _name_attribute, _protect, _record, _RECORD_SIZE, _SEQUENCE, _volume_data,
)


_RECORD_COUNT = 6
_CLUSTER = 4096
_FIRST_LCN = 16
_SECOND_LCN = 18
_VALID_BYTES = _RECORD_COUNT * _RECORD_SIZE
_GEOMETRY = VolumeGeometry(
    38, 512, _CLUSTER, _RECORD_SIZE, (3, 1), 256, _VALID_BYTES, _FIRST_LCN,
)
_RUNS = ((_FIRST_LCN, 1), (_SECOND_LCN, 1))


def _mft_data():
    pairs = bytes([0x11, 1, _FIRST_LCN, 0x11, 1, _SECOND_LCN - _FIRST_LCN, 0])
    data = bytearray(72)
    struct.pack_into("<IIB", data, 0, 0x80, len(data), 1)
    struct.pack_into("<QQH", data, 16, 0, 1, 64)
    struct.pack_into("<QQQ", data, 40, 2 * _CLUSTER, _VALID_BYTES, _VALID_BYTES)
    data[64:64 + len(pairs)] = pairs
    return data


def _attribute_reference(record_number, sequence, *, length=32):
    value = bytearray(32)
    struct.pack_into("<IH", value, 0, 0x30, length)
    struct.pack_into("<Q", value, 16, (sequence << 48) | record_number)
    return value


class _ReaderVolume:
    def __init__(self, *, fail_at=None, error=50, corrupt_raw=False):
        self.fail_at = fail_at
        self.error = error
        self.raw_lengths = []
        self.record_requests = []
        self.geometry_queries = 0
        self.kernel = SimpleNamespace(SetFilePointerEx=Mock(return_value=True), ReadFile=Mock(side_effect=self.read))
        self.geometry = _volume_data()
        struct.pack_into("<Q", self.geometry, 16, _GEOMETRY.total_clusters)
        struct.pack_into("<QQ", self.geometry, 56, _VALID_BYTES, _FIRST_LCN)
        self.header = _record([_mft_data()])
        self.root = _record([_attribute(0x10, bytes(36))], flags=3)
        active = _protect(_record([]))
        self.first_extent = _protect(self.header) + active * 3
        if corrupt_raw:
            self.first_extent[_RECORD_SIZE] = 0
        self.second_extent = active + _protect(self.root)

    def read(self, _device, buffer, length, actual, _overlapped):
        self.raw_lengths.append(length)
        number = len(self.raw_lengths)
        if number == self.fail_at:
            return False
        block = (_protect(self.header), self.first_extent, self.second_extent, _protect(self.header))[number - 1]
        ctypes.memmove(buffer, bytes(block), len(block))
        actual._obj.value = len(block)
        return True

    def ioctl(self, _code, request, _capacity):
        if not request:
            self.geometry_queries += 1
            return self.geometry
        number, = struct.unpack("<Q", request)
        self.record_requests.append(number)
        ordinal = 5 if number == 5 else 0
        record = self.root if ordinal else self.header
        return struct.pack("<QI", ordinal, len(record)) + record

    def prepare(self, **options):
        error = OSError("raw I/O failed")
        error.winerror = self.error
        with (
            patch.object(ntfs_scanner, "_open_volume", return_value=nullcontext((self.kernel, 1, self.ioctl))),
            patch.object(ntfs_scanner, "WindowsMetadata"),
            patch.object(ctypes, "get_last_error", return_value=self.error, create=True),
            patch.object(ctypes, "WinError", return_value=error, create=True),
        ):
            return ntfs_scanner.prepare_ntfs_scanner("D:\\", Event(), **options)


class NtfsReaderTests(unittest.TestCase):
    def test_structural_records_preserve_names_and_exact_extension_references(self):
        primary = _name_attribute(5, 5, "primary.bin", 1)
        alias = _name_attribute(11, 12, "second.bin", 1)
        primary_record = _protect(_record([
            _attribute(0x20, _attribute_reference(120, _SEQUENCE)
                       + _attribute_reference(190, _SEQUENCE + 1)),
            primary,
            _attribute(0x80, b"known only in strict standalone data"),
        ]))
        alias_record = _record([alias], base=(_SEQUENCE << 48) | 120)
        struct.pack_into("<H", alias_record, 16, _SEQUENCE + 1)

        base = decode_file_record(primary_record, protected=True, structural=True)
        extension = decode_file_record(_protect(alias_record), protected=True, structural=True)
        self.assertTrue(base.has_attribute_list)
        self.assertFalse(base.attributes_complete)
        self.assertIsNone(base.size)
        self.assertEqual(base.extension_references, (
            FileReference(120, _SEQUENCE), FileReference(190, _SEQUENCE + 1),
        ))
        self.assertEqual(base.names[0].text, "primary.bin")
        self.assertFalse(extension.attributes_complete)
        self.assertEqual(extension.sequence, _SEQUENCE + 1)
        self.assertEqual(extension.base_reference, FileReference(120, _SEQUENCE))
        self.assertEqual(extension.names[0].parent, FileReference(11, 12))
        self.assertEqual(extension.names[0].text, "second.bin")
        with self.assertRaisesRegex(NtfsProbeUnavailable, "Attribute lists"):
            decode_file_record(primary_record, protected=True)

    def test_structural_record_keeps_bounds_and_sequence_validation(self):
        for attributes, base, reason in (
            ([_attribute(0x20, _attribute_reference(7, 9, length=56))], 0, "bounds"),
            ([_attribute(0x20, _attribute_reference(7, 0))], 0, "sequence"),
            ([], 120, "base reference"),
        ):
            with self.subTest(reason=reason):
                with self.assertRaisesRegex(NtfsProbeUnavailable, reason):
                    decode_file_record(_protect(_record(attributes, base=base)),
                                       protected=True, structural=True)
        torn = _protect(_record([_attribute(0x20, _attribute_reference(190, 2))]))
        torn[-1] ^= 0xFF
        with self.assertRaisesRegex(NtfsProbeUnavailable, "update-sequence mismatch"):
            decode_file_record(torn, protected=True, structural=True)

    def test_raw_bootstrap_accepts_zero_outer_sequence_with_equivalent_headers(self):
        windows_header = _record([_mft_data()])
        decoded = _validated_mft_header(
            _GEOMETRY, FileReference(0, 0), windows_header, _protect(windows_header),
        )
        self.assertEqual(decoded.sequence, _SEQUENCE)
        self.assertEqual(decoded.data_runs, _RUNS)
        self.assertEqual(decoded.size, _VALID_BYTES)

    def test_empty_nonresident_data_requires_zero_lengths_and_no_clusters(self):
        data = bytearray(72)
        struct.pack_into("<IIB", data, 0, 0x80, len(data), 1)
        struct.pack_into("<QqH", data, 16, 0, -1, 64)
        record = _protect(_record([data]))
        decoded = decode_file_record(record, protected=True, structural=True)
        self.assertEqual((decoded.size, decoded.allocation, decoded.data_runs), (0, 0, ()))
        with self.assertRaisesRegex(NtfsProbeUnavailable, "empty unnamed DATA mapping"):
            decode_file_record(record, protected=True, include_runs=True)

        for field in (40, 48, 56, 64):
            with self.subTest(field=field):
                invalid_data = bytearray(data)
                invalid_data[field] = 1
                with self.assertRaisesRegex(NtfsProbeUnavailable, "Invalid .*DATA"):
                    decode_file_record(_protect(_record([invalid_data])), protected=True, structural=True)

    def test_structural_compression_flag_on_resident_data_keeps_allocation_unknown(self):
        data = bytearray(_attribute(0x80, b"resident"))
        struct.pack_into("<H", data, 12, 0x0001)
        record = _protect(_record([data]))
        decoded = decode_file_record(record, protected=True, structural=True)
        self.assertEqual(decoded.size, len(b"resident"))
        self.assertIsNone(decoded.allocation)
        with self.assertRaisesRegex(NtfsProbeUnavailable, "Unexpected resident DATA flags"):
            decode_file_record(record, protected=True)
        struct.pack_into("<H", data, 12, 0x8000)
        sparse = decode_file_record(_protect(_record([data])), protected=True, structural=True)
        self.assertEqual(sparse.data_flags, 0x8000)
        self.assertIsNone(sparse.allocation)

    def test_raw_bootstrap_rejects_outer_or_inner_sequence_disagreement(self):
        windows_header = _record([_mft_data()])
        with self.assertRaisesRegex(NtfsProbeUnavailable, "does not match"):
            _validated_mft_header(
                _GEOMETRY, FileReference(0, _SEQUENCE + 1), windows_header, _protect(windows_header),
            )
        disk_header = bytearray(windows_header)
        struct.pack_into("<H", disk_header, 16, _SEQUENCE + 1)
        with self.assertRaisesRegex(NtfsProbeUnavailable, "does not match"):
            _validated_mft_header(
                _GEOMETRY, FileReference(0, 0), windows_header, _protect(disk_header),
            )

    def test_runlist_allows_negative_lcn_delta_except_underflow(self):
        self.assertEqual(_decode_data_runs(bytes([0x11, 12, 24, 0x11, 3, 0xF9, 0]), 15),
                         ((24, 12), (17, 3)))
        for data, reason in (
            (bytes([0x11, 1, 0xFF, 0]), "outside"),
            (bytes([0x01, 1, 0]), "sparse"),
            (bytes([0x11, 1, 7]), "terminator"),
        ):
            with self.subTest(data=data):
                with self.assertRaisesRegex(NtfsProbeUnavailable, reason):
                    _decode_data_runs(data, 1)

    def test_small_sample_limits_physical_reads_across_fragmented_extents(self):
        header = _protect(_record([_mft_data()]))
        in_use = _protect(_record([]))
        unused = _protect(_record([], flags=0))
        fragments = {
            _FIRST_LCN * _CLUSTER: header + in_use + unused + in_use,
            _SECOND_LCN * _CLUSTER: in_use + in_use,
        }
        calls = []

        def read_bytes(offset, length):
            calls.append((offset, length))
            return fragments[offset][:length]

        output = list(_iter_records(_GEOMETRY, _RUNS, header, read_bytes, Event(), record_limit=5))
        self.assertEqual([ordinal for ordinal, _ in output], [0, 1, 3, 4])
        self.assertEqual(calls, [
            (_FIRST_LCN * _CLUSTER, _CLUSTER),
            (_SECOND_LCN * _CLUSTER, _RECORD_SIZE),
        ])

    def test_ioctl_reads_every_active_record_in_descending_order(self):
        requests = []
        record = _record([])

        def ioctl(_code, request, _capacity):
            number, = struct.unpack("<Q", request)
            requests.append(number)
            returned = {5: 5, 4: 2, 1: 0}[number]
            return struct.pack("<QI", returned, len(record)) + record

        decoded = list(_iter_ioctl_records(_GEOMETRY, ioctl, Event()))
        self.assertEqual(requests, [5, 4, 1])
        self.assertEqual([number for number, _ in decoded], [5, 2, 0])
        self.assertTrue(all(record.sequence == _SEQUENCE for _, record in decoded))

        def invalid(_code, request, _capacity):
            number, = struct.unpack("<Q", request)
            return struct.pack("<QI", number + 1, len(record)) + record

        with self.assertRaisesRegex(NtfsProbeUnavailable, "requested record number"):
            list(_iter_ioctl_records(_GEOMETRY, invalid, Event()))

    def test_structural_scan_uses_ioctl_when_driver_rejects_raw_header(self):
        for error in (1, 50):
            with self.subTest(error=error):
                volume = _ReaderVolume(fail_at=1, error=error)
                self.assertEqual(volume.prepare().errors, 0)
                self.assertEqual(volume.raw_lengths, [_RECORD_SIZE])
                self.assertEqual(volume.record_requests, [0, 5, 4])
                self.assertEqual(volume.geometry_queries, 2)

    def test_explicit_mft_readers_do_not_switch_transports(self):
        raw = _ReaderVolume(fail_at=3, error=50)
        with self.assertRaisesRegex(NtfsProbeUnavailable, "OS error 50"):
            raw.prepare(reader="raw")
        self.assertEqual(raw.record_requests, [0])
        ioctl = _ReaderVolume()
        self.assertEqual(ioctl.prepare(reader="ioctl").errors, 0)
        self.assertEqual(ioctl.raw_lengths, [])
        self.assertEqual(ioctl.record_requests, [5, 4])

    def test_structural_scan_restarts_ioctl_after_late_raw_failure(self):
        reads = [_RECORD_SIZE, _CLUSTER, _VALID_BYTES - _CLUSTER, _RECORD_SIZE]
        for fail_at in (2, 3, 4):
            with self.subTest(fail_at=fail_at):
                volume = _ReaderVolume(fail_at=fail_at)
                self.assertEqual(volume.prepare().errors, 0)
                self.assertEqual(volume.raw_lengths, reads[:fail_at])
                self.assertEqual(volume.record_requests, [0, 5, 4])
                self.assertEqual(volume.geometry_queries, 4 if fail_at == 4 else 3)

    def test_structural_scan_does_not_retry_access_denied_or_invalid_record(self):
        for fail_at in (1, 3):
            with self.subTest(fail_at=fail_at):
                volume = _ReaderVolume(fail_at=fail_at, error=5)
                with self.assertRaisesRegex(NtfsProbeUnavailable, "OS error 5"):
                    volume.prepare()
                self.assertEqual(volume.record_requests, [0])

        volume = _ReaderVolume(corrupt_raw=True)
        with self.assertRaisesRegex(NtfsProbeUnavailable, "Non-FILE record"):
            volume.prepare()
        self.assertEqual(volume.record_requests, [0])
