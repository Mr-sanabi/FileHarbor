use std::ffi::{c_void, OsStr};
use std::io;
use std::mem::{size_of, MaybeUninit};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use super::record::{decode, u16_at, u32_at, u64_at, Record};
use super::{check_cancelled, measure_read, Reader, Result, INDEX_MASK};

const VOLUME_DATA: u32 = 0x90064;
const FILE_RECORD: u32 = 0x90068;
// NTFS supports at most 2^32 - 1 files. Memory limits used records separately.
const MAX_RECORDS: u64 = u32::MAX as u64;
// Each extra pass reads only the records added during the previous one.
const GROWTH_PASSES: usize = 4;
const BATCH: usize = 1024 * 1024;
const BLOCKED: u32 = 0x400 | 0x1000 | 0x40000 | 0x400000;
const OPEN_REPARSE_NO_RECALL: u32 = 0x00300000;
const VOLUME_NAME_NONE: u32 = 4;
type Handle = *mut c_void;

#[link(name = "kernel32")]
extern "system" {
    fn GlobalMemoryStatusEx(status: *mut MemoryStatus) -> i32;
    fn GetDriveTypeW(root: *const u16) -> u32;
    fn CreateFileW(
        path: *const u16,
        access: u32,
        share: u32,
        security: *mut c_void,
        disposition: u32,
        flags: u32,
        template: Handle,
    ) -> Handle;
    fn CloseHandle(handle: Handle) -> i32;
    fn DeviceIoControl(
        handle: Handle,
        code: u32,
        input: *const c_void,
        input_len: u32,
        output: *mut c_void,
        output_len: u32,
        transferred: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn SetFilePointerEx(handle: Handle, distance: i64, position: *mut i64, method: u32) -> i32;
    fn ReadFile(
        handle: Handle,
        output: *mut c_void,
        length: u32,
        transferred: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn OpenFileById(
        volume: Handle,
        id: *const FileIdDescriptor,
        access: u32,
        share: u32,
        security: *mut c_void,
        flags: u32,
    ) -> Handle;
    fn GetFileInformationByHandleEx(handle: Handle, class: i32, info: *mut c_void, len: u32)
        -> i32;
    fn GetFinalPathNameByHandleW(file: Handle, path: *mut u16, len: u32, flags: u32) -> u32;
    fn CompareStringOrdinal(
        first: *const u16,
        first_len: i32,
        second: *const u16,
        second_len: i32,
        ignore_case: i32,
    ) -> i32;
    fn LCMapStringEx(
        locale: *const u16,
        flags: u32,
        source: *const u16,
        source_len: i32,
        destination: *mut u16,
        destination_len: i32,
        version: *const c_void,
        reserved: *mut c_void,
        sort_handle: isize,
    ) -> i32;
}

#[repr(C)]
struct MemoryStatus {
    size: u32,
    load: u32,
    total_physical: u64,
    available_physical: u64,
    total_commit: u64,
    available_commit: u64,
    total_virtual: u64,
    available_virtual: u64,
    available_extended_virtual: u64,
}

/// Memory that can be used without paging, or `None` when Windows cannot report it.
pub(super) fn available_memory() -> Option<u64> {
    // Every field is an integer, so a zeroed structure is valid.
    let mut status: MemoryStatus = unsafe { std::mem::zeroed() };
    status.size = size_of::<MemoryStatus>() as u32;
    // The size field describes the live output structure.
    (unsafe { GlobalMemoryStatusEx(&mut status) } != 0)
        .then(|| status.available_physical.min(status.available_commit))
}

#[repr(C)]
struct FileIdDescriptor {
    size: u32,
    kind: i32,
    id: [u64; 2],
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

#[repr(C)]
struct AttributeTagInfo {
    attributes: u32,
    tag: u32,
}

#[repr(C)]
struct FileIdInfo {
    serial: u64,
    id: [u64; 2],
}

pub(super) fn case_equal(first: &[u16], second: &[u16]) -> bool {
    if first.len() > i32::MAX as usize || second.len() > i32::MAX as usize {
        return false;
    }
    // Both buffers are valid for the explicit character counts.
    unsafe {
        CompareStringOrdinal(
            first.as_ptr(),
            first.len() as i32,
            second.as_ptr(),
            second.len() as i32,
            1,
        ) == 2
    }
}

pub(super) fn invariant_lowercase(path: &[u16]) -> Result<Vec<u16>> {
    let length =
        i32::try_from(path.len()).map_err(|_| "NTFS path is too long for lowercase mapping")?;
    let invariant = [0];
    let lowercase = 0x100;
    // The invariant locale name is null-terminated. The source uses its explicit UTF-16 length.
    let needed = unsafe {
        LCMapStringEx(
            invariant.as_ptr(),
            lowercase,
            path.as_ptr(),
            length,
            null_mut(),
            0,
            null(),
            null_mut(),
            0,
        )
    };
    if needed == 0 {
        return Err(os_error("NTFS path lowercase mapping failed"));
    }
    let mut mapped = vec![0; needed as usize];
    // The buffers are non-overlapping and the destination has the queried capacity.
    let written = unsafe {
        LCMapStringEx(
            invariant.as_ptr(),
            lowercase,
            path.as_ptr(),
            length,
            mapped.as_mut_ptr(),
            needed,
            null(),
            null_mut(),
            0,
        )
    };
    if written == 0 {
        return Err(os_error("NTFS path lowercase mapping failed"));
    }
    mapped.truncate(written as usize);
    Ok(mapped)
}

struct File(Handle);

impl Drop for File {
    fn drop(&mut self) {
        // A successful Windows open transfers ownership of this handle.
        unsafe { CloseHandle(self.0) };
    }
}

fn os_error(operation: &str) -> String {
    format!("{operation}: {}", io::Error::last_os_error())
}

fn wide(text: &OsStr) -> Result<Vec<u16>> {
    let mut buffer: Vec<_> = text.encode_wide().collect();
    if buffer.contains(&0) {
        return Err("NTFS path contains a null character".into());
    }
    buffer.push(0);
    Ok(buffer)
}

impl File {
    fn open(path: &OsStr, access: u32, share: u32, flags: u32) -> Result<Self> {
        let path = wide(path)?;
        // The path is null-terminated and no optional pointers are supplied.
        let handle = unsafe {
            CreateFileW(
                path.as_ptr(),
                access,
                share,
                null_mut(),
                3,
                flags,
                null_mut(),
            )
        };
        Self::from_open(handle, "Read-only NTFS open failed")
    }

    fn from_open(handle: Handle, operation: &str) -> Result<Self> {
        if handle as isize == -1 {
            return Err(os_error(operation));
        }
        Ok(Self(handle))
    }

    // Callers pair each repr(C) output type with its Windows information class.
    unsafe fn info<T>(&self, class: i32) -> Result<T> {
        let mut info = MaybeUninit::<T>::uninit();
        if unsafe {
            GetFileInformationByHandleEx(
                self.0,
                class,
                info.as_mut_ptr().cast(),
                size_of::<T>() as u32,
            )
        } == 0
        {
            return Err(os_error("Read-only NTFS metadata query failed"));
        }
        Ok(unsafe { info.assume_init() })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Geometry {
    pub serial: u64,
    sector: u64,
    cluster: u64,
    record: usize,
    clusters: u64,
    valid: u64,
    start: u64,
    version: (u16, u16),
}

impl Geometry {
    fn decode(data: &[u8]) -> Result<Self> {
        if data.len() < 104 || !(8..=data.len() - 96).contains(&(u32_at(data, 96) as usize)) {
            return Err("NTFS volume geometry or version is incomplete".into());
        }
        let geometry = Self {
            serial: u64_at(data, 0),
            sector: u64::from(u32_at(data, 40)),
            cluster: u64::from(u32_at(data, 44)),
            record: u32_at(data, 48) as usize,
            clusters: u64_at(data, 16),
            valid: u64_at(data, 56),
            start: u64_at(data, 64),
            version: (u16_at(data, 100), u16_at(data, 102)),
        };
        if !matches!(geometry.version, (3, 0) | (3, 1))
            || geometry.sector != 512
            || !(512..=65536).contains(&geometry.record)
            || !geometry.record.is_power_of_two()
            || !geometry.cluster.is_power_of_two()
            || geometry.cluster % geometry.record as u64 != 0
            || geometry.start == 0
            || geometry.start >= geometry.clusters
            || geometry.valid % geometry.record as u64 != 0
            || !(6..=MAX_RECORDS).contains(&geometry.count())
            || geometry.clusters.checked_mul(geometry.cluster).is_none()
        {
            return Err("Unsupported geometry, NTFS version or oversized MFT".into());
        }
        Ok(geometry)
    }

    fn count(&self) -> u64 {
        self.valid / self.record as u64
    }

    /// Confirm that `now` describes the same volume with an equal or longer MFT.
    fn check_growth(&self, now: &Self) -> Result<()> {
        let same_volume = Self {
            valid: self.valid,
            ..*now
        } == *self;
        if !same_volume || now.valid < self.valid {
            return Err("MFT geometry changed during enumeration".into());
        }
        Ok(())
    }
}

pub(super) struct Volume(File);

impl Volume {
    pub fn open(drive: char) -> Result<Self> {
        let root = [drive as u16, 58, 92, 0];
        // The root is a null-terminated local-drive path.
        if !matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3) {
            return Err("Select a local fixed or removable NTFS volume".into());
        }
        let device = format!(r"\\.\{drive}:");
        Ok(Self(File::open(OsStr::new(&device), 0x80000000, 3, 0)?))
    }

    pub fn geometry(&self) -> Result<Geometry> {
        let mut response = [0; 4096];
        let transferred = self.ioctl(VOLUME_DATA, &[], &mut response)?;
        Geometry::decode(&response[..transferred])
    }

    fn ioctl(&self, code: u32, input: &[u8], output: &mut [u8]) -> Result<usize> {
        let mut transferred = 0;
        let input_ptr = if input.is_empty() {
            null()
        } else {
            input.as_ptr().cast()
        };
        // The synchronous call receives the exact byte lengths of both live buffers.
        let status = unsafe {
            DeviceIoControl(
                self.0 .0,
                code,
                input_ptr,
                input.len() as u32,
                output.as_mut_ptr().cast(),
                output.len() as u32,
                &mut transferred,
                null_mut(),
            )
        };
        if status == 0 {
            return Err(os_error(if code == FILE_RECORD {
                "MFT record IOCTL failed"
            } else {
                "NTFS volume geometry IOCTL failed"
            }));
        }
        if transferred as usize > output.len() {
            return Err("Invalid NTFS IOCTL reply size".into());
        }
        Ok(transferred as usize)
    }

    fn file_record<'a>(
        &self,
        geometry: &Geometry,
        number: u64,
        buffer: &'a mut [u8],
    ) -> Result<(u64, &'a mut [u8])> {
        let transferred = self.ioctl(FILE_RECORD, &number.to_le_bytes(), buffer)?;
        if transferred < 12 + geometry.record || u32_at(buffer, 8) as usize != geometry.record {
            return Err("Invalid MFT record IOCTL reply length".into());
        }
        let reference = u64_at(buffer, 0);
        if reference & INDEX_MASK > number {
            return Err("MFT record IOCTL returned an out-of-range record".into());
        }
        Ok((reference, &mut buffer[12..12 + geometry.record]))
    }

    fn raw_read<'a>(
        &self,
        g: &Geometry,
        offset: u64,
        len: usize,
        buffer: &'a mut [u8],
    ) -> Result<&'a mut [u8]> {
        let end = offset
            .checked_add(len as u64)
            .ok_or("Raw MFT read offset overflow")?;
        if offset % g.sector != 0
            || len == 0
            || len > BATCH
            || len as u64 % g.sector != 0
            || end > g.clusters * g.cluster
            || end >= i64::MAX as u64
        {
            return Err("Raw MFT read outside the aligned volume range".into());
        }
        let alignment = buffer.as_ptr().align_offset(g.sector as usize);
        let output = &mut buffer[alignment..alignment + len];
        let mut transferred = 0;
        // The byte offset is signed-range checked and the read buffer meets the sector alignment.
        unsafe {
            if SetFilePointerEx(self.0 .0, offset as i64, null_mut(), 0) == 0
                || ReadFile(
                    self.0 .0,
                    output.as_mut_ptr().cast(),
                    len as u32,
                    &mut transferred,
                    null_mut(),
                ) == 0
            {
                return Err(os_error("Raw MFT read failed"));
            }
        }
        if transferred as usize != len {
            return Err("Short read from the MFT extent".into());
        }
        Ok(output)
    }

    /// Enumerate used records. `None` reports a record that could not be decoded.
    /// Returns `false` when the MFT grew and some of its new records were not read.
    pub fn records(
        &self,
        g: &Geometry,
        reader: Reader,
        cancelled: &AtomicBool,
        mut read_time: Option<&mut Duration>,
        mut add: impl FnMut(u64, Option<Record>) -> Result<()>,
    ) -> Result<bool> {
        let mut ioctl_buffer = vec![0; g.record + 15];
        match reader {
            Reader::Ioctl => follow_growth(g, |low, high| {
                let next = |number| {
                    check_cancelled(cancelled)?;
                    let (reference, data) = measure_read(&mut read_time, || {
                        self.file_record(g, number, &mut ioctl_buffer)
                    })?;
                    Ok((reference & INDEX_MASK, ioctl_record(reference, data)))
                };
                enumerate_down(low, high, next, &mut add)?;
                measure_read(&mut read_time, || self.geometry())
            }),
            Reader::Raw => {
                let mut storage = vec![0; BATCH + g.sector as usize - 1];
                let start = g.start * g.cluster;
                let (reference, ioctl_header) =
                    measure_read(&mut read_time, || self.file_record(g, 0, &mut ioctl_buffer))?;
                let raw_header = measure_read(&mut read_time, || {
                    self.raw_read(g, start, g.record, &mut storage)
                })?
                .to_vec();
                let header = decode(&mut raw_header.clone(), true, true)?;
                if (reference >> 48 != 0 && reference >> 48 != u64::from(header.sequence))
                    || header != decode(ioctl_header, false, true)?
                    || header.runs.first().map(|run| run.0) != Some(g.start)
                    || header.logical != Some(g.valid)
                {
                    return Err("Raw MFT extent map does not match NTFS volume metadata".into());
                }
                validate_extents(g, &header.runs)?;
                let mut remaining = g.valid;
                let mut ordinal = 0;
                for &(offset, clusters) in &header.runs {
                    let extent = remaining.min(clusters * g.cluster);
                    for relative in (0..extent).step_by(BATCH) {
                        check_cancelled(cancelled)?;
                        let len = (extent - relative).min(BATCH as u64) as usize;
                        let batch = measure_read(&mut read_time, || {
                            self.raw_read(g, offset * g.cluster + relative, len, &mut storage)
                        })?;
                        for data in batch.chunks_exact_mut(g.record) {
                            check_cancelled(cancelled)?;
                            if ordinal == 0 && data != raw_header {
                                check_extents(&header, &mut data.to_vec())?;
                            }
                            if raw_in_use(data) {
                                add(ordinal, decode(data, true, false).ok())?;
                            }
                            ordinal += 1;
                        }
                    }
                    remaining -= extent;
                    if remaining == 0 {
                        break;
                    }
                }
                if remaining != 0 {
                    return Err("Raw MFT stream truncated during the scan".into());
                }
                let current = measure_read(&mut read_time, || {
                    self.raw_read(g, start, g.record, &mut storage)
                })?;
                let length = check_extents(&header, current)?;
                let now = measure_read(&mut read_time, || self.geometry())?;
                g.check_growth(&now)?;
                // New records can still be waiting in the cache, where a raw read misses them.
                Ok(length == g.valid && now.valid == g.valid)
            }
        }
    }

    pub fn metrics(&self, reference: u64, cloud: bool) -> Result<super::Metrics> {
        let id = FileIdDescriptor {
            size: size_of::<FileIdDescriptor>() as u32,
            kind: 0,
            id: [reference, 0],
        };
        // FILE_READ_ATTRIBUTES, share all, and suppress reparse traversal and recall.
        let handle =
            unsafe { OpenFileById(self.0 .0, &id, 0x80, 7, null_mut(), OPEN_REPARSE_NO_RECALL) };
        let file = File::from_open(handle, "Read-only NTFS metadata open by file ID failed")?;
        let basic: BasicInfo = unsafe { file.info(0)? };
        // Windows can hide the cloud reparse point from this process.
        let blocked = if cloud { 0 } else { BLOCKED };
        if basic.attributes & (blocked | 0x10) != 0 {
            return Err("File is unavailable or has become a reparse point".into());
        }
        let standard: StandardInfo = unsafe { file.info(1)? };
        if standard.delete_pending != 0 || standard.directory != 0 || standard.logical < 0 {
            return Err("File changed during scan".into());
        }
        let allocation = if basic.attributes & (0x200 | 0x800) != 0 {
            let compressed: CompressionInfo = unsafe { file.info(8)? };
            compressed.allocated
        } else {
            standard.allocated
        };
        if allocation < 0 {
            return Err("File allocation is unavailable".into());
        }
        let modified = u64::try_from(basic.modified)
            .ok()
            .and_then(super::timestamp);
        Ok((standard.logical as u64, allocation as u64, modified))
    }
}

// `pass` reads the records in a range and then returns the current geometry.
fn follow_growth(
    initial: &Geometry,
    mut pass: impl FnMut(u64, u64) -> Result<Geometry>,
) -> Result<bool> {
    let (mut low, mut high) = (0, initial.count());
    for _ in 0..GROWTH_PASSES {
        let now = pass(low, high)?;
        initial.check_growth(&now)?;
        if now.count() < high {
            return Err("MFT geometry changed during enumeration".into());
        }
        if now.count() == high {
            return Ok(true);
        }
        (low, high) = (high, now.count());
    }
    Ok(false)
}

// `next` returns the used record at or below a number, which can precede the range.
fn enumerate_down(
    low: u64,
    high: u64,
    mut next: impl FnMut(u64) -> Result<(u64, Option<Record>)>,
    mut add: impl FnMut(u64, Option<Record>) -> Result<()>,
) -> Result<()> {
    let mut end = high;
    while end > low {
        let (ordinal, record) = next(end - 1)?;
        if ordinal < low {
            break;
        }
        add(ordinal, record)?;
        end = ordinal;
    }
    Ok(())
}

// Growth can only extend the known extents. Return the current MFT length.
fn check_extents(initial: &Record, data: &mut [u8]) -> Result<u64> {
    let changed = || String::from("MFT extent map changed during the raw scan");
    let current = decode(data, true, true).map_err(|_| changed())?;
    let kept =
        current.runs.len() >= initial.runs.len()
            && initial.runs.iter().zip(&current.runs).enumerate().all(
                |(index, (before, after))| {
                    let last = index + 1 == initial.runs.len();
                    before.0 == after.0 && (before.1 == after.1 || last && before.1 < after.1)
                },
            );
    match current.logical {
        Some(length)
            if kept && current.sequence == initial.sequence && Some(length) >= initial.logical =>
        {
            Ok(length)
        }
        _ => Err(changed()),
    }
}

fn ioctl_record(reference: u64, data: &mut [u8]) -> Option<Record> {
    decode(data, false, false)
        .ok()
        .filter(|record| reference >> 48 == 0 || reference >> 48 == u64::from(record.sequence))
}

// A nonzero segment without a FILE signature is damaged, so its use is unknown.
fn raw_in_use(data: &[u8]) -> bool {
    if &data[..4] == b"FILE" {
        u16_at(data, 22) & 1 != 0
    } else {
        data.iter().any(|&byte| byte != 0)
    }
}

fn open_path_metadata(path: &Path) -> Result<File> {
    let mut extended = std::ffi::OsString::from(r"\\?\");
    extended.push(path);
    File::open(&extended, 0x80, 7, OPEN_REPARSE_NO_RECALL | 0x02000000)
}

fn file_reference(file: &File, serial: u64) -> Result<u64> {
    let tag: AttributeTagInfo = unsafe { file.info(9)? };
    let standard: StandardInfo = unsafe { file.info(1)? };
    if tag.attributes & BLOCKED != 0 && !super::is_cloud(tag.tag) || standard.delete_pending != 0 {
        return Err("Path is unavailable or has become a reparse point".into());
    }
    let info: FileIdInfo = unsafe { file.info(18)? };
    if info.serial != serial || info.id[1] != 0 {
        return Err("The path does not match the selected NTFS volume".into());
    }
    Ok(info.id[0])
}

pub(super) fn path_reference(path: &Path, serial: u64) -> Result<u64> {
    file_reference(&open_path_metadata(path)?, serial)
}

pub(super) fn verify_scan_root(
    path: &Path,
    expected_path: &Path,
    serial: u64,
    reference: u64,
) -> Result<()> {
    let file = open_path_metadata(path)?;
    if file_reference(&file, serial)? != reference {
        return Err("Win32 could not confirm the selected NTFS directory reference".into());
    }
    // The full reference verifies the volume and directory. The normalized path
    // also reveals a junction in an ancestor that still leads to that directory.
    let expected: Vec<_> = expected_path.as_os_str().encode_wide().collect();
    let mut actual = vec![0u16; expected.len() + 1];
    let count = unsafe {
        GetFinalPathNameByHandleW(
            file.0,
            actual.as_mut_ptr(),
            actual.len() as u32,
            VOLUME_NAME_NONE,
        )
    } as usize;
    if count == 0 {
        return Err(os_error(
            "Win32 could not resolve the selected directory path",
        ));
    }
    if count != expected.len() || actual[..count] != expected {
        return Err("The path to the selected directory changed during the scan. Verify the path before scanning again.".into());
    }
    Ok(())
}

fn validate_extents(g: &Geometry, runs: &[(u64, u64)]) -> Result<()> {
    let mut physical = runs.to_vec();
    physical.sort_unstable();
    let mut previous_end = 0;
    let mut clusters = 0;
    for (start, count) in physical {
        if start < previous_end || start >= g.clusters || count > g.clusters - start {
            return Err("Overlapping or out-of-volume MFT extents".into());
        }
        previous_end = start + count;
        clusters += count;
    }
    if clusters * g.cluster < g.valid {
        return Err("MFT extents do not cover the initialized stream".into());
    }
    Ok(())
}

#[cfg(test)]
impl Volume {
    /// A volume without a usable handle, so every metadata query fails.
    pub fn unavailable() -> Self {
        Self(File(null_mut()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry_reply(records: u64) -> Vec<u8> {
        let mut data = vec![0; 128];
        let mut write =
            |offset: usize, bytes: &[u8]| data[offset..offset + bytes.len()].copy_from_slice(bytes);
        write(16, &(1u64 << 40).to_le_bytes());
        write(40, &512u32.to_le_bytes());
        write(44, &4096u32.to_le_bytes());
        write(48, &1024u32.to_le_bytes());
        write(56, &(records * 1024).to_le_bytes());
        write(64, &786_432u64.to_le_bytes());
        write(96, &32u32.to_le_bytes());
        write(100, &3u16.to_le_bytes());
        write(102, &1u16.to_le_bytes());
        data
    }

    #[test]
    fn geometry_accepts_large_tables_up_to_the_ntfs_file_limit() {
        for records in [6, 2_000_001, 50_000_000, MAX_RECORDS] {
            let geometry = Geometry::decode(&geometry_reply(records)).unwrap();
            assert_eq!(geometry.count(), records);
        }
        for records in [5, MAX_RECORDS + 1] {
            assert!(Geometry::decode(&geometry_reply(records)).is_err());
        }
    }

    #[test]
    fn growth_is_followed_until_the_table_stops_growing() {
        let geometry = |records| Geometry::decode(&geometry_reply(records)).unwrap();
        let run = |sizes: &[u64]| {
            let mut sizes = sizes.iter();
            let mut passes = Vec::new();
            let result = follow_growth(&geometry(100), |low, high| {
                passes.push((low, high));
                Ok(geometry(*sizes.next().unwrap()))
            });
            (result, passes)
        };
        assert_eq!(run(&[100]), (Ok(true), vec![(0, 100)]));
        assert_eq!(
            run(&[120, 121, 121]),
            (Ok(true), vec![(0, 100), (100, 120), (120, 121)])
        );
        let (complete, passes) = run(&[110, 120, 130, 140]);
        assert_eq!((complete, passes.len()), (Ok(false), GROWTH_PASSES));
        assert!(run(&[99]).0.is_err());
        assert!(run(&[120, 110]).0.is_err());
    }

    #[test]
    fn growth_check_rejects_a_different_volume() {
        let initial = Geometry::decode(&geometry_reply(100)).unwrap();
        let mut other = geometry_reply(120);
        assert!(initial
            .check_growth(&Geometry::decode(&other).unwrap())
            .is_ok());
        other[0] = 1;
        assert!(initial
            .check_growth(&Geometry::decode(&other).unwrap())
            .is_err());
    }

    #[test]
    fn enumeration_visits_each_used_record_in_the_range_once() {
        let used = [0, 3, 4, 9, 12];
        let visit = |low, high| {
            let mut seen = Vec::new();
            enumerate_down(
                low,
                high,
                |number| {
                    let found = used.iter().rev().find(|&&ordinal| ordinal <= number);
                    Ok((*found.unwrap(), None))
                },
                |ordinal, _| {
                    seen.push(ordinal);
                    Ok(())
                },
            )
            .unwrap();
            seen
        };
        assert_eq!(visit(0, 10), [9, 4, 3, 0]);
        assert_eq!(visit(10, 13), [12]);
        assert!(visit(10, 12).is_empty());
    }

    #[test]
    fn raw_extent_map_can_grow_but_not_move() {
        // One-byte run lengths and relative cluster offsets.
        let header = |length: u64, runs: &[(u8, u8)]| {
            let clusters: u64 = runs.iter().map(|run| u64::from(run.1)).sum();
            let mut data = vec![0; 1024];
            let mut write = |offset: usize, bytes: &[u8]| {
                data[offset..offset + bytes.len()].copy_from_slice(bytes)
            };
            write(0, b"FILE");
            write(4, &48u16.to_le_bytes());
            write(6, &3u16.to_le_bytes());
            write(16, &1u16.to_le_bytes());
            write(20, &56u16.to_le_bytes());
            write(22, &1u16.to_le_bytes());
            write(24, &144u32.to_le_bytes());
            write(28, &1024u32.to_le_bytes());
            write(56, &0x80u32.to_le_bytes());
            write(60, &80u32.to_le_bytes());
            write(64, &[1]);
            write(80, &(clusters - 1).to_le_bytes());
            write(88, &64u16.to_le_bytes());
            write(96, &(clusters * 4096).to_le_bytes());
            write(104, &length.to_le_bytes());
            write(112, &length.to_le_bytes());
            for (index, &(offset, count)) in runs.iter().enumerate() {
                write(120 + 3 * index, &[0x11, count, offset]);
            }
            write(136, &u32::MAX.to_le_bytes());
            data
        };
        let initial = decode(&mut header(8192, &[(10, 1), (5, 1)]), true, true).unwrap();
        let check = |length, runs: &[(u8, u8)]| check_extents(&initial, &mut header(length, runs));
        assert_eq!(check(8192, &[(10, 1), (5, 1)]), Ok(8192));
        assert_eq!(check(12288, &[(10, 1), (5, 2)]), Ok(12288));
        assert_eq!(check(12288, &[(10, 1), (5, 1), (9, 1)]), Ok(12288));
        assert!(check(8192, &[(10, 2), (5, 1)]).is_err());
        assert!(check(8192, &[(10, 1), (6, 1)]).is_err());
        assert!(check(4096, &[(10, 1), (5, 1)]).is_err());
        assert!(check(8192, &[(10, 2)]).is_err());
        assert!(check_extents(&initial, &mut vec![0; 1024]).is_err());
    }

    #[test]
    fn windows_reports_available_memory() {
        assert!(available_memory().is_some_and(|bytes| bytes != 0));
    }

    #[test]
    fn damaged_records_are_reported_instead_of_stopping_enumeration() {
        let mut data = vec![0; 1024];
        assert!(!raw_in_use(&data));
        data[..4].copy_from_slice(b"BAAD");
        assert!(raw_in_use(&data));
        assert_eq!(ioctl_record(1 << 48, &mut data), None);

        data[..4].copy_from_slice(b"FILE");
        assert!(!raw_in_use(&data));
        data[16..18].copy_from_slice(&2u16.to_le_bytes());
        data[20..22].copy_from_slice(&56u16.to_le_bytes());
        data[22] = 1;
        data[24..28].copy_from_slice(&64u32.to_le_bytes());
        data[28..32].copy_from_slice(&1024u32.to_le_bytes());
        data[56..60].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(raw_in_use(&data));
        assert!(ioctl_record(2 << 48, &mut data).is_some());
        assert!(ioctl_record(0, &mut data).is_some());
        assert_eq!(ioctl_record(3 << 48, &mut data), None);
    }
}
