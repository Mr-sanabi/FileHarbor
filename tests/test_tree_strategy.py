from threading import Event
from time import monotonic, sleep
import unittest

from fileharbor.ntfs_probe import NtfsProbeUnavailable
from fileharbor.tree_scan import Entry
from fileharbor.tree_session import TreeScanSession


class FixtureScanner:
    def __init__(self, label, file_name):
        self.label = label
        self.file_name = file_name

    def root(self, path):
        return Entry(self.label, True, 0, 0, 1000)

    def entries(self, path, cancelled):
        yield Entry(self.file_name, False, 7, 4096, 1000)


class TreeStrategyTests(unittest.TestCase):
    def make_session(self, **options):
        session = TreeScanSession(scanner=FixtureScanner("standard root", "standard.txt"), **options)
        self.addCleanup(session.close)
        return session

    def wait_for_finish(self, session):
        deadline = monotonic() + 5
        while monotonic() < deadline:
            status = session.status()
            if status["phase"] != "scanning":
                return status
            sleep(0.01)
        self.fail(f"Timed out: {session.status()}")

    def test_default_reports_standard(self):
        session = self.make_session()
        self.assertIsNone(session.status()["scanner"])
        session.start("fixture")
        status = self.wait_for_finish(session)
        self.assertEqual(status["phase"], "completed")
        self.assertEqual(status["scanner"], "Standard")
        self.assertIsNone(status["scanner_fallback"])

    def test_prepared_provider_reports_mft_and_supplies_rows(self):
        prepared, release = Event(), Event()

        def prepare(path, cancelled):
            prepared.set()
            release.wait(5)
            return FixtureScanner("MFT root", "mft.txt")

        session = self.make_session(prepare_mft=prepare)
        self.addCleanup(release.set)
        started = session.start("fixture")
        self.assertTrue(prepared.wait(2))
        pending = session.status()
        self.assertIsNone(pending["scanner"])
        self.assertIsNone(pending["root"])
        self.assertEqual(session.children(started["generation"], 1)["items"], [])
        release.set()

        status = self.wait_for_finish(session)
        self.assertEqual(status["phase"], "completed")
        self.assertEqual(status["scanner"], "MFT")
        self.assertEqual(status["root"]["name"], "MFT root")
        self.assertEqual(status["files"], 1)
        self.assertEqual(session.children(started["generation"], 1)["items"][0]["name"], "mft.txt")

    def test_unavailable_candidate_root_falls_back_in_same_generation(self):
        class InvalidMft(FixtureScanner):
            def root(self, path):
                raise NtfsProbeUnavailable("MFT access unavailable")

        session = self.make_session(prepare_mft=lambda _path, _cancelled: InvalidMft("bad", "bad.txt"))
        started = session.start("fixture")
        status = self.wait_for_finish(session)
        self.assertEqual(status["generation"], started["generation"])
        self.assertEqual(status["phase"], "completed")
        self.assertEqual(status["scanner"], "Standard")
        self.assertEqual(status["scanner_fallback"], "MFT access unavailable")
        self.assertEqual(status["root"]["name"], "standard root")
        self.assertEqual(status["files"], 1)
        self.assertEqual(session.children(started["generation"], 1)["items"][0]["name"], "standard.txt")

    def test_cancel_during_preparation_does_not_start_standard(self):
        prepared = Event()

        def prepare(path, cancelled):
            prepared.set()
            cancelled.wait(5)
            raise NtfsProbeUnavailable("Preparation cancelled")

        session = self.make_session(prepare_mft=prepare)
        started = session.start("fixture")
        self.assertTrue(prepared.wait(2))
        session.cancel(started["generation"])
        status = self.wait_for_finish(session)
        self.assertEqual(status["phase"], "cancelled")
        self.assertIsNone(status["scanner"])
        self.assertIsNone(status["root"])

    def test_explicit_mft_reader_refuses_standard_fallback(self):
        readers = []

        def unavailable(_path, _cancelled, *, reader):
            readers.append(reader)
            raise NtfsProbeUnavailable("MFT access unavailable")

        session = self.make_session(prepare_mft=unavailable, mft_reader="raw")
        session.start("fixture")
        status = self.wait_for_finish(session)
        self.assertEqual(readers, ["raw"])
        self.assertEqual(status["phase"], "failed")
        self.assertEqual(status["mft_reader"], "raw")
        self.assertIsNone(status["scanner"])
        self.assertIsNone(status["scanner_fallback"])
        self.assertIsNone(status["root"])
