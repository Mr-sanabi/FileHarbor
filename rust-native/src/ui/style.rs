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
    fn GetWindowRect(window: Handle, rect: *mut Rect) -> i32;
    fn GetWindowDC(window: Handle) -> Handle;
    fn GetDC(window: Handle) -> Handle;
    fn ReleaseDC(window: Handle, dc: Handle) -> i32;
    fn HideCaret(window: Handle) -> i32;
    fn ShowCaret(window: Handle) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn AddFontMemResourceEx(
        data: *const u8,
        size: u32,
        reserved: *mut c_void,
        count: *mut u32,
    ) -> Handle;
    fn RemoveFontMemResourceEx(resource: Handle) -> i32;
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
    fn GetTextExtentPoint32W(dc: Handle, text: *const u16, len: i32, size: *mut Point) -> i32;
    fn GetGlyphIndicesW(
        dc: Handle,
        text: *const u16,
        len: i32,
        glyphs: *mut u16,
        flags: u32,
    ) -> u32;
}

const GEIST: &[u8] = include_bytes!("../../assets/fonts/Geist/Geist-Regular.ttf");
const GEIST_MEDIUM: &[u8] = include_bytes!("../../assets/fonts/Geist/Geist-Medium.ttf");
const IOSKELEY: &[u8] = include_bytes!("../../assets/fonts/IoskeleyMono/IoskeleyMono-Regular.ttf");

pub(super) struct Style {
    dpi: Cell<i32>,
    font: Cell<Handle>,
    medium: Cell<Handle>,
    numeric: Cell<Handle>,
    resources: [Handle; 3],
    hovered: Cell<Handle>,
    pub(super) divider: Handle,
    pub(super) light_divider: Handle,
}

fn scale(dip: i32, dpi: i32) -> i32 {
    (dip as i64 * dpi as i64 + 48).div_euclid(96) as i32
}

unsafe fn create_font(dpi: i32, face: &str, weight: i32) -> Handle {
    unsafe {
        CreateFontW(
            -scale(14, dpi),
            0,
            0,
            0,
            weight,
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

unsafe fn fonts(dpi: i32, resources: &[Handle; 3]) -> [Handle; 3] {
    let regular = if resources[0] != 0 {
        "Geist"
    } else {
        "Segoe UI"
    };
    let medium = if resources[1] != 0 {
        "Geist Medium"
    } else {
        regular
    };
    let numeric = if resources[2] != 0 {
        "Ioskeley Mono"
    } else {
        regular
    };
    unsafe {
        [
            create_font(dpi, regular, 400),
            create_font(dpi, medium, 500),
            create_font(dpi, numeric, 400),
        ]
    }
}

impl Style {
    pub(super) unsafe fn new() -> Self {
        unsafe {
            SetProcessDpiAwarenessContext(-4); // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2
            let dpi = GetDpiForSystem() as i32;
            let resources = [GEIST, GEIST_MEDIUM, IOSKELEY].map(|data| {
                AddFontMemResourceEx(data.as_ptr(), data.len() as u32, ptr::null_mut(), &mut 0)
            });
            let [font, medium, numeric] = fonts(dpi, &resources);
            Self {
                dpi: Cell::new(dpi),
                font: Cell::new(font),
                medium: Cell::new(medium),
                numeric: Cell::new(numeric),
                resources,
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
            self.font.get(),
            self.medium.get(),
            self.numeric.get(),
            self.divider,
            self.light_divider,
        ] {
            unsafe { DeleteObject(object) };
        }
        for resource in self.resources.into_iter().filter(|&handle| handle != 0) {
            unsafe { RemoveFontMemResourceEx(resource) };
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

    pub(super) fn medium_font(&self) -> Handle {
        let font = self.style.medium.get();
        if font != 0 {
            font
        } else {
            self.font()
        }
    }

    pub(super) unsafe fn select_numeric_font(&self, dc: Handle, text: &[u16]) {
        let font = self.style.numeric.get();
        let mut glyphs = [0; 48];
        unsafe {
            if font != 0 && text.len() <= glyphs.len() {
                SelectObject(dc, font);
                let result =
                    GetGlyphIndicesW(dc, text.as_ptr(), text.len() as i32, glyphs.as_mut_ptr(), 1);
                if result != u32::MAX && !glyphs[..text.len()].contains(&0xffff) {
                    return;
                }
            }
            SelectObject(dc, self.font());
        }
    }

    pub(super) unsafe fn change_dpi(&self, dpi: i32, bounds: &Rect) {
        unsafe {
            self.style.dpi.set(dpi);
            let [font, medium, numeric] = fonts(dpi, &self.style.resources);
            let old = [
                self.style.font.replace(font),
                self.style.medium.replace(medium),
                self.style.numeric.replace(numeric),
            ];
            let c = self.controls.get();
            for control in [
                c.edit,
                c.location,
                c.scan,
                c.theme,
                c.extension_menu,
                c.extension,
                c.filter,
                c.images,
                c.duplicates,
                c.back,
                c.more,
                c.changed,
                c.columns,
                c.list,
                c.status,
                send(c.list, LVM_FIRST + 31, 0, 0),
            ] {
                send(control, WM_SETFONT, self.font() as usize, 1);
            }
            self.update_changed_fonts();
            for font in old {
                DeleteObject(font);
            }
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
            let working = id == ID_SCAN && self.scan_cancellation().is_some();
            let active = self.active_action(id);
            let accent = if dark { 0xffc477 } else { 0xad5900 };
            if active {
                fill = if dark { 0x453526 } else { 0xffe6cc };
                text = accent;
            } else if id == ID_SCAN && !working && !disabled {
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
                ID_THEME | ID_MORE | ID_BACK | ID_IMAGES | ID_DUPLICATES | ID_COLUMNS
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
            let label = match id {
                ID_THEME => Vec::new(),
                ID_MORE => vec![0x2026],
                _ => window_text(item.window),
            };
            let old = SelectObject(item.dc, self.medium_font());
            let mut rect = Rect { ..item.area };
            let mut flags = 0x25;
            if let Some(icon) = super::icons::for_button(id, working) {
                let mut extent: Rect = std::mem::zeroed();
                if !label.is_empty() {
                    DrawTextW(
                        item.dc,
                        label.as_ptr(),
                        label.len() as i32,
                        &mut extent,
                        0x420,
                    );
                }
                let size = self.px(16);
                let space = if label.is_empty() {
                    size
                } else {
                    size + self.px(6)
                };
                rect.left += ((rect.right - rect.left - extent.right - space) / 2).max(0);
                super::icons::draw(
                    item.dc,
                    rect.left,
                    rect.top + (rect.bottom - rect.top - size) / 2,
                    size,
                    icon,
                    text,
                    fill,
                );
                rect.left += space;
                flags = 0x24;
            }
            if !label.is_empty() {
                DrawTextW(
                    item.dc,
                    label.as_ptr(),
                    label.len() as i32,
                    &mut rect,
                    flags,
                );
            }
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
        let app = &*(data as *const App);
        let hovered = &app.style.hovered;
        match message {
            // The first click already dispatched the scan action.
            0x0203 if window == app.controls.get().scan => return 0, // WM_LBUTTONDBLCLK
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

unsafe fn paint_status(app: &App, window: Handle, dc: Handle) {
    unsafe {
        let mut area: Rect = std::mem::zeroed();
        GetClientRect(window, &mut area);
        let (brush, color) = if app.dark.get() {
            (app.background, DARK_TEXT)
        } else {
            (GetSysColorBrush(15), GetSysColor(18))
        };
        FillRect(dc, &area, brush);
        SetBkMode(dc, 1);
        SetTextColor(dc, color);
        let old_font = SelectObject(dc, app.font());
        let label = String::from_utf16_lossy(&window_text(window));
        let mut remaining = label.as_str();
        while !remaining.is_empty() && area.left < area.right {
            let end = remaining
                .find(char::is_whitespace)
                .unwrap_or(remaining.len());
            let word = &remaining[..end];
            let part = word.trim_matches(['(', ')']);
            let numeric = part.bytes().any(|byte| byte.is_ascii_digit())
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || b".,%+-".contains(&byte));
            let end_with_space = end
                + remaining[end..]
                    .find(|character: char| !character.is_whitespace())
                    .unwrap_or(remaining.len() - end);
            let text: Vec<u16> = remaining[..end_with_space].encode_utf16().collect();
            if numeric {
                app.select_numeric_font(dc, &text);
            } else {
                SelectObject(dc, app.font());
            }
            let mut size = Point { x: 0, y: 0 };
            GetTextExtentPoint32W(dc, text.as_ptr(), text.len() as i32, &mut size);
            let mut bounds = Rect { ..area };
            DrawTextW(dc, text.as_ptr(), text.len() as i32, &mut bounds, 0x8824);
            area.left += size.x;
            remaining = &remaining[end_with_space..];
        }
        SelectObject(dc, old_font);
    }
}

// Windows draws a light sunken border around an edit control in both themes, and its
// text hint needs Common Controls 6.
pub(super) unsafe extern "system" fn edit_proc(
    window: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
    id: usize,
    data: usize,
) -> isize {
    unsafe {
        let app = &*(data as *const App);
        match message {
            0x0082 => {
                RemoveWindowSubclass(window, edit_proc, id);
            }
            // WM_NCPAINT
            0x0085 if app.dark.get() => {
                let mut bounds: Rect = std::mem::zeroed();
                GetWindowRect(window, &mut bounds);
                let dc = GetWindowDC(window);
                if dc != 0 {
                    let mut edge = Rect {
                        left: 0,
                        top: 0,
                        right: bounds.right - bounds.left,
                        bottom: bounds.bottom - bounds.top,
                    };
                    FrameRect(dc, &edge, app.style.divider);
                    edge = Rect {
                        left: 1,
                        top: 1,
                        right: edge.right - 1,
                        bottom: edge.bottom - 1,
                    };
                    FrameRect(dc, &edge, app.surface);
                    ReleaseDC(window, dc);
                }
                return 0;
            }
            // WM_PAINT
            0x000f
                if window == app.controls.get().extension && GetWindowTextLengthW(window) == 0 =>
            {
                let result = DefSubclassProc(window, message, wparam, lparam);
                let mut area: Rect = std::mem::zeroed();
                GetClientRect(window, &mut area);
                area.left += app.px(4);
                HideCaret(window);
                let dc = GetDC(window);
                if dc != 0 {
                    let font = SelectObject(dc, app.font());
                    SetBkMode(dc, 1);
                    SetTextColor(dc, if app.dark.get() { 0x949494 } else { 0x727272 });
                    DrawTextW(dc, wide("e.g. jpg").as_ptr(), -1, &mut area, 0x0820);
                    SelectObject(dc, font);
                    ReleaseDC(window, dc);
                }
                ShowCaret(window);
                return result;
            }
            _ => {}
        }
        DefSubclassProc(window, message, wparam, lparam)
    }
}

pub(super) unsafe extern "system" fn status_proc(
    window: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
    id: usize,
    data: usize,
) -> isize {
    unsafe {
        let app = &*(data as *const App);
        match message {
            0x0082 => {
                RemoveWindowSubclass(window, status_proc, id);
            }
            0x0014 => return 1, // WM_ERASEBKGND
            0x000f => {
                let mut paint: Paint = std::mem::zeroed();
                let dc = BeginPaint(window, &mut paint);
                if dc != 0 {
                    paint_status(app, window, dc);
                    EndPaint(window, &paint);
                }
                return 0;
            }
            0x0318 => {
                paint_status(app, window, wparam as Handle);
                return 0;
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
