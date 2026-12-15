import ctypes
import os
import struct
import unittest
from unittest.mock import Mock, patch

from fileharbor.ntfs_probe import (
    FileReference,
    NtfsProbeUnavailable,
    RecordName,
    VolumeGeometry,
    decode_file_record,
    decode_record_reply,
    decode_volume_geometry,
    read_test_volume_record,
)


_RECORD_SIZE = 1024
_VOLUME_SERIAL = 123456
_RECORD_NUMBER = 938
_SEQUENCE = 23


def _attribute(kind, value):
    length = (24 + len(value) + 7) & ~7
    attribute = bytearray(length)
    struct.pack_into("<II", attribute, 0, kind, length)
    struct.pack_into("<IH", attribute, 16, len(value), 24)
    attribute[24:24 + len(value)] = value
    return attribute


def _name_attribute(parent_number, sequence, name, namespace):
    encoded = name.encode("utf-16-le")
    value = bytearray(66 + len(encoded))
    struct.pack_into("<Q", value, 0, (sequence << 48) | parent_number)
    struct.pack_into("<BB", value, 64, len(encoded) // 2, namespace)
    value[66:] = encoded
    return _attribute(0x30, value)


def _record(attributes, *, offset=56, flags=1, base=0):
    record = bytearray(_RECORD_SIZE)
    used = offset + sum(map(len, attributes)) + 4
    struct.pack_into("<4sHH", record, 0, b"FILE", 48, 3)
    struct.pack_into("<H2xHHIIQ", record, 16, _SEQUENCE, offset, flags, used, _RECORD_SIZE, base)
    for attribute in attributes:
        record[offset:offset + len(attribute)] = attribute
        offset += len(attribute)
    struct.pack_into("<I", record, offset, 0xFFFFFFFF)
    return record


def _protect(record):
    data = bytearray(record)
    struct.pack_into("<H", data, 48, 0xAF19)
    for sector in range(1, 3):
        tail = 512 * sector - 2
        replacement = 48 + sector * 2
        data[replacement:replacement + 2] = data[tail:tail + 2]
        data[tail:tail + 2] = data[48:50]
    return data


def _volume_data(*, sector=512, cluster=4096, record=_RECORD_SIZE, version=(3, 1)):
    volume = bytearray(104)
    struct.pack_into("<Q", volume, 0, _VOLUME_SERIAL)
    struct.pack_into("<III", volume, 40, sector, cluster, record)
    struct.pack_into("<IHH", volume, 96, 8, *version)
    return volume


class NtfsProbeTests(unittest.TestCase):
    def test_decodes_geometry_and_names_including_parent_sequences_and_namespaces(self):
        geometry = decode_volume_geometry(_volume_data())
        self.assertEqual(geometry, VolumeGeometry(_VOLUME_SERIAL, 512, 4096, _RECORD_SIZE, (3, 1)))

        data = _record([
            _name_attribute(5, 1, "REPORT~1.TXT", 2),
            _name_attribute(5, 1, "Русский-🙂.txt", 1),
            _name_attribute(187, 7, "report-copy", 3),
        ], flags=3)
        decoded = decode_file_record(data, protected=False)
        self.assertEqual(decoded.sequence, _SEQUENCE)
        self.assertTrue(decoded.directory)
        self.assertEqual(decoded.names, (
            RecordName(FileReference(5, 1), "REPORT~1.TXT", 2),
            RecordName(FileReference(5, 1), "Русский-🙂.txt", 1),
            RecordName(FileReference(187, 7), "report-copy", 3),
        ))

    def test_restores_utf16_name_crossing_protected_stride(self):
        data = _record([_name_attribute(77, 9, "ABC-имя", 1)], offset=416)
        protected = _protect(data)
        self.assertNotEqual(protected[510:512], data[510:512])
        self.assertEqual(decode_file_record(protected, protected=True).names[0].text, "ABC-имя")

    def test_rejects_torn_stride_and_out_of_bounds_sequence_array(self):
        good = _protect(_record([_name_attribute(77, 9, "file", 1)]))
        damaged = bytearray(good)
        damaged[-2:] = b"\x00\x00"
        with self.assertRaisesRegex(NtfsProbeUnavailable, "mismatch"):
            decode_file_record(damaged, protected=True)
        struct.pack_into("<H", good, 6, 1000)
        with self.assertRaisesRegex(NtfsProbeUnavailable, "array"):
            decode_file_record(good, protected=True)

    def test_rejects_extension_attribute_list_and_unused_record(self):
        for data, reason in (
            (_record([], base=4), "Extension"),
            (_record([_attribute(0x20, b"")]), "Attribute list"),
            (_record([], flags=0), "not in use"),
        ):
            with self.subTest(reason=reason):
                with self.assertRaisesRegex(NtfsProbeUnavailable, reason):
                    decode_file_record(data, protected=False)

    def test_decodes_reparse_point_flag_in_extension_without_standard_information(self):
        data = _record([_attribute(0xC0, struct.pack("<IHH", 0xA0000003, 0, 0))], base=(1 << 48) | 50)
        decoded = decode_file_record(data, protected=False, structural=True)
        self.assertTrue(decoded.reparse_point)
        self.assertEqual(decoded.reparse_tag, 0xA0000003)
        self.assertIsNone(decoded.attributes)

    def test_rejects_invalid_record_or_attribute_bounds(self):
        data = _record([_name_attribute(5, 2, "root", 1)])
        cases = []
        for offset, value, reason in (
            (24, _RECORD_SIZE + 1, "FILE record bounds"),
            (60, 0, "attribute bounds"),
            (72, 400, "FILE_NAME attribute bounds"),
        ):
            malformed = bytearray(data)
            struct.pack_into("<I", malformed, offset, value)
            cases.append((malformed, reason))
        cases.append((data[:-1], "Invalid FILE record segment"))
        for malformed, reason in cases:
            with self.subTest(reason=reason):
                with self.assertRaisesRegex(NtfsProbeUnavailable, reason):
                    decode_file_record(malformed, protected=False)

    def test_rejects_incomplete_unsupported_or_excessive_geometry(self):
        for data, reason in (
            (_volume_data()[:96], "incomplete"),
            (_volume_data(version=(4, 0)), "version"),
            (_volume_data(record=131072), "geometry"),
            (_volume_data(sector=1024, cluster=512), "geometry"),
        ):
            with self.subTest(reason=reason):
                with self.assertRaisesRegex(NtfsProbeUnavailable, reason):
                    decode_volume_geometry(data)

    def test_accepts_exact_ioctl_record_and_rejects_backtracking_and_truncation(self):
        geometry = decode_volume_geometry(_volume_data())
        record = _record([_name_attribute(5, 1, "hello", 1)])
        reply = struct.pack("<QI", _SEQUENCE << 48 | _RECORD_NUMBER, len(record)) + record
        reference, body = decode_record_reply(reply, geometry, _RECORD_NUMBER)
        self.assertEqual(reference, FileReference(_RECORD_NUMBER, _SEQUENCE))
        self.assertEqual(body, record)
        with self.assertRaisesRegex(NtfsProbeUnavailable, "requested record"):
            decode_record_reply(reply, geometry, _RECORD_NUMBER + 1)
        with self.assertRaisesRegex(NtfsProbeUnavailable, "reply length"):
            decode_record_reply(reply[:-1], geometry, _RECORD_NUMBER)

    def test_rejects_ambiguous_path_and_out_of_range_ordinal_before_opening(self):
        for drive, number in (("X:\\folder", 3), ("X:", -1), ("X:", 1 << 48), ("X:", True)):
            with self.subTest(drive=drive, number=number):
                with self.assertRaises(ValueError):
                    read_test_volume_record(drive, number)

    @unittest.skipUnless(os.name == "nt", "Windows ctypes ABI")
    def test_device_probe_opens_for_read_and_queries_only_one_explicit_record(self):
        record = _record([_name_attribute(5, 1, "hello", 1)])
        reply = struct.pack("<QI", _SEQUENCE << 48 | _RECORD_NUMBER, len(record)) + record
        kernel = Mock()
        kernel.GetDriveTypeW.return_value = 3
        kernel.CreateFileW.return_value = 17
        calls = []

        def ioctl(handle, code, source, length, output, capacity, transferred, overlapped):
            payload = ctypes.string_at(source, length) if length else b""
            calls.append((handle, code, payload, capacity, overlapped))
            data = _volume_data() if code == 0x90064 else reply
            ctypes.memmove(output, bytes(data), len(data))
            transferred._obj.value = len(data)
            return True

        kernel.DeviceIoControl.side_effect = ioctl
        with patch.object(ctypes, "WinDLL", return_value=kernel):
            geometry, reference, body = read_test_volume_record("X:", _RECORD_NUMBER)
        kernel.GetDriveTypeW.assert_called_once_with("X:\\")
        kernel.CreateFileW.assert_called_once_with(r"\\.\X:", 0x80000000, 3, None, 3, 0, None)
        kernel.CloseHandle.assert_called_once_with(17)
        self.assertEqual(calls, [
            (17, 0x90064, b"", 4096, None),
            (17, 0x90068, struct.pack("<Q", _RECORD_NUMBER), _RECORD_SIZE + 15, None),
        ])
        self.assertEqual(geometry.bytes_per_record, _RECORD_SIZE)
        self.assertEqual(reference, FileReference(_RECORD_NUMBER, _SEQUENCE))
        self.assertEqual(body, record)
