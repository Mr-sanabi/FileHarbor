use crate::benchmark::Events;
use crate::scan::{self, Reader, Tree};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Instant;

type Handle = isize;
type WindowProc = unsafe extern "system" fn(Handle, u32, usize, isize) -> isize;
type BrowseProc = unsafe extern "system" fn(Handle, u32, isize, isize) -> i32;

const WM_CREATE: u32 = 0x0001;
const WM_DESTROY: u32 = 0x0002;
const WM_SIZE: u32 = 0x0005;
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
const TIMER: usize = 1;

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
struct ListKey {
    header: Notification,
    key: u16,
}

#[repr(C)]
struct BrowseInfo {
    owner: Handle,
    root: *const c_void,
    display_name: *mut u16,
    title: *const u16,
    flags: u32,
    callback: Option<BrowseProc>,
    data: isize,
    image: i32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> Handle;
    fn GetStdHandle(which: u32) -> Handle;
    fn AttachConsole(process: u32) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn GetStockObject(index: i32) -> Handle;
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
    fn IsDialogMessageW(window: Handle, message: *mut Message) -> i32;
    fn TranslateMessage(message: *const Message) -> i32;
    fn DispatchMessageW(message: *const Message) -> isize;
    fn MessageBoxW(owner: Handle, text: *const u16, caption: *const u16, style: u32) -> i32;
}

#[link(name = "comctl32")]
unsafe extern "system" {
    fn InitCommonControlsEx(controls: *const CommonControls) -> i32;
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *const c_void, apartment: u32) -> i32;
    fn CoUninitialize();
    fn CoTaskMemFree(data: *mut c_void);
}

#[link(name = "shell32")]
unsafe extern "system" {
    fn SHBrowseForFolderW(info: *mut BrowseInfo) -> *mut c_void;
    fn SHGetPathFromIDListW(item: *const c_void, path: *mut u16) -> i32;
}

#[derive(Clone, Copy, Default)]
struct Controls {
    edit: Handle,
    browse: Handle,
    scan: Handle,
    stop: Handle,
    list: Handle,
    status: Handle,
}

struct Row {
    node: usize,
    depth: usize,
    expanded: bool,
}

#[derive(Default)]
struct View {
    tree: Option<Tree>,
    rows: Vec<Row>,
}

impl View {
    fn show(&mut self, tree: Tree) {
        self.rows.clear();
        if !tree.nodes.is_empty() {
            self.rows.push(Row {
                node: 0,
                depth: 0,
                expanded: false,
            });
        }
        self.tree = Some(tree);
        self.expand(0);
    }

    fn expand(&mut self, index: usize) -> bool {
        let Some(row) = self.rows.get_mut(index) else {
            return false;
        };
        let Some(tree) = &self.tree else { return false };
        let children = &tree.nodes[row.node].children;
        if row.expanded || children.is_empty() {
            return false;
        }
        row.expanded = true;
        let depth = row.depth + 1;
        self.rows.splice(
            index + 1..index + 1,
            children.iter().map(|&node| Row {
                node,
                depth,
                expanded: false,
            }),
        );
        true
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
                let Some(parent) = node.parent.map(|index| &tree.nodes[index]) else {
                    return "100.0%".encode_utf16().collect();
                };
                match (node.logical, parent.logical) {
                    (Some(size), Some(total)) if total != 0 => {
                        format!("{:.1}%", 100.0 * size as f64 / total as f64)
                    }
                    _ => "—".to_owned(),
                }
            }
            _ => String::new(),
        }
        .encode_utf16()
        .collect()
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
    tree: Result<Tree, String>,
    seconds: f64,
}

struct ScanJob {
    cancel: Arc<AtomicBool>,
    result: mpsc::Receiver<ScanResult>,
    started: Instant,
}

struct App {
    window: Cell<Handle>,
    instance: Handle,
    controls: Cell<Controls>,
    view: RefCell<View>,
    job: RefCell<Option<ScanJob>>,
    reader: &'static str,
    initial_path: PathBuf,
    benchmark: Option<Events>,
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn path_wide(path: &std::path::Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

unsafe fn send(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize {
    unsafe { SendMessageW(window, message, wparam, lparam) }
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
                browse: self.control("Button", "Browse…", WS_TABSTOP, 0, ID_BROWSE),
                scan: self.control("Button", "Scan / Refresh", WS_TABSTOP, 0, ID_SCAN),
                stop: self.control("Button", "Stop", WS_TABSTOP, 0, ID_STOP),
                list: self.control(
                    "SysListView32",
                    "",
                    WS_TABSTOP | 0x100d,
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
            ]
            .contains(&0)
            {
                return false;
            }
            self.controls.set(controls);
            SetWindowTextW(controls.edit, path_wide(&self.initial_path).as_ptr());
            EnableWindow(controls.stop, 0);
            send(controls.list, LVM_FIRST + 54, 0, 0x10020);
            for (index, (heading, width)) in [
                ("Name", 400),
                ("Logical bytes", 140),
                ("Allocated bytes", 140),
                ("% of parent", 100),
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
            self.status(&format!("Ready · {}", self.reader_label()));
            self.layout();
            true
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
            MoveWindow(controls.edit, 10, 11, (width - 264).max(0), 26, 1);
            MoveWindow(controls.browse, (width - 248).max(0), 10, 76, 28, 1);
            MoveWindow(controls.scan, (width - 166).max(0), 10, 98, 28, 1);
            MoveWindow(controls.stop, (width - 62).max(0), 10, 52, 28, 1);
            MoveWindow(
                controls.list,
                10,
                46,
                (width - 20).max(0),
                (height - 77).max(0),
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
                (width - 414).max(160) as isize,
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

    unsafe fn status(&self, message: &str) {
        unsafe {
            SetWindowTextW(self.controls.get().status, wide(message).as_ptr());
        }
    }

    unsafe fn path(&self) -> PathBuf {
        unsafe {
            let edit = self.controls.get().edit;
            let mut buffer = vec![0; GetWindowTextLengthW(edit) as usize + 1];
            let size = GetWindowTextW(edit, buffer.as_mut_ptr(), buffer.len() as i32);
            PathBuf::from(std::ffi::OsString::from_wide(&buffer[..size as usize]))
        }
    }

    unsafe fn browse(&self) {
        unsafe {
            let initialized = CoInitializeEx(ptr::null(), 2) >= 0;
            let mut name = [0; 260];
            let title = wide("Choose a folder to scan");
            let current = path_wide(&self.path());
            let mut info = BrowseInfo {
                owner: self.window.get(),
                root: ptr::null(),
                display_name: name.as_mut_ptr(),
                title: title.as_ptr(),
                flags: 0x51,
                callback: Some(browse_callback),
                data: current.as_ptr() as isize,
                image: 0,
            };
            let selected = SHBrowseForFolderW(&mut info);
            if !selected.is_null() {
                let mut path = [0; 260];
                if SHGetPathFromIDListW(selected, path.as_mut_ptr()) != 0 {
                    SetWindowTextW(self.controls.get().edit, path.as_ptr());
                }
                CoTaskMemFree(selected);
            }
            if initialized {
                CoUninitialize();
            }
        }
    }

    unsafe fn start(&self) {
        unsafe {
            if self.job.borrow().is_some() {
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
            let worker = std::thread::Builder::new()
                .name("FileHarbor MFT".into())
                .spawn(move || {
                    let start = Instant::now();
                    let tree = match benchmark {
                        Some(events) => scan::scan_measured(&root, reader, &worker_cancel)
                            .and_then(|(tree, stages)| {
                                events
                                    .model_ready(&tree, reader_name, stages, start.elapsed())
                                    .map_err(|error| error.to_string())?;
                                Ok(tree)
                            }),
                        None => scan::scan(&root, reader, &worker_cancel),
                    };
                    let _ = send_result.send(ScanResult {
                        tree,
                        seconds: start.elapsed().as_secs_f64(),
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
            }));
            let controls = self.controls.get();
            self.view.replace(View::default());
            self.update_rows();
            self.status(&format!("Scanning · {}", self.reader_label()));
            EnableWindow(controls.scan, 0);
            EnableWindow(controls.edit, 0);
            EnableWindow(controls.browse, 0);
            EnableWindow(controls.stop, 1);
            SetFocus(controls.stop);
        }
    }

    unsafe fn stop(&self) {
        if let Some(job) = self.job.borrow().as_ref() {
            job.cancel.store(true, Ordering::Relaxed);
            unsafe {
                self.status(&format!("Stopping · {}", self.reader_label()));
                EnableWindow(self.controls.get().stop, 0);
            }
        }
    }

    unsafe fn poll(&self) {
        let (result, cancelled, started) = {
            let job = self.job.borrow();
            let Some(job) = job.as_ref() else { return };
            let result = match job.result.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => ScanResult {
                    tree: Err("Scan worker exited unexpectedly.".into()),
                    seconds: 0.0,
                },
            };
            (result, job.cancel.load(Ordering::Relaxed), job.started)
        };
        self.job.replace(None);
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
                    let (count, errors, skipped) = (tree.nodes.len(), tree.errors, tree.skipped);
                    self.view.borrow_mut().show(tree);
                    self.update_rows();
                    self.select_row(0);
                    self.status(&format!(
                        "{summary} · tree ready {:.3} s · {count} nodes · {errors} errors · {skipped} skipped",
                        started.elapsed().as_secs_f64(),
                    ));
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

    unsafe fn update_rows(&self) {
        let count = self.view.borrow().rows.len();
        let list = self.controls.get().list;
        unsafe {
            send(list, LVM_FIRST + 47, count, 2);
            if count > 0 {
                send(list, LVM_FIRST + 21, 0, count as isize - 1);
            }
        }
    }

    unsafe fn select_row(&self, index: usize) {
        if index >= self.view.borrow().rows.len() {
            return;
        }
        let item = ListItem {
            mask: 8,
            item: index as i32,
            subitem: 0,
            state: 3,
            state_mask: 3,
            text: ptr::null_mut(),
            text_capacity: 0,
        };
        let list = self.controls.get().list;
        unsafe {
            send(
                list,
                LVM_FIRST + 43,
                index,
                &item as *const ListItem as isize,
            );
            send(list, LVM_FIRST + 19, index, 0);
        }
    }

    unsafe fn toggle(&self, index: usize) {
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
    }

    unsafe fn tree_key(&self, key: u16) {
        unsafe {
            if !matches!(key, 0x0d | 0x25 | 0x27) {
                return;
            }
            let list = self.controls.get().list;
            let index = send(list, LVM_FIRST + 12, usize::MAX, 1);
            if index < 0 {
                return;
            }
            let index = index as usize;
            if key == 0x0d {
                self.toggle(index);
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
                        let text = self.view.borrow().text(item.item as usize, item.subitem);
                        let output =
                            std::slice::from_raw_parts_mut(item.text, item.text_capacity as usize);
                        let mut len = 0;
                        for unit in text.into_iter().take(output.len() - 1) {
                            output[len] = unit;
                            len += 1;
                        }
                        output[len] = 0;
                    }
                }
                -3 => {
                    let activate = &*(data as *const ListActivate);
                    if activate.item >= 0 {
                        self.toggle(activate.item as usize);
                    }
                }
                -155 => self.tree_key((*(data as *const ListKey)).key),
                _ => {}
            }
        }
    }
}

unsafe extern "system" fn browse_callback(
    window: Handle,
    message: u32,
    _: isize,
    data: isize,
) -> i32 {
    if message == 1 {
        unsafe {
            send(window, 0x0467, 1, data);
        }
    }
    0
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
                WM_TIMER if wparam == TIMER => app.poll(),
                WM_NOTIFY if lparam != 0 => app.notify(lparam),
                WM_COMMAND => match wparam & 0xffff {
                    ID_BROWSE => app.browse(),
                    ID_SCAN => app.start(),
                    ID_STOP => app.stop(),
                    _ => {}
                },
                WM_DESTROY => {
                    if let Some(job) = app.job.borrow().as_ref() {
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
        let auto_scan = root.is_some();
        let app = Box::new(App {
            window: Cell::new(0),
            instance,
            controls: Cell::new(Controls::default()),
            view: RefCell::new(View::default()),
            job: RefCell::new(None),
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
                    0x0d if message.window == app.controls.get().edit => {
                        app.start();
                        continue;
                    }
                    0x0d | 0x25 | 0x27 if message.window == app.controls.get().list => {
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
