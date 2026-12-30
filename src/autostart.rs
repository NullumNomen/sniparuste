//! Starting with Windows: through the current user's Run key, or with
//! administrator rights through a scheduled task, as Run entries cannot have
//! them. Windows itself is asked for the state, so the setting never lies.

use crate::gdi::wide;
use crate::{admin, log};
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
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
    is_on_as(NAME) || task_is_on()
}

/// Changes how Windows starts this program, if at all.
pub fn apply(on: bool, with_admin: bool) -> bool {
    if on && with_admin {
        return create_task() && set_as(NAME, false);
    }
    // Only an elevated instance may delete the task.
    let removed = !task_file().exists_or_hidden()
        || if admin::is_elevated() { remove_task() } else { admin::launch("--remove-task", true) };
    removed && set_as(NAME, on)
}

fn system(rest: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").unwrap_or("C:\\Windows".into())).join(rest)
}

/// Where Windows keeps the definition of the task.
struct TaskFile(PathBuf);

impl TaskFile {
    /// None if there is no task; an empty text if it may not be read.
    fn read(&self) -> Option<String> {
        match std::fs::read(&self.0) {
            Ok(b) => {
                let units: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                Some(String::from_utf16_lossy(&units))
            }
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => Some(String::new()),
            Err(_) => None,
        }
    }

    fn exists_or_hidden(&self) -> bool {
        self.read().is_some()
    }
}

fn task_file() -> TaskFile {
    TaskFile(system("System32\\Tasks").join(NAME))
}

fn task_is_on() -> bool {
    let Some(text) = task_file().read() else { return false };
    text.is_empty() || (text.contains(&format!("<Command>{}</Command>", escaped_exe())) && !text.contains("<Enabled>false"))
}

fn escaped_exe() -> String {
    let p = std::env::current_exe().unwrap_or_default().display().to_string();
    p.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn schtasks(args: &[&str]) -> bool {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = Command::new(system("System32\\schtasks.exe")).args(args).creation_flags(CREATE_NO_WINDOW).output();
    let ok = out.as_ref().is_ok_and(|o| o.status.success());
    log::write(&format!("schtasks {} ok={ok}", args[0]));
    ok
}

pub fn remove_task() -> bool {
    schtasks(&["/Delete", "/TN", NAME, "/F"])
}

/// The defaults of schtasks would stop the program after three days and not
/// start it on battery power, hence the full definition.
fn create_task() -> bool {
    let Some(sid) = admin::user_sid() else { return false };
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers><LogonTrigger><UserId>{sid}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>HighestAvailable</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>{}</Command></Exec></Actions>
</Task>"#,
        escaped_exe()
    );
    // Not the user's own temp folder: normal programs could change the file.
    let path = system("Temp").join(format!("sniparuste-{}.xml", std::process::id()));
    let bytes: Vec<u8> = [0xFEFF].into_iter().chain(xml.encode_utf16()).flat_map(u16::to_le_bytes).collect();
    let _ = std::fs::remove_file(&path);
    let written = std::fs::OpenOptions::new().write(true).create_new(true).open(&path).and_then(|mut f| f.write_all(&bytes));
    let ok = written.is_ok() && schtasks(&["/Create", "/TN", NAME, "/XML", &path.display().to_string(), "/F"]);
    let _ = std::fs::remove_file(&path);
    ok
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
