"""Application operations, independent of the desktop host and frontend."""

from pathlib import Path
import threading
import time

from . import folder_groups, installations, scanner, storage


PAGE_SIZE = 200
BATCH_SIZE = 1000


class Application:
    """Own one session and scanner; open SQLite connections in their own thread."""

    def __init__(self, database_path, roots, exclusions=(), *, folder_roots=()):
        self._database_path = Path(database_path)
        self._database_path.parent.mkdir(parents=True, exist_ok=True)
        self._roots = [str(Path(root).absolute()) for root in roots]
        self._exclusions = list(exclusions)
        self._folder_roots = list(folder_roots)
        self._lock = threading.RLock()
        self._stop = threading.Event()
        self._worker = None
        self._closing = False
        self._closed = False
        self._revision = 0
        self._cleared_component_marks = 0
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
        # A read transaction gives a consistent page without holding the worker's
        # Python lock across sorting/aggregation. No schema writes on read paths.
        with self._lock:
            status = self.get_status()
        connection = storage.connect_database(self._database_path)
        try:
            with connection:
                connection.execute("BEGIN")
                overall = storage.get_summary(connection)
                quarantine = storage.get_summary(connection, quarantine_only=True)
                if category is None:
                    filtered = quarantine if quarantine_only else overall
                else:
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
            "page": page, "page_size": PAGE_SIZE, **status,
            "roots": list(self._roots), "recovered": self._recovered,
            "cleared_component_marks": self._cleared_component_marks,
        }

    def get_status(self):
        """Cheap progress check; unchanged data does not reload the file table."""
        with self._lock:
            return {"revision": self._revision, "scan": dict(self._progress)}

    def start_scan(self):
        with self._lock:
            if self._closing:
                raise RuntimeError("The application is closing.")
            if self._worker is not None and self._worker.is_alive():
                return {"started": False}
            connection = storage.connect_database(self._database_path)
            try:
                storage.clear_catalog(connection)
            finally:
                connection.close()
            self._stop.clear()
            self._revision += 1
            self._skipped_examples = []
            self._progress = {"phase": "scanning", "discovered": 0, "skipped": 0, "error": None}
            self._recovered = False
            self._worker = threading.Thread(target=self._scan, name="fileharbor-scan", daemon=True)
            self._worker.start()
        return {"started": True}

    def stop_scan(self):
        self._stop.set()
        return {"stopping": True}

    def set_quarantine(self, file_ids, quarantined, expected_paths=None):
        if not isinstance(file_ids, list) or len(file_ids) > PAGE_SIZE:
            raise ValueError(f"Select at most {PAGE_SIZE} files at a time.")
        if any(type(file_id) is not int or file_id < 1 for file_id in file_ids):
            raise ValueError("File identifiers must be positive integers.")
        if type(quarantined) is not bool:
            raise ValueError("Quarantine state must be a boolean.")
        with self._lock:
            if self._closing:
                raise RuntimeError("The application is closing.")
            connection = storage.connect_database(self._database_path)
            try:
                if file_ids:
                    placeholders = ",".join("?" for _ in file_ids)
                    rows = connection.execute(
                        f"SELECT id, path, entry_kind FROM files WHERE id IN ({placeholders})", file_ids
                    ).fetchall()
                    if any(row["entry_kind"] == "folder" for row in rows):
                        raise ValueError("Folders cannot be marked for quarantine.")
                    current = {str(row["id"]): row["path"] for row in rows}
                    if expected_paths is not None and (not isinstance(expected_paths, dict) or any(
                        not isinstance(expected_paths.get(str(file_id)), str)
                        or current.get(str(file_id)) != expected_paths[str(file_id)]
                        for file_id in file_ids
                    )):
                        raise ValueError("The selected items changed. Refresh and select them again.")
                storage.set_quarantine(connection, file_ids, quarantined)
                self._revision += 1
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
                connection = storage.connect_database(self._database_path)
            games = installations.find_games(self._roots)
            with self._lock:
                self._cleared_component_marks = storage.remove_installation_children(
                    connection, [game.path for game in games]
                )
                self._revision += 1
            batch = []
            groups = folder_groups.FolderGroups(self._folder_roots)

            def on_skip(path, reason):
                groups.note_skip(path)
                self._on_skip(path, reason)

            last_flush = time.monotonic()
            protected = [game.path for game in games]
            for game in games:
                if game.manifest:
                    protected.append(game.manifest)
                    if game.source == "Steam":
                        protected.append(game.manifest.parent / "libraryfolders.vdf")
            for record in scanner.discover_files(
                self._roots, self._exclusions + protected, self._stop, on_skip
            ):
                if groups.add(record):
                    continue
                batch.append(record)
                if len(batch) >= BATCH_SIZE or time.monotonic() - last_flush >= 0.3:
                    self._save_batch(connection, batch)
                    batch = []
                    last_flush = time.monotonic()
            if batch:
                self._save_batch(connection, batch)
                batch = []
            if groups.records:
                marked = connection.execute(
                    "SELECT id, path FROM files WHERE in_quarantine = 1 AND entry_kind = 'file'"
                )
                covered = [row["id"] for row in marked if groups.folder_for(row["path"]) in groups.records]
                self._save_batch(connection, list(groups.summaries(self._stop.is_set())), covered)
            for game in games:
                if self._stop.is_set():
                    break
                with self._lock:
                    self._progress["current_item"] = game.name
                record = installations.measure_game(game, self._stop, self._on_skip)
                if record is not None:
                    batch.append(record)
                    self._save_batch(connection, batch)
                    batch = []
            if batch:
                self._save_batch(connection, batch)
            with self._lock:
                self._progress["phase"] = "stopped" if self._stop.is_set() else "completed"
                self._progress["current_item"] = None
        except Exception as error:
            with self._lock:
                self._progress["phase"] = "failed"
                self._progress["error"] = str(error)
        finally:
            if connection is not None:
                connection.close()

    def _save_batch(self, connection, batch, covered=()):
        with self._lock:
            storage.save_files(connection, batch, covered)
            self._progress["discovered"] += len(batch)
            self._revision += 1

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
            connection = storage.connect_database(self._database_path)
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
