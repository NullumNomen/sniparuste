//! Starting with Windows, through the current user's Run key. The registry is
//! the only place that knows, so the setting is always what Windows will do.

use crate::gdi::wide;
use std::os::windows::ffi::OsStrExt;
use std::ptr::null_mut;
use windows_sys::Win32::System::Registry::*;

const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
/// Where Task Manager notes the startup programs it was told to disable.
const APPROVED: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\Run";
const NAME: &str = "Sniparuste";

/// This program's quoted path, with the terminating zero.
fn command() -> Option<Vec<u16>> {
    let exe = std::env::current_exe().ok()?;
    let quote = b'"' as u16;
    Some([quote].into_iter().chain(exe.as_os_str().encode_wide()).chain([quote, 0]).collect())
}

fn read(key: &str, name: &str, kind: REG_ROUTINE_FLAGS) -> Option<Vec<u8>> {
    let mut buf = vec![0u8; 2048];
    let mut size = buf.len() as u32;
    let (key, name) = (wide(key), wide(name));
    let e = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), kind, null_mut(), buf.as_mut_ptr() as _, &mut size)
    };
    buf.truncate(size as usize);
    (e == 0).then_some(buf)
}

fn delete(key: &str, name: &str) -> bool {
    const NOT_FOUND: u32 = 2;
    let e = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(name).as_ptr()) };
    e == 0 || e == NOT_FOUND
}

/// Whether Windows will start this very file.
pub fn is_on() -> bool {
    is_on_as(NAME)
}

pub fn set(on: bool) -> bool {
    set_as(NAME, on)
}

fn is_on_as(name: &str) -> bool {
    let ours = command().is_some_and(|c| {
        let bytes: Vec<u8> = c.iter().flat_map(|u| u.to_le_bytes()).collect();
        read(RUN, name, RRF_RT_REG_SZ) == Some(bytes)
    });
    let disabled = read(APPROVED, name, RRF_RT_REG_BINARY).is_some_and(|v| v.first().is_some_and(|b| b & 1 != 0));
    ours && !disabled
}

fn set_as(name: &str, on: bool) -> bool {
    if !on {
        return delete(RUN, name);
    }
    let Some(c) = command() else { return false };
    let e = unsafe {
        let (key, name) = (wide(RUN), wide(name));
        RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), REG_SZ, c.as_ptr() as _, c.len() as u32 * 2)
    };
    e == 0 && delete(APPROVED, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_off_and_disabled_in_task_manager() {
        let name = "Sniparuste unit test";
        assert!(!is_on_as(name));
        assert!(set_as(name, true) && is_on_as(name));
        let off = [3u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        unsafe {
            let (key, name) = (wide(APPROVED), wide(name));
            RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), REG_BINARY, off.as_ptr() as _, 12);
        }
        let disabled = !is_on_as(name);
        let again = set_as(name, true) && is_on_as(name);
        assert!(set_as(name, false) && !is_on_as(name) && set_as(name, false));
        assert!(disabled && again);
    }
}
