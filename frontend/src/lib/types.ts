export type Category =
  | 'games'
  | 'folders'
  | 'archives'
  | 'documents'
  | 'images'
  | 'video'
  | 'audio'
  | 'installers'
  | 'code'
  | 'other';
export type View = 'catalog' | 'quarantine';
export type SortField = 'path' | 'category' | 'size_bytes' | 'modified_at';

export interface FileRecord {
  id: number;
  path: string;
  category: Category;
  size_bytes: number;
  modified_at: number;
  in_quarantine: number;
  entry_kind: 'file' | 'installation' | 'folder';
  display_name: string;
  source: string;
  contained_files: number;
  measurement_complete: number;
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
  revision: number;
  cleared_component_marks: number;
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
    current_item?: string | null;
  };
  roots: string[];
  recovered: boolean;
}

export interface DesktopBridge {
  window_action(action: 'minimize' | 'toggle-maximize' | 'close'): Promise<void>;
  resize_window(width: number, height: number): Promise<void>;
  get_snapshot(options: CatalogOptions): Promise<Snapshot>;
  get_status(): Promise<Pick<Snapshot, 'revision' | 'scan'>>;
  start_scan(): Promise<{ started: boolean }>;
  stop_scan(): Promise<{ stopping: boolean }>;
  set_quarantine(
    ids: number[],
    quarantined: boolean,
    expected_paths: Record<string, string>,
  ): Promise<{ saved: boolean }>;
}

export const categories: { id: Category; label: string; color: string; icon: string }[] = [
  { id: 'games', label: 'Games', color: '#b0c9a1', icon: 'game' },
  { id: 'folders', label: 'Folders', color: '#aabac7', icon: 'folder' },
  { id: 'archives', label: 'Archives', color: '#b7a4ec', icon: 'archive' },
  { id: 'documents', label: 'Documents', color: '#8faee2', icon: 'document' },
  { id: 'images', label: 'Images', color: '#d3a27c', icon: 'image' },
  { id: 'video', label: 'Video', color: '#d196ab', icon: 'video' },
  { id: 'audio', label: 'Audio', color: '#d5c480', icon: 'audio' },
  { id: 'installers', label: 'Installers', color: '#81bdaa', icon: 'box' },
  { id: 'code', label: 'Code', color: '#8bbfc8', icon: 'code' },
  { id: 'other', label: 'Other files', color: '#89929d', icon: 'file' },
];

const integerFormat = new Intl.NumberFormat('en-US', { maximumFractionDigits: 0 });
const decimalFormat = new Intl.NumberFormat('en-US', { maximumFractionDigits: 1 });

export function formatBytes(bytes: number): string {
  if (!bytes) return '0 B';
  const units = ['B', 'KB', 'MB', 'GB', 'TB', 'PB'];
  const index = Math.min(Math.floor(Math.log(bytes) / Math.log(1024)), units.length - 1);
  return `${(index === 0 ? integerFormat : decimalFormat).format(bytes / 1024 ** index)} ${units[index]}`;
}

export function displayName(file: FileRecord): string {
  return file.display_name || fileName(file.path);
}

export function fileName(path: string): string {
  return path.split(/[\\/]/).at(-1) || path;
}

export function parentPath(path: string): string {
  return path.slice(0, Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\')));
}
