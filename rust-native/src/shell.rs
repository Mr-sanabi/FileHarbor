//! Shell actions run in a separate STA with the interactive user's permissions.
mod browse;
mod launch;
pub(crate) use launch::{current_process_elevated, restart_scan_as_administrator};
mod rename;

pub use browse::Browse;

use std::ffi::{c_void, OsString};
use std::io;
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::io::RawHandle;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::mpsc;
use std::time::{Duration, Instant};

type Handle = isize;
type Com = *mut *const *const c_void;

#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

const SHELL_GUID_TAIL: [u8; 8] = [0xc0, 0, 0, 0, 0, 0, 0, 0x46];
const SHELL_FOLDER: Guid = Guid(0x000214e6, 0, 0, SHELL_GUID_TAIL);
const CONTEXT_MENU: Guid = Guid(0x000214e4, 0, 0, SHELL_GUID_TAIL);
const CONTEXT_MENU2: Guid = Guid(0x000214f4, 0, 0, SHELL_GUID_TAIL);
const CONTEXT_MENU3: Guid = Guid(
    0xbcfce0a0,
    0xec17,
    0x11d0,
    [0x8d, 0x10, 0, 0xa0, 0xc9, 0x0f, 0x27, 0x19],
);
const EXPLORER_COMMAND: u32 = 0x7fff;
const MAX_SHELL_COMMAND: u32 = EXPLORER_COMMAND - 1;
const MENU_CAN_RENAME: u32 = 0x10;
const MENU_ITEM: u32 = 0x80;
const MENU_EXTENDED_VERBS: u32 = 0x100;
pub const COMPLETED_MESSAGE: u32 = 0x805a;
pub const CHANGED_EXIT: u8 = 10;
pub const CUT_EXIT: u8 = 11;

#[derive(Clone, Copy)]
#[repr(C)]
struct Point(i32, i32);

#[repr(C)]
struct InvokeInfo {
    size: u32,
    mask: u32,
    owner: Handle,
    verb: *const u8,
    parameters: *const u8,
    directory: *const u8,
    show: i32,
    hotkey: u32,
    icon: Handle,
    title: *const u8,
    verb_w: *const u16,
    parameters_w: *const u16,
    directory_w: *const u16,
    title_w: *const u16,
    point: Point,
}

#[repr(C)]
struct FileInfo {
    serial: u64,
    reference: [u64; 2],
}

#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteW(
        owner: Handle,
        verb: *const u16,
        path: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show: i32,
    ) -> isize;
    fn SHParseDisplayName(
        name: *const u16,
        context: *const c_void,
        item: *mut *mut c_void,
        attrs: u32,
        result: *mut u32,
    ) -> i32;
    fn SHBindToParent(
        item: *const c_void,
        iid: *const Guid,
        output: *mut Com,
        child: *mut *const c_void,
    ) -> i32;
    fn SHOpenFolderAndSelectItems(
        item: *const c_void,
        count: u32,
        children: *const *const c_void,
        flags: u32,
    ) -> i32;
}

#[link(name = "ole32")]
extern "system" {
    fn OleInitialize(reserved: *const c_void) -> i32;
    fn OleUninitialize();
    fn CoTaskMemFree(value: *mut c_void);
    fn OleFlushClipboard() -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetFileInformationByHandleEx(
        file: RawHandle,
        class: i32,
        info: *mut c_void,
        len: u32,
    ) -> i32;
    fn GetModuleHandleW(name: *const u16) -> Handle;
}

#[link(name = "user32")]
extern "system" {
    fn CreateWindowExW(
        ex: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: Handle,
        menu: Handle,
        instance: Handle,
        data: *const c_void,
    ) -> Handle;
    fn DestroyWindow(window: Handle) -> i32;
    fn PostMessageW(window: Handle, message: u32, wparam: usize, lparam: isize) -> i32;
    fn ShowWindow(window: Handle, cmd: i32) -> i32;
    fn SetForegroundWindow(window: Handle) -> i32;
    fn GetForegroundWindow() -> Handle;
    fn EnumWindows(callback: unsafe extern "system" fn(Handle, isize) -> i32, data: isize) -> i32;
    fn IsWindowVisible(window: Handle) -> i32;
    fn GetClassNameW(window: Handle, name: *mut u16, count: i32) -> i32;
    fn GetWindowThreadProcessId(window: Handle, pid: *mut u32) -> u32;
    fn GetWindowDpiAwarenessContext(window: Handle) -> Handle;
    fn SetThreadDpiAwarenessContext(context: Handle) -> Handle;
    fn GetClipboardOwner() -> Handle;
    fn GetKeyState(key: i32) -> i16;
    fn CreatePopupMenu() -> Handle;
    fn DestroyMenu(menu: Handle) -> i32;
    fn InsertMenuW(menu: Handle, position: u32, flags: u32, id: usize, title: *const u16) -> i32;
    fn TrackPopupMenuEx(
        menu: Handle,
        flags: u32,
        x: i32,
        y: i32,
        owner: Handle,
        params: *const c_void,
    ) -> u32;
}

type Subclass = unsafe extern "system" fn(Handle, u32, usize, isize, usize, usize) -> isize;
#[link(name = "comctl32")]
extern "system" {
    fn SetWindowSubclass(window: Handle, callback: Subclass, id: usize, data: usize) -> i32;
    fn RemoveWindowSubclass(window: Handle, callback: Subclass, id: usize) -> i32;
    fn DefSubclassProc(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn path_wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn win_error() -> String {
    io::Error::last_os_error().to_string()
}

fn checked(result: i32, message: &str) -> Result<(), String> {
    (result >= 0)
        .then_some(())
        .ok_or_else(|| format!("{message} (HRESULT {result:#010x})"))
}

fn window_pid(window: Handle) -> u32 {
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(window, &mut pid);
    }
    pid
}

fn identity(path: &Path) -> Result<(u64, u64), String> {
    let path = crate::windows_path::extended(path).map_err(|error| error.to_string())?;
    let file = std::fs::OpenOptions::new()
        .access_mode(0x80)
        .share_mode(7)
        // BACKUP_SEMANTICS | OPEN_REPARSE_POINT | OPEN_NO_RECALL
        .custom_flags(0x0230_0000)
        .open(&path)
        .map_err(|error| error.to_string())?;
    crate::windows_path::verify(&file, &path)
        .map_err(|error| format!("Verify the selected path and refresh the scan. {error}"))?;
    let mut info: FileInfo = unsafe { zeroed() };
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            18,
            (&mut info as *mut FileInfo).cast(),
            size_of::<FileInfo>() as u32,
        )
    } == 0
    {
        return Err(win_error());
    }
    if info.reference[0] == 0 || info.reference[1] != 0 {
        return Err("Windows could not verify the selected item".into());
    }
    Ok((info.serial, info.reference[0]))
}

fn launch(
    operation: &str,
    parent: Handle,
    path: &Path,
    point: Point,
    snapshot: (u64, u64),
    generation: Option<usize>,
) -> Result<(), String> {
    if identity(path)? != snapshot {
        return Err(
            "The selected item changed. Refresh the scan before using Shell actions.".into(),
        );
    }
    let extended = unsafe { GetKeyState(0x10) < 0 };
    let arguments = [
        "--shell-action".into(),
        operation.into(),
        parent.to_string().into(),
        std::process::id().to_string().into(),
        point.0.to_string().into(),
        point.1.to_string().into(),
        snapshot.0.to_string().into(),
        snapshot.1.to_string().into(),
        u8::from(extended).to_string().into(),
        path.as_os_str().into(),
    ];
    launch::ordinary(
        &arguments,
        generation.map(|generation| (parent, generation)),
    )
}

pub fn open(parent: Handle, path: &Path, snapshot: (u64, u64)) -> Result<(), String> {
    launch("open", parent, path, Point(0, 0), snapshot, None)
}

pub fn reveal(parent: Handle, path: &Path, snapshot: (u64, u64)) -> Result<(), String> {
    launch("reveal", parent, path, Point(0, 0), snapshot, None)
}

pub fn context_menu(
    parent: Handle,
    path: &Path,
    x: i32,
    y: i32,
    snapshot: (u64, u64),
    generation: usize,
) -> Result<(), String> {
    launch(
        "menu",
        parent,
        path,
        Point(x, y),
        snapshot,
        Some(generation),
    )
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe {
            OleUninitialize();
        }
    }
}

struct Item(*mut c_void);
impl Item {
    fn parse(path: &Path) -> Result<Self, String> {
        let mut item = null_mut();
        checked(
            unsafe {
                SHParseDisplayName(path_wide(path).as_ptr(), null(), &mut item, 0, null_mut())
            },
            "Windows could not resolve the selected item",
        )?;
        Ok(Self(item))
    }
}
impl Drop for Item {
    fn drop(&mut self) {
        unsafe {
            CoTaskMemFree(self.0);
        }
    }
}

struct Interface(Com);
impl Interface {
    fn query(&self, iid: &Guid) -> Option<Interface> {
        let mut result = null_mut();
        unsafe {
            let query: unsafe extern "system" fn(Com, *const Guid, *mut Com) -> i32 =
                std::mem::transmute(*(*self.0).add(0));
            (query(self.0, iid, &mut result) >= 0 && !result.is_null()).then(|| Interface(result))
        }
    }
}
impl Drop for Interface {
    fn drop(&mut self) {
        unsafe {
            let release: unsafe extern "system" fn(Com) -> u32 =
                std::mem::transmute(*(*self.0).add(2));
            release(self.0);
        }
    }
}

struct Menu(Handle);
impl Drop for Menu {
    fn drop(&mut self) {
        unsafe {
            DestroyMenu(self.0);
        }
    }
}

struct Owner(Handle);
impl Drop for Owner {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.0);
        }
    }
}

struct MenuHandler {
    interface: Interface,
    version3: bool,
}
unsafe extern "system" fn forward_menu(
    window: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
    _id: usize,
    data: usize,
) -> isize {
    let handler = unsafe { &*(data as *const MenuHandler) };
    let interface = handler.interface.0;
    unsafe {
        if handler.version3 && message == 0x120 {
            // WM_MENUCHAR
            let call: unsafe extern "system" fn(Com, u32, usize, isize, *mut isize) -> i32 =
                std::mem::transmute(*(*interface).add(7));
            let mut result = 0;
            if call(interface, message, wparam, lparam, &mut result) == 0 {
                return result;
            }
        } else if message == 0x117 || (matches!(message, 0x2b | 0x2c) && wparam == 0) {
            let call: unsafe extern "system" fn(Com, u32, usize, isize) -> i32 =
                std::mem::transmute(*(*interface).add(6));
            if call(interface, message, wparam, lparam) == 0 {
                return 0;
            }
        }
        DefSubclassProc(window, message, wparam, lparam)
    }
}

fn track(owner: Handle, menu: Handle, context: &Interface, point: Point) -> Result<u32, String> {
    let handler = context
        .query(&CONTEXT_MENU3)
        .map(|interface| MenuHandler {
            interface,
            version3: true,
        })
        .or_else(|| {
            context.query(&CONTEXT_MENU2).map(|interface| MenuHandler {
                interface,
                version3: false,
            })
        });
    unsafe {
        if let Some(handler) = &handler {
            if SetWindowSubclass(
                owner,
                forward_menu,
                1,
                handler as *const MenuHandler as usize,
            ) == 0
            {
                return Err(win_error());
            }
        }
        let command = TrackPopupMenuEx(menu, 0x102, point.0, point.1, owner, null());
        if handler.is_some() {
            RemoveWindowSubclass(owner, forward_menu, 1);
        }
        Ok(command)
    }
}

fn explore(path: &Path, owner: Handle) -> Result<(), String> {
    let item = Item::parse(path)?;
    if path.is_dir() {
        return execute(owner, path, "explore");
    }
    checked(
        unsafe { SHOpenFolderAndSelectItems(item.0, 0, null(), 0) },
        "Windows Explorer could not select the item",
    )
}

fn execute(owner: Handle, path: &Path, verb: &str) -> Result<(), String> {
    let result = unsafe {
        ShellExecuteW(
            owner,
            wide(verb).as_ptr(),
            path_wide(path).as_ptr(),
            null(),
            null(),
            1,
        )
    };
    (result > 32)
        .then_some(())
        .ok_or_else(|| format!("Windows could not {verb} the selected item (code {result})"))
}

unsafe extern "system" fn find_property_sheet(window: Handle, found: isize) -> i32 {
    if window_pid(window) == std::process::id() && unsafe { IsWindowVisible(window) } != 0 {
        let mut name = [0; 8];
        let len = unsafe { GetClassNameW(window, name.as_mut_ptr(), name.len() as i32) };
        if len == 6 && name[..6].iter().copied().eq("#32770".encode_utf16()) {
            unsafe { *(found as *mut bool) = true };
            return 0;
        }
    }
    1
}

fn show_properties(owner: Handle, item: &Item) -> Result<u8, String> {
    launch::show_properties(owner, item.0)?;
    // Shell can create its property sheet on a worker thread after returning.
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut displayed = false;
    loop {
        crate::ui::dispatch_pending_messages();
        let mut visible = false;
        unsafe { EnumWindows(find_property_sheet, (&mut visible as *mut bool) as isize) };
        if visible {
            displayed = true;
        } else if displayed || Instant::now() >= deadline {
            return Ok(0);
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn canonical_verb(context: &Interface, offset: usize) -> String {
    let mut name = [0u16; 128];
    unsafe {
        let query: unsafe extern "system" fn(Com, usize, u32, *const u32, *mut c_void, u32) -> i32 =
            std::mem::transmute(*(*context.0).add(5));
        if query(
            context.0,
            offset,
            4,
            null(),
            name.as_mut_ptr().cast(),
            name.len() as u32,
        ) == 0
        {
            let len = name
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(name.len());
            if len > 0 {
                return String::from_utf16_lossy(&name[..len]).to_ascii_lowercase();
            }
        }
        let mut narrow = [0u8; 128];
        if query(
            context.0,
            offset,
            0,
            null(),
            narrow.as_mut_ptr().cast(),
            narrow.len() as u32,
        ) == 0
        {
            let len = narrow
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(narrow.len());
            return String::from_utf8_lossy(&narrow[..len]).to_ascii_lowercase();
        }
    }
    String::new()
}

fn popup(
    source: Handle,
    source_pid: u32,
    path: &Path,
    point: Point,
    extended: bool,
    validate: impl Fn() -> Result<(), String>,
) -> Result<u8, String> {
    unsafe {
        let dpi = GetWindowDpiAwarenessContext(source);
        if dpi != 0 {
            SetThreadDpiAwarenessContext(dpi);
        }
        let owner = Owner(CreateWindowExW(
            0x80,
            wide("STATIC").as_ptr(),
            wide("FileHarbor context menu").as_ptr(),
            0x80000000,
            point.0,
            point.1,
            1,
            1,
            0,
            0,
            GetModuleHandleW(null()),
            null(),
        ));
        if owner.0 == 0 {
            return Err(win_error());
        }
        ShowWindow(owner.0, 5);
        if SetForegroundWindow(owner.0) == 0 && GetForegroundWindow() != owner.0 {
            return Err(
                "Windows could not focus the menu. Activate FileHarbor and try again.".into(),
            );
        }
        validate()?;
        let item = Item::parse(path)?;
        let mut folder = null_mut();
        let mut child = null();
        checked(
            SHBindToParent(item.0, &SHELL_FOLDER, &mut folder, &mut child),
            "Windows could not open the item's parent",
        )?;
        let folder = Interface(folder);
        let get_ui: unsafe extern "system" fn(
            Com,
            Handle,
            u32,
            *const *const c_void,
            *const Guid,
            *mut u32,
            *mut Com,
        ) -> i32 = std::mem::transmute(*(*folder.0).add(10));
        let mut context = null_mut();
        checked(
            get_ui(
                folder.0,
                owner.0,
                1,
                &child,
                &CONTEXT_MENU,
                null_mut(),
                &mut context,
            ),
            "Windows could not create the item's context menu",
        )?;
        let context = Interface(context);
        let menu = Menu(CreatePopupMenu());
        if menu.0 == 0 {
            return Err(win_error());
        }
        let query: unsafe extern "system" fn(Com, Handle, u32, u32, u32, u32) -> i32 =
            std::mem::transmute(*(*context.0).add(3));
        checked(
            query(
                context.0,
                menu.0,
                0,
                1,
                MAX_SHELL_COMMAND,
                MENU_CAN_RENAME | MENU_ITEM | if extended { MENU_EXTENDED_VERBS } else { 0 },
            ),
            "Windows could not populate its context menu",
        )?;
        if InsertMenuW(menu.0, 0, 0xc00, 0, null()) == 0
            || InsertMenuW(
                menu.0,
                0,
                0x400,
                EXPLORER_COMMAND as usize,
                wide("Show in Explorer").as_ptr(),
            ) == 0
        {
            return Err(win_error());
        }
        let command = std::thread::scope(|scope| {
            let (done, active) = mpsc::channel::<()>();
            let menu_window = owner.0;
            scope.spawn(move || {
                while active.recv_timeout(Duration::from_millis(40))
                    == Err(mpsc::RecvTimeoutError::Timeout)
                {
                    if window_pid(source) != source_pid {
                        // WM_CANCELMODE closes only the open menu.
                        PostMessageW(menu_window, 0x001f, 0, 0);
                    }
                }
            });
            let command = track(menu_window, menu.0, &context, point);
            drop(done);
            command
        })?;
        if command == 0 || window_pid(source) != source_pid {
            return Ok(0);
        }
        validate()?;
        if command == EXPLORER_COMMAND {
            return explore(path, owner.0).map(|()| 0);
        }
        if command > MAX_SHELL_COMMAND {
            return Err("Windows returned an invalid menu command".into());
        }
        let offset = (command - 1) as usize;
        let verb = canonical_verb(&context, offset);
        if verb == "properties" {
            return show_properties(owner.0, &item);
        }
        if verb == "rename" {
            let name = path
                .file_name()
                .ok_or("The selected root cannot be renamed")?;
            let Some(replacement) = rename::prompt(owner.0, name)? else {
                return Ok(0);
            };
            if replacement == name.encode_wide().collect::<Vec<_>>() {
                return Ok(0);
            }
            validate()?;
            let rename_item: unsafe extern "system" fn(
                Com,
                Handle,
                *const c_void,
                *const u16,
                u32,
                *mut *mut c_void,
            ) -> i32 = std::mem::transmute(*(*folder.0).add(12));
            let replacement: Vec<_> = replacement.into_iter().chain([0]).collect();
            return checked(
                rename_item(
                    folder.0,
                    owner.0,
                    child,
                    replacement.as_ptr(),
                    0x8001,
                    null_mut(),
                ),
                "Windows could not rename the item",
            )
            .map(|()| CHANGED_EXIT);
        }
        let directory = path.parent().map(path_wide);
        let mut invoke: InvokeInfo = zeroed();
        invoke.size = size_of::<InvokeInfo>() as u32;
        invoke.mask = 0x20000000 | 0x4000 | 0x100; // PTINVOKE | UNICODE | NOASYNC
        invoke.owner = owner.0;
        invoke.verb = offset as *const u8;
        invoke.verb_w = offset as *const u16;
        invoke.directory_w = directory.as_ref().map_or(null(), |units| units.as_ptr());
        invoke.show = 1;
        invoke.point = point;
        let call: unsafe extern "system" fn(Com, *const InvokeInfo) -> i32 =
            std::mem::transmute(*(*context.0).add(4));
        let outcome = call(context.0, &invoke);
        if outcome == 0x800704c7u32 as i32 {
            return Ok(0); // HRESULT_FROM_WIN32(ERROR_CANCELLED)
        }
        checked(outcome, "Windows could not run the selected command")?;
        if window_pid(GetClipboardOwner()) == std::process::id() {
            checked(
                OleFlushClipboard(),
                "Windows could not preserve the clipboard",
            )?;
        }
        Ok(match verb.as_str() {
            "delete" | "paste" | "pastelink" => CHANGED_EXIT,
            "cut" => CUT_EXIT,
            _ => 0,
        })
    }
}

pub fn run_helper(arguments: &[OsString]) -> Result<u8, String> {
    if arguments.first().and_then(|argument| argument.to_str()) == Some("browse") {
        launch::check_current()?;
        return browse::run(&arguments[1..]);
    }
    if arguments.len() != 9 {
        return Err("Invalid Shell action".into());
    }
    launch::check_current()?;
    let text = |index: usize| arguments[index].to_str().ok_or("Malformed Shell argument");
    let invalid = |_| "Malformed Shell argument";
    let source: Handle = text(1)?.parse().map_err(invalid)?;
    let source_pid: u32 = text(2)?.parse().map_err(invalid)?;
    let point = Point(
        text(3)?.parse().map_err(invalid)?,
        text(4)?.parse().map_err(invalid)?,
    );
    let expected = (
        text(5)?.parse().map_err(invalid)?,
        text(6)?.parse().map_err(invalid)?,
    );
    let path = Path::new(&arguments[8]);
    let validate = || {
        if window_pid(source) != source_pid || identity(path)? != expected {
            return Err(
                "The selected item changed. Refresh the scan before using Shell actions.".into(),
            );
        }
        Ok(())
    };
    if !path.is_absolute() {
        return Err("Expected an absolute Shell item path".into());
    }
    validate()?;
    checked(
        unsafe { OleInitialize(null()) },
        "Could not initialize the Windows Shell",
    )?;
    let _apartment = Apartment;
    match text(0)? {
        "open" => execute(0, path, "open").map(|()| 0),
        "reveal" => explore(path, 0).map(|()| 0),
        "menu" => popup(source, source_pid, path, point, text(7)? == "1", validate),
        _ => Err("Invalid Shell action".into()),
    }
}
