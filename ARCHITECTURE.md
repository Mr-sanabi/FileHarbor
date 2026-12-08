# FileHarbor architecture

## Status

The desktop stack below is selected. The SQLite storage layer is implemented; the scanner, frontend, desktop host, and bridge are not implemented yet.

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

The adapter and bridge are a proposed implementation of the separation requirement; their API and file layout still need to be agreed. A future host such as Tauri would require its own integration and Python startup/packaging strategy. Frontend reuse does not make the entire host replacement automatic.

## Existing storage

`storage.py` remains independent of the UI stack. It provides batch metadata writes, catalog queries and sorting, summaries, quarantine membership, and clean-exit status. It never opens, moves, or deletes source files. Its behavior is covered by ten tests in `test_storage.py`.

Quarantine is a virtual candidate list. After review, actual deletion should use the Windows Recycle Bin. Full restoration after an unexpected termination is still a requirement to implement; the current storage module only preserves committed data and detects an unclean exit.

## Visual direction

Use Linear and Raycast as broad visual references: minimal layouts, careful typography and spacing, concise components, and restrained smooth interactions. A specific layout, palette, font selection, and component library are not finalized.

## Next design work

- Agree the first working demo scope and the small frontend/Python API it needs.
- Define file-discovery batching and progress delivery while keeping the window responsive.
- Respect SQLite connection thread ownership when connecting it to pywebview's threaded API calls.
- Keep detailed access-control investigation and studying TreeSize deferred until after the first working demo.

## References

- [pywebview JavaScript/Python communication](https://pywebview.flowrl.com/guide/interdomain.html)
- [Tailwind CSS with Vite](https://tailwindcss.com/docs/installation/using-vite)
