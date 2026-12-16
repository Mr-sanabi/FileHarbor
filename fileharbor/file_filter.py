"""Read file types from an already completed scan tree."""

from os.path import splitext

from .application_context import application_owner
from .scanner import CATEGORIES


FILTER_BATCH_SIZE = 4096
FILTER_PAGE_SIZE = 128


def descendants(tree, folder_id, hidden_roots):
    """Keep direct siblings together and prune recognized application branches."""
    stack = [iter((folder_id,))]
    while stack:
        parent_id = next(stack[-1], None)
        if parent_id is None:
            stack.pop()
            continue
        folders = []
        for node_id in tree.nodes[parent_id].children or ():
            node = tree.nodes[node_id]
            if node.directory and node.children and node_id not in hidden_roots:
                folders.append(node_id)
            yield node_id, node
        if folders:
            stack.append(iter(folders))


class FileFilter:
    def __init__(self, tree, folder_id, kind, extension, application_roots=None, include_apps=False):
        folder = tree.get(folder_id)
        if not folder.directory:
            raise ValueError("Choose a directory to filter")
        self._extension = None
        if kind == "extension":
            if not isinstance(extension, str):
                raise ValueError("Enter a file extension")
            extension = extension.strip().lower().removeprefix(".")
            if (not extension or len(extension) > 254 or not all(extension.split("."))
                    or any(char in '/\\:*?"<>|' or ord(char) < 32 for char in extension)):
                raise ValueError("Enter a valid file extension, such as pdf")
            self._extension = f".{extension}"
        elif kind != "images":
            raise ValueError("Unknown file filter")
        self._tree = tree
        self._beta = application_roots is not None
        self._application_roots = application_roots if include_apps and application_roots else {}
        if application_roots is None:
            self._nodes = ((node_id, tree.nodes[node_id]) for node_id in folder.children or ())
        else:
            # Only the beta profiler uses the recursive application-aware filter.
            hidden_roots = {} if include_apps else application_roots
            self._nodes = (iter(()) if application_owner(tree, hidden_roots, folder_id) is not None
                           else descendants(tree, folder_id, hidden_roots))
        self._done = False

    def read(self, limit):
        items = []
        for _ in range(FILTER_BATCH_SIZE):
            entry = next(self._nodes, None)
            if entry is None:
                self._done = True
                break
            node_id, node = entry
            if node.directory:
                continue
            name = node.name.lower()
            if self._extension is None:
                matches = splitext(name)[1] in CATEGORIES["images"]
            else:
                matches = len(name) > len(self._extension) and name.endswith(self._extension)
            if matches:
                item = {"id": node_id, "name": node.name, "path": self._tree.path(node_id)}
                if self._beta:
                    owner = application_owner(self._tree, self._application_roots, node.parent)
                    item.update(parent_id=node.parent, application=self._tree.path(owner) if owner else None)
                items.append(item)
                if len(items) == limit:
                    break
        return {"done": self._done, "items": items}
