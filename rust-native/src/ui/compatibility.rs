use super::*;
use std::io;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetDriveTypeW(root: *const u16) -> u32;
    fn GetThreadErrorMode() -> u32;
    fn SetThreadErrorMode(mode: u32, previous: *mut u32) -> i32;
    fn GetVolumeInformationW(
        root: *const u16,
        label: *mut u16,
        label_size: u32,
        serial: *mut u32,
        component: *mut u32,
        flags: *mut u32,
        file_system: *mut u16,
        file_system_size: u32,
    ) -> i32;
}

pub(super) struct VolumeInfo {
    pub label: String,
    pub file_system: String,
}

impl VolumeInfo {
    pub(super) fn unsupported(&self) -> bool {
        !self.file_system.is_empty() && !self.file_system.eq_ignore_ascii_case("NTFS")
    }
}

pub(super) fn volume_info(root: &[u16]) -> io::Result<VolumeInfo> {
    let mut label = [0; 261];
    let mut system = [0; 261];
    let result = unsafe {
        let current = GetThreadErrorMode();
        let changed = SetThreadErrorMode(current | 1, ptr::null_mut()) != 0; // SEM_FAILCRITICALERRORS
        let ok = GetVolumeInformationW(
            root.as_ptr(),
            label.as_mut_ptr(),
            label.len() as u32,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            system.as_mut_ptr(),
            system.len() as u32,
        ) != 0;
        let result = if ok {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        };
        if changed {
            SetThreadErrorMode(current, ptr::null_mut());
        }
        result
    };
    result?;
    let text = |units: &[u16]| {
        String::from_utf16_lossy(units.split(|&unit| unit == 0).next().unwrap_or(&[]))
    };
    Ok(VolumeInfo {
        label: text(&label),
        file_system: text(&system),
    })
}

pub(super) fn scan_location(path: &Path) -> Result<PathBuf, String> {
    let path = scan::normalize_root(path)
        .map_err(|_| "Choose a folder on a local NTFS drive, or enter its full path.".to_owned())?;
    let root = path.ancestors().last().expect("normalized path has a root");
    let root = path_wide(root);
    match unsafe { GetDriveTypeW(root.as_ptr()) } {
        2 | 3 => {}
        0 | 1 => {
            return Err("This drive is unavailable. Reconnect it or choose another folder.".into())
        }
        _ => return Err(
            "Choose a folder on a local NTFS drive. Network and optical drives are unsupported."
                .into(),
        ),
    }
    match volume_info(&root) {
        Ok(info) if info.unsupported() => {
            return Err(format!(
                "This drive uses {}. Choose an NTFS drive to scan.",
                info.file_system
            ));
        }
        Err(error) if matches!(error.raw_os_error(), Some(21 | 1112)) => {
            return Err(
                "This drive is unavailable. Insert or reconnect it, then try again.".into(),
            );
        }
        _ => {}
    }
    let extended = crate::windows_path::extended(&path)
        .map_err(|_| "Enter a full path to a local folder.".to_owned())?;
    check_directory(std::fs::metadata(extended))?;
    Ok(path)
}

fn check_directory(result: io::Result<std::fs::Metadata>) -> Result<(), String> {
    match result {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err("The path points to a file. Choose its folder instead.".into()),
        Err(error)
            if error.kind() == io::ErrorKind::NotFound || error.raw_os_error() == Some(267) =>
        {
            Err("The folder could not be found. Check the path or choose another folder.".into())
        }
        // An ordinary token may not be able to inspect a real folder. The elevated
        // child verifies it again before opening the volume.
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            if crate::shell::current_process_elevated().unwrap_or(true) {
                Err("Access to this folder was denied. Check its permissions or choose another folder.".into())
            } else {
                Ok(())
            }
        }
        Err(_) => {
            Err("The folder could not be opened. Check the path or choose another folder.".into())
        }
    }
}

pub(super) fn scan_error_message(error: &str) -> &'static str {
    if error.starts_with("Could not allocate a Refresh snapshot")
        || error.starts_with("Not enough free memory")
    {
        "There is not enough memory to finish the scan. Close other apps or choose a smaller folder."
    } else if error.contains("absent in MFT")
        || error.contains("(os error 2)")
        || error.contains("(os error 3)")
    {
        "The folder could not be found. Check the path or choose another folder."
    } else if error.contains("(os error 5)") || error.contains("(os error 1314)") {
        "Access was denied. Run FileHarbor as administrator or choose another folder."
    } else if error.contains("reparse point") || error.contains("changed during the scan") {
        "The folder is a link or its path changed. Choose the actual folder and scan again."
    } else if error.contains("MFT geometry changed") {
        "The drive changed during the scan. Wait for disk activity to settle, then scan again."
    } else {
        "The scan could not finish. Check that the drive is connected and try again."
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_reported_file_systems() {
        for (file_system, unsupported) in [
            ("NTFS", false),
            ("ntfs", false),
            ("FAT32", true),
            ("exFAT", true),
            ("ReFS", true),
            ("", false),
        ] {
            assert_eq!(
                VolumeInfo {
                    label: String::new(),
                    file_system: file_system.into()
                }
                .unsupported(),
                unsupported
            );
        }
    }

    #[test]
    fn preflight_rejects_files_and_missing_folders() {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert!(check_directory(std::fs::metadata(directory)).is_ok());
        assert!(
            check_directory(std::fs::metadata(directory.join("Cargo.toml")))
                .unwrap_err()
                .contains("points to a file")
        );
        assert!(check_directory(Err(io::Error::from_raw_os_error(3)))
            .unwrap_err()
            .contains("could not be found"));
    }
}
