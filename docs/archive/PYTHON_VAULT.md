# Python edition archive

The last verified Python edition is preserved at Git commit `0c02a26` on
`milestone/m4`. Its source, documentation, tests, and three-application
benchmark are available from the same commit.

To open that edition in a separate directory, run from the project root:

```powershell
git worktree add --detach .cache/python-vault 0c02a26
```

Follow the README in the archived checkout. It covers the WebView2 desktop
application, the Python Win32 prototype, and the terminal catalog. Standard
scanning, the SQLite schema, and virtual quarantine remain available in that
checkout. Keep archived builds and dependencies inside that worktree.

Existing local catalog and quarantine files under `data/` are outside Git.
The Rust edition leaves those files untouched. Run the archived edition
against a separate database copy when inspecting historic catalog data.
