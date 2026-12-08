"""Application operations, independent of the desktop host and frontend."""

from pathlib import Path
import threading
import time

import scanner
import storage


PAGE_SIZE = 200
BATCH_SIZE = 250


class Application:
    """Own one session and scanner; open SQLite connections in their own thread."""

    def __init__(self, database_path, roots, exclusions=()):
        self._database_path = Path(database_path)
        self._database_path.parent.mkdir(parents=True, exist_ok=True)
        self._roots = [str(Path(root).absolute()) for root in roots]
        self._exclusions = list(exclusions)
        self._lock = threading.RLock()
        self._stop = threading.Event()
        self._worker = None
        self._closing = False
        self._closed = False
        self._progress = {"phase": "idle", "discovered": 0, "skipped": 0, "error": None}
        self._skipped_examples = []
        connection = storage.open_database(self._database_path)
        try:
            self._recovered = storage.begin_session(connection)
        finally:
            connection.close()

    def get_snapshot(self, options=None):
        options = options or {}
        category = options.get("category") or None
        if category is not None and category not in scanner.CATEGORIES:
            raise ValueError("Unknown file category.")
        quarantine_only = options.get("view", "catalog") == "quarantine"
        sort_by = options.get("sort_by", "size_bytes")
        descending = options.get("descending", True)
        page = options.get("page", 0)
        if type(page) is not int or page < 0:
            raise ValueError("Page must be a nonnegative integer.")
        if type(descending) is not bool:
            raise ValueError("Sort direction must be a boolean.")
        with self._lock:
            connection = storage.open_database(self._database_path)
            try:
                overall = storage.get_summary(connection)
                quarantine = storage.get_summary(connection, quarantine_only=True)
                filtered = storage.get_summary(connection, category=category, quarantine_only=quarantine_only)
                last_page = max(0, (filtered["file_count"] - 1) // PAGE_SIZE)
                page = min(page, last_page)
                files = storage.get_files(
                    connection, category=category, quarantine_only=quarantine_only,
                    sort_by=sort_by, descending=descending, limit=PAGE_SIZE, offset=page * PAGE_SIZE,
                )
                categories = storage.get_categories(connection)
            finally:
                connection.close()
            return {
                "files": files, "overall": overall, "quarantine": quarantine,
                "filtered": filtered, "categories": categories,
                "page": page, "page_size": PAGE_SIZE,
                "scan": dict(self._progress), "roots": list(self._roots),
                "recovered": self._recovered,
            }

    def start_scan(self):
        with self._lock:
            if self._closing:
                raise RuntimeError("The application is closing.")
            if self._worker is not None and self._worker.is_alive():
                return {"started": False}
            connection = storage.open_database(self._database_path)
            try:
                storage.clear_catalog(connection)
            finally:
                connection.close()
            self._stop.clear()
            self._skipped_examples = []
            self._progress = {"phase": "scanning", "discovered": 0, "skipped": 0, "error": None}
            self._recovered = False
            self._worker = threading.Thread(target=self._scan, name="fileharbor-scan", daemon=True)
            self._worker.start()
        return {"started": True}

    def stop_scan(self):
        self._stop.set()
        return {"stopping": True}

    def set_quarantine(self, file_ids, quarantined):
        if not isinstance(file_ids, list) or len(file_ids) > PAGE_SIZE:
            raise ValueError(f"Select at most {PAGE_SIZE} files at a time.")
        if any(type(file_id) is not int or file_id < 1 for file_id in file_ids):
            raise ValueError("File identifiers must be positive integers.")
        if type(quarantined) is not bool:
            raise ValueError("Quarantine state must be a boolean.")
        with self._lock:
            if self._closing:
                raise RuntimeError("The application is closing.")
            connection = storage.open_database(self._database_path)
            try:
                storage.set_quarantine(connection, file_ids, quarantined)
            finally:
                connection.close()
        return {"saved": True}

    def _on_skip(self, path, reason):
        with self._lock:
            self._progress["skipped"] += 1
            if len(self._skipped_examples) < 20:
                self._skipped_examples.append({"path": path, "reason": reason})

    def _scan(self):
        connection = None
        try:
            with self._lock:
                connection = storage.open_database(self._database_path)
            batch = []
            last_flush = time.monotonic()
            for record in scanner.discover_files(
                self._roots, self._exclusions, self._stop, self._on_skip
            ):
                batch.append(record)
                if len(batch) >= BATCH_SIZE or time.monotonic() - last_flush >= 0.3:
                    self._save_batch(connection, batch)
                    batch = []
                    last_flush = time.monotonic()
            if batch:
                self._save_batch(connection, batch)
            with self._lock:
                self._progress["phase"] = "stopped" if self._stop.is_set() else "completed"
        except Exception as error:
            with self._lock:
                self._progress["phase"] = "failed"
                self._progress["error"] = str(error)
        finally:
            if connection is not None:
                connection.close()

    def _save_batch(self, connection, batch):
        with self._lock:
            storage.save_files(connection, batch)
            self._progress["discovered"] += len(batch)

    def _stop_worker(self):
        with self._lock:
            if self._closed:
                return True
            self._closing = True
            self._stop.set()
            worker = self._worker
        if worker is not None:
            worker.join(timeout=10)
            if worker.is_alive():
                return False
        return True

    def close(self):
        """Stop discovery before committing cleanup; False keeps the window open."""
        if not self._stop_worker():
            return False
        with self._lock:
            if self._closed:
                return True
            connection = storage.open_database(self._database_path)
            try:
                storage.finish_session(connection)
            finally:
                connection.close()
            self._closed = True
        return True

    def abort(self):
        """Stop after a host failure, preserving the catalog and unclean marker."""
        stopped = self._stop_worker()
        with self._lock:
            self._closed = True
        return stopped
