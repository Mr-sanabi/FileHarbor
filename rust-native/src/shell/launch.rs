use super::{checked, path_wide, wide, win_error, window_pid, Apartment, Handle, OleInitialize};
use std::ffi::{c_void, OsStr, OsString};
use std::mem::{size_of, zeroed};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::IntoRawHandle;
use std::path::Path;
use std::ptr::{null, null_mut};

#[repr(C)]
struct StartupInfo {
    size: u32,
    reserved: *mut u16,
    desktop: *mut u16,
    title: *mut u16,
    geometry: [u32; 7],
    flags: u32,
    show: u16,
    reserved_size: u16,
    reserved_data: *mut u8,
    handles: [Handle; 3],
}

#[repr(C)]
struct StartupInfoEx {
    info: StartupInfo,
    attributes: *mut c_void,
}

#[repr(C)]
struct ProcessInfo {
    process: Handle,
    thread: Handle,
    pid: u32,
    tid: u32,
}

#[repr(C)]
struct ExecuteInfo {
    size: u32,
    mask: u32,
    window: Handle,
    verb: *const u16,
    file: *const u16,
    parameters: *const u16,
    directory: *const u16,
    show: i32,
    instance: Handle,
    item: *const c_void,
    class: *const u16,
    class_key: Handle,
    hot_key: u32,
    icon_or_monitor: Handle,
    process: Handle,
}

#[link(name = "shell32")]
extern "system" {
    fn ShellExecuteExW(info: *mut ExecuteInfo) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> Handle;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> Handle;
    fn CloseHandle(handle: *mut c_void) -> i32;
    fn InitializeProcThreadAttributeList(
        list: *mut c_void,
        count: u32,
        flags: u32,
        size: *mut usize,
    ) -> i32;
    fn UpdateProcThreadAttribute(
        list: *mut c_void,
        flags: u32,
        kind: usize,
        value: *const c_void,
        size: usize,
        previous: *mut c_void,
        returned: *mut usize,
    ) -> i32;
    fn DeleteProcThreadAttributeList(list: *mut c_void);
    fn CreateProcessW(
        path: *const u16,
        command: *mut u16,
        process_attributes: *const c_void,
        thread_attributes: *const c_void,
        inherit: i32,
        flags: u32,
        environment: *const c_void,
        directory: *const u16,
        startup: *const StartupInfoEx,
        child: *mut ProcessInfo,
    ) -> i32;
    fn ResumeThread(thread: Handle) -> u32;
    fn TerminateProcess(process: Handle, status: u32) -> i32;
    fn GetExitCodeProcess(process: Handle, status: *mut u32) -> i32;
    fn WaitForSingleObject(process: Handle, timeout: u32) -> u32;
}

#[link(name = "advapi32")]
extern "system" {
    fn OpenProcessToken(process: Handle, access: u32, token: *mut Handle) -> i32;
    fn GetTokenInformation(
        token: Handle,
        class: u32,
        data: *mut c_void,
        length: u32,
        returned: *mut u32,
    ) -> i32;
}

#[link(name = "userenv")]
extern "system" {
    fn CreateEnvironmentBlock(environment: *mut *mut c_void, token: Handle, inherit: i32) -> i32;
    fn DestroyEnvironmentBlock(environment: *mut c_void) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn GetShellWindow() -> Handle;
    fn AllowSetForegroundWindow(pid: u32) -> i32;
    fn PostMessageW(window: Handle, message: u32, wparam: usize, lparam: isize) -> i32;
}

struct KernelHandle(Handle);
impl Drop for KernelHandle {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0 as *mut c_void);
        }
    }
}

pub(super) struct Child {
    process: KernelHandle,
    pub pid: u32,
}

impl Child {
    fn status(&self, timeout: u32) -> Result<Option<u32>, String> {
        match unsafe { WaitForSingleObject(self.process.0, timeout) } {
            0 => {
                let mut status = 0;
                if unsafe { GetExitCodeProcess(self.process.0, &mut status) } == 0 {
                    return Err(win_error());
                }
                Ok(Some(status))
            }
            258 => Ok(None),
            _ => Err(win_error()),
        }
    }

    pub fn try_status(&self) -> Result<Option<u32>, String> {
        self.status(0)
    }

    pub fn terminate(&self) {
        unsafe { TerminateProcess(self.process.0, 1) };
    }
}

struct Attributes(*mut c_void);
impl Drop for Attributes {
    fn drop(&mut self) {
        unsafe {
            DeleteProcThreadAttributeList(self.0);
        }
    }
}

struct Environment(*mut c_void);
impl Drop for Environment {
    fn drop(&mut self) {
        unsafe {
            DestroyEnvironmentBlock(self.0);
        }
    }
}

fn token(process: Handle, access: u32) -> Result<KernelHandle, String> {
    let mut token = 0;
    if unsafe { OpenProcessToken(process, access, &mut token) } == 0 {
        return Err(win_error());
    }
    Ok(KernelHandle(token))
}

fn is_elevated(token: Handle) -> Result<bool, String> {
    let (mut value, mut read) = (0u32, 0);
    if unsafe { GetTokenInformation(token, 20, (&mut value as *mut u32).cast(), 4, &mut read) } == 0
    {
        return Err(win_error());
    }
    Ok(value != 0)
}

pub(crate) fn current_process_elevated() -> Result<bool, String> {
    let token = token(unsafe { GetCurrentProcess() }, 8)?;
    is_elevated(token.0)
}

pub(super) fn check_current() -> Result<(), String> {
    if current_process_elevated()? {
        return Err("Shell actions require ordinary user permissions".into());
    }
    Ok(())
}

pub(crate) fn restart_scan_as_administrator(
    window: Handle,
    root: Option<&Path>,
    reader: &str,
) -> Result<bool, String> {
    let exe = std::env::current_exe().map_err(|error| error.to_string())?;
    let executable = path_wide(&exe);
    let verb = wide("runas");
    let mut parameters = Vec::new();
    let mut arguments = vec![OsStr::new("--mft-reader"), OsStr::new(reader)];
    if let Some(root) = root {
        arguments.extend([OsStr::new("--scan-root"), root.as_os_str()]);
    }
    for argument in arguments {
        quoted(&mut parameters, argument);
    }
    parameters.push(0);

    checked(
        unsafe { OleInitialize(null()) },
        "Could not initialize the Windows Shell",
    )?;
    let _apartment = Apartment;
    let mut info = ExecuteInfo {
        size: size_of::<ExecuteInfo>() as u32,
        mask: 0x0000_0500, // SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI
        window,
        verb: verb.as_ptr(),
        file: executable.as_ptr(),
        parameters: parameters.as_ptr(),
        show: 1,
        ..unsafe { zeroed() }
    };
    if unsafe { ShellExecuteExW(&mut info) } != 0 {
        return Ok(true);
    }
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() == Some(1223) {
        return Ok(false); // ERROR_CANCELLED
    }
    Err(error.to_string())
}

pub(super) fn show_properties(window: Handle, item: *const c_void) -> Result<(), String> {
    let verb = wide("properties");
    let mut info = ExecuteInfo {
        size: size_of::<ExecuteInfo>() as u32,
        mask: 0x0000_050c, // SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI | SEE_MASK_INVOKEIDLIST
        window,
        verb: verb.as_ptr(),
        item,
        show: 1,
        ..unsafe { zeroed() }
    };
    if unsafe { ShellExecuteExW(&mut info) } != 0 {
        Ok(())
    } else {
        Err(win_error())
    }
}

fn quoted(command: &mut Vec<u16>, value: &OsStr) {
    const SLASH: u16 = b'\\' as u16;
    const QUOTE: u16 = b'"' as u16;
    if !command.is_empty() {
        command.push(b' ' as u16);
    }
    command.push(QUOTE);
    let mut slashes = 0;
    for unit in value.encode_wide() {
        if unit == SLASH {
            slashes += 1;
            continue;
        }
        let count = if unit == QUOTE {
            slashes * 2 + 1
        } else {
            slashes
        };
        command.extend(std::iter::repeat_n(SLASH, count));
        command.push(unit);
        slashes = 0;
    }
    command.extend(std::iter::repeat_n(SLASH, slashes * 2));
    command.push(QUOTE);
}

pub(super) fn ordinary(
    arguments: &[OsString],
    notify: Option<(Handle, usize)>,
) -> Result<(), String> {
    let child = spawn_ordinary(arguments)?;
    if let Some((window, generation)) = notify {
        std::thread::spawn(move || {
            let result = child.status(u32::MAX).ok().flatten().unwrap_or_default();
            unsafe {
                PostMessageW(
                    window,
                    super::COMPLETED_MESSAGE,
                    generation,
                    result as isize,
                );
            }
        });
    }
    Ok(())
}

pub(super) fn spawn_ordinary(arguments: &[OsString]) -> Result<Child, String> {
    let current = token(unsafe { GetCurrentProcess() }, 8)?;
    let executable = std::env::current_exe().map_err(|error| error.to_string())?;
    if !is_elevated(current.0)? {
        let child = std::process::Command::new(executable)
            .args(arguments)
            .spawn()
            .map_err(|error| error.to_string())?;
        let pid = child.id();
        unsafe { AllowSetForegroundWindow(pid) };
        return Ok(Child {
            process: KernelHandle(child.into_raw_handle() as Handle),
            pid,
        });
    }

    unsafe {
        let explorer = window_pid(GetShellWindow());
        if explorer == 0 {
            return Err("Windows Explorer is unavailable on this desktop".into());
        }
        // Explorer is the only allowed parent. No handles are inherited, and the
        // helper must have an ordinary token before its first instruction runs.
        let parent = KernelHandle(OpenProcess(0x1080, 0, explorer));
        if parent.0 == 0 {
            return Err(win_error());
        }
        let parent_token = token(parent.0, 0xa)?;
        if is_elevated(parent_token.0)? {
            return Err("Windows Explorer is running elevated".into());
        }
        let mut environment = null_mut();
        if CreateEnvironmentBlock(&mut environment, parent_token.0, 0) == 0 {
            return Err(win_error());
        }
        let environment = Environment(environment);
        let mut size = 0usize;
        InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size);
        if size == 0 {
            return Err(win_error());
        }
        let mut storage = vec![0usize; size.div_ceil(size_of::<usize>())];
        let list = storage.as_mut_ptr().cast();
        if InitializeProcThreadAttributeList(list, 1, 0, &mut size) == 0 {
            return Err(win_error());
        }
        let attributes = Attributes(list);
        if UpdateProcThreadAttribute(
            attributes.0,
            0,
            0x20000,
            (&parent.0 as *const Handle).cast(),
            size_of::<Handle>(),
            null_mut(),
            null_mut(),
        ) == 0
        {
            return Err(win_error());
        }
        let mut startup: StartupInfoEx = zeroed();
        startup.info.size = size_of::<StartupInfoEx>() as u32;
        startup.attributes = attributes.0;
        let mut child: ProcessInfo = zeroed();
        let mut command = Vec::new();
        quoted(&mut command, executable.as_os_str());
        for value in arguments {
            quoted(&mut command, value);
        }
        command.push(0);
        let path: Vec<u16> = executable.as_os_str().encode_wide().chain([0]).collect();
        // EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED
        if CreateProcessW(
            path.as_ptr(),
            command.as_mut_ptr(),
            null(),
            null(),
            0,
            0x0808_0404,
            environment.0,
            null(),
            &startup,
            &mut child,
        ) == 0
        {
            return Err(win_error());
        }
        let process = KernelHandle(child.process);
        let thread = KernelHandle(child.thread);
        let start = (|| {
            let child_token = token(process.0, 8)?;
            if is_elevated(child_token.0)? {
                return Err("Windows assigned the helper an elevated token".into());
            }
            AllowSetForegroundWindow(child.pid);
            if ResumeThread(thread.0) == u32::MAX {
                return Err(win_error());
            }
            Ok(())
        })();
        if start.is_err() {
            TerminateProcess(process.0, 1);
        }
        start.map(|()| Child {
            process,
            pid: child.pid,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_drive_roots_and_paths_with_spaces() {
        let mut command = Vec::new();
        quoted(&mut command, OsStr::new("C:\\"));
        quoted(&mut command, OsStr::new("D:\\work files\\item.txt"));
        assert_eq!(
            String::from_utf16(&command).unwrap(),
            "\"C:\\\\\" \"D:\\work files\\item.txt\""
        );
    }
}
