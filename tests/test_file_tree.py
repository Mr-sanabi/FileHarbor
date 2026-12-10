from pathlib import Path
import tempfile
import unittest

from fileharbor import storage
from fileharbor.application import Application


class FileTreeTests(unittest.TestCase):
    def test_folder_totals_follow_catalog_paths_and_keep_games_whole(self):
        project = Path(__file__).resolve().parents[1]
        with tempfile.TemporaryDirectory(prefix=".demo-test-", dir=project) as directory:
            root = Path(directory) / "Disk"
            database = Path(directory) / "catalog.sqlite3"
            app = Application(database, [root])
            self.addCleanup(app.close)
            connection = storage.connect_database(database)
            try:
                storage.save_files(connection, [
                    {"path": root / "Work%_" / "nested" / "report.pdf", "size_bytes": 6,
                     "category": "documents", "modified_at": 1},
                    {"path": root / "Work%_" / "game", "size_bytes": 9,
                     "category": "games", "modified_at": 1, "entry_kind": "installation",
                     "display_name": "Example Game", "measurement_complete": False},
                    {"path": root / "WorkElse" / "other.pdf", "size_bytes": 100,
                     "category": "documents", "modified_at": 1},
                    {"path": root.with_name("Disk-Other") / "outside.pdf", "size_bytes": 200,
                     "category": "documents", "modified_at": 1},
                ])
            finally:
                connection.close()

            try:
                self.assertEqual(app.get_tree_children()[0]["size_bytes"], 115)
                groups = {node["name"]: node for node in app.get_tree_children(str(root))}
                self.assertEqual(groups["Work%_"]["size_bytes"], 15)
                self.assertFalse(groups["Work%_"]["complete"])
                children = app.get_tree_children(str(root / "Work%_"))
                self.assertEqual([(node["kind"], node["name"], node["size_bytes"]) for node in children],
                                 [("folder", "nested", 6), ("installation", "Example Game", 9)])
                self.assertEqual(app.get_tree_children(str(root / "Work%_" / "game")), [])
                with self.assertRaises(ValueError):
                    app.get_tree_children(str(root / ".." / "Disk-Other"))
            finally:
                app.close()
