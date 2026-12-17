"""Build a read-only tree from NTFS records under explicit administrative access."""

from collections import deque
from contextlib import nullcontext
from dataclasses import replace
import ntpath
import re
from threading import Event

from .ntfs_probe import (
    DATA_COMPRESSED, DATA_SPARSE, NtfsProbeUnavailable, NtfsRawReadUnsupported, _open_volume,
    cancelled_check, read_mft_records,
)
from .tree_model import ERROR_HISTORY, PreparedScan, ScanTree
from .tree_scan import Entry
from .windows_metadata import COMPRESSED, OFFLINE_OR_RECALL, REPARSE, SPARSE, WindowsMetadata


_VOLUME_ROOT_RECORD = 5
_RESERVED_RECORDS = 24
# On disk 0x40000 is FILE_ATTRIBUTE_EA. The enumeration-only
# FILE_ATTRIBUTE_RECALL_ON_OPEN reuses the value.
_BLOCKED = (OFFLINE_OR_RECALL & ~0x40000) | REPARSE
_REPARSE_TAG_WOF = 0x80000017
_INVALID_COMPONENT = re.compile(r"[\\/:\x00]")


def _register_names(children, reference, names):
    for name in names:
        if name.namespace == 2:
            continue
        text = name.text
        if text in (".", "..") or _INVALID_COMPONENT.search(text):
            raise NtfsProbeUnavailable("MFT contains an invalid path component")
        parent = name.parent.packed()
        siblings = children.get(parent)
        if siblings is None:
            siblings = children[parent] = {}
        previous = siblings.setdefault(text, reference)
        if previous == reference:
            continue
        if isinstance(previous, tuple):
            if reference not in previous:
                siblings[text] = (*previous, reference)
        else:
            siblings[text] = (previous, reference)


def _index_records(records, cancelled):
    by_reference = {}
    children = {}
    extensions = {}
    attribute_lists = {}
    previous_ordinal = None
    direction = None
    root = None
    for ordinal, record in records:
        if previous_ordinal is not None:
            step = (ordinal > previous_ordinal) - (ordinal < previous_ordinal)
            if not step or (direction is not None and step != direction):
                raise NtfsProbeUnavailable("MFT file references are invalid or out of order")
            direction = step
        if not record.sequence:
            raise NtfsProbeUnavailable("MFT file references are invalid or out of order")
        previous_ordinal = ordinal
        reference = (record.sequence << 48) | ordinal
        if record.base_reference is not None:
            extensions[reference] = record
            continue
        by_reference[reference] = record
        if record.extension_references is not None:
            attribute_lists[reference] = record.extension_references
        if ordinal == _VOLUME_ROOT_RECORD and record.directory:
            root = reference
        if ordinal >= _RESERVED_RECORDS:
            _register_names(children, reference, record.names)
    if root is None:
        raise NtfsProbeUnavailable("MFT volume root is missing")

    for reference, record in extensions.items():
        cancelled_check(cancelled)
        base_ref = record.base_reference.packed()
        base = by_reference.get(base_ref)
        if base is None or not base.has_attribute_list:
            raise NtfsProbeUnavailable("MFT extension has no matching base record")
        if base.extension_references is not None and all(ref.packed() != reference for ref in base.extension_references):
            raise NtfsProbeUnavailable("MFT extension is missing from the base attribute list")
        if record.reparse_point:
            tag = record.reparse_tag if not base.reparse_point or base.reparse_tag == record.reparse_tag else 0
            by_reference[base_ref] = replace(base, reparse_tag=tag)
        if record.base_reference.record_number >= _RESERVED_RECORDS:
            _register_names(children, base_ref, record.names)
    for reference, targets in attribute_lists.items():
        cancelled_check(cancelled)
        for target in targets:
            packed = target.packed()
            extension = extensions.get(packed)
            if packed != reference and (extension is None or extension.base_reference.packed() != reference):
                raise NtfsProbeUnavailable("MFT attribute list refers to a missing extension")
    return root, by_reference, children


def _ordinal_name_match():
    import ctypes
    from ctypes import wintypes

    compare = ctypes.WinDLL("kernel32").CompareStringOrdinal
    compare.argtypes = (wintypes.LPCWSTR, ctypes.c_int, wintypes.LPCWSTR, ctypes.c_int, wintypes.BOOL)
    compare.restype = ctypes.c_int
    return lambda left, right: compare(left, -1, right, -1, True) == 2  # CSTR_EQUAL


def _same_folded_name(left, right):
    return left.casefold() == right.casefold()


def _resolve_root(components, root, by_reference, children, cancelled, *, same_name=_same_folded_name):
    for component in components:
        cancelled_check(cancelled)
        siblings = children.get(root, {})
        match = siblings.get(component)
        if match is None:
            matches = [ref for name, ref in siblings.items() if same_name(name, component)]
            if len(matches) != 1:
                raise NtfsProbeUnavailable("Selected directory is absent or ambiguous in MFT")
            match = matches[0]
        if isinstance(match, tuple):
            raise NtfsProbeUnavailable("Selected directory has conflicting MFT references")
        record = by_reference[match]
        if not record.directory or record.attributes is None or record.reparse_point or record.attributes & _BLOCKED:
            raise NtfsProbeUnavailable("Selected path includes an unverified directory or reparse point")
        root = match
    return root


def _resolve_conflict(path, references, metadata, serial):
    volume, identity = metadata.path_identity(path)
    reference = int.from_bytes(identity, "little")
    if volume != serial or reference not in references:
        raise OSError("MFT name could not be matched by its Win32 file ID")
    return reference


def _file_metrics(record, reference, metadata, volume_handle, cache):
    if record.attributes is not None and record.size is not None:
        expected_flags = 0
        if record.attributes & COMPRESSED:
            expected_flags |= DATA_COMPRESSED
        if record.attributes & SPARSE:
            expected_flags |= DATA_SPARSE
        if record.allocation is not None and not (expected_flags or record.data_flags):
            return record.size, record.allocation, record.modified
        if record.resident_data and expected_flags == record.data_flags:
            if record.data_flags == DATA_COMPRESSED:
                # The compressed-size query reports the stored resident value.
                return record.size, record.size, record.modified
            # NTFS stores the value in its FILE record. FileStandardInfo
            # accounts for the resident value rounded to its 8-byte layout.
            if not record.data_flags:
                return record.size, (record.size + 7) & ~7, record.modified
    if cache is not None and reference in cache:
        return cache[reference]
    size, allocation, modified, _ = metadata.ntfs_metrics(volume_handle, reference)
    if record.size is not None and size != record.size:
        raise OSError("File size changed after MFT was read")
    result = size, allocation, record.modified if record.modified is not None else modified
    if cache is not None:
        cache[reference] = result
    return result


def _entry(name, reference, record, serial, metadata, volume_handle, metrics_cache):
    flags = record.attributes
    link = record.reparse_tag is not None or bool((flags or 0) & REPARSE)
    blocked = link or bool((flags or 0) & _BLOCKED)
    if record.directory:
        if flags is None and not blocked:
            return Entry(name, True, 0, None, record.modified, skip=True, error="Missing MFT directory attributes")
        return Entry(name, True, 0, None if blocked else 0, record.modified, skip=blocked, link=link)

    wof_file = record.reparse_tag == _REPARSE_TAG_WOF and not ((flags or 0) & (_BLOCKED & ~REPARSE))
    if blocked and not wof_file:
        return Entry(name, False, record.size, None, record.modified, skip=True, link=link)

    links = record.links
    if links > 1 and record.attributes_complete and links == len(record.names):
        links -= sum(item.namespace == 2 for item in record.names)
    identity = (serial, reference) if links > 1 else None
    if wof_file:
        # WOF virtualizes the unnamed stream. The on-disk stream is not the
        # logical file exposed by Win32, even when its DATA attribute is complete.
        try:
            size, allocation, modified, _ = metadata.ntfs_metrics(volume_handle, reference)
        except OSError as failure:
            return Entry(name, False, None, None, record.modified, skip=True, link=True, error=str(failure))
        return Entry(name, False, size, allocation, modified, identity)
    try:
        size, allocation, modified = _file_metrics(
            record, reference, metadata, volume_handle, metrics_cache if identity is not None else None,
        )
        return Entry(name, False, size, allocation, modified, identity)
    except OSError as failure:
        return Entry(name, False, record.size, None, record.modified, identity, error=str(failure))


def _build_tree(path, selected, root, by_reference, children, metadata, serial, volume_handle, cancelled, *, timing=None):
    root_record = by_reference[selected]
    if root_record.attributes is None or root_record.reparse_point or root_record.attributes & _BLOCKED:
        raise NtfsProbeUnavailable("MFT scan root is not a traversable directory")
    model = ScanTree(
        path, Entry(ntpath.basename(path) or path, True, 0, 0, root_record.modified),
        defer_aggregation=True,
    )
    pending = [(1, selected)]
    seen = {selected}
    warnings = deque(maxlen=ERROR_HISTORY)
    errors = skipped = 0
    metrics_cache = {}
    # A stale parent sequence can leave names detached after a live mutation.
    # Surface that uncertainty on a volume scan instead of attaching them by ordinal.
    detached = {}
    orphaned = 0
    for parent, entries in children.items():
        if parent not in by_reference or not by_reference[parent].directory:
            ordinal = parent & ((1 << 48) - 1)
            orphaned += len(entries)
            detached[ordinal] = detached.get(ordinal, 0) + len(entries)
    if selected != root:
        orphaned = 0
    if orphaned:
        errors += 1
        warnings.append({"node_id": 1, "message": f"{orphaned} MFT names have an unavailable parent reference"})
    while pending:
        node_id, parent = pending.pop()
        failed = parent == root and bool(orphaned)
        if selected != root and (count := detached.get(parent & ((1 << 48) - 1))):
            errors += 1
            failed = True
            warnings.append({"node_id": node_id, "message": f"{count} MFT names have an older or unavailable parent reference"})
        for name, reference in children.get(parent, {}).items():
            cancelled_check(cancelled)
            if isinstance(reference, tuple):
                try:
                    reference = _resolve_conflict(ntpath.join(model.path(node_id), name), reference, metadata, serial)
                except OSError:
                    errors += 1
                    failed = True
                    warnings.append({"node_id": node_id, "message": f"{name}: conflicting MFT references"})
                    continue
            record = by_reference[reference]
            entry = _entry(name, reference, record, serial, metadata, volume_handle, metrics_cache)
            if entry.directory and not entry.skip:
                if reference in seen:
                    errors += 1
                    failed = True
                    warnings.append({"node_id": node_id, "message": f"{name}: repeated MFT directory reference"})
                    continue
                seen.add(reference)
                pending.append((len(model.nodes), reference))
            model.add(node_id, entry)
            skipped += entry.skip
            if entry.error is not None:
                errors += 1
                warnings.append({"node_id": node_id, "message": f"{name}: {entry.error}"})
        model.finish_directory(node_id, failed)
        cancelled_check(cancelled)
    with timing.measure("aggregation_ns") if timing is not None else nullcontext():
        model.aggregate_prepared(cancelled)
    cancelled_check(cancelled)
    return PreparedScan(model, skipped, errors, tuple(warnings))


MFT_READERS = ("raw", "ioctl")


def prepare_ntfs_scanner(path: str, cancelled: Event, *, reader=None, timing=None):
    if reader is not None and reader not in MFT_READERS:
        raise ValueError(f"Unknown MFT reader: {reader}")
    path = ntpath.normpath(path)
    drive, remainder = ntpath.splitdrive(path)
    if not re.fullmatch(r"[a-zA-Z]:", drive) or not remainder.startswith("\\"):
        raise NtfsProbeUnavailable("MFT requires an absolute local-drive path")
    components = remainder[1:].split("\\") if len(remainder) > 1 else ()
    cancelled_check(cancelled)
    try:
        with _open_volume(drive) as volume:
            metadata = WindowsMetadata()
            probe_options = {} if timing is None else {"timing": timing}
            try:
                options = probe_options.copy()
                if reader is not None:
                    options.update(raw_only=reader == "raw", ioctl_only=reader == "ioctl")
                with timing.measure("parse_ns", excluding="mft_read_ns") if timing is not None else nullcontext():
                    with read_mft_records(
                        drive, cancelled, structural=True, volume=volume, **options,
                    ) as (geometry, records):
                        index = _index_records(records, cancelled)
            except NtfsRawReadUnsupported:
                if reader is not None:
                    raise
                index = None
            if index is None:
                # Restart with an empty index after the raw iterator has unwound.
                cancelled_check(cancelled)
                with timing.measure("parse_ns", excluding="mft_read_ns") if timing is not None else nullcontext():
                    with read_mft_records(
                        drive, cancelled, structural=True, volume=volume, ioctl_only=True, **probe_options,
                    ) as (geometry, records):
                        index = _index_records(records, cancelled)
            root, by_reference, children = index
            with timing.measure("tree_ns", excluding="aggregation_ns") if timing is not None else nullcontext():
                compare = _ordinal_name_match() if reader is not None and components else _same_folded_name
                selected = _resolve_root(components, root, by_reference, children, cancelled, same_name=compare)
                if components:
                    try:
                        _resolve_conflict(path, (selected,), metadata, geometry.serial)
                    except OSError as error:
                        raise NtfsProbeUnavailable("Win32 could not confirm the selected NTFS directory reference") from error
                return _build_tree(
                    path, selected, root, by_reference, children, metadata, geometry.serial, volume[1], cancelled,
                    timing=timing,
                )
    except OSError as error:
        code = getattr(error, "winerror", None) or error.errno
        raise NtfsProbeUnavailable(f"Read-only MFT volume access failed (OS error {code})") from error
