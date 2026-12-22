//! Keeps Windows from loading DLLs out of the folder FileHarbor.exe is in.
//!
//! FileHarbor restarts as administrator, often from Downloads, where any program of the
//! user can leave a `msimg32.dll`. Imported DLLs are resolved before `main`, so the
//! executable itself has to restrict them: `DependentLoadFlags` in its load configuration.
//! `restrict` covers what is loaded later.

const SEARCH_SYSTEM32: u32 = 0x800; // LOAD_LIBRARY_SEARCH_SYSTEM32

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetDefaultDllDirectories(flags: u32) -> i32;
}

/// `IMAGE_LOAD_CONFIG_DIRECTORY64` up to `GuardFlags`, padded to the size Windows 10 knows.
/// The MSVC linker writes its own: see `/DEPENDENTLOADFLAG` in `build.rs`.
#[cfg(target_env = "gnu")]
#[repr(C, align(8))]
pub struct LoadConfig {
    size: u32,
    before: [u8; 74],
    dependent_load_flags: u16,
    after: [u8; 176],
}

/// The linker points the load configuration entry of the executable at this symbol.
#[cfg(target_env = "gnu")]
#[no_mangle]
#[used]
pub static _load_config_used: LoadConfig = LoadConfig {
    size: size_of::<LoadConfig>() as u32,
    before: [0; 74],
    dependent_load_flags: SEARCH_SYSTEM32 as u16,
    after: [0; 176],
};

/// Limits later loads by name to System32. Full paths still work.
///
/// Not for the Shell helper: it has ordinary permissions and hosts Shell extensions,
/// which may look for their own DLLs elsewhere.
pub fn restrict() -> Result<(), String> {
    if unsafe { SetDefaultDllDirectories(SEARCH_SYSTEM32) } == 0 {
        return Err(format!(
            "Could not restrict the DLL search path: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

#[cfg(all(test, target_env = "gnu"))]
mod tests {
    use super::*;

    #[test]
    fn dependent_load_flags_are_where_the_loader_reads_them() {
        assert_eq!(std::mem::offset_of!(LoadConfig, dependent_load_flags), 78);
        assert_eq!(size_of::<LoadConfig>(), 256);
    }
}
