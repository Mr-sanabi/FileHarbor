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
        let mut any_local = false;
        let mut available = 0;
        for index in 0..26 {
            let bit = 1 << index;
            if mask & bit == 0 {
                continue;
            }
            let root = drive_path(index);
            if matches!(GetDriveTypeW(wide(&root).as_ptr()), 2 | 3) {
                any_local = true;
                if let Ok(info) = super::compatibility::volume_info(&wide(&root)) {
                    if info.unsupported() {
                        let label = wide(&format!("{root} ({}, unsupported)", info.file_system));
                        AppendMenuW(menu, MENU_DISABLED, index + 1, label.as_ptr());
                        continue;
                    }
                }
                available |= bit;
                let flags = if current_drive == Some(b'A' + index as u8) {
                    MENU_CHECKED
                } else {
                    0
                };
                AppendMenuW(menu, flags, index + 1, wide(&root).as_ptr());
            }
        }
        if !any_local {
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

    /// The settings button: theme and the action for the selected item.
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
        AppendMenuW(menu, MENU_SEPARATOR, 0, ptr::null());
        AppendMenuW(
            menu,
            0,
            2,
            wide(if self.dark.get() {
                "Light theme"
            } else {
                "Dark theme"
            })
            .as_ptr(),
        );
        let generation = self.scan_generation.get();
        match self.show_popup(menu, self.controls.get().more) {
            1 if can_reveal && generation == self.scan_generation.get() => {
                if let Some(index) = self
                    .selected()
                    .filter(|&index| Some(index) == selected && self.node_id(index) == node)
                {
                    self.shell_action(index, None, true);
                }
            }
            2 => self.toggle_theme(),
            _ => {}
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
                    "Rescan"
                } else {
                    "Scan"
                }
            }
        };
        let label = wide(label);
        if window_text(scan) != label[..label.len() - 1] {
            SetWindowTextW(scan, label.as_ptr());
            InvalidateRect(scan, ptr::null(), 0);
            // The button fits its label.
            self.layout();
        }
        // Scan needs a path; Stop needs none.
        let has_path = cancellation.is_some() || !self.path().as_os_str().is_empty();
        EnableWindow(
            scan,
            i32::from(
                cancellation != Some(true) && has_path && self.folder_dialog.borrow().is_none(),
            ),
        );
    }

    /// Places the toolbar and the tab bar and returns where the table starts.
    pub(super) unsafe fn toolbar(&self, width: i32, placements: &mut Vec<Placement>) -> i32 {
        let c = self.controls.get();
        let px = |dip| self.px(dip);
        let (pad, gap, height) = (px(10), px(8), px(28));
        let mut chrome = Chrome::default();
        let right = width - pad;
        let top = px(6);
        let location = self.button_width(ID_LOCATION, "Open");
        let scan_label = String::from_utf16_lossy(&window_text(c.scan));
        let scan = self.button_width(ID_SCAN, &scan_label).max(px(52));
        let more_x = right - height;
        let scan_x = more_x - gap - scan;
        let path_x = pad + location + gap;
        placements.push((c.location, [pad, top, location, height]));
        placements.push((c.scan, [scan_x, top, scan, height]));
        placements.push((c.more, [more_x, top, height, height]));
        chrome.path = Rect {
            left: path_x,
            top,
            right: (scan_x - gap).max(path_x),
            bottom: top + height,
        };
        placements.push((c.edit, self.edit_area(&chrome.path)));
        chrome.toolbar = px(40);
        let mut y = chrome.toolbar;
        if self.job.borrow().is_some() {
            chrome.progress = Some(Rect {
                left: 0,
                top: y,
                right: width,
                bottom: y + px(3),
            });
            y += px(3);
        }

        let tab = |id, label: &str| (id, self.button_width(id, label));
        let mut views = vec![
            tab(ID_BACK, "Files"),
            tab(ID_IMAGES, "Images"),
            tab(ID_DUPLICATES, "Duplicates"),
        ];
        if self.changed_count() != 0 {
            views.push(tab(
                ID_CHANGED,
                &String::from_utf16_lossy(&window_text(c.changed)),
            ));
        }
        let custom = self.extension_choice.get() == Some(ExtensionChoice::Custom);
        let has_tree = self.view.borrow().tree.is_some();
        let mut filters = vec![tab(
            ID_EXTENSION_MENU,
            &String::from_utf16_lossy(&window_text(c.extension_menu)),
        )];
        if custom {
            filters.push((ID_EXTENSION, px(108)));
        }
        filters.push(tab(ID_FILTER, "Find"));
        filters.push(tab(ID_COLUMNS, "Columns ▾"));
        let tab_gap = px(2);
        let group_width =
            |group: &[(usize, i32)]| group.iter().map(|&(_, w)| w + tab_gap).sum::<i32>() - tab_gap;
        let row = px(34);
        let filters_x = right - group_width(&filters);
        let wrap = filters_x < pad + group_width(&views) + px(16);
        let mut x = pad;
        for &(id, w) in &views {
            placements.push((self.control_for(id), [x, y + px(4), w, px(26)]));
            x += w + tab_gap;
        }
        let filters_y = if wrap { y + row } else { y };
        let mut x = if wrap { pad } else { filters_x };
        for &(id, w) in &filters {
            let control = self.control_for(id);
            if id == ID_EXTENSION {
                let area = Rect {
                    left: x,
                    top: filters_y + px(4),
                    right: x + w,
                    bottom: filters_y + px(30),
                };
                placements.push((control, self.edit_area(&area)));
                chrome.extension = Some(area);
            } else {
                // The filters apply to a scanned tree, so the start screen hides them.
                let shown = if has_tree { w } else { 0 };
                placements.push((control, [x, filters_y + px(4), shown, px(26)]));
            }
            x += w + tab_gap;
        }
        chrome.tabs = Rect {
            left: 0,
            top: y,
            right: width,
            bottom: y + if wrap { 2 * row } else { row },
        };
        chrome.content = chrome.tabs.bottom + 1;
        self.chrome.set(chrome);
        chrome.content
    }

    /// The edit control inside a drawn input box: padded and vertically centred.
    fn edit_area(&self, area: &Rect) -> [i32; 4] {
        let line = self.px(17);
        let inset = self.px(9);
        [
            area.left + inset,
            area.top + (area.bottom - area.top - line) / 2,
            (area.right - area.left - 2 * inset).max(0),
            line,
        ]
    }

    pub(super) fn control_for(&self, id: usize) -> Handle {
        let c = self.controls.get();
        match id {
            ID_BACK => c.back,
            ID_IMAGES => c.images,
            ID_DUPLICATES => c.duplicates,
            ID_CHANGED => c.changed,
            ID_EXTENSION_MENU => c.extension_menu,
            ID_EXTENSION => c.extension,
            ID_FILTER => c.filter,
            ID_COLUMNS => c.columns,
            _ => 0,
        }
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
