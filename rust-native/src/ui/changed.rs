use super::{
    apply_system_theme, c_void, header_proc, scan, send, style, wide, App, CreateParams,
    CreateWindowExW, DefWindowProcW, DispatchMessageW, DisplayInfo, DrawItem, EnableWindow,
    GetClientRect, GetWindowLongPtrW, Handle, IsDialogMessageW, ListColumn, ListItem, LoadCursorW,
    Message, MessageBoxW, MoveWindow, Notification, Rect, RedrawWindow, RegisterClassW, SetFocus,
    SetWindowLongPtrW, SetWindowSubclass, ShowWindow, TranslateMessage, WindowClass, GWLP_USERDATA,
    LVM_FIRST, WM_CLOSE, WM_COMMAND, WM_CREATE, WM_DESTROY, WM_KEYDOWN, WM_NCCREATE, WM_NOTIFY,
    WM_SETFONT, WM_SIZE, WS_CHILD, WS_TABSTOP, WS_VISIBLE,
};
use std::path::PathBuf;
use std::ptr;

const CLASS: &str = "FileHarborChangedFiles";
const FILES: i32 = 201;
const REVEAL: i32 = 202;
const RECHECK: i32 = 203;
const CLOSE: i32 = 204;

#[link(name = "user32")]
unsafe extern "system" {
    fn DestroyWindow(window: Handle) -> i32;
    fn IsChild(parent: Handle, window: Handle) -> i32;
    fn GetDlgItem(window: Handle, id: i32) -> Handle;
    fn GetWindowRect(window: Handle, rect: *mut Rect) -> i32;
}

pub(super) unsafe fn register(instance: Handle) -> bool {
    let name = wide(CLASS);
    let class = WindowClass {
        style: 0,
        procedure: Some(window_proc),
        class_extra: 0,
        window_extra: 0,
        instance,
        icon: unsafe { super::LoadIconW(instance, super::APP_ICON) },
        cursor: unsafe { LoadCursorW(0, 32512 as *const u16) },
        background: 16,
        menu: ptr::null(),
        class: name.as_ptr(),
    };
    unsafe { RegisterClassW(&class) != 0 }
}

impl App {
    pub(super) unsafe fn update_changed_fonts(&self) {
        let window = self.changed_window.get();
        if window != 0 {
            unsafe {
                let list = GetDlgItem(window, FILES);
                // Paths may need characters Selawik lacks, and the list draws them itself.
                send(list, WM_SETFONT, self.fallback_font(0) as usize, 1);
                let header = send(list, LVM_FIRST + 31, 0, 0);
                send(header, WM_SETFONT, self.medium_font() as usize, 1);
                for id in [REVEAL, RECHECK, CLOSE] {
                    send(
                        GetDlgItem(window, id),
                        WM_SETFONT,
                        self.medium_font() as usize,
                        1,
                    );
                }
            }
        }
    }

    pub(super) unsafe fn theme_changed_window(&self) {
        let window = self.changed_window.get();
        if window != 0 {
            unsafe {
                let list = GetDlgItem(window, FILES);
                let header = send(list, LVM_FIRST + 31, 0, 0);
                apply_system_theme(window, list, header, i32::from(self.dark.get()));
                self.color_list(list);
                // RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN
                RedrawWindow(window, ptr::null(), 0, 0x0085);
            }
        }
    }

    pub(super) fn changed_count(&self) -> usize {
        self.results
            .borrow()
            .as_ref()
            .and_then(|results| results.duplicates.as_ref())
            .map_or(0, |result| result.changed.len())
    }

    fn changed_file(&self, index: usize) -> Option<(PathBuf, (u64, u64))> {
        let results = self.results.borrow();
        let id = *results.as_ref()?.duplicates.as_ref()?.changed.get(index)?;
        let view = self.view.borrow();
        let tree = view.tree.as_ref()?;
        Some((
            scan::node_path(&view.root, &tree.nodes, id),
            (tree.serial, tree.nodes[id].reference),
        ))
    }

    pub(super) unsafe fn open_changed_window(&self) {
        if self.changed_count() == 0 || self.search_job.borrow().is_some() {
            return;
        }
        unsafe {
            let mut window = self.changed_window.get();
            if window == 0 {
                let owner = self.window.get();
                let mut bounds: Rect = std::mem::zeroed();
                GetWindowRect(owner, &mut bounds);
                window = CreateWindowExW(
                    0,
                    wide(CLASS).as_ptr(),
                    wide("Changed files").as_ptr(),
                    0x00c8_0000, // WS_CAPTION | WS_SYSMENU
                    bounds.left + 40,
                    bounds.top + 55,
                    self.px(640),
                    self.px(310),
                    owner,
                    0,
                    self.instance,
                    self as *const App as *const c_void,
                );
            }
            if window == 0 {
                self.changed_window.set(0);
                self.status("Could not open the changed files list.");
            } else {
                ShowWindow(window, 5);
                SetFocus(GetDlgItem(window, FILES));
            }
        }
    }

    pub(super) unsafe fn close_changed_window(&self) {
        let window = self.changed_window.get();
        if window != 0 {
            unsafe { DestroyWindow(window) };
        }
    }

    pub(super) unsafe fn dispatch_changed_message(&self, message: &mut Message) -> bool {
        let window = self.changed_window.get();
        unsafe {
            if window == 0 || (message.window != window && IsChild(window, message.window) == 0) {
                return false;
            }
            if message.message == WM_KEYDOWN && message.wparam == 0x1b {
                self.close_changed_window();
            } else if message.message == WM_KEYDOWN
                && message.wparam == 0x0d
                && message.window != GetDlgItem(window, FILES)
            {
                // Dialog navigation does not press an owner-drawn button on Enter.
                send(message.window, 0x00f5, 0, 0); // BM_CLICK
            } else if IsDialogMessageW(window, message) == 0 {
                TranslateMessage(message);
                DispatchMessageW(message);
            }
        }
        true
    }
}

unsafe fn create_controls(window: Handle, app: &App) -> bool {
    unsafe {
        let control = |kind, label, style, id: i32| {
            let handle = CreateWindowExW(
                0,
                wide(kind).as_ptr(),
                wide(label).as_ptr(),
                style | WS_VISIBLE | WS_CHILD | WS_TABSTOP,
                0,
                0,
                0,
                0,
                window,
                id as Handle,
                app.instance,
                ptr::null(),
            );
            handle
        };
        let list = control("SysListView32", "Changed files", 0x100d, FILES);
        // BS_OWNERDRAW
        let reveal = control("Button", "Show in Explorer", 0x000b, REVEAL);
        let recheck = control("Button", "Recheck changed files", 0x000b, RECHECK);
        let close = control("Button", "Close", 0x000b, CLOSE);
        if [list, reveal, recheck, close].contains(&0) {
            return false;
        }
        let data = app as *const App as usize;
        for button in [reveal, recheck, close] {
            SetWindowSubclass(button, style::button_proc, 1, data);
        }
        let header = send(list, LVM_FIRST + 31, 0, 0);
        SetWindowSubclass(header, header_proc, 1, data);
        app.update_changed_fonts();
        let path = wide("Path");
        let column = ListColumn {
            mask: 6,
            format: 0,
            width: 596,
            text: path.as_ptr(),
            text_capacity: 0,
            subitem: 0,
        };
        send(list, 0x2005, 1, 0);
        send(list, LVM_FIRST + 54, 0, 0x4020); // Full row select and label tips.
        if send(
            list,
            LVM_FIRST + 97,
            0,
            &column as *const ListColumn as isize,
        ) < 0
        {
            return false;
        }
        EnableWindow(reveal, 0);
        send(list, LVM_FIRST + 47, app.changed_count(), 0);
        let first = ListItem {
            mask: 8,
            item: 0,
            subitem: 0,
            state: 3,
            state_mask: 3,
            text: ptr::null_mut(),
            text_capacity: 0,
            image: 0,
            param: 0,
            indent: 0,
        };
        send(list, LVM_FIRST + 43, 0, &first as *const ListItem as isize);
        arrange(window, app);
        app.theme_changed_window();
        true
    }
}

unsafe fn arrange(window: Handle, app: &App) {
    unsafe {
        let mut size: Rect = std::mem::zeroed();
        GetClientRect(window, &mut size);
        let px = |dip| app.px(dip);
        let y = (size.bottom - px(38)).max(px(10));
        let list = GetDlgItem(window, FILES);
        let width = (size.right - px(20)).max(0);
        MoveWindow(list, px(10), px(10), width, (y - px(18)).max(0), 1);
        let column = (size.right - px(42)).max(0);
        send(list, LVM_FIRST + 30, 0, column as isize);
        for (id, x, width) in [
            (REVEAL, px(10), px(126)),
            (RECHECK, px(144), px(166)),
            (CLOSE, (size.right - px(86)).max(px(318)), px(76)),
        ] {
            MoveWindow(GetDlgItem(window, id), x, y, width, px(28), 1);
        }
    }
}

unsafe fn selection(window: Handle) -> Option<usize> {
    let index = unsafe { send(GetDlgItem(window, FILES), LVM_FIRST + 12, usize::MAX, 2) };
    usize::try_from(index).ok()
}

unsafe fn reveal(window: Handle, app: &App) {
    let Some((path, snapshot)) =
        (unsafe { selection(window) }).and_then(|index| app.changed_file(index))
    else {
        return;
    };
    if let Err(error) = crate::shell::reveal(app.window.get(), &path, snapshot) {
        unsafe {
            MessageBoxW(
                window,
                wide(&error).as_ptr(),
                wide("FileHarbor").as_ptr(),
                0x10,
            )
        };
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
            SetWindowLongPtrW(window, GWLP_USERDATA, params.data as isize);
            (&*(params.data as *const App)).changed_window.set(window);
        }
        let app = GetWindowLongPtrW(window, GWLP_USERDATA) as *const App;
        if let Some(app) = app.as_ref() {
            match message {
                WM_CREATE => return if create_controls(window, app) { 0 } else { -1 },
                WM_SIZE => arrange(window, app),
                0x0014 => {
                    // WM_ERASEBKGND
                    let mut area: Rect = std::mem::zeroed();
                    GetClientRect(window, &mut area);
                    super::paint::fill(wparam as Handle, &area, app.palette().window);
                    return 1;
                }
                0x002b if lparam != 0 => {
                    // WM_DRAWITEM
                    app.draw_button(&mut *(lparam as *mut DrawItem));
                    return 1;
                }
                WM_DESTROY => app.changed_window.set(0),
                WM_COMMAND => match (wparam & 0xffff) as i32 {
                    REVEAL => reveal(window, app),
                    RECHECK => app.recheck_changed(),
                    CLOSE => app.close_changed_window(),
                    _ => return DefWindowProcW(window, message, wparam, lparam),
                },
                WM_NOTIFY if lparam != 0 => {
                    let notification = &*(lparam as *const Notification);
                    if notification.id == FILES as usize {
                        match notification.code {
                            -177 => {
                                let item = &mut (*(lparam as *mut DisplayInfo)).item;
                                if item.mask & 1 != 0
                                    && !item.text.is_null()
                                    && item.text_capacity > 0
                                {
                                    let buffer = std::slice::from_raw_parts_mut(
                                        item.text,
                                        item.text_capacity as usize,
                                    );
                                    let mut len = 0;
                                    if let Some((path, _)) = usize::try_from(item.item)
                                        .ok()
                                        .and_then(|index| app.changed_file(index))
                                    {
                                        use std::os::windows::ffi::OsStrExt;
                                        for unit in
                                            path.as_os_str().encode_wide().take(buffer.len() - 1)
                                        {
                                            buffer[len] = unit;
                                            len += 1;
                                        }
                                    }
                                    buffer[len] = 0;
                                }
                            }
                            -101 | -115 => {
                                EnableWindow(
                                    GetDlgItem(window, REVEAL),
                                    i32::from(selection(window).is_some()),
                                );
                            }
                            -3 => reveal(window, app),
                            _ => {}
                        }
                    }
                }
                WM_CLOSE => app.close_changed_window(),
                _ => return DefWindowProcW(window, message, wparam, lparam),
            }
            return 0;
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}
