use super::*;

pub(super) const DRIVE_BASE: usize = 200;
pub(super) const DRIVE_LAST: usize = DRIVE_BASE + 25;

#[link(name = "kernel32")]
extern "system" {
    fn GetLogicalDrives() -> u32;
    fn GetDriveTypeW(path: *const u16) -> u32;
}

fn drive_path(index: usize) -> String {
    format!("{}:\\", (b'A' + index as u8) as char)
}

impl App {
    pub(super) unsafe fn create_drives(&self) -> bool {
        let mask = GetLogicalDrives();
        let mut drives = [0; 26];
        for (index, slot) in drives.iter_mut().enumerate() {
            if mask & (1 << index) == 0 {
                continue;
            }
            let root = drive_path(index);
            if matches!(GetDriveTypeW(wide(&root).as_ptr()), 2 | 3) {
                *slot = self.button(&root[..2], DRIVE_BASE + index);
                if *slot == 0 {
                    return false;
                }
            }
        }
        self.drives.set(drives);
        true
    }
    pub(super) unsafe fn select_drive(&self, id: usize) {
        let index = id - DRIVE_BASE;
        if self.drives.get()[index] == 0
            || self.job.borrow().is_some()
            || self.folder_dialog.borrow().is_some()
        {
            return;
        }
        let controls = self.controls.get();
        SetWindowTextW(controls.edit, wide(&drive_path(index)).as_ptr());
        SetFocus(controls.scan);
    }
    pub(super) unsafe fn refresh_drives(&self) {
        let path = self.path();
        let view = self.view.borrow();
        let refresh = view.tree.is_some() && view.root == path;
        SetWindowTextW(
            self.controls.get().scan,
            wide(if refresh { "Refresh" } else { "Scan" }).as_ptr(),
        );
        let letter = path
            .components()
            .next()
            .and_then(|component| match component {
                std::path::Component::Prefix(prefix) => match prefix.kind() {
                    std::path::Prefix::Disk(c) | std::path::Prefix::VerbatimDisk(c) => {
                        Some(c.to_ascii_uppercase())
                    }
                    _ => None,
                },
                _ => None,
            });
        self.drive_letter.set(letter);
        let enabled = self.job.borrow().is_none() && self.folder_dialog.borrow().is_none();
        for button in self.drives.get().into_iter().filter(|&b| b != 0) {
            EnableWindow(button, enabled as i32);
            InvalidateRect(button, ptr::null(), 1);
        }
    }

    pub(super) unsafe fn toolbar(&self, width: i32) -> i32 {
        let c = self.controls.get();
        let pad = self.px(12);
        let gap = self.px(6);
        let h = self.px(30);
        let right = width - pad;
        let mut x = pad;
        let mut y = pad;
        let place = |control, x, y, w| {
            let inset = if control == c.edit || control == c.extension {
                self.px(3)
            } else {
                0
            };
            MoveWindow(control, x, y + inset, w, h - 2 * inset, 1);
        };
        let actions = [(c.browse, 108), (c.scan, 105), (c.stop, 76), (c.theme, 113)];
        let action_width = actions.iter().map(|&(_, w)| self.px(w) + gap).sum::<i32>();
        for button in self.drives.get().into_iter().filter(|&b| b != 0) {
            let w = self.px(58);
            if x + w > right {
                x = pad;
                y += h + gap;
            }
            place(button, x, y, w);
            x += w + gap;
        }
        if x + self.px(146) + action_width > right {
            if right - x < self.px(146) {
                x = pad;
                y += h + gap;
            }
            place(c.edit, x, y, (right - x).max(0));
            x = pad;
            y += h + gap;
        } else {
            place(c.edit, x, y, right - x - action_width);
            x = right - action_width + gap;
        }
        for (button, dip) in actions {
            let w = self.px(dip);
            place(button, x, y, w);
            x += w + gap;
        }
        x = pad;
        y += h + gap;
        let views = [(c.back, 78), (c.images, 95), (c.duplicates, 119)];
        let filter = [(c.extension_label, 65), (c.extension, 85), (c.filter, 78)];
        let context = [(c.columns, 94), (c.reveal, 158)];
        for group in [&views[..], &filter[..], &context[..]] {
            let total = group.iter().map(|&(_, w)| self.px(w) + gap).sum::<i32>() - gap;
            if x + total > right {
                x = pad;
                y += h + gap;
            }
            for &(button, dip) in group {
                let w = self.px(dip);
                place(button, x, y, w);
                x += w + gap;
            }
            x += self.px(12);
        }
        if self.changed_count() != 0 {
            let w = self.px(176);
            if x + w > right {
                x = pad;
                y += h + gap;
            }
            place(c.changed, x, y, w);
        }
        y + h + self.px(10)
    }

    pub(super) fn active_action(&self, id: usize) -> bool {
        match id {
            DRIVE_BASE..=DRIVE_LAST => {
                self.drive_letter.get() == Some(b'A' + (id - DRIVE_BASE) as u8)
            }
            ID_BACK | ID_IMAGES | ID_DUPLICATES | ID_FILTER => {
                self.results.borrow().as_ref().map_or(ID_BACK, |r| r.action) == id
            }
            _ => false,
        }
    }
}

// Segoe MDL2 Assets, always accompanied by a text label.
pub(super) fn glyph(id: usize) -> Option<u16> {
    Some(match id {
        DRIVE_BASE..=DRIVE_LAST => 0xeda2,
        ID_BROWSE => 0xe8da,
        ID_SCAN => 0xe72c,
        ID_STOP => 0xe71a,
        ID_BACK => 0xe8fd,
        ID_IMAGES => 0xeb9f,
        ID_DUPLICATES => 0xe8c8,
        ID_FILTER => 0xe721,
        ID_REVEAL => 0xe8a7,
        _ => return None,
    })
}
