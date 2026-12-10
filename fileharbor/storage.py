"""SQLite storage for FileHarbor's virtual catalog.

Each write function commits one complete operation or rolls it back on failure.
Use the returned connection through these functions, without opening an outer
transaction. The caller must close the connection when finished.

Only metadata is stored: this module never opens, moves, or deletes source files.
Paths must be supplied consistently by the scanner; uniqueness currently
uses the exact path text, not filesystem identity or file contents.
"""

from os import fspath
import sqlite3


def connect_database(database_path):
    """Connect to an initialized database without running schema writes."""
    connection = sqlite3.connect(database_path, isolation_level="DEFERRED", timeout=10)
    connection.row_factory = sqlite3.Row
    return connection


def open_database(database_path):
    """Open a database, initialize or additively migrate its schema.

    A new database starts with a clean exit status. Opening an existing database
    preserves its previous status; begin_session reads and changes that status.
    The parent directory must already exist.
    """
    connection = connect_database(database_path)

    try:
        with connection:
            connection.execute(
                """
                CREATE TABLE IF NOT EXISTS files (
                    id INTEGER PRIMARY KEY,
                    path TEXT NOT NULL UNIQUE CHECK(length(path) > 0),
                    category TEXT NOT NULL CHECK(length(category) > 0),
                    size_bytes INTEGER NOT NULL
                        CHECK(typeof(size_bytes) = 'integer' AND size_bytes >= 0),
                    modified_at REAL NOT NULL
                        CHECK(typeof(modified_at) IN ('integer', 'real')),
                    in_quarantine INTEGER NOT NULL DEFAULT 0
                        CHECK(in_quarantine IN (0, 1))
                )
                """
            )
            connection.execute(
                """
                CREATE TABLE IF NOT EXISTS app_state (
                    id INTEGER PRIMARY KEY CHECK(id = 1),
                    clean_shutdown INTEGER NOT NULL
                        CHECK(clean_shutdown IN (0, 1))
                )
                """
            )
            connection.execute(
                """
                INSERT INTO app_state (id, clean_shutdown) VALUES (1, 1)
                ON CONFLICT(id) DO NOTHING
                """
            )
            # Additive migration: preserve existing rows and quarantine marks.
            columns = {row["name"] for row in connection.execute("PRAGMA table_info(files)")}
            additions = {
                "entry_kind": "TEXT NOT NULL DEFAULT 'file'",
                "display_name": "TEXT NOT NULL DEFAULT ''",
                "source": "TEXT NOT NULL DEFAULT ''",
                "contained_files": "INTEGER NOT NULL DEFAULT 1 CHECK(contained_files >= 0)",
                "measurement_complete": "INTEGER NOT NULL DEFAULT 1 CHECK(measurement_complete IN (0, 1))",
                "covered_by_folder": "INTEGER NOT NULL DEFAULT 0 CHECK(covered_by_folder IN (0, 1))",
            }
            for name, definition in additions.items():
                if name not in columns:
                    connection.execute(f"ALTER TABLE files ADD COLUMN {name} {definition}")
            for name, fields in {
                "files_size": "size_bytes, id",
                "files_modified": "modified_at, id",
                "files_category_size": "category, size_bytes, id",
            }.items():
                connection.execute(f"CREATE INDEX IF NOT EXISTS {name} ON files ({fields})")
            connection.execute("DROP INDEX IF EXISTS files_category_modified")
            connection.execute("DROP INDEX IF EXISTS files_quarantine")
            connection.execute(
                "CREATE INDEX IF NOT EXISTS files_quarantine_marked "
                "ON files(category, size_bytes, id) WHERE in_quarantine = 1"
            )
    except Exception:
        connection.close()
        raise

    return connection


def begin_session(connection):
    """Mark this run incomplete; return True if the previous run was unclean.

    Call once before starting application work. This detects a recovery need;
    it does not reconstruct scan progress or restore an interface.
    """
    with connection:
        previous = connection.execute(
            "SELECT clean_shutdown FROM app_state WHERE id = 1"
        ).fetchone()
        connection.execute("UPDATE app_state SET clean_shutdown = 0 WHERE id = 1")
    return not bool(previous["clean_shutdown"])


def _file_values(files):
    for file in files:
        path = fspath(file["path"])
        if not isinstance(path, str):
            raise TypeError("File paths must be text, not bytes.")
        yield (
            path, file["category"], file["size_bytes"], file["modified_at"],
            file.get("entry_kind", "file"), file.get("display_name", ""),
            file.get("source", ""), file.get("contained_files", 1),
            int(file.get("measurement_complete", True)),
        )


def save_files(connection, files, covered=()):
    """Save one batch of file dictionaries in a single transaction.

    Required keys: path, category, size_bytes, modified_at. Paths may be strings
    or Path objects. Repeated paths update metadata, preserving the existing id
    and quarantine mark. A failed batch leaves previously committed data intact.
    """
    with connection:
        connection.executemany(
            """
            INSERT INTO files (path, category, size_bytes, modified_at,
                entry_kind, display_name, source, contained_files, measurement_complete)
            VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
            ON CONFLICT(path) DO UPDATE SET
                category = excluded.category,
                size_bytes = excluded.size_bytes,
                modified_at = excluded.modified_at,
                entry_kind = excluded.entry_kind,
                display_name = excluded.display_name,
                source = excluded.source,
                contained_files = excluded.contained_files,
                measurement_complete = excluded.measurement_complete,
                covered_by_folder = 0
            WHERE files.in_quarantine = 0 OR excluded.entry_kind <> 'folder'
            """,
            _file_values(files),
        )
        connection.executemany(
            "UPDATE files SET covered_by_folder = 1 WHERE id = ?",
            ((file_id,) for file_id in covered),
        )


def set_quarantine(connection, file_ids, quarantined=True):
    """Mark or unmark a selection, committing once for the complete selection.

    Unknown ids are ignored. No source file is moved or removed.
    """
    values = ((int(quarantined), file_id) for file_id in file_ids)
    with connection:
        connection.executemany(
            "UPDATE files SET in_quarantine = ? WHERE id = ? AND entry_kind <> 'folder'", values
        )


def _file_filter(category, quarantine_only):
    conditions = []
    parameters = []
    if category is not None:
        conditions.append("category = ?")
        parameters.append(category)
    if quarantine_only:
        conditions.append("in_quarantine = 1")
    else:
        conditions.append("covered_by_folder = 0")
    where = " WHERE " + " AND ".join(conditions) if conditions else ""
    return where, parameters


def get_files(
    connection,
    *,
    category=None,
    quarantine_only=False,
    sort_by="path",
    descending=False,
    limit=None,
    offset=0,
):
    """Return file dictionaries, optionally filtered and sorted.

    Sorting accepts path, category, size_bytes, or modified_at. Equal sort values
    use id order in the same direction so repeated reads are predictable and
    index traversal can serve both directions.
    """
    if sort_by not in ("path", "category", "size_bytes", "modified_at"):
        raise ValueError(f"Unsupported sort field: {sort_by}")
    if limit is not None and (type(limit) is not int or limit < 1):
        raise ValueError("Limit must be a positive integer.")
    if type(offset) is not int or offset < 0:
        raise ValueError("Offset must be a nonnegative integer.")
    if limit is None and offset:
        raise ValueError("Offset requires a limit.")
    where, parameters = _file_filter(category, quarantine_only)
    direction = "DESC" if descending else "ASC"
    # Only the checked column and fixed direction enter the SQL text.
    query = (
        "SELECT id, path, category, size_bytes, modified_at, in_quarantine, "
        "entry_kind, display_name, source, contained_files, measurement_complete "
        f"FROM files{where} ORDER BY {sort_by} {direction}, id {direction}"
    )
    if limit is not None:
        query += " LIMIT ? OFFSET ?"
        parameters.extend((limit, offset))
    return [dict(row) for row in connection.execute(query, parameters)]


def get_summary(connection, *, category=None, quarantine_only=False):
    """Return file_count and total_bytes, including zeros for an empty selection."""
    where, parameters = _file_filter(category, quarantine_only)
    row = connection.execute(
        "SELECT COUNT(*) AS file_count, "
        f"COALESCE(SUM(size_bytes), 0) AS total_bytes FROM files{where}",
        parameters,
    ).fetchone()
    return dict(row)


def finish_session(connection):
    """Keep quarantined records and mark a normal exit in one transaction.

    Call only after application work has stopped. If cleanup fails, the clean
    flag is not committed. Closing a connection alone does not mark a clean exit.
    """
    with connection:
        connection.execute("DELETE FROM files WHERE in_quarantine = 0")
        connection.execute("UPDATE app_state SET clean_shutdown = 1 WHERE id = 1")


def clear_catalog(connection):
    """Discard old scan records while preserving quarantine and session status."""
    with connection:
        connection.execute("DELETE FROM files WHERE in_quarantine = 0")
        connection.execute("UPDATE files SET covered_by_folder = 0 WHERE covered_by_folder = 1")


def get_categories(connection):
    """Return counts and byte totals grouped by category."""
    rows = connection.execute(
        "SELECT category, COUNT(*) AS file_count, SUM(size_bytes) AS total_bytes "
        "FROM files WHERE covered_by_folder = 0 GROUP BY category ORDER BY total_bytes DESC, category ASC"
    )
    return [dict(row) for row in rows]


def remove_installation_children(connection, roots):
    """Remove obsolete component rows, never promote their marks to a game.

    Return the number of old quarantine marks cleared. Exact installation root
    rows are retained. The prefix comparison is case-insensitive on Windows.
    """
    import os
    prefixes = tuple(os.path.normcase(os.path.abspath(str(root))).rstrip("\\/") + os.sep for root in roots)
    if not prefixes:
        return 0
    removed = []
    cleared = 0
    for row in connection.execute("SELECT id, path, in_quarantine FROM files WHERE entry_kind = 'file'"):
        if os.path.normcase(os.path.abspath(row["path"])).startswith(prefixes):
            removed.append((row["id"],))
            cleared += row["in_quarantine"]
    with connection:
        connection.executemany("DELETE FROM files WHERE id = ?", removed)
    return cleared
