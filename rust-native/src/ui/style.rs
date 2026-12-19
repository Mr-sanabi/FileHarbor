use super::*;

#[repr(C)]
struct MouseTracking {
    size: u32,
    flags: u32,
    window: Handle,
    timeout: u32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn SetProcessDpiAwarenessContext(context: Handle) -> i32;
    fn GetDpiForSystem() -> u32;
    fn SetWindowPos(hwnd: Handle, after: Handle, x: i32, y: i32, w: i32, h: i32, flags: u32)
        -> i32;
    fn TrackMouseEvent(event: *mut MouseTracking) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateFontW(
        height: i32,
        width: i32,
        escapement: i32,
        orientation: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strikeout: u32,
        charset: u32,
        precision: u32,
        clip: u32,
        quality: u32,
        pitch: u32,
        face: *const u16,
    ) -> Handle;
}

pub(super) struct Style {
    dpi: Cell<i32>,
    font: Cell<Handle>,
    icons: Cell<Handle>,
    hovered: Cell<Handle>,
    pub(super) divider: Handle,
    pub(super) light_divider: Handle,
}

fn scale(dip: i32, dpi: i32) -> i32 {
    (dip as i64 * dpi as i64 + 48).div_euclid(96) as i32
}

unsafe fn create_font(dpi: i32, face: &str, height: i32) -> Handle {
    unsafe {
        CreateFontW(
            -scale(height, dpi),
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            1,
            0,
            0,
            5,
            0,
            wide(face).as_ptr(),
        )
    }
}

impl Style {
    pub(super) unsafe fn new() -> Self {
        unsafe {
            SetProcessDpiAwarenessContext(-4); // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2
            let dpi = GetDpiForSystem() as i32;
            Self {
                dpi: Cell::new(dpi),
                font: Cell::new(create_font(dpi, "Segoe UI", 14)),
                icons: Cell::new(create_font(dpi, "Segoe MDL2 Assets", 15)),
                hovered: Cell::new(0),
                divider: CreateSolidBrush(0x414141),
                light_divider: CreateSolidBrush(0xdfdcd9),
            }
        }
    }
}

impl Drop for Style {
    fn drop(&mut self) {
        for object in [
            self.icons.get(),
            self.font.get(),
            self.divider,
            self.light_divider,
        ] {
            unsafe { DeleteObject(object) };
        }
    }
}

impl App {
    pub(super) fn px(&self, dip: i32) -> i32 {
        scale(dip, self.style.dpi.get())
    }

    pub(super) fn font(&self) -> Handle {
        if self.style.font.get() != 0 {
            self.style.font.get()
        } else {
            unsafe { GetStockObject(17) }
        }
    }

    pub(super) unsafe fn change_dpi(&self, dpi: i32, bounds: &Rect) {
        unsafe {
            self.style.dpi.set(dpi);
            let old = self.style.font.replace(create_font(dpi, "Segoe UI", 14));
            DeleteObject(
                self.style
                    .icons
                    .replace(create_font(dpi, "Segoe MDL2 Assets", 15)),
            );
            for button in self.drives.get().into_iter().filter(|&b| b != 0) {
                send(button, WM_SETFONT, self.font() as usize, 1);
            }
            let c = self.controls.get();
            for control in [
                c.edit,
                c.browse,
                c.scan,
                c.stop,
                c.theme,
                c.extension_label,
                c.extension,
                c.filter,
                c.images,
                c.duplicates,
                c.back,
                c.reveal,
                c.changed,
                c.columns,
                c.list,
                c.status,
                send(c.list, LVM_FIRST + 31, 0, 0),
            ] {
                send(control, WM_SETFONT, self.font() as usize, 1);
            }
            DeleteObject(old);
            SetWindowPos(
                self.window.get(),
                0,
                bounds.left,
                bounds.top,
                bounds.right - bounds.left,
                bounds.bottom - bounds.top,
                0x0014,
            );
            self.layout();
        }
    }

    pub(super) unsafe fn draw_button(&self, item: &mut DrawItem) {
        unsafe {
            let dark = self.dark.get();
            let disabled = item.state & 4 != 0;
            let pressed = item.state & 1 != 0;
            let hover = self.style.hovered.get() == item.window;
            let focused = item.state & 16 != 0 && item.state & 0x200 == 0;
            let (mut fill, mut text) = match (dark, disabled, pressed, hover) {
                (true, true, ..) => (DARK_SURFACE, 0x949494),
                (true, _, true, _) => (0x584535, DARK_TEXT),
                (true, .., true) => (0x404040, DARK_TEXT),
                (true, ..) => (0x303030, DARK_TEXT),
                (false, true, ..) => (0xeaeaea, 0x727272),
                (false, _, true, _) => (0xf9dfc3, LIGHT_TEXT),
                (false, .., true) => (0xffecda, LIGHT_TEXT),
                (false, ..) => (0xffffff, LIGHT_TEXT),
            };
            let id = item.id as usize;
            let active = self.active_action(id);
            let accent = if dark { 0xffc477 } else { 0xad5900 };
            if active {
                fill = if dark { 0x453526 } else { 0xffe6cc };
                text = accent;
            } else if id == ID_SCAN && !disabled {
                (fill, text) = match (dark, pressed, hover) {
                    (true, true, _) => (0xf3a358, 0x21170a),
                    (true, _, true) => (0xffd49f, 0x21170a),
                    (true, ..) => (accent, 0x21170a),
                    (false, true, _) => (0x703700, 0xffffff),
                    (false, _, true) => (0xc26c07, 0xffffff),
                    (false, ..) => (accent, 0xffffff),
                };
            } else if matches!(
                id,
                ID_THEME | ID_BACK | ID_IMAGES | ID_DUPLICATES | ID_STOP | ID_REVEAL | ID_COLUMNS
            ) && (!hover || disabled)
                && !pressed
            {
                fill = if dark {
                    DARK_BACKGROUND
                } else {
                    GetSysColor(15)
                };
            }
            let brush = CreateSolidBrush(fill);
            FillRect(item.dc, &item.area, brush);
            DeleteObject(brush);
            if active {
                let line = Rect {
                    top: item.area.bottom - self.px(2),
                    ..item.area
                };
                let brush = CreateSolidBrush(accent);
                FillRect(item.dc, &line, brush);
                DeleteObject(brush);
            }
            if focused {
                let focus = CreateSolidBrush(if dark { 0xffc477 } else { 0xad5900 });
                FrameRect(item.dc, &item.area, focus);
                DeleteObject(focus);
            }
            SetBkMode(item.dc, 1);
            SetTextColor(item.dc, text);
            let label = window_text(item.window);
            let old = SelectObject(item.dc, self.font());
            let mut rect = Rect { ..item.area };
            let mut flags = 0x25;
            if let Some(glyph) = toolbar::glyph(id) {
                let mut extent: Rect = std::mem::zeroed();
                DrawTextW(
                    item.dc,
                    label.as_ptr(),
                    label.len() as i32,
                    &mut extent,
                    0x420,
                );
                let space = self.px(22);
                rect.left += ((rect.right - rect.left - extent.right - space) / 2).max(0);
                SelectObject(item.dc, self.style.icons.get());
                DrawTextW(item.dc, &glyph, 1, &mut rect, 0x24);
                SelectObject(item.dc, self.font());
                rect.left += space;
                flags = 0x24;
            }
            DrawTextW(
                item.dc,
                label.as_ptr(),
                label.len() as i32,
                &mut rect,
                flags,
            );
            SelectObject(item.dc, old);
        }
    }
}

pub(super) unsafe extern "system" fn button_proc(
    window: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
    id: usize,
    data: usize,
) -> isize {
    unsafe {
        let hovered = &(*(data as *const App)).style.hovered;
        match message {
            0x0200 if hovered.get() != window => {
                let mut tracking = MouseTracking {
                    size: size_of::<MouseTracking>() as u32,
                    flags: 2, // TME_LEAVE
                    window,
                    timeout: 0,
                };
                if TrackMouseEvent(&mut tracking) != 0 {
                    hovered.set(window);
                    InvalidateRect(window, ptr::null(), 0);
                }
            }
            0x02a3 | 0x000a if hovered.get() == window => {
                hovered.set(0);
                InvalidateRect(window, ptr::null(), 0);
            }
            0x0082 => {
                RemoveWindowSubclass(window, button_proc, id);
            }
            _ => {}
        }
        DefSubclassProc(window, message, wparam, lparam)
    }
}

#[cfg(test)]
mod tests {
    use super::scale;

    #[test]
    fn main_control_sizes_follow_system_dpi() {
        for (dpi, expected) in [
            (96, [14, 16, 24, 30]),
            (120, [18, 20, 30, 38]),
            (144, [21, 24, 36, 45]),
        ] {
            assert_eq!([14, 16, 24, 30].map(|dip| scale(dip, dpi)), expected);
        }
    }
}
