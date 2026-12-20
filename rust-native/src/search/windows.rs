use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io;
use std::mem::{size_of, MaybeUninit};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, RawHandle};
use std::path::Path;
use std::ptr::null_mut;

const DIRECTORY: u32 = 0x10;
const REPARSE: u32 = 0x400;
const OFFLINE_OR_RECALL: u32 = 0x1000 | 0x40000 | 0x400000;
const COMPRESSED_OR_SPARSE: u32 = 0x800 | 0x200;
const OPEN_NO_RECALL: u32 = 0x00100000;
const OPEN_REPARSE_POINT: u32 = 0x00200000;
// Let other programs move or delete a file while it is read. Publication checks it again.
const SHARE_READ_DELETE: u32 = 1 | 4;
const SHA256_ALGORITHM: [u16; 7] = [83, 72, 65, 50, 53, 54, 0];

#[link(name = "kernel32")]
extern "system" {
    fn GetFileInformationByHandleEx(
        file: RawHandle,
        class: i32,
        info: *mut c_void,
        len: u32,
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

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
#[repr(C)]
pub(super) struct FileIdentity {
    serial: u64,
    id: [u8; 16],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ContentStamp {
    pub size: u64,
    pub allocated: Option<u64>,
    pub identity: FileIdentity,
    links: u32,
    created: i64,
    modified: i64,
    changed: i64,
    attributes: u32,
}

impl ContentStamp {
    pub fn matches_snapshot(self, size: u64, modified: Option<i64>) -> bool {
        self.size == size
            && modified.is_none_or(|expected| {
                self.modified != 0 && self.modified / 10_000 - 11_644_473_600_000 == expected
            })
    }

    /// The volume serial and file reference that a scan records for this file.
    #[cfg(test)]
    pub fn snapshot(self) -> (u64, u64) {
        let reference = self.identity.id[..8].try_into().unwrap();
        (self.identity.serial, u64::from_le_bytes(reference))
    }

    pub fn hardlink_identity(self) -> Option<FileIdentity> {
        (self.links > 1).then_some(self.identity)
    }
}

#[derive(Debug)]
pub(super) struct Content {
    pub file: File,
    pub stamp: ContentStamp,
}

impl Content {
    pub fn open(path: &Path, snapshot: Option<(u64, u64)>) -> io::Result<Self> {
        let expected = crate::windows_path::extended(path)?;
        let file = OpenOptions::new()
            .read(true)
            .share_mode(SHARE_READ_DELETE)
            .custom_flags(OPEN_REPARSE_POINT | OPEN_NO_RECALL)
            .open(&expected)?;
        // Reject ancestor junction changes before reading any file data.
        crate::windows_path::verify(&file, &expected)?;
        let stamp = content_stamp(&file)?;
        if let Some((serial, reference)) = snapshot {
            let mut id = [0; 16];
            id[..8].copy_from_slice(&reference.to_le_bytes());
            if stamp.identity != (FileIdentity { serial, id }) {
                return Err(io::Error::other("File identity changed since the scan"));
            }
        }
        Ok(Self { file, stamp })
    }

    pub fn current_stamp(&self) -> io::Result<ContentStamp> {
        content_stamp(&self.file)
    }
}

fn content_stamp(file: &File) -> io::Result<ContentStamp> {
    let basic = basic_info(file)?;
    // SAFETY: FileStandardInfo (class 1) writes a FILE_STANDARD_INFO.
    let standard: StandardInfo = unsafe { info(file, 1)? };
    if basic.attributes & (DIRECTORY | REPARSE | OFFLINE_OR_RECALL) != 0
        || standard.directory != 0
        || standard.delete_pending != 0
    {
        return Err(io::Error::other("File is unavailable for content search"));
    }
    let size = u64::try_from(standard.logical)
        .map_err(|_| io::Error::other("File size is unavailable"))?;
    // SAFETY: FileIdInfo (class 18) writes a FILE_ID_INFO.
    let identity = unsafe { info(file, 18)? };
    let allocated = if basic.attributes & COMPRESSED_OR_SPARSE != 0 {
        // SAFETY: FileCompressionInfo (class 8) writes a FILE_COMPRESSION_INFO.
        unsafe { info::<CompressionInfo>(file, 8) }
            .ok()
            .map(|value| value.allocated)
    } else {
        Some(standard.allocated)
    }
    .and_then(|bytes| u64::try_from(bytes).ok());
    Ok(ContentStamp {
        size,
        allocated,
        identity,
        links: standard.links,
        created: basic.created,
        modified: basic.modified,
        changed: basic.changed,
        attributes: basic.attributes,
    })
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
