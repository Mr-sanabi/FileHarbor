use super::*;

pub(super) const DRIVE_BASE: usize = 200;
pub(super) const DRIVE_LAST: usize = DRIVE_BASE + 25;

#[link(name = "kernel32")]
extern "system" {
    fn GetLogicalDrives() -> u32;
    fn GetDriveTypeW(path: *const u16) -> u32;
}

const EXTENSION_PRESETS: &[&str] = &[
    "png", "jpg", "webp", "pdf", "docx", "xlsx", "txt", "mp3", "mp4", "zip", "7z", "exe",
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ExtensionChoice {
    Preset(&'static str),
    Custom,
}

fn drive_path(index: usize) -> String {
    format!("{}:\\", (b'A' + index as u8) as char)
}

impl App {
    pub(super) unsafe fn extension_menu(&self) {
        let controls = self.controls.get();
        if self.job.borrow().is_some()
            || self.search_job.borrow().is_some()
            || self.view.borrow().tree.is_none()
        {
            return;
        }
        let menu = CreatePopupMenu();
        if menu == 0 {
            return;
        }
        let active = self.extension_choice.get();
        for (index, &extension) in EXTENSION_PRESETS.iter().enumerate() {
            AppendMenuW(
                menu,
                if active == Some(ExtensionChoice::Preset(extension)) {
                    8
                } else {
                    0
                },
                index + 1,
                wide(&format!(".{extension}")).as_ptr(),
            );
        }
        AppendMenuW(menu, 0x800, 0, ptr::null()); // MF_SEPARATOR
        let custom_id = EXTENSION_PRESETS.len() + 1;
        AppendMenuW(
            menu,
            if active == Some(ExtensionChoice::Custom) {
                8
            } else {
                0
            },
            custom_id,
            wide("Custom extension…").as_ptr(),
        );

        let choice = self.show_popup(menu, controls.extension_menu) as usize;
        let (choice, label, custom) = if choice == custom_id {
            (ExtensionChoice::Custom, "Custom ▾".to_owned(), true)
        } else if let Some(&extension) = choice
            .checked_sub(1)
            .and_then(|index| EXTENSION_PRESETS.get(index))
        {
            (
                ExtensionChoice::Preset(extension),
                format!(".{extension} ▾"),
                false,
            )
        } else {
            return;
        };

        self.extension_choice.set(Some(choice));
        SetWindowTextW(controls.extension_menu, wide(&label).as_ptr());
        self.layout();
        ShowWindow(controls.extension, if custom { 8 } else { 0 });
        self.update_actions();
        if custom {
            SetFocus(controls.extension);
        }
    }

    pub(super) unsafe fn find_extension(&self) {
        let extension = match self.extension_choice.get() {
            Some(ExtensionChoice::Preset(value)) => value.to_owned(),
            Some(ExtensionChoice::Custom) => {
                String::from_utf16_lossy(&window_text(self.controls.get().extension))
            }
            None => return,
        };
        self.search(SearchMode::Extension(extension));
    }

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
        let filter = [(c.extension_menu, 106), (c.extension, 108), (c.filter, 78)];
        let custom = self.extension_choice.get() == Some(ExtensionChoice::Custom);
        let visible = |control| control != c.extension || custom;
        let context = [(c.columns, 94), (c.reveal, 158)];
        for group in [&views[..], &filter[..], &context[..]] {
            let total = group
                .iter()
                .filter(|&&(control, _)| visible(control))
                .map(|&(_, w)| self.px(w) + gap)
                .sum::<i32>()
                - gap;
            if x + total > right {
                x = pad;
                y += h + gap;
            }
            for &(button, dip) in group.iter().filter(|&&(control, _)| visible(control)) {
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

pub(super) fn icon(id: usize, light_on_blue: bool) -> Option<&'static [u8]> {
    Some(match id {
        DRIVE_BASE..=DRIVE_LAST => include_bytes!("../../assets/icons/drive.png"),
        ID_BROWSE => include_bytes!("../../assets/icons/folder.png"),
        ID_SCAN if light_on_blue => include_bytes!("../../assets/icons/refresh-light.png"),
        ID_SCAN => include_bytes!("../../assets/icons/refresh.png"),
        ID_STOP => include_bytes!("../../assets/icons/stop.png"),
        ID_BACK => include_bytes!("../../assets/icons/files.png"),
        ID_IMAGES => include_bytes!("../../assets/icons/images.png"),
        ID_DUPLICATES => include_bytes!("../../assets/icons/copies.png"),
        ID_FILTER => include_bytes!("../../assets/icons/find.png"),
        ID_REVEAL => include_bytes!("../../assets/icons/explorer.png"),
        _ => return None,
    })
}
