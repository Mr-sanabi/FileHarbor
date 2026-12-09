from pathlib import Path
import tempfile
import threading
import unittest
from unittest.mock import patch

from fileharbor import scanner


class ScannerTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix=".demo-test-", dir=Path(__file__).resolve().parents[1])
        self.root = Path(self.directory.name)

    def tearDown(self):
        self.directory.cleanup()

    def test_reads_metadata_without_opening_file_contents(self):
        archive = self.root / "backup space.ZIP"
        archive.write_bytes(b"abcde")
        (self.root / "photo.png").write_bytes(b"image")
        with patch("builtins.open", side_effect=AssertionError("Contents must not be opened")):
            records = list(scanner.discover_files([self.root]))
        by_name = {Path(record["path"]).name: record for record in records}
        self.assertEqual(by_name[archive.name]["category"], "archives")
        self.assertEqual(by_name[archive.name]["size_bytes"], 5)
        self.assertEqual(by_name[archive.name]["modified_at"], archive.stat().st_mtime)
        self.assertEqual(by_name["photo.png"]["category"], "images")
        self.assertEqual(archive.read_bytes(), b"abcde")

    def test_exclusion_skips_subtree_not_similar_prefix(self):
        ignored = self.root / "skip"
        included = self.root / "skip-not"
        ignored.mkdir()
        included.mkdir()
        (ignored / "hidden.zip").write_bytes(b"a")
        (included / "visible.zip").write_bytes(b"b")
        records = list(scanner.discover_files([self.root], [ignored]))
        self.assertEqual([Path(record["path"]).name for record in records], ["visible.zip"])

    def test_overlapping_roots_do_not_duplicate_files(self):
        child = self.root / "child"
        child.mkdir()
        (child / "a.7z").touch()
        records = list(scanner.discover_files([self.root, child]))
        self.assertEqual(len(records), 1)
        self.assertEqual(records[0]["category"], "archives")

    def test_denied_directory_is_reported_without_stopping_other_files(self):
        denied = self.root / "denied"
        denied.mkdir()
        (self.root / "keep.txt").write_text("hello", encoding="utf-8")
        original_scandir = scanner.os.scandir
        skipped = []

        def guarded_scandir(path):
            if Path(path) == denied:
                raise PermissionError("Test access denied")
            return original_scandir(path)

        with patch.object(scanner.os, "scandir", side_effect=guarded_scandir):
            records = list(scanner.discover_files([self.root], on_skip=lambda path, reason: skipped.append((path, reason))))
        self.assertEqual(len(records), 1)
        self.assertEqual(Path(skipped[0][0]), denied)
        self.assertIn("denied", skipped[0][1])

    def test_cancelled_scan_does_not_visit_roots(self):
        stopped = threading.Event()
        stopped.set()
        with patch.object(scanner.os, "scandir", side_effect=AssertionError("Must not traverse")):
            self.assertEqual(list(scanner.discover_files([self.root], stop_event=stopped)), [])

    def test_unknown_extensions_and_extensionless_files_are_kept(self):
        for name in ("notes.weird", "LICENSE"):
            (self.root / name).touch()
        records = list(scanner.discover_files([self.root]))
        self.assertEqual(len(records), 2)
        self.assertTrue(all(record["category"] == "other" for record in records))


if __name__ == "__main__":
    unittest.main()
