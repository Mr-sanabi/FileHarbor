use super::{
    checked, launch, path_wide, win_error, window_pid, Apartment, Com, Guid, Handle, Interface,
};
use std::ffi::{c_void, OsString};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, RawHandle};
use std::path::{Component, Path, PathBuf, Prefix};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::Poll;
use std::time::{Duration, Instant};

const MAX_REPLY: usize = 32768 * 2;
const CHOSEN_EXIT: u8 = 12;
const CANCELLED: i32 = 0x800704c7u32 as i32;
const PIPE_CONNECTED: i32 = 535;
const PIPE_LISTENING: i32 = 536;
const NO_DATA: i32 = 232;
const PIPE_GONE: i32 = 233;
const PICK_FOLDERS: u32 = 0x20;
const FORCE_FILESYSTEM: u32 = 0x40;
const PATH_MUST_EXIST: u32 = 0x800;
const DONT_ADD_TO_RECENT: u32 = 0x02000000;
const FILESYSTEM_PATH: u32 = 0x80058000;
const FILE_OPEN_DIALOG: Guid = Guid(
    0xdc1c5a9c,
    0xe88a,
    0x4dde,
    [0xa5, 0xa1, 0x60, 0xf8, 0x2a, 0x20, 0xae, 0xf7],
);
const OPEN_DIALOG: Guid = Guid(
    0xd57c7288,
    0xd4ad,
    0x4768,
    [0xbe, 0x02, 0x9d, 0x96, 0x95, 0x32, 0xd9, 0x60],
);
const SHELL_ITEM: Guid = Guid(
    0x43826d1e,
    0xe718,
    0x42ee,
    [0xbc, 0x55, 0xa1, 0xe2, 0x61, 0xc3, 0x7b, 0xfe],
);

#[link(name = "kernel32")]
extern "system" {
    fn CreateNamedPipeW(
        name: *const u16,
        access: u32,
        mode: u32,
        instances: u32,
        out_size: u32,
        in_size: u32,
        timeout: u32,
        security: *const c_void,
    ) -> RawHandle;
    fn ConnectNamedPipe(pipe: RawHandle, overlapped: *mut c_void) -> i32;
    fn SetNamedPipeHandleState(
        pipe: RawHandle,
        mode: *const u32,
        max_count: *const u32,
        timeout: *const u32,
    ) -> i32;
    fn GetNamedPipeClientProcessId(pipe: RawHandle, pid: *mut u32) -> i32;
    fn GetNamedPipeServerProcessId(pipe: RawHandle, pid: *mut u32) -> i32;
}

#[link(name = "ole32")]
extern "system" {
    fn CoCreateInstance(
        class: *const Guid,
        outer: *mut c_void,
        context: u32,
        iid: *const Guid,
        result: *mut Com,
    ) -> i32;
}

#[link(name = "shell32")]
extern "system" {
    fn SHCreateItemFromParsingName(
        name: *const u16,
        context: *const c_void,
        iid: *const Guid,
        result: *mut Com,
    ) -> i32;
}

pub struct Browse {
    child: launch::Child,
    name: String,
    pipe: Option<File>,
    reply: Vec<u8>,
    finished: bool,
}

impl Browse {
    pub fn start(window: Handle, path: &Path) -> Result<Self, String> {
        static NEXT_REQUEST: AtomicUsize = AtomicUsize::new(0);
        let request = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let child = launch::spawn_ordinary(&[
            "--shell-action".into(),
            "browse".into(),
            window.to_string().into(),
            pid.to_string().into(),
            request.to_string().into(),
            path.as_os_str().into(),
        ])?;
        Ok(Self {
            child,
            name: pipe_name(pid, request),
            pipe: None,
            reply: vec![0; MAX_REPLY],
            finished: false,
        })
    }

    pub fn poll(&mut self) -> Result<Poll<Option<PathBuf>>, String> {
        if self.pipe.is_none() {
            let pipe = OpenOptions::new()
                // GENERIC_READ | FILE_WRITE_ATTRIBUTES allows setting message and wait modes.
                .access_mode(0x80000100)
                .security_qos_flags(0x00010000) // SECURITY_IDENTIFICATION
                .open(&self.name);
            match pipe {
                Ok(pipe) => {
                    let mut pid = 0;
                    let handle = pipe.as_raw_handle();
                    if unsafe { GetNamedPipeServerProcessId(handle, &mut pid) } == 0
                        || pid != self.child.pid
                    {
                        return Err("Could not verify the folder dialog process".into());
                    }
                    // PIPE_READMODE_MESSAGE | PIPE_NOWAIT keeps the GUI thread responsive.
                    if unsafe { SetNamedPipeHandleState(handle, &3, null(), null()) } == 0 {
                        return Err(win_error());
                    }
                    self.pipe = Some(pipe);
                }
                Err(error) if matches!(error.raw_os_error(), Some(2 | 231)) => {}
                Err(error) => return Err(error.to_string()),
            }
        }
        // Check for an exit before the read so an already exited helper's buffered path is still read.
        let status = self.child.try_status()?;
        if let Some(pipe) = &mut self.pipe {
            match pipe.read(&mut self.reply) {
                Ok(0) => {}
                Ok(len) => {
                    self.finished = true;
                    return decode_path(&self.reply[..len]).map(|path| Poll::Ready(Some(path)));
                }
                Err(error) if matches!(error.raw_os_error(), Some(NO_DATA | PIPE_GONE)) => {}
                Err(error) => return Err(error.to_string()),
            }
        }
        if let Some(status) = status {
            self.finished = true;
            return if status == 0 {
                Ok(Poll::Ready(None))
            } else {
                Err("The folder dialog did not return a path".into())
            };
        }
        Ok(Poll::Pending)
    }
}

impl Drop for Browse {
    fn drop(&mut self) {
        if !self.finished {
            self.child.terminate();
        }
    }
}

fn pipe_name(pid: u32, request: usize) -> String {
    format!(r"\\.\pipe\FileHarbor-Browse-{pid}-{request}")
}

fn decode_path(bytes: &[u8]) -> Result<PathBuf, String> {
    if bytes.is_empty() || bytes.len() % 2 != 0 || bytes.len() >= MAX_REPLY {
        return Err("The folder dialog returned an invalid path".into());
    }
    let units: Vec<_> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    let path = PathBuf::from(OsString::from_wide(&units));
    local_path(&path)
}

fn local_path(path: &Path) -> Result<PathBuf, String> {
    if matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_)))
    {
        let units: Vec<_> = path.as_os_str().encode_wide().skip(4).collect();
        return crate::scan::normalize_root(Path::new(&OsString::from_wide(&units)));
    }
    crate::scan::normalize_root(path)
}

fn serve(name: &str, owner: Handle, pid: u32) -> Result<File, String> {
    // Outbound, first instance only. One message, nonblocking accept, local clients only.
    let handle = unsafe {
        CreateNamedPipeW(
            super::wide(name).as_ptr(),
            0x00080002,
            0xF,
            1,
            MAX_REPLY as u32,
            0,
            0,
            null(),
        )
    };
    if handle as isize == -1 {
        return Err(win_error());
    }
    let pipe = unsafe { File::from_raw_handle(handle) };
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(5) && window_pid(owner) == pid {
        if unsafe { ConnectNamedPipe(handle, null_mut()) } == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(PIPE_LISTENING) {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            if error.raw_os_error() != Some(PIPE_CONNECTED) {
                return Err(error.to_string());
            }
        }
        let mut actual_pid = 0;
        if unsafe { GetNamedPipeClientProcessId(handle, &mut actual_pid) } == 0 || actual_pid != pid
        {
            return Err("Could not verify the requesting FileHarbor window".into());
        }
        return Ok(pipe);
    }
    Err("FileHarbor could not connect to the folder dialog".into())
}

pub(super) fn run(args: &[OsString]) -> Result<u8, String> {
    let [owner, pid, request, path] = args else {
        return Err("Invalid folder dialog request".into());
    };
    let malformed = |_| "Invalid folder dialog request";
    let owner: Handle = owner.to_string_lossy().parse().map_err(malformed)?;
    let pid: u32 = pid.to_string_lossy().parse().map_err(malformed)?;
    let request: usize = request.to_string_lossy().parse().map_err(malformed)?;
    let mut pipe = serve(&pipe_name(pid, request), owner, pid)?;
    let Some(units) = pick(Path::new(path))? else {
        return Ok(0);
    };
    let bytes: Vec<_> = units.iter().flat_map(|unit| unit.to_le_bytes()).collect();
    if pipe.write(&bytes).map_err(|error| error.to_string())? != bytes.len() {
        return Err("Could not return the selected folder to FileHarbor".into());
    }
    Ok(CHOSEN_EXIT)
}

fn pick(path: &Path) -> Result<Option<Vec<u16>>, String> {
    unsafe {
        checked(
            super::OleInitialize(null()),
            "Could not initialize the folder dialog",
        )?;
        let _apartment = Apartment;
        let mut dialog = null_mut();
        checked(
            CoCreateInstance(&FILE_OPEN_DIALOG, null_mut(), 1, &OPEN_DIALOG, &mut dialog),
            "Could not open the Windows folder dialog",
        )?;
        let dialog = Interface(dialog);
        let table = *dialog.0;
        let set_options: unsafe extern "system" fn(Com, u32) -> i32 =
            std::mem::transmute(*table.add(9));
        checked(
            set_options(
                dialog.0,
                PICK_FOLDERS | FORCE_FILESYSTEM | PATH_MUST_EXIST | DONT_ADD_TO_RECENT,
            ),
            "Could not configure the Windows folder dialog",
        )?;
        let set_title: unsafe extern "system" fn(Com, *const u16) -> i32 =
            std::mem::transmute(*table.add(17));
        checked(
            set_title(dialog.0, super::wide("Choose a folder to scan").as_ptr()),
            "Could not set the folder dialog title",
        )?;
        if let Ok(path) = local_path(path) {
            let mut folder = null_mut();
            if SHCreateItemFromParsingName(
                path_wide(&path).as_ptr(),
                null(),
                &SHELL_ITEM,
                &mut folder,
            ) >= 0
            {
                let folder = Interface(folder);
                let set_folder: unsafe extern "system" fn(Com, Com) -> i32 =
                    std::mem::transmute(*table.add(12));
                set_folder(dialog.0, folder.0);
            }
        }
        let show: unsafe extern "system" fn(Com, Handle) -> i32 =
            std::mem::transmute(*table.add(3));
        // The requesting window can be elevated. The ordinary dialog must not own that window.
        let result = show(dialog.0, 0);
        if result == CANCELLED {
            return Ok(None);
        }
        checked(result, "Could not show the Windows folder dialog")?;
        let get_result: unsafe extern "system" fn(Com, *mut Com) -> i32 =
            std::mem::transmute(*table.add(20));
        let mut item = null_mut();
        checked(
            get_result(dialog.0, &mut item),
            "Could not read the selected folder",
        )?;
        let item = Interface(item);
        let get_name: unsafe extern "system" fn(Com, u32, *mut *mut u16) -> i32 =
            std::mem::transmute(*(*item.0).add(5));
        let mut name = null_mut();
        checked(
            get_name(item.0, FILESYSTEM_PATH, &mut name),
            "The selected folder has no file system path",
        )?;
        let mut units = Vec::new();
        for index in 0..MAX_REPLY / 2 {
            let unit = *name.add(index);
            if unit == 0 {
                break;
            }
            units.push(unit);
        }
        super::CoTaskMemFree(name.cast());
        if units.is_empty() || units.len() == MAX_REPLY / 2 {
            return Err("The folder dialog returned an invalid path".into());
        }
        Ok(Some(units))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picker_reply_preserves_long_local_paths_and_rejects_nonlocal_paths() {
        let path = format!(
            r"D:\{}\{}\{}",
            "a".repeat(100),
            "b".repeat(100),
            "深".repeat(100)
        );
        let reply = |value: &str| {
            value
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            decode_path(&reply(&format!(r"\\?\{path}"))).unwrap(),
            PathBuf::from(path)
        );
        assert!(decode_path(&reply(r"\\?\UNC\server\share")).is_err());
        assert!(decode_path(&[1]).is_err());
    }
}
