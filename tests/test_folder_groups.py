from pathlib import Path
import tempfile
import unittest

from fileharbor import storage
from fileharbor.application import Application
from tests.test_installations import steam_fixture


class FolderGroupTests(unittest.TestCase):
    def test_collection_children_are_grouped_without_promoting_old_marks(self):
        project = Path(__file__).resolve().parents[1]
        with tempfile.TemporaryDirectory(prefix=".demo-test-", dir=project) as directory:
            root = Path(directory) / "Disk"
            downloads = root / "Downloads"
            nested = downloads / "Project" / "Assets"
            nested.mkdir(parents=True)
            marked = nested / "image.png"
            marked.write_bytes(b"image")
            (nested / "notes.txt").write_bytes(b"notes!")
            (downloads / "setup.exe").write_bytes(b"exe")
            (root / "plain.txt").write_bytes(b"log!")
            packs = root / "Fortnite" / "FortniteGame" / "Content" / "Paks"
            packs.mkdir(parents=True)
            (packs / "chunk.ucas").write_bytes(b"pack")
            steam_fixture(root / "Steam")
            downloading = root / "Steam" / "steamapps" / "downloading" / "271590"
            downloading.mkdir(parents=True)
            (downloading / "dlc.rpf").write_bytes(b"download")
            database = Path(directory) / "catalog.sqlite3"
            app = Application(database, [root], folder_roots=[root, downloads])
            try:
                connection = storage.connect_database(database)
                try:
                    storage.save_files(connection, [{
                        "path": str(marked), "category": "images", "size_bytes": 5, "modified_at": 1,
                    }])
                    storage.set_quarantine(connection, [storage.get_files(connection)[0]["id"]])
                finally:
                    connection.close()

                self.assertTrue(app.start_scan()["started"])
                app._worker.join(5)
                snapshot = app.get_snapshot()
                self.assertEqual(snapshot["scan"]["phase"], "completed")
                rows = {Path(row["path"]).name: row for row in snapshot["files"]}
                self.assertEqual(set(rows), {"Project", "setup.exe", "plain.txt", "Fortnite", "Steam", "GameFolder"})
                self.assertEqual(rows["Fortnite"]["size_bytes"], 4)
                self.assertEqual(rows["Steam"]["size_bytes"], 8)
                self.assertEqual(rows["GameFolder"]["entry_kind"], "installation")
                folder = rows["Project"]
                self.assertEqual((folder["entry_kind"], folder["size_bytes"], folder["contained_files"]),
                                 ("folder", 11, 2))
                self.assertEqual(snapshot["overall"]["total_bytes"], 39)
                self.assertEqual(app.get_snapshot({"category": "images"})["files"], [])
                quarantine = app.get_snapshot({"view": "quarantine"})["files"]
                self.assertEqual([row["path"] for row in quarantine], [str(marked)])
                with self.assertRaisesRegex(ValueError, "Folders cannot be marked"):
                    app.set_quarantine([folder["id"]], True)
            finally:
                app.close()
