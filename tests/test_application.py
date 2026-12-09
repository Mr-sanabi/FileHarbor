from pathlib import Path
import tempfile
import threading
import time
import unittest
from unittest.mock import patch

from fileharbor import installations, scanner, storage
from fileharbor.application import Application, PAGE_SIZE
from tests.test_installations import steam_fixture, epic_fixture


class ApplicationTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix=".demo-test-", dir=Path(__file__).resolve().parents[1])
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

        with patch.object(scanner, "discover_files", side_effect=slow_discovery):
            self.application.start_scan()
            self.assertFalse(self.application.start_scan()["started"])
            time.sleep(0.02)
            self.assertTrue(self.application.close())
        self.application = Application(self.database, [self.files])
        self.assertFalse(self.application.get_snapshot()["recovered"])
        self.assertEqual(self.application.get_snapshot()["overall"]["file_count"], 0)

    def test_game_components_become_whole_items_without_promoting_old_marks(self):
        game = steam_fixture(self.files / "SteamLibrary")
        loose = self.files / "personal.zip"
        loose.write_bytes(b"data")
        connection = storage.connect_database(self.database)
        try:
            storage.save_files(connection, [
                {"path": str(game / "assets.zip"), "category": "archives", "size_bytes": 3, "modified_at": 1.0},
                {"path": str(loose), "category": "archives", "size_bytes": 4, "modified_at": 1.0},
            ])
            storage.set_quarantine(connection, [item["id"] for item in storage.get_files(connection)])
        finally:
            connection.close()
        snapshot = self.scan()
        self.assertEqual(snapshot["overall"], {"file_count": 2, "total_bytes": 13})
        games = self.application.get_snapshot({"category": "games"})["files"]
        self.assertEqual(len(games), 1)
        self.assertEqual(games[0]["display_name"], "A Steam Game")
        self.assertEqual(games[0]["contained_files"], 2)
        self.assertEqual(games[0]["in_quarantine"], 0)
        self.assertEqual(snapshot["cleared_component_marks"], 1)
        self.assertEqual(snapshot["quarantine"]["file_count"], 1)
        self.application.set_quarantine([games[0]["id"]], True)
        snapshot = self.scan()
        self.assertEqual(snapshot["quarantine"]["file_count"], 2)
        self.assertEqual(snapshot["cleared_component_marks"], 0)
        self.assertTrue((game / "assets.zip").is_file())

    def test_epic_game_is_one_item_not_its_archives(self):
        game = self.files / "EpicGames/Example"
        manifests = self.files / "Epic/EpicGamesLauncher/Data/Manifests"
        epic_fixture(manifests, game)
        (game / "package.zip").write_bytes(b"12345")
        (game / "assets.bin").write_bytes(b"12")
        snapshot = self.scan()
        self.assertEqual(snapshot["overall"], {"file_count": 1, "total_bytes": 7})
        self.assertEqual(snapshot["files"][0]["source"], "Epic Games")
        self.assertEqual(snapshot["files"][0]["contained_files"], 2)

    def test_progress_check_does_not_query_the_database(self):
        with patch.object(storage, "connect_database", side_effect=AssertionError("No SQL for progress")):
            status = self.application.get_status()
        self.assertEqual(status["revision"], 0)
        self.assertEqual(status["scan"]["phase"], "idle")

    def test_loose_files_are_published_before_slow_game_measurement(self):
        steam_fixture(self.files / "SteamLibrary")
        (self.files / "personal.txt").write_bytes(b"abc")
        entered = threading.Event()
        release = threading.Event()
        original = installations.measure_game

        def delayed(*args, **kwargs):
            entered.set()
            if not release.wait(5):
                raise TimeoutError("Test game barrier timed out")
            return original(*args, **kwargs)

        with patch.object(installations, "measure_game", side_effect=delayed):
            self.application.start_scan()
            try:
                self.assertTrue(entered.wait(2))
                snapshot = self.application.get_snapshot()
                self.assertEqual(snapshot["overall"]["file_count"], 1)
                self.assertEqual(Path(snapshot["files"][0]["path"]).name, "personal.txt")
            finally:
                release.set()
                self.application._worker.join(5)

    def test_stale_selection_cannot_mark_an_item_with_a_reused_id(self):
        connection = storage.connect_database(self.database)
        try:
            storage.save_files(connection, [{"path": "D:/old.zip", "category": "archives", "size_bytes": 1, "modified_at": 1.0}])
            old_id = storage.get_files(connection)[0]["id"]
            storage.clear_catalog(connection)
            storage.save_files(connection, [{"path": "D:/new.zip", "category": "archives", "size_bytes": 1, "modified_at": 1.0}])
            self.assertEqual(storage.get_files(connection)[0]["id"], old_id)
        finally:
            connection.close()
        with self.assertRaisesRegex(ValueError, "selected items changed"):
            self.application.set_quarantine([old_id], True, {str(old_id): "D:/old.zip"})
        self.assertEqual(self.application.get_snapshot()["quarantine"]["file_count"], 0)

    def test_slow_catalog_query_does_not_hold_progress_lock(self):
        entered = threading.Event()
        release = threading.Event()
        progress_done = threading.Event()
        failures = []
        original = storage.get_files

        def delayed(*args, **kwargs):
            entered.set()
            if not release.wait(5):
                raise TimeoutError("Test query barrier timed out")
            return original(*args, **kwargs)

        def read_snapshot():
            try:
                self.application.get_snapshot()
            except Exception as error:
                failures.append(error)

        def read_progress():
            self.application.get_status()
            progress_done.set()

        with patch.object(storage, "get_files", side_effect=delayed):
            reader = threading.Thread(target=read_snapshot)
            reader.start()
            self.assertTrue(entered.wait(2))
            progress_reader = threading.Thread(target=read_progress)
            progress_reader.start()
            unblocked = progress_done.wait(1)
            release.set()
            reader.join(5)
            progress_reader.join(5)
        self.assertTrue(unblocked, "Progress was blocked behind a catalog read")
        self.assertEqual(failures, [])


if __name__ == "__main__":
    unittest.main()
