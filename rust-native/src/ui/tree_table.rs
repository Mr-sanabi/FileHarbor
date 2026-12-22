use super::*;

/// The tree columns in display order: the model column `View::text` and `View::sort` use, the
/// title and the width at 100 % scale. Widths are fixed; the space right of the last one stays empty.
const TREE_COLUMNS: [(i32, &str, i32); 7] = [
    (0, "Name", 420),
    (1, "Size", 92),
    (2, "Allocated", 92),
    (4, "Files", 72),
    (5, "Folders", 76),
    (3, "% of parent", 96),
    (6, "Modified", 92),
];
/// Row height at 100 % scale.
pub(super) const ROW: i32 = 27;

const RESULT_COLUMNS: [(&str, i32); 6] = [
    ("Path", 420),
    ("Size", 92),
    ("Allocated", 92),
    ("Group", 64),
    ("Copies", 64),
    ("Group allocated", 110),
];

#[derive(Default)]
pub(super) struct Table {
    /// Model columns hidden from the Columns menu, one bit each.
    hidden: Cell<u32>,
    widths: Cell<[i32; 7]>,
    count: Cell<usize>,
    tree_mode: Cell<bool>,
    spacer: Cell<Handle>,
    images: Cell<Handle>,
    tip: Cell<TipState>,
}

/// The pointer over the list, and whether its row has already shown a tip.
#[derive(Clone, Copy, Default)]
struct TipState {
    row: i32,
    position: isize,
    shown: bool,
}

/// How long the pointer rests on a name before its tip appears, in milliseconds.
const TIP_DELAY: u32 = 1000;
const TIP_TIMER: usize = 0x7469;

#[repr(C)]
struct CustomDraw {
    header: Notification,
    stage: u32,
    dc: Handle,
    area: Rect,
    index: usize,
    state: u32,
    param: isize,
}

#[repr(C)]
struct InfoTip {
    header: Notification,
    flags: u32,
    text: *mut u16,
    capacity: i32,
    index: i32,
    subitem: i32,
    param: isize,
}

#[link(name = "comctl32")]
extern "system" {
    fn ImageList_Create(w: i32, h: i32, flags: u32, initial: i32, grow: i32) -> Handle;
    fn ImageList_Destroy(images: Handle) -> i32;
    fn ImageList_DrawEx(
        images: Handle,
        index: i32,
        dc: Handle,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        bg: u32,
        fg: u32,
        style: u32,
    ) -> i32;
}
#[link(name = "gdi32")]
extern "system" {
    fn SaveDC(dc: Handle) -> i32;
    fn RestoreDC(dc: Handle, id: i32) -> i32;
    fn IntersectClipRect(dc: Handle, left: i32, top: i32, right: i32, bottom: i32) -> i32;
}

/// Shows the tip of a row once, after the pointer has rested on its name. Left alone, the list shows
/// the tip of every further row at once.
pub(super) unsafe extern "system" fn list_proc(
    window: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
    id: usize,
    data: usize,
) -> isize {
    unsafe {
        let app = &*(data as *const App);
        let state = &app.table.tip;
        let activate = |on: usize| {
            let tips = send(window, LVM_FIRST + 78, 0, 0); // LVM_GETTOOLTIPS
            if on == 0 {
                send(tips, 0x041c, 0, 0); // TTM_POP
            }
            send(tips, 0x0401, on, 0); // TTM_ACTIVATE
        };
        match message {
            // WM_MOUSEMOVE
            0x0200 => {
                let x = lparam as i16 as i32;
                let y = (lparam >> 16) as i16 as i32;
                // While a tip is up, LVM_HITTEST keeps answering with the row of that tip.
                let top = send(window, LVM_FIRST + 39, 0, 0); // LVM_GETTOPINDEX
                let mut area = Rect::default();
                send(
                    window,
                    LVM_FIRST + 14,
                    top as usize,
                    &mut area as *mut Rect as isize,
                ); // LVM_GETITEMRECT
                let row = top as i32 + (y - area.top).div_euclid((area.bottom - area.top).max(1));
                let name_width = send(window, LVM_FIRST + 29, 0, 0) as i32; // LVM_GETCOLUMNWIDTH
                let on_name = x - area.left < name_width;
                let old = state.get();
                let same_row = old.row == row;
                if !same_row || old.position != lparam {
                    let shown = same_row && old.shown;
                    state.set(TipState {
                        row,
                        position: lparam,
                        shown,
                    });
                    if !shown {
                        activate(0);
                        if on_name {
                            SetTimer(window, TIP_TIMER, TIP_DELAY, 0);
                        } else {
                            KillTimer(window, TIP_TIMER);
                        }
                    } else if !on_name || IsWindowVisible(send(window, LVM_FIRST + 78, 0, 0)) == 0 {
                        activate(0);
                    }
                }
            }
            // WM_MOUSELEAVE, WM_MOUSEWHEEL and the button presses
            0x02a3 | 0x020a | 0x0201 | 0x0204 => {
                KillTimer(window, TIP_TIMER);
                activate(0);
                if message == 0x02a3 {
                    state.set(TipState {
                        row: -1,
                        position: -1,
                        shown: false,
                    });
                }
            }
            WM_TIMER if wparam == TIP_TIMER => {
                KillTimer(window, TIP_TIMER);
                let current = state.get();
                state.set(TipState {
                    shown: true,
                    ..current
                });
                activate(1);
                // The list asks for the tip again when the pointer comes back to the row.
                DefSubclassProc(window, 0x02a3, 0, 0);
                return DefSubclassProc(window, 0x0200, 0, current.position);
            }
            0x0082 => {
                RemoveWindowSubclass(window, list_proc, id);
            }
            _ => {}
        }
        DefSubclassProc(window, message, wparam, lparam)
    }
}

/// Lets the pointer through the tip, which covers the next row, so that the list can hide it.
pub(super) unsafe extern "system" fn tip_proc(
    window: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
    id: usize,
    _: usize,
) -> isize {
    unsafe {
        match message {
            0x0084 => return -1, // WM_NCHITTEST: HTTRANSPARENT
            0x0082 => {
                RemoveWindowSubclass(window, tip_proc, id);
            }
            _ => {}
        }
        DefSubclassProc(window, message, wparam, lparam)
    }
}

impl Drop for Table {
    fn drop(&mut self) {
        if self.spacer.get() != 0 {
            unsafe {
                ImageList_Destroy(self.spacer.get());
            }
        }
    }
}

/// `DrawTextW` alignment of a tree column: text left, the share centred, numbers right.
pub(super) fn alignment(model: Option<i32>) -> u32 {
    match model {
        Some(0 | 6) => 0,
        Some(3) => 1,
        _ => 2,
    }
}

/// A size in the table; `≥` marks a total that misses some data.
pub(super) fn bytes(value: Option<u64>, partial: bool) -> String {
    let Some(value) = value else {
        return "—".into();
    };
    let prefix = if partial { "≥" } else { "" };
    format!("{prefix}{}", format::size(value))
}

#[repr(C)]
#[derive(Default)]
struct SystemTime {
    year: u16,
    month: u16,
    weekday: u16,
    day: u16,
    rest: [u16; 4],
}

#[link(name = "kernel32")]
extern "system" {
    fn FileTimeToSystemTime(time: *const u64, system: *mut SystemTime) -> i32;
    fn SystemTimeToTzSpecificLocalTime(
        zone: *const c_void,
        universal: *const SystemTime,
        local: *mut SystemTime,
    ) -> i32;
}

/// The local calendar date of a time in minutes since 1601.
pub(super) fn local_date(minutes: u32) -> Option<String> {
    if minutes == 0 {
        return None;
    }
    let ticks = u64::from(minutes) * 600_000_000;
    let (mut universal, mut local) = (SystemTime::default(), SystemTime::default());
    unsafe {
        (FileTimeToSystemTime(&ticks, &mut universal) != 0
            && SystemTimeToTzSpecificLocalTime(ptr::null(), &universal, &mut local) != 0)
            .then(|| format::date(local.day, local.month, local.year))
    }
}

impl App {
    pub(super) fn model_column(&self, index: usize) -> Option<i32> {
        let hidden = self.table.hidden.get();
        TREE_COLUMNS
            .iter()
            .map(|&(model, ..)| model)
            .filter(|&model| model == 0 || hidden & (1 << model) == 0)
            .nth(index)
    }

    pub(super) unsafe fn row_height(&self) {
        // A shared empty small-image list sets the report row height without per-item data.
        // The list adds one pixel to the image height: rows are 27 px at 100 % scale,
        // as dense as TreeSize.
        let spacer = ImageList_Create(self.px(16), self.px(ROW) - 1, 32, 0, 1);
        if spacer != 0 {
            send(self.controls.get().list, LVM_FIRST + 3, 1, spacer);
            let old = self.table.spacer.replace(spacer);
            if old != 0 {
                ImageList_Destroy(old);
            }
        }
    }

    pub(super) unsafe fn remember_widths(&self) {
        if !self.table.tree_mode.get() {
            return;
        }
        let mut widths = self.table.widths.get();
        for index in 0..self.table.count.get() {
            if let Some(model) = self.model_column(index) {
                widths[model as usize] =
                    send(self.controls.get().list, LVM_FIRST + 29, index, 0) as i32;
            }
        }
        self.table.widths.set(widths);
    }

    pub(super) unsafe fn columns_menu(&self) {
        if self.results.borrow().is_some() {
            return;
        }
        let menu = CreatePopupMenu();
        if menu == 0 {
            return;
        }
        let hidden = self.table.hidden.get();
        for &(model, title, _) in TREE_COLUMNS.iter().skip(1) {
            AppendMenuW(
                menu,
                if hidden & (1 << model) == 0 { 8 } else { 0 },
                model as usize,
                wide(title).as_ptr(),
            );
        }
        let choice = self.show_popup(menu, self.controls.get().columns);
        if (1..7).contains(&choice) && self.results.borrow().is_none() {
            self.remember_widths();
            self.table.hidden.set(hidden ^ (1 << choice));
            self.table.tree_mode.set(false);
            self.update_columns();
        }
    }

    pub(super) unsafe fn update_columns(&self) {
        self.remember_widths();
        let list = self.controls.get().list;
        let results = self.results.borrow();
        let tree = results.is_none();
        EnableWindow(self.controls.get().columns, tree as i32);
        let controls = self.controls.get();
        for button in [
            controls.back,
            controls.images,
            controls.duplicates,
            controls.filter,
        ] {
            InvalidateRect(button, ptr::null(), 1);
        }
        let count = match results.as_ref() {
            None => (0..)
                .take_while(|&i| self.model_column(i).is_some())
                .count(),
            Some(r) if r.duplicates.is_some() => 6,
            Some(_) => 3,
        };
        let old = self.table.count.replace(count);
        self.table.tree_mode.set(tree);
        for i in (count..old).rev() {
            send(list, LVM_FIRST + 28, i, 0);
        }
        for i in 0..count {
            let (title, width, model) = if tree {
                let model = self.model_column(i).unwrap();
                let &(_, name, default) = TREE_COLUMNS
                    .iter()
                    .find(|column| column.0 == model)
                    .unwrap();
                let saved = self.table.widths.get()[model as usize];
                (
                    name,
                    if saved > 0 { saved } else { self.px(default) },
                    Some(model),
                )
            } else {
                (RESULT_COLUMNS[i].0, self.px(RESULT_COLUMNS[i].1), None)
            };
            let title = wide(title);
            let format = match alignment(model) {
                _ if i == 0 => 0,
                1 => 2, // LVCFMT_CENTER
                0 => 0,
                _ => 1, // LVCFMT_RIGHT
            };
            let column = ListColumn {
                mask: 15,
                format,
                width,
                text: title.as_ptr(),
                text_capacity: 0,
                subitem: i as i32,
            };
            send(
                list,
                LVM_FIRST + if i < old { 96 } else { 97 },
                i,
                &column as *const ListColumn as isize,
            );
        }
        drop(results);
        self.layout();
        InvalidateRect(list, ptr::null(), 1);
    }

    pub(super) unsafe fn set_images(&self, images: Handle) {
        self.table.images.set(images);
    }

    pub(super) unsafe fn tip(&self, data: isize) {
        let tip = &mut *(data as *mut InfoTip);
        if tip.index < 0
            || tip.capacity <= 0
            || tip.text.is_null()
            || self.results.borrow().is_some()
        {
            return;
        }
        let view = self.view.borrow();
        let (Some(row), Some(tree)) = (view.rows.get(tip.index as usize), view.tree.as_ref())
        else {
            return;
        };
        let node = &tree.nodes[row.node];
        let exact = |value: Option<u64>, partial| {
            if value.is_some() {
                format!("{} B", size_text(value, partial))
            } else {
                "Unavailable".into()
            }
        };
        let mut label = scan::node_path(&view.root, &tree.nodes, row.node)
            .as_os_str()
            .encode_wide()
            .collect::<Vec<_>>();
        let (logical, allocated) = if row.files {
            let summary = view.files_summary(tree, row.node);
            label.extend(" — files in this folder".encode_utf16());
            (
                exact(Some(summary.logical), summary.partial),
                exact(Some(summary.allocated), summary.allocated_partial),
            )
        } else {
            (
                exact(node.logical, node.partial),
                exact(node.allocated, node.allocated_partial),
            )
        };
        let details = format!(
            "  •  Size: {logical}  •  Allocated: {allocated}  •  % of parent uses the allocated size"
        );
        label.extend(details.encode_utf16());
        let len = label.len().min(tip.capacity as usize - 1);
        ptr::copy_nonoverlapping(label.as_ptr(), tip.text, len);
        *tip.text.add(len) = 0;
    }
}
#[link(name = "user32")]
extern "system" {
    fn GetScrollPos(window: Handle, bar: i32) -> i32;
    fn IsWindowVisible(window: Handle) -> i32;
}

/// Where the parts of a tree name cell go, from the left edge of the cell.
struct NameCell {
    chevron: i32,
    icon: i32,
    bar: i32,
}

impl App {
    pub(super) unsafe fn dpi_changed(&self) {
        self.table.widths.set([0; 7]);
        self.table.tree_mode.set(false);
        self.row_height();
        self.update_columns();
    }

    fn name_cell(&self, depth: usize) -> NameCell {
        let chevron = self.px(6 + 16 * depth.min(1024) as i32);
        let icon = chevron + self.px(14);
        NameCell {
            chevron,
            icon,
            bar: icon + self.px(20) + self.px(3),
        }
    }

    pub(super) unsafe fn arrow_hit(&self, index: usize, x: i32) -> bool {
        if self.results.borrow().is_some() {
            return false;
        }
        let view = self.view.borrow();
        let (Some(row), Some(tree)) = (view.rows.get(index), view.tree.as_ref()) else {
            return false;
        };
        let list = self.controls.get().list;
        let cell = self.name_cell(row.depth);
        let x = x + GetScrollPos(list, 0);
        x < (send(list, LVM_FIRST + 29, 0, 0) as i32)
            && (cell.chevron..cell.icon).contains(&x)
            && View::expandable(tree, row)
    }

    // The native list only invalidates the columns. Our background extends
    // through the blank space to the right, including on focus changes.
    pub(super) unsafe fn redraw_selection(&self, index: i32) {
        let list = self.controls.get().list;
        let mut row: Rect = std::mem::zeroed();
        if index < 0
            || send(
                list,
                LVM_FIRST + 14,
                index as usize,
                &mut row as *mut Rect as isize,
            ) == 0
        {
            InvalidateRect(list, ptr::null(), 0);
            return;
        }
        let mut client: Rect = std::mem::zeroed();
        GetClientRect(list, &mut client);
        row.left = 0;
        row.right = client.right;
        InvalidateRect(list, &row, 0);
    }

    unsafe fn shell_icon(&self, dc: Handle, id: usize, x: i32, y: i32, size: i32) -> bool {
        let icon = self.icon(id);
        icon >= 0
            && self.table.images.get() != 0
            && ImageList_DrawEx(
                self.table.images.get(),
                icon,
                dc,
                x,
                y,
                size,
                size,
                0xffffffff,
                0xffffffff,
                0x2001,
            ) != 0
    }

    /// The design's file, folder and drive glyphs, drawn `size` pixels square.
    unsafe fn glyph(&self, dc: Handle, kind: Glyph, x: i32, y: i32, size: i32) {
        let colors = self.palette();
        let layers: &[(&paint::Mask, u32)] = match kind {
            Glyph::Folder => &[
                (paint::FOLDER_BACK, colors.folder_back),
                (paint::FOLDER_FRONT, colors.folder_front),
            ],
            Glyph::File => &[
                (paint::FILE_BODY, colors.file_body),
                (paint::FILE_FOLD, colors.file_fold),
            ],
            Glyph::Drive => &[
                (paint::DRIVE_BODY, colors.drive_body),
                (paint::DRIVE_EDGE, colors.drive_edge),
                (paint::DRIVE_LED, colors.drive_led),
            ],
        };
        for &(mask, color) in layers {
            paint::icon(dc, x, y, size, mask, color);
        }
    }

    pub(super) unsafe fn draw_rows(&self, data: isize) -> isize {
        let draw = &*(data as *const CustomDraw);
        match draw.stage {
            1 => return 0x20, // CDDS_PREPAINT: request visible items
            0x10001 => {}
            _ => return 0,
        }
        let index = draw.index;
        let tree_mode = self.results.borrow().is_none();
        let view = self.view.borrow();
        let Some(tree) = view.tree.as_ref() else {
            return 0;
        };
        let row = if tree_mode {
            match view.rows.get(index) {
                Some(row) => *row,
                None => return 0,
            }
        } else {
            match self.results.borrow().as_ref().and_then(|r| r.row(index)) {
                Some((node, _)) => Row {
                    node,
                    depth: 0,
                    expanded: false,
                    files: false,
                },
                None => return 0,
            }
        };
        let list = self.controls.get().list;
        let dc = draw.dc;
        let mut area: Rect = std::mem::zeroed();
        GetClientRect(list, &mut area);
        let mut bounds: Rect = std::mem::zeroed();
        if send(
            list,
            LVM_FIRST + 14,
            index,
            &mut bounds as *mut Rect as isize,
        ) == 0
        {
            return 0;
        }
        area.top = bounds.top;
        area.bottom = bounds.bottom;
        let colors = self.palette();
        let state = send(list, LVM_FIRST + 44, index, 3);
        let hover = draw.state & 0x40 != 0 || send(list, LVM_FIRST + 61, 0, 0) == index as isize;
        let background = match (state & 2 != 0, hover) {
            (true, _) => colors.selected,
            (_, true) => colors.row_hover,
            _ => colors.window,
        };
        let scroll = GetScrollPos(list, 0);
        let widths: Vec<i32> = (0..self.table.count.get())
            .map(|column| send(list, LVM_FIRST + 29, column, 0) as i32)
            .collect();
        let columns_right = -scroll + widths.iter().sum::<i32>();
        let saved = SaveDC(dc);
        // The row colour stops at the last column; the empty space stays plain.
        paint::fill(
            dc,
            &Rect {
                right: columns_right.min(area.right),
                ..area
            },
            background,
        );
        paint::fill(
            dc,
            &Rect {
                left: columns_right.max(area.left),
                ..area
            },
            colors.window,
        );
        if !tree_mode {
            drop(view);
            RestoreDC(dc, saved);
            return self.draw_result_row(draw, row.node, &area);
        }
        SetBkMode(dc, 1);
        SelectObject(
            dc,
            if row.expanded {
                self.medium_font()
            } else {
                self.font()
            },
        );
        let node = &tree.nodes[row.node];
        let fraction = view.fraction(&row);
        let (top, bottom) = (area.top, area.bottom);
        let middle = (top + bottom) / 2;
        let mut x = -scroll;
        for (column, &width) in widths.iter().enumerate() {
            let left = x;
            x += width;
            if width <= 0 || x < 0 || left >= area.right {
                continue;
            }
            let clip = SaveDC(dc);
            IntersectClipRect(dc, left, top, x, bottom);
            let model = self.model_column(column);
            let text = view.text(index, model.unwrap_or(-1));
            let pad = self.px(6);
            match model {
                Some(0) => {
                    let cell = self.name_cell(row.depth);
                    if View::expandable(tree, &row) {
                        let size = self.px(10);
                        paint::icon(
                            dc,
                            left + cell.chevron + (self.px(14) - size) / 2,
                            middle - size / 2,
                            size,
                            if row.expanded {
                                paint::CHEVRON_DOWN
                            } else {
                                paint::CHEVRON_RIGHT
                            },
                            colors.chevron,
                        );
                    }
                    // The glyphs fill the icon box, as large as TreeSize's icons; Shell icons
                    // keep their native 16 px.
                    let glyph = self.px(19);
                    let (glyph_x, glyph_y) = (left + cell.icon, middle - glyph / 2);
                    let size = self.px(16);
                    let (icon_x, icon_y) = (left + cell.icon + self.px(2), middle - size / 2);
                    if row.files {
                        self.glyph(dc, Glyph::File, glyph_x, glyph_y, glyph);
                    } else if row.node == 0 && view.root.parent().is_none() {
                        self.glyph(dc, Glyph::Drive, glyph_x, glyph_y, glyph);
                    } else if node.directory {
                        self.glyph(dc, Glyph::Folder, glyph_x, glyph_y, glyph);
                    } else if !self.shell_icon(dc, row.node, icon_x, icon_y, size) {
                        self.glyph(dc, Glyph::File, glyph_x, glyph_y, glyph);
                    }
                    let bar_left = left + cell.bar;
                    let bar_right = x - self.px(4);
                    if bar_left < bar_right {
                        if let Some(value) = fraction {
                            let length = ((bar_right - bar_left) as f64 * value.clamp(0., 1.))
                                .round() as i32;
                            let height = self.px(ROW - 4);
                            paint::fill(
                                dc,
                                &Rect {
                                    left: bar_left,
                                    right: bar_left + length.max(self.px(2)),
                                    top: middle - height / 2,
                                    bottom: middle - height / 2 + height,
                                },
                                if row.expanded {
                                    colors.name_bar_open
                                } else {
                                    colors.name_bar
                                },
                            );
                        }
                        let percent = view.text(index, 3);
                        let percent_right = bar_left + self.px(52);
                        paint::text(
                            dc,
                            &percent,
                            &Rect {
                                left: bar_left,
                                right: percent_right,
                                top,
                                bottom,
                            },
                            colors.text,
                            0x8826, // right, vertical centre, single line, no prefix
                        );
                        paint::text(
                            dc,
                            &text,
                            &Rect {
                                left: percent_right + self.px(8),
                                right: bar_right,
                                top,
                                bottom,
                            },
                            colors.text,
                            0x8824, // end ellipsis
                        );
                    }
                }
                Some(3) => {
                    let outer = Rect {
                        left: left + self.px(4),
                        right: x - self.px(4),
                        top: top + self.px(2),
                        bottom: bottom - self.px(2),
                    };
                    if outer.left < outer.right {
                        paint::fill(dc, &outer, colors.box_line);
                        let track = Rect {
                            left: outer.left + 1,
                            right: outer.right - 1,
                            top: outer.top + 1,
                            bottom: outer.bottom - 1,
                        };
                        paint::fill(dc, &track, colors.box_track);
                        if let Some(value) = fraction {
                            let length = ((track.right - track.left) as f64 * value.clamp(0., 1.))
                                .round() as i32;
                            if length > 0 {
                                paint::share_gradient(
                                    dc,
                                    &track,
                                    &Rect {
                                        right: track.left + length,
                                        ..track
                                    },
                                    colors.gradient_light,
                                    colors.gradient_deep,
                                );
                            }
                        }
                        paint::text(dc, &text, &outer, colors.box_text, 0x8825);
                    }
                }
                _ => {
                    // Numbers may use the left padding: `≥1,204,511` in semibold fills
                    // the 72 px Files column.
                    let numeric = alignment(model) == 2;
                    let cell = Rect {
                        left: left + if numeric { self.px(2) } else { pad },
                        right: x - pad,
                        top,
                        bottom,
                    };
                    // A semibold number that doesn't fit falls back to the regular weight.
                    let narrow = numeric
                        && row.expanded
                        && paint::text_width(dc, &text) > cell.right - cell.left;
                    let font = narrow.then(|| SelectObject(dc, self.font()));
                    paint::text(dc, &text, &cell, colors.text, 0x8824 | alignment(model));
                    if let Some(font) = font {
                        SelectObject(dc, font);
                    }
                }
            }
            RestoreDC(dc, clip);
        }
        RestoreDC(dc, saved);
        4 // CDRF_SKIPDEFAULT
    }

    /// A row of the images or duplicates results: the path with its icon, then numbers.
    unsafe fn draw_result_row(&self, draw: &CustomDraw, id: usize, area: &Rect) -> isize {
        let list = self.controls.get().list;
        let dc = draw.dc;
        let colors = self.palette();
        let saved = SaveDC(dc);
        SetBkMode(dc, 1);
        SelectObject(dc, self.font());
        let pad = self.px(6);
        let mut x = -GetScrollPos(list, 0);
        for column in 0..self.table.count.get() {
            let width = send(list, LVM_FIRST + 29, column, 0) as i32;
            let left = x;
            x += width;
            if width <= 0 || x < 0 || left >= area.right {
                continue;
            }
            let clip = SaveDC(dc);
            IntersectClipRect(dc, left, area.top, x, area.bottom);
            let mut cell = Rect {
                left: left + pad,
                right: x - pad,
                top: area.top,
                bottom: area.bottom,
            };
            let text = self.text(draw.index, column as i32);
            let format = if column == 0 {
                let size = self.px(16);
                let y = (area.top + area.bottom - size) / 2;
                if !self.shell_icon(dc, id, cell.left, y, size) {
                    self.glyph(dc, Glyph::File, cell.left, y, size);
                }
                cell.left += size + pad;
                // A long path loses its middle, so the file name stays visible.
                0xc824
            } else {
                0x8826
            };
            paint::text(dc, &text, &cell, colors.text, format);
            RestoreDC(dc, clip);
        }
        RestoreDC(dc, saved);
        4 // CDRF_SKIPDEFAULT
    }
}

#[derive(Clone, Copy)]
enum Glyph {
    Folder,
    File,
    Drive,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tree_sizes_keep_unknown_partial_and_binary_units_distinct() {
        assert_eq!(bytes(None, false), "—");
        assert_eq!(bytes(Some(0), false), "0 B");
        assert_eq!(bytes(Some(1023), true), "≥1023 B");
        assert_eq!(bytes(Some(1536), false), "1.5 KB");
        assert_eq!(bytes(Some(1 << 40), false), "1.0 TB");
    }

    #[test]
    fn dates_are_local_calendar_days() {
        assert_eq!(local_date(0), None);
        // 2026-06-15 12:00 UTC is the same calendar day in every time zone within ±11 hours.
        let noon = (1_781_524_800_000_i64 + 11_644_473_600_000) / 60_000;
        assert_eq!(local_date(noon as u32).as_deref(), Some("15.06.2026"));
    }
}
