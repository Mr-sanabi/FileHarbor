use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io;
use std::mem::{size_of, MaybeUninit};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, RawHandle};
use std::path::{Component, Path, PathBuf, Prefix};
use std::ptr::null_mut;

const DIRECTORY: u32 = 0x10;
const REPARSE: u32 = 0x400;
const OFFLINE_OR_RECALL: u32 = 0x1000 | 0x40000 | 0x400000;
const COMPRESSED_OR_SPARSE: u32 = 0x800 | 0x200;
const OPEN_NO_RECALL: u32 = 0x00100000;
const OPEN_REPARSE_POINT: u32 = 0x00200000;
const SHARE_READ: u32 = 1;
const SHA256_ALGORITHM: [u16; 7] = [83, 72, 65, 50, 53, 54, 0];

#[link(name = "kernel32")]
extern "system" {
    fn GetFileInformationByHandleEx(
        file: RawHandle,
        class: i32,
        info: *mut c_void,
        len: u32,
    ) -> i32;
    fn GetFinalPathNameByHandleW(file: RawHandle, path: *mut u16, len: u32, flags: u32) -> u32;
    fn CompareStringOrdinal(
        first: *const u16,
        first_len: i32,
        second: *const u16,
        second_len: i32,
        ignore_case: i32,
    ) -> i32;
}

#[link(name = "bcrypt")]
extern "system" {
    fn BCryptOpenAlgorithmProvider(
        algorithm: *mut RawHandle,
        id: *const u16,
        implementation: *const u16,
        flags: u32,
    ) -> i32;
    fn BCryptCloseAlgorithmProvider(algorithm: RawHandle, flags: u32) -> i32;
    fn BCryptCreateHash(
        algorithm: RawHandle,
        hash: *mut RawHandle,
        object: *mut u8,
        object_len: u32,
        secret: *const u8,
        secret_len: u32,
        flags: u32,
    ) -> i32;
    fn BCryptHashData(hash: RawHandle, data: *const u8, len: u32, flags: u32) -> i32;
    fn BCryptFinishHash(hash: RawHandle, digest: *mut u8, len: u32, flags: u32) -> i32;
    fn BCryptDestroyHash(hash: RawHandle) -> i32;
}

#[repr(C)]
struct BasicInfo {
    created: i64,
    accessed: i64,
    modified: i64,
    changed: i64,
    attributes: u32,
}

#[repr(C)]
struct StandardInfo {
    allocated: i64,
    logical: i64,
    links: u32,
    delete_pending: u8,
    directory: u8,
}

#[repr(C)]
struct CompressionInfo {
    allocated: i64,
    format: u16,
    shifts: [u8; 3],
    reserved: [u8; 3],
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
#[repr(C)]
pub(super) struct FileIdentity {
    serial: u64,
    id: [u8; 16],
}

pub(super) struct Content {
    pub file: File,
    pub identity: Option<FileIdentity>,
    pub allocated: Option<u64>,
    before: BasicInfo,
}

impl Content {
    pub fn open(
        path: &Path,
        size: u64,
        modified: Option<i64>,
        snapshot: Option<(u64, u64)>,
    ) -> io::Result<Self> {
        let expected = extended(path)?;
        let file = OpenOptions::new()
            .read(true)
            .share_mode(SHARE_READ)
            .custom_flags(OPEN_REPARSE_POINT | OPEN_NO_RECALL)
            .open(&expected)?;
        let before = basic_info(&file)?;
        // SAFETY: FileStandardInfo (class 1) writes a FILE_STANDARD_INFO.
        let standard: StandardInfo = unsafe { info(&file, 1)? };
        if before.attributes & (DIRECTORY | REPARSE | OFFLINE_OR_RECALL) != 0
            || standard.directory != 0
            || standard.delete_pending != 0
            || u64::try_from(standard.logical).ok() != Some(size)
            || modified.is_some_and(|expected| {
                before.modified == 0 || before.modified / 10_000 - 11_644_473_600_000 != expected
            })
        {
            return Err(io::Error::other(
                "File changed since the scan or is unavailable",
            ));
        }
        // Reject ancestor junction changes before reading any file data.
        verify_path(&file, &expected)?;
        let identity: Option<FileIdentity> = if standard.links > 1 || snapshot.is_some() {
            // SAFETY: FileIdInfo (class 18) writes a FILE_ID_INFO.
            Some(unsafe { info(&file, 18)? })
        } else {
            None
        };
        if let Some((serial, reference)) = snapshot {
            let mut id = [0; 16];
            id[..8].copy_from_slice(&reference.to_le_bytes());
            if identity != Some(FileIdentity { serial, id }) {
                return Err(io::Error::other("File identity changed since the scan"));
            }
        }
        let allocated = if before.attributes & COMPRESSED_OR_SPARSE != 0 {
            // SAFETY: FileCompressionInfo (class 8) writes a FILE_COMPRESSION_INFO.
            unsafe { info::<CompressionInfo>(&file, 8) }
                .ok()
                .map(|value| value.allocated)
        } else {
            Some(standard.allocated)
        }
        .and_then(|bytes| u64::try_from(bytes).ok());
        Ok(Self {
            file,
            identity: identity.filter(|_| standard.links > 1),
            allocated,
            before,
        })
    }

    pub fn verify_unchanged(&self) -> io::Result<()> {
        let after = basic_info(&self.file)?;
        if after.modified != self.before.modified || after.changed != self.before.changed {
            return Err(io::Error::other("File changed while being read"));
        }
        Ok(())
    }
}

fn basic_info(file: &File) -> io::Result<BasicInfo> {
    // SAFETY: FileBasicInfo (class 0) writes a FILE_BASIC_INFO.
    unsafe { info(file, 0) }
}

// The caller pairs the Win32 information class with its matching C structure.
unsafe fn info<T>(file: &File, class: i32) -> io::Result<T> {
    let mut value = MaybeUninit::<T>::uninit();
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            class,
            value.as_mut_ptr().cast(),
            size_of::<T>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { value.assume_init() })
}

fn extended(path: &Path) -> io::Result<PathBuf> {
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

fn verify_path(file: &File, expected: &Path) -> io::Result<()> {
    let expected: Vec<_> = expected.as_os_str().encode_wide().collect();
    let mut actual = vec![0u16; 260.max(expected.len() + 1)];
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
    // The paths come from Win32 local paths, with lengths bounded by the UTF-16 path limit.
    if count >= actual.len()
        || unsafe {
            CompareStringOrdinal(
                actual.as_ptr(),
                count as i32,
                expected.as_ptr(),
                expected.len() as i32,
                1,
            )
        } != 2
    {
        return Err(io::Error::other("File location changed since the scan"));
    }
    Ok(())
}

pub(super) struct Sha256(RawHandle);

impl Sha256 {
    pub fn new() -> Result<Self, String> {
        let mut handle = null_mut();
        // The algorithm identifier is null-terminated and the handle is written to local storage.
        bcrypt(unsafe {
            BCryptOpenAlgorithmProvider(&mut handle, SHA256_ALGORITHM.as_ptr(), std::ptr::null(), 0)
        })?;
        Ok(Self(handle))
    }

    pub fn start(&self) -> Result<Hash<'_>, String> {
        let mut handle = null_mut();
        // With a null hash-object buffer, BCrypt allocates and frees the backing memory.
        bcrypt(unsafe {
            BCryptCreateHash(self.0, &mut handle, null_mut(), 0, std::ptr::null(), 0, 0)
        })?;
        Ok(Hash {
            handle,
            _provider: self,
        })
    }
}

impl Drop for Sha256 {
    fn drop(&mut self) {
        unsafe { BCryptCloseAlgorithmProvider(self.0, 0) };
    }
}

pub(super) struct Hash<'a> {
    handle: RawHandle,
    _provider: &'a Sha256,
}

impl Hash<'_> {
    pub fn update(&self, bytes: &[u8]) -> Result<(), String> {
        let len = u32::try_from(bytes.len()).map_err(|_| "SHA-256 buffer exceeds 32-bit range")?;
        bcrypt(unsafe { BCryptHashData(self.handle, bytes.as_ptr(), len, 0) })
    }

    pub fn finish(self) -> Result<[u8; 32], String> {
        let mut digest = [0; 32];
        bcrypt(unsafe {
            BCryptFinishHash(self.handle, digest.as_mut_ptr(), digest.len() as u32, 0)
        })?;
        Ok(digest)
    }
}

impl Drop for Hash<'_> {
    fn drop(&mut self) {
        unsafe { BCryptDestroyHash(self.handle) };
    }
}

fn bcrypt(status: i32) -> Result<(), String> {
    if status < 0 {
        return Err(format!(
            "Windows SHA-256 failed (NTSTATUS 0x{:08X})",
            status as u32
        ));
    }
    Ok(())
}
