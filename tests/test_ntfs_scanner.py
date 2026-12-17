"""Verify the independent MFT tree and its opt-in Windows fixture comparison."""

from contextlib import contextmanager
from dataclasses import replace
import os
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Event
from types import SimpleNamespace
import unittest
from unittest.mock import MagicMock, call, patch

from fileharbor.main import run_window
from fileharbor.ntfs_probe import FileRecord, FileReference, NtfsProbeUnavailable, RecordName
from fileharbor.ntfs_scanner import prepare_ntfs_scanner
from fileharbor.tree_model import ScanTree
from fileharbor.tree_scan import StandardScanner
from fileharbor.windows_metadata import COMPRESSED, DIRECTORY, REPARSE, SPARSE


_ROOT = "C:\\"
_PROJECT = _ROOT + "Project"
_TIME = 123_456
_SERIAL = 7
_HANDLE = 11
_PROJECT_REF = FileReference(41, 2)
_DOCS_REF = FileReference(42, 3)
_FILE_REF = FileReference(50, 5)


def observe(model):
    fields = ("kind", "size", "allocated", "hardlink_alias", "partial", "allocated_partial", "link")
    observed = {}
    for node_id in range(1, len(model.nodes)):
        relative = os.path.relpath(model.path(node_id), model.root_path)
        node = model.dto(node_id)
        observed[relative] = tuple(node[field] for field in fields)
    return observed


class NtfsScannerTests(unittest.TestCase):
    def setUp(self):
        self.cancelled = Event()
        self.metadata = MagicMock()
        self.metadata.ntfs_metrics.return_value = (6, 4096, _TIME, 0)
        self.metadata.path_identity.side_effect = lambda _: (_SERIAL, _PROJECT_REF.packed().to_bytes(16, "little"))
        volume_root = FileReference(5, 1)
        blocked = FileReference(43, 4)
        self.records = [
            (5, FileRecord(1, True, (), DIRECTORY, _TIME)),
            (41, FileRecord(2, True, (RecordName(volume_root, "Project", 1),), DIRECTORY, _TIME)),
            (42, FileRecord(3, True, (RecordName(_PROJECT_REF, "docs", 1),), DIRECTORY, _TIME)),
            (43, FileRecord(4, True, (RecordName(_PROJECT_REF, "redirected", 1),), DIRECTORY | REPARSE, _TIME)),
            (50, FileRecord(5, False, (
                RecordName(_PROJECT_REF, "first.bin", 1),
                RecordName(_DOCS_REF, "second.bin", 1),
                RecordName(_DOCS_REF, "SECOND~1.BIN", 2),
            ), 0, _TIME, 3, 6, 4096)),
            (99, FileRecord(1, False, (RecordName(_PROJECT_REF, "raw-only.bin", 1),), 0, _TIME, 1, 0, 0)),
            (100, FileRecord(1, False, (RecordName(volume_root, "outside.bin", 1),), 0, _TIME, 1, 0, 0)),
            (101, FileRecord(1, False, (RecordName(blocked, "hidden.bin", 1),), 0, _TIME, 1, 0, 0)),
        ]

    def prepare(self, path=_PROJECT):
        volume = MagicMock(), _HANDLE, MagicMock()

        @contextmanager
        def open_volume(drive):
            self.assertEqual(drive, "C:")
            yield volume

        @contextmanager
        def read_records(drive, cancelled, *, structural, volume):
            self.assertEqual(drive, "C:")
            self.assertIs(cancelled, self.cancelled)
            self.assertTrue(structural)
            self.assertEqual(volume[1], _HANDLE)
            yield SimpleNamespace(serial=_SERIAL), iter(self.records)

        with (
            patch("fileharbor.ntfs_scanner._open_volume", side_effect=open_volume),
            patch("fileharbor.ntfs_scanner.WindowsMetadata", return_value=self.metadata),
            patch("fileharbor.ntfs_scanner.read_mft_records", side_effect=read_records),
            patch.object(StandardScanner, "root", side_effect=AssertionError("unexpected Standard root query")),
            patch.object(StandardScanner, "entries", side_effect=AssertionError("unexpected Standard enumeration")),
        ):
            return prepare_ntfs_scanner(path, self.cancelled)

    def replace_shared_file(self, **changes):
        ordinal, record = self.records[4]
        self.records[4] = ordinal, replace(record, **changes)

    def test_wof_uses_visible_stream_metrics_instead_of_skipping_the_file(self):
        self.replace_shared_file(attributes=REPARSE, reparse_tag=0x80000017, size=0, allocation=0)
        self.metadata.ntfs_metrics.return_value = (6, 8192, _TIME, 0)
        prepared = self.prepare()
        node = next(node for node in prepared.model.nodes[1:] if node.name == "first.bin")
        self.assertEqual((node.size, node.skip, node.link), (6, False, False))
        self.assertEqual(prepared.model.nodes[1].allocated, 8192)
        self.metadata.ntfs_metrics.assert_any_call(_HANDLE, _FILE_REF.packed())

    def test_wof_keeps_unknown_metrics_when_safe_win32_query_fails(self):
        self.replace_shared_file(attributes=REPARSE, reparse_tag=0x80000017, size=0, allocation=0)
        self.metadata.ntfs_metrics.side_effect = OSError("metadata unavailable")
        prepared = self.prepare()
        observed = observe(prepared.model)
        self.assertEqual(observed["first.bin"][1:3], (None, None))
        self.assertTrue(observed["first.bin"][-1])
        self.assertEqual(prepared.errors, 2)

    def test_scoped_tree_retains_hardlinks_and_omits_dos_alias_and_other_branches(self):
        prepared = self.prepare()
        model = prepared.model
        observed = observe(model)
        nested = os.path.join("docs", "second.bin")
        self.assertEqual(set(observed), {".", "docs", "redirected", "first.bin", nested, "raw-only.bin"})
        self.assertEqual(observed["."][:3], ("directory", 12, 4096))
        self.assertEqual(observed["first.bin"][:4], ("file", 6, 0, True))
        self.assertEqual(observed[nested][:4], ("file", 6, 4096, False))
        self.assertEqual(observed["redirected"], ("directory", 0, None, False, True, True, True))
        self.assertEqual((prepared.skipped, prepared.errors), (1, 0))
        group, = model.hardlinks.values()
        self.assertEqual(len(group.members), 2)
        self.metadata.ntfs_metrics.assert_not_called()
        self.metadata.path_identity.assert_called_once_with(_PROJECT)

    def test_dos_name_does_not_make_a_single_file_a_hardlink_group(self):
        first = self.records[4][1].names[0]
        self.replace_shared_file(links=2, names=(first, RecordName(_PROJECT_REF, "FIRST~1.BIN", 2)))
        model = self.prepare().model
        self.assertEqual(model.hardlinks, {})
        self.assertEqual(observe(model)["first.bin"][:4], ("file", 6, 4096, False))

    def test_cancelled_candidate_never_opens_volume(self):
        self.cancelled.set()
        with (
            patch("fileharbor.ntfs_scanner._open_volume") as open_volume,
            self.assertRaisesRegex(NtfsProbeUnavailable, "cancelled"),
        ):
            prepare_ntfs_scanner(_PROJECT, self.cancelled)
        open_volume.assert_not_called()

    def test_cancelled_during_metrics_aborts_preparation(self):
        self.replace_shared_file(allocation=None)

        def cancel(*args):
            self.cancelled.set()
            return 6, 4096, _TIME, 0

        self.metadata.ntfs_metrics.side_effect = cancel
        with self.assertRaisesRegex(NtfsProbeUnavailable, "cancelled"):
            self.prepare()
        self.metadata.ntfs_metrics.assert_called_once_with(_HANDLE, _FILE_REF.packed())

    def test_reparse_ancestor_cannot_be_used_as_selected_path(self):
        with self.assertRaisesRegex(NtfsProbeUnavailable, "reparse point"):
            self.prepare(_PROJECT + "\\redirected\\nested")
        self.metadata.path_identity.assert_not_called()
        self.metadata.ntfs_metrics.assert_not_called()

    def test_reparse_metadata_in_extension_blocks_descent(self):
        ordinal, directory = self.records[2]
        extension = FileReference(102, 9)
        self.records[2] = ordinal, replace(
            directory, has_attribute_list=True, extension_references=(_DOCS_REF, extension),
        )
        self.records.append((102, FileRecord(
            9, False, (), base_reference=_DOCS_REF, attributes_complete=False, reparse_tag=0xA0000003,
        )))
        prepared = self.prepare()
        observed = observe(prepared.model)
        self.assertEqual(prepared.skipped, 2)
        self.assertTrue(observed["docs"][-1])
        self.assertNotIn(os.path.join("docs", "second.bin"), observed)
        with self.assertRaisesRegex(NtfsProbeUnavailable, "reparse point"):
            self.prepare(_PROJECT + "\\docs")

    def test_does_not_match_an_old_parent_sequence(self):
        ordinal, record = self.records[2]
        self.records[2] = ordinal, replace(record, names=(RecordName(FileReference(41, 1), "docs", 1),))
        with self.assertRaisesRegex(NtfsProbeUnavailable, "absent or ambiguous"):
            self.prepare(_PROJECT + "\\docs")

    def test_scoped_tree_marks_names_with_a_stale_parent_as_partial(self):
        self.records.append((102, FileRecord(
            1, False, (RecordName(FileReference(41, 1), "detached.bin", 1),), 0, _TIME, 1, 0, 0,
        )))
        prepared = self.prepare()
        observed = observe(prepared.model)
        self.assertNotIn("detached.bin", observed)
        self.assertTrue(observed["."][4])
        self.assertEqual(prepared.errors, 1)

    def test_selected_path_must_still_match_its_mft_identity(self):
        self.metadata.path_identity.side_effect = FileNotFoundError("case-sensitive path missing")
        with self.assertRaisesRegex(NtfsProbeUnavailable, "selected NTFS directory reference"):
            self.prepare(_ROOT + "project")

    def test_invalid_record_sequence_is_rejected(self):
        ordinal, record = self.records[2]
        self.records[2] = ordinal, replace(record, sequence=0)
        with self.assertRaisesRegex(NtfsProbeUnavailable, "invalid or out of order"):
            self.prepare()

    def test_resident_allocation_comes_from_record_without_metadata_open(self):
        for attributes, expected in ((0, 8), (COMPRESSED, 6)):
            with self.subTest(attributes=attributes):
                self.replace_shared_file(
                    attributes=attributes, allocation=None, resident_data=True,
                    data_flags=int(bool(attributes & COMPRESSED)),
                )
                model = self.prepare().model
                self.assertEqual(observe(model)[os.path.join("docs", "second.bin")][:3], ("file", 6, expected))
                self.metadata.ntfs_metrics.assert_not_called()

    def test_nonresident_sparse_and_compressed_metrics_use_file_id(self):
        for attributes, flags in ((SPARSE, 0x8000), (COMPRESSED, 0)):
            with self.subTest(attributes=attributes):
                self.metadata.ntfs_metrics.reset_mock()
                self.replace_shared_file(attributes=attributes, allocation=4096, data_flags=flags)
                self.metadata.ntfs_metrics.return_value = (6, 6, _TIME, attributes)
                model = self.prepare().model
                self.assertEqual(observe(model)[os.path.join("docs", "second.bin")][:3], ("file", 6, 6))
                self.metadata.ntfs_metrics.assert_called_once_with(_HANDLE, _FILE_REF.packed())

    def test_failed_selective_metadata_keeps_file_and_marks_allocation_partial(self):
        self.replace_shared_file(allocation=None)
        self.metadata.ntfs_metrics.side_effect = PermissionError("metadata unavailable")
        prepared = self.prepare()
        self.assertEqual(prepared.errors, 2)
        model = prepared.model
        observed = observe(model)
        self.assertEqual(observed["first.bin"][:6], ("file", 6, None, True, True, True))
        self.assertEqual(observed["raw-only.bin"][:6], ("file", 0, 0, False, False, False))
        self.assertTrue(observed["."][5])
        self.assertTrue(all("metadata unavailable" in warning["message"] for warning in prepared.warnings))

    def add_conflicting_name(self):
        self.records.append((102, FileRecord(
            9, False, (RecordName(_PROJECT_REF, "raw-only.bin", 1),), 0, _TIME, 1, 8, 8,
        )))

    def test_conflict_uses_exact_win32_volume_and_file_id(self):
        self.add_conflicting_name()
        reference = FileReference(102, 9).packed().to_bytes(16, "little")
        self.metadata.path_identity.side_effect = [(_SERIAL, _PROJECT_REF.packed().to_bytes(16, "little")), (_SERIAL, reference)]
        prepared = self.prepare()
        self.assertEqual(self.metadata.path_identity.call_args_list, [call(_PROJECT), call(_PROJECT + "\\raw-only.bin")])
        self.assertEqual(prepared.errors, 0)
        self.assertEqual(observe(prepared.model)["raw-only.bin"][:3], ("file", 8, 8))

    def test_conflict_on_another_volume_is_omitted_and_marked_partial(self):
        self.add_conflicting_name()
        self.metadata.path_identity.side_effect = [
            (_SERIAL, _PROJECT_REF.packed().to_bytes(16, "little")),
            (_SERIAL + 1, FileReference(102, 9).packed().to_bytes(16, "little")),
        ]
        prepared = self.prepare()
        observed = observe(prepared.model)
        self.assertNotIn("raw-only.bin", observed)
        self.assertTrue(observed["."][4])
        self.assertEqual(prepared.errors, 1)
        self.assertIn("conflicting MFT references", prepared.warnings[0]["message"])

    def split_second_link(self, extension_base=_FILE_REF, *, include_extension=True):
        raw = self.records[4][1]
        self.replace_shared_file(
            names=(raw.names[0],), size=None, allocation=None, attributes_complete=False,
            has_attribute_list=True, extension_references=(FileReference(51, 6),),
        )
        if include_extension:
            extension = FileRecord(
                6, False, raw.names[1:], base_reference=extension_base, attributes_complete=False,
            )
            self.records.insert(5, (51, extension))

    def test_verified_extension_preserves_namespace_and_uses_base_metrics(self):
        self.split_second_link()
        model = self.prepare().model
        self.assertEqual(observe(model)[os.path.join("docs", "second.bin")][:4], ("file", 6, 4096, False))
        self.assertEqual(set(model.hardlinks), {(_SERIAL, _FILE_REF.packed())})
        self.metadata.ntfs_metrics.assert_called_once_with(_HANDLE, _FILE_REF.packed())

    def test_extension_cannot_attach_to_a_reused_base_ordinal(self):
        self.split_second_link(extension_base=FileReference(50, 4))
        with self.assertRaisesRegex(NtfsProbeUnavailable, "no matching base"):
            self.prepare()

    def test_missing_referenced_extension_rejects_candidate(self):
        self.split_second_link(include_extension=False)
        with self.assertRaisesRegex(NtfsProbeUnavailable, "missing extension"):
            self.prepare()

    def test_launcher_registers_read_only_provider_only_when_explicitly_enabled(self):
        for enabled, reader in ((False, None), (True, None), (True, "raw"), (True, "ioctl")):
            with (
                self.subTest(enabled=enabled, reader=reader),
                patch("fileharbor.main.Application") as create_application,
                patch("fileharbor.main.DesktopApi") as desktop_api,
                patch("fileharbor.main.expose_window_controls"),
                patch("fileharbor.main.TreeWebApi") as tree_api,
                patch("fileharbor.tree_session.TreeScanSession") as create_session,
            ):
                args = SimpleNamespace(
                    experimental_mft=enabled, mft_reader=reader, scan_root=[Path(_PROJECT)],
                    software_rendering=False, debug=False,
                )
                webview = MagicMock()
                run_window(webview, Path("index.html"), args, Path("catalog.sqlite3"))
                expected = {"prepare_mft": prepare_ntfs_scanner, "mft_reader": reader} if enabled else {}
                create_session.assert_called_once_with(**expected)
                tree_api.return_value.expose.assert_called_once_with()
                profile = Path(webview.start.call_args.kwargs["storage_path"]).name
                self.assertEqual(profile, "webview-mft" if enabled else "webview")
                if enabled:
                    create_application.assert_not_called()
                    desktop_api.assert_not_called()
                    self.assertIsNone(webview.create_window.call_args.kwargs["js_api"])
                else:
                    create_application.assert_called_once()
                    desktop_api.assert_called_once_with(create_application.return_value)
                    self.assertIs(webview.create_window.call_args.kwargs["js_api"], desktop_api.return_value)


def standard_tree(path, cancelled):
    scanner = StandardScanner()
    model = ScanTree(path, scanner.root(path))
    pending = [1]
    while pending:
        parent = pending.pop()
        for entry in scanner.entries(model.path(parent), cancelled):
            if entry.error is not None:
                raise AssertionError(f"Fixture metadata unavailable for {entry.name}: {entry.error}")
            if entry.directory and not entry.skip:
                pending.append(len(model.nodes))
            model.add(parent, entry)
        model.finish_directory(parent, failed=False)
    return model


def enable_ntfs_storage_feature(stream, ioctl, value=None):
    import ctypes
    from ctypes import wintypes
    import msvcrt

    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    control = kernel.DeviceIoControl
    control.argtypes = (
        wintypes.HANDLE, wintypes.DWORD, ctypes.c_void_p, wintypes.DWORD,
        ctypes.c_void_p, wintypes.DWORD, ctypes.POINTER(wintypes.DWORD), ctypes.c_void_p,
    )
    control.restype = wintypes.BOOL
    returned = wintypes.DWORD()
    data = ctypes.c_uint16(value) if value is not None else None
    if not control(
        msvcrt.get_osfhandle(stream.fileno()), ioctl,
        ctypes.byref(data) if data is not None else None, ctypes.sizeof(data) if data is not None else 0,
        None, 0, ctypes.byref(returned), None,
    ):
        raise ctypes.WinError(ctypes.get_last_error())


def make_live_fixture(root):
    nested = root / "nested"
    nested.mkdir()
    (root / "empty-dir").mkdir()
    os.symlink(nested, root / "directory-link", target_is_directory=True)
    (root / "empty.bin").touch()
    (root / "resident.bin").write_bytes(b"R" * 263)
    os.link(root / "resident.bin", nested / "hardlink.bin")
    (root / "ordinary.bin").write_bytes(os.urandom(137 * 1024))
    (nested / "Ω отчёт 深层.txt").write_bytes(b"Unicode name")
    with (root / "sparse.bin").open("w+b") as stream:
        enable_ntfs_storage_feature(stream, 0x900C4)  # FSCTL_SET_SPARSE
        stream.seek(1024 * 1024)
        stream.write(b"S" * 128)
    for name, length in (("compressed.bin", 1024 * 1024), ("compressed-resident.bin", 263)):
        with (root / name).open("w+b") as stream:
            stream.write(b"C" * length)
            stream.flush()
            os.fsync(stream.fileno())
            enable_ntfs_storage_feature(stream, 0x9C040, 1)  # FSCTL_SET_COMPRESSION, default format


@unittest.skipUnless(
    os.name == "nt" and os.environ.get("FILEHARBOR_TEST_LIVE_MFT") == "1",
    "set FILEHARBOR_TEST_LIVE_MFT=1 in an elevated Windows process with the repo on NTFS D:",
)
class LiveNtfsScannerTests(unittest.TestCase):
    def test_standard_and_mft_same_token_fixture(self):
        workspace = Path(__file__).resolve().parents[1]
        if workspace.drive.upper() != "D:":
            self.skipTest("fixture must be created inside the D: workspace")
        with TemporaryDirectory(prefix=".mft-fixture-", dir=workspace) as temp:
            root = Path(temp)
            make_live_fixture(root)

            windows = StandardScanner().windows
            self.assertTrue(windows.attributes(str(root / "sparse.bin")).dwFileAttributes & SPARSE)
            self.assertTrue(windows.attributes(str(root / "compressed.bin")).dwFileAttributes & COMPRESSED)
            cancelled = Event()
            standard = standard_tree(temp, cancelled)
            mft = prepare_ntfs_scanner(temp, cancelled)
            self.assertEqual((mft.skipped, mft.errors, mft.warnings), (1, 0, ()))
            expected = observe(standard)
            self.assertEqual(sum(row[3] for row in expected.values()), 1)
            self.assertEqual(expected["resident.bin"][1], 263)
            self.assertLess(expected["sparse.bin"][2], expected["sparse.bin"][1])
            self.assertLess(expected["compressed.bin"][2], expected["compressed.bin"][1])
            self.assertEqual(observe(mft.model), expected)
