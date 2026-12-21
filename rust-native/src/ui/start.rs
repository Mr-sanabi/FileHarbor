//! The start screen: the administrator notice, the drives, Choose folder and recent scans.

use super::paint;
use super::*;
use std::time::{SystemTime, UNIX_EPOCH};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetLogicalDrives() -> u32;
    fn GetDriveTypeW(root: *const u16) -> u32;
    fn GetVolumeInformationW(
        root: *const u16,
        name: *mut u16,
        name_size: u32,
        serial: *mut u32,
        component: *mut u32,
        flags: *mut u32,
        file_system: *mut u16,
        file_system_size: u32,
    ) -> i32;
    fn GetDiskFreeSpaceExW(
        root: *const u16,
        available: *mut u64,
        total: *mut u64,
        free: *mut u64,
    ) -> i32;
    fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        security: *mut c_void,
        disposition: u32,
        flags: u32,
        template: *mut c_void,
    ) -> *mut c_void;
    fn DeviceIoControl(
        device: *mut c_void,
        code: u32,
        input: *const c_void,
        input_size: u32,
        output: *mut c_void,
        output_size: u32,
        returned: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn CloseHandle(handle: *mut c_void) -> i32;
    fn SetErrorMode(mode: u32) -> u32;
}

#[repr(C)]
struct MouseTracking {
    size: u32,
    flags: u32,
    window: Handle,
    timeout: u32,
}

#[link(name = "user32")]
unsafe extern "system" {
    fn TrackMouseEvent(event: *mut MouseTracking) -> i32;
    fn SetCursor(cursor: Handle) -> Handle;
}

pub(super) struct Drive {
    root: PathBuf,
    name: String,
    kind: String,
    used: u64,
    total: u64,
    free: u64,
}

pub(super) struct Recent {
    path: PathBuf,
    size: u64,
    /// Seconds since 1970.
    time: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Hit {
    Drive(usize),
    Recent(usize),
}

#[derive(Default)]
pub(super) struct Start {
    drives: RefCell<Vec<Drive>>,
    recent: RefCell<Vec<Recent>>,
    dismissed: Cell<bool>,
    hot: Cell<Option<Hit>>,
}

/// Where the parts of the start screen go, in client pixels.
pub(super) struct Layout {
    banner: Option<Rect>,
    drives_title: Rect,
    drives: Vec<Rect>,
    drives_box: Option<Rect>,
    pub(super) choose: Rect,
    recent_title: Option<Rect>,
    recent: Vec<Rect>,
}

const MOST_RECENT: usize = 5;

fn recent_file() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("FILEHARBOR_RECENT") {
        return Some(PathBuf::from(path));
    }
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(Path::new(&base).join("FileHarbor").join("recent.txt"))
}

/// One line per scan: size on disk, seconds since 1970 and the path, separated by tabs.
fn parse_recent(text: &str) -> Vec<Recent> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let size = parts.next()?.parse().ok()?;
            let time = parts.next()?.parse().ok()?;
            let path = parts.next().filter(|path| !path.is_empty())?;
            Some(Recent {
                path: PathBuf::from(path),
                size,
                time,
            })
        })
        .take(MOST_RECENT)
        .collect()
}

fn format_recent(recent: &[Recent]) -> String {
    recent
        .iter()
        .map(|entry| format!("{}\t{}\t{}\n", entry.size, entry.time, entry.path.display()))
        .collect()
}

/// Puts a scan first, replacing an older scan of the same location.
fn remember(recent: &mut Vec<Recent>, entry: Recent) {
    let key = |path: &Path| path.to_string_lossy().to_lowercase();
    let path = key(&entry.path);
    recent.retain(|old| key(&old.path) != path);
    recent.insert(0, entry);
    recent.truncate(MOST_RECENT);
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

/// `Today`, `Yesterday` or the local date of a time in seconds since 1970.
fn when(time: u64, now: u64) -> String {
    let minutes = |seconds: u64| ((seconds + 11_644_473_600) / 60).min(u64::from(u32::MAX)) as u32;
    let day = tree_table::local_date(minutes(time)).unwrap_or_default();
    if day == tree_table::local_date(minutes(now)).unwrap_or_default() {
        "Today".into()
    } else if day == tree_table::local_date(minutes(now.saturating_sub(86_400))).unwrap_or_default()
    {
        "Yesterday".into()
    } else {
        day
    }
}

/// The colour of a usage bar: red from 90 % full, amber from 75 %, otherwise the accent.
fn usage_color(colors: &theme::Palette, used: u64, total: u64) -> u32 {
    let fraction = if total == 0 {
        0.
    } else {
        used as f64 / total as f64
    };
    if fraction >= 0.9 {
        colors.full
    } else if fraction >= 0.75 {
        colors.filling
    } else {
        colors.accent
    }
}

/// The bus or media of the disk behind a volume: `NVMe`, `SSD`, `HDD` or `USB`.
unsafe fn media(letter: char) -> Option<&'static str> {
    let device = wide(&format!(r"\\.\{letter}:"));
    unsafe {
        // No access rights are needed to query the storage properties.
        let handle = CreateFileW(
            device.as_ptr(),
            0,
            3,
            ptr::null_mut(),
            3,
            0,
            ptr::null_mut(),
        );
        if handle as isize == -1 || handle.is_null() {
            return None;
        }
        let query = |property: u32, output: &mut [u8]| {
            let input: [u32; 3] = [property, 0, 0];
            let mut returned = 0;
            DeviceIoControl(
                handle,
                0x002d_1400, // IOCTL_STORAGE_QUERY_PROPERTY
                input.as_ptr().cast(),
                12,
                output.as_mut_ptr().cast(),
                output.len() as u32,
                &mut returned,
                ptr::null_mut(),
            ) != 0
                && returned as usize >= output.len().min(12)
        };
        let mut device = [0u8; 64];
        let bus =
            query(0, &mut device).then(|| u32::from_le_bytes(device[28..32].try_into().unwrap()));
        let mut penalty = [0u8; 12];
        let seeks = query(7, &mut penalty).then(|| penalty[8] != 0);
        CloseHandle(handle);
        match (bus, seeks) {
            (Some(17), _) => Some("NVMe"),
            (Some(7), _) => Some("USB"),
            (_, Some(false)) => Some("SSD"),
            (_, Some(true)) => Some("HDD"),
            _ => None,
        }
    }
}

/// Fixed and removable volumes with media, with their usage.
fn drives() -> Vec<Drive> {
    let mut drives = Vec::new();
    unsafe {
        // Don't ask for media in an empty card reader.
        let mode = SetErrorMode(1);
        let mask = GetLogicalDrives();
        for index in 0..26 {
            if mask & (1 << index) == 0 {
                continue;
            }
            let letter = char::from(b'A' + index as u8);
            let root = format!("{letter}:\\");
            let root_wide = wide(&root);
            let kind = GetDriveTypeW(root_wide.as_ptr());
            if kind != 2 && kind != 3 {
                continue;
            }
            let (mut available, mut total, mut free) = (0, 0, 0);
            if GetDiskFreeSpaceExW(root_wide.as_ptr(), &mut available, &mut total, &mut free) == 0
                || total == 0
            {
                continue;
            }
            let mut label = [0u16; 261];
            let mut file_system = [0u16; 261];
            let known = GetVolumeInformationW(
                root_wide.as_ptr(),
                label.as_mut_ptr(),
                label.len() as u32,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                file_system.as_mut_ptr(),
                file_system.len() as u32,
            ) != 0;
            let text = |value: &[u16]| {
                let end = value
                    .iter()
                    .position(|&unit| unit == 0)
                    .unwrap_or(value.len());
                String::from_utf16_lossy(&value[..end])
            };
            let label = if known { text(&label) } else { String::new() };
            let label = if !label.is_empty() {
                label
            } else if kind == 2 {
                "Removable disk".into()
            } else {
                "Local disk".into()
            };
            let file_system = if known {
                text(&file_system)
            } else {
                String::new()
            };
            let medium = media(letter).or((kind == 2).then_some("Removable"));
            let kind = [Some(file_system.as_str()), medium]
                .into_iter()
                .flatten()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            drives.push(Drive {
                root: PathBuf::from(root),
                name: format!("{label} ({letter}:)"),
                kind,
                used: total - free.min(total),
                total,
                free,
            });
        }
        SetErrorMode(mode);
    }
    drives
}

impl App {
    /// The start screen shows while there is no scan to show.
    pub(super) fn start_visible(&self) -> bool {
        self.view.borrow().tree.is_none()
            && self.job.borrow().is_none()
            && self.results.borrow().is_none()
    }

    pub(super) fn load_start(&self) {
        *self.start.drives.borrow_mut() = drives();
        if let Some(text) = recent_file().and_then(|path| std::fs::read_to_string(path).ok()) {
            *self.start.recent.borrow_mut() = parse_recent(&text);
        }
    }

    pub(super) unsafe fn refresh_drives(&self) {
        *self.start.drives.borrow_mut() = drives();
        if self.start_visible() {
            unsafe { self.layout() };
        }
    }

    /// Adds a finished scan to Recent and saves the list.
    pub(super) fn remember_scan(&self, path: &Path, size: u64) {
        let mut recent = self.start.recent.borrow_mut();
        remember(
            &mut recent,
            Recent {
                path: path.to_path_buf(),
                size,
                time: now(),
            },
        );
        if let Some(file) = recent_file() {
            if let Some(folder) = file.parent() {
                let _ = std::fs::create_dir_all(folder);
            }
            // Recent is a convenience: a failed write loses nothing else.
            let _ = std::fs::write(file, format_recent(&recent));
        }
    }

    pub(super) fn banner_visible(&self) -> bool {
        !self.elevated && !self.start.dismissed.get()
    }

    pub(super) unsafe fn dismiss_banner(&self) {
        self.start.dismissed.set(true);
        unsafe {
            SetFocus(self.controls.get().edit);
            self.layout();
        }
    }

    pub(super) unsafe fn start_layout(&self, width: i32) -> Layout {
        let column = self.px(760).min(width - self.px(32)).max(self.px(240));
        let left = (width - column) / 2;
        let right = left + column;
        let row = |top: i32, height: i32| Rect {
            left,
            right,
            top,
            bottom: top + height,
        };
        let mut y = self.chrome.get().content + self.px(40);
        let banner = self.banner_visible().then(|| {
            let banner = row(y, self.px(56));
            y = banner.bottom + self.px(14);
            banner
        });
        y += self.px(8);
        let drives_title = row(y, self.px(20));
        y = drives_title.bottom + self.px(14);
        let count = self.start.drives.borrow().len() as i32;
        let (drives, drives_box) = if count == 0 {
            (Vec::new(), None)
        } else {
            let frame = row(y, self.px(56) * count + 2);
            let drives = (0..count)
                .map(|index| Rect {
                    left: left + 1,
                    right: right - 1,
                    top: y + 1 + index * self.px(56),
                    bottom: y + 1 + (index + 1) * self.px(56),
                })
                .collect();
            y = frame.bottom + self.px(14);
            (drives, Some(frame))
        };
        let choose_width = unsafe { self.button_width(ID_CHOOSE, "Choose folder…") };
        let choose = Rect {
            left,
            right: left + choose_width,
            top: y,
            bottom: y + self.px(28),
        };
        y = choose.bottom + self.px(28);
        let count = self.start.recent.borrow().len() as i32;
        let (recent_title, recent) = if count == 0 {
            (None, Vec::new())
        } else {
            let title = row(y, self.px(20));
            y = title.bottom + self.px(14);
            let rows = (0..count)
                .map(|index| row(y + index * self.px(28), self.px(28)))
                .collect();
            (Some(title), rows)
        };
        Layout {
            banner,
            drives_title,
            drives,
            drives_box,
            choose,
            recent_title,
            recent,
        }
    }

    /// Places the start screen's buttons, or hides them while a scan shows.
    pub(super) unsafe fn place_start(&self, width: i32, placements: &mut Vec<Placement>) {
        let controls = self.controls.get();
        let visible = self.start_visible();
        unsafe {
            let show = |control: Handle, shown: bool| {
                ShowWindow(control, if shown { 8 } else { 0 });
            };
            show(controls.list, !visible);
            if !visible {
                for control in [controls.choose, controls.elevate, controls.dismiss] {
                    show(control, false);
                }
                return;
            }
            let layout = self.start_layout(width);
            let choose = layout.choose;
            placements.push((
                controls.choose,
                [
                    choose.left,
                    choose.top,
                    choose.right - choose.left,
                    choose.bottom - choose.top,
                ],
            ));
            show(controls.choose, true);
            if let Some(banner) = layout.banner {
                let size = self.px(28);
                let top = banner.top + self.px(11);
                let dismiss = banner.right - self.px(12) - size;
                let width = self.button_width(ID_ELEVATE, "Restart as administrator");
                let elevate = dismiss - self.px(12) - width;
                placements.push((controls.dismiss, [dismiss, top, size, size]));
                placements.push((controls.elevate, [elevate, top, width, size]));
            }
            show(controls.elevate, layout.banner.is_some());
            show(controls.dismiss, layout.banner.is_some());
        }
    }

    pub(super) unsafe fn paint_start(&self, dc: Handle, client: &Rect) {
        if !self.start_visible() {
            return;
        }
        let colors = self.palette();
        let layout = unsafe { self.start_layout(client.right) };
        let hot = self.start.hot.get();
        unsafe {
            SetBkMode(dc, 1);
            if let Some(banner) = layout.banner {
                paint::rounded(dc, &banner, self.px(4), colors.banner, colors.banner_line);
                let size = self.px(16);
                paint::icon(
                    dc,
                    banner.left + self.px(12),
                    banner.top + self.px(13),
                    size,
                    paint::WARNING,
                    colors.banner_icon,
                );
                let width = self.button_width(ID_ELEVATE, "Restart as administrator");
                let text = wide(
                    "Scanning reads the NTFS index directly, which needs administrator rights. \
                     When you start a scan, FileHarbor offers to restart as administrator.",
                );
                paint::with_font(dc, self.font(), || {
                    paint::text(
                        dc,
                        &text[..text.len() - 1],
                        &Rect {
                            left: banner.left + self.px(40),
                            right: banner.right - self.px(12 + 28 + 12 + 12) - width,
                            top: banner.top + self.px(10),
                            bottom: banner.bottom - self.px(8),
                        },
                        colors.banner_text,
                        0x0810, // DT_WORDBREAK | DT_NOPREFIX
                    )
                });
            }
            let title = layout.drives_title;
            paint::with_font(dc, self.heading_font(), || {
                paint::text(dc, &wide("Drives")[..6], &title, colors.text, 0x0824);
            });
            paint::with_font(dc, self.font(), || {
                let hint = wide("Click a drive to scan it");
                paint::text(
                    dc,
                    &hint[..hint.len() - 1],
                    &title,
                    colors.secondary,
                    0x0826,
                );
            });
            if let Some(frame) = layout.drives_box {
                paint::rounded(dc, &frame, self.px(4), colors.card, colors.card_border);
            }
            let drives = self.start.drives.borrow();
            for (index, (drive, row)) in drives.iter().zip(&layout.drives).enumerate() {
                self.paint_drive(dc, drive, row, hot == Some(Hit::Drive(index)));
            }
            drop(drives);
            if let Some(title) = layout.recent_title {
                paint::with_font(dc, self.heading_font(), || {
                    paint::text(dc, &wide("Recent")[..6], &title, colors.text, 0x0824);
                });
            }
            let recent = self.start.recent.borrow();
            let now = now();
            paint::with_font(dc, self.font(), || {
                for (index, (entry, row)) in recent.iter().zip(&layout.recent).enumerate() {
                    if hot == Some(Hit::Recent(index)) {
                        paint::fill(dc, row, colors.card_hover);
                    }
                    paint::fill(
                        dc,
                        &Rect {
                            top: row.bottom - 1,
                            ..*row
                        },
                        colors.recent_line,
                    );
                    let size = self.px(16);
                    let y = (row.top + row.bottom - size) / 2;
                    paint::icon(
                        dc,
                        row.left,
                        y,
                        size,
                        paint::FOLDER_BACK,
                        colors.folder_back,
                    );
                    paint::icon(
                        dc,
                        row.left,
                        y,
                        size,
                        paint::FOLDER_FRONT,
                        colors.folder_front,
                    );
                    let date = row.right - self.px(110);
                    let amount = date - self.px(10 + 90);
                    let path = path_wide(&entry.path);
                    paint::text(
                        dc,
                        &path[..path.len() - 1],
                        &Rect {
                            left: row.left + self.px(26),
                            right: amount - self.px(10),
                            ..*row
                        },
                        colors.recent_text,
                        0xc824, // path ellipsis
                    );
                    let amount_text = wide(&format::short_size(entry.size));
                    paint::text(
                        dc,
                        &amount_text[..amount_text.len() - 1],
                        &Rect {
                            left: amount,
                            right: amount + self.px(90),
                            ..*row
                        },
                        colors.muted,
                        0x0826,
                    );
                    let day = wide(&when(entry.time, now));
                    paint::text(
                        dc,
                        &day[..day.len() - 1],
                        &Rect { left: date, ..*row },
                        colors.recent_date,
                        0x0826,
                    );
                }
            });
        }
    }

    unsafe fn paint_drive(&self, dc: Handle, drive: &Drive, row: &Rect, hot: bool) {
        let colors = self.palette();
        let px = |value| self.px(value);
        unsafe {
            paint::fill(dc, row, if hot { colors.card_hover } else { colors.card });
            paint::fill(
                dc,
                &Rect {
                    top: row.bottom - 1,
                    ..*row
                },
                colors.card_line,
            );
            let size = px(22);
            let (x, y) = (row.left + px(14), (row.top + row.bottom - size) / 2);
            for (mask, color) in [
                (paint::DRIVE_BODY, colors.drive_body),
                (paint::DRIVE_EDGE, colors.drive_edge),
                (paint::DRIVE_LED, colors.drive_led),
            ] {
                paint::icon(dc, x, y, size, mask, color);
            }
            let name_left = row.left + px(50);
            let name = wide(&drive.name);
            paint::with_font(dc, self.name_font(), || {
                paint::text(
                    dc,
                    &name[..name.len() - 1],
                    &Rect {
                        left: name_left,
                        right: name_left + px(150),
                        top: row.top + px(10),
                        bottom: row.top + px(28),
                    },
                    colors.text,
                    0x8824,
                );
            });
            let bar_left = name_left + px(150 + 14);
            let bar_right = row.right - px(14 + 70 + 14);
            let bar_top = row.top + px(13);
            paint::with_font(dc, self.font(), || {
                let kind = wide(&drive.kind);
                paint::text(
                    dc,
                    &kind[..kind.len() - 1],
                    &Rect {
                        left: name_left,
                        right: name_left + px(150),
                        top: row.top + px(28),
                        bottom: row.top + px(46),
                    },
                    colors.secondary,
                    0x8824,
                );
                if bar_left < bar_right {
                    let track = Rect {
                        left: bar_left,
                        right: bar_right,
                        top: bar_top,
                        bottom: bar_top + px(8),
                    };
                    paint::rounded(dc, &track, px(2), colors.track, colors.track);
                    let fraction = drive.used as f64 / drive.total.max(1) as f64;
                    let filled = Rect {
                        right: bar_left
                            + ((bar_right - bar_left) as f64 * fraction.clamp(0., 1.)).round()
                                as i32,
                        ..track
                    };
                    if filled.right > filled.left {
                        let color = usage_color(&colors, drive.used, drive.total);
                        paint::rounded(dc, &filled, px(2), color, color);
                    }
                    let text_area = Rect {
                        left: bar_left,
                        right: bar_right,
                        top: track.bottom + px(5),
                        bottom: track.bottom + px(21),
                    };
                    let used = wide(&format!(
                        "{} used of {}",
                        format::short_size(drive.used),
                        format::short_size(drive.total)
                    ));
                    paint::text(
                        dc,
                        &used[..used.len() - 1],
                        &text_area,
                        colors.muted,
                        0x0824,
                    );
                    let free = wide(&format!("{} free", format::short_size(drive.free)));
                    paint::text(
                        dc,
                        &free[..free.len() - 1],
                        &text_area,
                        colors.muted,
                        0x0826,
                    );
                }
                let link = wide("Scan ›");
                paint::text(
                    dc,
                    &link[..link.len() - 1],
                    &Rect {
                        left: row.right - px(14 + 70),
                        right: row.right - px(14),
                        ..*row
                    },
                    colors.link,
                    0x0826,
                );
            });
        }
    }

    unsafe fn start_hit(&self, x: i32, y: i32) -> Option<Hit> {
        if !self.start_visible() {
            return None;
        }
        let mut client: Rect = unsafe { std::mem::zeroed() };
        unsafe { GetClientRect(self.window.get(), &mut client) };
        let layout = unsafe { self.start_layout(client.right) };
        let inside = |rect: &Rect| {
            (rect.left..rect.right).contains(&x) && (rect.top..rect.bottom).contains(&y)
        };
        layout
            .drives
            .iter()
            .position(inside)
            .map(Hit::Drive)
            .or_else(|| layout.recent.iter().position(inside).map(Hit::Recent))
    }

    /// Hover: tracks the row under the mouse and repaints what changed.
    pub(super) unsafe fn start_mouse_move(&self, x: i32, y: i32) {
        let hit = unsafe { self.start_hit(x, y) };
        if hit != self.start.hot.replace(hit) {
            unsafe {
                if hit.is_some() {
                    let mut tracking = MouseTracking {
                        size: size_of::<MouseTracking>() as u32,
                        flags: 2, // TME_LEAVE
                        window: self.window.get(),
                        timeout: 0,
                    };
                    TrackMouseEvent(&mut tracking);
                }
                InvalidateRect(self.window.get(), ptr::null(), 0);
            }
        }
    }

    pub(super) unsafe fn start_mouse_leave(&self) {
        if self.start.hot.replace(None).is_some() {
            unsafe { InvalidateRect(self.window.get(), ptr::null(), 0) };
        }
    }

    /// The hand cursor over a clickable row.
    pub(super) unsafe fn start_cursor(&self, x: i32, y: i32) -> bool {
        unsafe {
            if self.start_hit(x, y).is_none() {
                return false;
            }
            SetCursor(LoadCursorW(0, 32649 as *const u16)); // IDC_HAND
            true
        }
    }

    /// Restart as administrator from the notice: the new window opens on the start screen.
    pub(super) unsafe fn restart_elevated(&self) {
        let window = self.window.get();
        unsafe {
            match crate::shell::restart_scan_as_administrator(window, None, self.reader) {
                Ok(true) => {
                    PostMessageW(window, WM_CLOSE, 0, 0);
                }
                Ok(false) => self.status("Administrator rights were not granted."),
                Err(error) => self.status(&format!("Could not restart as administrator: {error}")),
            }
        }
    }

    /// The path box is wider than its edit control: a click on its padding focuses the edit.
    pub(super) unsafe fn click_path_box(&self, x: i32, y: i32) {
        let path = self.chrome.get().path;
        if (path.left..path.right).contains(&x) && (path.top..path.bottom).contains(&y) {
            unsafe { SetFocus(self.controls.get().edit) };
        }
    }

    /// A click on a drive or a recent scan scans it.
    pub(super) unsafe fn start_click(&self, x: i32, y: i32) {
        let path = match unsafe { self.start_hit(x, y) } {
            Some(Hit::Drive(index)) => self
                .start
                .drives
                .borrow()
                .get(index)
                .map(|drive| drive.root.clone()),
            Some(Hit::Recent(index)) => self
                .start
                .recent
                .borrow()
                .get(index)
                .map(|entry| entry.path.clone()),
            None => None,
        };
        if let Some(path) = path {
            unsafe {
                SetWindowTextW(self.controls.get().edit, path_wide(&path).as_ptr());
                self.start();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_scans_round_trip_and_replace_older_entries() {
        let mut recent = parse_recent("1869169767219\t100\tD:\\\nbad line\n810\t50\tD:\\WORK\n");
        assert_eq!(recent.len(), 2);
        remember(
            &mut recent,
            Recent {
                path: PathBuf::from(r"d:\work"),
                size: 900,
                time: 200,
            },
        );
        let text = format_recent(&recent);
        assert_eq!(text, "900\t200\td:\\work\n1869169767219\t100\tD:\\\n");
        for index in 0..10 {
            remember(
                &mut recent,
                Recent {
                    path: PathBuf::from(format!(r"C:\{index}")),
                    size: 1,
                    time: 1,
                },
            );
        }
        assert_eq!(recent.len(), MOST_RECENT);
        assert_eq!(recent[0].path, PathBuf::from(r"C:\9"));
    }

    #[test]
    fn usage_bars_follow_the_thresholds() {
        let colors = &theme::DARK;
        assert_eq!(usage_color(colors, 90, 100), colors.full);
        assert_eq!(usage_color(colors, 89, 100), colors.filling);
        assert_eq!(usage_color(colors, 75, 100), colors.filling);
        assert_eq!(usage_color(colors, 74, 100), colors.accent);
        assert_eq!(usage_color(colors, 0, 0), colors.accent);
    }

    #[test]
    fn recent_dates_name_today_and_yesterday() {
        let now = 1_781_524_800; // 15.06.2026 12:00 UTC
        assert_eq!(when(now - 60, now), "Today");
        assert_eq!(when(now - 86_400, now), "Yesterday");
        assert_eq!(when(now - 5 * 86_400, now), "10.06.2026");
    }
}
