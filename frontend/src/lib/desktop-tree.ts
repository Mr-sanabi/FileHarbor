import { bridge } from './api';
import type { ReadChildren, SortColumn, TreeChanges, TreeEntry } from './file-tree';

type DesktopNode = Omit<TreeEntry, 'id' | 'childCount' | 'allocatedPartial' | 'hardlinkAlias'> & {
  id: number;
  child_count: number;
  allocated_partial: boolean;
  hardlink_alias: boolean;
};

interface DesktopStatus {
  generation: number;
  revision: number;
  phase: 'idle' | 'scanning' | 'completed' | 'cancelled' | 'failed';
  scanner: 'Standard' | 'MFT' | null;
  scanner_fallback: string | null;
  path: string;
  root: DesktopNode | null;
  files: number;
  folders: number;
  errors: number;
  skipped: number;
  error: string | null;
  warnings: { node_id: number; message: string }[];
}

export type ScanStatus = Omit<DesktopStatus, 'root'> & { root: TreeEntry | null };

export interface TreeDesktopBridge {
  tree_initial_path(): Promise<string | null>;
  tree_pick_directory(): Promise<string | null>;
  tree_start(path: string): Promise<DesktopStatus>;
  tree_status(): Promise<DesktopStatus>;
  tree_cancel(generation: number): Promise<DesktopStatus>;
  tree_changes(
    generation: number,
    afterRevision: number,
  ): Promise<{ generation: number; revision: number; reset: boolean; parents: number[] }>;
  tree_children(
    generation: number,
    parentId: number,
    offset: number,
    limit: number,
    sort: SortColumn,
    descending: boolean,
  ): Promise<{ generation: number; revision: number; total: number; items: DesktopNode[] }>;
}

function entry(node: DesktopNode): TreeEntry {
  const { id, child_count, allocated_partial, hardlink_alias, ...rest } = node;
  return {
    ...rest,
    id: String(id),
    childCount: child_count,
    allocatedPartial: allocated_partial,
    hardlinkAlias: hardlink_alias,
  };
}

function scan({ root, ...status }: DesktopStatus): ScanStatus {
  return { ...status, root: root ? entry(root) : null };
}

export const desktopTree = {
  async initialPath() {
    return (await bridge()).tree_initial_path();
  },
  async pickDirectory() {
    return (await bridge()).tree_pick_directory();
  },
  async start(path: string) {
    return scan(await (await bridge()).tree_start(path));
  },
  async status() {
    return scan(await (await bridge()).tree_status());
  },
  async cancel(generation: number) {
    return scan(await (await bridge()).tree_cancel(generation));
  },
  async changes(generation: number, afterRevision: number): Promise<TreeChanges> {
    const update = await (await bridge()).tree_changes(generation, afterRevision);
    if (update.generation !== generation) throw new Error('The active scan has changed.');
    return { ...update, parents: update.parents.map(String) };
  },
  children(generation: number): ReadChildren {
    return async (parentId, offset, limit, sort, descending) => {
      const page = await (
        await bridge()
      ).tree_children(generation, Number(parentId), offset, limit, sort, descending);
      if (page.generation !== generation) throw new Error('The active scan has changed.');
      return { ...page, items: page.items.map(entry) };
    };
  },
};
