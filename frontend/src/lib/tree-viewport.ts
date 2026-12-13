import type { TreeEntry, TreePage, TreeRow } from './file-tree';

export interface ChildCache {
  total: number;
  revision: number;
  pages: Map<number, TreePage>;
}

interface LoadedRow extends TreeRow {
  index: number;
  offset: number;
}

interface MissingRows {
  index: number;
  count: number;
  parentId: string;
  offset: number;
  depth: number;
}

type Segment = LoadedRow | MissingRows;

export function projectTree(
  root: TreeEntry,
  expanded: ReadonlySet<string>,
  cache: ReadonlyMap<string, ChildCache>,
) {
  const segments: Segment[] = [];
  const rowsById = new Map<string, LoadedRow>();
  const stack: (
    | { node: TreeEntry; parent: TreeEntry | null; depth: number; offset: number }
    | Omit<MissingRows, 'index'>
  )[] = [{ node: root, parent: null, depth: 0, offset: 0 }];
  let length = 0;

  while (stack.length) {
    const item = stack.pop()!;
    if ('count' in item) {
      segments.push({ ...item, index: length });
      length += item.count;
      continue;
    }

    const { node, parent, depth, offset } = item;
    const row: LoadedRow = {
      node,
      parentId: parent?.id ?? null,
      depth,
      offset,
      index: length++,
      fraction:
        parent && !parent.partial && !node.partial && parent.size && node.size !== null
          ? node.size / parent.size
          : null,
    };
    segments.push(row);
    rowsById.set(node.id, row);
    if (!expanded.has(node.id)) continue;

    const branch = cache.get(node.id);
    const total = Math.max(branch?.total ?? 0, node.childCount);
    const children = new Map<number, TreeEntry>();
    const seen = new Set<string>();
    // Newer pages win if a sort key changed while older pages were cached.
    const pages = [...(branch?.pages ?? [])].sort((a, b) => b[1].revision - a[1].revision);
    for (const [first, page] of pages) {
      page.items.forEach((child, index) => {
        const childOffset = first + index;
        if (childOffset < total && !seen.has(child.id)) {
          children.set(childOffset, child);
          seen.add(child.id);
        }
      });
    }

    let end = total;
    const gap = (start: number) => {
      if (end > start) {
        stack.push({
          parentId: node.id,
          offset: start,
          count: end - start,
          depth: depth + 1,
        });
      }
    };
    for (const [offset, child] of [...children].sort((a, b) => b[0] - a[0])) {
      gap(offset + 1);
      stack.push({ node: child, parent: node, depth: depth + 1, offset });
      end = offset;
    }
    gap(0);
  }

  return { length, segments, rowsById };
}

export function rowAt(segments: readonly Segment[], index: number) {
  let left = 0;
  let right = segments.length - 1;
  while (left <= right) {
    const middle = Math.floor((left + right) / 2);
    const segment = segments[middle];
    const count = 'count' in segment ? segment.count : 1;
    if (index < segment.index) right = middle - 1;
    else if (index >= segment.index + count) left = middle + 1;
    else {
      return 'count' in segment
        ? { ...segment, index, offset: segment.offset + index - segment.index }
        : segment;
    }
  }
}
