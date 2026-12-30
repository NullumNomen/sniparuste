#![windows_subsystem = "windows"]

mod annot;
mod app;
mod autostart;
mod config;
mod dialog;
mod export;
mod fx;
mod gdi;
mod geom;
mod lang;
mod log;
mod overlay;
mod pin;
mod selftest;
mod settings;
mod snap;
mod superkey;
mod toolbar;

use std::ptr::null;
use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};

fn main() {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    log::init();
    // For messages shown before the configuration has been read.
    lang::apply(lang::Language::Auto);
    overlay::register();
    pin::register();
    settings::register();

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--selftest") {
        selftest::run(args.get(1).map_or(".", String::as_str));
        return;
    }

    // The handle is deliberately kept until the process ends.
    let first = unsafe {
        let h = CreateMutexW(null(), 0, gdi::wide("Local\\Sniparuste.Instance").as_ptr());
        !h.is_null() && GetLastError() != ERROR_ALREADY_EXISTS
    };
    if first {
        app::run();
    }
}
