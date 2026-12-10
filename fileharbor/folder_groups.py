"""Summarize folders directly beneath configured collection roots."""

import os
from pathlib import Path


def user_collection_roots():
    defaults = {
        "Desktop": Path.home() / "Desktop",
        "Personal": Path.home() / "Documents",
        "{374DE290-123F-4565-9164-39C4925E467B}": Path.home() / "Downloads",
    }
    if os.name == "nt":
        import winreg

        try:
            with winreg.OpenKey(
                winreg.HKEY_CURRENT_USER,
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\User Shell Folders",
            ) as key:
                for name in defaults:
                    try:
                        value = winreg.QueryValueEx(key, name)[0]
                    except OSError:
                        continue
                    if isinstance(value, str) and Path(os.path.expandvars(value)).is_absolute():
                        defaults[name] = Path(os.path.expandvars(value))
        except OSError:
            pass
    return [*defaults.values(), Path.home(), Path.home().parent]


class FolderGroups:
    def __init__(self, roots):
        self._roots = sorted(
            {os.path.normcase(os.path.normpath(root)).rstrip(os.sep) + os.sep for root in roots},
            key=len, reverse=True,
        )
        self.records = {}
        self._partial = set()

    def folder_for(self, path, *, include_direct=False):
        path = os.path.normpath(path)
        normalized = os.path.normcase(path)
        for root in self._roots:
            if normalized.startswith(root):
                tail = path[len(root):].split(os.sep, 1)
                if tail[0] and (len(tail) == 2 or include_direct):
                    return Path(path[:len(root)]) / tail[0]
                return None
        return None

    def note_skip(self, path):
        folder = self.folder_for(path, include_direct=True)
        if folder is not None:
            self._partial.add(folder)

    def add(self, file):
        folder = self.folder_for(file["path"])
        if folder is None:
            return False
        record = self.records.get(folder)
        if record is None:
            record = {
                "path": str(folder), "display_name": folder.name, "category": "folders",
                "entry_kind": "folder", "size_bytes": 0, "contained_files": 0,
                "modified_at": file["modified_at"],
            }
            self.records[folder] = record
        record["size_bytes"] += file["size_bytes"]
        record["contained_files"] += 1
        record["modified_at"] = max(record["modified_at"], file["modified_at"])
        return True

    def summaries(self, stopped):
        for folder, record in self.records.items():
            yield dict(record, measurement_complete=not stopped and folder not in self._partial)
