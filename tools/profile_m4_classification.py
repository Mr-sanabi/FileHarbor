"""Compare indexed and on-demand type filters on the same completed ScanTree."""

import argparse
from array import array
from bisect import bisect_left
from collections import defaultdict, deque
from heapq import merge
from itertools import islice, zip_longest
import json
from pathlib import Path
from statistics import median
import sys
from time import perf_counter
import tracemalloc

if __package__ in (None, ""):
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from fileharbor.scanner import CATEGORIES
from fileharbor.tree_model import ScanTree
from fileharbor.tree_scan import Entry


PAGE_SIZE = 128
FORMATS = ("pdf", "PDF", "jpg", "png", "zip", "txt", "bin", "csv")


def files_below(tree, folder_id):
    """Traverse in tree order with one iterator per open directory."""
    stack = [iter(tree.get(folder_id).children or ())]
    while stack:
        node_id = next(stack[-1], None)
        if node_id is None:
            stack.pop()
            continue
        node = tree.get(node_id)
        if node.directory:
            if node.children:
                stack.append(iter(node.children))
        else:
            yield node_id


def extension(name):
    return Path(name).suffix.lower()


class OnDemand:
    def __init__(self, tree):
        self.tree = tree

    def matches(self, folder_id, extensions):
        for node_id in files_below(self.tree, folder_id):
            if extension(self.tree.get(node_id).name) in extensions:
                yield node_id


class Indexed:
    def __init__(self, tree):
        # A depth-first traversal places each folder's files in one contiguous range.
        self.tree = tree
        self.files = array("Q")
        self.ranges = {}
        self.positions = defaultdict(lambda: array("Q"))
        stack = [(1, iter(tree.get(1).children or ()), 0)]
        while stack:
            folder_id, children, start = stack[-1]
            node_id = next(children, None)
            if node_id is None:
                self.ranges[folder_id] = (start, len(self.files))
                stack.pop()
                continue
            node = tree.get(node_id)
            if node.directory:
                stack.append((node_id, iter(node.children or ()), len(self.files)))
            else:
                self.positions[extension(node.name)].append(len(self.files))
                self.files.append(node_id)

    def matches(self, folder_id, extensions):
        start, stop = self.ranges[folder_id]
        matches = []
        for suffix in extensions:
            positions = self.positions.get(suffix)
            if positions is not None:
                first = bisect_left(positions, start)
                last = bisect_left(positions, stop, lo=first)
                matches.append(self._positions_between(positions, first, last))
        for position in merge(*matches):
            yield self.files[position]

    @staticmethod
    def _positions_between(positions, first, last):
        for index in range(first, last):
            yield positions[index]


def first_page(search, folder_id, extensions):
    results = search.matches(folder_id, extensions)
    return [(node_id, search.tree.path(node_id)) for node_id in islice(results, PAGE_SIZE)]


def directory(tree, parent, name):
    tree.add(parent, Entry(name, True, 0, 0, 0))
    return len(tree.nodes) - 1


def file(tree, parent, name):
    tree.add(parent, Entry(name, False, 32, 4096, 0))
    return len(tree.nodes) - 1


def make_tree(count):
    tree = ScanTree("D:/m4-fixture", Entry("m4-fixture", True, 0, 0, 0))
    downloads = directory(tree, 1, "Downloads")
    folders = [downloads]
    for index in range(128):
        parent = downloads if index % 2 == 0 else 1
        section = directory(tree, parent, f"section-{index:03d}")
        folders.append(directory(tree, section, "Archive"))
    for index in range(count):
        parent = folders[index % len(folders)]
        file(tree, parent, f"file-{index:09d}.{FORMATS[index % len(FORMATS)]}")
    for node_id in range(len(tree.nodes) - 1, 0, -1):
        if tree.get(node_id).directory:
            tree.finish_directory(node_id, False)
    tree.take_changes()
    return tree, downloads


def verify_examples():
    tree = ScanTree("D:/m4-example", Entry("m4-example", True, 0, 0, 0))
    downloads = directory(tree, 1, "Downloads")
    direct_pdf = file(tree, downloads, "contract.PDF")
    nested = directory(tree, directory(tree, downloads, "Old"), "2026")
    nested_pdf = file(tree, nested, "contract.PDF")
    image = file(tree, nested, "photo.jpg")
    file(tree, nested, "report.pdf.txt")
    file(tree, 1, "elsewhere.pdf")
    empty = directory(tree, downloads, "Empty")
    for folder_id in (empty, nested, tree.get(nested).parent, downloads, 1):
        tree.finish_directory(folder_id, False)

    for strategy in (Indexed, OnDemand):
        search = strategy(tree)
        pdfs = first_page(search, downloads, {".pdf"})
        expected = [(node_id, tree.path(node_id)) for node_id in (direct_pdf, nested_pdf)]
        if pdfs != expected or pdfs[0][1] == pdfs[1][1]:
            raise RuntimeError(f"Incorrect PDF paths: {pdfs}")
        if list(search.matches(downloads, CATEGORIES["images"])) != [image]:
            raise RuntimeError("The image group must include the nested JPEG")
        if list(search.matches(empty, {".pdf"})):
            raise RuntimeError("The empty folder must not match")


def timed_ms(action, repeats, *args):
    samples = []
    for _ in range(repeats):
        start = perf_counter()
        action(*args)
        samples.append((perf_counter() - start) * 1000)
    return round(median(samples), 3)


def measure_memory(strategy, tree, queries):
    tracemalloc.start()
    try:
        search = strategy(tree)
        retained, _ = tracemalloc.get_traced_memory()
        for folder_id, extensions in queries.values():
            first_page(search, folder_id, extensions)
            deque(search.matches(folder_id, extensions), maxlen=0)
        _, peak = tracemalloc.get_traced_memory()
        return {"retained_bytes": retained, "peak_bytes": peak}
    finally:
        tracemalloc.stop()


def compare(count, repeats):
    tree, downloads = make_tree(count)
    queries = {
        "root_pdf": (1, {".pdf"}),
        "downloads_pdf": (downloads, {".pdf"}),
        "downloads_images": (downloads, CATEGORIES["images"]),
        "downloads_no_match": (downloads, {".missing"}),
    }
    start = perf_counter()
    indexed = Indexed(tree)
    index_startup = round((perf_counter() - start) * 1000, 3)
    on_demand = OnDemand(tree)
    first_pages = {
        type(search).__name__: {
            label: timed_ms(first_page, 1, search, folder_id, extensions)
            for label, (folder_id, extensions) in queries.items()
        }
        for search in (indexed, on_demand)
    }
    counts = {}
    for label, (folder_id, extensions) in queries.items():
        counts[label] = 0
        for left, right in zip_longest(
            indexed.matches(folder_id, extensions), on_demand.matches(folder_id, extensions),
        ):
            if left != right:
                raise RuntimeError(f"Results differ for {label}: {left} != {right}")
            counts[label] += 1

    results = {}
    for search in (indexed, on_demand):
        strategy = type(search)
        query_results = {}
        for label, (folder_id, extensions) in queries.items():
            def finish():
                deque(search.matches(folder_id, extensions), maxlen=0)

            query_results[label] = {
                "matches": counts[label],
                "first_page_ms": first_pages[strategy.__name__][label],
                "repeat_first_page_ms": timed_ms(first_page, repeats, search, folder_id, extensions),
                "all_match_ids_ms": timed_ms(finish, repeats),
            }
        results[strategy.__name__] = {
            "setup_median_ms": timed_ms(strategy, repeats, tree),
            "additional_python_memory": measure_memory(strategy, tree, queries),
            "queries": query_results,
        }
    results["Indexed"]["first_index_build_ms"] = index_startup
    return {"files": count, "repeats": repeats, "results": results}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--files", type=int, nargs="+", default=[20_000, 350_000])
    parser.add_argument("--repeats", type=int, default=5)
    args = parser.parse_args()
    if min(args.files) < 1 or args.repeats < 1:
        parser.error("file and repeat counts must be positive")
    verify_examples()
    print(json.dumps([compare(count, args.repeats) for count in args.files], indent=2))


if __name__ == "__main__":
    main()
