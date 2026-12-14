"""Own scan generations, bounded directory jobs, and paged model publication."""

from collections import deque
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
import os
from queue import Queue
from threading import Event, RLock, Thread, current_thread

from .ntfs_probe import NtfsProbeUnavailable
from .tree_model import ERROR_HISTORY, SORT_FIELDS, PreparedScan, ScanTree
from .tree_scan import StandardScanner


PAGE_LIMIT = 256
CHANGE_HISTORY = 128
CHANGE_LIMIT = 1024


@dataclass(slots=True)
class ScanRun:
    generation: int
    path: str
    cancelled: Event = field(default_factory=Event)
    phase: str = "scanning"
    revision: int = 0
    model: ScanTree | None = None
    scanner: str | None = None
    scanner_fallback: str | None = None
    errors: int = 0
    skipped: int = 0
    error: str | None = None
    warnings: deque = field(default_factory=lambda: deque(maxlen=ERROR_HISTORY))
    changed: deque = field(default_factory=lambda: deque(maxlen=CHANGE_HISTORY))


class TreeScanSession:
    """Run at most one worker pool. Only the coordinator writes the active tree."""

    def __init__(self, scanner=None, *, prepare_mft=None, workers=4, queue_size=8, batch_size=128):
        if any(type(size) is not int or size < 1 for size in (workers, queue_size, batch_size)):
            raise ValueError("Worker, queue and batch sizes must be positive integers")
        self._scanner = scanner if scanner is not None else StandardScanner()
        self._prepare_mft = prepare_mft
        self._workers = workers
        self._queue_size = queue_size
        self._batch_size = batch_size
        self._lock = RLock()
        self._run = ScanRun(0, "", phase="idle")
        self._request = None
        self._coordinator = None
        self._closed = False

    def start(self, path):
        if not isinstance(path, str) or not path.strip() or "\0" in path:
            raise ValueError("Choose a valid directory")
        path = os.path.abspath(path)
        with self._lock:
            if self._closed:
                raise RuntimeError("The scanner is closed")
            self._run.cancelled.set()
            self._run = ScanRun(self._run.generation + 1, path)
            self._request = self._run
            if self._coordinator is None:
                self._coordinator = Thread(target=self._serve, name="fileharbor-tree", daemon=True)
                self._coordinator.start()
            return self._status()

    def _active(self, generation):
        if type(generation) is not int or generation != self._run.generation:
            raise ValueError("This scan generation is no longer active")
        return self._run

    def _status(self):
        run = self._run
        root = run.model.dto(1) if run.model is not None else None
        return {
            "generation": run.generation,
            "revision": run.revision,
            "phase": run.phase,
            "scanner": run.scanner,
            "scanner_fallback": run.scanner_fallback,
            "path": run.path,
            "root": root,
            "files": root["files"] if root is not None else 0,
            "folders": root["folders"] if root is not None else 0,
            "errors": run.errors,
            "skipped": run.skipped,
            "error": run.error,
            "warnings": list(run.warnings),
        }

    def status(self):
        with self._lock:
            return self._status()

    def cancel(self, generation=None):
        with self._lock:
            run = self._run if generation is None else self._active(generation)
            if run.phase == "scanning":
                run.cancelled.set()
            return self._status()

    def node(self, generation, node_id):
        with self._lock:
            run = self._active(generation)
            return run.model.dto(node_id) if run.model is not None else None

    def children(self, generation, parent_id, offset=0, limit=PAGE_LIMIT, sort="name", descending=False):
        if type(offset) is not int or offset < 0 or type(limit) is not int or not 1 <= limit <= PAGE_LIMIT:
            raise ValueError(f"Child page offset must be nonnegative and limit must be 1–{PAGE_LIMIT}")
        if not isinstance(sort, str) or sort not in SORT_FIELDS or type(descending) is not bool:
            raise ValueError("Invalid tree sort options")
        with self._lock:
            run = self._active(generation)
            total, items = run.model.page(parent_id, offset, limit, sort, descending) if run.model else (0, [])
            return {
                "generation": generation, "revision": run.revision,
                "offset": offset, "total": total, "items": items,
            }

    def changes(self, generation, after_revision):
        with self._lock:
            run = self._active(generation)
            if type(after_revision) is not int or not 0 <= after_revision <= run.revision:
                raise ValueError("Invalid tree revision")
            reset = bool(run.changed and after_revision < run.changed[0][0] - 1)
            parents = set()
            if not reset:
                for revision, batch in run.changed:
                    if revision > after_revision:
                        if batch is None:
                            reset = True
                            break
                        parents.update(batch)
                        if len(parents) > CHANGE_LIMIT:
                            reset = True
                            break
            return {
                "generation": generation, "revision": run.revision, "reset": reset,
                "parents": [] if reset else sorted(parents),
            }

    def close(self):
        with self._lock:
            self._closed = True
            self._run.cancelled.set()
            if self._request is not None:
                self._run.phase = "cancelled"
                self._publish(self._run)
            self._request = None
            coordinator = self._coordinator
        if coordinator is None or coordinator is current_thread():
            return True
        coordinator.join(timeout=10)
        return not coordinator.is_alive()

    def _serve(self):
        while True:
            with self._lock:
                run, self._request = self._request, None
                if run is None:
                    self._coordinator = None
                    return
            try:
                if not run.cancelled.is_set():
                    self._scan(run)
            except Exception as error:
                with self._lock:
                    if not run.cancelled.is_set():
                        run.phase = "failed"
                        run.error = str(error)
                        run.errors += 1
            finally:
                with self._lock:
                    if run.phase == "scanning":
                        run.phase = "cancelled" if run.cancelled.is_set() else "completed"
                    self._publish(run)

    def _scan(self, run):
        scanner, root, fallback = self._scanner, None, None
        scanner_name = "Standard"
        if self._prepare_mft is not None:
            try:
                # The candidate prepares and validates its data while private.
                # A fallback must happen before the model or any rows exist.
                candidate = self._prepare_mft(run.path, run.cancelled)
                with self._lock:
                    if run.cancelled.is_set():
                        return
                    if isinstance(candidate, PreparedScan):
                        run.model = candidate.model
                        run.skipped = candidate.skipped
                        run.errors = candidate.errors
                        run.warnings.extend(candidate.warnings)
                        run.scanner = "MFT"
                        self._publish(run)
                        return
                root = candidate.root(run.path)
                scanner, scanner_name = candidate, "MFT"
            except NtfsProbeUnavailable as error:
                fallback = str(error)

        with self._lock:
            if run.cancelled.is_set():
                return
            run.scanner, run.scanner_fallback = scanner_name, fallback

        if root is None:
            root = scanner.root(run.path)

        with self._lock:
            if run.cancelled.is_set():
                return
            run.model = ScanTree(run.path, root)
            self._publish(run)
        self._build(run, scanner)

    def _read_directory(self, scanner, node_id, path, cancelled, results):
        batch, error = [], None
        try:
            if cancelled.is_set():
                return
            for entry in scanner.entries(path, cancelled):
                if cancelled.is_set():
                    break
                batch.append(entry)
                if len(batch) == self._batch_size:
                    results.put((node_id, batch, None))
                    batch = []
        except Exception as failure:
            error = str(failure)
        finally:
            if batch:
                results.put((node_id, batch, None))
            results.put((node_id, None, error))

    def _build(self, run, scanner):
        results = Queue(maxsize=self._queue_size)
        cursor = 1
        pending = set()
        with ThreadPoolExecutor(max_workers=self._workers, thread_name_prefix="fileharbor-list") as pool:
            try:
                while True:
                    # Previously discovered directories are the scheduling frontier.
                    # Only these in-flight jobs carry a redundant absolute path.
                    while len(pending) < self._workers and not run.cancelled.is_set():
                        with self._lock:
                            while cursor < len(run.model.nodes):
                                node_id = cursor
                                node = run.model.nodes[cursor]
                                cursor += 1
                                if node.directory and not node.skip:
                                    path = run.model.path(node_id)
                                    break
                            else:
                                break
                        pool.submit(self._read_directory, scanner, node_id, path, run.cancelled, results)
                        pending.add(node_id)
                    if not pending:
                        return
                    node_id, batch, error = results.get()
                    if batch is None:
                        pending.remove(node_id)
                    with self._lock:
                        if run.cancelled.is_set():
                            continue
                        if batch is None:
                            run.model.finish_directory(node_id, error is not None)
                            if error is not None:
                                self._warning(run, node_id, error)
                                if node_id == 1:
                                    run.phase = "failed"
                                    run.error = error
                                    run.cancelled.set()
                        else:
                            for entry in batch:
                                run.model.add(node_id, entry)
                                run.skipped += int(entry.skip)
                                if entry.error is not None:
                                    self._warning(run, node_id, f"{entry.name}: {entry.error}")
                        self._publish(run)
            except Exception as error:
                # Shutdown must consume terminal messages from blocked producers.
                # Preserve the original coordinator error for the failed state.
                with self._lock:
                    if not run.cancelled.is_set():
                        run.phase = "failed"
                        run.error = str(error)
                        run.errors += 1
                    run.cancelled.set()
                while pending:
                    node_id, batch, _ = results.get()
                    if batch is None:
                        pending.remove(node_id)
                raise

    def _warning(self, run, node_id, message):
        run.errors += 1
        run.warnings.append({"node_id": node_id, "message": message})

    def _publish(self, run):
        run.revision += 1
        parents = run.model.take_changes() if run.model is not None else ()
        run.changed.append((run.revision, frozenset(parents) if len(parents) <= CHANGE_LIMIT else None))
