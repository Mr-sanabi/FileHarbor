"""Adapt the independent tree scanning session to the desktop window."""


class TreeWebApi:
    def __init__(self, session, window, folder_dialog, initial_path=None):
        self._session = session
        self._window = window
        self._folder_dialog = folder_dialog
        self._initial_path = str(initial_path) if initial_path is not None else None

    def expose(self):
        self._window.expose(
            self.tree_initial_path,
            self.tree_pick_directory,
            self.tree_start,
            self.tree_status,
            self.tree_cancel,
            self.tree_children,
            self.tree_changes,
        )

    def tree_initial_path(self):
        return self._initial_path

    def tree_pick_directory(self):
        current = self._session.status()["path"] or ""
        result = self._window.create_file_dialog(self._folder_dialog, directory=current)
        return result[0] if result else None

    def tree_start(self, path):
        return self._session.start(path)

    def tree_status(self):
        return self._session.status()

    def tree_cancel(self, generation):
        return self._session.cancel(generation)

    def tree_children(self, generation, parent_id, offset, limit, sort, descending):
        return self._session.children(generation, parent_id, offset, limit, sort, descending)

    def tree_changes(self, generation, after_revision):
        return self._session.changes(generation, after_revision)
