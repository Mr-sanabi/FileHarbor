import struct
from threading import Event
import unittest

from fileharbor.ntfs_probe import (
    FileReference,
    NtfsProbeUnavailable,
    VolumeGeometry,
    _decode_data_runs,
    _iter_records,
    _validated_mft_header,
)
from tests.test_ntfs_probe import _protect, _record, _RECORD_SIZE, _SEQUENCE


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


class NtfsReaderTests(unittest.TestCase):
    def test_raw_bootstrap_accepts_zero_outer_sequence_with_equivalent_headers(self):
        windows_header = _record([_mft_data()])
        decoded = _validated_mft_header(
            _GEOMETRY, FileReference(0, 0), windows_header, _protect(windows_header),
        )
        self.assertEqual(decoded.sequence, _SEQUENCE)
        self.assertEqual(decoded.data_runs, _RUNS)
        self.assertEqual(decoded.size, _VALID_BYTES)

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
