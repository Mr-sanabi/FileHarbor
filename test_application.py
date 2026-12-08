from pathlib import Path
import tempfile
import time
import unittest
from unittest.mock import patch

from application import Application, PAGE_SIZE
import storage


class ApplicationTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix=".demo-test-", dir=Path(__file__).parent)
        self.root = Path(self.directory.name)
        self.files = self.root / "input"
        self.files.mkdir()
        self.database = self.root / "catalog.sqlite3"
        self.application = Application(self.database, [self.files])

    def tearDown(self):
        self.application.close()
        self.directory.cleanup()

    def seed_files(self):
        (self.files / "large.zip").write_bytes(b"a" * 500)
        (self.files / "small.7z").write_bytes(b"a" * 100)
        (self.files / "notes.txt").write_bytes(b"a" * 25)

    def scan(self):
        self.assertTrue(self.application.start_scan()["started"])
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            snapshot = self.application.get_snapshot()
            if snapshot["scan"]["phase"] != "scanning":
                self.assertEqual(snapshot["scan"]["phase"], "completed", snapshot["scan"])
                return snapshot
            time.sleep(0.01)
        self.fail("Scan did not complete")

    def test_scan_filters_and_quarantine_round_trip(self):
        self.seed_files()
        snapshot = self.scan()
        self.assertEqual(snapshot["overall"], {"file_count": 3, "total_bytes": 625})
        self.assertEqual(snapshot["scan"]["discovered"], 3)
        archives = self.application.get_snapshot({"category": "archives"})
        self.assertEqual([item["size_bytes"] for item in archives["files"]], [500, 100])
        ids = [item["id"] for item in archives["files"]]
        self.application.set_quarantine(ids, True)
        queue = self.application.get_snapshot({"view": "quarantine"})
        self.assertEqual(queue["filtered"], {"file_count": 2, "total_bytes": 600})
        self.application.set_quarantine([ids[0]], False)
        self.assertEqual(self.application.get_snapshot()["quarantine"]["file_count"], 1)
        self.assertEqual((self.files / "large.zip").stat().st_size, 500)

    def test_clean_close_preserves_only_quarantine(self):
        self.seed_files()
        snapshot = self.scan()
        self.application.set_quarantine([snapshot["files"][0]["id"]], True)
        self.assertTrue(self.application.close())
        self.application = Application(self.database, [self.files])
        restored = self.application.get_snapshot()
        self.assertFalse(restored["recovered"])
        self.assertEqual(restored["overall"], {"file_count": 1, "total_bytes": 500})

    def test_rescan_retains_quarantine_and_does_not_duplicate_paths(self):
        self.seed_files()
        snapshot = self.scan()
        selected_id = snapshot["files"][0]["id"]
        self.application.set_quarantine([selected_id], True)
        snapshot = self.scan()
        self.assertEqual(snapshot["overall"]["file_count"], 3)
        self.assertEqual(snapshot["quarantine"]["file_count"], 1)
        self.assertEqual(snapshot["files"][0]["id"], selected_id)

    def test_unclean_reopen_recognizes_saved_catalog(self):
        self.seed_files()
        self.scan()
        # No persistent connection remains; intentionally omit clean shutdown.
        recovered = Application(self.database, [self.files])
        try:
            snapshot = recovered.get_snapshot()
            self.assertTrue(snapshot["recovered"])
            self.assertEqual(snapshot["overall"]["file_count"], 3)
        finally:
            recovered.close()

    def test_host_failure_preserves_catalog_and_does_not_mark_clean(self):
        self.seed_files()
        self.scan()
        self.assertTrue(self.application.abort())
        # A later close call must not turn a failed session into a clean exit.
        self.application.close()
        self.application = Application(self.database, [self.files])
        snapshot = self.application.get_snapshot()
        self.assertTrue(snapshot["recovered"])
        self.assertEqual(snapshot["overall"]["file_count"], 3)

    def test_large_catalog_is_paginated_and_summary_covers_all_records(self):
        connection = storage.open_database(self.database)
        try:
            storage.save_files(connection, (
                {"path": f"D:/synthetic/{index}.zip", "category": "archives", "size_bytes": index, "modified_at": 1.0}
                for index in range(450)
            ))
        finally:
            connection.close()
        first = self.application.get_snapshot()
        last = self.application.get_snapshot({"page": 2})
        self.assertEqual(len(first["files"]), PAGE_SIZE)
        self.assertEqual(len(last["files"]), 50)
        self.assertEqual(first["overall"]["file_count"], 450)
        self.assertEqual(first["overall"]["total_bytes"], sum(range(450)))
        self.assertEqual(self.application.get_snapshot({"page": 99})["page"], 2)

    def test_close_cancels_worker_before_marking_clean(self):
        def slow_discovery(roots, exclusions, stop_event, on_skip):
            for index in range(1000):
                if stop_event.is_set():
                    return
                yield {"path": f"D:/synthetic/{index}.zip", "category": "archives", "size_bytes": 10, "modified_at": 1.0}
                time.sleep(0.005)

        with patch("application.scanner.discover_files", side_effect=slow_discovery):
            self.application.start_scan()
            self.assertFalse(self.application.start_scan()["started"])
            time.sleep(0.02)
            self.assertTrue(self.application.close())
        self.application = Application(self.database, [self.files])
        self.assertFalse(self.application.get_snapshot()["recovered"])
        self.assertEqual(self.application.get_snapshot()["overall"]["file_count"], 0)


if __name__ == "__main__":
    unittest.main()
