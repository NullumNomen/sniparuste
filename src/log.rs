//! Small append-only log: timings, failures and crash details.

use crate::config::log_path;
use std::io::Write;
use windows_sys::Win32::Foundation::SYSTEMTIME;
use windows_sys::Win32::System::Diagnostics::Debug::{SetUnhandledExceptionFilter, EXCEPTION_POINTERS};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

pub fn now() -> SYSTEMTIME {
    unsafe {
        let mut t: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut t);
        t
    }
}

pub fn write(msg: &str) {
    let t = now();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log_path()) {
        let _ = writeln!(
            f,
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03} {msg}",
            t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
        );
    }
}

unsafe extern "system" fn on_crash(info: *const EXCEPTION_POINTERS) -> i32 {
    if !info.is_null() && !(*info).ExceptionRecord.is_null() {
        let r = &*(*info).ExceptionRecord;
        write(&format!("CRASH code={:#x} address={:?}", r.ExceptionCode, r.ExceptionAddress));
    }
    0 // EXCEPTION_CONTINUE_SEARCH: let Windows report it as well
}

pub fn init() {
    let p = log_path();
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if std::fs::metadata(&p).map(|m| m.len() > 1_000_000).unwrap_or(false) {
        let _ = std::fs::rename(&p, p.with_extension("old.log"));
    }
    std::panic::set_hook(Box::new(|i| write(&format!("PANIC {i}"))));
    unsafe {
        SetUnhandledExceptionFilter(Some(on_crash));
    }
}
