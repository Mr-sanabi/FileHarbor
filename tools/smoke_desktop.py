"""Run the current Windows WebView2 integration checks for FileHarbor."""

if __package__:
    from .smoke_tree_desktop import run
else:
    from smoke_tree_desktop import run


if __name__ == "__main__":
    run()
