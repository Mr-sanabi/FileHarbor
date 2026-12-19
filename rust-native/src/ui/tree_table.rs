use super::*;

const TREE_COLUMNS: [(&str, i32); 6] = [
    ("Name", 260),
    ("Size on disk", 128),
    ("% of parent", 132),
    ("Logical size", 132),
    ("Files", 100),
    ("Folders", 100),
];
// View::sort and View::text use the original model column numbers.
const MODEL: [i32; 6] = [0, 2, 3, 1, 4, 5];

#[derive(Default)]
pub(super) struct Table {
    extra: Cell<usize>,
    widths: Cell<[i32; 6]>,
    count: Cell<usize>,
    tree_mode: Cell<bool>,
    spacer: Cell<Handle>,
    images: Cell<Handle>,
    drive: Cell<Option<i32>>,
}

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
#[link(name = "user32")]
extern "system" {
    fn CreatePopupMenu() -> Handle;
    fn AppendMenuW(menu: Handle, flags: u32, id: usize, title: *const u16) -> i32;
    fn TrackPopupMenu(
        menu: Handle,
        flags: u32,
        x: i32,
        y: i32,
        reserved: i32,
        window: Handle,
        rect: *const Rect,
    ) -> i32;
    fn DestroyMenu(menu: Handle) -> i32;
    fn GetFocus() -> Handle;
}
#[link(name = "gdi32")]
extern "system" {
    fn Polyline(dc: Handle, points: *const Point, count: i32) -> i32;
    fn SetDCPenColor(dc: Handle, color: u32) -> u32;
    fn SetDCBrushColor(dc: Handle, color: u32) -> u32;
    fn SaveDC(dc: Handle) -> i32;
    fn RestoreDC(dc: Handle, id: i32) -> i32;
    fn IntersectClipRect(dc: Handle, left: i32, top: i32, right: i32, bottom: i32) -> i32;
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

fn fraction(tree: &Tree, id: usize) -> Option<f64> {
    let node = &tree.nodes[id];
    let total = tree.nodes[node.parent().unwrap_or(id)].logical?;
    let bytes = node.logical?;
    (total != 0).then(|| bytes as f64 / total as f64)
}

pub(super) fn share(tree: &Tree, id: usize) -> String {
    let node = &tree.nodes[id];
    let Some(value) = fraction(tree, id) else {
        return "—".into();
    };
    let approximate = node.partial || node.parent().is_some_and(|p| tree.nodes[p].partial);
    format!("{}{:.1}%", if approximate { "~" } else { "" }, value * 100.)
}

pub(super) fn bytes(value: Option<u64>, partial: bool) -> String {
    let Some(value) = value else {
        return "Unavailable".into();
    };
    let prefix = if partial { "≥" } else { "" };
    if value < 1024 {
        return format!("{prefix}{value} B");
    }
    let mut amount = value as f64;
    let mut unit = "B";
    for next in ["KiB", "MiB", "GiB", "TiB"] {
        if amount < 1024. {
            break;
        }
        amount /= 1024.;
        unit = next;
    }
    format!("{prefix}{amount:.2} {unit}")
}

impl App {
    pub(super) fn model_column(&self, index: usize) -> Option<i32> {
        (0..6)
            .filter(|&i| i < 3 || self.table.extra.get() & (1 << i) != 0)
            .nth(index)
            .map(|i| MODEL[i])
    }

    pub(super) unsafe fn row_height(&self) {
        // A shared empty small-image list sets report row height without per-item data.
        let spacer = ImageList_Create(self.px(16), self.px(24), 32, 0, 1);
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
        let extra = self.table.extra.get();
        for (i, (title, _)) in TREE_COLUMNS.iter().enumerate().skip(3) {
            AppendMenuW(
                menu,
                if extra & (1 << i) != 0 { 8 } else { 0 },
                i,
                wide(title).as_ptr(),
            );
        }
        let button = self.controls.get().columns;
        let mut rect = std::mem::zeroed();
        GetClientRect(button, &mut rect);
        let mut point = Point {
            x: 0,
            y: rect.bottom,
        };
        ClientToScreen(button, &mut point);
        let choice = TrackPopupMenu(
            menu,
            0x102,
            point.x,
            point.y,
            0,
            self.window.get(),
            ptr::null(),
        );
        DestroyMenu(menu);
        if (3..6).contains(&choice) && self.results.borrow().is_none() {
            self.remember_widths();
            self.table.extra.set(extra ^ (1 << choice));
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
        let search = [
            ("Path", 320),
            ("Logical bytes", 140),
            ("Allocated bytes", 140),
            ("Group", 70),
            ("Copies", 72),
            ("Group allocated", 125),
        ];
        let count = match results.as_ref() {
            None => 3 + self.table.extra.get().count_ones() as usize,
            Some(r) if r.duplicates.is_some() => 6,
            Some(_) => 3,
        };
        let old = self.table.count.replace(count);
        self.table.tree_mode.set(tree);
        let sort = self.view.borrow().sort;
        for i in (count..old).rev() {
            send(list, LVM_FIRST + 28, i, 0);
        }
        for i in 0..count {
            let (mut title, width) = if tree {
                let model = self.model_column(i).unwrap();
                let (name, default) = TREE_COLUMNS[MODEL.iter().position(|&n| n == model).unwrap()];
                let saved = self.table.widths.get()[model as usize];
                (
                    name.to_owned(),
                    if saved > 0 { saved } else { self.px(default) },
                )
            } else {
                (search[i].0.to_owned(), self.px(search[i].1))
            };
            if let Some((model, descending)) = sort {
                if tree && self.model_column(i) == Some(model) {
                    title.push_str(if descending { " ▼" } else { " ▲" });
                }
            }
            let title = wide(&title);
            let column = ListColumn {
                mask: 15,
                format: i32::from(i != 0),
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

    unsafe fn drive_icon(&self) -> i32 {
        if let Some(index) = self.table.drive.get() {
            return index;
        }
        let mut info: StockIcon = std::mem::zeroed();
        info.size = size_of::<StockIcon>() as u32;
        let index = if SHGetStockIconInfo(8, 0x4000, &mut info) == 0 {
            info.index
        } else {
            -1
        };
        self.table.drive.set(Some(index));
        index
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
        let details = format!(
            "  •  Size on disk: {}  •  Logical size: {}  •  % of parent uses logical size",
            exact(node.allocated, node.allocated_partial),
            exact(node.logical, node.partial)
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
}

impl App {
    pub(super) unsafe fn dpi_changed(&self) {
        self.table.widths.set([0; 6]);
        self.table.tree_mode.set(false);
        self.row_height();
        self.update_columns();
    }
    fn indent(&self, depth: usize) -> i32 {
        self.px(4 + 18 * depth.min(1024) as i32)
    }
    pub(super) unsafe fn arrow_hit(&self, index: usize, x: i32) -> bool {
        if self.results.borrow().is_some() {
            return false;
        }
        let view = self.view.borrow();
        let Some(row) = view.rows.get(index) else {
            return false;
        };
        let list = self.controls.get().list;
        let left = self.indent(row.depth);
        let x = x + GetScrollPos(list, 0);
        x < (send(list, LVM_FIRST + 29, 0, 0) as i32)
            && (left..left + self.px(20)).contains(&x)
            && view
                .tree
                .as_ref()
                .is_some_and(|tree| !tree.nodes[row.node].children.is_empty())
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

    pub(super) unsafe fn draw_rows(&self, data: isize) -> isize {
        let draw = &*(data as *const CustomDraw);
        match draw.stage {
            1 => return 0x20, // CDDS_PREPAINT: request visible items
            0x10001 => {}
            _ => return 0,
        }
        let index = draw.index;
        let Some(id) = self.node_id(index) else {
            return 0;
        };
        let view = self.view.borrow();
        let Some(tree) = view.tree.as_ref() else {
            return 0;
        };
        let list = self.controls.get().list;
        let dark = self.dark.get();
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
        let state = send(list, LVM_FIRST + 44, index, 3);
        let hover = draw.state & 0x40 != 0 || send(list, LVM_FIRST + 61, 0, 0) == index as isize;
        let color = match (dark, state & 2 != 0, hover) {
            (true, true, _) => 0x60432d,
            (false, true, _) => 0xffe7cc,
            (true, _, true) => 0x343434,
            (false, _, true) => 0xf8f3ee,
            (true, ..) => DARK_SURFACE,
            _ => 0xffffff,
        };
        let saved = SaveDC(dc);
        fill(dc, &area, color);
        let accent = if dark { 0xffc477 } else { 0xad5900 };
        if state & 1 != 0 && GetFocus() == list {
            let stripe = Rect {
                left: 0,
                right: self.px(3),
                top: area.top,
                bottom: area.bottom,
            };
            fill(dc, &stripe, accent);
        }
        SetBkMode(dc, 1);
        SetTextColor(dc, if dark { DARK_TEXT } else { LIGHT_TEXT });
        SelectObject(dc, self.font());
        let tree_mode = self.results.borrow().is_none();
        let mut x = -GetScrollPos(list, 0);
        for column in 0..self.table.count.get() {
            let width = send(list, LVM_FIRST + 29, column, 0) as i32;
            let mut cell = Rect {
                left: x + self.px(8),
                right: x + width - self.px(8),
                top: area.top,
                bottom: area.bottom,
            };
            x += width;
            if cell.left >= cell.right || cell.right < 0 || cell.left >= area.right {
                continue;
            }
            let clip = SaveDC(dc);
            IntersectClipRect(dc, x - width, area.top, x, area.bottom);
            if column == 0 {
                let node = &tree.nodes[id];
                if tree_mode {
                    let row = &view.rows[index];
                    cell.left = x - width + self.indent(row.depth);
                    if !node.children.is_empty() {
                        let cx = cell.left + self.px(10);
                        let cy = (cell.top + cell.bottom) / 2;
                        let points: [(i32, i32); 3] = if row.expanded {
                            [(-4, -2), (0, 2), (4, -2)]
                        } else {
                            [(-2, -4), (2, 0), (-2, 4)]
                        };
                        let points = points.map(|(dx, dy)| Point {
                            x: cx + dx.signum() * self.px(dx.abs()),
                            y: cy + dy.signum() * self.px(dy.abs()),
                        });
                        SelectObject(dc, GetStockObject(19));
                        SetDCPenColor(dc, if dark { 0xdfdfdf } else { 0x535353 });
                        Polyline(dc, points.as_ptr(), 3);
                    }
                    cell.left += self.px(20);
                }
                let size = self.px(16);
                let top = (area.top + area.bottom - size) / 2;
                let drive = id == 0 && view.root.parent().is_none();
                let icon = if drive {
                    self.drive_icon()
                } else {
                    self.icon(id)
                };
                if icon < 0
                    || self.table.images.get() == 0
                    || ImageList_DrawEx(
                        self.table.images.get(),
                        icon,
                        dc,
                        cell.left,
                        top,
                        size,
                        size,
                        0xffffffff,
                        0xffffffff,
                        0x2001,
                    ) == 0
                {
                    let label = if drive {
                        "▣"
                    } else if node.directory {
                        "■"
                    } else {
                        "□"
                    };
                    DrawTextW(dc, wide(label).as_ptr(), -1, &mut cell, 0x24);
                }
                cell.left += size + self.px(6);
            } else if tree_mode && column == 2 {
                let mut bar = Rect {
                    left: cell.left,
                    right: cell.right,
                    top: cell.top + self.px(3),
                    bottom: cell.bottom - self.px(3),
                };
                fill(dc, &bar, if dark { 0x403b36 } else { 0xf6f1ec });
                if let Some(value) = fraction(tree, id) {
                    bar.right = bar.left
                        + ((bar.right - bar.left) as f64 * value.clamp(0., 1.)).round() as i32;
                    fill(dc, &bar, if dark { 0x925723 } else { 0xffcf97 });
                }
                cell.right -= self.px(6);
            }
            let text = self.text(index, column as i32);
            if cell.left < cell.right {
                DrawTextW(
                    dc,
                    text.as_ptr(),
                    text.len() as i32,
                    &mut cell,
                    0x8824 | if column == 0 { 0 } else { 2 },
                );
            }
            RestoreDC(dc, clip);
        }
        RestoreDC(dc, saved);
        4 // CDRF_SKIPDEFAULT
    }
}

unsafe fn fill(dc: Handle, area: &Rect, color: u32) {
    SetDCBrushColor(dc, color);
    FillRect(dc, area, GetStockObject(18));
}
#[repr(C)]
struct StockIcon {
    size: u32,
    icon: Handle,
    index: i32,
    icon_index: i32,
    path: [u16; 260],
}
#[link(name = "shell32")]
extern "system" {
    fn SHGetStockIconInfo(id: i32, flags: u32, info: *mut StockIcon) -> i32;
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tree_sizes_keep_unknown_partial_and_binary_units_distinct() {
        assert_eq!(bytes(None, false), "Unavailable");
        assert_eq!(bytes(Some(0), false), "0 B");
        assert_eq!(bytes(Some(1023), true), "≥1023 B");
        assert_eq!(bytes(Some(1536), false), "1.50 KiB");
        assert_eq!(bytes(Some(1 << 40), false), "1.00 TiB");
    }
}
