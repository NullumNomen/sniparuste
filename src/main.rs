#![windows_subsystem = "windows"]

mod admin;
mod annot;
mod app;
mod autostart;
mod config;
mod dialog;
mod export;
mod fx;
mod gdi;
mod geom;
mod kv;
mod lang;
mod log;
mod overlay;
mod pin;
mod plugin;
mod plugin_list;
mod selftest;
mod session;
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
    plugin_list::register();

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--selftest") {
        selftest::run(args.get(1).map_or(".", String::as_str));
        return;
    }

    match args.first().map(String::as_str) {
        // Run with full rights just for this.
        Some("--remove-task") => std::process::exit(!autostart::remove_task() as i32),
        // Replaces a running instance that has fewer rights.
        Some("--takeover") => {
            admin::wait_for(args.get(1).and_then(|p| p.parse().ok()).unwrap_or(0));
            if let Some(on) = args.get(2) {
                autostart::apply(on == "autostart", true);
            }
        }
        _ => {}
    }

    // The handle is deliberately kept until the process ends.
    let first = unsafe {
        let h = CreateMutexW(null(), 0, gdi::wide("Local\\Sniparuste.Instance").as_ptr());
        !h.is_null() && GetLastError() != ERROR_ALREADY_EXISTS
    };
    if first && config::Config::load().0.admin && admin::is_switchable() && !admin::is_elevated() {
        if admin::launch(&format!("--takeover {}", std::process::id()), false) {
            return;
        }
        log::write("administrator rights declined, running without");
    }
    if first {
        app::run();
    }
}
