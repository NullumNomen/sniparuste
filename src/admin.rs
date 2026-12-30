//! Administrator rights. Windows hides keyboard and mouse input meant for
//! elevated windows from normal programs, so the super key needs them there.

use crate::gdi::wide;
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Security::AppLocker::*;
use windows_sys::Win32::Security::Authorization::{ConvertSidToStringSidW, ConvertStringSidToSidW};
use windows_sys::Win32::Security::*;
use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

unsafe fn token_info(class: TOKEN_INFORMATION_CLASS) -> Option<Vec<u64>> {
    let mut token = null_mut();
    if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
        return None;
    }
    // Some classes insist on the exact size, so ask for it first.
    let mut size = 0;
    GetTokenInformation(token, class, null_mut(), 0, &mut size);
    let mut buf = vec![0u64; size as usize / 8 + 1]; // u64 for alignment
    let ok = GetTokenInformation(token, class, buf.as_mut_ptr() as _, size, &mut size) != 0;
    CloseHandle(token);
    ok.then_some(buf)
}

pub fn is_elevated() -> bool {
    unsafe { token_info(TokenElevation) }.is_some_and(|b| b[0] as u32 != 0)
}

/// Whether this same user can be switched between normal and full rights. Not
/// so for standard users, whose prompt asks for someone else's account.
pub fn is_switchable() -> bool {
    let kind = unsafe { token_info(TokenElevationType) }.map_or(0, |b| b[0] as i32);
    kind == TokenElevationTypeFull || kind == TokenElevationTypeLimited
}

/// The current user as "S-1-5-...".
pub fn user_sid() -> Option<String> {
    unsafe {
        let buf = token_info(TokenUser)?;
        let mut s = null_mut();
        if ConvertSidToStringSidW((*(buf.as_ptr() as *const TOKEN_USER)).User.Sid, &mut s) == 0 {
            return None;
        }
        let n = (0..).take_while(|i| *s.add(*i) != 0).count();
        let r = String::from_utf16(std::slice::from_raw_parts(s, n)).ok();
        LocalFree(s as _);
        r
    }
}

/// A token for programs that should run without the full rights we may have.
/// The caller closes it.
pub fn normal_token() -> Option<HANDLE> {
    unsafe {
        let (mut level, mut token, mut sid) = (null_mut(), null_mut(), null_mut());
        if SaferCreateLevel(SAFER_SCOPEID_USER, SAFER_LEVELID_NORMALUSER, SAFER_LEVEL_OPEN, &mut level, null()) == 0 {
            return None;
        }
        let ok = SaferComputeTokenFromLevel(level, null_mut(), &mut token, 0, null_mut()) != 0;
        SaferCloseLevel(level);
        if !ok {
            return None;
        }
        // The level drops the groups and privileges, but not the integrity.
        // 0x20 is SE_GROUP_INTEGRITY.
        let mut ok = ConvertStringSidToSidW(wide("S-1-16-8192").as_ptr(), &mut sid) != 0;
        if ok {
            let label = TOKEN_MANDATORY_LABEL { Label: SID_AND_ATTRIBUTES { Sid: sid, Attributes: 0x20 } };
            let size = std::mem::size_of_val(&label) as u32 + GetLengthSid(sid);
            ok = SetTokenInformation(token, TokenIntegrityLevel, &label as *const _ as _, size) != 0;
            LocalFree(sid);
        }
        if !ok {
            CloseHandle(token);
            return None;
        }
        Some(token)
    }
}

fn exe() -> PathBuf {
    std::env::current_exe().unwrap_or_default()
}

/// Elevated programs do not see the network drives of the user.
pub fn on_network() -> bool {
    const DRIVE_REMOTE: u32 = 4;
    let p = exe().display().to_string();
    let root: String = p.chars().take(3).collect();
    p.starts_with("\\\\") || unsafe { GetDriveTypeW(wide(&root).as_ptr()) } == DRIVE_REMOTE
}

/// Whether the program lies where normal programs cannot replace it.
pub fn in_safe_place() -> bool {
    let p = exe().display().to_string().to_lowercase();
    let dir = std::env::var("ProgramFiles").unwrap_or_default().to_lowercase();
    !dir.is_empty() && p.starts_with(&(dir + "\\"))
}

/// Starts this program with full rights after Windows has asked the user. With
/// `wait`, the result says whether it also succeeded.
pub fn launch(args: &str, wait: bool) -> bool {
    unsafe {
        let (verb, file, args) = (wide("runas"), wide(&exe().display().to_string()), wide(args));
        let mut i: SHELLEXECUTEINFOW = std::mem::zeroed();
        i.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        i.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        i.lpVerb = verb.as_ptr();
        i.lpFile = file.as_ptr();
        i.lpParameters = args.as_ptr();
        i.lpDirectory = null();
        i.nShow = SW_SHOWNORMAL;
        if ShellExecuteExW(&mut i) == 0 {
            return false;
        }
        let mut code = 0;
        if wait && !i.hProcess.is_null() {
            WaitForSingleObject(i.hProcess, 30_000);
            GetExitCodeProcess(i.hProcess, &mut code);
        }
        if !i.hProcess.is_null() {
            CloseHandle(i.hProcess);
        }
        code == 0
    }
}

/// Waits for the instance this one replaces to end.
pub fn wait_for(pid: u32) {
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if !h.is_null() {
            WaitForSingleObject(h, 15_000);
            CloseHandle(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rights_agree_with_windows() {
        assert!(user_sid().is_some_and(|s| s.starts_with("S-1-5-")));
        // Must be readable at all, whatever the answer is.
        assert!(unsafe { token_info(TokenElevation).is_some() && token_info(TokenElevationType).is_some() });
        assert_eq!(is_elevated(), unsafe { IsUserAnAdmin() } != 0);
    }
}
