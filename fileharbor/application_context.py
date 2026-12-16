"""Conservative application-root inference from a completed scan's names."""

import re
from itertools import islice
from pathlib import PureWindowsPath


INSTALL_CONTAINERS = {"program files", "program files (x86)", "windowsapps", "common files"}
COLLECTIONS = INSTALL_CONTAINERS | {
    "apps", "applications", "common", "desktop", "documents", "downloads", "games", "launcher",
    "portable", "programdata", "programs", "steamapps", "tools", "users",
}
EXCLUDED = {
    "$recycle.bin", "system volume information", ".cache", ".git", ".venv", "node_modules",
    "__pycache__", "backup", "backups", "build", "cache", "debug", "dependencies", "dist",
    "installer", "installers", "obj", "package cache", "plugins", "release", "temp", "thirdparty", "tmp",
}
RESOURCE_DIRECTORIES = {"assets", "data", "lib", "locales", "plugins", "resources", "runtime"}
SOURCE_MARKERS = {".git", "cargo.toml", "cmakelists.txt", "go.mod", "pyproject.toml", "package-lock.json"}
SETUP = re.compile(r"(?:^|[._ -])(?:setup(?:32|64)?|installer|uninstall|unins\d*|updater)(?:$|[._ -])")
VERSION = re.compile(r"\s+v?\d+(?:[.\d-]*)$")


def canonical_name(value):
    return "".join(char for char in value if char.isalnum())


def has_manifest(tree, node_id):
    for child in tree.nodes[node_id].children or ():
        node = tree.nodes[child]
        if not node.directory and not node.skip and not node.link and node.name.casefold() == "appxmanifest.xml":
            return True
    return False


def ancestor(tree, node_id, distance):
    for _ in range(distance):
        node_id = tree.nodes[node_id].parent
        if node_id is None:
            break
    return node_id


def application_evidence(tree, folder_id, binaries_id):
    path = PureWindowsPath(tree.path(folder_id))
    parts = tuple(part.casefold() for part in path.parts[1:])
    folder_name = path.name.casefold()
    if (not parts or parts[0] in {"windows", "programdata"} or folder_name in COLLECTIONS
            or any(part in EXCLUDED or part.endswith(("_backup", "-backup", ".old", "-plugins")) for part in parts)):
        return None

    folder_names, files = set(), set()
    for location in {folder_id, binaries_id}:
        for node_id in tree.nodes[location].children or ():
            node = tree.nodes[node_id]
            if not node.skip and not node.link:
                (folder_names if node.directory else files).add(node.name.casefold())
    if SOURCE_MARKERS & (folder_names | files) or "steamapps" in folder_names:
        return None
    executables = {
        name[:-4] for name in files if name.endswith(".exe") and not SETUP.search(name[:-4])
    }
    if not executables:
        return None

    product = canonical_name(VERSION.sub("", folder_name))
    named_binary = len(product) >= 3 and any(
        canonical_name(name) in {product, product + "32", product + "64"} for name in executables
    )
    sidecar = any(
        name + suffix in files for name in executables
        for suffix in (".exe.config", ".deps.json", ".runtimeconfig.json")
    )
    uninstaller = any(name.endswith(".exe") and name.startswith(("unins", "uninstall")) for name in files)
    libraries = any(name.endswith((".dll", ".pak")) for name in files)
    resources = bool(RESOURCE_DIRECTORIES & folder_names)
    installed = (parts[0] in {"program files", "program files (x86)"}
                 or parts[2:5] == ("appdata", "local", "programs") and parts[0] == "users")
    steam_library = any(parts[index:index + 2] == ("steamapps", "common") for index in range(len(parts) - 2))
    if (installed or steam_library) and (sidecar or uninstaller or libraries and resources
                                         or named_binary and (libraries or resources)):
        return "installation-layout"
    if named_binary and (sidecar or libraries and resources or uninstaller and (libraries or resources)):
        return "portable-layout"
    return None


def classify_application_roots(tree, cancelled):
    """Store only outermost app root IDs. Ancestors supply inherited ownership."""
    candidates = set()
    for node in islice(tree.nodes, 1, None):
        if cancelled.is_set():
            return {}
        if not node.directory and not node.skip and not node.link and node.name.lower().endswith(".exe"):
            candidates.add(node.parent)
    # Tree IDs always put ancestors before their descendants.
    roots = {}
    for folder_id in sorted(candidates):
        if cancelled.is_set():
            return {}
        if application_owner(tree, roots, folder_id) is not None:
            continue
        folder = tree.nodes[folder_id]
        parts = tuple(part.casefold() for part in PureWindowsPath(tree.path(folder_id)).parts[1:])
        if parts[:2] == ("program files", "windowsapps") or parts[:1] == ("windowsapps",):
            package_index = 2 if parts[0] == "program files" else 1
            if len(parts) > package_index:
                package = ancestor(tree, folder_id, len(parts) - package_index - 1)
                if package is not None and has_manifest(tree, package):
                    roots[package] = "msix-manifest"
            continue
        if folder.name.casefold() == "bin" and folder.parent is not None:
            parent_id = folder.parent
            if application_owner(tree, roots, parent_id) is None:
                evidence = application_evidence(tree, parent_id, folder_id)
                if evidence:
                    roots[parent_id] = evidence
                    continue
        evidence = application_evidence(tree, folder_id, folder_id)
        if evidence:
            for index in range(len(parts) - 2):
                if parts[index:index + 2] == ("steamapps", "common"):
                    game = ancestor(tree, folder_id, len(parts) - index - 3)
                    if game is not None:
                        folder_id = game
                    break
            roots[folder_id] = evidence
    return {folder_id: reason for folder_id, reason in roots.items()
            if application_owner(tree, roots, tree.nodes[folder_id].parent) is None}


def application_owner(tree, roots, node_id):
    if not roots:
        return None
    while node_id is not None:
        if node_id in roots:
            return node_id
        node_id = tree.nodes[node_id].parent
    return None
