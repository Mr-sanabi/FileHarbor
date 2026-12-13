export interface TreeEntry {
  id: string;
  name: string;
  kind: 'directory' | 'file';
  size: number | null;
  allocated: number | null;
  files: number;
  folders: number;
  modified: number | null;
  childCount: number;
  partial?: boolean;
  allocatedPartial?: boolean;
  link?: boolean;
  hardlinkAlias?: boolean;
}

export interface TreeNode extends TreeEntry {
  children: readonly TreeNode[];
}

export interface TreeSource {
  roots: readonly { id: string; label: string }[];
  load(id: string): Promise<TreeNode>;
}

export type SortColumn =
  'name' | 'size' | 'allocated' | 'files' | 'folders' | 'percentage' | 'modified';

export interface TreeRow {
  node: TreeEntry;
  parentId: string | null;
  depth: number;
  fraction: number | null;
}

export interface TreePage {
  revision: number;
  total: number;
  items: readonly TreeEntry[];
}

export type ReadChildren = (
  parentId: string,
  offset: number,
  limit: number,
  column: SortColumn,
  descending: boolean,
) => Promise<TreePage>;

export interface TreeChanges {
  revision: number;
  reset: boolean;
  parents: readonly string[];
}

const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: 'base' });
const quantity = new Intl.NumberFormat(undefined);
const scaled = new Intl.NumberFormat(undefined, { maximumFractionDigits: 1 });
const date = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' });

export function numberLabel(value: number) {
  return quantity.format(value);
}

export function sizeLabel(bytes: number | null) {
  if (bytes === null) return '—';
  const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB', 'PiB'];
  let unit = 0;
  while (bytes >= 1024 && unit < units.length - 1) {
    bytes /= 1024;
    unit += 1;
  }
  return `${scaled.format(bytes)} ${units[unit]}`;
}

export function dateLabel(value: number | null) {
  return value === null ? '—' : date.format(value);
}

export function percentLabel(fraction: number | null) {
  return fraction === null ? '—' : `${scaled.format(fraction * 100)}%`;
}

export function sortChildren(
  children: readonly TreeEntry[],
  column: SortColumn,
  descending: boolean,
) {
  const property = column === 'percentage' ? 'size' : column;
  return [...children].sort((a, b) => {
    const av = a[property];
    const bv = b[property];
    if (av === null) return bv === null ? collator.compare(a.name, b.name) : 1;
    if (bv === null) return -1;
    const order =
      typeof av === 'string' && typeof bv === 'string'
        ? collator.compare(av, bv)
        : Number(av) - Number(bv);
    return (descending ? -order : order) || collator.compare(a.name, b.name);
  });
}
