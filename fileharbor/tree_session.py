"""Own scan generations, bounded directory jobs, and paged model publication."""

from collections import deque
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
import os
from queue import Queue
from threading import Event, RLock, Thread, current_thread
from time import monotonic, perf_counter_ns

from .duplicates import FILE_PAGE_SIZE, GROUP_PAGE_SIZE, DuplicateGroup, SearchCancelled, find_duplicates
from .file_filter import FILTER_PAGE_SIZE, FileFilter
from .mft_timing import MftTiming
from .ntfs_probe import NtfsProbeUnavailable
from .tree_model import ERROR_HISTORY, SORT_FIELDS, PreparedScan, ScanTree
from .tree_scan import StandardScanner


PAGE_LIMIT = 256
CHANGE_HISTORY = 128
CHANGE_LIMIT = 1024


@dataclass(slots=True)
class DuplicateSearch:
    id: int
    cancelled: Event = field(default_factory=Event)
    phase: str = "searching"
    groups: list[DuplicateGroup] = field(default_factory=list)
    skipped: int = 0
    error: str | None = None


@dataclass(slots=True)
class ScanRun:
    generation: int
    path: str
    cancelled: Event = field(default_factory=Event)
    phase: str = "scanning"
    revision: int = 0
    model: ScanTree | None = None
    scanner: str | None = None
    mft_reader: str | None = None
    scanner_fallback: str | None = None
    errors: int = 0
    skipped: int = 0
    error: str | None = None
    warnings: deque = field(default_factory=lambda: deque(maxlen=ERROR_HISTORY))
    changed: deque = field(default_factory=lambda: deque(maxlen=CHANGE_HISTORY))
    filter_id: int = 0
    file_filter: FileFilter | None = None
    duplicates: DuplicateSearch | None = None


class TreeScanSession:
    """Run at most one worker pool. Only the coordinator writes the active tree."""

    def __init__(self, scanner=None, *, prepare_mft=None, mft_reader=None, workers=4, queue_size=8,
                 batch_size=128, benchmark=None):
        if any(type(size) is not int or size < 1 for size in (workers, queue_size, batch_size)):
            raise ValueError("Worker, queue and batch sizes must be positive integers")
        self._scanner = scanner if scanner is not None else StandardScanner()
        self._prepare_mft = prepare_mft
        if mft_reader is not None:
            from .ntfs_scanner import MFT_READERS, prepare_ntfs_scanner

            if mft_reader not in MFT_READERS:
                raise ValueError(f"Unknown MFT reader: {mft_reader}")
            self._prepare_mft = prepare_mft or prepare_ntfs_scanner
        self._mft_reader = mft_reader
        self._benchmark = benchmark
        self._workers = workers
        self._queue_size = queue_size
        self._batch_size = batch_size
        self._lock = RLock()
        self._run = ScanRun(0, "", phase="idle")
        self._request = None
        self._coordinator = None
        self._duplicate_worker = None
        self._closed = False

    def start(self, path):
        if not isinstance(path, str) or not path.strip() or "\0" in path:
            raise ValueError("Choose a valid directory")
        path = os.path.abspath(path)
        with self._lock:
            if self._closed:
                raise RuntimeError("The scanner is closed")
            self._run.cancelled.set()
            if self._run.duplicates is not None:
                self._run.duplicates.cancelled.set()
            self._run = ScanRun(self._run.generation + 1, path, mft_reader=self._mft_reader)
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
            "mft_reader": run.mft_reader,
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

    def filter_start(self, generation, folder_id, kind, extension):
        with self._lock:
            run = self._active(generation)
            if run.phase != "completed" or run.model is None:
                raise ValueError("Complete the scan before filtering files")
            run.file_filter = FileFilter(run.model, folder_id, kind, extension)
            run.filter_id += 1
            return run.filter_id

    def filter_read(self, generation, filter_id, limit):
        if type(limit) is not int or not 1 <= limit <= FILTER_PAGE_SIZE:
            raise ValueError(f"File filter limit must be 1–{FILTER_PAGE_SIZE}")
        with self._lock:
            run = self._active(generation)
            if type(filter_id) is not int or filter_id != run.filter_id or run.file_filter is None:
                raise ValueError("This file filter is no longer active")
            return run.file_filter.read(limit)

    def duplicates_start(self, generation, folder_id):
        with self._lock:
            run = self._active(generation)
            if self._closed or run.phase != "completed" or run.model is None:
                raise ValueError("Complete the scan before searching for duplicates")
            folder = run.model.get(folder_id)
            if not folder.directory or folder.skip:
                raise ValueError("Choose a scanned folder")
            if self._duplicate_worker is not None:
                raise ValueError("Wait for the previous duplicate search to finish")
            job = DuplicateSearch(1 if run.duplicates is None else run.duplicates.id + 1)
            self._duplicate_worker = Thread(
                target=self._find_duplicates, args=(run.model, folder_id, job),
                name="fileharbor-duplicates", daemon=True,
            )
            try:
                self._duplicate_worker.start()
            except RuntimeError:
                self._duplicate_worker = None
                raise
            run.duplicates = job
            return job.id

    def _find_duplicates(self, tree, folder_id, job):
        groups, skipped, error = [], 0, None
        try:
            groups, skipped = find_duplicates(tree, folder_id, job.cancelled)
        except SearchCancelled:
            pass
        except Exception as failure:
            error = str(failure) or type(failure).__name__
        finally:
            with self._lock:
                if job.cancelled.is_set():
                    job.phase = "cancelled"
                elif error is not None:
                    job.phase = "failed"
                    job.error = error
                else:
                    job.phase = "completed"
                    job.groups, job.skipped = groups, skipped
                self._duplicate_worker = None

    def _duplicate_job(self, generation, search_id):
        run = self._active(generation)
        job = run.duplicates
        if job is None or type(search_id) is not int or search_id != job.id:
            raise ValueError("This duplicate search is no longer active")
        return run, job

    def duplicates_cancel(self, generation, search_id):
        with self._lock:
            _, job = self._duplicate_job(generation, search_id)
            if job.phase == "searching":
                job.cancelled.set()

    def duplicates_read(self, generation, search_id, offset):
        if type(offset) is not int or offset < 0:
            raise ValueError("Group page offset must be nonnegative")
        with self._lock:
            _, job = self._duplicate_job(generation, search_id)
            return {
                "phase": job.phase, "skipped": job.skipped, "error": job.error, "total": len(job.groups),
                "groups": [
                    {"id": index, "size": group.size, "allocated": group.allocated,
                     "allocated_partial": group.allocated_partial, "copies": group.copies,
                     "paths": len(group.files)}
                    for index, group in enumerate(job.groups[offset:offset + GROUP_PAGE_SIZE], offset)
                ],
            }

    def duplicates_files(self, generation, search_id, group_id, offset):
        if type(group_id) is not int or type(offset) is not int or offset < 0:
            raise ValueError("Invalid duplicate file page")
        with self._lock:
            run, job = self._duplicate_job(generation, search_id)
            if not 0 <= group_id < len(job.groups):
                raise ValueError("Unknown duplicate group")
            files = job.groups[group_id].files
            return [
                {"id": node_id, "name": run.model.nodes[node_id].name, "path": run.model.path(node_id)}
                for node_id in files[offset:offset + FILE_PAGE_SIZE]
            ]

    def explorer_target(self, generation, node_id):
        with self._lock:
            run = self._active(generation)
            if run.model is None:
                raise ValueError("There is no active scan tree")
            return run.model.path(node_id), run.model.get(node_id).directory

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
            if self._run.duplicates is not None:
                self._run.duplicates.cancelled.set()
            if self._request is not None:
                self._run.phase = "cancelled"
                self._publish(self._run)
            self._request = None
            workers = [worker for worker in (self._coordinator, self._duplicate_worker)
                       if worker is not None and worker is not current_thread()]
        deadline = monotonic() + 10
        for worker in workers:
            worker.join(timeout=max(0, deadline - monotonic()))
        return not any(worker.is_alive() for worker in workers)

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
                    if self._benchmark is not None and run.phase != "completed":
                        self._benchmark.emit("failed", error=run.error or run.phase)

    def _scan(self, run):
        scanner, root, fallback = self._scanner, None, None
        scanner_name = "Standard"
        if self._prepare_mft is not None:
            try:
                # The candidate prepares and validates its data while private.
                # A fallback must happen before the model or any rows exist.
                options = {} if run.mft_reader is None else {"reader": run.mft_reader}
                if self._benchmark is not None:
                    timing = options["timing"] = MftTiming()
                    started = perf_counter_ns()
                candidate = self._prepare_mft(run.path, run.cancelled, **options)
                if self._benchmark is not None:
                    timing.scan_elapsed_ns = perf_counter_ns() - started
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
                        if self._benchmark is not None:
                            self._benchmark.model_ready(self._status(), timing)
                        return
                root = candidate.root(run.path)
                scanner, scanner_name = candidate, "MFT"
            except NtfsProbeUnavailable as error:
                if run.mft_reader is not None:
                    raise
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
