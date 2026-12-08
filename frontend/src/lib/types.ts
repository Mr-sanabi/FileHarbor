export type Category =
  'archives' | 'documents' | 'images' | 'video' | 'audio' | 'installers' | 'code' | 'other';
export type View = 'catalog' | 'quarantine';
export type SortField = 'path' | 'category' | 'size_bytes' | 'modified_at';

export interface FileRecord {
  id: number;
  path: string;
  category: Category;
  size_bytes: number;
  modified_at: number;
  in_quarantine: number;
}

export interface Summary {
  file_count: number;
  total_bytes: number;
}
export interface CategorySummary extends Summary {
  category: Category;
}
export interface CatalogOptions {
  view: View;
  category: Category | null;
  sort_by: SortField;
  descending: boolean;
  page: number;
}
export interface Snapshot {
  files: FileRecord[];
  overall: Summary;
  quarantine: Summary;
  filtered: Summary;
  categories: CategorySummary[];
  page: number;
  page_size: number;
  scan: {
    phase: 'idle' | 'scanning' | 'completed' | 'stopped' | 'failed';
    discovered: number;
    skipped: number;
    error: string | null;
  };
  roots: string[];
  recovered: boolean;
}

export interface DesktopBridge {
  get_snapshot(options: CatalogOptions): Promise<Snapshot>;
  start_scan(): Promise<{ started: boolean }>;
  stop_scan(): Promise<{ stopping: boolean }>;
  set_quarantine(ids: number[], quarantined: boolean): Promise<{ saved: boolean }>;
}

export const categories: { id: Category; label: string; color: string; icon: string }[] = [
  { id: 'archives', label: 'Archives', color: '#b7a4ec', icon: 'archive' },
  { id: 'documents', label: 'Documents', color: '#8faee2', icon: 'document' },
  { id: 'images', label: 'Images', color: '#d3a27c', icon: 'image' },
  { id: 'video', label: 'Video', color: '#d196ab', icon: 'video' },
  { id: 'audio', label: 'Audio', color: '#d5c480', icon: 'audio' },
  { id: 'installers', label: 'Installers', color: '#81bdaa', icon: 'box' },
  { id: 'code', label: 'Code', color: '#8bbfc8', icon: 'code' },
  { id: 'other', label: 'Other files', color: '#89929d', icon: 'file' },
];

export function formatBytes(bytes: number): string {
  if (!bytes) return '0 B';
  const units = ['B', 'KB', 'MB', 'GB', 'TB', 'PB'];
  const index = Math.min(Math.floor(Math.log(bytes) / Math.log(1024)), units.length - 1);
  return `${(bytes / 1024 ** index).toLocaleString('en-US', { maximumFractionDigits: index === 0 ? 0 : 1 })} ${units[index]}`;
}

export function fileName(path: string): string {
  return path.split(/[\\/]/).at(-1) || path;
}

export function parentPath(path: string): string {
  return path.slice(0, Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\')));
}
