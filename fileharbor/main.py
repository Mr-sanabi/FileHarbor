"""FileHarbor desktop launcher. Build frontend/ before launching."""

import argparse
from contextlib import ExitStack
import os
from pathlib import Path
from tempfile import TemporaryDirectory

from .application import Application
from .folder_groups import user_collection_roots
from .ntfs_scanner import MFT_READERS
from .scanner import default_exclusions, local_roots
from .shell_menu import native_context_available
from .tree_web_api import TreeWebApi


ROOT = Path(__file__).resolve().parents[1]
MIN_WINDOW_SIZE = (960, 640)


def expose_window_controls(window):
    """Keep window actions in the desktop host and run the normal close callback."""
    window.state.maximized = False

    def maximized():
        window.state.maximized = True

    def restored():
        window.state.maximized = False

    def window_action(action):
        if action == "minimize":
            window.minimize()
        elif action == "toggle-maximize":
            if window.state.maximized:
                window.restore()
            else:
                window.maximize()
        elif action == "close":
            window.destroy()
        else:
            raise ValueError("Unknown window action")

    def resize_window(width, height):
        if not window.state.maximized:
            window.resize(max(MIN_WINDOW_SIZE[0], int(width)), max(MIN_WINDOW_SIZE[1], int(height)))

    window.events.maximized += maximized
    window.events.restored += restored
    window.expose(window_action, resize_window)


class DesktopApi:
    """Thin host-specific surface; application code never imports pywebview."""

    def __init__(self, application):
        self._application = application

    def get_snapshot(self, options=None):
        return self._application.get_snapshot(options)

    def start_scan(self):
        return self._application.start_scan()

    def get_status(self):
        return self._application.get_status()

    def stop_scan(self):
        return self._application.stop_scan()

    def set_quarantine(self, file_ids, quarantined, expected_paths=None):
        return self._application.set_quarantine(file_ids, quarantined, expected_paths)


def main():
    parser = argparse.ArgumentParser(description="FileHarbor desktop demo")
    parser.add_argument("--scan-root", action="append", type=Path, help="Override scan roots for local development/testing; repeat for multiple roots.")
    parser.add_argument("--database", type=Path, help="Override the temporary GUI catalog.")
    parser.add_argument("--debug", action="store_true", help="Enable webview developer tools.")
    parser.add_argument("--software-rendering", action="store_true",
                        help="Diagnostic only: disable WebView2 GPU acceleration for this process.")
    parser.add_argument("--mft", "--experimental-mft", dest="experimental_mft", action="store_true",
                        help="Use the read-only NTFS MFT scanner with explicitly elevated Windows access.")
    parser.add_argument("--mft-reader", choices=MFT_READERS,
                        help="Use the specified MFT reader exclusively, without Standard fallback.")
    args = parser.parse_args()
    if args.mft_reader is not None:
        args.experimental_mft = True
    if args.experimental_mft and args.database is not None:
        parser.error("MFT analysis does not open a catalog database.")
    entrypoint = ROOT / "frontend" / "dist" / "index.html"
    if not entrypoint.is_file():
        parser.error("Frontend is not built. Run npm install and npm run build inside frontend/.")
    if args.software_rendering:
        # Set before WebView2 initializes. Never persist this in Windows settings.
        variable = "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS"
        existing = os.environ.get(variable, "")
        os.environ[variable] = f"{existing} --disable-gpu".strip()
        print("FileHarbor: software rendering diagnostic enabled for this launch.", flush=True)
    import webview

    if args.experimental_mft:
        run_window(webview, entrypoint, args, None)
        return
    with ExitStack() as stack:
        database = args.database
        if database is None:
            directory = stack.enter_context(TemporaryDirectory(prefix="fileharbor-gui-"))
            database = Path(directory) / "catalog.sqlite3"
        run_window(webview, entrypoint, args, database)


def run_window(webview, entrypoint, args, database):
    from .benchmark_events import BenchmarkEvents
    from .tree_session import TreeScanSession

    benchmark = BenchmarkEvents.from_environment()
    if benchmark is not None and (not args.experimental_mft or not args.mft_reader or not args.scan_root):
        raise ValueError("Benchmark requires a scan root and strict MFT")
    application = None
    if args.experimental_mft:
        from .ntfs_scanner import prepare_ntfs_scanner

        benchmark_options = {} if benchmark is None else {"benchmark": benchmark}
        tree = TreeScanSession(prepare_mft=prepare_ntfs_scanner, mft_reader=getattr(args, "mft_reader", None),
                               **benchmark_options)
    else:
        roots = args.scan_root if args.scan_root else local_roots()
        application = Application(
            database, roots, default_exclusions(roots, ROOT),
            folder_roots=[*roots, *user_collection_roots()],
        )
        tree = TreeScanSession()

    tree_api = None

    def close():
        return tree.close() and (application is None or application.close())

    try:
        window = webview.create_window(
            "FileHarbor", str(entrypoint), js_api=DesktopApi(application) if application is not None else None,
            width=1320, height=860, min_size=MIN_WINDOW_SIZE, background_color="#f0f3f5",
            easy_drag=False,
        )
        window.events.closing += close
        expose_window_controls(window)
        native_context = not args.experimental_mft and native_context_available()
        tree_api = TreeWebApi(
            tree, window, webview.FileDialog.FOLDER,
            initial_path=args.scan_root[0] if args.scan_root else None,
            native_context=native_context,
            ordinary_helper=os.name == "nt" and not native_context,
            benchmark=benchmark,
        )
        tree_api.expose()
        window.events.closed += tree_api.close
        if benchmark is not None:
            def tree_benchmark_ready(stage, error=None):
                if stage == "window_ready":
                    benchmark.emit(stage)
                elif stage == "ui_ready" and tree.status()["phase"] == "completed":
                    benchmark.emit(stage)
                    window.destroy()
                elif stage == "failed":
                    benchmark.emit("failed", error=error or "WebView scan failed")
                    window.destroy()

            window.expose(tree_benchmark_ready)
        # Elevated and regular windows can run together, as can different
        # browser flags. Each mode needs its own active WebView2 profile.
        profile = "webview-mft" if args.experimental_mft else "webview"
        if args.software_rendering:
            profile += "-software"
        storage_path = benchmark.path.parent / "webview" if benchmark is not None else ROOT / ".cache" / profile
        webview.start(gui="edgechromium", http_server=True, debug=args.debug,
                      private_mode=True, storage_path=str(storage_path))
    except BaseException:
        if tree_api is not None:
            tree_api.close()
        tree.close()
        if application is not None:
            application.abort()
        raise
    else:
        if tree_api is not None:
            tree_api.close()
        close()


if __name__ == "__main__":
    main()
