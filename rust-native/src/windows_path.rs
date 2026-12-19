use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::{AsRawHandle, RawHandle};
use std::path::{Component, Path, PathBuf, Prefix};

#[link(name = "kernel32")]
extern "system" {
    fn GetFinalPathNameByHandleW(file: RawHandle, path: *mut u16, len: u32, flags: u32) -> u32;
    fn CompareStringOrdinal(
        first: *const u16,
        first_len: i32,
        second: *const u16,
        second_len: i32,
        ignore_case: i32,
    ) -> i32;
}

pub(crate) fn extended(path: &Path) -> io::Result<PathBuf> {
    match path.components().next() {
        Some(Component::Prefix(prefix)) if path.is_absolute() => match prefix.kind() {
            Prefix::VerbatimDisk(_) => return Ok(path.to_path_buf()),
            Prefix::Disk(_) => {
                let units: Vec<_> = "\\\\?\\"
                    .encode_utf16()
                    .chain(path.as_os_str().encode_wide())
                    .collect();
                return Ok(PathBuf::from(std::ffi::OsString::from_wide(&units)));
            }
            _ => {}
        },
        _ => {}
    }
    Err(io::Error::other("Expected an absolute local-drive path"))
}

pub(crate) fn verify(file: &File, expected: &Path) -> io::Result<()> {
    let expected_units: Vec<_> = expected.as_os_str().encode_wide().collect();
    let mut actual = vec![0u16; 260.max(expected_units.len() + 1)];
    let final_length = |buffer: &mut [u16]| {
        // The buffer is writable for exactly the requested number of UTF-16 units.
        (unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                0,
            )
        }) as usize
    };
    let mut count = final_length(&mut actual);
    if count >= actual.len() {
        actual.resize(count, 0);
        count = final_length(&mut actual);
    }
    if count == 0 {
        return Err(io::Error::last_os_error());
    }
    if actual.get(..count) == Some(expected_units.as_slice()) {
        return Ok(());
    }
    // The paths come from Win32 local paths, with lengths bounded by the UTF-16 path limit.
    if count >= actual.len()
        || unsafe {
            CompareStringOrdinal(
                actual.as_ptr(),
                count as i32,
                expected_units.as_ptr(),
                expected_units.len() as i32,
                1,
            )
        } != 2
    {
        return Err(io::Error::other("File location changed since the scan"));
    }
    // Honor ordinary case-insensitive spelling without accepting a case-only redirect.
    for ancestor in expected
        .ancestors()
        .skip(1)
        .filter(|path| path.is_absolute())
    {
        let attributes = OpenOptions::new()
            .access_mode(0x80) // FILE_READ_ATTRIBUTES
            .share_mode(7)
            .custom_flags(0x0230_0000) // BACKUP_SEMANTICS | OPEN_REPARSE_POINT | OPEN_NO_RECALL
            .open(ancestor)?
            .metadata()?
            .file_attributes();
        if attributes & 0x400 != 0 {
            return Err(io::Error::other("File location changed since the scan"));
        }
    }
    Ok(())
}
