//! GDI drawing helpers for the owner-drawn parts of the window.

use super::{
    DrawTextW, FillRect, GetStockObject, Handle, Rect, SelectObject, SetBkMode, SetTextColor,
};

use std::cell::RefCell;
use std::sync::OnceLock;

/// The design's typeface. It covers Latin text only; other text falls back to Segoe UI,
/// whose metrics Selawik shares.
pub(super) static SELAWIK: &[u8] = include_bytes!("../../assets/fonts/Selawik/selawk.ttf");
pub(super) static SELAWIK_SEMIBOLD: &[u8] =
    include_bytes!("../../assets/fonts/Selawik/selawksb.ttf");

/// Characters of the Basic Multilingual Plane that a TrueType font maps, from its format 4 cmap.
fn coverage(font: &[u8]) -> Vec<u64> {
    let mut bits = vec![0u64; 1024];
    let read16 = |at: usize| {
        font.get(at..at + 2)
            .map(|b| u16::from_be_bytes([b[0], b[1]]))
    };
    let read32 = |at: usize| {
        font.get(at..at + 4)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    let tables = read16(4).unwrap_or(0) as usize;
    let Some(cmap) = (0..tables)
        .find(|&i| font.get(12 + 16 * i..16 + 16 * i) == Some(b"cmap"))
        .and_then(|i| read32(20 + 16 * i))
    else {
        return bits;
    };
    for index in 0..read16(cmap + 2).unwrap_or(0) as usize {
        let Some(table) = read32(cmap + 8 + 8 * index).map(|offset| cmap + offset) else {
            continue;
        };
        if read16(table) != Some(4) {
            continue;
        }
        let segments = read16(table + 6).unwrap_or(0) as usize / 2;
        let ends = table + 14;
        let starts = ends + 2 * segments + 2;
        for segment in 0..segments {
            let (Some(start), Some(end)) =
                (read16(starts + 2 * segment), read16(ends + 2 * segment))
            else {
                break;
            };
            for unit in start..=end.min(0xfffe) {
                bits[unit as usize / 64] |= 1 << (unit % 64);
            }
        }
    }
    bits
}

/// Whether the design's typeface has every character of a text.
pub(super) fn covered(value: &[u16]) -> bool {
    static BITS: OnceLock<Vec<u64>> = OnceLock::new();
    let bits = BITS.get_or_init(|| {
        let mut bits = coverage(SELAWIK);
        for (all, semibold) in bits.iter_mut().zip(coverage(SELAWIK_SEMIBOLD)) {
            *all &= semibold;
        }
        bits
    });
    value
        .iter()
        .all(|&unit| bits[unit as usize / 64] & (1 << (unit % 64)) != 0)
}

thread_local! {
    /// Each design font with the Segoe UI font of the same size and weight.
    static FALLBACK: RefCell<Vec<(Handle, Handle)>> = const { RefCell::new(Vec::new()) };
}

pub(super) fn set_fallback(pairs: Vec<(Handle, Handle)>) {
    FALLBACK.with(|fallback| *fallback.borrow_mut() = pairs);
}

/// The font for a text: the given one if it has every character, otherwise its Segoe UI twin.
pub(super) fn font_for(font: Handle, value: &[u16]) -> Handle {
    if covered(value) {
        return font;
    }
    FALLBACK.with(|fallback| {
        fallback
            .borrow()
            .iter()
            .find(|pair| pair.0 == font)
            .map_or(font, |pair| pair.1)
    })
}

/// Selects the fallback font into `dc` while `draw` runs, when the text needs it.
unsafe fn with_text_font<T>(dc: Handle, value: &[u16], draw: impl FnOnce() -> T) -> T {
    unsafe {
        let current = GetCurrentObject(dc, 6); // OBJ_FONT
        let font = font_for(current, value);
        if font == current {
            return draw();
        }
        let old = SelectObject(dc, font);
        let result = draw();
        SelectObject(dc, old);
        result
    }
}

const SIDE: usize = 48;
pub(super) type Mask = [u8; SIDE * SIDE];

macro_rules! mask {
    ($name:literal) => {
        include_bytes!(concat!("../../assets/design/", $name, ".alpha"))
    };
}

pub(super) static FOLDER_BACK: &Mask = mask!("folder-back");
pub(super) static FOLDER_FRONT: &Mask = mask!("folder-front");
pub(super) static OPEN_FOLDER: &Mask = mask!("open-folder");
pub(super) static FILE_BODY: &Mask = mask!("file-body");
pub(super) static FILE_FOLD: &Mask = mask!("file-fold");
pub(super) static DRIVE_BODY: &Mask = mask!("drive-body");
pub(super) static DRIVE_EDGE: &Mask = mask!("drive-edge");
pub(super) static DRIVE_LED: &Mask = mask!("drive-led");
pub(super) static CHEVRON_RIGHT: &Mask = mask!("chevron-right");
pub(super) static CHEVRON_DOWN: &Mask = mask!("chevron-down");
pub(super) static DROPDOWN: &Mask = mask!("dropdown");
pub(super) static GEAR: &Mask = mask!("gear");
pub(super) static RESCAN: &Mask = mask!("rescan");
pub(super) static SEARCH: &Mask = mask!("search");
pub(super) static STOP: &Mask = mask!("stop");
pub(super) static WARNING: &Mask = mask!("warning");
pub(super) static CLOSE: &Mask = mask!("close");
pub(super) static APP_FRAME: &Mask = mask!("app-frame");
pub(super) static APP_BARS: &Mask = mask!("app-bars");

#[repr(C)]
struct BitmapInfo {
    size: u32,
    width: i32,
    height: i32,
    planes: u16,
    bits: u16,
    rest: [u32; 6],
}

#[repr(C)]
struct Vertex {
    x: i32,
    y: i32,
    red: u16,
    green: u16,
    blue: u16,
    alpha: u16,
}

#[repr(C)]
struct GradientRect {
    upper_left: u32,
    lower_right: u32,
}

#[link(name = "gdi32")]
unsafe extern "system" {
    fn SetDCBrushColor(dc: Handle, color: u32) -> u32;
    fn GetCurrentObject(dc: Handle, kind: u32) -> Handle;
    fn SetDCPenColor(dc: Handle, color: u32) -> u32;
    fn RoundRect(dc: Handle, left: i32, top: i32, right: i32, bottom: i32, w: i32, h: i32) -> i32;
    fn CreateCompatibleDC(dc: Handle) -> Handle;
    fn CreateDIBSection(
        dc: Handle,
        info: *const BitmapInfo,
        usage: u32,
        bits: *mut *mut u32,
        section: Handle,
        offset: u32,
    ) -> Handle;
    fn DeleteDC(dc: Handle) -> i32;
    fn DeleteObject(object: Handle) -> i32;
    fn SaveDC(dc: Handle) -> i32;
    fn RestoreDC(dc: Handle, id: i32) -> i32;
    fn IntersectClipRect(dc: Handle, left: i32, top: i32, right: i32, bottom: i32) -> i32;
    fn CreateBitmap(width: i32, height: i32, planes: u32, bits: u32, data: *const u8) -> Handle;
}

#[repr(C)]
struct IconInfo {
    icon: i32,
    x: u32,
    y: u32,
    mask: Handle,
    color: Handle,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn CreateIconIndirect(info: *const IconInfo) -> Handle;
}

#[link(name = "msimg32")]
unsafe extern "system" {
    fn AlphaBlend(
        dc: Handle,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        source: Handle,
        sx: i32,
        sy: i32,
        sw: i32,
        sh: i32,
        blend: u32,
    ) -> i32;
    fn GradientFill(
        dc: Handle,
        vertices: *const Vertex,
        count: u32,
        mesh: *const GradientRect,
        meshes: u32,
        mode: u32,
    ) -> i32;
}

pub(super) unsafe fn fill(dc: Handle, area: &Rect, color: u32) {
    unsafe {
        SetDCBrushColor(dc, color);
        FillRect(dc, area, GetStockObject(18)); // DC_BRUSH
    }
}

/// A filled rectangle with rounded corners and a one-pixel border.
pub(super) unsafe fn rounded(dc: Handle, area: &Rect, radius: i32, color: u32, border: u32) {
    unsafe {
        let saved = SaveDC(dc);
        SelectObject(dc, GetStockObject(18)); // DC_BRUSH
        SelectObject(dc, GetStockObject(19)); // DC_PEN
        SetDCBrushColor(dc, color);
        SetDCPenColor(dc, border);
        let diameter = 2 * radius;
        RoundRect(
            dc,
            area.left,
            area.top,
            area.right,
            area.bottom,
            diameter,
            diameter,
        );
        RestoreDC(dc, saved);
    }
}

pub(super) unsafe fn text(dc: Handle, value: &[u16], area: &Rect, color: u32, format: u32) {
    // An empty slice has a dangling pointer, which DrawTextW must not see.
    if value.is_empty() {
        return;
    }
    let mut bounds = Rect { ..*area };
    unsafe {
        SetBkMode(dc, 1);
        SetTextColor(dc, color);
        with_text_font(dc, value, || {
            DrawTextW(dc, value.as_ptr(), value.len() as i32, &mut bounds, format)
        });
    }
}

/// Width of a single line of text in the current font.
pub(super) unsafe fn text_width(dc: Handle, value: &[u16]) -> i32 {
    if value.is_empty() {
        return 0;
    }
    let mut bounds = Rect {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    unsafe {
        with_text_font(dc, value, || {
            DrawTextW(
                dc,
                value.as_ptr(),
                value.len() as i32,
                &mut bounds,
                0x0c20, // DT_CALCRECT | DT_NOPREFIX | DT_SINGLELINE
            )
        });
    }
    bounds.right
}

pub(super) unsafe fn with_font<T>(dc: Handle, font: Handle, draw: impl FnOnce() -> T) -> T {
    unsafe {
        let old = SelectObject(dc, font);
        let result = draw();
        SelectObject(dc, old);
        result
    }
}

/// Scales a 48 px coverage mask down to `size` pixels by averaging the source pixels.
fn resample(mask: &Mask, size: usize) -> Vec<u8> {
    let size = size.clamp(1, SIDE * 2);
    let mut output = vec![0; size * size];
    for y in 0..size {
        let (top, bottom) = (y * SIDE / size, ((y + 1) * SIDE).div_ceil(size));
        for x in 0..size {
            let (left, right) = (x * SIDE / size, ((x + 1) * SIDE).div_ceil(size));
            let mut total = 0u32;
            for row in top..bottom {
                for column in left..right {
                    total += u32::from(mask[row * SIDE + column]);
                }
            }
            let count = ((bottom - top) * (right - left)) as u32;
            output[y * size + x] = (total / count.max(1)) as u8;
        }
    }
    output
}

/// Draws a coverage mask in one colour over the current pixels.
pub(super) unsafe fn icon(dc: Handle, x: i32, y: i32, size: i32, mask: &Mask, color: u32) {
    if size <= 0 {
        return;
    }
    let coverage = resample(mask, size as usize);
    let side = (coverage.len() as f64).sqrt() as i32;
    let (red, green, blue) = (color & 255, color >> 8 & 255, color >> 16 & 255);
    unsafe {
        let info = BitmapInfo {
            size: 40,
            width: side,
            height: -side,
            planes: 1,
            bits: 32,
            rest: [0; 6],
        };
        let memory = CreateCompatibleDC(dc);
        if memory == 0 {
            return;
        }
        let mut bits: *mut u32 = std::ptr::null_mut();
        let bitmap = CreateDIBSection(memory, &info, 0, &mut bits, 0, 0);
        if bitmap != 0 && !bits.is_null() {
            let pixels = std::slice::from_raw_parts_mut(bits, coverage.len());
            for (pixel, &alpha) in pixels.iter_mut().zip(&coverage) {
                let alpha = u32::from(alpha);
                let premultiply = |channel: u32| (channel * alpha + 127) / 255;
                *pixel = alpha << 24
                    | premultiply(red) << 16
                    | premultiply(green) << 8
                    | premultiply(blue);
            }
            let old = SelectObject(memory, bitmap);
            // AC_SRC_OVER with per-pixel alpha (AC_SRC_ALPHA) and full constant alpha.
            AlphaBlend(dc, x, y, side, side, memory, 0, 0, side, side, 0x01ff_0000);
            SelectObject(memory, old);
            DeleteObject(bitmap);
        }
        DeleteDC(memory);
    }
}

/// The app icon: the frame and bars of the design in one colour.
pub(super) unsafe fn app_icon(size: i32, color: u32) -> Handle {
    let size = size.clamp(16, 96);
    let frame = resample(APP_FRAME, size as usize);
    let bars = resample(APP_BARS, size as usize);
    let side = (frame.len() as f64).sqrt() as i32;
    let (red, green, blue) = (color & 255, color >> 8 & 255, color >> 16 & 255);
    unsafe {
        let info = BitmapInfo {
            size: 40,
            width: side,
            height: -side,
            planes: 1,
            bits: 32,
            rest: [0; 6],
        };
        let mut bits: *mut u32 = std::ptr::null_mut();
        let color_bitmap = CreateDIBSection(0, &info, 0, &mut bits, 0, 0);
        if color_bitmap == 0 || bits.is_null() {
            return 0;
        }
        let pixels = std::slice::from_raw_parts_mut(bits, frame.len());
        for (index, pixel) in pixels.iter_mut().enumerate() {
            let alpha = u32::from(frame[index].max(bars[index]));
            *pixel = alpha << 24 | red << 16 | green << 8 | blue;
        }
        let mask_bits = vec![0u8; (side as usize).div_ceil(16) * 2 * side as usize];
        let mask = CreateBitmap(side, side, 1, 1, mask_bits.as_ptr());
        let icon = CreateIconIndirect(&IconInfo {
            icon: 1,
            x: 0,
            y: 0,
            mask,
            color: color_bitmap,
        });
        DeleteObject(mask);
        DeleteObject(color_bitmap);
        icon
    }
}

fn vertex(x: i32, y: i32, color: u32) -> Vertex {
    let channel = |shift: u32| ((color >> shift & 255) as u16) << 8;
    Vertex {
        x,
        y,
        red: channel(0),
        green: channel(8),
        blue: channel(16),
        alpha: 0,
    }
}

/// Fills `filled` with a horizontal gradient laid out over the whole `track`:
/// the light colour up to 55 %, then a blend to the deep colour at the end.
pub(super) unsafe fn share_gradient(
    dc: Handle,
    track: &Rect,
    filled: &Rect,
    light: u32,
    deep: u32,
) {
    let knee = track.left + (track.right - track.left) * 55 / 100;
    unsafe {
        let saved = SaveDC(dc);
        IntersectClipRect(dc, filled.left, filled.top, filled.right, filled.bottom);
        fill(
            dc,
            &Rect {
                right: knee,
                ..*track
            },
            light,
        );
        let vertices = [
            vertex(knee, track.top, light),
            vertex(track.right, track.bottom, deep),
        ];
        let mesh = GradientRect {
            upper_left: 0,
            lower_right: 1,
        };
        GradientFill(dc, vertices.as_ptr(), 2, &mesh, 1, 0); // GRADIENT_FILL_RECT_H
        RestoreDC(dc, saved);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selawik_covers_latin_and_falls_back_for_cyrillic() {
        let text = |value: &str| value.encode_utf16().collect::<Vec<_>>();
        assert!(covered(&text("Allocated 303.6 GB · 54.2 % › …")));
        assert!(!covered(&text("первый.png")));
        assert!(!covered(&text("≥303.6 GB")));
        // Without a registered twin the font stays as it is.
        assert_eq!(font_for(7, &text("первый")), 7);
        set_fallback(vec![(7, 9)]);
        assert_eq!(font_for(7, &text("первый")), 9);
        assert_eq!(font_for(7, &text("steam")), 7);
    }

    #[test]
    fn resampling_keeps_full_and_empty_coverage() {
        let full = [255; SIDE * SIDE];
        assert!(resample(&full, 16).iter().all(|&value| value == 255));
        assert!(resample(&full, 20).iter().all(|&value| value == 255));
        let empty = [0; SIDE * SIDE];
        assert!(resample(&empty, 13).iter().all(|&value| value == 0));
        assert_eq!(resample(&full, 30).len(), 900);
    }
}
