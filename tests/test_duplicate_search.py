import os
from pathlib import Path
from shutil import rmtree
from tempfile import TemporaryDirectory
from threading import Event
from time import monotonic, sleep
import unittest
from unittest.mock import patch

from fileharbor.duplicates import SearchCancelled
from fileharbor.tree_session import TreeScanSession
from fileharbor.windows_metadata import extended_path


ROOT = Path(__file__).resolve().parents[1]


class DuplicateSearchTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory(prefix=".duplicate-test-", dir=ROOT)))
        self.session = TreeScanSession()
        self.addCleanup(self.session.close)

    def _wait(self, read, phase):
        deadline = monotonic() + 10
        while monotonic() < deadline:
            result = read()
            if result["phase"] == phase:
                return result
            if result["phase"] == "failed":
                self.fail(result)
            sleep(0.01)
        self.fail(f"Expected {phase}: {result}")

    def _scan(self):
        generation = self.session.start(str(self.root))["generation"]
        self._wait(self.session.status, "completed")
        return generation

    def _results(self, generation, folder_id):
        search_id = self.session.duplicates_start(generation, folder_id)
        result = self._wait(lambda: self.session.duplicates_read(generation, search_id, 0), "completed")
        return search_id, result

    def test_scopes_candidates_to_the_completed_tree_and_hashes_equal_sizes(self):
        folder = self.root / "Copies"
        nested = folder / "Nested"
        nested.mkdir(parents=True)
        (self.root / "outside.bin").write_bytes(b"abc")
        (folder / "first.txt").write_bytes(b"abc")
        (nested / "вторая.txt").write_bytes(b"abc")
        (folder / "same-size.txt").write_bytes(b"xyz")
        changing = folder / "changed.txt"
        changing.write_bytes(b"abc")
        generation = self._scan()
        before = changing.stat()
        os.utime(changing, ns=(before.st_atime_ns, before.st_mtime_ns + 2_000_000_000))
        (folder / "new.txt").write_bytes(b"abc")
        folder_id = next(item["id"] for item in self.session.children(generation, 1)["items"]
                         if item["name"] == folder.name)

        with patch.object(self.session._scanner, "entries", side_effect=AssertionError("Unexpected rescan")):
            search, result = self._results(generation, folder_id)
            [group] = result["groups"]
            self.assertEqual((group["copies"], group["size"], result["skipped"]), (2, 3, 1))
            files = self.session.duplicates_files(generation, search, group["id"], 0)
            self.assertEqual({file["path"] for file in files},
                             {str(folder / "first.txt"), str(nested / "вторая.txt")})

            next_search, result = self._results(generation, 1)
            self.assertEqual(result["groups"][0]["copies"], 3)
            self.assertNotEqual(search, next_search)
            with self.assertRaises(ValueError):
                self.session.duplicates_read(generation, search, 0)

    def test_hard_links_do_not_create_copies_or_double_count_allocation(self):
        source = self.root / "source.bin"
        source.write_bytes(b"x" * 8192)
        try:
            os.link(source, self.root / "alias.bin")
        except OSError as error:
            self.skipTest(f"Fixture filesystem does not support hard links: {error}")
        generation = self._scan()
        self.assertEqual(self._results(generation, 1)[1]["total"], 0)

        (self.root / "copy.bin").write_bytes(source.read_bytes())
        generation = self._scan()
        expected = self.session.status()["root"]["allocated"]
        search, result = self._results(generation, 1)
        [group] = result["groups"]
        self.assertEqual((group["copies"], group["paths"], group["allocated"]), (2, 3, expected))
        self.assertEqual(len(self.session.duplicates_files(generation, search, group["id"], 0)), 3)

    @unittest.skipUnless(os.name == "nt", "Windows extended paths")
    def test_hashes_files_in_a_long_utf16_path(self):
        first = self.root / ("0-" + "📁" * 44)
        first.mkdir()
        self.addCleanup(rmtree, extended_path(str(first)))
        folder = first
        for index in range(1, 3):
            folder /= f"{index}-" + "📁" * 44
        Path(extended_path(str(folder))).mkdir(parents=True)
        for name in ("first.bin", "second.bin"):
            Path(extended_path(str(folder / name))).write_bytes(b"match")
        generation = self._scan()
        [group] = self._results(generation, 1)[1]["groups"]
        self.assertEqual(group["copies"], 2)

    def test_cancel_and_refresh_invalidate_searches_without_blocking_tree_reads(self):
        generation = self._scan()
        hashing = Event()
        stopped = Event()

        def wait_for_cancel(tree, folder, cancelled):
            hashing.set()
            if not cancelled.wait(5):
                raise TimeoutError("Duplicate worker was not cancelled")
            stopped.set()
            raise SearchCancelled

        with patch("fileharbor.tree_session.find_duplicates", side_effect=wait_for_cancel):
            search = self.session.duplicates_start(generation, 1)
            self.assertTrue(hashing.wait(2))
            self.assertEqual(self.session.children(generation, 1)["items"], [])
            self.session.duplicates_cancel(generation, search)
            result = self._wait(lambda: self.session.duplicates_read(generation, search, 0), "cancelled")
            self.assertEqual(result["groups"], [])

            hashing.clear()
            stopped.clear()
            search = self.session.duplicates_start(generation, 1)
            self.assertTrue(hashing.wait(2))
            self.assertNotEqual(self._scan(), generation)
            self.assertTrue(stopped.wait(2))
            with self.assertRaises(ValueError):
                self.session.duplicates_read(generation, search, 0)
