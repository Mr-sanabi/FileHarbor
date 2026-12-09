"""Read-only Steam/Epic installation discovery and whole-installation sizing.

Only launcher metadata is opened. Game contents are inspected through stat,
never opened, changed, or uninstalled. No game is inferred from its name alone.
"""

from dataclasses import dataclass
import json
import os
from pathlib import Path
import re

from . import scanner


@dataclass(frozen=True)
class GameInstallation:
    path: Path
    name: str
    source: str
    manifest: Path | None = None


def _read_text(path):
    if path.stat().st_size > 2 * 1024 * 1024:
        raise ValueError("Launcher metadata is too large.")
    return path.read_text(encoding="utf-8-sig")


def parse_vdf(text):
    """Parse the key/value subset used by Steam's local library manifests.

    Handles quoted strings, escaped quotes/backslashes, braces and // comments.
    Includes/macros are deliberately unsupported; no referenced files execute.
    """
    expression = re.compile(r'//[^\n]*|"((?:\\.|[^"\\])*)"|([{}])|([^\s{}"]+)')
    tokens = []
    position = 0
    for match in expression.finditer(text):
        if text[position:match.start()].strip():
            raise ValueError("Malformed Steam metadata.")
        position = match.end()
        if match.group(0).startswith("//"):
            continue
        if match.group(1) is not None:
            tokens.append(("text", re.sub(r'\\([\\"])', r'\1', match.group(1))))
        elif match.group(2):
            tokens.append((match.group(2), match.group(2)))
        else:
            tokens.append(("text", match.group(3)))
    if text[position:].strip():
        raise ValueError("Unterminated Steam metadata.")
    index = 0

    def block(depth=0):
        nonlocal index
        if depth > 32:
            raise ValueError("Steam metadata is nested too deeply.")
        result = {}
        while index < len(tokens):
            kind, key = tokens[index]
            index += 1
            if kind == "}" and depth:
                return result
            if kind != "text" or index >= len(tokens):
                raise ValueError("Malformed Steam key/value pair.")
            value_kind, value = tokens[index]
            index += 1
            if value_kind == "{":
                result[key] = block(depth + 1)
            elif value_kind == "text":
                result[key] = value
            else:
                raise ValueError("Missing Steam metadata value.")
        if depth:
            raise ValueError("Missing closing brace in Steam metadata.")
        return result

    return block()


def _key(path):
    return os.path.normcase(os.path.abspath(os.fspath(path)))


def _within(path, root):
    path, root = _key(path), _key(root)
    return path == root or path.startswith(root.rstrip("\\/") + os.sep)


def _steam_clients(roots):
    candidates = set()
    full_scan = any(Path(root).parent == Path(root) for root in roots)
    if full_scan and os.name == "nt":
        import winreg
        for hive in (winreg.HKEY_CURRENT_USER, winreg.HKEY_LOCAL_MACHINE):
            for view in (winreg.KEY_WOW64_32KEY, winreg.KEY_WOW64_64KEY):
                try:
                    with winreg.OpenKey(hive, r"SOFTWARE\Valve\Steam", 0, winreg.KEY_READ | view) as key:
                        for field in ("SteamPath", "InstallPath"):
                            try:
                                candidates.add(Path(winreg.QueryValueEx(key, field)[0]))
                            except OSError:
                                continue
                except OSError:
                    continue
        candidates.add(Path(os.environ.get("ProgramFiles(x86)", "C:/Program Files (x86)")) / "Steam")
    for root in map(Path, roots):
        candidates.update((root, root / "Steam", root / "SteamLibrary"))
        for parent in (root, *root.parents):
            if parent.name.lower() == "steamapps":
                candidates.add(parent.parent)
    return candidates


def steam_games(clients):
    libraries = set(map(Path, clients))
    for client in list(libraries):
        for filename in (client / "steamapps/libraryfolders.vdf", client / "config/libraryfolders.vdf"):
            try:
                data = parse_vdf(_read_text(filename))
                folders = next(value for key, value in data.items() if key.lower() == "libraryfolders")
                for key, value in folders.items():
                    if key.isdigit():
                        path = value.get("path") if isinstance(value, dict) else value
                        if isinstance(path, str) and Path(path).is_absolute():
                            libraries.add(Path(path))
            except (OSError, ValueError, UnicodeError, StopIteration, AttributeError):
                continue
    for library in libraries:
        steamapps = library / "steamapps"
        try:
            manifests = list(steamapps.glob("appmanifest_*.acf"))
        except OSError:
            continue
        for manifest in manifests:
            try:
                data = parse_vdf(_read_text(manifest))
                state = next(value for key, value in data.items() if key.lower() == "appstate")
                relative = state.get("installdir", "")
                if not isinstance(relative, str) or not relative.strip():
                    continue
                base = steamapps / "common"
                path = Path(os.path.abspath(base / relative))
                if path == base or not _within(path, base) or not path.is_dir():
                    continue
                yield GameInstallation(path, str(state.get("name") or path.name), "Steam", manifest)
            except (OSError, ValueError, UnicodeError, StopIteration, AttributeError):
                continue


def epic_games(manifest_directories):
    for directory in map(Path, manifest_directories):
        try:
            manifests = list(directory.glob("*.item"))
        except OSError:
            continue
        for manifest in manifests:
            try:
                data = json.loads(_read_text(manifest))
                location = data.get("InstallLocation")
                if not isinstance(location, str) or not Path(location).is_absolute():
                    continue
                path = Path(os.path.abspath(location))
                if path.parent == path or not path.is_dir():
                    continue
                yield GameInstallation(path, str(data.get("DisplayName") or path.name), "Epic Games", manifest)
            except (OSError, ValueError, UnicodeError, AttributeError):
                continue


def find_games(roots, *, steam_clients=None, epic_manifest_dirs=None):
    """Return scoped, non-overlapping installations from launcher metadata.

    Scoped development scans use only metadata under those roots. Full drive
    scans also consult the Steam registry and Epic's ProgramData manifests.
    Explicit locations allow deterministic tests without reading user launchers.
    """
    roots = list(map(Path, roots))
    if steam_clients is None:
        steam_clients = _steam_clients(roots)
    if epic_manifest_dirs is None:
        epic_manifest_dirs = [root / "Epic/EpicGamesLauncher/Data/Manifests" for root in roots]
        if any(root.parent == root for root in roots):
            epic_manifest_dirs.append(Path(os.environ.get("ProgramData", "C:/ProgramData")) / "Epic/EpicGamesLauncher/Data/Manifests")
    found = list(steam_games(steam_clients)) + list(epic_games(epic_manifest_dirs))
    accepted = []
    for game in sorted(found, key=lambda item: (len(_key(item.path)), _key(item.path))):
        if any(_within(game.path, root) for root in roots) and not any(_within(game.path, item.path) for item in accepted):
            accepted.append(game)
    return accepted


def measure_game(game, stop_event, on_skip):
    """Build one catalog item for an installation, never a partial selection."""
    total = 0
    count = 0
    complete = True

    def skipped(path, reason):
        nonlocal complete
        complete = False
        on_skip(path, reason)

    try:
        modified = game.path.stat(follow_symlinks=False).st_mtime
    except OSError as error:
        on_skip(str(game.path), str(error))
        return None
    for file in scanner.discover_files([game.path], stop_event=stop_event, on_skip=skipped):
        total += file["size_bytes"]
        count += 1
        modified = max(modified, file["modified_at"])
    if stop_event.is_set():
        return None
    return {
        "path": os.path.normpath(str(game.path)), "category": "games", "size_bytes": total,
        "modified_at": modified, "entry_kind": "installation", "display_name": game.name,
        "source": game.source, "contained_files": count, "measurement_complete": complete,
    }
