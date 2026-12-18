use super::{wide, win_error, CreateWindowExW, GetModuleHandleW, Handle};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr::null;

const ID_EDIT: isize = 101;
const ID_OK: isize = 1;
const ID_CANCEL: isize = 2;

#[link(name = "user32")]
extern "system" {
    fn DialogBoxIndirectParamW(
        instance: Handle,
        template: *const u16,
        owner: Handle,
        proc: unsafe extern "system" fn(Handle, u32, usize, isize) -> isize,
        param: isize,
    ) -> isize;
    fn EndDialog(window: Handle, result: isize) -> i32;
    fn SetWindowLongPtrW(window: Handle, index: i32, value: isize) -> isize;
    fn GetWindowLongPtrW(window: Handle, index: i32) -> isize;
    fn GetDlgItem(window: Handle, id: i32) -> Handle;
    fn GetWindowTextLengthW(window: Handle) -> i32;
    fn GetWindowTextW(window: Handle, text: *mut u16, count: i32) -> i32;
    fn SendMessageW(window: Handle, message: u32, wparam: usize, lparam: isize) -> isize;
    fn SetFocus(window: Handle) -> Handle;
    fn MessageBoxW(owner: Handle, message: *const u16, caption: *const u16, flags: u32) -> i32;
}

struct Rename {
    current: Vec<u16>,
    result: Option<Vec<u16>>,
}

fn valid_name(name: &[u16]) -> bool {
    !name.is_empty()
        && !name
            .last()
            .is_some_and(|&unit| unit == u16::from(b' ') || unit == u16::from(b'.'))
        && name
            .iter()
            .all(|&unit| unit >= 32 && !b"/\\:*?\"<>|".iter().any(|&byte| u16::from(byte) == unit))
}

unsafe extern "system" fn procedure(
    window: Handle,
    message: u32,
    wparam: usize,
    lparam: isize,
) -> isize {
    unsafe {
        if message == 0x110 {
            // WM_INITDIALOG
            SetWindowLongPtrW(window, (2 * size_of::<isize>()) as i32, lparam);
            let state = &*(lparam as *const Rename);
            let instance = GetModuleHandleW(null());
            let edit = CreateWindowExW(
                0x200,
                wide("EDIT").as_ptr(),
                state.current.as_ptr(),
                0x50010080,
                12,
                12,
                326,
                26,
                window,
                ID_EDIT,
                instance,
                null(),
            );
            let create_button = |label, id, x, style: u32| {
                CreateWindowExW(
                    0,
                    wide("BUTTON").as_ptr(),
                    wide(label).as_ptr(),
                    0x50010000 | style,
                    x,
                    47,
                    76,
                    26,
                    window,
                    id,
                    instance,
                    null(),
                )
            };
            let ok = create_button("OK", ID_OK, 178, 1);
            let cancel = create_button("Cancel", ID_CANCEL, 262, 0);
            if [edit, ok, cancel].contains(&0) {
                EndDialog(window, -2);
                return 1;
            }
            let font = SendMessageW(window, 0x31, 0, 0); // WM_GETFONT
            for control in [edit, ok, cancel] {
                SendMessageW(control, 0x30, font as usize, 1);
            }
            SendMessageW(edit, 0xc5, 255, 0); // EM_LIMITTEXT
            SetFocus(edit);
            SendMessageW(edit, 0xb1, 0, -1); // EM_SETSEL
            return 0;
        }
        if message == 0x10 || (message == 0x111 && wparam & 0xffff == ID_CANCEL as usize) {
            EndDialog(window, 0);
            return 1;
        }
        if message == 0x111 && wparam & 0xffff == ID_OK as usize {
            let edit = GetDlgItem(window, ID_EDIT as i32);
            let mut value = vec![0; (GetWindowTextLengthW(edit) + 1) as usize];
            let written = GetWindowTextW(edit, value.as_mut_ptr(), value.len() as i32);
            value.truncate(written as usize);
            if !valid_name(&value) {
                MessageBoxW(
                    window,
                    wide("Enter a valid Windows file or folder name.").as_ptr(),
                    wide("Rename").as_ptr(),
                    0x30,
                );
                return 1;
            }
            let state = GetWindowLongPtrW(window, (2 * size_of::<isize>()) as i32) as *mut Rename;
            (*state).result = Some(value);
            EndDialog(window, 1);
            return 1;
        }
    }
    0
}

pub(super) fn prompt(owner: Handle, current: &OsStr) -> Result<Option<Vec<u16>>, String> {
    let mut state = Rename {
        current: current.encode_wide().chain([0]).collect(),
        result: None,
    };
    // DLGTEMPLATE is DWORD-aligned, followed by menu, class, title and font.
    let words: Vec<u16> = [
        0x08c0,
        0x80c8, // WS_POPUP | WS_CAPTION | WS_SYSMENU | DS_MODALFRAME | DS_SETFONT | DS_CENTER
        0, 0, 0, 0, 0, 238, 57, 0, 0,
    ]
    .into_iter()
    .chain(wide("Rename"))
    .chain([9])
    .chain(wide("Segoe UI"))
    .collect();
    let mut template = vec![0u32; (words.len() * 2).div_ceil(4)];
    unsafe {
        std::ptr::copy_nonoverlapping(words.as_ptr(), template.as_mut_ptr().cast(), words.len());
        match DialogBoxIndirectParamW(
            GetModuleHandleW(null()),
            template.as_ptr().cast(),
            owner,
            procedure,
            (&mut state as *mut Rename) as isize,
        ) {
            -1 => Err(win_error()),
            -2 => Err("Windows could not create the Rename controls".into()),
            _ => Ok(state.result),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_names_before_shell_rename() {
        for value in [
            "",
            ".",
            "..",
            "a.txt.",
            "a ",
            "dir/file",
            "file:stream",
            "a\u{1}b",
        ] {
            assert!(!valid_name(&value.encode_utf16().collect::<Vec<_>>()));
        }
        assert!(valid_name(&"отчёт.txt".encode_utf16().collect::<Vec<_>>()));
    }
}
