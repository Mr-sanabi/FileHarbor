import ctypes
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
from threading import Event
from time import monotonic, sleep
import unittest

from fileharbor import windows_metadata
from fileharbor.tree_model import ScanTree
from fileharbor.tree_scan import Entry, StandardScanner
from fileharbor.tree_session import TreeScanSession
from fileharbor.windows_metadata import extended_path


ROOT = Path(__file__).resolve().parents[1]


def directory(name):
    return Entry(name, True, 0, 0, 1000)


class TreeSessionTests(unittest.TestCase):
    def setUp(self):
        self.addCleanup(self.close_session)
        self.session = None

    def close_session(self):
        if self.session is not None:
            self.session.close()

    def wait(self, phase=None):
        deadline = monotonic() + 8
        while monotonic() < deadline:
            status = self.session.status()
            if status["phase"] != "scanning":
                if phase is not None:
                    self.assertEqual(status["phase"], phase, status)
                return status
            sleep(0.01)
        self.fail(f"Timed out: {self.session.status()}")

    def test_on_demand_filter_scopes_matches_to_completed_tree(self):
        with TemporaryDirectory(prefix=".demo-test-", dir=ROOT) as folder:
            root = Path(folder)
            downloads = root / "Downloads"
            nested = downloads / "Old" / "2026"
            nested.mkdir(parents=True)
            for path in (root / "outside.pdf", downloads / "same.PDF", downloads / "another.pdf",
                         downloads / "cover.JPG", downloads / "archive.tar.gz", nested / "same.PDF",
                         nested / "backup.tar.gz", nested / "photo.JPG", nested / "photo.pdf.txt"):
                path.touch()

            self.session = TreeScanSession()
            generation = self.session.start(folder)["generation"]
            self.wait("completed")
            selection = next(row for row in self.session.children(generation, 1)["items"]
                             if row["name"] == "Downloads")
            folder_id = selection["id"]

            # Search the completed metadata even after the underlying directory changes.
            (downloads / "new.pdf").touch()
            query = self.session.filter_start(generation, folder_id, "extension", " .PdF ")
            pages = [self.session.filter_read(generation, query, 1) for _ in range(3)]
            self.assertEqual([len(page["items"]) for page in pages], [1, 1, 0])
            self.assertTrue(pages[-1]["done"])
            paths = set()
            for page in pages[:2]:
                [item] = page["items"]
                self.assertEqual(self.session.explorer_target(generation, item["id"]), (item["path"], False))
                paths.add(Path(item["path"]))
            self.assertEqual(paths, {downloads / "same.PDF", downloads / "another.pdf"})
            self.assertEqual(self.session.explorer_target(generation, folder_id), (str(downloads), True))

            root_pdfs = self.session.filter_start(generation, 1, "extension", "pdf")
            self.assertEqual([item["name"] for item in self.session.filter_read(generation, root_pdfs, 128)["items"]],
                             ["outside.pdf"])
            images = self.session.filter_start(generation, folder_id, "images", "")
            self.assertEqual([item["name"] for item in self.session.filter_read(generation, images, 128)["items"]],
                             ["cover.JPG"])
            with self.assertRaises(ValueError):
                self.session.filter_read(generation, query, 128)
            archive = self.session.filter_start(generation, folder_id, "extension", "tar.gz")
            self.assertEqual([item["name"] for item in self.session.filter_read(generation, archive, 128)["items"]],
                             ["archive.tar.gz"])
            with self.assertRaises(ValueError):
                self.session.filter_start(generation, folder_id, "extension", "../pdf")
            self.session.start(folder)
            with self.assertRaises(ValueError):
                self.session.filter_read(generation, archive, 128)
            with self.assertRaises(ValueError):
                self.session.explorer_target(generation, folder_id)
            self.wait("completed")

    def test_windows_tree_with_many_entries_unicode_and_long_path(self):
        fixture_path = extended_path(str(ROOT)) if os.name == "nt" else ROOT
        with TemporaryDirectory(prefix=".demo-test-", dir=fixture_path) as folder:
            root = Path(folder)
            (root / "empty").mkdir()
            long_parent = root
            for name in ("данные-" + "x" * 54,) * 5:
                long_parent /= name
                long_parent.mkdir()
            (long_parent / "файл📁.txt").write_bytes(b"x" * 4097)
            for index in range(260):
                (root / f"{index:03d}.txt").touch()
            self.session = TreeScanSession(workers=2, queue_size=1, batch_size=7)
            scan_path = folder.removeprefix("\\\\?\\") if os.name == "nt" else folder
            run = self.session.start(scan_path)
            status = self.wait("completed")
            self.assertEqual((status["files"], status["folders"]), (261, 6))
            self.assertEqual(status["root"]["size"], 4097)
            self.assertEqual(status["errors"], 0, status)
            self.assertFalse(status["root"]["allocated_partial"])
            page = self.session.children(run["generation"], 1)
            self.assertEqual((page["total"], len(page["items"])), (262, 256))
            self.assertEqual(page["items"][0]["name"], "000.txt")
            tail = self.session.children(run["generation"], 1, 256)
            self.assertEqual(len(tail["items"]), 6)
            node = next(item for item in tail["items"] if item["name"].startswith("данные"))
            for _ in range(5):
                node = self.session.children(run["generation"], node["id"])["items"][0]
            self.assertEqual((node["name"], node["size"]), ("файл📁.txt", 4097))
            with self.assertRaises(ValueError):
                self.session.children(run["generation"], 1, limit=257)

    @unittest.skipUnless(os.name == "nt", "Windows enumeration")
    def test_windows_directory_listing_falls_back_only_for_unsupported_options(self):
        with TemporaryDirectory(prefix=".demo-test-", dir=ROOT) as folder:
            path = Path(folder)
            (path / "nested").mkdir()
            (path / "данные.txt").write_bytes(b"file")
            metadata = windows_metadata.WindowsMetadata()

            def rows():
                return sorted(
                    (entry.cFileName, entry.dwFileAttributes, windows_metadata.logical_size(entry))
                    for entry in metadata.list_directory(folder)
                )

            original = rows()
            errors = iter((87, 5))

            def fail_find_ex(*_arguments):
                ctypes.set_last_error(next(errors))
                return windows_metadata.INVALID_HANDLE_VALUE

            metadata._find_first_ex = fail_find_ex
            self.assertEqual(rows(), original)
            with self.assertRaises(PermissionError) as failure:
                rows()
            self.assertEqual(failure.exception.winerror, 5)

    def test_hardlink_paths_counted_but_allocate_once(self):
        with TemporaryDirectory(prefix=".demo-test-", dir=ROOT) as folder:
            root = Path(folder)
            first, second = root / "a", root / "z"
            first.mkdir()
            second.mkdir()
            (second / "original").write_bytes(b"r" * 12_345)
            try:
                os.link(second / "original", first / "alias")
            except OSError as error:
                self.skipTest(f"Fixture filesystem does not support hard links: {error}")
            self.session = TreeScanSession(workers=2, queue_size=1)
            run = self.session.start(str(root))
            status = self.wait("completed")
            branches = self.session.children(run["generation"], 1)["items"]
            links = [self.session.children(run["generation"], branch["id"])["items"][0] for branch in branches]
            self.assertEqual(status["files"], 2)
            self.assertEqual(status["root"]["size"], 24_690)
            self.assertFalse(links[0]["hardlink_alias"])
            self.assertTrue(links[1]["hardlink_alias"])
            self.assertGreater(links[0]["allocated"], 0)
            self.assertEqual(links[1]["allocated"], 0)
            self.assertEqual(status["root"]["allocated"], links[0]["allocated"])

    def test_deterministic_hardlink_owner_under_both_arrival_orders(self):
        for order in ("az", "za"):
            with self.subTest(order=order):
                tree = ScanTree(os.path.abspath("."), directory("root"))
                for name in order:
                    tree.add(1, directory(name))
                for parent_id in (2, 3):
                    tree.add(parent_id, Entry("file", False, 10, 4096, 1000, (42, b"file")))
                branches = tree.page(1, 0, 2, "name", False)[1]
                self.assertEqual([(n["name"], n["allocated"]) for n in branches], [("a", 4096), ("z", 0)])
                self.assertEqual(tree.dto(1)["allocated"], 4096)

    def test_hardlink_groups_keep_members_and_share_known_allocation(self):
        primary = (42, b"file")
        secondary = (43, b"file")
        observations = (
            ("a", "primary", primary, None),
            ("b", "primary", primary, None),
            ("z", "primary", primary, 4096),
            ("a", "secondary", secondary, 8192),
            ("z", "secondary", secondary, 8192),
        )
        for order in (observations, reversed(observations)):
            tree = ScanTree(os.path.abspath("."), directory("root"))
            parents = {}
            for name in "abz":
                parents[name] = len(tree.nodes)
                tree.add(1, directory(name))
            for branch, name, identity, allocated in order:
                tree.add(parents[branch], Entry(name, False, 10, allocated, 1000, identity))
            for parent_id in parents.values():
                tree.finish_directory(parent_id, False)
            tree.finish_directory(1, False)

            members = {
                identity: {tree.path(node_id) for node_id in group.members}
                for identity, group in tree.hardlinks.items()
            }
            self.assertEqual(members, {
                primary: {tree.path(1) + os.sep + os.path.join(branch, "primary") for branch in "abz"},
                secondary: {tree.path(1) + os.sep + os.path.join(branch, "secondary") for branch in "az"},
            })
            for identity, group in tree.hardlinks.items():
                self.assertEqual(tree.get(group.owner).identity, identity)
                self.assertEqual(tree.get(tree.get(group.owner).parent).name, "a")
                for node_id in group.members:
                    node = tree.get(node_id)
                    self.assertEqual(node.identity, identity)
                    if node_id != group.owner:
                        self.assertTrue(node.hardlink_alias)
                        self.assertEqual(tree.dto(node_id)["allocated"], 0)
            root = tree.dto(1)
            self.assertEqual((root["files"], root["size"], root["allocated"]), (5, 50, 12_288))
            self.assertFalse(root["allocated_partial"])

    def test_hardlink_group_without_measurements_reports_unknown(self):
        tree = ScanTree(os.path.abspath("."), directory("root"))
        identity = (42, b"unknown")
        for name in ("z", "a"):
            tree.add(1, Entry(name, False, 10, None, 1000, identity))
        tree.finish_directory(1, False)
        for node in (tree.dto(1), tree.dto(2), tree.dto(3)):
            self.assertIsNone(node["allocated"])
            self.assertTrue(node["allocated_partial"])
        self.assertEqual(tree.dto(1)["size"], 20)

    def test_windows_offline_and_reparse_entries_skip_allocation_handles(self):
        flags = (
            0x1000,  # OFFLINE
            0x40000,  # RECALL_ON_OPEN
            0x400000,  # RECALL_ON_DATA_ACCESS
            windows_metadata.DIRECTORY | windows_metadata.REPARSE,
        )

        class FakeWindowsMetadata:
            def list_directory(self, path):
                for index, attributes in enumerate(flags):
                    data = windows_metadata.FindData()
                    data.cFileName = f"entry-{index}"
                    data.dwFileAttributes = attributes
                    data.nFileSizeLow = 4096
                    yield data

            def file_metrics(self, path, size):
                raise AssertionError(f"Allocation handle opened for blocked entry: {path}")

        scanner = StandardScanner()
        scanner.windows = FakeWindowsMetadata()
        entries = list(scanner.entries("fixture", Event()))
        self.assertEqual(len(entries), len(flags))
        for entry in entries:
            self.assertTrue(entry.skip)
            self.assertIsNone(entry.allocated)
        self.assertEqual([entry.size for entry in entries], [4096, 4096, 4096, 0])
        self.assertTrue(entries[-1].directory)
        self.assertTrue(entries[-1].link)

    def test_new_generation_cancels_old_before_restarting_bounded_workers(self):
        started = Event()
        retired = Event()

        class Scanner:
            def root(self, path):
                return directory(os.path.basename(path))

            def entries(self, path, cancelled):
                name = os.path.basename(path)
                if name == "slow":
                    started.set()
                    cancelled.wait(5)
                    retired.set()
                    yield Entry("stale", False, 24, 4096, 1000)
                elif name == "fresh":
                    if not retired.is_set():
                        raise RuntimeError("Started before the old worker exited")
                    yield Entry("new", False, 2, 4096, 1000)

        self.session = TreeScanSession(scanner=Scanner(), workers=1, queue_size=1, batch_size=1)
        old = self.session.start("slow")
        self.assertTrue(started.wait(5))
        new = self.session.start("fresh")
        status = self.wait("completed")
        self.assertEqual(status["generation"], new["generation"])
        self.assertEqual([x["name"] for x in self.session.children(new["generation"], 1)["items"]], ["new"])
        with self.assertRaises(ValueError):
            self.session.children(old["generation"], 1)

    def test_denied_subtree_unknown_metrics_and_missing_root(self):
        class Scanner:
            def root(self, path):
                if path.endswith("missing"):
                    raise FileNotFoundError("missing root")
                return directory("root")

            def entries(self, path, cancelled):
                if path.endswith("denied"):
                    raise PermissionError("denied child")
                yield directory("denied")
                yield Entry("placeholder", False, 753, None, 1000, skip=True, link=True)

        self.session = TreeScanSession(scanner=Scanner(), queue_size=1)
        run = self.session.start("fixture")
        status = self.wait("completed")
        self.assertEqual(status["errors"], 1)
        self.assertEqual(status["skipped"], 1)
        self.assertTrue(status["root"]["partial"])
        page = self.session.children(run["generation"], 1)
        denied, placeholder = page["items"]
        self.assertTrue(denied["partial"])
        self.assertTrue(placeholder["allocated_partial"])
        self.assertIsNone(placeholder["allocated"])
        self.assertIn(1, self.session.changes(run["generation"], 0)["parents"])
        newer = self.session.start("missing")
        failed = self.wait("failed")
        self.assertEqual(failed["generation"], newer["generation"])
        self.assertIn("missing root", failed["error"])
        self.assertIsNone(failed["root"])

    @unittest.skipUnless(os.name == "nt", "Windows junction")
    def test_junction_to_root_is_shown_without_recursing(self):
        with TemporaryDirectory(prefix=".demo-test-", dir=ROOT) as folder:
            root = Path(folder)
            (root / "file").write_bytes(b"abc")
            junction = root / "cycle"
            command = subprocess.run(
                [os.environ.get("COMSPEC", "cmd.exe"), "/d", "/c", "mklink", "/J", str(junction), str(root)],
                capture_output=True,
                check=False,
            )
            if command.returncode:
                self.skipTest(f"Junction unavailable: exit {command.returncode}")
            try:
                self.session = TreeScanSession()
                run = self.session.start(str(root))
                status = self.wait("completed")
                cycle, file = self.session.children(run["generation"], 1)["items"]
                self.assertEqual((status["files"], status["folders"], status["skipped"]), (1, 1, 1))
                self.assertEqual((cycle["name"], cycle["child_count"]), ("cycle", 0))
                self.assertTrue(cycle["link"])
                self.assertTrue(cycle["partial"])
                self.assertEqual(file["size"], 3)
            finally:
                junction.rmdir()

    @unittest.skipUnless(os.name == "nt", "Windows allocation race")
    def test_file_disappears_between_native_listing_and_metadata(self):
        with TemporaryDirectory(prefix=".demo-test-", dir=ROOT) as folder:
            root = Path(folder)
            (root / "changing").write_bytes(b"xyz")
            scanner = StandardScanner()
            measured = scanner.windows.file_metrics

            def remove_before_query(path, size):
                os.unlink(path)
                return measured(path, size)

            scanner.windows.file_metrics = remove_before_query
            self.session = TreeScanSession(scanner=scanner)
            run = self.session.start(str(root))
            status = self.wait("completed")
            child, = self.session.children(run["generation"], 1)["items"]
            self.assertEqual(status["errors"], 1)
            self.assertEqual(child["size"], 3)
            self.assertIsNone(child["allocated"])
            self.assertTrue(child["partial"])

    @unittest.skipUnless(os.name == "nt", "Windows symlink")
    def test_file_symlink_is_listed_without_measuring_target(self):
        with TemporaryDirectory(prefix=".demo-test-", dir=ROOT) as folder:
            root = Path(folder)
            target = root / "file"
            target.write_bytes(b"abc")
            try:
                (root / "shortcut").symlink_to(target)
            except OSError as error:
                if getattr(error, "winerror", None) in (5, 1314):
                    self.skipTest(f"Symlink privileges unavailable: {error}")
                raise
            self.session = TreeScanSession()
            run = self.session.start(str(root))
            status = self.wait("completed")
            file, shortcut = self.session.children(run["generation"], 1)["items"]
            self.assertEqual(file["size"], 3)
            self.assertTrue(shortcut["link"])
            self.assertTrue(shortcut["allocated_partial"])
            self.assertIsNone(shortcut["allocated"])
            self.assertEqual(status["skipped"], 1)

    @unittest.skipUnless(os.name == "nt", "Windows sparse file")
    def test_sparse_file_allocation_is_below_logical_length(self):
        with TemporaryDirectory(prefix=".demo-test-", dir=ROOT) as folder:
            root = Path(folder)
            with (root / "sparse").open("wb") as stream:
                self.file_control(stream, 0x900C4)
                stream.truncate(128 * 1024 * 1024)
            self.session = TreeScanSession()
            run = self.session.start(str(root))
            status = self.wait("completed")
            child, = self.session.children(run["generation"], 1)["items"]
            self.assertEqual(child["size"], 128 * 1024 * 1024)
            self.assertLess(child["allocated"], child["size"])
            self.assertEqual(status["root"]["allocated"], child["allocated"])

    @unittest.skipUnless(os.name == "nt", "Windows compressed file")
    def test_compressed_file_allocation_is_below_logical_length(self):
        import ctypes

        with TemporaryDirectory(prefix=".demo-test-", dir=ROOT) as folder:
            root = Path(folder)
            with (root / "compressed").open("w+b") as stream:
                stream.write(b"0" * (1024 * 1024))
                stream.flush()
                os.fsync(stream.fileno())
                self.file_control(stream, 0x9C040, ctypes.c_ushort(1))
            self.assertTrue(os.stat(root / "compressed").st_file_attributes & 0x800)
            self.session = TreeScanSession()
            run = self.session.start(str(root))
            status = self.wait("completed")
            child, = self.session.children(run["generation"], 1)["items"]
            self.assertEqual(child["size"], 1024 * 1024)
            self.assertLess(child["allocated"], child["size"])
            self.assertEqual(status["root"]["allocated"], child["allocated"])

    def file_control(self, stream, code, parameter=None):
        import ctypes
        from ctypes import wintypes
        import msvcrt

        kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        control = kernel.DeviceIoControl
        control.argtypes = [
            wintypes.HANDLE, wintypes.DWORD, ctypes.c_void_p, wintypes.DWORD,
            ctypes.c_void_p, wintypes.DWORD, ctypes.POINTER(wintypes.DWORD), ctypes.c_void_p,
        ]
        control.restype = wintypes.BOOL
        value = ctypes.byref(parameter) if parameter is not None else None
        length = ctypes.sizeof(parameter) if parameter is not None else 0
        result = wintypes.DWORD()
        if not control(msvcrt.get_osfhandle(stream.fileno()), code, value, length, None, 0, ctypes.byref(result), None):
            self.skipTest(f"DeviceIoControl {hex(code)} unavailable: {ctypes.get_last_error()}")


if __name__ == "__main__":
    unittest.main()
