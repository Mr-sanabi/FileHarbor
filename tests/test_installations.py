import json
from pathlib import Path
import tempfile
import threading
import unittest
from unittest.mock import patch

from fileharbor import installations


def vdf_string(value):
    return '"' + str(value).replace('\\', '\\\\').replace('"', '\\"') + '"'


def steam_fixture(library, name="A Steam Game"):
    steamapps = library / "steamapps"
    game = steamapps / "common" / "GameFolder"
    game.mkdir(parents=True, exist_ok=True)
    (game / "assets.zip").write_bytes(b"abc")
    (game / "engine.bin").write_bytes(b"engine")
    manifest = steamapps / "appmanifest_123.acf"
    manifest.write_text(f'"AppState" {{ "name" {vdf_string(name)} "installdir" "GameFolder" }}', encoding="utf-8")
    return game


def epic_fixture(manifests, game, name="An Epic Game", filename="game.item"):
    manifests.mkdir(parents=True, exist_ok=True)
    game.mkdir(parents=True, exist_ok=True)
    (manifests / filename).write_text(json.dumps({
        "AppName": filename, "DisplayName": name, "InstallLocation": str(game),
    }), encoding="utf-8")


class InstallationTests(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix=".demo-test-", dir=Path(__file__).resolve().parents[1])
        self.root = Path(self.directory.name)

    def tearDown(self):
        self.directory.cleanup()

    def test_vdf_handles_comments_nested_objects_and_escaped_paths(self):
        path = str(self.root / "library with spaces")
        parsed = installations.parse_vdf(f'// comment\n"libraryfolders" {{ "0" {{ "path" {vdf_string(path)} }} }}')
        self.assertEqual(parsed["libraryfolders"]["0"]["path"], path)
        for malformed in ('"AppState" {', '"name"', '"unfinished'):
            with self.assertRaises(ValueError):
                installations.parse_vdf(malformed)

    def test_steam_follows_library_metadata_and_reads_actual_title(self):
        client = self.root / "Client"
        (client / "steamapps").mkdir(parents=True)
        library = self.root / "SecondLibrary"
        game = steam_fixture(library, 'A game with "quotes"')
        (client / "steamapps/libraryfolders.vdf").write_text(
            f'"libraryfolders" {{ "1" {{ "path" {vdf_string(library)} }} }}', encoding="utf-8"
        )
        found = installations.find_games([library], steam_clients=[client], epic_manifest_dirs=[])
        self.assertEqual(len(found), 1)
        self.assertEqual(found[0].path, game)
        self.assertEqual(found[0].name, 'A game with "quotes"')
        self.assertEqual(found[0].source, "Steam")

    def test_invalid_steam_install_directory_cannot_escape_common_folder(self):
        library = self.root / "Library"
        steam_fixture(library)
        (library / "escape").mkdir()
        manifest = library / "steamapps/appmanifest_123.acf"
        manifest.write_text('"AppState" { "name" "Wrong" "installdir" "../../escape" }', encoding="utf-8")
        self.assertEqual(list(installations.steam_games([library])), [])

    def test_epic_filters_out_of_scope_and_ignores_broken_metadata(self):
        manifests = self.root / "Manifests"
        game = self.root / "Games/EpicTitle"
        epic_fixture(manifests, game)
        epic_fixture(manifests, self.root / "Elsewhere/Other", filename="other.item")
        (manifests / "bad.item").write_text("not JSON", encoding="utf-8")
        found = installations.find_games([game.parent], steam_clients=[], epic_manifest_dirs=[manifests])
        self.assertEqual([item.path for item in found], [game])
        self.assertEqual(found[0].name, "An Epic Game")

    def test_duplicate_and_nested_installations_do_not_double_count(self):
        library = self.root / "Library"
        game = steam_fixture(library)
        manifests = self.root / "Manifests"
        epic_fixture(manifests, game, filename="same.item")
        epic_fixture(manifests, game / "nested", filename="nested.item")
        found = installations.find_games([self.root], steam_clients=[library], epic_manifest_dirs=[manifests])
        self.assertEqual(len(found), 1)
        self.assertEqual(found[0].path, game)

    def test_game_is_measured_as_one_item_without_reading_contents(self):
        game = steam_fixture(self.root / "Library")
        installation = installations.GameInstallation(game, "Title", "Steam")
        skipped = []
        with patch("builtins.open", side_effect=AssertionError("Do not read game contents")):
            record = installations.measure_game(installation, threading.Event(), lambda *args: skipped.append(args))
        self.assertEqual(record["contained_files"], 2)
        self.assertEqual(record["size_bytes"], 9)
        self.assertEqual(record["entry_kind"], "installation")
        self.assertTrue(record["measurement_complete"])
        self.assertEqual(skipped, [])

    def test_cancellation_does_not_emit_a_partial_game_as_complete(self):
        game = steam_fixture(self.root / "Library")
        stopped = threading.Event()
        stopped.set()
        self.assertIsNone(installations.measure_game(
            installations.GameInstallation(game, "Title", "Steam"), stopped, lambda *args: None
        ))


if __name__ == "__main__":
    unittest.main()
