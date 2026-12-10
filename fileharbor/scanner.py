"""Read file metadata without opening contents or following directory links."""

import ctypes
import os
from pathlib import Path
import stat


CATEGORIES = {
    "games": set(),
    "folders": set(),
    "archives": {".zip", ".rar", ".7z", ".tar", ".gz", ".bz2", ".xz", ".tgz", ".zst", ".cab", ".iso", ".img"},
    "documents": {".pdf", ".doc", ".docx", ".xls", ".xlsx", ".ppt", ".pptx", ".txt", ".rtf", ".odt", ".csv", ".epub"},
    "images": {".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".svg", ".ico", ".heic", ".tif", ".tiff", ".psd", ".avif"},
    "video": {".mp4", ".mkv", ".avi", ".mov", ".webm", ".wmv", ".m4v", ".mpeg"},
    "audio": {".mp3", ".wav", ".flac", ".aac", ".ogg", ".m4a", ".wma", ".opus"},
    "installers": {".exe", ".msi", ".msix", ".appx", ".msixbundle", ".appxbundle"},
    "code": {".py", ".js", ".ts", ".tsx", ".jsx", ".html", ".css", ".json", ".sql", ".md", ".toml", ".yaml", ".yml", ".xml", ".sh", ".ps1", ".c", ".cpp", ".h", ".rs", ".go"},
    "other": set(),
}
_EXTENSIONS = {extension: category for category, extensions in CATEGORIES.items() for extension in extensions}


def category_for(path):
    return _EXTENSIONS.get(Path(path).suffix.lower(), "other")


def local_roots():
    """Return fixed and removable Windows drives; exclude network drives."""
    if os.name != "nt":
        return [Path.home()]
    kernel = ctypes.windll.kernel32
    kernel.GetDriveTypeW.argtypes = [ctypes.c_wchar_p]
    kernel.GetDriveTypeW.restype = ctypes.c_uint
    mask = kernel.GetLogicalDrives()
    return [
        Path(f"{chr(65 + index)}:/")
        for index in range(26)
        if mask & (1 << index) and kernel.GetDriveTypeW(f"{chr(65 + index)}:\\") in (2, 3)
    ]


def default_exclusions(roots, app_directory):
    """Initial hardcoded exclusions; user-configurable rules are a later step."""
    paths = [
        Path(os.environ.get("SystemRoot", "C:/Windows")),
        Path(os.environ.get("ProgramFiles", "C:/Program Files")),
        Path(os.environ.get("ProgramFiles(x86)", "C:/Program Files (x86)")),
        Path(os.environ.get("ProgramData", "C:/ProgramData")),
    ]
    if os.name == "nt":
        paths.append(Path.home() / "AppData")
    for root in roots:
        paths.extend(Path(root) / name for name in ("$Recycle.Bin", "System Volume Information", "Recovery"))
    app_directory = Path(app_directory)
    paths.extend(app_directory / name for name in (".venv", ".cache", ".git", "data", "frontend/node_modules", "frontend/dist"))
    return paths


def _key(path):
    return os.path.normcase(os.path.abspath(os.fspath(path)))


def _is_link(metadata):
    return stat.S_ISLNK(metadata.st_mode) or getattr(metadata, "st_reparse_tag", 0) in (0xA0000003, 0xA000000C)


def discover_files(roots, exclusions=(), stop_event=None, on_skip=None):
    """Yield dictionaries from a cancellable iterative directory traversal.

    Inaccessible paths are reported and skipped. Links and Windows junctions
    are not followed. Errors are not confused with an empty successful scan.
    """
    excluded = {_key(path) for path in exclusions}
    excluded_prefixes = tuple(path if path.endswith(os.sep) else path + os.sep for path in excluded)
    pending = [os.path.abspath(os.fspath(root)) for root in roots]
    visited = set()

    def skip(path, reason):
        if on_skip:
            on_skip(str(path), str(reason))

    def is_excluded(path):
        candidate = _key(path)
        return candidate in excluded or candidate.startswith(excluded_prefixes)

    while pending:
        if stop_event is not None and stop_event.is_set():
            return
        directory = pending.pop()
        key = _key(directory)
        if key in visited or is_excluded(directory):
            continue
        visited.add(key)
        try:
            if _is_link(os.stat(directory, follow_symlinks=False)):
                skip(directory, "Directory link not followed")
                continue
            with os.scandir(directory) as entries:
                for entry in entries:
                    if stop_event is not None and stop_event.is_set():
                        return
                    if is_excluded(entry.path):
                        continue
                    try:
                        metadata = entry.stat(follow_symlinks=False)
                        if _is_link(metadata):
                            skip(entry.path, "Link not followed")
                        elif stat.S_ISDIR(metadata.st_mode):
                            pending.append(entry.path)
                        elif stat.S_ISREG(metadata.st_mode):
                            yield {
                                "path": os.path.normpath(entry.path),
                                "category": category_for(entry.name),
                                "size_bytes": metadata.st_size,
                                "modified_at": metadata.st_mtime,
                            }
                    except OSError as error:
                        skip(entry.path, error)
        except OSError as error:
            skip(directory, error)
