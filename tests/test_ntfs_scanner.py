"""Verify proposed MFT selection against an authorized directory view."""

from contextlib import contextmanager
from pathlib import Path
from threading import Event
from types import SimpleNamespace
import unittest
from unittest.mock import MagicMock, patch

from fileharbor.main import run_window
from fileharbor.ntfs_probe import FileRecord, FileReference, NtfsProbeUnavailable, RecordName
from fileharbor.ntfs_scanner import prepare_ntfs_scanner
from fileharbor.tree_scan import Entry


_ROOT = "C:\\"
_PROJECT = _ROOT + "Project"
_DOCS = _PROJECT + "\\docs"
_LINK = _PROJECT + "\\redirected"
_TIME = 123_456
_IDENTITY = (7, b"authorized-file")
_PROJECT_REFERENCE = FileReference(41, 2)
_DOCS_REFERENCE = FileReference(42, 3)


def directory(name, *, skip=False):
    return Entry(name, True, 0, None if skip else 0, _TIME, skip=skip, link=skip)


def file(name, identity=_IDENTITY, size=6, allocated=4096):
    return Entry(name, False, size, allocated, _TIME, identity)


def record_name(parent, text, namespace=1):
    return RecordName(parent, text, namespace)


class FixtureStandard:
    def __init__(self):
        self.visited = []
        self.directories = {
            _PROJECT: [directory("docs"), directory("redirected", skip=True), file("first.bin")],
            _DOCS: [file("second.bin")],
        }

    def root(self, path):
        if path not in (_ROOT, _PROJECT):
            raise PermissionError("a path that must stay out of public errors")
        return directory(path if path == _ROOT else "Project")

    def entries(self, path, cancelled):
        self.visited.append(path)
        if path not in self.directories:
            raise PermissionError("a path that must stay out of public errors")
        yield from self.directories[path]


class NtfsScannerTests(unittest.TestCase):
    def setUp(self):
        self.standard = FixtureStandard()
        self.cancelled = Event()
        volume_root = FileReference(5, 1)
        self.records = [
            (5, FileRecord(1, True, (record_name(volume_root, "."),), 16, _TIME)),
            (41, FileRecord(2, True, (record_name(volume_root, "Project"),), 16, _TIME)),
            (42, FileRecord(3, True, (record_name(_PROJECT_REFERENCE, "docs"),), 16, _TIME)),
            (43, FileRecord(4, True, (record_name(_PROJECT_REFERENCE, "redirected"),), 0x410, _TIME)),
            (50, FileRecord(5, False, (
                record_name(_PROJECT_REFERENCE, "first.bin"),
                record_name(_DOCS_REFERENCE, "second.bin"),
                record_name(_DOCS_REFERENCE, "SECOND~1.BIN", namespace=2),
            ), 0, _TIME, 2, 6, 4096)),
            (99, FileRecord(1, False, (record_name(_PROJECT_REFERENCE, "raw-only.bin"),), 0, _TIME, 1, 0, 0)),
        ]

    def prepare(self, path=_PROJECT):
        @contextmanager
        def volume(drive, cancelled):
            self.assertEqual(drive, "C:")
            self.assertIs(cancelled, self.cancelled)
            yield None, iter(self.records)

        with (
            patch("fileharbor.ntfs_scanner.StandardScanner", return_value=self.standard),
            patch("fileharbor.ntfs_scanner.read_mft_records", side_effect=volume),
        ):
            return prepare_ntfs_scanner(path, self.cancelled)

    def test_scoped_tree_retains_hard_links_without_exposing_raw_paths(self):
        scanner = self.prepare()
        self.assertEqual(scanner.root(_PROJECT), self.standard.root(_PROJECT))
        children = list(scanner.entries(_PROJECT, self.cancelled))
        nested = list(scanner.entries(_DOCS, self.cancelled))
        self.assertEqual([entry.name for entry in children], ["docs", "redirected", "first.bin"])
        self.assertEqual([entry.name for entry in nested], ["second.bin"])
        self.assertEqual(children[-1].identity, nested[0].identity)
        self.assertEqual(self.standard.visited, [_PROJECT, _DOCS])
        with self.assertRaises(NtfsProbeUnavailable):
            list(scanner.entries(_LINK, self.cancelled))
        with self.assertRaises(NtfsProbeUnavailable):
            scanner.root(_ROOT)

    def test_cancelled_candidate_publishes_no_entries(self):
        self.cancelled.set()
        with self.assertRaisesRegex(NtfsProbeUnavailable, "cancelled"):
            self.prepare()
        self.assertEqual(self.standard.visited, [])

    def test_denied_ancestor_blocks_volume_open(self):
        with (
            patch("fileharbor.ntfs_scanner.StandardScanner", return_value=self.standard),
            patch("fileharbor.ntfs_scanner.read_mft_records") as open_volume,
        ):
            with self.assertRaises(NtfsProbeUnavailable):
                prepare_ntfs_scanner(_LINK + "\\nested", self.cancelled)
            open_volume.assert_not_called()

    def test_does_not_match_an_old_parent_sequence(self):
        self.records[2] = (
            42, FileRecord(3, True, (record_name(FileReference(41, 1), "docs"),), 16, _TIME),
        )
        with self.assertRaisesRegex(NtfsProbeUnavailable, "missing from the MFT"):
            self.prepare()

    def test_unknown_resident_allocation_uses_the_authorized_observation(self):
        ordinal, raw = self.records[4]
        self.records[4] = ordinal, FileRecord(raw.sequence, False, raw.names, 0, _TIME, 2, 6)
        scanner = self.prepare()
        self.assertEqual(list(scanner.entries(_DOCS, self.cancelled))[0].allocated, 4096)

    def test_disagreeing_allocation_rejects_candidate(self):
        self.standard.directories[_DOCS] = [file("second.bin", allocated=8192)]
        with self.assertRaisesRegex(NtfsProbeUnavailable, "allocation differs"):
            self.prepare()

    def test_mft_alias_cannot_use_a_different_authorized_file_identity(self):
        self.standard.directories[_DOCS] = [file("second.bin", identity=(7, b"another-file"))]
        with self.assertRaisesRegex(NtfsProbeUnavailable, "different Win32"):
            self.prepare()

    def test_denied_directory_rejects_candidate_with_sanitized_error(self):
        del self.standard.directories[_DOCS]
        with self.assertRaisesRegex(NtfsProbeUnavailable, r"^MFT volume or Win32 parity access failed \(OS error"):
            self.prepare()

    def test_disagreement_in_reparse_flags_cannot_open_another_branch(self):
        self.standard.directories[_PROJECT][1] = directory("redirected")
        with self.assertRaisesRegex(NtfsProbeUnavailable, "traversal flags differ"):
            self.prepare()
        self.assertEqual(self.standard.visited, [_PROJECT])

    def test_launcher_registers_provider_only_when_explicitly_enabled(self):
        for enabled in (False, True):
            with (
                self.subTest(enabled=enabled),
                patch("fileharbor.main.Application"),
                patch("fileharbor.main.expose_window_controls"),
                patch("fileharbor.main.TreeWebApi"),
                patch("fileharbor.tree_session.TreeScanSession") as create_session,
            ):
                args = SimpleNamespace(
                    experimental_mft=enabled, scan_root=[Path(_PROJECT)],
                    software_rendering=False, debug=False,
                )
                run_window(MagicMock(), Path("index.html"), args, Path("catalog.sqlite3"))
                expected = {"prepare_mft": prepare_ntfs_scanner} if enabled else {}
                create_session.assert_called_once_with(**expected)
