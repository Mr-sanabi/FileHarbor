# FileHarbor architecture

## Status

The first working demo implements the selected stack: a metadata scanner, SQLite storage, Python application operations, a pywebview host, and a separate Svelte/TypeScript/Tailwind frontend. Recycle Bin integration and complete crash-time recovery remain future work.

## Selected stack

| Area | Technology | Responsibility |
| --- | --- | --- |
| Application logic | Python | File discovery, categorization, quarantine operations, and application lifecycle. |
| Persistence | SQLite | Catalog metadata, quarantine membership, and recovery-related state. |
| Desktop host | pywebview | Native application window and communication between the frontend and Python. |
| Frontend | Svelte + TypeScript | Interactive interface and typed application data. |
| Styling | Tailwind CSS | Layout, typography, spacing, and visual styling. |
| Optional components | shadcn-svelte | Reusable UI components when a concrete need justifies adding them. |

The learner selected this stack for design freedom, customization, a modern minimal interface, and room for product development. Tkinter and PySide6 are no longer candidate desktop interfaces for the current plan.

## Separation of responsibilities

- Frontend components present data and user actions. File operations, persistence rules, and quarantine decisions belong to Python.
- Keep frontend source and its build configuration separate from Python application code.
- Keep desktop-host integration separate from Python application logic and storage.
- Isolate shell-specific frontend communication so a later change of desktop host does not require rewriting UI components.
- Prefer small modules and direct responsibilities. Add services, abstractions, or dependencies only when required by actual functionality.

Target flow:

```text
Svelte interface
    -> frontend communication adapter
    -> pywebview bridge
    -> Python application logic
    -> storage.py
    -> SQLite
```

The adapter lives in `frontend/src/lib/api.ts`. Shared frontend data types live next to it in `types.ts`. `fileharbor/main.py` exposes a thin `DesktopApi` with `get_snapshot`, `get_status`, `start_scan`, `stop_scan`, and `set_quarantine`. `fileharbor/application.py` owns application behavior without importing pywebview. A future host such as Tauri would require its own adapter and Python startup/packaging strategy. Frontend reuse does not make the entire host replacement automatic.

## Demo implementation

- `scanner.py`: iterative, cancellable metadata traversal and extension-based categorization. It skips configured directories, inaccessible paths, symlinks, and junctions. No source-file contents are read.
- `installations.py`: read-only Steam/Epic metadata recognition and whole-installation aggregation. The catalog contains one item per recognized installation, not its individual components. Only launcher metadata is read as text; game files are measured without opening contents.
- `application.py`: one background discovery worker, batches up to 1,000 records (also flushed after approximately 0.3 seconds when records arrive), selection operations, and lifecycle. Writes use a short Python lock; page reads use separate SQLite transactions without holding that lock. Each connection stays in its owning thread. Loose-file batches are published before measuring a large game.
- `main.py`: creates the desktop window and exposes five application operations through the native pywebview bridge. Static assets are served by pywebview's local server, rooted at the built frontend directory.
- `frontend/src/App.svelte`: categories, summaries, chart, item table, selection, quarantine and pagination. Every 650 ms while scanning it checks lightweight progress/revision, fetching a page only if data changed. At most 200 items are returned. Navigation/sort reset scroll after rendering; background updates preserve it. Selections retain identity through both id and path.
- `frontend/src/lib/api.ts`: waits for bridge readiness and hides all direct pywebview access from interface components.
- `frontend/src/style.css`: restrained dark visual system, responsive layout, and reduced-motion support. Tailwind supplies styling utilities. No shadcn dependency is needed for the current controls.

The application waits for an explicit scan action. Native integration tests override roots to generated fixtures inside the project, without scanning other computer directories.

## Existing storage

`fileharbor/storage.py` remains independent of the UI stack. It provides additive schema migration, batch metadata writes, indexed queries, summaries, quarantine membership, and clean-exit status. Read connections do not rerun initialization. It never opens, moves, or deletes source files. Storage behavior is covered by `tests/test_storage.py`.

Quarantine is a virtual candidate list. After review, actual deletion should use the Windows Recycle Bin. Full restoration after an unexpected termination is still a requirement to implement; the current storage module only preserves committed data and detects an unclean exit.

## Visual direction

Use Linear and Raycast as broad visual references: minimal layouts, careful typography and spacing, concise components, and restrained smooth interactions. A specific layout, palette, font selection, and component library are not finalized.

## Remaining work

- Implement reviewed deletion to the Windows Recycle Bin.
- Design full crash-time restoration beyond retaining committed metadata and the incomplete-run marker.
- Consider durable scan progress, external file changes, and canonical filesystem identity where exact path text is insufficient.
- Keep detailed access-control investigation and studying TreeSize deferred until after the first working demo.

## References

- [pywebview JavaScript/Python communication](https://pywebview.flowrl.com/guide/interdomain.html)
- [Tailwind CSS with Vite](https://tailwindcss.com/docs/installation/using-vite)
