"""Build one level of the file tree from catalog records."""

import os
from pathlib import Path

from . import storage


def directory_prefix(path):
    return str(path).rstrip(os.sep) + os.sep


def folder(path):
    return {
        "path": str(path), "name": path.name or str(path), "kind": "folder",
        "size_bytes": 0, "complete": True,
    }


def children(connection, directory):
    nodes = {}
    for record in storage.tree_records(connection, directory_prefix(directory)):
        path = Path(record["path"])
        if not path.is_relative_to(directory) or path == directory:
            continue
        parts = path.relative_to(directory).parts
        child = directory / parts[0]
        if len(parts) == 1:
            nodes[child] = {
                "path": str(path), "name": record["display_name"] or child.name,
                "kind": record["entry_kind"], "size_bytes": record["size_bytes"],
                "complete": bool(record["measurement_complete"]),
            }
        else:
            if child not in nodes:
                nodes[child] = folder(child)
            node = nodes[child]
            if node["kind"] == "folder":
                node["size_bytes"] += record["size_bytes"]
                node["complete"] &= bool(record["measurement_complete"])
    return sorted(nodes.values(), key=lambda node: (node["kind"] != "folder", node["name"].casefold()))


def catalog_roots(connection, roots):
    nodes = []
    for root in roots:
        node = folder(root)
        for record in storage.tree_records(connection, directory_prefix(root)):
            path = Path(record["path"])
            if path != root and path.is_relative_to(root):
                node["size_bytes"] += record["size_bytes"]
                node["complete"] &= bool(record["measurement_complete"])
        nodes.append(node)
    return nodes
