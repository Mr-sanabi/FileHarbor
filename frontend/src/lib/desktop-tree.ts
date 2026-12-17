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
  mft_reader?: 'raw' | 'ioctl' | null;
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
export type FilterKind = 'extension' | 'images';
export type FileMatch = {
  id: number;
  name: string;
  path: string;
};

export type DuplicateGroup = {
  id: number;
  size: number;
  allocated: number | null;
  allocated_partial: boolean;
  copies: number;
  paths: number;
};

export type DuplicateResults = {
  phase: 'searching' | 'completed' | 'cancelled' | 'failed';
  skipped: number;
  error: string | null;
  total: number;
  groups: DuplicateGroup[];
};

export interface TreeDesktopBridge {
  tree_benchmark_ready?(stage: 'window_ready' | 'ui_ready' | 'failed', error?: string): Promise<void>;
  tree_initial_path(): Promise<string | null>;
  tree_pick_directory(): Promise<string | null>;
  tree_start(path: string): Promise<DesktopStatus>;
  tree_status(): Promise<DesktopStatus>;
  tree_cancel(generation: number): Promise<DesktopStatus>;
  tree_filter_start(
    generation: number,
    folderId: number,
    kind: FilterKind,
    extension: string,
  ): Promise<number>;
  tree_filter_read(
    generation: number,
    filterId: number,
    limit: number,
  ): Promise<{ done: boolean; items: FileMatch[] }>;
  tree_duplicates_start(generation: number, folderId: number): Promise<number>;
  tree_duplicates_cancel(generation: number, searchId: number): Promise<void>;
  tree_duplicates_read(generation: number, searchId: number, offset: number): Promise<DuplicateResults>;
  tree_duplicates_files(generation: number, searchId: number, groupId: number, offset: number): Promise<FileMatch[]>;
  tree_native_context_enabled(): Promise<boolean>;
  tree_context_menu(generation: number, nodeId: number, x: number, y: number, extended: boolean): Promise<'changed' | null>;
  tree_show_in_explorer(generation: number, nodeId: number): Promise<void>;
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

let lastFilterStart = Promise.resolve();

export async function desktopBenchmark() {
  return (await bridge()).tree_benchmark_ready;
}

export async function afterDesktopPaint() {
  await new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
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
  startFilter(generation: number, folderId: string, kind: FilterKind, extension: string) {
    const request = lastFilterStart.then(async () =>
      (await bridge()).tree_filter_start(generation, Number(folderId), kind, extension),
    );
    lastFilterStart = request.then(
      () => undefined,
      () => undefined,
    );
    return request;
  },
  async readFilter(generation: number, filterId: number, limit: number) {
    return (await bridge()).tree_filter_read(generation, filterId, limit);
  },
  async startDuplicates(generation: number, folderId: string) {
    return (await bridge()).tree_duplicates_start(generation, Number(folderId));
  },
  async cancelDuplicates(generation: number, searchId: number) {
    return (await bridge()).tree_duplicates_cancel(generation, searchId);
  },
  async readDuplicates(generation: number, searchId: number, offset: number) {
    return (await bridge()).tree_duplicates_read(generation, searchId, offset);
  },
  async duplicateFiles(generation: number, searchId: number, groupId: number, offset: number) {
    return (await bridge()).tree_duplicates_files(generation, searchId, groupId, offset);
  },
  async showInExplorer(generation: number, nodeId: number) {
    await (await bridge()).tree_show_in_explorer(generation, nodeId);
  },
  async nativeContextEnabled() {
    return (await bridge()).tree_native_context_enabled();
  },
  async contextMenu(generation: number, nodeId: number, x: number, y: number, extended: boolean) {
    return (await bridge()).tree_context_menu(generation, nodeId, x, y, extended);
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
