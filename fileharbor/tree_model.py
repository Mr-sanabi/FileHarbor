"""A scan-local tree. IDs index an arena and paths follow parent links."""

from collections import OrderedDict
from dataclasses import dataclass
import os


SORT_FIELDS = {"name", "size", "allocated", "files", "folders", "percentage", "modified"}
ERROR_HISTORY = 20


@dataclass(slots=True)
class PreparedScan:
    model: "ScanTree"
    skipped: int
    errors: int
    warnings: tuple[dict, ...]


@dataclass(slots=True)
class Node:
    parent: int | None
    name: str
    modified: int | None
    skip: bool
    link: bool
    size: int = 0
    allocated: int = 0
    missing_size: int = 0
    missing_allocation: int = 0
    measured_allocations: int = 0
    incomplete: int = 0

    @staticmethod
    def from_entry(parent, entry):
        incomplete = int(entry.skip or entry.error is not None)
        if entry.directory:
            return DirectoryNode(
                parent, entry.name, entry.modified, entry.skip, entry.link,
                missing_allocation=int(entry.skip), incomplete=incomplete,
                pending=int(not entry.skip),
            )
        return FileNode(
            parent, entry.name, entry.modified, entry.skip, entry.link,
            entry.size or 0, entry.allocated or 0, int(entry.size is None),
            int(entry.allocated is None), int(entry.allocated is not None),
            incomplete, entry.identity,
        )


@dataclass(slots=True)
class DirectoryNode(Node):
    directory = True
    identity = None
    hardlink_alias = False

    children: list[int] | None = None
    files: int = 0
    folders: int = 0
    pending: int = 0


@dataclass(slots=True)
class FileNode(Node):
    directory = False
    children = None
    files = 1
    folders = 0
    pending = 0

    identity: tuple[int, bytes | int] | None = None
    hardlink_alias: bool = False


@dataclass(slots=True)
class Delta:
    size: int = 0
    allocated: int = 0
    missing_size: int = 0
    missing_allocation: int = 0
    measured_allocations: int = 0
    files: int = 0
    folders: int = 0
    pending: int = 0
    incomplete: int = 0


@dataclass(slots=True)
class HardLinkGroup:
    owner: int
    measured_by: int | None
    allocation: int | None
    members: list[int]


class ScanTree:
    def __init__(self, path, root, *, defer_aggregation=False):
        self.root_path = path
        self.nodes = [None, Node.from_entry(None, root)]
        self.hardlinks = {}
        self.changed = set()
        self._sort_cache = OrderedDict()
        self._defer_aggregation = defer_aggregation

    def get(self, node_id):
        if type(node_id) is not int or not 1 <= node_id < len(self.nodes):
            raise ValueError("Unknown filesystem tree node")
        return self.nodes[node_id]

    def path(self, node_id):
        components = []
        node = self.get(node_id)
        while node.parent is not None:
            components.append(node.name)
            node = self.nodes[node.parent]
        return os.path.join(self.root_path, *reversed(components))

    def _touch(self, node):
        if node.parent is not None:
            self.changed.add(node.parent)

    def _apply(self, node_id, delta):
        while node_id is not None:
            node = self.nodes[node_id]
            node.size += delta.size
            node.allocated += delta.allocated
            node.missing_size += delta.missing_size
            node.missing_allocation += delta.missing_allocation
            node.measured_allocations += delta.measured_allocations
            node.files += delta.files
            node.folders += delta.folders
            node.pending += delta.pending
            node.incomplete += delta.incomplete
            self._touch(node)
            node_id = node.parent

    def add(self, parent_id, entry):
        node_id = len(self.nodes)
        node = Node.from_entry(parent_id, entry)
        self.nodes.append(node)
        parent = self.nodes[parent_id]
        if parent.children is None:
            parent.children = []
        parent.children.append(node_id)
        if node.identity is not None:
            self._assign_hardlink(node_id, node, entry.allocated)
        if self._defer_aggregation:
            return
        self.changed.add(parent_id)
        self._apply(parent_id, Delta(
            node.size, node.allocated, node.missing_size, node.missing_allocation,
            node.measured_allocations,
            node.files, int(entry.directory), node.pending, node.incomplete,
        ))

    def _path_order(self, node_id):
        path = self.path(node_id)
        return os.path.normcase(path), path

    def _assign_hardlink(self, node_id, node, allocation):
        group = self.hardlinks.get(node.identity)
        if group is None:
            measured_by = node_id if allocation is not None else None
            self.hardlinks[node.identity] = HardLinkGroup(node_id, measured_by, allocation, [node_id])
            return

        old_owner_id = group.owner
        old_owner = self.nodes[old_owner_id]
        order = self._path_order(node_id)
        was_unknown = group.allocation is None
        # Select the first path among successful measurements, independently of
        # which path owns the allocation or which worker observed it first.
        if allocation is not None and (
            group.measured_by is None or order < self._path_order(group.measured_by)
        ):
            group.measured_by = node_id
            group.allocation = allocation
        if order < self._path_order(old_owner_id):
            group.owner = node_id
            old_owner.hardlink_alias = True
        node.hardlink_alias = group.owner != node_id

        unknown = int(group.allocation is None)
        old_value = 0 if old_owner.hardlink_alias else (group.allocation or 0)
        old_missing = 0 if old_owner.hardlink_alias else unknown
        old_measured = int(not old_owner.hardlink_alias and not unknown)
        correction = Delta(
            allocated=old_value - old_owner.allocated,
            missing_allocation=old_missing - old_owner.missing_allocation,
            measured_allocations=old_measured - old_owner.measured_allocations,
        )
        old_owner.allocated = old_value
        old_owner.missing_allocation = old_missing
        old_owner.measured_allocations = old_measured
        self._touch(old_owner)
        if not self._defer_aggregation:
            self._apply(old_owner.parent, correction)
        node.allocated = 0 if node.hardlink_alias else (group.allocation or 0)
        node.missing_allocation = 0 if node.hardlink_alias else unknown
        node.measured_allocations = int(not node.hardlink_alias and not unknown)
        if was_unknown and not unknown:
            for member in group.members:
                # Previously unknown alias cells become known zeros without
                # adding any allocation or extra unknowns to their branch.
                self._touch(self.nodes[member])
        group.members.append(node_id)

    def finish_directory(self, node_id, failed):
        if self._defer_aggregation:
            node = self.nodes[node_id]
            node.pending -= 1
            node.incomplete += int(failed)
            node.missing_allocation += int(failed)
            return
        self._apply(node_id, Delta(pending=-1, incomplete=int(failed), missing_allocation=int(failed)))

    def aggregate_prepared(self, cancelled):
        """Finalize a private tree after hard-link ownership is settled."""
        for node_id in range(len(self.nodes) - 1, 1, -1):
            if cancelled.is_set():
                return
            node = self.nodes[node_id]
            parent = self.nodes[node.parent]
            parent.size += node.size
            parent.allocated += node.allocated
            parent.missing_size += node.missing_size
            parent.missing_allocation += node.missing_allocation
            parent.measured_allocations += node.measured_allocations
            parent.files += node.files
            parent.folders += node.folders + int(node.directory)
            parent.pending += node.pending
            parent.incomplete += node.incomplete
        self._defer_aggregation = False
        self.changed = {1}

    def take_changes(self):
        changed, self.changed = self.changed, set()
        for key in list(self._sort_cache):
            if key[0] in changed:
                del self._sort_cache[key]
        return changed

    def dto(self, node_id):
        node = self.get(node_id)
        incomplete = bool(node.pending or node.incomplete)
        return {
            "id": node_id,
            "parent_id": node.parent,
            "name": node.name,
            "kind": "directory" if node.directory else "file",
            "size": node.size if node.directory or not node.missing_size else None,
            "allocated": self._allocation(node),
            "files": node.files,
            "folders": node.folders,
            "modified": node.modified,
            "child_count": len(node.children or ()),
            "partial": bool(incomplete or node.missing_size),
            "allocated_partial": bool(incomplete or node.missing_allocation or self._unknown_alias(node)),
            "link": node.link,
            "hardlink_alias": node.hardlink_alias,
        }

    def _unknown_alias(self, node):
        return node.hardlink_alias and self.hardlinks[node.identity].allocation is None

    def _allocation(self, node):
        if self._unknown_alias(node) or (node.missing_allocation and not node.measured_allocations):
            return None
        return node.allocated

    def page(self, parent, offset, limit, field_name, descending):
        children = self.get(parent).children or ()
        cache_key = (parent, field_name, descending)
        ordered = self._sort_cache.get(cache_key)
        if ordered is None:
            def sort_key(node_id):
                node = self.nodes[node_id]
                if field_name == "name":
                    return node.name.casefold()
                if field_name == "modified":
                    return node.modified
                if field_name == "allocated":
                    return self._allocation(node)
                if field_name in ("size", "percentage"):
                    return node.size if node.directory or not node.missing_size else None
                return getattr(node, field_name)

            known = []
            unknown = []
            for node_id in children:
                value = sort_key(node_id)
                if value is None:
                    unknown.append(node_id)
                else:
                    known.append((value, node_id))
            known.sort(key=lambda item: item[0], reverse=descending)
            ordered = [node_id for _, node_id in known] + unknown
            self._sort_cache[cache_key] = ordered
            if len(self._sort_cache) > 8:
                self._sort_cache.popitem(last=False)
        else:
            self._sort_cache.move_to_end(cache_key)
        return len(children), [self.dto(node_id) for node_id in ordered[offset:offset + limit]]
