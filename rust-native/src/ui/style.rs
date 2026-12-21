use super::paint::{self, Mask};
use super::theme::Palette;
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
    fn GetFocus() -> Handle;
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
    /// Regular 12 px, semibold 12 px, semibold 13 px and semibold 15 px Selawik.
    fonts: Cell<[Handle; 4]>,
    /// The same sizes and weights in Segoe UI, for text Selawik has no characters for.
    fallback: Cell<[Handle; 4]>,
    hovered: Cell<Handle>,
}

fn scale(dip: i32, dpi: i32) -> i32 {
    (dip as i64 * dpi as i64 + 48).div_euclid(96) as i32
}

unsafe fn create_font(dpi: i32, size: i32, weight: i32, face: &str) -> Handle {
    unsafe {
        CreateFontW(
            -scale(size, dpi),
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
            5, // CLEARTYPE_QUALITY
            0,
            wide(face).as_ptr(),
        )
    }
}

/// The design fonts and their Segoe UI twins. Selawik's semibold is a family of its own.
unsafe fn fonts(dpi: i32) -> ([Handle; 4], [Handle; 4]) {
    let sizes = [(12, 400), (12, 600), (13, 600), (15, 600)];
    unsafe {
        let design = sizes.map(|(size, weight)| {
            let face = if weight == 400 {
                "Selawik"
            } else {
                "Selawik Semibold"
            };
            create_font(dpi, size, weight, face)
        });
        let fallback = sizes.map(|(size, weight)| create_font(dpi, size, weight, "Segoe UI"));
        paint::set_fallback(design.into_iter().zip(fallback).collect());
        (design, fallback)
    }
}

impl Style {
    pub(super) unsafe fn new() -> Self {
        unsafe {
            SetProcessDpiAwarenessContext(-4); // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2
            let dpi = GetDpiForSystem() as i32;
            // Private to this process; Windows releases the fonts when it exits.
            for data in [paint::SELAWIK, paint::SELAWIK_SEMIBOLD] {
                AddFontMemResourceEx(data.as_ptr(), data.len() as u32, ptr::null_mut(), &mut 0);
            }
            let (fonts, fallback) = fonts(dpi);
            Self {
                dpi: Cell::new(dpi),
                fonts: Cell::new(fonts),
                fallback: Cell::new(fallback),
                hovered: Cell::new(0),
            }
        }
    }
}

impl Drop for Style {
    fn drop(&mut self) {
        for font in self.fonts.get().into_iter().chain(self.fallback.get()) {
            unsafe { DeleteObject(font) };
        }
    }
}

/// How an owner-drawn button looks.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    Standard,
    Primary,
    Stop,
    Tab,
    Banner,
    Close,
}

impl App {
    pub(super) fn px(&self, dip: i32) -> i32 {
        scale(dip, self.style.dpi.get())
    }

    fn style_font(&self, index: usize) -> Handle {
        let font = self.style.fonts.get()[index];
        if font != 0 {
            font
        } else {
            unsafe { GetStockObject(17) }
        }
    }

    pub(super) fn font(&self) -> Handle {
        self.style_font(0)
    }

    /// The Segoe UI twin of a design font, for lists that draw text themselves.
    pub(super) fn fallback_font(&self, index: usize) -> Handle {
        self.style.fallback.get()[index]
    }

    /// An edit shows its text in Selawik when it can, otherwise in Segoe UI.
    pub(super) unsafe fn fit_edit_fonts(&self) {
        let c = self.controls.get();
        for edit in [c.edit, c.extension] {
            if edit == 0 {
                continue;
            }
            unsafe {
                let font = paint::font_for(self.font(), &window_text(edit));
                if send(edit, 0x0031, 0, 0) as Handle != font {
                    // WM_GETFONT differs: switch without a redraw flicker of the old text.
                    send(edit, WM_SETFONT, font as usize, 1);
                }
            }
        }
    }

    pub(super) fn medium_font(&self) -> Handle {
        self.style_font(1)
    }

    pub(super) fn name_font(&self) -> Handle {
        self.style_font(2)
    }

    pub(super) fn heading_font(&self) -> Handle {
        self.style_font(3)
    }

    pub(super) fn palette(&self) -> &'static Palette {
        if self.dark.get() {
            &theme::DARK
        } else {
            &theme::LIGHT
        }
    }

    pub(super) unsafe fn change_dpi(&self, dpi: i32, bounds: &Rect) {
        unsafe {
            self.style.dpi.set(dpi);
            let (fonts, fallback) = fonts(dpi);
            let old = self.style.fonts.replace(fonts);
            let old_fallback = self.style.fallback.replace(fallback);
            let c = self.controls.get();
            for control in [
                c.edit,
                c.location,
                c.scan,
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
                c.choose,
                c.elevate,
                c.dismiss,
                send(c.list, LVM_FIRST + 31, 0, 0),
            ] {
                send(control, WM_SETFONT, self.font() as usize, 1);
            }
            self.update_changed_fonts();
            self.fit_edit_fonts();
            for font in old.into_iter().chain(old_fallback) {
                DeleteObject(font);
            }
            self.update_icon();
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

    fn look(&self, id: usize) -> Look {
        match id {
            ID_SCAN => match self.scan_cancellation() {
                Some(_) => Look::Stop,
                None => Look::Primary,
            },
            ID_BACK | ID_IMAGES | ID_DUPLICATES | ID_CHANGED | ID_EXTENSION_MENU | ID_FILTER
            | ID_COLUMNS => Look::Tab,
            ID_ELEVATE => Look::Banner,
            ID_DISMISS => Look::Close,
            _ => Look::Standard,
        }
    }

    /// The icon left of the label, its colour role and its size in dips.
    fn button_icon(&self, id: usize, label: &[u16]) -> Option<(&'static Mask, u32, i32)> {
        let colors = self.palette();
        Some(match id {
            ID_LOCATION | ID_CHOOSE => (paint::OPEN_FOLDER, colors.open_folder, 16),
            ID_SCAN if self.scan_cancellation().is_some() => (paint::STOP, colors.stop_text, 12),
            ID_SCAN if String::from_utf16_lossy(label) == "Rescan" => {
                (paint::RESCAN, colors.on_accent, 14)
            }
            ID_FILTER => (paint::SEARCH, colors.tab_text, 13),
            ID_MORE => (paint::GEAR, colors.icon, 14),
            ID_DISMISS => (paint::CLOSE, colors.banner_close, 12),
            _ => return None,
        })
    }

    /// Width of a toolbar or tab button with its label, icon and padding.
    pub(super) unsafe fn button_width(&self, id: usize, label: &str) -> i32 {
        let label: Vec<u16> = label.encode_utf16().collect();
        let mut width = self.px(20);
        if let Some((_, _, size)) = self.button_icon(id, &label) {
            width += self.px(size);
            if !label.is_empty() {
                width += self.px(6);
            }
        }
        if id == ID_LOCATION {
            width += self.px(16);
        }
        if !label.is_empty() {
            unsafe {
                let dc = GetDC(self.window.get());
                let font = if self.look(id) == Look::Primary {
                    self.medium_font()
                } else {
                    self.font()
                };
                width += paint::with_font(dc, font, || paint::text_width(dc, &label));
                ReleaseDC(self.window.get(), dc);
            }
        }
        width
    }

    /// The colour behind a button, which shows at its rounded corners.
    fn button_backdrop(&self, item: &DrawItem) -> u32 {
        let colors = self.palette();
        let id = item.id as usize;
        if self.changed_window.get() != 0
            && unsafe { GetParent(item.window) } == self.changed_window.get()
        {
            return colors.window;
        }
        match id {
            ID_CHOOSE => colors.window,
            ID_ELEVATE | ID_DISMISS => colors.banner,
            _ => colors.bar,
        }
    }

    pub(super) unsafe fn draw_button(&self, item: &mut DrawItem) {
        unsafe {
            let colors = self.palette();
            let id = item.id as usize;
            let disabled = item.state & 4 != 0;
            let pressed = item.state & 1 != 0;
            let hover = self.style.hovered.get() == item.window && !disabled;
            let focused = item.state & 16 != 0 && item.state & 0x200 == 0;
            // Settings and Dismiss show only their icon; the text names them for accessibility.
            let label = if id == ID_MORE || id == ID_DISMISS {
                Vec::new()
            } else {
                window_text(item.window)
            };
            let mut look = self.look(id);
            if look == Look::Primary && disabled {
                look = Look::Standard;
            }
            let active = look == Look::Tab && self.active_action(id);
            let (fill, border, mut ink) = match look {
                Look::Standard => (
                    if pressed {
                        colors.button_pressed
                    } else if hover {
                        colors.button_hover
                    } else {
                        colors.button
                    },
                    colors.button_line,
                    colors.text,
                ),
                Look::Primary => {
                    let fill = if hover || pressed {
                        colors.accent_hover
                    } else {
                        colors.accent
                    };
                    (fill, fill, colors.on_accent)
                }
                Look::Stop => (colors.stop, colors.stop_line, colors.stop_text),
                Look::Tab => {
                    let fill = if active {
                        colors.tab_active
                    } else if hover || pressed {
                        colors.tab_hover
                    } else {
                        colors.bar
                    };
                    let ink = if active {
                        colors.crumb_last
                    } else {
                        colors.tab_text
                    };
                    (fill, fill, ink)
                }
                Look::Banner => (
                    if hover || pressed {
                        colors.banner_button_line
                    } else {
                        colors.banner_button
                    },
                    colors.banner_button_line,
                    colors.banner_text,
                ),
                Look::Close => {
                    let fill = if hover || pressed {
                        colors.banner_button
                    } else {
                        colors.banner
                    };
                    (fill, fill, colors.banner_close)
                }
            };
            // The active tab is disabled, as it has nothing to switch to, but reads as current.
            if disabled && !active {
                ink = colors.disabled;
            }
            let area = Rect { ..item.area };
            paint::fill(item.dc, &area, self.button_backdrop(item));
            paint::rounded(item.dc, &area, self.px(4), fill, border);
            if focused {
                let ring = Rect {
                    left: area.left + 1,
                    top: area.top + 1,
                    right: area.right - 1,
                    bottom: area.bottom - 1,
                };
                paint::rounded(item.dc, &ring, self.px(3), fill, colors.accent);
            }
            let font = if look == Look::Primary {
                self.medium_font()
            } else {
                self.font()
            };
            let old = SelectObject(item.dc, font);
            let icon = self.button_icon(id, &label);
            let text_width = if label.is_empty() {
                0
            } else {
                paint::text_width(item.dc, &label)
            };
            let mut content = text_width;
            if let Some((_, _, size)) = icon {
                content += self.px(size) + if label.is_empty() { 0 } else { self.px(6) };
            }
            if id == ID_LOCATION {
                content += self.px(16);
            }
            let mut x = area.left + (area.right - area.left - content) / 2;
            let middle = (area.top + area.bottom) / 2;
            if let Some((mask, color, size)) = icon {
                let size = self.px(size);
                let color = if disabled { colors.disabled } else { color };
                paint::icon(item.dc, x, middle - size / 2, size, mask, color);
                x += size + if label.is_empty() { 0 } else { self.px(6) };
            }
            if !label.is_empty() {
                let bounds = Rect {
                    left: x,
                    right: x + text_width,
                    ..area
                };
                paint::text(item.dc, &label, &bounds, ink, 0x0824);
                x += text_width;
            }
            if id == ID_LOCATION {
                let size = self.px(10);
                paint::icon(
                    item.dc,
                    x + self.px(6),
                    middle - size / 2,
                    size,
                    paint::DROPDOWN,
                    colors.dropdown,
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
                    let previous = hovered.replace(window);
                    if previous != 0 {
                        InvalidateRect(previous, ptr::null(), 0);
                    }
                    InvalidateRect(window, ptr::null(), 0);
                }
            }
            0x02a3 | 0x000a if hovered.get() == window => {
                hovered.set(0);
                InvalidateRect(window, ptr::null(), 0);
            }
            0x0014 => return 1, // WM_ERASEBKGND: the owner draws every pixel.
            0x0082 => {
                RemoveWindowSubclass(window, button_proc, id);
            }
            _ => {}
        }
        DefSubclassProc(window, message, wparam, lparam)
    }
}

/// Draws the status bar. Items are separated by " · "; the part after a tab is
/// drawn at the right edge.
unsafe fn paint_status(app: &App, window: Handle, dc: Handle) {
    unsafe {
        let colors = app.palette();
        let mut area: Rect = std::mem::zeroed();
        GetClientRect(window, &mut area);
        paint::fill(dc, &area, colors.status);
        paint::fill(
            dc,
            &Rect {
                bottom: area.top + 1,
                ..area
            },
            colors.bar_line,
        );
        area.top += 1;
        let old = SelectObject(dc, app.font());
        let label = String::from_utf16_lossy(&window_text(window));
        let (left, right) = label.split_once('\t').unwrap_or((&label, ""));
        let pad = app.px(10);
        let mut right_edge = area.right;
        if !right.is_empty() {
            let text: Vec<u16> = right.encode_utf16().collect();
            let width = paint::text_width(dc, &text);
            let bounds = Rect {
                left: (area.right - pad - width).max(area.left),
                right: area.right - pad,
                ..area
            };
            paint::text(dc, &text, &bounds, colors.status_dim, 0x8824);
            right_edge = bounds.left - pad;
        }
        let mut x = area.left;
        let items: Vec<&str> = left.split(" · ").filter(|item| !item.is_empty()).collect();
        for (index, item) in items.iter().enumerate() {
            if x >= right_edge {
                break;
            }
            let text: Vec<u16> = item.encode_utf16().collect();
            let last = index + 1 == items.len();
            let width = paint::text_width(dc, &text);
            let end = if last {
                right_edge
            } else {
                (x + pad + width + pad).min(right_edge)
            };
            let bounds = Rect {
                left: x + pad,
                right: (end - if last { 0 } else { pad }).max(x + pad),
                ..area
            };
            // A long last item such as a path loses its middle, not its end.
            let format = if last { 0xc824 } else { 0x8824 };
            paint::text(dc, &text, &bounds, colors.status_text, format);
            if !last {
                paint::fill(
                    dc,
                    &Rect {
                        left: end - 1,
                        right: end,
                        top: area.top + app.px(5),
                        bottom: area.bottom - app.px(5),
                    },
                    colors.status_line,
                );
            }
            x = end;
        }
        SelectObject(dc, old);
    }
}

/// The text that a path box shows while it does not have the focus:
/// `D:\ › steam › common`, with the last folder in a brighter colour.
pub(super) fn breadcrumb(path: &str) -> Vec<&str> {
    let bytes = path.as_bytes();
    let drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/');
    if !drive {
        return vec![path];
    }
    let mut parts = vec![&path[..3]];
    parts.extend(path[3..].split(['\\', '/']).filter(|part| !part.is_empty()));
    parts
}

unsafe fn paint_edit(app: &App, window: Handle, dc: Handle, focused: bool) {
    unsafe {
        let colors = app.palette();
        let mut area: Rect = std::mem::zeroed();
        GetClientRect(window, &mut area);
        let controls = app.controls.get();
        let text = String::from_utf16_lossy(&window_text(window));
        let old = SelectObject(dc, app.font());
        if text.is_empty() {
            paint::fill(dc, &area, colors.input);
            let hint = if window == controls.extension {
                "e.g. jpg"
            } else {
                "Type a path or pick a drive below"
            };
            let bounds = Rect {
                left: area.left + if focused { app.px(2) } else { 0 },
                ..area
            };
            paint::text(
                dc,
                &wide(hint)[..hint.len()],
                &bounds,
                colors.placeholder,
                0x8824,
            );
        } else if !focused {
            paint::fill(dc, &area, colors.input);
            let parts = breadcrumb(&text);
            let mut x = area.left;
            for (index, part) in parts.iter().enumerate() {
                if index != 0 {
                    let separator: Vec<u16> = " › ".encode_utf16().collect();
                    let width = paint::text_width(dc, &separator);
                    let bounds = Rect {
                        left: x,
                        right: (x + width).min(area.right),
                        ..area
                    };
                    paint::text(dc, &separator, &bounds, colors.crumb_separator, 0x0824);
                    x += width;
                }
                let value: Vec<u16> = part.encode_utf16().collect();
                let width = paint::text_width(dc, &value);
                let last = index + 1 == parts.len() && parts.len() > 1;
                let bounds = Rect {
                    left: x,
                    right: area.right,
                    ..area
                };
                let color = if last {
                    colors.crumb_last
                } else {
                    colors.input_text
                };
                paint::text(dc, &value, &bounds, color, 0x8824);
                x += width;
                if x >= area.right {
                    break;
                }
            }
        }
        SelectObject(dc, old);
    }
}

// The edit controls have no border of their own: the window draws their box.
// Without focus the path box shows a breadcrumb, and an empty box shows a hint.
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
            // WM_SETFOCUS, WM_KILLFOCUS
            0x0007 | 0x0008 => {
                let result = DefSubclassProc(window, message, wparam, lparam);
                InvalidateRect(window, ptr::null(), 1);
                return result;
            }
            // WM_PAINT
            0x000f => {
                let focused = GetFocus() == window;
                let empty = GetWindowTextLengthW(window) == 0;
                let breadcrumb = !focused && window == app.controls.get().edit;
                if empty || breadcrumb {
                    if focused {
                        let result = DefSubclassProc(window, message, wparam, lparam);
                        HideCaret(window);
                        let dc = GetDC(window);
                        if dc != 0 {
                            paint_edit(app, window, dc, true);
                            ReleaseDC(window, dc);
                        }
                        ShowCaret(window);
                        return result;
                    }
                    let mut paint: Paint = std::mem::zeroed();
                    let dc = BeginPaint(window, &mut paint);
                    if dc != 0 {
                        paint_edit(app, window, dc, false);
                        EndPaint(window, &paint);
                    }
                    return 0;
                }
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
    use super::{breadcrumb, scale};

    #[test]
    fn main_control_sizes_follow_system_dpi() {
        for (dpi, expected) in [
            (96, [12, 24, 26, 40]),
            (120, [15, 30, 33, 50]),
            (144, [18, 36, 39, 60]),
        ] {
            assert_eq!([12, 24, 26, 40].map(|dip| scale(dip, dpi)), expected);
        }
    }

    #[test]
    fn breadcrumb_splits_drive_paths_only() {
        assert_eq!(breadcrumb(r"D:\steam\common"), [r"D:\", "steam", "common"]);
        assert_eq!(breadcrumb(r"D:\"), [r"D:\"]);
        assert_eq!(breadcrumb(r"C:/Users/"), ["C:/", "Users"]);
        assert_eq!(breadcrumb(r"\\server\share"), [r"\\server\share"]);
    }
}
