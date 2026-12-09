"""Behavioral checks for SQLite persistence; no source files are accessed."""

from pathlib import Path
import sqlite3
import tempfile
import unittest

from fileharbor import storage


def file_record(path, size=100, category="archives", modified_at=1700000000.0):
    return {
        "path": path,
        "category": category,
        "size_bytes": size,
        "modified_at": modified_at,
    }


class StorageTests(unittest.TestCase):
    def setUp(self):
        # Keep test databases inside the project, without inspecting real files.
        self.directory = tempfile.TemporaryDirectory(
            prefix=".storage-test-", dir=Path(__file__).resolve().parents[1]
        )
        self.database_path = Path(self.directory.name) / "catalog.sqlite3"
        self.connection = storage.open_database(self.database_path)

    def tearDown(self):
        self.connection.close()
        self.directory.cleanup()

    def reopen(self):
        self.connection.close()
        self.connection = storage.open_database(self.database_path)

    def test_batch_survives_reopen_and_preserves_same_names_at_different_paths(self):
        storage.save_files(
            self.connection,
            [
                file_record("C:/Downloads/backup.zip", 100),
                file_record("D:/Projects/backup.zip", 250),
            ],
        )
        self.reopen()

        files = storage.get_files(self.connection)
        self.assertEqual(len(files), 2)
        self.assertNotEqual(files[0]["id"], files[1]["id"])
        self.assertEqual(
            storage.get_summary(self.connection),
            {"file_count": 2, "total_bytes": 350},
        )

    def test_failed_batch_rolls_back_new_rows_and_updates(self):
        original = file_record("D:/backup.zip", 100)
        storage.save_files(self.connection, [original])
        before = storage.get_files(self.connection)

        with self.assertRaises(sqlite3.IntegrityError):
            storage.save_files(
                self.connection,
                [
                    file_record("D:/backup.zip", 999),
                    file_record("D:/new.zip", 200),
                    file_record("D:/invalid.zip", -1),
                ],
            )

        self.reopen()
        self.assertEqual(storage.get_files(self.connection), before)

    def test_interrupted_input_rolls_back_the_batch(self):
        def interrupted_records():
            yield file_record("D:/first.zip")
            raise RuntimeError("Discovery interrupted")

        with self.assertRaisesRegex(RuntimeError, "Discovery interrupted"):
            storage.save_files(self.connection, interrupted_records())
        self.assertEqual(storage.get_files(self.connection), [])

    def test_rescan_updates_metadata_without_losing_quarantine_or_id(self):
        path = "D:/backup.zip"
        storage.save_files(self.connection, [file_record(path, 100)])
        file_id = storage.get_files(self.connection)[0]["id"]
        storage.set_quarantine(self.connection, [file_id])

        storage.save_files(self.connection, [file_record(path, 500, "other", 42.0)])
        self.reopen()
        files = storage.get_files(self.connection, quarantine_only=True)
        self.assertEqual(len(files), 1)
        self.assertEqual(files[0]["id"], file_id)
        self.assertEqual(files[0]["size_bytes"], 500)
        self.assertEqual(files[0]["category"], "other")
        self.assertEqual(files[0]["modified_at"], 42.0)

    def test_quarantine_selection_and_removal_survive_reopen(self):
        storage.save_files(
            self.connection,
            [file_record("D:/a.zip", 100), file_record("D:/b.zip", 200)],
        )
        ids = [file["id"] for file in storage.get_files(self.connection)]
        storage.set_quarantine(self.connection, ids)
        self.reopen()
        self.assertEqual(
            storage.get_summary(self.connection, quarantine_only=True),
            {"file_count": 2, "total_bytes": 300},
        )

        storage.set_quarantine(self.connection, [ids[0]], quarantined=False)
        self.reopen()
        self.assertEqual(
            storage.get_summary(self.connection, quarantine_only=True),
            {"file_count": 1, "total_bytes": 200},
        )

    def test_interrupted_quarantine_selection_is_rolled_back(self):
        storage.save_files(self.connection, [file_record("D:/a.zip")])
        file_id = storage.get_files(self.connection)[0]["id"]

        def interrupted_selection():
            yield file_id
            raise RuntimeError("Selection interrupted")

        with self.assertRaisesRegex(RuntimeError, "Selection interrupted"):
            storage.set_quarantine(self.connection, interrupted_selection())
        self.reopen()
        self.assertEqual(
            storage.get_summary(self.connection, quarantine_only=True)["file_count"],
            0,
        )

    def test_normal_exit_keeps_quarantine_and_does_not_require_recovery(self):
        self.assertFalse(storage.begin_session(self.connection))
        storage.save_files(
            self.connection,
            [file_record("D:/keep.zip", 200), file_record("D:/ordinary.zip", 100)],
        )
        file_id = storage.get_files(self.connection)[0]["id"]
        storage.set_quarantine(self.connection, [file_id])
        storage.finish_session(self.connection)
        self.reopen()

        self.assertFalse(storage.begin_session(self.connection))
        self.assertEqual(
            storage.get_summary(self.connection),
            {"file_count": 1, "total_bytes": 200},
        )
        self.assertEqual(
            storage.get_summary(self.connection, quarantine_only=True),
            storage.get_summary(self.connection),
        )

    def test_missing_normal_exit_preserves_catalog_and_requires_recovery(self):
        self.assertFalse(storage.begin_session(self.connection))
        storage.save_files(self.connection, [file_record("D:/a.zip", 300)])
        # Close without finish_session to simulate absence of a clean-exit mark.
        self.reopen()

        self.assertTrue(storage.begin_session(self.connection))
        self.assertEqual(
            storage.get_summary(self.connection),
            {"file_count": 1, "total_bytes": 300},
        )

    def test_category_filters_size_and_date_sorting(self):
        storage.save_files(
            self.connection,
            [
                file_record("D:/old.zip", 100, modified_at=10.0),
                file_record("D:/new.zip", 300, modified_at=20.0),
                file_record("D:/clip.mp4", 500, "video", 30.0),
            ],
        )
        files = storage.get_files(
            self.connection, category="archives", sort_by="size_bytes", descending=True
        )
        self.assertEqual([file["size_bytes"] for file in files], [300, 100])
        by_date = storage.get_files(self.connection, sort_by="modified_at")
        self.assertEqual([file["modified_at"] for file in by_date], [10.0, 20.0, 30.0])
        storage.set_quarantine(self.connection, [files[0]["id"]])
        self.assertEqual(
            storage.get_summary(
                self.connection, category="archives", quarantine_only=True
            ),
            {"file_count": 1, "total_bytes": 300},
        )

    def test_empty_selection_has_zero_totals(self):
        self.assertEqual(
            storage.get_summary(self.connection, category="missing"),
            {"file_count": 0, "total_bytes": 0},
        )

    def test_additive_schema_migration_preserves_existing_quarantine(self):
        legacy = Path(self.directory.name) / "legacy.sqlite3"
        connection = sqlite3.connect(legacy)
        connection.execute("CREATE TABLE files (id INTEGER PRIMARY KEY, path TEXT UNIQUE, category TEXT, size_bytes INTEGER, modified_at REAL, in_quarantine INTEGER DEFAULT 0)")
        connection.execute("INSERT INTO files VALUES (1, 'D:/keep.zip', 'archives', 123, 1.0, 1)")
        connection.commit()
        connection.close()
        connection = storage.open_database(legacy)
        try:
            files = storage.get_files(connection)
            self.assertEqual(files[0]["id"], 1)
            self.assertEqual(files[0]["in_quarantine"], 1)
            self.assertEqual(files[0]["entry_kind"], "file")
            self.assertEqual(files[0]["contained_files"], 1)
        finally:
            connection.close()


if __name__ == "__main__":
    unittest.main()
