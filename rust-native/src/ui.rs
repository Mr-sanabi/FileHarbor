mod changed;

use crate::benchmark::Events;
use crate::scan::{self, Reader, Tree};
use crate::search::{self, Filter};
use std::borrow::Cow;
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
const WS_EX_CLIENTEDGE: u32 = 0x00000200;
const LVM_FIRST: u32 = 0x1000;
const ID_BROWSE: usize = 101;
const ID_SCAN: usize = 102;
const ID_STOP: usize = 103;
const ID_PATH: usize = 104;
const ID_TREE: usize = 105;
const ID_STATUS: usize = 106;
const ID_THEME: usize = 107;
const ID_EXTENSION: usize = 108;
const ID_FILTER: usize = 109;
const ID_IMAGES: usize = 110;
const ID_DUPLICATES: usize = 111;
const ID_BACK: usize = 112;
const ID_REVEAL: usize = 113;
const ID_CHANGED: usize = 114;
const TIMER: usize = 1;
const SEARCH_TIMER: usize = 2;
const BROWSE_TIMER: usize = 3;
const DARK_SURFACE: u32 = 0x242424;
const DARK_BACKGROUND: u32 = 0x1b1b1b;
const DARK_TEXT: u32 = 0xf0f0f0;

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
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

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> Handle;
    fn GetStdHandle(which: u32) -> Handle;
    fn AttachConsole(process: u32) -> i32;
    fn LoadLibraryExW(filename: *const u16, file: Handle, flags: u32) -> Handle;
    fn FreeLibrary(module: Handle) -> i32;
    fn GetProcAddress(module: Handle, name: *const u8) -> *const c_void;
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
    fn MoveWindow(window: Handle, x: i32, y: i32, width: i32, height: i32, repaint: i32) -> i32;
    fn GetClientRect(window: Handle, rect: *mut Rect) -> i32;
    fn ClientToScreen(window: Handle, point: *mut Point) -> i32;
    fn GetKeyState(key: i32) -> i16;
    fn InvalidateRect(window: Handle, rect: *const Rect, erase: i32) -> i32;
    fn GetSysColor(index: i32) -> u32;
    fn GetSysColorBrush(index: i32) -> Handle;
    fn FillRect(dc: Handle, rect: *const Rect, brush: Handle) -> i32;
    fn FrameRect(dc: Handle, rect: *const Rect, brush: Handle) -> i32;
    fn BeginPaint(window: Handle, paint: *mut Paint) -> Handle;
    fn EndPaint(window: Handle, paint: *const Paint) -> i32;
    fn DrawFocusRect(dc: Handle, rect: *const Rect) -> i32;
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
    fn PeekMessageW(message: *mut Message, window: Handle, min: u32, max: u32, remove: u32) -> i32;
    fn IsDialogMessageW(window: Handle, message: *mut Message) -> i32;
    fn TranslateMessage(message: *const Message) -> i32;
    fn DispatchMessageW(message: *const Message) -> isize;
    fn MessageBoxW(owner: Handle, text: *const u16, caption: *const u16, style: u32) -> i32;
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
    browse: Handle,
    scan: Handle,
    stop: Handle,
    list: Handle,
    status: Handle,
    theme: Handle,
    extension: Handle,
    filter: Handle,
    images: Handle,
    duplicates: Handle,
    back: Handle,
    reveal: Handle,
    changed: Handle,
}

struct Row {
    node: usize,
    depth: usize,
    expanded: bool,
}

#[derive(Default)]
struct View {
    tree: Option<Arc<Tree>>,
    root: PathBuf,
    rows: Vec<Row>,
    sort: Option<(i32, bool)>,
}

impl View {
    fn show(&mut self, tree: Tree, root: PathBuf) {
        self.rows.clear();
        if !tree.nodes.is_empty() {
            self.rows.push(Row {
                node: 0,
                depth: 0,
                expanded: false,
            });
        }
        self.tree = Some(Arc::new(tree));
        self.root = root;
        self.expand(0);
    }

    fn expand(&mut self, index: usize) -> bool {
        let Some(row) = self.rows.get_mut(index) else {
            return false;
        };
        let Some(tree) = &self.tree else { return false };
        let parent = row.node;
        if row.expanded || tree.nodes[parent].children.is_empty() {
            return false;
        }
        row.expanded = true;
        let depth = row.depth + 1;
        self.rows.splice(
            index + 1..index + 1,
            ordered_children(tree, parent, self.sort)
                .iter()
                .copied()
                .map(|node| Row {
                    node,
                    depth,
                    expanded: false,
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
        let Some(tree) = self.tree.as_ref() else {
            return;
        };
        if self.rows.is_empty() {
            return;
        }
        let expanded: HashSet<_> = self
            .rows
            .iter()
            .filter(|row| row.expanded)
            .map(|row| row.node)
            .collect();
        let mut pending = vec![(0, 0)];
        self.rows.clear();
        while let Some((node, depth)) = pending.pop() {
            let is_expanded = expanded.contains(&node);
            self.rows.push(Row {
                node,
                depth,
                expanded: is_expanded,
            });
            if is_expanded {
                pending.extend(
                    ordered_children(tree, node, self.sort)
                        .iter()
                        .rev()
                        .map(|&child| (child, depth + 1)),
                );
            }
        }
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

    fn text(&self, index: usize, column: i32) -> Vec<u16> {
        let Some(row) = self.rows.get(index) else {
            return Vec::new();
        };
        let Some(tree) = &self.tree else {
            return Vec::new();
        };
        let node = &tree.nodes[row.node];
        match column {
            0 => {
                let marker = if row.expanded {
                    "[-] "
                } else if node.children.is_empty() {
                    "     "
                } else {
                    "[+] "
                };
                let mut label = vec![u16::from(b' '); 4 * row.depth.min(128)];
                label.extend(marker.encode_utf16());
                label.extend_from_slice(&node.name);
                if node.hardlink_alias {
                    label.extend(" (hard link)".encode_utf16());
                }
                return label;
            }
            1 => size_text(node.logical, node.partial),
            2 => size_text(node.allocated, node.allocated_partial),
            3 => {
                let Some(parent) = node.parent().map(|index| &tree.nodes[index]) else {
                    return "100.0%".encode_utf16().collect();
                };
                match (node.logical, parent.logical) {
                    (Some(size), Some(total)) if total != 0 => {
                        let prefix = if node.partial || parent.partial {
                            "~"
                        } else {
                            ""
                        };
                        format!("{prefix}{:.1}%", 100.0 * size as f64 / total as f64)
                    }
                    _ => "—".to_owned(),
                }
            }
            4 => size_text(Some(node.files), node.partial),
            5 => size_text(Some(node.folders), node.partial),
            _ => String::new(),
        }
        .encode_utf16()
        .collect()
    }
}

fn ordered_children(tree: &Tree, parent: usize, sort: Option<(i32, bool)>) -> Cow<'_, [usize]> {
    let original = &tree.nodes[parent].children;
    let Some((column, descending)) = sort else {
        return Cow::Borrowed(original);
    };
    let mut children = original.clone();
    children.sort_unstable_by(|&left, &right| {
        let a = &tree.nodes[left];
        let b = &tree.nodes[right];
        let order = match column {
            1 | 3 => a.logical.cmp(&b.logical),
            2 => a.allocated.cmp(&b.allocated),
            4 => a.files.cmp(&b.files),
            5 => a.folders.cmp(&b.folders),
            _ => unsafe {
                CompareStringOrdinal(
                    a.name.as_ptr(),
                    a.name.len() as i32,
                    b.name.as_ptr(),
                    b.name.len() as i32,
                    1,
                )
                .cmp(&2)
            },
        };
        (if descending { order.reverse() } else { order }).then_with(|| left.cmp(&right))
    });
    Cow::Owned(children)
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
    tree: Result<Tree, String>,
    seconds: f64,
}

struct ScanJob {
    cancel: Arc<AtomicBool>,
    result: mpsc::Receiver<ScanResult>,
    started: Instant,
    root: PathBuf,
    last_tick: Cell<Option<u64>>,
}

enum SearchMode {
    Extension(String),
    Images,
    Duplicates,
}

struct Results {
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
    dark: Cell<bool>,
    background: Handle,
    surface: Handle,
    button_pressed: Handle,
    images_initialized: Cell<bool>,
    icons: RefCell<HashMap<Option<Vec<u16>>, i32>>,
    reader: &'static str,
    initial_path: PathBuf,
    benchmark: Option<Events>,
}

impl Drop for App {
    fn drop(&mut self) {
        for brush in [self.background, self.surface, self.button_pressed] {
            unsafe { DeleteObject(brush) };
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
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

impl App {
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
                style | WS_VISIBLE | WS_CHILD,
                0,
                0,
                0,
                0,
                self.window.get(),
                id as Handle,
                self.instance,
                ptr::null(),
            );
            send(control, WM_SETFONT, GetStockObject(17) as usize, 1);
            control
        }
    }

    unsafe fn create_controls(&self) -> bool {
        unsafe {
            let controls = Controls {
                edit: self.control("Edit", "", WS_TABSTOP | 0x0080, WS_EX_CLIENTEDGE, ID_PATH),
                browse: self.button("Browse…", ID_BROWSE),
                scan: self.button("Scan / Refresh", ID_SCAN),
                stop: self.button("Stop", ID_STOP),
                theme: self.button("Light theme", ID_THEME),
                extension: self.control(
                    "Edit",
                    "",
                    WS_TABSTOP | 0x0080,
                    WS_EX_CLIENTEDGE,
                    ID_EXTENSION,
                ),
                filter: self.button("Find extension", ID_FILTER),
                images: self.button("Images", ID_IMAGES),
                duplicates: self.button("Duplicates", ID_DUPLICATES),
                back: self.button("Tree", ID_BACK),
                reveal: self.button("Show in Explorer", ID_REVEAL),
                changed: self.button("Changed files", ID_CHANGED),
                list: self.control(
                    "SysListView32",
                    "File tree and search results",
                    WS_TABSTOP | 0x104d, // LVS_OWNERDATA | LVS_SHAREIMAGELISTS | report + single selection
                    WS_EX_CLIENTEDGE,
                    ID_TREE,
                ),
                status: self.control("Static", "", 0x00004000, 0, ID_STATUS),
            };
            if [
                controls.edit,
                controls.browse,
                controls.scan,
                controls.stop,
                controls.list,
                controls.status,
                controls.theme,
                controls.extension,
                controls.filter,
                controls.images,
                controls.duplicates,
                controls.back,
                controls.reveal,
                controls.changed,
            ]
            .contains(&0)
            {
                return false;
            }
            self.controls.set(controls);
            SetWindowTextW(controls.edit, path_wide(&self.initial_path).as_ptr());
            send(
                controls.extension,
                0x1501,
                1,
                wide("Extension (e.g. jpg)").as_ptr() as isize,
            );
            EnableWindow(controls.stop, 0);
            send(controls.list, 0x2005, 1, 0);
            send(controls.list, LVM_FIRST + 54, 0, 0x10020);
            for (index, (heading, width)) in [
                ("Name", 400),
                ("Logical bytes", 140),
                ("Allocated bytes", 140),
                ("% of parent", 100),
                ("Files", 80),
                ("Folders", 80),
            ]
            .into_iter()
            .enumerate()
            {
                let heading = wide(heading);
                let column = ListColumn {
                    mask: 0x0f,
                    format: i32::from(index != 0),
                    width,
                    text: heading.as_ptr(),
                    text_capacity: 0,
                    subitem: index as i32,
                };
                if send(
                    controls.list,
                    LVM_FIRST + 97,
                    index,
                    &column as *const ListColumn as isize,
                ) < 0
                {
                    return false;
                }
            }
            let header = send(controls.list, LVM_FIRST + 31, 0, 0);
            if header != 0 {
                SetWindowSubclass(header, header_proc, 1, self as *const App as usize);
            }
            self.apply_theme();
            self.update_actions();
            self.status(&format!("Ready · {}", self.reader_label()));
            self.layout();
            true
        }
    }

    unsafe fn button(&self, title: &str, id: usize) -> Handle {
        unsafe { self.control("Button", title, WS_TABSTOP | 0x000b, 0, id) }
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
            let numeric_width = match self.results.borrow().as_ref() {
                Some(r) if r.duplicates.is_some() => 547,
                Some(_) => 280,
                None => 540,
            };
            MoveWindow(controls.edit, 10, 11, (width - 374).max(80), 26, 1);
            MoveWindow(controls.browse, (width - 358).max(96), 10, 76, 28, 1);
            MoveWindow(controls.scan, (width - 276).max(178), 10, 98, 28, 1);
            MoveWindow(controls.stop, (width - 172).max(282), 10, 52, 28, 1);
            MoveWindow(controls.theme, (width - 114).max(340), 10, 104, 28, 1);
            for (control, x, w) in [
                (controls.extension, 10, 140),
                (controls.filter, 156, 106),
                (controls.images, 268, 74),
                (controls.duplicates, 348, 90),
                (controls.back, 444, 62),
                (controls.reveal, 512, 122),
            ] {
                MoveWindow(control, x, 44, w, 26, 1);
            }
            let extra_row = width < 824 && self.changed_count() != 0;
            let changed_x = if extra_row { 10 } else { 640 };
            let changed_y = if extra_row { 76 } else { 44 };
            let list_offset = if extra_row { 32 } else { 0 };
            MoveWindow(controls.changed, changed_x, changed_y, 172, 26, 1);
            MoveWindow(
                controls.list,
                10,
                78 + list_offset,
                (width - 20).max(0),
                (height - 109 - list_offset).max(0),
                1,
            );
            MoveWindow(
                controls.status,
                10,
                (height - 24).max(0),
                (width - 20).max(0),
                19,
                1,
            );
            send(
                controls.list,
                LVM_FIRST + 30,
                0,
                (width - numeric_width - 24).max(160) as isize,
            );
        }
    }

    fn reader_label(&self) -> &'static str {
        if self.reader == "raw" {
            "MFT Raw"
        } else {
            "MFT IOCTL"
        }
    }

    unsafe fn apply_theme(&self) {
        unsafe {
            let controls = self.controls.get();
            let dark = i32::from(self.dark.get());
            let window = self.window.get();
            let header = send(controls.list, LVM_FIRST + 31, 0, 0);
            apply_system_theme(window, controls.list, header, dark);
            let surface = if dark != 0 {
                DARK_SURFACE
            } else {
                GetSysColor(5)
            };
            let text = if dark != 0 { DARK_TEXT } else { GetSysColor(8) };
            send(controls.list, LVM_FIRST + 1, 0, surface as isize);
            send(controls.list, LVM_FIRST + 36, 0, text as isize);
            send(controls.list, LVM_FIRST + 38, 0, surface as isize);
            SetWindowTextW(
                controls.theme,
                wide(if dark != 0 {
                    "Light theme"
                } else {
                    "Dark theme"
                })
                .as_ptr(),
            );
            for control in [
                window,
                header,
                controls.edit,
                controls.extension,
                controls.list,
                controls.status,
                controls.browse,
                controls.scan,
                controls.stop,
                controls.theme,
                controls.filter,
                controls.images,
                controls.duplicates,
                controls.back,
                controls.reveal,
            ] {
                InvalidateRect(control, ptr::null(), 1);
            }
        }
    }

    unsafe fn draw_button(&self, item: &mut DrawItem) {
        unsafe {
            let disabled = item.state & 4 != 0;
            let pressed = item.state & 1 != 0;
            let (brush, color) = if self.dark.get() {
                (
                    if pressed {
                        self.button_pressed
                    } else {
                        self.surface
                    },
                    if disabled { 0x888888 } else { DARK_TEXT },
                )
            } else {
                (
                    GetSysColorBrush(if pressed { 20 } else { 15 }),
                    GetSysColor(if disabled { 17 } else { 18 }),
                )
            };
            FillRect(item.dc, &item.area, brush);
            FrameRect(
                item.dc,
                &item.area,
                if self.dark.get() {
                    self.button_pressed
                } else {
                    GetSysColorBrush(16)
                },
            );
            SetBkMode(item.dc, 1);
            SetTextColor(item.dc, color);
            let label = window_text(item.window);
            let font = SelectObject(item.dc, GetStockObject(17));
            DrawTextW(
                item.dc,
                label.as_ptr(),
                label.len() as i32,
                &mut item.area,
                0x25,
            );
            SelectObject(item.dc, font);
            if item.state & 16 != 0 && item.state & 0x200 == 0 {
                DrawFocusRect(item.dc, &item.area);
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
            if self.job.borrow().is_some() || self.folder_dialog.borrow().is_some() {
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
                    let controls = self.controls.get();
                    EnableWindow(controls.browse, 0);
                    EnableWindow(controls.scan, 0);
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
            EnableWindow(controls.browse, 1);
            EnableWindow(controls.scan, i32::from(self.search_job.borrow().is_none()));
            match result {
                Ok(Some(path)) => {
                    SetWindowTextW(controls.edit, path_wide(&path).as_ptr());
                }
                Ok(None) => {}
                Err(error) => self.status(&error),
            }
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
                self.status("Enter or browse to a folder first.");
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
            let root = match scan::normalize_root(&root) {
                Ok(root) => root,
                Err(error) => {
                    let error = crate::explain_scan_error(error);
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
                        self.status(&format!(
                            "Could not check administrator permissions: {error}"
                        ));
                        return;
                    }
                }
            }
            let cancel = Arc::new(AtomicBool::new(false));
            let worker_cancel = Arc::clone(&cancel);
            let (send_result, result) = mpsc::channel();
            if SetTimer(self.window.get(), TIMER, 30, 0) == 0 {
                self.status("Could not start the scan timer.");
                self.finish_benchmark(Err("Could not start the scan timer."));
                return;
            }
            let benchmark = self.benchmark.clone();
            let reader_name = self.reader;
            let worker_root = root.clone();
            let worker = std::thread::Builder::new()
                .name("FileHarbor MFT".into())
                .spawn(move || {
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
                    let _ = send_result.send(ScanResult {
                        tree,
                        seconds: started.elapsed().as_secs_f64(),
                    });
                });
            if let Err(error) = worker {
                KillTimer(self.window.get(), TIMER);
                self.status(&format!("Could not start the scan: {error}"));
                self.finish_benchmark(Err(&error.to_string()));
                return;
            }
            self.job.replace(Some(ScanJob {
                cancel,
                result,
                started,
                root,
                last_tick: Cell::new(Some(0)),
            }));
            self.scan_generation
                .set(self.scan_generation.get().wrapping_add(1));
            self.refresh_notice.set(None);
            self.close_changed_window();
            let controls = self.controls.get();
            self.view.replace(View::default());
            self.results.replace(None);
            self.update_columns();
            self.update_rows();
            self.status(&format!("{} · Scanning · 0.0 s", self.reader_label()));
            EnableWindow(controls.scan, 0);
            EnableWindow(controls.edit, 0);
            EnableWindow(controls.browse, 0);
            EnableWindow(controls.stop, 1);
            self.update_actions();
            SetFocus(controls.stop);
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
            match crate::shell::restart_scan_as_administrator(window, root, self.reader) {
                Ok(true) => {
                    PostMessageW(window, WM_CLOSE, 0, 0);
                }
                Ok(false) => {
                    self.status("Scan cancelled. Administrator permissions were not granted.")
                }
                Err(error) => self.status(&format!("Could not restart as administrator: {error}")),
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
        unsafe { EnableWindow(self.controls.get().stop, 0) };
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
                        let phase = if job.cancel.load(Ordering::Relaxed) {
                            "Stopping"
                        } else {
                            "Scanning"
                        };
                        unsafe {
                            self.status(&format!(
                                "{} · {phase} · {:.1} s",
                                self.reader_label(),
                                elapsed
                            ))
                        };
                    }
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => ScanResult {
                    tree: Err("Scan worker exited unexpectedly.".into()),
                    seconds: job.started.elapsed().as_secs_f64(),
                },
            };
            (result, job.cancel.load(Ordering::Relaxed))
        };
        let job = self.job.replace(None).expect("active scan");
        let controls = self.controls.get();
        unsafe {
            KillTimer(self.window.get(), TIMER);
            EnableWindow(controls.scan, 1);
            EnableWindow(controls.edit, 1);
            EnableWindow(controls.browse, 1);
            EnableWindow(controls.stop, 0);
            let summary = format!("{} · scan {:.3} s", self.reader_label(), result.seconds);
            if cancelled {
                self.status(&format!("{summary} · Stopped"));
                SetFocus(controls.scan);
                self.finish_benchmark(Err("Scan stopped"));
                return;
            }
            match result.tree {
                Ok(tree) => {
                    let (files, folders) = tree
                        .nodes
                        .first()
                        .map_or((0, 0), |node| (node.files, node.folders));
                    let (errors, skipped) = (tree.errors, tree.skipped);
                    self.view.borrow_mut().show(tree, job.root);
                    self.update_rows();
                    self.select_row(0);
                    let status = format!("{summary} · {files} files · {folders} folders · {errors} errors · {skipped} skipped");
                    self.status(&status);
                    self.scan_status.replace(status);
                    self.update_actions();
                    SetFocus(controls.list);
                    if self.benchmark.is_some() {
                        UpdateWindow(controls.list);
                        UpdateWindow(controls.status);
                        self.finish_benchmark(Ok(()));
                    }
                }
                Err(error) => {
                    let error = crate::explain_scan_error(error);
                    self.status(&format!("{summary} · {error}"));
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
        self.view.borrow().rows.get(index).map(|row| row.node)
    }

    fn text(&self, index: usize, column: i32) -> Vec<u16> {
        let view = self.view.borrow();
        let results = self.results.borrow();
        let Some(results) = results.as_ref() else {
            return view.text(index, column);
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
                    || size_text(node.logical, node.partial),
                    |g| size_text(Some(g.size), false),
                ),
            2 => match &results.duplicates {
                Some(result) => size_text(result.allocated(id), false),
                None => size_text(node.allocated, node.allocated_partial),
            },
            3 => group.map(|n| (n + 1).to_string()).unwrap_or_default(),
            4 => group
                .and_then(|n| results.duplicates.as_ref()?.groups.get(n))
                .map(|g| g.copies.to_string())
                .unwrap_or_default(),
            5 => group
                .and_then(|n| results.duplicates.as_ref()?.groups.get(n))
                .map(|g| size_text(g.allocated, g.allocated_partial))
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
            let can_reveal = self
                .selected()
                .and_then(|index| self.node_id(index))
                .is_some_and(|id| {
                    self.view
                        .borrow()
                        .tree
                        .as_ref()
                        .is_some_and(|tree| !tree.nodes[id].wof)
                });
            let can_search = !busy && in_tree && self.view.borrow().tree.is_some();
            for control in [
                controls.extension,
                controls.filter,
                controls.images,
                controls.duplicates,
            ] {
                EnableWindow(control, i32::from(can_search));
            }
            EnableWindow(controls.back, i32::from(!busy && !in_tree));
            EnableWindow(controls.reveal, i32::from(can_reveal));
            let changed = self.changed_count();
            if changed != 0 {
                SetWindowTextW(
                    controls.changed,
                    wide(&format!("Changed files ({changed})")).as_ptr(),
                );
            }
            ShowWindow(controls.changed, if changed == 0 { 0 } else { 8 });
            EnableWindow(controls.changed, i32::from(!busy && changed != 0));
        }
    }

    unsafe fn update_columns(&self) {
        unsafe {
            let list = self.controls.get().list;
            let results = self.results.borrow();
            let headings = match results.as_ref() {
                Some(r) if r.duplicates.is_some() => [
                    ("Path", 0),
                    ("Logical bytes", 140),
                    ("Allocated bytes", 140),
                    ("Group", 70),
                    ("Copies", 72),
                    ("Group allocated", 125),
                ],
                Some(_) => [
                    ("Path", 0),
                    ("Logical bytes", 140),
                    ("Allocated bytes", 140),
                    ("", 0),
                    ("", 0),
                    ("", 0),
                ],
                None => [
                    ("Name", 0),
                    ("Logical bytes", 140),
                    ("Allocated bytes", 140),
                    ("% of parent", 100),
                    ("Files", 80),
                    ("Folders", 80),
                ],
            };
            let sort = if results.is_none() {
                self.view.borrow().sort
            } else {
                None
            };
            for (index, (heading, width)) in headings.into_iter().enumerate() {
                let title = match sort {
                    Some((column, descending)) if index as i32 == column => {
                        wide(&format!("{heading} {}", if descending { "▼" } else { "▲" }))
                    }
                    _ => wide(heading),
                };
                let column = ListColumn {
                    mask: if index == 0 { 4 } else { 6 },
                    format: 0,
                    width,
                    text: title.as_ptr(),
                    text_capacity: 0,
                    subitem: 0,
                };
                send(
                    list,
                    LVM_FIRST + 96,
                    index,
                    &column as *const ListColumn as isize,
                );
            }
            drop(results);
            self.layout();
        }
    }

    unsafe fn search(&self, mode: SearchMode) {
        unsafe {
            if self.job.borrow().is_some()
                || self.search_job.borrow().is_some()
                || self.results.borrow().is_some()
            {
                return;
            }
            let index = self.selected().unwrap_or(0);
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
                    status: format!("{} matching files", rows.len()),
                    rows,
                    duplicates: None,
                    ends: Vec::new(),
                })
            }) {
                self.tree_selection.set(index);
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
                SetFocus(self.controls.get().stop);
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
            EnableWindow(controls.scan, 0);
            EnableWindow(controls.stop, 1);
            SetFocus(controls.stop);
            self.update_actions();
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
            EnableWindow(
                controls.scan,
                i32::from(self.folder_dialog.borrow().is_none()),
            );
            EnableWindow(controls.stop, 0);
            if cancelled {
                self.status("Search stopped.");
            } else {
                match received {
                    Ok(results) => {
                        self.status(&format!("{} · {elapsed:.1} s", results.status));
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
                    send(list, LVM_FIRST + 3, 1, images);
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
                    if activate.item >= 0 {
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
                    if (0..=5).contains(&clicked.subitem) && self.results.borrow().is_none() {
                        let selected_id = self.selected().and_then(|index| self.node_id(index));
                        self.view.borrow_mut().sort(clicked.subitem);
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
                -101 | -115 => self.update_actions(),
                _ => {}
            }
        }
    }
}

unsafe fn paint_header(app: &App, header: Handle, dc: Handle) {
    unsafe {
        let mut bounds: Rect = std::mem::zeroed();
        GetClientRect(header, &mut bounds);
        FillRect(dc, &bounds, app.surface);
        SetBkMode(dc, 1);
        SetTextColor(dc, DARK_TEXT);
        let font = SelectObject(dc, GetStockObject(17));
        let list = app.controls.get().list;
        for index in 0..6 {
            let mut rect: Rect = std::mem::zeroed();
            if send(header, 0x1207, index, &mut rect as *mut Rect as isize) == 0
                || rect.right - rect.left < 4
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
            ) != 0
            {
                let edge = Rect {
                    left: rect.right - 1,
                    top: rect.top,
                    right: rect.right,
                    bottom: rect.bottom,
                };
                FillRect(dc, &edge, app.button_pressed);
                rect.left += 6;
                rect.right -= 6;
                DrawTextW(
                    dc,
                    text.as_ptr(),
                    -1,
                    &mut rect,
                    0x8024 | if index == 0 { 0 } else { 2 },
                );
            }
        }
        bounds.top = bounds.bottom - 1;
        FillRect(dc, &bounds, app.button_pressed);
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
        } else if app.dark.get() {
            match message {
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
                WM_SIZE => app.layout(),
                0x0014 if app.dark.get() => {
                    let mut area = Rect {
                        left: 0,
                        top: 0,
                        right: 0,
                        bottom: 0,
                    };
                    GetClientRect(window, &mut area);
                    return FillRect(wparam as Handle, &area, app.background) as isize;
                }
                0x0024 => {
                    // MINMAXINFO stores the minimum track size as its fourth POINT.
                    let minimum = &mut *(lparam as *mut Point).add(3);
                    minimum.x = 660;
                    minimum.y = 260;
                }
                0x002b if lparam != 0 => {
                    app.draw_button(&mut *(lparam as *mut DrawItem));
                    return 1;
                }
                0x0133 | 0x0138 if app.dark.get() => {
                    let edit =
                        lparam == app.controls.get().edit || lparam == app.controls.get().extension;
                    SetTextColor(wparam as Handle, DARK_TEXT);
                    SetBkColor(
                        wparam as Handle,
                        if edit { DARK_SURFACE } else { DARK_BACKGROUND },
                    );
                    return if edit { app.surface } else { app.background };
                }
                WM_TIMER if wparam == TIMER => app.poll(),
                WM_TIMER if wparam == SEARCH_TIMER => app.poll_search(),
                WM_TIMER if wparam == BROWSE_TIMER => app.poll_browse(),
                crate::shell::COMPLETED_MESSAGE => app.shell_completed(wparam, lparam),
                WM_NOTIFY if lparam != 0 => app.notify(lparam),
                WM_COMMAND => match wparam & 0xffff {
                    ID_BROWSE => app.browse(),
                    ID_SCAN => app.start(),
                    ID_STOP => app.stop(),
                    ID_THEME => {
                        app.dark.set(!app.dark.get());
                        app.apply_theme();
                    }
                    ID_FILTER => app.search(SearchMode::Extension(String::from_utf16_lossy(
                        &window_text(app.controls.get().extension),
                    ))),
                    ID_IMAGES => app.search(SearchMode::Images),
                    ID_DUPLICATES => app.search(SearchMode::Duplicates),
                    ID_BACK => app.back_to_tree(),
                    ID_CHANGED => app.open_changed_window(),
                    ID_REVEAL => {
                        if let Some(index) = app.selected() {
                            app.shell_action(index, None, true);
                        }
                    }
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
            icon: 0,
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
            view: RefCell::new(View::default()),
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
            dark: Cell::new(true),
            background: CreateSolidBrush(DARK_BACKGROUND),
            surface: CreateSolidBrush(DARK_SURFACE),
            button_pressed: CreateSolidBrush(0x3f3f3f),
            images_initialized: Cell::new(false),
            icons: RefCell::new(HashMap::new()),
            reader: crate::reader_name(&reader),
            initial_path: root.unwrap_or_else(|| std::env::current_dir().unwrap_or_default()),
            benchmark,
        });
        let window = CreateWindowExW(
            0,
            name.as_ptr(),
            wide("FileHarbor · Rust MFT").as_ptr(),
            0x00cf0000,
            i32::MIN,
            i32::MIN,
            935,
            620,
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
            if message.message == WM_KEYDOWN {
                let controls = app.controls.get();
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
                        app.search(SearchMode::Extension(String::from_utf16_lossy(
                            &window_text(controls.extension),
                        )));
                        continue;
                    }
                    0x5d | 0x79
                        if message.window == controls.list
                            && (message.wparam == 0x5d || GetKeyState(0x10) < 0) =>
                    {
                        app.keyboard_menu();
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
