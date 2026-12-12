export interface TreeNode {
  id: string;
  name: string;
  kind: 'directory' | 'file';
  size: number;
  allocated: number;
  files: number;
  folders: number;
  modified: number;
  children: readonly TreeNode[];
}

export interface TreeSource {
  roots: readonly { id: string; label: string }[];
  load(id: string): Promise<TreeNode>;
}

export type SortColumn =
  'name' | 'size' | 'allocated' | 'files' | 'folders' | 'percentage' | 'modified';

export interface TreeRow {
  node: TreeNode;
  parentId: string | null;
  depth: number;
  fraction: number | null;
}

const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' });
const quantity = new Intl.NumberFormat(undefined);
const scaled = new Intl.NumberFormat(undefined, { maximumFractionDigits: 1 });
const date = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' });

export function numberLabel(value: number) {
  return quantity.format(value);
}

export function sizeLabel(bytes: number) {
  const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB', 'PiB'];
  let unit = 0;
  while (bytes >= 1024 && unit < units.length - 1) {
    bytes /= 1024;
    unit += 1;
  }
  return `${scaled.format(bytes)} ${units[unit]}`;
}

export function dateLabel(value: number) {
  return date.format(value);
}

export function percentLabel(fraction: number | null) {
  return fraction === null ? '—' : `${scaled.format(fraction * 100)}%`;
}

export function visibleRows(
  root: TreeNode,
  expanded: ReadonlySet<string>,
  column: SortColumn,
  descending: boolean,
) {
  const rows: TreeRow[] = [];

  function visit(node: TreeNode, parent: TreeNode | null, depth: number) {
    rows.push({
      node,
      parentId: parent?.id ?? null,
      depth,
      fraction: parent && parent.size > 0 ? node.size / parent.size : null,
    });
    if (!expanded.has(node.id)) return;
    const siblings = [...node.children].sort((a, b) => {
      // Siblings share the same denominator, so byte and percentage order agree.
      const property = column === 'percentage' ? 'size' : column;
      const order =
        property === 'name' ? collator.compare(a.name, b.name) : a[property] - b[property];
      return (descending ? -order : order) || collator.compare(a.name, b.name);
    });
    for (const child of siblings) visit(child, node, depth + 1);
  }

  visit(root, null, 0);
  return rows;
}
