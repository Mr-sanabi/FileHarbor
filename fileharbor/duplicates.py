"""Find identical file data among the paths in a completed scan."""

from collections import defaultdict
from contextlib import contextmanager
from dataclasses import dataclass
from hashlib import sha256
import os
import stat

from .windows_metadata import WindowsMetadata


HASH_CHUNK_SIZE = 1024 * 1024
GROUP_PAGE_SIZE = 32
FILE_PAGE_SIZE = 64


class SearchCancelled(Exception):
    pass


@dataclass(frozen=True, slots=True)
class DuplicateGroup:
    files: tuple[int, ...]
    copies: int
    size: int
    allocated: int | None
    allocated_partial: bool


def _check_cancelled(cancelled):
    if cancelled.is_set():
        raise SearchCancelled


def _descendants(tree, folder_id):
    stack = [iter(tree.get(folder_id).children or ())]
    while stack:
        node_id = next(stack[-1], None)
        if node_id is None:
            stack.pop()
            continue
        node = tree.nodes[node_id]
        yield node_id, node
        if node.children:
            stack.append(iter(node.children))


@contextmanager
def _open_content(path, expected_size, expected_modified):
    if os.path.realpath(path) != path:
        raise OSError("File location changed since the scan")
    flags = os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW
    with open(path, "rb", opener=lambda name, _: os.open(name, flags)) as stream:
        before = os.fstat(stream.fileno())
        if (not stat.S_ISREG(before.st_mode) or before.st_size != expected_size
                or (expected_modified is not None and before.st_mtime_ns // 1_000_000 != expected_modified)):
            raise OSError("File changed since the scan or is unavailable")
        identity = (before.st_dev, before.st_ino) if before.st_nlink > 1 else None
        blocks = getattr(before, "st_blocks", None)
        yield stream, identity, blocks * 512 if blocks is not None else None
        after = os.fstat(stream.fileno())
        if (after.st_size, after.st_mtime_ns, after.st_ctime_ns) != (
            before.st_size, before.st_mtime_ns, before.st_ctime_ns,
        ):
            raise OSError("File changed while being read")


def _digest(open_content, path, node, cancelled):
    digest = sha256()
    total = 0
    with open_content(path, node.size, node.modified) as (stream, identity, allocated):
        while True:
            _check_cancelled(cancelled)
            block = stream.read(HASH_CHUNK_SIZE)
            if not block:
                break
            digest.update(block)
            total += len(block)
            if total > node.size:
                raise OSError("File grew while being read")
        if total != node.size:
            raise OSError("File size changed while being read")
    return digest.digest(), identity, allocated


def find_duplicates(tree, folder_id, cancelled):
    by_size = defaultdict(list)
    skipped = 0
    for node_id, node in _descendants(tree, folder_id):
        _check_cancelled(cancelled)
        if node.directory:
            continue
        if node.skip or node.link or node.missing_size:
            skipped += 1
        else:
            by_size[node.size].append(node_id)

    open_content = WindowsMetadata().open_content if os.name == "nt" else _open_content
    groups = []
    for size, node_ids in by_size.items():
        _check_cancelled(cancelled)
        if len(node_ids) < 2:
            continue
        by_digest = defaultdict(list)
        for node_id in node_ids:
            _check_cancelled(cancelled)
            try:
                digest, identity, allocated = _digest(
                    open_content, tree.path(node_id), tree.nodes[node_id], cancelled,
                )
            except OSError:
                skipped += 1
                continue
            by_digest[digest].append((node_id, identity, allocated))
        for matches in by_digest.values():
            _check_cancelled(cancelled)
            if len(matches) < 2:
                continue
            allocations = {}
            for node_id, identity, allocated in matches:
                _check_cancelled(cancelled)
                key = identity if identity is not None else node_id
                if key not in allocations or allocations[key] is None:
                    allocations[key] = allocated
            if len(allocations) < 2:
                continue  # Multiple names for one file do not form a duplicate group.
            measured = [value for value in allocations.values() if value is not None]
            groups.append(DuplicateGroup(
                tuple(node_id for node_id, _, _ in matches), len(allocations), size,
                sum(measured) if measured else None, len(measured) != len(allocations),
            ))
    groups.sort(key=lambda group: (group.allocated is not None, group.allocated or 0, group.size), reverse=True)
    return groups, skipped
