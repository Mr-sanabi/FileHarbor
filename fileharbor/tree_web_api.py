"""Adapt the independent tree scanning session to the desktop window."""

from threading import Lock

from .explorer import show_in_explorer
from .ordinary_menu import OrdinaryMenuHost, show_ordinary_context_menu
from .shell_menu import show_context_menu


class TreeWebApi:
    def __init__(self, session, window, folder_dialog, initial_path=None, *, native_context=False,
                 ordinary_helper=False, benchmark=None):
        self._session = session
        self._window = window
        self._folder_dialog = folder_dialog
        self._initial_path = str(initial_path) if initial_path is not None else None
        self._native_context = native_context
        self._ordinary_helper = OrdinaryMenuHost() if ordinary_helper else None
        self._menu_lock = Lock()
        self._benchmark = benchmark

    def expose(self):
        if self._ordinary_helper is not None:
            self._window.events.shown += self._ordinary_helper.warm_up
        self._window.expose(
            self.tree_initial_path,
            self.tree_pick_directory,
            self.tree_start,
            self.tree_status,
            self.tree_cancel,
            self.tree_children,
            self.tree_changes,
            self.tree_filter_start,
            self.tree_filter_read,
            self.tree_duplicates_start,
            self.tree_duplicates_cancel,
            self.tree_duplicates_read,
            self.tree_duplicates_files,
            self.tree_native_context_enabled,
            self.tree_context_menu,
            self.tree_show_in_explorer,
        )

    def close(self):
        if self._ordinary_helper is not None:
            self._ordinary_helper.close()

    def tree_initial_path(self):
        return self._initial_path

    def tree_pick_directory(self):
        current = self._session.status()["path"] or ""
        result = self._window.create_file_dialog(self._folder_dialog, directory=current)
        return result[0] if result else None

    def tree_start(self, path):
        if not self._menu_lock.acquire(blocking=False):
            raise ValueError("Close the context menu before starting a new scan")
        try:
            if self._benchmark is not None:
                self._benchmark.emit("scan_started")
            return self._session.start(path)
        finally:
            self._menu_lock.release()

    def tree_status(self):
        return self._session.status()

    def tree_cancel(self, generation):
        return self._session.cancel(generation)

    def tree_children(self, generation, parent_id, offset, limit, sort, descending):
        return self._session.children(generation, parent_id, offset, limit, sort, descending)

    def tree_changes(self, generation, after_revision):
        return self._session.changes(generation, after_revision)

    def tree_filter_start(self, generation, folder_id, kind, extension):
        return self._session.filter_start(generation, folder_id, kind, extension)

    def tree_filter_read(self, generation, filter_id, limit):
        return self._session.filter_read(generation, filter_id, limit)

    def tree_duplicates_start(self, generation, folder_id):
        return self._session.duplicates_start(generation, folder_id)

    def tree_duplicates_cancel(self, generation, search_id):
        self._session.duplicates_cancel(generation, search_id)

    def tree_duplicates_read(self, generation, search_id, offset):
        return self._session.duplicates_read(generation, search_id, offset)

    def tree_duplicates_files(self, generation, search_id, group_id, offset):
        return self._session.duplicates_files(generation, search_id, group_id, offset)

    def tree_show_in_explorer(self, generation, node_id):
        show_in_explorer(*self._session.explorer_target(generation, node_id))

    def tree_native_context_enabled(self):
        return self._native_context or self._ordinary_helper is not None

    def tree_context_menu(self, generation, node_id, x, y, extended):
        if not self.tree_native_context_enabled():
            raise ValueError("System context commands are unavailable in this window")
        if (any(type(value) is not int or not -(2**31) <= value < 2**31 for value in (x, y))
                or type(extended) is not bool):
            raise ValueError("Invalid context menu position")
        if not self._menu_lock.acquire(blocking=False):
            return None
        try:
            target = self._session.explorer_target(generation, node_id)

            def validate():
                if self._session.explorer_target(generation, node_id) != target:
                    raise ValueError("The scan item is no longer active")

            if self._ordinary_helper is not None:
                return show_ordinary_context_menu(self._ordinary_helper, self._window, *target, x, y, extended, validate)
            result = show_context_menu(self._window, *target, x, y, extended, validate)
            if result == "explorer":
                validate()
                show_in_explorer(*target)
                return None
            return result
        finally:
            self._menu_lock.release()
