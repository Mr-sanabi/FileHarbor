"""MFT directory provider admitted by a read-only Win32 parity pass."""

import ntpath
import re
from threading import Event

from .ntfs_probe import FileReference, NtfsProbeUnavailable, cancelled_check, read_mft_records
from .tree_scan import Entry, StandardScanner
from .windows_metadata import OFFLINE_OR_RECALL, REPARSE


_VOLUME_ROOT_RECORD = 5
_BLOCKED = OFFLINE_OR_RECALL | REPARSE


class NtfsDirectoryScanner:
    """Expose the prepared tree through the standard directory contract."""

    def __init__(self, path: str, root: Entry, directories: dict[str, tuple[Entry, ...]]):
        self._path = path
        self._root = root
        self._directories = directories

    def root(self, path: str) -> Entry:
        if ntpath.normpath(path) != self._path:
            raise NtfsProbeUnavailable("MFT root does not match the authorized scan path")
        return self._root

    def entries(self, path: str, cancelled: Event):
        directory = self._directories.get(ntpath.normpath(path))
        if directory is None:
            raise NtfsProbeUnavailable("Directory was not authorized by the MFT parity check")
        for entry in directory:
            if cancelled.is_set():
                return
            yield entry


def _index_records(records, cancelled):
    by_reference = {}
    children = {}
    root = None
    for ordinal, record in records:
        cancelled_check(cancelled)
        if not record.sequence:
            raise NtfsProbeUnavailable("In-use MFT record has no sequence")
        reference = FileReference(ordinal, record.sequence)
        if reference in by_reference:
            raise NtfsProbeUnavailable("Duplicate MFT file reference")
        by_reference[reference] = record
        if ordinal == _VOLUME_ROOT_RECORD:
            if root is not None or not record.directory:
                raise NtfsProbeUnavailable("MFT volume root is ambiguous")
            root = reference
        for name in record.names:
            if name.namespace == 2 or (reference == root and name.parent == root):
                # The DOS alias is not a second result in Win32 enumeration.
                continue
            siblings = children.setdefault(name.parent, {})
            if siblings.setdefault(name.text, reference) != reference:
                raise NtfsProbeUnavailable("MFT names refer to multiple files")
    if root is None:
        raise NtfsProbeUnavailable("MFT volume root is missing")
    return root, by_reference, children


def _authorize_ancestors(drive, components, standard, cancelled):
    current_path = drive + "\\"
    authorized = standard.root(current_path)
    for component in components:
        cancelled_check(cancelled)
        current_path = ntpath.join(current_path, component)
        authorized = standard.root(current_path)
    return authorized


def _resolve_root(components, root, by_reference, children, cancelled):
    for component in components:
        cancelled_check(cancelled)
        matches = [
            reference for name, reference in children.get(root, {}).items()
            if name.casefold() == component.casefold()
        ]
        if len(matches) != 1:
            raise NtfsProbeUnavailable("Selected directory is absent or ambiguous in MFT")
        root = matches[0]
        record = by_reference[root]
        if not record.directory or record.attributes is None or record.attributes & _BLOCKED:
            raise NtfsProbeUnavailable("Selected MFT path includes an unverified directory")
    return root


def _validate_entry(entry, record):
    if record.attributes is None or entry.directory != record.directory:
        raise NtfsProbeUnavailable("MFT entry kind or attributes differ from Win32")
    if (
        entry.skip != bool(record.attributes & _BLOCKED)
        or entry.link != bool(record.attributes & REPARSE)
    ):
        raise NtfsProbeUnavailable("MFT entry traversal flags differ from Win32")
    if entry.modified != record.modified:
        raise NtfsProbeUnavailable("MFT entry modification time differs from Win32")
    if entry.directory or entry.skip:
        return entry
    if (
        entry.error is not None or entry.allocated is None or record.size is None
        or entry.size != record.size or record.links < 1
    ):
        raise NtfsProbeUnavailable("MFT file metadata cannot be verified against Win32")
    if record.allocation is not None and record.allocation != entry.allocated:
        raise NtfsProbeUnavailable("MFT file allocation differs from Win32")
    if bool(entry.identity) != (record.links > 1):
        raise NtfsProbeUnavailable("MFT hard link count differs from Win32")
    # Resident data has no on-disk allocation field equivalent to
    # FileStandardInfo. Keep the allocation observed by the current token.
    allocated = entry.allocated if record.allocation is None else record.allocation
    return Entry(entry.name, False, record.size, allocated, record.modified, entry.identity)


def _track_link(reference, identity, raw_to_windows, windows_to_raw):
    if raw_to_windows.setdefault(reference, identity) != identity:
        raise NtfsProbeUnavailable("MFT aliases refer to different Win32 files")
    if windows_to_raw.setdefault(identity, reference) != reference:
        raise NtfsProbeUnavailable("Win32 aliases refer to different MFT files")


def _authorize_tree(path, selected, by_reference, children, standard, cancelled):
    pending = [(path, selected)]
    seen = {selected}
    directories = {}
    raw_to_windows = {}
    windows_to_raw = {}
    while pending:
        cancelled_check(cancelled)
        parent_path, parent = pending.pop()
        candidates = children.get(parent, {})
        entries = []
        for observed in standard.entries(parent_path, cancelled):
            cancelled_check(cancelled)
            reference = candidates.get(observed.name)
            if reference is None:
                raise NtfsProbeUnavailable("Win32 found an entry missing from the MFT namespace")
            entry = _validate_entry(observed, by_reference[reference])
            if entry.directory and not entry.skip:
                if reference in seen:
                    raise NtfsProbeUnavailable("MFT contains a repeated directory reference")
                seen.add(reference)
                pending.append((ntpath.join(parent_path, entry.name), reference))
            if entry.identity is not None:
                _track_link(reference, entry.identity, raw_to_windows, windows_to_raw)
            entries.append(entry)
        directories[parent_path] = tuple(entries)
    cancelled_check(cancelled)
    return directories


def prepare_ntfs_scanner(path: str, cancelled: Event):
    """Build a private candidate and prove its published entries with Win32.

    Preparation deliberately runs a Standard parity pass, so this provider
    is suitable for live correctness checks rather than production speed.
    """
    path = ntpath.normpath(path)
    drive, _ = ntpath.splitdrive(path)
    if not re.fullmatch(r"[a-zA-Z]:", drive) or not ntpath.isabs(path):
        raise NtfsProbeUnavailable("MFT requires an absolute local-drive path")
    remainder = path[len(drive) + 1:]
    components = remainder.split("\\") if remainder else ()

    cancelled_check(cancelled)
    try:
        standard = StandardScanner()
        # A check of the final path alone could follow an intermediate junction.
        _authorize_ancestors(drive, components, standard, cancelled)
        with read_mft_records(drive, cancelled) as (_, records):
            root, by_reference, children = _index_records(records, cancelled)
        selected = _resolve_root(components, root, by_reference, children, cancelled)
        root_entry = _authorize_ancestors(drive, components, standard, cancelled)
        _validate_entry(root_entry, by_reference[selected])
        directories = _authorize_tree(path, selected, by_reference, children, standard, cancelled)
        return NtfsDirectoryScanner(path, root_entry, directories)
    except OSError as error:
        code = getattr(error, "winerror", None) or error.errno
        raise NtfsProbeUnavailable(f"MFT volume or Win32 parity access failed (OS error {code})") from error
