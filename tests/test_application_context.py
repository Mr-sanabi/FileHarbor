from threading import Event
import unittest

from fileharbor.application_context import application_owner, classify_application_roots
from fileharbor.file_filter import FileFilter
from fileharbor.tree_model import ScanTree
from fileharbor.tree_scan import Entry


class ApplicationContextTests(unittest.TestCase):
    def setUp(self):
        self.tree = ScanTree("D:\\", Entry("D:\\", True, 0, 0, 0))

    def add(self, parent, name, directory=False):
        self.tree.add(parent, Entry(name, directory, 0, 0, 0))
        return len(self.tree.nodes) - 1

    def packaged(self, parent, name):
        app = self.add(parent, name, True)
        self.add(app, f"{name}.exe")
        self.add(app, "engine.dll")
        resources = self.add(app, "resources", True)
        manual = self.add(resources, "manual.pdf")
        return app, resources, manual

    def read_all(self, query):
        result = []
        while True:
            batch = query.read(1)
            result.extend(batch["items"])
            if batch["done"]:
                return result

    def test_application_membership_and_parent_grouping(self):
        downloads = self.add(1, "Downloads", True)
        direct = self.add(downloads, "first.pdf")
        nested = self.add(downloads, "Archive", True)
        deep = self.add(nested, "first.pdf")
        second = self.add(downloads, "second.pdf")
        self.add(downloads, "Setup.exe")
        app, resources, manual = self.packaged(1, "Viewer")
        roots = classify_application_roots(self.tree, Event())
        self.assertEqual(roots, {app: "portable-layout"})
        self.assertEqual(application_owner(self.tree, roots, manual), app)
        self.assertIsNone(application_owner(self.tree, roots, deep))

        matches = self.read_all(FileFilter(self.tree, 1, "extension", "pdf", roots))
        self.assertEqual([item["id"] for item in matches], [direct, second, deep])
        self.assertEqual([item["parent_id"] for item in matches], [downloads, downloads, nested])
        self.assertEqual(self.read_all(FileFilter(self.tree, resources, "extension", "pdf", roots)), [])
        [included] = self.read_all(FileFilter(self.tree, resources, "extension", "pdf", roots, True))
        self.assertEqual((included["id"], included["application"]), (manual, self.tree.path(app)))

    def test_distinguishes_installations_from_packaging_and_collections(self):
        program_files = self.add(1, "Program Files", True)
        installed = self.add(program_files, "Vendor Product", True)
        bins = self.add(installed, "bin", True)
        self.add(bins, "component.exe")
        self.add(bins, "component.runtimeconfig.json")
        self.add(installed, "readme.pdf")
        backup = self.add(1, "Install_backup", True)
        self.packaged(backup, "OldViewer")
        source = self.add(1, "Project", True)
        self.add(source, ".git", True)
        self.add(source, "Project.exe")
        self.add(source, "Project.deps.json")
        self.add(source, "notes.pdf")
        downloads = self.add(1, "Downloads", True)
        self.add(downloads, "Downloads.exe")
        self.add(downloads, "Downloads.exe.config")

        self.assertEqual(classify_application_roots(self.tree, Event()), {installed: "installation-layout"})
        cancelled = Event()
        cancelled.set()
        self.assertEqual(classify_application_roots(self.tree, cancelled), {})

    def test_promotes_package_and_game_roots_but_ignores_cached_programs(self):
        windows_apps = self.add(1, "WindowsApps", True)
        package = self.add(windows_apps, "Vendor.Viewer_1.2.3", True)
        self.add(package, "AppxManifest.xml")
        runtime = self.add(package, "Runtime", True)
        executable = self.add(runtime, "viewer.exe")
        unrelated = self.add(windows_apps, "Unmanifested", True)
        self.packaged(unrelated, "Loose")
        cache = self.add(1, ".cache", True)
        self.packaged(cache, "Python")
        steamapps = self.add(1, "steamapps", True)
        common = self.add(steamapps, "common", True)
        game = self.add(common, "Game", True)
        self.packaged(game, "VersionedLauncher")
        third_party = self.add(self.add(common, "OtherGame", True), "ThirdParty", True)
        self.packaged(third_party, "CrashReporter")

        roots = classify_application_roots(self.tree, Event())
        self.assertEqual(roots, {package: "msix-manifest", game: "installation-layout"})
        self.assertEqual(application_owner(self.tree, roots, executable), package)
