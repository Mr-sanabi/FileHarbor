use super::*;

const PICK_DIRECTORY: usize = 27;
const MENU_DISABLED: u32 = 0x0001; // MF_GRAYED
const MENU_CHECKED: u32 = 0x0008;
const MENU_SEPARATOR: u32 = 0x0800;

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

    pub(super) unsafe fn location_menu(&self) {
        if self.scan_cancellation().is_some() || self.folder_dialog.borrow().is_some() {
            return;
        }
        let current_drive = self
            .path()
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
        let menu = CreatePopupMenu();
        if menu == 0 {
            return;
        }
        AppendMenuW(menu, MENU_DISABLED, 0, wide("Drives").as_ptr());
        let mask = GetLogicalDrives();
        let mut available = 0;
        for index in 0..26 {
            let bit = 1 << index;
            if mask & bit == 0 {
                continue;
            }
            let root = drive_path(index);
            if matches!(GetDriveTypeW(wide(&root).as_ptr()), 2 | 3) {
                available |= bit;
                let flags = if current_drive == Some(b'A' + index as u8) {
                    MENU_CHECKED
                } else {
                    0
                };
                AppendMenuW(menu, flags, index + 1, wide(&root).as_ptr());
            }
        }
        if available == 0 {
            AppendMenuW(menu, MENU_DISABLED, 0, wide("No local drives").as_ptr());
        }
        AppendMenuW(menu, MENU_SEPARATOR, 0, ptr::null());
        AppendMenuW(menu, MENU_DISABLED, 0, wide("Directory").as_ptr());
        AppendMenuW(menu, 0, PICK_DIRECTORY, wide("Choose folder…").as_ptr());
        let controls = self.controls.get();
        match self.show_popup(menu, controls.location) as usize {
            PICK_DIRECTORY => self.browse(),
            choice @ 1..=26 if available & (1 << (choice - 1)) != 0 => {
                SetWindowTextW(controls.edit, wide(&drive_path(choice - 1)).as_ptr());
                SetFocus(controls.scan);
            }
            _ => {}
        }
    }

    pub(super) unsafe fn more_menu(&self) {
        let menu = CreatePopupMenu();
        if menu == 0 {
            return;
        }
        let selected = self.selected();
        let node = selected.and_then(|index| self.node_id(index));
        let can_reveal = self.job.borrow().is_none()
            && node.is_some_and(|id| {
                self.view
                    .borrow()
                    .tree
                    .as_ref()
                    .is_some_and(|tree| !tree.nodes[id].wof)
            });
        AppendMenuW(
            menu,
            if can_reveal { 0 } else { MENU_DISABLED },
            1,
            wide("Show in Explorer").as_ptr(),
        );
        let generation = self.scan_generation.get();
        if self.show_popup(menu, self.controls.get().more) == 1
            && can_reveal
            && generation == self.scan_generation.get()
        {
            if let Some(index) = self
                .selected()
                .filter(|&index| Some(index) == selected && self.node_id(index) == node)
            {
                self.shell_action(index, None, true);
            }
        }
    }

    pub(super) fn scan_cancellation(&self) -> Option<bool> {
        self.job
            .borrow()
            .as_ref()
            .map(|job| job.cancel.load(Ordering::Relaxed))
            .or_else(|| {
                self.search_job
                    .borrow()
                    .as_ref()
                    .map(|job| job.cancel.load(Ordering::Relaxed))
            })
    }

    pub(super) unsafe fn scan_button(&self) {
        match self.scan_cancellation() {
            None => self.start(),
            Some(false) => self.stop(),
            Some(true) => {}
        }
    }

    pub(super) unsafe fn update_scan_button(&self) {
        let scan = self.controls.get().scan;
        if scan == 0 {
            return;
        }
        let cancellation = self.scan_cancellation();
        let label = match cancellation {
            Some(true) => "Stopping…",
            Some(false) => "Stop",
            None => {
                let view = self.view.borrow();
                if view.tree.is_some() && view.root == self.path() {
                    "Refresh"
                } else {
                    "Scan"
                }
            }
        };
        let label = wide(label);
        if window_text(scan) != label[..label.len() - 1] {
            SetWindowTextW(scan, label.as_ptr());
            InvalidateRect(scan, ptr::null(), 0);
        }
        EnableWindow(
            scan,
            i32::from(cancellation != Some(true) && self.folder_dialog.borrow().is_none()),
        );
    }

    pub(super) fn toolbar(&self, width: i32, placements: &mut Vec<Placement>) -> i32 {
        let c = self.controls.get();
        let pad = self.px(12);
        let gap = self.px(6);
        let h = self.px(30);
        let right = width - pad;
        let mut place = |control, x, y, w| {
            let inset = if control == c.edit || control == c.extension {
                self.px(3)
            } else {
                0
            };
            placements.push((control, [x, y + inset, w, h - 2 * inset]));
        };
        let location_width = self.px(158);
        let scan_width = self.px(112);
        let icon_width = self.px(34);
        let more_x = right - icon_width;
        let theme_x = more_x - icon_width - gap;
        let scan_x = theme_x - self.px(12) - scan_width;
        let path_x = pad + location_width + gap;
        place(c.location, pad, pad, location_width);
        place(c.edit, path_x, pad, (scan_x - gap - path_x).max(0));
        place(c.scan, scan_x, pad, scan_width);
        place(c.theme, theme_x, pad, icon_width);
        place(c.more, more_x, pad, icon_width);

        let views = [
            (c.back, 78),
            (c.images, 95),
            (c.duplicates, 119),
            (c.changed, 176),
        ];
        let views = &views[..if self.changed_count() == 0 { 3 } else { 4 }];
        let custom = self.extension_choice.get() == Some(ExtensionChoice::Custom);
        let filters = [
            (c.extension_menu, 106),
            (c.extension, if custom { 108 } else { 0 }),
            (c.filter, 78),
            (c.columns, 102),
        ];
        let group_width = |group: &[(Handle, i32)]| {
            group
                .iter()
                .filter(|&&(_, dip)| dip != 0)
                .map(|&(_, dip)| self.px(dip) + gap)
                .sum::<i32>()
                - gap
        };
        let mut place_group = |group: &[(Handle, i32)], mut x, y| {
            for &(control, dip) in group.iter().filter(|&&(_, dip)| dip != 0) {
                let w = self.px(dip);
                place(control, x, y, w);
                x += w + gap;
            }
        };
        let views_y = pad + h + self.px(10);
        let filters_x = right - group_width(&filters);
        let filters_y = if filters_x >= pad + group_width(views) + self.px(16) {
            views_y
        } else {
            views_y + h + gap
        };
        place_group(views, pad, views_y);
        place_group(&filters, filters_x, filters_y);
        filters_y + h + self.px(10)
    }

    pub(super) fn active_action(&self, id: usize) -> bool {
        match id {
            ID_BACK | ID_IMAGES | ID_DUPLICATES | ID_FILTER => {
                self.results.borrow().as_ref().map_or(ID_BACK, |r| r.action) == id
            }
            _ => false,
        }
    }
}
