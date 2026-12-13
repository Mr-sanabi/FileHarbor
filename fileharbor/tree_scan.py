"""Scanner contract and standard metadata-only implementation for the tree."""

from dataclasses import dataclass
import os
import stat
from threading import Event
from typing import Iterator, Protocol

from . import windows_metadata


@dataclass(frozen=True, slots=True)
class Entry:
    name: str
    directory: bool
    size: int | None
    allocated: int | None
    modified: int | None
    identity: tuple[int, bytes | int] | None = None
    skip: bool = False
    link: bool = False
    error: str | None = None


class DirectoryScanner(Protocol):
    def root(self, path: str) -> Entry: ...

    def entries(self, path: str, cancelled: Event) -> Iterator[Entry]: ...


class StandardScanner:
    """Provide equivalent input records without exposing platform details to the builder."""

    def __init__(self):
        self.windows = windows_metadata.WindowsMetadata() if os.name == "nt" else None

    def root(self, path):
        if self.windows is not None:
            data = self.windows.attributes(path)
            attrs = data.dwFileAttributes
            directory = bool(attrs & windows_metadata.DIRECTORY)
            blocked = bool(attrs & (windows_metadata.REPARSE | windows_metadata.OFFLINE_OR_RECALL))
            modified = windows_metadata.modified_ms(data)
        else:
            data = os.stat(path, follow_symlinks=False)
            directory = stat.S_ISDIR(data.st_mode)
            blocked = stat.S_ISLNK(data.st_mode)
            modified = data.st_mtime_ns // 1_000_000
        if not directory or blocked:
            raise OSError("Choose a directory or drive that is not a link or cloud placeholder")
        # A drive root retains its full label. For a selected folder the UI can
        # also read the absolute path from session status.
        return Entry(os.path.basename(os.path.normpath(path)) or path, True, 0, 0, modified)

    def entries(self, path, cancelled):
        if self.windows is not None:
            yield from self._windows_entries(path, cancelled)
            return
        with os.scandir(path) as entries:
            for entry in entries:
                if cancelled.is_set():
                    return
                try:
                    data = entry.stat(follow_symlinks=False)
                except OSError as error:
                    yield Entry(entry.name, False, None, None, None, skip=True, error=str(error))
                    continue
                directory = stat.S_ISDIR(data.st_mode)
                regular = stat.S_ISREG(data.st_mode)
                link = stat.S_ISLNK(data.st_mode)
                allocation = 0 if directory else getattr(data, "st_blocks", None)
                if regular and allocation is not None:
                    allocation *= 512
                elif not directory:
                    allocation = None
                identity = (data.st_dev, data.st_ino) if regular and data.st_nlink > 1 else None
                yield Entry(
                    entry.name,
                    directory,
                    data.st_size if regular else (0 if directory else None),
                    allocation,
                    data.st_mtime_ns // 1_000_000,
                    identity,
                    skip=not (directory or regular),
                    link=link,
                )

    def _windows_entries(self, path, cancelled):
        with_entries = self.windows.list_directory(path)
        try:
            for data in with_entries:
                if cancelled.is_set():
                    return
                # The native enumerator reuses its buffer; copy fields before advancing.
                name = data.cFileName
                attrs = data.dwFileAttributes
                directory = bool(attrs & windows_metadata.DIRECTORY)
                link = bool(attrs & windows_metadata.REPARSE)
                blocked = bool(attrs & (windows_metadata.REPARSE | windows_metadata.OFFLINE_OR_RECALL))
                size = 0 if directory else windows_metadata.logical_size(data)
                allocated, identity, error = (0 if directory and not blocked else None), None, None
                if not directory and not blocked:
                    try:
                        allocated, identity = self.windows.file_metrics(os.path.join(path, name), size)
                    except OSError as failure:
                        error = str(failure)
                yield Entry(
                    name, directory, size, allocated, windows_metadata.modified_ms(data),
                    identity, skip=blocked, link=link, error=error,
                )
        finally:
            with_entries.close()
