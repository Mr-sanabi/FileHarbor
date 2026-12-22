mod changed;
mod compatibility;
mod format;
mod packed;
mod paint;
mod start;
mod style;
mod theme;
mod toolbar;
mod tree_table;
const ID_COLUMNS: usize = 115;

use crate::benchmark::Events;
use crate::scan::{self, Reader, Tree};
use crate::search::{self, Filter};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::task::Poll;
use std::time::Instant;

type Handle = isize;
type WindowProc = unsafe extern "system" fn(Handle, u32, usize, isize) -> isize;
type SubclassProc = unsafe extern "system" fn(Handle, u32, usize, isize, usize, usize) -> isize;

const WM_CREATE: u32 = 0x0001;
const WM_DESTROY: u32 = 0x0002;
const WM_SIZE: u32 = 0x0005;
const WM_CLOSE: u32 = 0x0010;
const WM_SETFONT: u32 = 0x0030;
const WM_NOTIFY: u32 = 0x004e;
const WM_NCCREATE: u32 = 0x0081;
const WM_KEYDOWN: u32 = 0x0100;
const WM_COMMAND: u32 = 0x0111;
const WM_TIMER: u32 = 0x0113;
const GWLP_USERDATA: i32 = -21;
const WS_CHILD: u32 = 0x40000000;
const WS_VISIBLE: u32 = 0x10000000;
const WS_TABSTOP: u32 = 0x00010000;
const WS_CLIPSIBLINGS: u32 = 0x04000000;
const WS_CLIPCHILDREN: u32 = 0x02000000;
const LVM_FIRST: u32 = 0x1000;
/// The icon group that build.rs puts into the executable.
const APP_ICON: *const u16 = 1 as *const u16;
const ID_LOCATION: usize = 101;
const ID_SCAN: usize = 102;
const ID_PATH: usize = 104;
const ID_TREE: usize = 105;
const ID_STATUS: usize = 106;
const ID_THEME: usize = 107;
const ID_EXTENSION: usize = 108;
const ID_EXTENSION_MENU: usize = 116;
const ID_FILTER: usize = 109;
const ID_IMAGES: usize = 110;
const ID_DUPLICATES: usize = 111;
const ID_BACK: usize = 112;
const ID_MORE: usize = 113;
const ID_CHANGED: usize = 114;
const ID_CHOOSE: usize = 117;
const ID_ELEVATE: usize = 118;
const ID_DISMISS: usize = 119;
const TIMER: usize = 1;
const SEARCH_TIMER: usize = 2;
const BROWSE_TIMER: usize = 3;

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct Paint {
    dc: Handle,
    erase: i32,
    rect: Rect,
    restore: i32,
    update: i32,
    reserved: [u8; 32],
}

#[repr(C)]
struct Message {
    window: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    point: Point,
    private: u32,
}

#[repr(C)]
struct WindowClass {
    style: u32,
    procedure: Option<WindowProc>,
    class_extra: i32,
    window_extra: i32,
    instance: Handle,
    icon: Handle,
    cursor: Handle,
    background: Handle,
    menu: *const u16,
    class: *const u16,
}

#[repr(C)]
struct CreateParams {
    data: *mut c_void,
}

#[repr(C)]
struct CommonControls {
    size: u32,
    classes: u32,
}

#[repr(C)]
struct Notification {
    window: Handle,
    id: usize,
    code: i32,
}

#[repr(C)]
struct ListColumn {
    mask: u32,
    format: i32,
    width: i32,
    text: *const u16,
    text_capacity: i32,
    subitem: i32,
}

#[repr(C)]
struct ListItem {
    mask: u32,
    item: i32,
    subitem: i32,
    state: u32,
    state_mask: u32,
    text: *mut u16,
    text_capacity: i32,
    image: i32,
    param: isize,
    indent: i32,
}

#[repr(C)]
struct DisplayInfo {
    header: Notification,
    item: ListItem,
}

#[repr(C)]
struct ListActivate {
    header: Notification,
    item: i32,
    subitem: i32,
    new_state: u32,
    old_state: u32,
    changed: u32,
    point: Point,
}

#[repr(C)]
struct FileInfo {
    icon: Handle,
    index: i32,
    attributes: u32,
    name: [u16; 260],
    kind: [u16; 80],
}

#[repr(C)]
struct DrawItem {
    kind: u32,
    id: u32,
    item: u32,
    action: u32,
    state: u32,
    window: Handle,
    dc: Handle,
    area: Rect,
    data: usize,
}

/// A control with its new left, top, width and height.
type Placement = (Handle, [i32; 4]);

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> Handle;
    fn GetStdHandle(which: u32) -> Handle;
    fn AttachConsole(process: u32) -> i32;
    fn LoadLibraryExW(filename: *const u16, file: Handle, flags: u32) -> Handle;
    fn FreeLibrary(module: Handle) -> i32;
    fn GetProcAddress(module: Handle, name: *const u8) -> *const c_void;
    fn GetDiskFreeSpaceExW(
        path: *const u16,
        available: *mut u64,
        total: *mut u64,
        free: *mut u64,
    ) -> i32;
    fn CompareStringOrdinal(
        left: *const u16,
        left_len: i32,
        right: *const u16,
        right_len: i32,
        ignore_case: i32,
    ) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn GetStockObject(index: i32) -> Handle;
    fn CreateSolidBrush(color: u32) -> Handle;
    fn DeleteObject(object: Handle) -> i32;
    fn SetTextColor(dc: Handle, color: u32) -> u32;
    fn SetBkColor(dc: Handle, color: u32) -> u32;
    fn SetBkMode(dc: Handle, mode: i32) -> i32;
    fn SelectObject(dc: Handle, object: Handle) -> Handle;
    fn CreateCompatibleDC(dc: Handle) -> Handle;
    fn CreateCompatibleBitmap(dc: Handle, width: i32, height: i32) -> Handle;
    fn DeleteDC(dc: Handle) -> i32;
    fn BitBlt(
        dc: Handle,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        source: Handle,
        sx: i32,
        sy: i32,
        operation: u32,
    ) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassW(class: *const WindowClass) -> u16;
    fn CreateWindowExW(
        ex_style: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: Handle,
        menu: Handle,
        instance: Handle,
        data: *const c_void,
    ) -> Handle;
    fn DefWindowProcW(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    fn SetWindowLongPtrW(window: Handle, index: i32, value: isize) -> isize;
    fn GetWindowLongPtrW(window: Handle, index: i32) -> isize;
    fn ShowWindow(window: Handle, command: i32) -> i32;
    fn UpdateWindow(window: Handle) -> i32;
    fn LoadCursorW(instance: Handle, name: *const u16) -> Handle;
    fn LoadIconW(instance: Handle, name: *const u16) -> Handle;
    fn LoadImageW(
        instance: Handle,
        name: *const u16,
        kind: u32,
        width: i32,
        height: i32,
        flags: u32,
    ) -> Handle;
    fn GetSystemMetricsForDpi(index: i32, dpi: u32) -> i32;
    fn MoveWindow(window: Handle, x: i32, y: i32, width: i32, height: i32, repaint: i32) -> i32;
    fn BeginDeferWindowPos(count: i32) -> Handle;
    fn DeferWindowPos(
        batch: Handle,
        window: Handle,
        after: Handle,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        flags: u32,
    ) -> Handle;
    fn EndDeferWindowPos(batch: Handle) -> i32;
    fn GetClientRect(window: Handle, rect: *mut Rect) -> i32;
    fn CreatePopupMenu() -> Handle;
    fn AppendMenuW(menu: Handle, flags: u32, id: usize, title: *const u16) -> i32;
    fn TrackPopupMenu(
        menu: Handle,
        flags: u32,
        x: i32,
        y: i32,
        reserved: i32,
        window: Handle,
        rect: *const Rect,
    ) -> i32;
    fn DestroyMenu(menu: Handle) -> i32;
    fn ClientToScreen(window: Handle, point: *mut Point) -> i32;
    fn ScreenToClient(window: Handle, point: *mut Point) -> i32;
    fn GetCursorPos(point: *mut Point) -> i32;
    fn GetKeyState(key: i32) -> i16;
    fn RedrawWindow(window: Handle, rect: *const Rect, region: Handle, flags: u32) -> i32;
    fn InvalidateRect(window: Handle, rect: *const Rect, erase: i32) -> i32;
    fn FillRect(dc: Handle, rect: *const Rect, brush: Handle) -> i32;
    fn BeginPaint(window: Handle, paint: *mut Paint) -> Handle;
    fn EndPaint(window: Handle, paint: *const Paint) -> i32;
    fn DrawTextW(dc: Handle, text: *const u16, len: i32, rect: *mut Rect, format: u32) -> i32;
    fn SendMessageW(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    fn SetWindowTextW(window: Handle, text: *const u16) -> i32;
    fn GetWindowTextLengthW(window: Handle) -> i32;
    fn GetWindowTextW(window: Handle, text: *mut u16, size: i32) -> i32;
    fn EnableWindow(window: Handle, enable: i32) -> i32;
    fn SetFocus(window: Handle) -> Handle;
    fn SetTimer(window: Handle, id: usize, millis: u32, proc: usize) -> usize;
    fn KillTimer(window: Handle, id: usize) -> i32;
    fn PostQuitMessage(exit_code: i32);
    fn PostMessageW(window: Handle, message: u32, wparam: usize, lparam: isize) -> i32;
    fn GetMessageW(message: *mut Message, window: Handle, min: u32, max: u32) -> i32;
    fn GetParent(window: Handle) -> Handle;
    fn PeekMessageW(message: *mut Message, window: Handle, min: u32, max: u32, remove: u32) -> i32;
    fn IsDialogMessageW(window: Handle, message: *mut Message) -> i32;
    fn TranslateMessage(message: *const Message) -> i32;
    fn DispatchMessageW(message: *const Message) -> isize;
    fn MessageBoxW(owner: Handle, text: *const u16, caption: *const u16, style: u32) -> i32;
    fn DestroyIcon(icon: Handle) -> i32;
}

#[link(name = "comctl32")]
unsafe extern "system" {
    fn InitCommonControlsEx(controls: *const CommonControls) -> i32;
    fn SetWindowSubclass(window: Handle, callback: SubclassProc, id: usize, data: usize) -> i32;
    fn RemoveWindowSubclass(window: Handle, callback: SubclassProc, id: usize) -> i32;
    fn DefSubclassProc(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn SHGetFileInfoW(
        path: *const u16,
        attributes: u32,
        info: *mut FileInfo,
        size: u32,
        flags: u32,
    ) -> Handle;
}

#[derive(Clone, Copy, Default)]
struct Controls {
    edit: Handle,
    location: Handle,
    scan: Handle,
    list: Handle,
    status: Handle,
    extension_menu: Handle,
    extension: Handle,
    filter: Handle,
    images: Handle,
    duplicates: Handle,
    back: Handle,
    more: Handle,
    changed: Handle,
    columns: Handle,
    choose: Handle,
    elevate: Handle,
    dismiss: Handle,
}

/// Where the window draws the parts that are not controls.
#[derive(Clone, Copy, Default)]
struct Chrome {
    toolbar: i32,
    path: Rect,
    progress: Option<Rect>,
    tabs: Rect,
    extension: Option<Rect>,
    content: i32,
    status: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Row {
    node: usize,
    depth: usize,
    expanded: bool,
    /// The `[Files - N]` row of a folder that has subfolders too: it groups the folder's files.
    files: bool,
}

/// The files directly in a folder, as one `[Files - N]` row shows them.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct Summary {
    logical: u64,
    allocated: u64,
    partial: bool,
    allocated_partial: bool,
    files: u64,
    newest: u32,
}

#[derive(Default)]
struct View {
    tree: Option<Arc<Tree>>,
    root: PathBuf,
    rows: Vec<Row>,
    sort: Option<(i32, bool)>,
    /// The newest change in each subtree, in minutes since 1601; 0 when no time is known.
    newest: Vec<u32>,
    summaries: RefCell<HashMap<usize, Summary>>,
}

// Size on disk, descending. A new scan starts with this order.
const LARGEST_FIRST: Option<(i32, bool)> = Some((2, true));

/// A row across scans: the file reference, whether it is a `[Files - N]` row, and the path.
type NodeKey = (u64, bool, PathBuf);

struct RefreshLayout {
    serial: u64,
    selected: Option<NodeKey>,
    top: Option<NodeKey>,
    expanded: HashMap<(u64, bool), Vec<PathBuf>>,
}

struct SuspendedView {
    layout: RefreshLayout,
    rows: Vec<Row>,
    sort: Option<(i32, bool)>,
    results: Option<Results>,
    selected: usize,
    top: usize,
}

/// Minutes since 1601 for a time in milliseconds since 1970; 0 for none.
fn minutes(time: Option<i64>) -> u32 {
    time.map_or(0, |time| {
        ((time + 11_644_473_600_000).max(0) / 60_000).clamp(1, i64::from(u32::MAX)) as u32
    })
}

/// The newest change in each subtree. A parent always comes before its children.
fn newest_changes(tree: &Tree) -> Vec<u32> {
    let mut newest: Vec<u32> = tree
        .nodes
        .iter()
        .map(|node| minutes(node.modified()))
        .collect();
    for id in (1..tree.nodes.len()).rev() {
        if let Some(parent) = tree.nodes[id].parent() {
            newest[parent] = newest[parent].max(newest[id]);
        }
    }
    newest
}

impl View {
    #[cfg(test)]
    fn refresh(&mut self, tree: Tree, selected: usize, top: usize) -> (usize, usize) {
        let layout = self.capture_layout(selected, top);
        self.apply_layout(tree, layout)
    }

    fn set_tree(&mut self, tree: Arc<Tree>) {
        self.newest = newest_changes(&tree);
        self.summaries.get_mut().clear();
        self.tree = Some(tree);
    }

    fn capture_layout(&self, selected: usize, top: usize) -> Option<RefreshLayout> {
        let previous = self.tree.as_deref()?;
        let key = |tree: &Tree, row: &Row| {
            (
                tree.nodes[row.node].reference,
                row.files,
                scan::node_path(&self.root, &tree.nodes, row.node),
            )
        };
        let anchor = |index| self.rows.get(index).map(|row| key(previous, row));
        let selected = anchor(selected);
        let top = anchor(top);
        let mut expanded = HashMap::<_, Vec<_>>::new();
        for row in self.rows.iter().filter(|row| row.expanded) {
            let (reference, files, path) = key(previous, row);
            expanded.entry((reference, files)).or_default().push(path);
        }
        Some(RefreshLayout {
            serial: previous.serial,
            selected,
            top,
            expanded,
        })
    }

    fn apply_layout(&mut self, tree: Tree, layout: Option<RefreshLayout>) -> (usize, usize) {
        let Some(RefreshLayout {
            selected,
            top,
            expanded,
            ..
        }) = layout.filter(|layout| layout.serial == tree.serial)
        else {
            self.show(tree, self.root.clone());
            return (0, 0);
        };
        let mut restored = (0, 0);
        self.set_tree(Arc::new(tree));
        let tree = Arc::clone(self.tree.as_ref().expect("tree"));
        let root = self.root.clone();
        self.rebuild_rows(|node, files, index| {
            let reference = tree.nodes[node].reference;
            let same = |entry: &Option<NodeKey>| {
                entry
                    .as_ref()
                    .is_some_and(|entry| entry.0 == reference && entry.1 == files)
            };
            let (matches_selected, matches_top) = (same(&selected), same(&top));
            let candidates = expanded.get(&(reference, files));
            if !matches_selected && !matches_top && candidates.is_none() {
                return false;
            }
            let path = scan::node_path(&root, &tree.nodes, node);
            if matches_selected && selected.as_ref().is_some_and(|entry| entry.2 == path) {
                restored.0 = index;
            }
            if matches_top && top.as_ref().is_some_and(|entry| entry.2 == path) {
                restored.1 = index;
            }
            candidates.is_some_and(|paths| paths.contains(&path))
        });
        restored
    }

    fn show(&mut self, tree: Tree, root: PathBuf) {
        self.rows.clear();
        if !tree.nodes.is_empty() {
            self.rows.push(Row {
                node: 0,
                depth: 0,
                expanded: false,
                files: false,
            });
        }
        self.set_tree(Arc::new(tree));
        self.root = root;
        self.expand(0);
    }

    /// The files directly in `folder`, summed once per tree.
    fn files_summary(&self, tree: &Tree, folder: usize) -> Summary {
        if let Some(summary) = self.summaries.borrow().get(&folder) {
            return *summary;
        }
        let mut summary = Summary::default();
        for &child in &tree.nodes[folder].children {
            let node = &tree.nodes[child];
            if node.directory {
                continue;
            }
            summary.files += 1;
            match node.logical {
                Some(value) => summary.logical += value,
                None => summary.partial = true,
            }
            match node.allocated {
                Some(value) => summary.allocated += value,
                None => summary.allocated_partial = true,
            }
            summary.partial |= node.partial;
            summary.allocated_partial |= node.allocated_partial;
            summary.newest = summary
                .newest
                .max(self.newest.get(child).copied().unwrap_or(0));
        }
        self.summaries.borrow_mut().insert(folder, summary);
        summary
    }

    fn expandable(tree: &Tree, row: &Row) -> bool {
        row.files || !tree.nodes[row.node].children.is_empty()
    }

    /// The rows under a row, in display order. A folder with both subfolders and files lists its
    /// subfolders and one `[Files - N]` row; that row lists the files.
    fn entries(&self, tree: &Tree, node: usize, files: bool) -> Vec<(usize, bool)> {
        let children = &tree.nodes[node].children;
        let is_folder = |child: &&usize| tree.nodes[**child].directory;
        let mut entries: Vec<_> = if files {
            children
                .iter()
                .filter(|child| !is_folder(child))
                .map(|&child| (child, false))
                .collect()
        } else {
            let folders = children.iter().filter(is_folder).count();
            if folders > 0 && folders < children.len() {
                children
                    .iter()
                    .filter(is_folder)
                    .map(|&child| (child, false))
                    .chain(std::iter::once((node, true)))
                    .collect()
            } else {
                children.iter().map(|&child| (child, false)).collect()
            }
        };
        self.order(tree, &mut entries);
        entries
    }

    /// A sortable value of a row for a model column other than the name.
    fn value(&self, tree: &Tree, (node, files): (usize, bool), column: i32) -> Option<u64> {
        if files {
            let summary = self.files_summary(tree, node);
            return Some(match column {
                1 => summary.logical,
                2 | 3 => summary.allocated,
                4 => summary.files,
                6 => u64::from(summary.newest),
                _ => 0,
            });
        }
        let item = &tree.nodes[node];
        match column {
            1 => item.logical,
            // The share of the parent follows the size on disk.
            2 | 3 => item.allocated,
            4 => Some(item.files),
            5 => Some(item.folders),
            6 => Some(u64::from(self.newest.get(node).copied().unwrap_or(0))),
            _ => None,
        }
    }

    fn order(&self, tree: &Tree, entries: &mut [(usize, bool)]) {
        let Some((column, descending)) = self.sort else {
            return;
        };
        let reverse = |order: std::cmp::Ordering| {
            if descending {
                order.reverse()
            } else {
                order
            }
        };
        if column != 0 {
            let mut keyed: Vec<_> = entries
                .iter()
                .map(|&entry| (self.value(tree, entry, column), entry))
                .collect();
            keyed.sort_unstable_by(|a, b| reverse(a.0.cmp(&b.0)).then_with(|| a.1.cmp(&b.1)));
            for (slot, (_, entry)) in entries.iter_mut().zip(keyed) {
                *slot = entry;
            }
            return;
        }
        entries.sort_unstable_by(|&left, &right| {
            // The `[Files - N]` row stays below the folders by name.
            if left.1 != right.1 {
                return left.1.cmp(&right.1);
            }
            let a = &tree.nodes[left.0].name;
            let b = &tree.nodes[right.0].name;
            let order = unsafe {
                CompareStringOrdinal(a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32, 1)
                    .cmp(&2)
            };
            reverse(order).then_with(|| left.cmp(&right))
        });
    }

    fn expand(&mut self, index: usize) -> bool {
        let Some(tree) = self.tree.clone() else {
            return false;
        };
        let Some(row) = self.rows.get(index).copied() else {
            return false;
        };
        if row.expanded || !Self::expandable(&tree, &row) {
            return false;
        }
        let entries = self.entries(&tree, row.node, row.files);
        self.rows[index].expanded = true;
        let depth = row.depth + 1;
        self.rows.splice(
            index + 1..index + 1,
            entries.into_iter().map(|(node, files)| Row {
                node,
                depth,
                expanded: false,
                files,
            }),
        );
        true
    }

    fn sort(&mut self, column: i32) {
        let descending = match self.sort {
            Some((prior, descending)) if prior == column => !descending,
            _ => column != 0,
        };
        self.sort = Some((column, descending));
        self.rebuild();
    }

    /// Restores the rows hidden during a refresh. The sort order may have changed since then,
    /// so this returns the new positions of the given rows.
    fn restore(
        &mut self,
        tree: Arc<Tree>,
        rows: Vec<Row>,
        sort: Option<(i32, bool)>,
        anchors: [usize; 2],
    ) -> [usize; 2] {
        self.set_tree(tree);
        self.rows = rows;
        if self.sort == sort {
            return anchors;
        }
        let keys = anchors.map(|index| self.rows.get(index).map(|row| (row.node, row.files)));
        self.rebuild();
        keys.map(|key| {
            self.rows
                .iter()
                .position(|row| Some((row.node, row.files)) == key)
                .unwrap_or(0)
        })
    }

    fn rebuild(&mut self) {
        if self.tree.is_none() || self.rows.is_empty() {
            return;
        }
        let expanded: HashSet<_> = self
            .rows
            .iter()
            .filter(|row| row.expanded)
            .map(|row| (row.node, row.files))
            .collect();
        self.rebuild_rows(|node, files, _| expanded.contains(&(node, files)));
    }

    fn rebuild_rows(&mut self, mut expanded: impl FnMut(usize, bool, usize) -> bool) {
        let Some(tree) = self.tree.clone() else {
            return;
        };
        let mut rows = Vec::with_capacity(self.rows.len());
        if !tree.nodes.is_empty() {
            let mut pending = vec![(0, false, 0)];
            while let Some((node, files, depth)) = pending.pop() {
                let mut row = Row {
                    node,
                    depth,
                    expanded: false,
                    files,
                };
                // The callback sees every row: it also finds the anchors of a refresh.
                row.expanded = expanded(node, files, rows.len()) && Self::expandable(&tree, &row);
                rows.push(row);
                if row.expanded {
                    pending.extend(
                        self.entries(&tree, node, files)
                            .into_iter()
                            .rev()
                            .map(|(child, files)| (child, files, depth + 1)),
                    );
                }
            }
        }
        self.rows = rows;
    }

    fn collapse(&mut self, index: usize) -> bool {
        let Some(row) = self.rows.get_mut(index) else {
            return false;
        };
        if !row.expanded {
            return false;
        }
        row.expanded = false;
        let depth = row.depth;
        let start = index + 1;
        let end = start
            + self.rows[start..]
                .iter()
                .take_while(|row| row.depth > depth)
                .count();
        self.rows.drain(start..end);
        true
    }

    /// The share of the parent's size on disk for a row; the root has all of it.
    fn fraction(&self, row: &Row) -> Option<f64> {
        let tree = self.tree.as_ref()?;
        let node = &tree.nodes[row.node];
        let (bytes, parent) = if row.files {
            (Some(self.files_summary(tree, row.node).allocated), row.node)
        } else {
            (node.allocated, node.parent().unwrap_or(row.node))
        };
        let total = tree.nodes[parent].allocated?;
        let bytes = bytes?;
        Some(if total == 0 {
            // An empty root still holds all of itself.
            if parent == row.node && !row.files {
                1.
            } else {
                0.
            }
        } else {
            bytes as f64 / total as f64
        })
    }

    fn text(&self, index: usize, column: i32) -> Vec<u16> {
        let Some(row) = self.rows.get(index) else {
            return Vec::new();
        };
        let Some(tree) = &self.tree else {
            return Vec::new();
        };
        let node = &tree.nodes[row.node];
        let summary = row.files.then(|| self.files_summary(tree, row.node));
        let counted = |value: u64, partial: bool| {
            format!("{}{}", if partial { "≥" } else { "" }, format::count(value))
        };
        match column {
            0 => {
                if let Some(summary) = summary {
                    return format!("[Files - {}]", format::count(summary.files))
                        .encode_utf16()
                        .collect();
                }
                let mut label = node.name.to_vec();
                if node.hardlink_alias {
                    label.extend(" (hard link)".encode_utf16());
                }
                return label;
            }
            1 => match summary {
                Some(s) => tree_table::bytes(Some(s.logical), s.partial),
                None => tree_table::bytes(node.logical, node.partial),
            },
            2 => match summary {
                Some(s) => tree_table::bytes(Some(s.allocated), s.allocated_partial),
                None => tree_table::bytes(node.allocated, node.allocated_partial),
            },
            3 => self
                .fraction(row)
                .map_or_else(|| "—".into(), format::percent),
            4 => match summary {
                Some(s) => counted(s.files, s.partial),
                None if node.directory => counted(node.files, node.partial),
                None => String::new(),
            },
            5 => match summary {
                Some(_) => "0".into(),
                None if node.directory => counted(node.folders, node.partial),
                None => String::new(),
            },
            6 => {
                let time = match summary {
                    Some(s) => s.newest,
                    None => self.newest.get(row.node).copied().unwrap_or(0),
                };
                tree_table::local_date(time).unwrap_or_default()
            }
            _ => String::new(),
        }
        .encode_utf16()
        .collect()
    }
}

#[cfg(test)]
mod refresh_tests {
    use super::*;

    fn tree(with_extra: bool) -> Tree {
        let node = |name: &str, parent, directory, reference| {
            let mut node = scan::Node::new(
                name.encode_utf16().collect(),
                parent,
                directory,
                Some(1),
                Some(1),
            );
            node.reference = reference;
            node
        };
        let mut nodes = vec![node("root", None, true, 10)];
        if with_extra {
            nodes.push(node("a.txt", Some(0), false, 90));
            nodes[0].children.push(1);
        }
        let branch = nodes.len();
        nodes[0].children.push(branch);
        nodes.push(node("branch", Some(0), true, 20));
        nodes[branch].children.push(branch + 1);
        nodes.push(node("report.txt", Some(branch), false, 30));
        Tree {
            nodes,
            serial: 1,
            errors: 0,
            skipped: 0,
        }
    }

    #[test]
    fn refresh_restores_sorted_expansion_and_anchors_after_row_ids_change() {
        let mut view = View::default();
        view.show(tree(false), PathBuf::from(r"D:\fixture"));
        view.sort(0);
        assert!(view.expand(1));
        // The new file joins a `[Files - 1]` row below the folder.
        assert_eq!(view.refresh(tree(true), 2, 1), (2, 1));
        assert_eq!(view.sort, Some((0, false)));
        assert!(view.rows[1].expanded);
        assert_eq!(
            view.tree.as_ref().unwrap().nodes[view.rows[2].node].reference,
            30
        );
        assert!(view.rows[3].files);
    }

    #[test]
    fn share_of_parent_follows_the_size_on_disk() {
        let mut tree = tree(true);
        for (node, logical, allocated) in [
            (0, Some(1000), Some(400)),
            (1, Some(900), Some(100)),
            (2, Some(100), Some(300)),
            (3, Some(100), None),
        ] {
            tree.nodes[node].logical = logical;
            tree.nodes[node].allocated = allocated;
        }
        let mut view = View {
            sort: Some((3, true)),
            ..View::default()
        };
        view.show(tree, PathBuf::from(r"D:\fixture"));
        assert!(view.expand(1));
        let shares: Vec<_> = (0..4)
            .map(|index| String::from_utf16(&view.text(index, 3)).unwrap())
            .collect();
        assert_eq!(shares, ["100.0 %", "75.0 %", "—", "25.0 %"]);
        let name = |view: &View, index| String::from_utf16(&view.text(index, 0)).unwrap();
        // The root mixes a file and a folder, so its file is grouped; `branch` has files only.
        assert_eq!(name(&view, 3), "[Files - 1]");
        assert_eq!(name(&view, 2), "report.txt");
        assert!(view.rows[3].files && !view.rows[2].files);
        let tree = view.tree.clone().unwrap();
        assert_eq!(view.entries(&tree, 0, false), [(2, false), (0, true)]);
        view.sort = Some((1, true));
        assert_eq!(view.entries(&tree, 0, false), [(0, true), (2, false)]);
    }

    #[test]
    fn stopped_refresh_applies_a_sort_order_chosen_meanwhile() {
        let mut folders = tree(true);
        folders.nodes[1].directory = true;
        let mut view = View::default();
        view.show(folders, PathBuf::from(r"D:\fixture"));
        view.sort(0);
        assert!(view.expand(2));
        let nodes = |view: &View| view.rows.iter().map(|row| row.node).collect::<Vec<_>>();
        assert_eq!(nodes(&view), [0, 1, 2, 3]);
        for (clicks, expected, anchors) in [(0, [0, 1, 2, 3], [3, 1]), (1, [0, 2, 3, 1], [2, 3])] {
            let (tree, rows, sort) = (
                view.tree.take().unwrap(),
                std::mem::take(&mut view.rows),
                view.sort,
            );
            for _ in 0..clicks {
                view.sort(0);
            }
            assert_eq!(view.restore(tree, rows, sort, [3, 1]), anchors);
            assert_eq!(nodes(&view), expected);
        }
    }

    #[test]
    fn refresh_does_not_select_a_replacement_with_the_same_name() {
        let mut view = View::default();
        view.show(tree(false), PathBuf::from(r"D:\fixture"));
        assert!(view.expand(1));
        let mut replacement = tree(false);
        replacement.nodes[2].reference = 40;
        assert_eq!(view.refresh(replacement, 2, 1), (0, 1));
        assert!(view.rows[1].expanded);
    }
}

fn size_text(value: Option<u64>, partial: bool) -> String {
    let Some(value) = value else {
        return String::from("—");
    };
    let digits = value.to_string();
    let mut formatted = String::new();
    if partial {
        formatted.push('≥');
    }
    for (index, digit) in digits.bytes().enumerate() {
        if index != 0 && (digits.len() - index) % 3 == 0 {
            formatted.push(',');
        }
        formatted.push(char::from(digit));
    }
    formatted
}

struct ScanResult {
    backup: Option<packed::PackedTree>,
    restored: Option<Arc<Tree>>,
    packed_bytes: usize,
    tree: Result<Tree, String>,
    seconds: f64,
}

struct ScanJob {
    suspended: Option<SuspendedView>,
    cancel: Arc<AtomicBool>,
    result: mpsc::Receiver<ScanResult>,
    started: Instant,
    root: PathBuf,
    previous_notice: Option<&'static str>,
    last_tick: Cell<Option<u64>>,
}

enum SearchMode {
    Extension(String),
    Images,
    Duplicates,
}

struct Results {
    action: usize,
    rows: Vec<usize>,
    duplicates: Option<Arc<search::DuplicateSearch>>,
    ends: Vec<usize>,
    status: String,
}

impl Results {
    fn from_duplicates(search: search::DuplicateSearch) -> Self {
        let mut total = 0;
        let ends = search
            .groups
            .iter()
            .map(|group| {
                total += group.files.len();
                total
            })
            .collect();
        let mut status = format!(
            "{} duplicate groups · {total} files · {} skipped",
            search.groups.len(),
            search.skipped.other + search.skipped.wof
        );
        if search.skipped.wof != 0 {
            status.push_str(&format!(" ({} WOF)", search.skipped.wof));
        }
        Self {
            action: ID_DUPLICATES,
            rows: Vec::new(),
            duplicates: Some(Arc::new(search)),
            ends,
            status,
        }
    }

    fn count(&self) -> usize {
        self.ends.last().copied().unwrap_or(self.rows.len())
    }

    fn row(&self, index: usize) -> Option<(usize, Option<usize>)> {
        if let Some(result) = &self.duplicates {
            let group = self.ends.partition_point(|&end| end <= index);
            let start = if group == 0 { 0 } else { self.ends[group - 1] };
            return Some((
                *result.groups.get(group)?.files.get(index - start)?,
                Some(group),
            ));
        }
        Some((*self.rows.get(index)?, None))
    }
}

struct SearchJob {
    result: mpsc::Receiver<Result<Results, String>>,
    cancel: Arc<AtomicBool>,
    started: Instant,
    phase: &'static str,
}

struct ShellJobs {
    root: PathBuf,
    count: usize,
}

struct App {
    window: Cell<Handle>,
    instance: Handle,
    controls: Cell<Controls>,
    view: RefCell<View>,
    job: RefCell<Option<ScanJob>>,
    search_job: RefCell<Option<SearchJob>>,
    folder_dialog: RefCell<Option<crate::shell::Browse>>,
    results: RefCell<Option<Results>>,
    changed_window: Cell<Handle>,
    scan_status: RefCell<String>,
    refresh_notice: Cell<Option<&'static str>>,
    scan_generation: Cell<usize>,
    shell_jobs: RefCell<HashMap<usize, ShellJobs>>,
    tree_selection: Cell<usize>,
    tree_top: Cell<usize>,
    dark: Cell<bool>,
    input_brush: Cell<Handle>,
    chrome: Cell<Chrome>,
    style: style::Style,
    extension_choice: Cell<Option<toolbar::ExtensionChoice>>,
    table: tree_table::Table,
    images_initialized: Cell<bool>,
    icons: RefCell<HashMap<Option<Vec<u16>>, i32>>,
    reader: &'static str,
    initial_path: Option<PathBuf>,
    elevated: bool,
    start: start::Start,
    /// Choose folder scans the folder it picks; the Open menu only fills in the path.
    scan_chosen: Cell<bool>,
    benchmark: Option<Events>,
}

impl Drop for App {
    fn drop(&mut self) {
        unsafe { DeleteObject(self.input_brush.get()) };
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Free and total bytes of the volume that holds `path`.
fn volume_space(path: &Path) -> Option<(u64, u64)> {
    let text = path.to_str()?;
    let root = text.get(..3).filter(|root| root.ends_with(":\\"))?;
    let (mut available, mut total, mut free) = (0, 0, 0);
    // The root is a null-terminated drive path.
    (unsafe { GetDiskFreeSpaceExW(wide(root).as_ptr(), &mut available, &mut total, &mut free) }
        != 0)
        .then_some((free, total))
}

fn path_wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

unsafe fn window_text(window: Handle) -> Vec<u16> {
    unsafe {
        let mut buffer = vec![0; GetWindowTextLengthW(window) as usize + 1];
        let size = GetWindowTextW(window, buffer.as_mut_ptr(), buffer.len() as i32);
        buffer.truncate(size as usize);
        buffer
    }
}

unsafe fn send(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize {
    unsafe { SendMessageW(window, message, wparam, lparam) }
}

unsafe fn apply_system_theme(window: Handle, list: Handle, header: Handle, dark: i32) {
    unsafe {
        let dwm = LoadLibraryExW(wide("dwmapi.dll").as_ptr(), 0, 0x800);
        if dwm != 0 {
            let proc = GetProcAddress(dwm, b"DwmSetWindowAttribute\0".as_ptr());
            if !proc.is_null() {
                let set_attribute: unsafe extern "system" fn(Handle, u32, *const i32, u32) -> i32 =
                    std::mem::transmute(proc);
                if set_attribute(window, 20, &dark, 4) < 0 {
                    set_attribute(window, 19, &dark, 4);
                }
            }
            FreeLibrary(dwm);
        }
        let themes = LoadLibraryExW(wide("uxtheme.dll").as_ptr(), 0, 0x800);
        if themes != 0 {
            let proc = GetProcAddress(themes, b"SetWindowTheme\0".as_ptr());
            if !proc.is_null() {
                let set_theme: unsafe extern "system" fn(Handle, *const u16, *const u16) -> i32 =
                    std::mem::transmute(proc);
                let theme = wide("DarkMode_Explorer");
                let theme = if dark != 0 {
                    theme.as_ptr()
                } else {
                    ptr::null()
                };
                set_theme(list, theme, ptr::null());
                set_theme(header, theme, ptr::null());
            }
            FreeLibrary(themes);
        }
    }
}

// Move every control in one step without copying its pixels. A copy can hold pixels of a
// neighbor or text centered for the old size, and no later paint would replace them.
unsafe fn place_controls(placements: &[Placement]) {
    unsafe {
        let mut batch = BeginDeferWindowPos(placements.len() as i32);
        for &(control, [x, y, width, height]) in placements {
            if batch == 0 {
                break;
            }
            // SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS
            batch = DeferWindowPos(batch, control, 0, x, y, width, height, 0x0114);
        }
        if batch == 0 || EndDeferWindowPos(batch) == 0 {
            for &(control, [x, y, width, height]) in placements {
                MoveWindow(control, x, y, width, height, 1);
                InvalidateRect(control, ptr::null(), 1);
            }
        }
    }
}

impl App {
    unsafe fn show_popup(&self, menu: Handle, button: Handle) -> i32 {
        let mut rect = std::mem::zeroed();
        GetClientRect(button, &mut rect);
        let mut point = Point {
            x: 0,
            y: rect.bottom,
        };
        ClientToScreen(button, &mut point);
        let choice = TrackPopupMenu(
            menu,
            0x102,
            point.x,
            point.y,
            0,
            self.window.get(),
            ptr::null(),
        );
        DestroyMenu(menu);
        if choice == 0 {
            // Windows leaves the click that closed the menu in the queue. On the same button
            // it would open the menu again. WM_LBUTTONDOWN..WM_LBUTTONDBLCLK, PM_REMOVE
            let mut click: Message = std::mem::zeroed();
            PeekMessageW(&mut click, button, 0x0201, 0x0203, 1);
        }
        choice
    }

    unsafe fn control(
        &self,
        class: &str,
        text: &str,
        style: u32,
        ex_style: u32,
        id: usize,
    ) -> Handle {
        unsafe {
            let control = CreateWindowExW(
                ex_style,
                wide(class).as_ptr(),
                wide(text).as_ptr(),
                style | WS_VISIBLE | WS_CHILD | WS_CLIPSIBLINGS,
                0,
                0,
                0,
                0,
                self.window.get(),
                id as Handle,
                self.instance,
                ptr::null(),
            );
            send(control, WM_SETFONT, self.font() as usize, 1);
            control
        }
    }

    unsafe fn create_controls(&self) -> bool {
        unsafe {
            let edit = |id| self.control("Edit", "", WS_TABSTOP | 0x0080, 0, id);
            let controls = Controls {
                location: self.button("Open", ID_LOCATION),
                edit: edit(ID_PATH),
                scan: self.button("Scan", ID_SCAN),
                more: self.button("Settings", ID_MORE),
                back: self.button("Files", ID_BACK),
                images: self.button("Images", ID_IMAGES),
                duplicates: self.button("Duplicates", ID_DUPLICATES),
                extension_menu: self.button("Extension ▾", ID_EXTENSION_MENU),
                extension: edit(ID_EXTENSION),
                filter: self.button("Find", ID_FILTER),
                columns: self.button("Columns ▾", ID_COLUMNS),
                changed: self.button("Changed files", ID_CHANGED),
                list: self.control(
                    "SysListView32",
                    "File tree and search results",
                    WS_TABSTOP | 0x104d, // LVS_OWNERDATA | LVS_SHAREIMAGELISTS | report + single selection
                    0,
                    ID_TREE,
                ),
                status: self.control("Static", "", 0x00004000, 0, ID_STATUS),
                choose: self.button("Choose folder…", ID_CHOOSE),
                elevate: self.button("Restart as administrator", ID_ELEVATE),
                dismiss: self.button("Dismiss", ID_DISMISS),
            };
            if [
                controls.edit,
                controls.location,
                controls.scan,
                controls.list,
                controls.status,
                controls.extension_menu,
                controls.extension,
                controls.images,
                controls.duplicates,
                controls.back,
                controls.more,
                controls.changed,
                controls.columns,
                controls.choose,
                controls.elevate,
                controls.dismiss,
            ]
            .contains(&0)
            {
                return false;
            }
            self.controls.set(controls);
            SetWindowSubclass(
                controls.status,
                style::status_proc,
                1,
                self as *const App as usize,
            );
            ShowWindow(controls.extension, 0);
            for control in [controls.choose, controls.elevate, controls.dismiss] {
                ShowWindow(control, 0);
            }
            if let Some(path) = &self.initial_path {
                SetWindowTextW(controls.edit, path_wide(path).as_ptr());
            }
            for edit in [controls.edit, controls.extension] {
                SetWindowSubclass(edit, style::edit_proc, 1, self as *const App as usize);
                send(edit, 0x00d3, 3, 0); // EM_SETMARGINS: no inner margins
            }
            send(controls.list, 0x2005, 1, 0);
            send(controls.list, LVM_FIRST + 54, 0, 0x14420);
            // list_proc times the row tips, so the control shows them without a delay of its own.
            let tips = send(controls.list, LVM_FIRST + 78, 0, 0); // LVM_GETTOOLTIPS
            send(tips, 0x0403, 3, 0); // TTM_SETDELAYTIME, TTDT_INITIAL
            send(tips, 0x0401, 0, 0); // TTM_ACTIVATE
            SetWindowSubclass(tips, tree_table::tip_proc, 1, 0);
            SetWindowSubclass(
                controls.list,
                tree_table::list_proc,
                1,
                self as *const App as usize,
            );
            self.row_height();
            self.update_columns();
            let header = send(controls.list, LVM_FIRST + 31, 0, 0);
            if header != 0 {
                SetWindowSubclass(header, header_proc, 1, self as *const App as usize);
            }
            self.apply_theme();
            self.update_actions();
            self.status(&self.ready_status());
            self.layout();
            true
        }
    }

    fn ready_status(&self) -> String {
        if self.elevated {
            format!("Ready · {}", self.reader_label().to_lowercase())
        } else {
            "Ready · scanning needs administrator rights".to_owned()
        }
    }

    unsafe fn button(&self, title: &str, id: usize) -> Handle {
        unsafe {
            let button = self.control("Button", title, WS_TABSTOP | 0x000b, 0, id);
            SetWindowSubclass(button, style::button_proc, 1, self as *const App as usize);
            button
        }
    }

    unsafe fn layout(&self) {
        unsafe {
            let window = self.window.get();
            let controls = self.controls.get();
            if controls.list == 0 {
                return;
            }
            let mut size: Rect = std::mem::zeroed();
            GetClientRect(window, &mut size);
            let width = size.right;
            let height = size.bottom;
            let mut placements = Vec::with_capacity(20);
            let top = self.toolbar(width, &mut placements);
            let status = self.px(25);
            let bottom = (height - status).max(top);
            placements.push((controls.list, [0, top, width, bottom - top]));
            placements.push((controls.status, [0, bottom, width, status]));
            self.place_start(width, &mut placements);
            let mut chrome = self.chrome.get();
            chrome.status = bottom;
            self.chrome.set(chrome);
            place_controls(&placements);
            if let Some(results) = self.results.borrow().as_ref() {
                let numeric = if results.duplicates.is_some() {
                    547
                } else {
                    280
                };
                let name = (width - self.px(numeric + 18)).max(self.px(160));
                send(controls.list, LVM_FIRST + 30, 0, name as isize);
            }
            InvalidateRect(window, ptr::null(), 0);
        }
    }

    /// Paints the bars and boxes behind the controls, double buffered.
    unsafe fn paint_window(&self, dc: Handle) {
        unsafe {
            let window = self.window.get();
            let mut client: Rect = std::mem::zeroed();
            GetClientRect(window, &mut client);
            let (width, height) = (client.right.max(1), client.bottom.max(1));
            let memory = CreateCompatibleDC(dc);
            let bitmap = CreateCompatibleBitmap(dc, width, height);
            let old = SelectObject(memory, bitmap);
            let colors = self.palette();
            let chrome = self.chrome.get();
            paint::fill(memory, &client, colors.window);
            let toolbar = Rect {
                bottom: chrome.toolbar,
                ..client
            };
            paint::fill(memory, &toolbar, colors.bar);
            paint::fill(
                memory,
                &Rect {
                    bottom: 1,
                    ..client
                },
                colors.bar_line,
            );
            paint::fill(memory, &chrome.tabs, colors.bar);
            paint::fill(
                memory,
                &Rect {
                    top: chrome.tabs.bottom,
                    bottom: chrome.tabs.bottom + 1,
                    ..client
                },
                colors.bar_line,
            );
            let radius = self.px(4);
            paint::rounded(
                memory,
                &chrome.path,
                radius,
                colors.input,
                colors.input_line,
            );
            if let Some(area) = chrome.extension {
                paint::rounded(memory, &area, radius, colors.input, colors.input_line);
            }
            if let Some(progress) = chrome.progress {
                self.paint_progress(memory, &progress);
            }
            self.paint_content(memory, &client);
            BitBlt(dc, 0, 0, width, height, memory, 0, 0, 0x00cc0020);
            SelectObject(memory, old);
            DeleteObject(bitmap);
            DeleteDC(memory);
        }
    }

    /// The scan reports no fraction done, so the line shows an indeterminate segment that
    /// sweeps across once every 1.6 seconds.
    unsafe fn paint_progress(&self, dc: Handle, area: &Rect) {
        let colors = self.palette();
        let elapsed = self
            .job
            .borrow()
            .as_ref()
            .map_or(0., |job| job.started.elapsed().as_secs_f64());
        let width = area.right - area.left;
        let segment = width / 4;
        let phase = elapsed % 1.6 / 1.6;
        let left = area.left - segment + ((width + segment) as f64 * phase) as i32;
        unsafe {
            paint::fill(dc, area, colors.progress_track);
            paint::fill(
                dc,
                &Rect {
                    left: left.max(area.left),
                    right: (left + segment).min(area.right),
                    ..*area
                },
                colors.accent,
            );
        }
    }

    unsafe fn paint_content(&self, dc: Handle, client: &Rect) {
        unsafe { self.paint_start(dc, client) };
    }

    unsafe fn toggle_theme(&self) {
        unsafe {
            self.dark.set(!self.dark.get());
            self.apply_theme();
        }
    }

    /// The status bar while a scan runs: phase, elapsed time and the scanned location.
    unsafe fn scan_progress(&self, elapsed: f64, stopping: bool) {
        let (root, phase) = match self.job.borrow().as_ref() {
            Some(job) => (
                job.root.clone(),
                if stopping { "Stopping" } else { "Scanning" },
            ),
            None => return,
        };
        unsafe {
            self.status(&format!(
                "{phase} · {} · {}\t{}",
                format::clock(elapsed as u64),
                root.display(),
                self.reader_label()
            ));
            if let Some(progress) = self.chrome.get().progress {
                InvalidateRect(self.window.get(), &progress, 0);
            }
        }
    }

    /// The window title names the scanned location.
    unsafe fn set_title(&self, path: Option<&Path>, scanning: bool) {
        let title = match path {
            Some(path) if scanning => format!("FileHarbor — scanning {}", path.display()),
            Some(path) => format!("FileHarbor — {}", path.display()),
            None => "FileHarbor".to_owned(),
        };
        unsafe { SetWindowTextW(self.window.get(), wide(&title).as_ptr()) };
    }

    fn reader_label(&self) -> &'static str {
        if self.reader == "raw" {
            "Fast scan (raw reader)"
        } else {
            "Fast scan"
        }
    }

    unsafe fn apply_theme(&self) {
        unsafe {
            let controls = self.controls.get();
            let dark = i32::from(self.dark.get());
            let window = self.window.get();
            let header = send(controls.list, LVM_FIRST + 31, 0, 0);
            apply_system_theme(window, controls.list, header, dark);
            let old = self
                .input_brush
                .replace(CreateSolidBrush(self.palette().input));
            DeleteObject(old);
            self.color_list(controls.list);
            self.theme_changed_window();
            self.update_icon();
            // RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_FRAME
            RedrawWindow(window, ptr::null(), 0, 0x0485);
        }
    }

    unsafe fn color_list(&self, list: Handle) {
        unsafe {
            let colors = self.palette();
            send(list, LVM_FIRST + 1, 0, colors.window as isize);
            send(list, LVM_FIRST + 36, 0, colors.text as isize);
            send(list, LVM_FIRST + 38, 0, colors.window as isize);
        }
    }

    /// Loads the title bar and taskbar icons in the sizes of the current DPI.
    unsafe fn update_icon(&self) {
        unsafe {
            let window = self.window.get();
            let dpi = self.px(96) as u32;
            // ICON_SMALL with SM_CXSMICON and SM_CYSMICON, ICON_BIG with SM_CXICON and SM_CYICON.
            for (kind, width, height) in [(0, 49, 50), (1, 11, 12)] {
                let icon = LoadImageW(
                    self.instance,
                    APP_ICON,
                    1, // IMAGE_ICON
                    GetSystemMetricsForDpi(width, dpi),
                    GetSystemMetricsForDpi(height, dpi),
                    0,
                );
                if icon != 0 {
                    let old = send(window, 0x0080, kind, icon); // WM_SETICON
                    if old != 0 {
                        DestroyIcon(old);
                    }
                }
            }
        }
    }

    unsafe fn status(&self, message: &str) {
        let text = match self.refresh_notice.get() {
            Some(notice) if !message.is_empty() => format!("{notice} · {message}"),
            Some(notice) => notice.to_owned(),
            None => message.to_owned(),
        };
        unsafe {
            SetWindowTextW(self.controls.get().status, wide(&text).as_ptr());
        }
    }

    unsafe fn path(&self) -> PathBuf {
        unsafe {
            PathBuf::from(std::ffi::OsString::from_wide(&window_text(
                self.controls.get().edit,
            )))
        }
    }

    unsafe fn browse(&self) {
        unsafe {
            if self.scan_cancellation().is_some() || self.folder_dialog.borrow().is_some() {
                return;
            }
            let window = self.window.get();
            if SetTimer(window, BROWSE_TIMER, 40, 0) == 0 {
                self.status("Could not start the folder dialog timer.");
                return;
            }
            match crate::shell::Browse::start(window, &self.path()) {
                Ok(dialog) => {
                    self.folder_dialog.replace(Some(dialog));
                    self.update_actions();
                }
                Err(error) => {
                    KillTimer(window, BROWSE_TIMER);
                    self.status(&error);
                }
            }
        }
    }

    unsafe fn poll_browse(&self) {
        let result = {
            let mut pending = self.folder_dialog.borrow_mut();
            let Some(dialog) = pending.as_mut() else {
                return;
            };
            match dialog.poll() {
                Ok(Poll::Pending) => return,
                Ok(Poll::Ready(path)) => Ok(path),
                Err(error) => Err(error),
            }
        };
        self.folder_dialog.replace(None);
        unsafe {
            KillTimer(self.window.get(), BROWSE_TIMER);
            let controls = self.controls.get();
            match result {
                Ok(Some(path)) => {
                    SetWindowTextW(controls.edit, path_wide(&path).as_ptr());
                    if self.scan_chosen.replace(false) {
                        self.update_actions();
                        self.start();
                        return;
                    }
                }
                Ok(None) => {}
                Err(error) => self.status(&error),
            }
            self.update_actions();
            SetFocus(controls.location);
        }
    }

    unsafe fn start(&self) {
        unsafe {
            if self.job.borrow().is_some()
                || self.search_job.borrow().is_some()
                || self.folder_dialog.borrow().is_some()
            {
                return;
            }
            let root = self.path();
            if root.as_os_str().is_empty() {
                self.status("Enter a path or use Select location first.");
                return;
            }
            let reader = if self.reader == "raw" {
                Reader::Raw
            } else {
                Reader::Ioctl
            };
            let started = Instant::now();
            if let Some(benchmark) = &self.benchmark {
                if let Err(error) = benchmark.emit("scan_started") {
                    self.finish_benchmark(Err(&error.to_string()));
                    return;
                }
            }
            let root = match compatibility::scan_location(&root) {
                Ok(root) => root,
                Err(error) => {
                    self.status(&error);
                    self.finish_benchmark(Err(&error));
                    return;
                }
            };
            if self.benchmark.is_none() {
                match crate::shell::current_process_elevated() {
                    Ok(true) => {}
                    Ok(false) => {
                        self.offer_elevated_scan(&root);
                        return;
                    }
                    Err(error) => {
                        eprintln!("Could not check administrator permissions: {error}");
                        self.status("Could not check administrator permissions. Restart FileHarbor and try again.");
                        return;
                    }
                }
            }
            let cancel = Arc::new(AtomicBool::new(false));
            let worker_cancel = Arc::clone(&cancel);
            let (send_result, result) = mpsc::channel();
            if SetTimer(self.window.get(), TIMER, 30, 0) == 0 {
                self.status("The scan could not start. Restart FileHarbor and try again.");
                self.finish_benchmark(Err("Could not start the scan timer."));
                return;
            }
            let benchmark = self.benchmark.clone();
            let reader_name = self.reader;
            let worker_root = root.clone();
            let previous = {
                let view = self.view.borrow();
                (view.root == root).then(|| view.tree.clone()).flatten()
            };
            let refresh = previous.is_some();
            let controls = self.controls.get();
            let current_selected = self.selected().unwrap_or(0);
            let current_top = send(controls.list, LVM_FIRST + 39, 0, 0).max(0) as usize;
            let refresh_layout = if refresh {
                let (selected, top) = if self.results.borrow().is_none() {
                    (current_selected, current_top)
                } else {
                    (self.tree_selection.get(), self.tree_top.get())
                };
                self.view.borrow().capture_layout(selected, top)
            } else {
                None
            };
            let worker = std::thread::Builder::new()
                .name("FileHarbor MFT".into())
                .spawn(move || {
                    let mut backup = match previous {
                        Some(tree) => match packed::PackedTree::pack(&tree) {
                            Ok(snapshot) => Some(snapshot),
                            Err(error) => {
                                let _ = send_result.send(ScanResult {
                                    backup: None,
                                    restored: Some(tree),
                                    packed_bytes: 0,
                                    tree: Err(format!(
                                        "Could not allocate a Refresh snapshot: {error}"
                                    )),
                                    seconds: started.elapsed().as_secs_f64(),
                                });
                                return;
                            }
                        },
                        None => None,
                    };
                    let packed_bytes = backup.as_ref().map_or(0, packed::PackedTree::bytes);
                    let worker_started = Instant::now();
                    let tree = match benchmark {
                        Some(events) => scan::scan_measured(&worker_root, reader, &worker_cancel)
                            .and_then(|(tree, stages)| {
                                events
                                    .model_ready(
                                        &tree,
                                        reader_name,
                                        stages,
                                        worker_started.elapsed(),
                                    )
                                    .map_err(|error| error.to_string())?;
                                Ok(tree)
                            }),
                        None => scan::scan(&worker_root, reader, &worker_cancel),
                    };
                    let (tree, restored) = if tree.is_err() || worker_cancel.load(Ordering::Relaxed)
                    {
                        let error = tree.err().unwrap_or_else(|| "Scan stopped".to_owned());
                        (
                            Err(error),
                            backup.take().map(|packed| Arc::new(packed.unpack())),
                        )
                    } else {
                        (tree, None)
                    };
                    let _ = send_result.send(ScanResult {
                        backup,
                        restored,
                        packed_bytes,
                        tree,
                        seconds: started.elapsed().as_secs_f64(),
                    });
                });
            if let Err(error) = worker {
                KillTimer(self.window.get(), TIMER);
                eprintln!("Could not start the scan: {error}");
                self.status("The scan could not start. Close other apps and try again.");
                self.finish_benchmark(Err(&error.to_string()));
                return;
            }
            let suspended = refresh_layout.map(|layout| {
                let mut view = self.view.borrow_mut();
                view.tree.take();
                SuspendedView {
                    layout,
                    rows: std::mem::take(&mut view.rows),
                    sort: view.sort,
                    results: self.results.replace(None),
                    selected: current_selected,
                    top: current_top,
                }
            });
            self.job.replace(Some(ScanJob {
                suspended,
                cancel,
                result,
                started,
                root,
                previous_notice: self.refresh_notice.take().filter(|_| refresh),
                last_tick: Cell::new(Some(0)),
            }));
            self.scan_generation
                .set(self.scan_generation.get().wrapping_add(1));
            self.close_changed_window();
            if !refresh {
                self.view.replace(View {
                    sort: LARGEST_FIRST,
                    ..View::default()
                });
                self.results.replace(None);
            }
            self.update_columns();
            self.update_rows();
            self.set_title(
                Some(&self.job.borrow().as_ref().expect("scan job").root),
                true,
            );
            self.scan_progress(0.0, false);
            self.update_actions();
            self.layout();
            SetFocus(controls.scan);
        }
    }

    unsafe fn offer_elevated_scan(&self, root: &Path) {
        let window = self.window.get();
        let message = wide("Scanning an NTFS volume requires administrator permissions. Restart FileHarbor as administrator and scan the selected location?");
        let title = wide("Administrator permissions required");
        unsafe {
            // MB_YESNO | MB_ICONINFORMATION | MB_DEFBUTTON2, with IDYES as the only approval.
            if MessageBoxW(window, message.as_ptr(), title.as_ptr(), 0x124) != 6 {
                self.status("Scan cancelled. Administrator permissions are required.");
                return;
            }
            match crate::shell::restart_scan_as_administrator(window, Some(root), self.reader) {
                Ok(true) => {
                    PostMessageW(window, WM_CLOSE, 0, 0);
                }
                Ok(false) => {
                    self.status("Scan cancelled. Administrator permissions were not granted.")
                }
                Err(error) => {
                    eprintln!("Could not restart as administrator: {error}");
                    self.status("Could not restart with administrator rights. Open FileHarbor as administrator and try again.");
                }
            }
        }
    }

    unsafe fn stop(&self) {
        if let Some(job) = self.job.borrow().as_ref() {
            job.cancel.store(true, Ordering::Relaxed);
            job.last_tick.set(None);
        }
        if let Some(job) = self.search_job.borrow().as_ref() {
            job.cancel.store(true, Ordering::Relaxed);
        }
        unsafe { self.update_scan_button() };
    }

    unsafe fn poll(&self) {
        let (result, cancelled) = {
            let job = self.job.borrow();
            let Some(job) = job.as_ref() else { return };
            let result = match job.result.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => {
                    let elapsed = job.started.elapsed().as_secs_f64();
                    let tick = Some((elapsed * 10.0) as u64);
                    if job.last_tick.replace(tick) != tick {
                        let stopping = job.cancel.load(Ordering::Relaxed);
                        unsafe { self.scan_progress(elapsed, stopping) };
                    }
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => ScanResult {
                    backup: None,
                    restored: None,
                    packed_bytes: 0,
                    tree: Err("Scan worker exited unexpectedly.".into()),
                    seconds: job.started.elapsed().as_secs_f64(),
                },
            };
            (result, job.cancel.load(Ordering::Relaxed))
        };
        let mut job = self.job.replace(None).expect("active scan");
        let controls = self.controls.get();
        unsafe {
            KillTimer(self.window.get(), TIMER);

            let mut summary = format!("{} · {:.1} s", self.reader_label(), result.seconds);
            if result.packed_bytes != 0 && std::env::var_os("FILEHARBOR_REFRESH_METRICS").is_some()
            {
                summary.push_str(&format!(" · packed {} bytes", result.packed_bytes));
            }
            self.layout();
            let mut outcome = result.tree;
            if cancelled || outcome.is_err() {
                if let Some(suspended) = job.suspended.take() {
                    if cancelled {
                        outcome = Err("Scan stopped".to_owned());
                    }
                    let restored = result
                        .restored
                        .or_else(|| result.backup.map(|packed| Arc::new(packed.unpack())));
                    if let Some(tree) = restored {
                        let in_tree = suspended.results.is_none();
                        let anchors = if in_tree {
                            [suspended.selected, suspended.top]
                        } else {
                            [self.tree_selection.get(), self.tree_top.get()]
                        };
                        let [selected, top] = self.view.borrow_mut().restore(
                            tree,
                            suspended.rows,
                            suspended.sort,
                            anchors,
                        );
                        self.tree_selection.set(selected);
                        self.tree_top.set(top);
                        self.results.replace(suspended.results);
                        self.update_columns();
                        self.update_rows();
                        if in_tree {
                            self.select_row(selected);
                            self.restore_top_row(top);
                        } else {
                            self.select_row(suspended.selected);
                            self.restore_top_row(suspended.top);
                        }
                    }
                }
            } else {
                drop(result.backup);
            }
            if (cancelled || outcome.is_err()) && self.refresh_notice.get().is_none() {
                self.refresh_notice.set(job.previous_notice);
            }
            if cancelled {
                let previous = self.view.borrow().tree.is_some();
                self.set_title(previous.then_some(self.view.borrow().root.as_path()), false);
                self.status(&format!("Stopped\t{summary}"));
                self.update_actions();
                SetFocus(controls.scan);
                self.finish_benchmark(Err("Scan stopped"));
                return;
            }
            match outcome {
                Ok(tree) => {
                    let (files, folders) = tree
                        .nodes
                        .first()
                        .map_or((0, 0), |node| (node.files, node.folders));
                    let (errors, skipped) = (tree.errors, tree.skipped);
                    let root = job.root.clone();
                    self.results.replace(None);
                    let (selected, top) = if let Some(suspended) = job.suspended.take() {
                        self.view
                            .borrow_mut()
                            .apply_layout(tree, Some(suspended.layout))
                    } else {
                        self.view.borrow_mut().show(tree, job.root);
                        (0, 0)
                    };
                    self.tree_selection.set(selected);
                    self.tree_top.set(top);
                    self.update_columns();
                    self.update_rows();
                    self.select_row(selected);
                    self.restore_top_row(top);
                    let mut status = match volume_space(&root) {
                        Some((free, total)) => format!(
                            "Free {} of {} · ",
                            format::short_size(free),
                            format::short_size(total)
                        ),
                        None => String::new(),
                    };
                    status.push_str(&format!(
                        "{} files · {} folders · {} excluded",
                        format::count(files),
                        format::count(folders),
                        format::count(skipped as u64)
                    ));
                    if errors != 0 {
                        status.push_str(&format!(" · {} errors", format::count(errors as u64)));
                    }
                    status.push('\t');
                    status.push_str(&summary);
                    self.set_title(Some(&root), false);
                    self.status(&status);
                    self.scan_status.replace(status);
                    if self.benchmark.is_none() {
                        let size = self.view.borrow().tree.as_ref().and_then(|tree| {
                            let root = tree.nodes.first()?;
                            root.allocated.or(root.logical)
                        });
                        self.remember_scan(&root, size.unwrap_or(0));
                    }
                    self.update_actions();
                    SetFocus(controls.list);
                    if self.benchmark.is_some() {
                        UpdateWindow(controls.list);
                        UpdateWindow(controls.status);
                        self.finish_benchmark(Ok(()));
                    }
                }
                Err(error) => {
                    let message = compatibility::scan_error_message(&error);
                    eprintln!("{error}");
                    let previous = self.view.borrow().tree.is_some();
                    self.set_title(previous.then_some(self.view.borrow().root.as_path()), false);
                    self.status(&format!("{message}\t{summary}"));
                    self.update_actions();
                    SetFocus(controls.edit);
                    self.finish_benchmark(Err(&error));
                }
            }
        }
    }

    fn finish_benchmark(&self, result: Result<(), &str>) {
        if let Some(benchmark) = &self.benchmark {
            let _ = match result {
                Ok(()) => benchmark.emit("ui_ready"),
                Err(error) => benchmark.failure(error),
            };
            unsafe {
                PostMessageW(self.window.get(), 0x0010, 0, 0);
            } // WM_CLOSE
        }
    }

    fn row_count(&self) -> usize {
        self.results
            .borrow()
            .as_ref()
            .map_or_else(|| self.view.borrow().rows.len(), Results::count)
    }

    fn node_id(&self, index: usize) -> Option<usize> {
        if let Some(results) = self.results.borrow().as_ref() {
            return results.row(index).map(|row| row.0);
        }
        // A `[Files - N]` row is no item of its own: shell actions don't apply to it.
        self.view
            .borrow()
            .rows
            .get(index)
            .filter(|row| !row.files)
            .map(|row| row.node)
    }

    fn text(&self, index: usize, column: i32) -> Vec<u16> {
        let view = self.view.borrow();
        let results = self.results.borrow();
        let Some(results) = results.as_ref() else {
            return view.text(index, self.model_column(column as usize).unwrap_or(-1));
        };
        let (Some((id, group)), Some(tree)) = (results.row(index), view.tree.as_ref()) else {
            return Vec::new();
        };
        let node = &tree.nodes[id];
        match column {
            0 => {
                return scan::node_path(&view.root, &tree.nodes, id)
                    .as_os_str()
                    .encode_wide()
                    .collect()
            }
            1 => group
                .and_then(|n| results.duplicates.as_ref()?.groups.get(n))
                .map_or_else(
                    || tree_table::bytes(node.logical, node.partial),
                    |g| tree_table::bytes(Some(g.size), false),
                ),
            2 => match &results.duplicates {
                Some(result) => tree_table::bytes(result.allocated(id), false),
                None => tree_table::bytes(node.allocated, node.allocated_partial),
            },
            3 => group.map(|n| (n + 1).to_string()).unwrap_or_default(),
            4 => group
                .and_then(|n| results.duplicates.as_ref()?.groups.get(n))
                .map(|g| g.copies.to_string())
                .unwrap_or_default(),
            5 => group
                .and_then(|n| results.duplicates.as_ref()?.groups.get(n))
                .map(|g| tree_table::bytes(g.allocated, g.allocated_partial))
                .unwrap_or_default(),
            _ => String::new(),
        }
        .encode_utf16()
        .collect()
    }

    unsafe fn selected(&self) -> Option<usize> {
        let index = unsafe { send(self.controls.get().list, LVM_FIRST + 12, usize::MAX, 2) };
        usize::try_from(index).ok()
    }

    unsafe fn update_actions(&self) {
        unsafe {
            let controls = self.controls.get();
            let busy = self.job.borrow().is_some() || self.search_job.borrow().is_some();
            let in_tree = self.results.borrow().is_none();
            let available = !busy && self.folder_dialog.borrow().is_none();
            self.update_scan_button();
            for control in [controls.location, controls.edit] {
                EnableWindow(control, i32::from(available));
            }
            let has_tree = self.view.borrow().tree.is_some();
            let can_search = available && has_tree;
            // The filters apply to a scanned tree, so the start screen hides them.
            let custom = self.extension_choice.get() == Some(toolbar::ExtensionChoice::Custom);
            for (control, shown) in [
                (controls.extension_menu, has_tree),
                (controls.extension, has_tree && custom),
                (controls.filter, has_tree),
                (controls.columns, has_tree),
            ] {
                ShowWindow(control, if shown { 8 } else { 0 });
            }
            for control in [
                controls.extension_menu,
                controls.extension,
                controls.images,
                controls.duplicates,
            ] {
                EnableWindow(control, i32::from(can_search));
            }
            EnableWindow(
                controls.filter,
                i32::from(can_search && self.extension_choice.get().is_some()),
            );
            EnableWindow(controls.back, i32::from(available && !in_tree));
            let changed = self.changed_count();
            if changed != 0 {
                SetWindowTextW(
                    controls.changed,
                    wide(&format!("Changed files ({changed})")).as_ptr(),
                );
            }
            ShowWindow(controls.changed, if changed == 0 { 0 } else { 8 });
            EnableWindow(controls.changed, i32::from(available && changed != 0));
        }
    }

    unsafe fn search(&self, mode: SearchMode) {
        unsafe {
            if self.job.borrow().is_some() || self.search_job.borrow().is_some() {
                return;
            }
            let index = if self.results.borrow().is_some() {
                self.tree_selection.get()
            } else {
                self.selected().unwrap_or(0)
            };
            let (tree, root, folder) = {
                let view = self.view.borrow();
                let Some(tree) = view.tree.as_ref() else {
                    return;
                };
                let id = view.rows.get(index).map_or(0, |row| row.node);
                let node = &tree.nodes[id];
                (
                    Arc::clone(tree),
                    view.root.clone(),
                    if node.directory {
                        id
                    } else {
                        node.parent().unwrap_or(0)
                    },
                )
            };
            if self.start_search("Searching the selected folder", move |cancelled| {
                let filter = match &mode {
                    SearchMode::Duplicates => {
                        return search::find_duplicates(&tree, &root, folder, cancelled)
                            .map(Results::from_duplicates);
                    }
                    SearchMode::Extension(extension) => Filter::Extension(extension),
                    SearchMode::Images => Filter::Images,
                };
                search::filter(&tree, folder, filter, cancelled).map(|rows| Results {
                    action: if matches!(mode, SearchMode::Images) {
                        ID_IMAGES
                    } else {
                        ID_FILTER
                    },
                    status: format!("{} matching files", rows.len()),
                    rows,
                    duplicates: None,
                    ends: Vec::new(),
                })
            }) {
                self.tree_selection.set(index);
                if self.results.borrow().is_none() {
                    let list = self.controls.get().list;
                    self.tree_top
                        .set(send(list, LVM_FIRST + 39, 0, 0).max(0) as usize);
                }
            }
        }
    }

    unsafe fn recheck_changed(&self) {
        let previous = self
            .results
            .borrow()
            .as_ref()
            .and_then(|results| results.duplicates.clone());
        let Some(previous) = previous.filter(|previous| !previous.changed.is_empty()) else {
            return;
        };
        if self.job.borrow().is_some()
            || self.search_job.borrow().is_some()
            || self.folder_dialog.borrow().is_some()
        {
            return;
        }
        let (tree, root) = {
            let view = self.view.borrow();
            let Some(tree) = view.tree.clone() else {
                return;
            };
            (tree, view.root.clone())
        };
        unsafe {
            if self.start_search("Rechecking changed files", move |cancelled| {
                search::recheck_duplicates(&tree, &root, &previous, cancelled)
                    .map(Results::from_duplicates)
            }) {
                self.close_changed_window();
                SetFocus(self.controls.get().scan);
            }
        }
    }

    unsafe fn start_search(
        &self,
        phase: &'static str,
        search: impl FnOnce(&AtomicBool) -> Result<Results, String> + Send + 'static,
    ) -> bool {
        unsafe {
            let cancel = Arc::new(AtomicBool::new(false));
            let worker_cancel = Arc::clone(&cancel);
            let (send_result, result) = mpsc::channel();
            let started = Instant::now();
            if SetTimer(self.window.get(), SEARCH_TIMER, 80, 0) == 0 {
                self.status("Could not start the search timer.");
                return false;
            }
            let worker = std::thread::Builder::new()
                .name("FileHarbor search".into())
                .spawn(move || {
                    let _ = send_result.send(search(&worker_cancel));
                });
            if let Err(error) = worker {
                KillTimer(self.window.get(), SEARCH_TIMER);
                self.status(&format!("Could not start search: {error}"));
                return false;
            }
            self.search_job.replace(Some(SearchJob {
                result,
                cancel,
                started,
                phase,
            }));
            let controls = self.controls.get();
            self.update_actions();
            SetFocus(controls.scan);
            self.status(&format!("{phase} · 0.0 s"));
            true
        }
    }

    unsafe fn poll_search(&self) {
        unsafe {
            let (received, cancelled, elapsed) = {
                let job = self.search_job.borrow();
                let Some(job) = job.as_ref() else { return };
                let cancelled = job.cancel.load(Ordering::Relaxed);
                let elapsed = job.started.elapsed().as_secs_f64();
                let received = match job.result.try_recv() {
                    Ok(result) => result,
                    Err(mpsc::TryRecvError::Empty) => {
                        let phase = if cancelled {
                            "Stopping search"
                        } else {
                            job.phase
                        };
                        self.status(&format!("{phase} · {elapsed:.1} s"));
                        return;
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        Err("Search worker exited unexpectedly.".into())
                    }
                };
                (received, cancelled, elapsed)
            };
            self.search_job.replace(None);
            KillTimer(self.window.get(), SEARCH_TIMER);
            let controls = self.controls.get();
            if cancelled {
                self.status("Search stopped.");
            } else {
                match received {
                    Ok(results) => {
                        self.status(&format!("{} · {elapsed:.1} s", results.status));
                        self.close_changed_window();
                        self.results.replace(Some(results));
                        self.update_columns();
                        self.update_rows();
                        self.select_row(0);
                    }
                    Err(error) => self.status(&error),
                }
            }
            self.update_actions();
            SetFocus(controls.list);
        }
    }

    unsafe fn back_to_tree(&self) {
        unsafe {
            if self.search_job.borrow().is_some() {
                return;
            }
            self.close_changed_window();
            if self.results.replace(None).is_none() {
                return;
            }
            self.update_columns();
            self.update_rows();
            self.select_row(self.tree_selection.get());
            self.restore_top_row(self.tree_top.get());
            InvalidateRect(self.controls.get().list, ptr::null(), 1);
            self.update_actions();
            self.status(&self.scan_status.borrow());
            SetFocus(self.controls.get().list);
        }
    }

    unsafe fn update_rows(&self) {
        let count = self.row_count();
        let list = self.controls.get().list;
        unsafe {
            if count > 0 && !self.images_initialized.replace(true) {
                let mut info: FileInfo = std::mem::zeroed();
                let images = SHGetFileInfoW(
                    wide("folder").as_ptr(),
                    0x10,
                    &mut info,
                    size_of::<FileInfo>() as u32,
                    0x4011,
                );
                if images != 0 {
                    self.icons.borrow_mut().insert(None, info.index);
                    self.set_images(images);
                }
            }
            send(list, LVM_FIRST + 47, count, 2);
            if count > 0 {
                send(list, LVM_FIRST + 21, 0, count as isize - 1);
            }
        }
    }

    unsafe fn select_row(&self, index: usize) {
        if index >= self.row_count() {
            return;
        }
        let mut item = ListItem {
            mask: 8,
            item: index as i32,
            subitem: 0,
            state: 3,
            state_mask: 3,
            text: ptr::null_mut(),
            text_capacity: 0,
            image: 0,
            param: 0,
            indent: 0,
        };
        let list = self.controls.get().list;
        unsafe {
            item.state = 0;
            send(
                list,
                LVM_FIRST + 43,
                usize::MAX,
                &item as *const ListItem as isize,
            );
            item.state = 3;
            send(
                list,
                LVM_FIRST + 43,
                index,
                &item as *const ListItem as isize,
            );
            send(list, LVM_FIRST + 19, index, 0);
        }
    }

    unsafe fn restore_top_row(&self, index: usize) {
        let list = self.controls.get().list;
        let top = send(list, LVM_FIRST + 39, 0, 0);
        let mut row: Rect = std::mem::zeroed();
        if send(
            list,
            LVM_FIRST + 14,
            top as usize,
            &mut row as *mut Rect as isize,
        ) != 0
        {
            let delta = (index as isize - top).saturating_mul((row.bottom - row.top) as isize);
            send(
                list,
                LVM_FIRST + 20,
                0,
                delta.clamp(i32::MIN as isize, i32::MAX as isize),
            );
        }
    }

    unsafe fn toggle(&self, index: usize) -> bool {
        let changed = {
            let mut view = self.view.borrow_mut();
            view.collapse(index) || view.expand(index)
        };
        if changed {
            unsafe {
                self.update_rows();
                self.select_row(index);
            }
        }
        changed
    }

    unsafe fn tree_key(&self, key: u16) {
        unsafe {
            let Some(index) = self.selected() else { return };
            if key == 0x0d {
                self.activate(index);
                return;
            }
            if self.results.borrow().is_some() {
                return;
            }
            let next = {
                let mut view = self.view.borrow_mut();
                let Some(row) = view.rows.get(index) else {
                    return;
                };
                let depth = row.depth;
                let expanded = row.expanded;
                if key == 0x27 && expanded {
                    Some(index + 1)
                } else if key == 0x25 && !expanded {
                    view.rows[..index].iter().rposition(|row| row.depth < depth)
                } else {
                    if key == 0x27 {
                        view.expand(index);
                    } else {
                        view.collapse(index);
                    }
                    None
                }
            };
            if let Some(next) = next {
                self.select_row(next);
            } else {
                self.update_rows();
                self.select_row(index);
            }
        }
    }

    unsafe fn activate(&self, index: usize) {
        unsafe {
            let in_tree = self.results.borrow().is_none();
            if !in_tree || !self.toggle(index) {
                self.shell_action(index, None, false);
            }
        }
    }

    unsafe fn shell_action(&self, index: usize, context: Option<Point>, reveal: bool) {
        unsafe {
            if self.job.borrow().is_some() {
                return;
            }
            let Some(id) = self.node_id(index) else {
                return;
            };
            let (path, snapshot) = {
                let view = self.view.borrow();
                let Some(tree) = view.tree.as_ref() else {
                    return;
                };
                if tree.nodes[id].wof {
                    drop(view);
                    self.status("WOF files are included for size reporting only.");
                    return;
                }
                (
                    scan::node_path(&view.root, &tree.nodes, id),
                    (tree.serial, tree.nodes[id].reference),
                )
            };
            let window = self.window.get();
            let result = if let Some(mut point) = context {
                if ClientToScreen(self.controls.get().list, &mut point) == 0 {
                    return;
                }
                let generation = self.scan_generation.get();
                let result = crate::shell::context_menu(
                    window, &path, point.x, point.y, snapshot, generation,
                );
                if result.is_ok() {
                    self.shell_jobs
                        .borrow_mut()
                        .entry(generation)
                        .or_insert_with(|| ShellJobs {
                            root: self.view.borrow().root.clone(),
                            count: 0,
                        })
                        .count += 1;
                }
                result
            } else if reveal {
                crate::shell::reveal(window, &path, snapshot)
            } else {
                crate::shell::open(window, &path, snapshot)
            };
            if let Err(error) = result {
                MessageBoxW(
                    window,
                    wide(&error).as_ptr(),
                    wide("FileHarbor").as_ptr(),
                    0x10,
                );
            }
        }
    }

    unsafe fn shell_completed(&self, generation: usize, code: isize) {
        let job = self.job.borrow();
        let view = self.view.borrow();
        let root = job.as_ref().map_or(&view.root, |job| &job.root);
        let mut jobs = self.shell_jobs.borrow_mut();
        let Some(pending) = jobs.get_mut(&generation) else {
            return;
        };
        let same_root = pending.root == *root;
        pending.count -= 1;
        if pending.count == 0 {
            jobs.remove(&generation);
        }
        let notice = match code {
            code if code == isize::from(crate::shell::CHANGED_EXIT) => {
                "Files changed. Refresh to verify the current tree."
            }
            code if code == isize::from(crate::shell::CUT_EXIT) => {
                "Refresh after pasting the cut item."
            }
            _ => return,
        };
        if !same_root {
            return;
        }
        let refresh_now = code == isize::from(crate::shell::CHANGED_EXIT)
            && generation == self.scan_generation.get()
            && job.is_none()
            && self.search_job.borrow().is_none()
            && self.folder_dialog.borrow().is_none()
            && scan::normalize_root(&self.path()).ok().as_ref() == Some(root);
        drop(view);
        drop(job);
        drop(jobs);
        unsafe {
            if refresh_now {
                self.start();
            } else {
                self.refresh_notice.set(Some(notice));
                self.status("");
            }
        }
    }

    unsafe fn keyboard_menu(&self) {
        unsafe {
            let Some(index) = self.selected() else { return };
            let mut rect = Rect {
                left: 2,
                top: 0,
                right: 0,
                bottom: 0,
            };
            let list = self.controls.get().list;
            send(list, LVM_FIRST + 19, index, 0);
            if send(list, LVM_FIRST + 14, index, &mut rect as *mut Rect as isize) != 0 {
                let mut client = Rect {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 0,
                };
                GetClientRect(list, &mut client);
                let x = rect.left.max(client.left)
                    + (rect.right.min(client.right) - rect.left.max(client.left)).max(0) / 2;
                self.shell_action(
                    index,
                    Some(Point {
                        x,
                        y: (rect.top + rect.bottom) / 2,
                    }),
                    false,
                );
            }
        }
    }

    fn icon(&self, id: usize) -> i32 {
        let view = self.view.borrow();
        let Some(tree) = view.tree.as_ref() else {
            return -1;
        };
        let node = &tree.nodes[id];
        let key = if node.directory {
            None
        } else {
            let extension = node
                .name
                .iter()
                .rposition(|&unit| unit == b'.' as u16)
                .filter(|&start| start > 0)
                .map_or(&[][..], |start| &node.name[start..]);
            Some(
                extension
                    .iter()
                    .map(|&unit| {
                        if (b'A' as u16..=b'Z' as u16).contains(&unit) {
                            unit + 32
                        } else {
                            unit
                        }
                    })
                    .collect::<Vec<_>>(),
            )
        };
        let mut icons = self.icons.borrow_mut();
        *icons.entry(key.clone()).or_insert_with(|| unsafe {
            let mut sample = wide(if node.directory { "folder" } else { "file" });
            let attributes = if let Some(extension) = key {
                sample.pop();
                sample.extend(extension);
                sample.push(0);
                0x80
            } else {
                0x10
            };
            let mut info: FileInfo = std::mem::zeroed();
            if SHGetFileInfoW(
                sample.as_ptr(),
                attributes,
                &mut info,
                size_of::<FileInfo>() as u32,
                0x4011,
            ) != 0
            {
                info.index
            } else {
                -1
            }
        })
    }

    unsafe fn notify(&self, data: isize) {
        unsafe {
            let notification = &*(data as *const Notification);
            if notification.window != self.controls.get().list {
                return;
            }
            match notification.code {
                -158 => self.tip(data),
                -2 => {
                    let click = &*(data as *const ListActivate);
                    if click.item >= 0 && self.arrow_hit(click.item as usize, click.point.x) {
                        self.toggle(click.item as usize);
                    }
                }
                -177 => {
                    let info = &mut *(data as *mut DisplayInfo);
                    let item = &mut info.item;
                    if item.mask & 1 != 0
                        && item.item >= 0
                        && !item.text.is_null()
                        && item.text_capacity > 0
                    {
                        let text = self.text(item.item as usize, item.subitem);
                        let output =
                            std::slice::from_raw_parts_mut(item.text, item.text_capacity as usize);
                        let mut len = 0;
                        for unit in text.into_iter().take(output.len() - 1) {
                            output[len] = unit;
                            len += 1;
                        }
                        output[len] = 0;
                    }
                    if item.mask & 2 != 0 && item.item >= 0 {
                        item.image = self
                            .node_id(item.item as usize)
                            .map_or(-1, |id| self.icon(id));
                    }
                }
                -3 => {
                    let activate = &*(data as *const ListActivate);
                    if activate.item >= 0
                        && !self.arrow_hit(activate.item as usize, activate.point.x)
                    {
                        self.activate(activate.item as usize);
                    }
                }
                -5 => {
                    let clicked = &*(data as *const ListActivate);
                    if clicked.item >= 0 {
                        self.shell_action(
                            clicked.item as usize,
                            Some(Point {
                                x: clicked.point.x,
                                y: clicked.point.y,
                            }),
                            false,
                        );
                    }
                }
                -108 => {
                    let clicked = &*(data as *const ListActivate);
                    if (0..=6).contains(&clicked.subitem) && self.results.borrow().is_none() {
                        let selected_id = self.selected().and_then(|index| self.node_id(index));
                        let Some(model) = self.model_column(clicked.subitem as usize) else {
                            return;
                        };
                        self.view.borrow_mut().sort(model);
                        self.update_columns();
                        self.update_rows();
                        let index = self
                            .view
                            .borrow()
                            .rows
                            .iter()
                            .position(|row| Some(row.node) == selected_id);
                        if let Some(index) = index {
                            self.select_row(index);
                        }
                    }
                }
                -101 | -115 => {
                    // LVN_ODSTATECHANGED can span many virtual rows.
                    let index = if notification.code == -101 {
                        (*(data as *const ListActivate)).item
                    } else {
                        -1
                    };
                    self.redraw_selection(index);
                    self.update_actions();
                }
                _ => {}
            }
        }
    }
}

#[repr(C)]
struct HeaderLayout {
    area: *mut Rect,
    position: *mut WindowPosition,
}

#[repr(C)]
struct WindowPosition {
    window: Handle,
    after: Handle,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    flags: u32,
}

unsafe fn paint_header(app: &App, header: Handle, dc: Handle) {
    unsafe {
        let colors = app.palette();
        let mut bounds: Rect = std::mem::zeroed();
        GetClientRect(header, &mut bounds);
        paint::fill(dc, &bounds, colors.header);
        let font = SelectObject(dc, app.font());
        let list = GetParent(header);
        let tree = app.results.borrow().is_none() && list == app.controls.get().list;
        let sort = app.view.borrow().sort;
        let count = send(header, 0x1200, 0, 0).max(0) as usize; // HDM_GETITEMCOUNT
        for index in 0..count {
            let mut rect: Rect = std::mem::zeroed();
            if send(header, 0x1207, index, &mut rect as *mut Rect as isize) == 0
                || rect.right - rect.left < app.px(4)
            {
                continue;
            }
            let mut text = [0_u16; 64];
            let mut column = ListColumn {
                mask: 4,
                format: 0,
                width: 0,
                text: text.as_mut_ptr(),
                text_capacity: text.len() as i32,
                subitem: 0,
            };
            if send(
                list,
                LVM_FIRST + 95,
                index,
                &mut column as *mut ListColumn as isize,
            ) == 0
            {
                continue;
            }
            paint::fill(
                dc,
                &Rect {
                    left: rect.right - 1,
                    ..rect
                },
                colors.header_line,
            );
            let length = text.iter().position(|&unit| unit == 0).unwrap_or(0);
            let mut label = text[..length].to_vec();
            let model = if tree { app.model_column(index) } else { None };
            let sorted = model.is_some() && sort.map(|(column, _)| column) == model;
            if sorted {
                let arrow = if sort.is_some_and(|(_, descending)| descending) {
                    " ↓"
                } else {
                    " ↑"
                };
                label.extend(arrow.encode_utf16());
            }
            let align = if index == 0 {
                0
            } else {
                tree_table::alignment(model)
            };
            rect.left += if index == 0 { app.px(10) } else { app.px(6) };
            rect.right -= app.px(6);
            let color = if sorted {
                colors.header_sorted
            } else {
                colors.header_text
            };
            paint::text(dc, &label, &rect, color, 0x8824 | align);
        }
        bounds.top = bounds.bottom - 1;
        paint::fill(dc, &bounds, colors.header_line);
        SelectObject(dc, font);
    }
}

unsafe extern "system" fn header_proc(
    window: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
    id: usize,
    data: usize,
) -> isize {
    unsafe {
        let app = &*(data as *const App);
        if message == 0x0082 {
            RemoveWindowSubclass(window, header_proc, id);
        } else {
            match message {
                // HDM_LAYOUT: a 28 px header, as in TreeSize.
                0x1205 if lparam != 0 => {
                    let result = DefSubclassProc(window, message, wparam, lparam);
                    let layout = &*(lparam as *const HeaderLayout);
                    let height = app.px(28);
                    (*layout.position).height = height;
                    (*layout.area).top = (*layout.position).y + height;
                    return result;
                }
                0x0014 => return 1, // WM_ERASEBKGND
                0x000f => {
                    let mut paint: Paint = std::mem::zeroed();
                    let dc = BeginPaint(window, &mut paint);
                    if dc != 0 {
                        paint_header(app, window, dc);
                        EndPaint(window, &paint);
                    }
                    return 0;
                }
                0x0318 => {
                    paint_header(app, window, wparam as Handle);
                    return 0;
                }
                _ => {}
            }
        }
        DefSubclassProc(window, message, wparam, lparam)
    }
}

unsafe extern "system" fn window_proc(
    window: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    unsafe {
        if message == WM_NCCREATE {
            let params = &*(lparam as *const CreateParams);
            let app = &*(params.data as *const App);
            app.window.set(window);
            SetWindowLongPtrW(window, GWLP_USERDATA, params.data as isize);
        }
        let app = GetWindowLongPtrW(window, GWLP_USERDATA) as *const App;
        if let Some(app) = app.as_ref() {
            match message {
                WM_CREATE => return if app.create_controls() { 0 } else { -1 },
                WM_SIZE => {
                    app.layout();
                    // Paint before the next frame, which would show the moved controls unpainted.
                    // RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW
                    RedrawWindow(window, ptr::null(), 0, 0x0185);
                }
                0x007b if wparam as Handle == app.controls.get().list && lparam == -1 => {
                    app.keyboard_menu();
                    return 0;
                }
                0x02e0 if lparam != 0 => {
                    // WM_DPICHANGED
                    app.change_dpi((wparam & 0xffff) as i32, &*(lparam as *const Rect));
                    app.dpi_changed();
                    return 0;
                }
                0x0014 => return 1, // WM_ERASEBKGND: WM_PAINT covers every pixel.
                // WM_MOUSEMOVE, WM_MOUSELEAVE and WM_LBUTTONUP over the start screen.
                0x0200 => app.start_mouse_move(lparam as i16 as i32, (lparam >> 16) as i16 as i32),
                0x02a3 => app.start_mouse_leave(),
                0x0202 => app.start_click(lparam as i16 as i32, (lparam >> 16) as i16 as i32),
                0x0201 => app.click_path_box(lparam as i16 as i32, (lparam >> 16) as i16 as i32),
                // WM_SETCURSOR in the client area.
                0x0020 if wparam as Handle == window && lparam & 0xffff == 1 => {
                    let mut point = Point { x: 0, y: 0 };
                    GetCursorPos(&mut point);
                    ScreenToClient(window, &mut point);
                    if !app.start_cursor(point.x, point.y) {
                        return DefWindowProcW(window, message, wparam, lparam);
                    }
                    return 1;
                }
                0x0219 => {
                    // WM_DEVICECHANGE: a drive came or went.
                    app.refresh_drives();
                    return 1;
                }
                0x000f => {
                    let mut paint: Paint = std::mem::zeroed();
                    let dc = BeginPaint(window, &mut paint);
                    if dc != 0 {
                        app.paint_window(dc);
                        EndPaint(window, &paint);
                    }
                }
                0x0024 => {
                    // MINMAXINFO stores the minimum track size as its fourth POINT.
                    let minimum = &mut *(lparam as *mut Point).add(3);
                    minimum.x = app.px(640);
                    minimum.y = app.px(300);
                }
                0x002b if lparam != 0 => {
                    app.draw_button(&mut *(lparam as *mut DrawItem));
                    return 1;
                }
                // WM_CTLCOLOREDIT, and WM_CTLCOLORSTATIC for a disabled edit.
                0x0133 | 0x0138 => {
                    let colors = app.palette();
                    SetTextColor(wparam as Handle, colors.input_text);
                    SetBkColor(wparam as Handle, colors.input);
                    return app.input_brush.get();
                }
                WM_TIMER if wparam == TIMER => app.poll(),
                WM_TIMER if wparam == SEARCH_TIMER => app.poll_search(),
                WM_TIMER if wparam == BROWSE_TIMER => app.poll_browse(),
                crate::shell::COMPLETED_MESSAGE => app.shell_completed(wparam, lparam),
                WM_NOTIFY if lparam != 0 => {
                    let note = &*(lparam as *const Notification);
                    if note.window == app.controls.get().list && note.code == -12 {
                        return app.draw_rows(lparam);
                    }
                    app.notify(lparam)
                }
                WM_COMMAND => match wparam & 0xffff {
                    ID_PATH if wparam >> 16 == 0x300 => {
                        app.fit_edit_fonts();
                        app.update_scan_button();
                    }
                    // The hint covers the whole field, so repaint it all after each change.
                    ID_EXTENSION if wparam >> 16 == 0x300 => {
                        app.fit_edit_fonts();
                        InvalidateRect(app.controls.get().extension, ptr::null(), 1);
                    }
                    ID_LOCATION => app.location_menu(),
                    ID_SCAN if wparam >> 16 == 0 => app.scan_button(),
                    ID_THEME => app.toggle_theme(),
                    ID_EXTENSION_MENU => app.extension_menu(),
                    ID_FILTER => app.find_extension(),
                    ID_IMAGES => app.search(SearchMode::Images),
                    ID_DUPLICATES => app.search(SearchMode::Duplicates),
                    ID_COLUMNS => app.columns_menu(),
                    ID_BACK => app.back_to_tree(),
                    ID_CHANGED => app.open_changed_window(),
                    ID_MORE => app.more_menu(),
                    ID_CHOOSE => {
                        app.scan_chosen.set(true);
                        app.browse();
                        if app.folder_dialog.borrow().is_none() {
                            app.scan_chosen.set(false);
                        }
                    }
                    ID_ELEVATE => app.restart_elevated(),
                    ID_DISMISS => app.dismiss_banner(),
                    _ => {}
                },
                WM_DESTROY => {
                    app.close_changed_window();
                    app.folder_dialog.replace(None);
                    if let Some(job) = app.job.borrow().as_ref() {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                    if let Some(job) = app.search_job.borrow().as_ref() {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                    PostQuitMessage(0);
                }
                _ => return DefWindowProcW(window, message, wparam, lparam),
            }
            return 0;
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}

pub fn show_error(message: &str) {
    unsafe {
        MessageBoxW(0, wide(message).as_ptr(), wide("FileHarbor").as_ptr(), 0x10);
    }
}

pub(crate) fn dispatch_pending_messages() {
    unsafe {
        let mut message: Message = std::mem::zeroed();
        while PeekMessageW(&mut message, 0, 0, 0, 1) != 0 {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

pub fn attach_error_console() {
    unsafe {
        if matches!(GetStdHandle((-12_i32) as u32), 0 | -1) {
            AttachConsole(u32::MAX);
        }
    }
}

pub fn run(root: Option<PathBuf>, reader: Reader, benchmark: Option<Events>) -> Result<(), String> {
    unsafe {
        let style = style::Style::new();
        let controls = CommonControls {
            size: size_of::<CommonControls>() as u32,
            classes: 1,
        };
        if InitCommonControlsEx(&controls) == 0 {
            return Err(String::from(
                "Could not initialize Windows common controls.",
            ));
        }
        let instance = GetModuleHandleW(ptr::null());
        let name = wide("FileHarborRustNative");
        let class = WindowClass {
            style: 0,
            procedure: Some(window_proc),
            class_extra: 0,
            window_extra: 0,
            instance,
            icon: LoadIconW(instance, APP_ICON),
            cursor: LoadCursorW(0, 32512 as *const u16),
            background: 16,
            menu: ptr::null(),
            class: name.as_ptr(),
        };
        if RegisterClassW(&class) == 0 {
            return Err(format!(
                "Could not register the FileHarbor window: {}",
                std::io::Error::last_os_error()
            ));
        }
        if !changed::register(instance) {
            return Err(format!(
                "Could not register the changed files window: {}",
                std::io::Error::last_os_error()
            ));
        }
        let auto_scan = root.is_some();
        let app = Box::new(App {
            window: Cell::new(0),
            instance,
            controls: Cell::new(Controls::default()),
            view: RefCell::new(View {
                sort: LARGEST_FIRST,
                ..View::default()
            }),
            job: RefCell::new(None),
            search_job: RefCell::new(None),
            folder_dialog: RefCell::new(None),
            results: RefCell::new(None),
            changed_window: Cell::new(0),
            scan_status: RefCell::new(String::new()),
            refresh_notice: Cell::new(None),
            scan_generation: Cell::new(0),
            shell_jobs: RefCell::new(HashMap::new()),
            tree_selection: Cell::new(0),
            tree_top: Cell::new(0),
            dark: Cell::new(true),
            input_brush: Cell::new(CreateSolidBrush(theme::DARK.input)),
            chrome: Cell::new(Chrome::default()),
            style,
            extension_choice: Cell::new(None),
            table: Default::default(),
            images_initialized: Cell::new(false),
            icons: RefCell::new(HashMap::new()),
            reader: crate::reader_name(&reader),
            elevated: crate::shell::current_process_elevated().unwrap_or(false),
            initial_path: root,
            benchmark,
            start: Default::default(),
            scan_chosen: Cell::new(false),
        });
        app.load_start();
        let window = CreateWindowExW(
            0,
            name.as_ptr(),
            wide("FileHarbor").as_ptr(),
            0x00cf0000 | WS_CLIPCHILDREN, // WS_OVERLAPPEDWINDOW
            i32::MIN,
            i32::MIN,
            app.px(1180),
            app.px(760),
            0,
            0,
            instance,
            &*app as *const App as *const c_void,
        );
        if window == 0 {
            return Err(format!(
                "Could not open FileHarbor: {}",
                std::io::Error::last_os_error()
            ));
        }
        ShowWindow(window, 5);
        UpdateWindow(window);
        SetFocus(app.controls.get().edit);
        if let Some(benchmark) = &app.benchmark {
            benchmark
                .emit("window_ready")
                .map_err(|error| error.to_string())?;
        }
        if auto_scan {
            app.start();
        }
        let mut message: Message = std::mem::zeroed();
        loop {
            match GetMessageW(&mut message, 0, 0, 0) {
                -1 => {
                    return Err(format!(
                        "Windows message loop failed: {}",
                        std::io::Error::last_os_error()
                    ))
                }
                0 => return Ok(()),
                _ => {}
            }
            if app.dispatch_changed_message(&mut message) {
                continue;
            }
            let controls = app.controls.get();
            if message.window == controls.list
                && matches!(message.message, WM_KEYDOWN | 0x0101 | 0x0104 | 0x0105)
                && (message.wparam == 0x5d || message.wparam == 0x79 && GetKeyState(0x10) < 0)
            {
                if matches!(message.message, WM_KEYDOWN | 0x0104) && message.lparam & (1 << 30) == 0
                {
                    app.keyboard_menu();
                }
                continue;
            }
            if message.message == WM_KEYDOWN {
                match message.wparam {
                    0x74 => {
                        app.start();
                        continue;
                    }
                    0x1b => {
                        app.stop();
                        continue;
                    }
                    0x0d if message.window == controls.edit => {
                        app.start();
                        continue;
                    }
                    0x0d if message.window == controls.extension => {
                        app.find_extension();
                        continue;
                    }
                    0x0d if message.window == controls.list => {
                        app.tree_key(0x0d);
                        continue;
                    }
                    0x25 | 0x27
                        if message.window == controls.list && app.results.borrow().is_none() =>
                    {
                        app.tree_key(message.wparam as u16);
                        continue;
                    }
                    _ => {}
                }
            }
            if IsDialogMessageW(window, &mut message) == 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}
