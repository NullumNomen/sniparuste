//! Hidden main window: hotkeys, tray icon and menu.

use crate::config::{self, parse_hotkey, Config, Dim};
use crate::gdi::*;
use crate::lang::{self, tr, trf};
use crate::{export, log, overlay, pin, plugin, plugin_list, session, settings, superkey};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Instant;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, MOD_NOREPEAT};
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_TRAY: u32 = WM_APP + 1;
const HK_SNIP: i32 = 1;
const HK_PIN: i32 = 2;
const HK_SNIP_PIN: i32 = 4;
const HK_PROBE: i32 = 3;
const TIMER_SNIP: usize = 1;
const TIMER_SNIP_PIN: usize = 3; // 2 belongs to the session

static CONFIG: RwLock<Option<Arc<Config>>> = RwLock::new(None);
static MAIN: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

pub fn config() -> Arc<Config> {
    let c = CONFIG.read().ok().and_then(|c| c.clone());
    c.unwrap_or_default()
}

pub fn set_config(c: Config) {
    lang::apply(c.language);
    if let Ok(mut slot) = CONFIG.write() {
        *slot = Some(Arc::new(c));
    }
}

/// In the order of `Config::hotkeys`.
const HOTKEYS: [i32; 3] = [HK_SNIP, HK_SNIP_PIN, HK_PIN];

/// Registers the hotkeys of `c` and returns those that did not work.
pub fn try_hotkeys(c: &Config) -> Vec<String> {
    suspend_hotkeys();
    let mut failed = Vec::new();
    for (id, (name, key)) in HOTKEYS.into_iter().zip(c.hotkeys()) {
        if key.is_empty() {
            continue;
        }
        let ok = parse_hotkey(key)
            .is_some_and(|(m, k)| unsafe { RegisterHotKey(main_window(), id, m | MOD_NOREPEAT, k) != 0 });
        if !ok {
            failed.push(trf!("{}（{}）", "{} ({})", name, key));
        }
    }
    failed
}

/// Whether no other program holds this hotkey.
pub fn hotkey_is_free(mods: u32, key: u32) -> bool {
    unsafe {
        let ok = RegisterHotKey(main_window(), HK_PROBE, mods | MOD_NOREPEAT, key) != 0;
        if ok {
            UnregisterHotKey(main_window(), HK_PROBE);
        }
        ok
    }
}

pub fn suspend_hotkeys() {
    unsafe {
        for id in HOTKEYS {
            UnregisterHotKey(main_window(), id);
        }
    }
}

pub fn resume_hotkeys() {
    let failed = try_hotkeys(&config());
    if let Some(s) = config().clash_text() {
        log::write(&s);
        notify("Sniparuste", &s);
    } else if !failed.is_empty() {
        let s = trf!(
            "热键 {} 无效或已被占用，可在托盘菜单的“设置”里更换。",
            "Invalid or already in use: {}. You can change hotkeys under Settings in the tray menu.",
            failed.join(tr("、", ", "))
        );
        log::write(&s);
        notify("Sniparuste", &s);
    }
}

pub fn apply_config(c: Config) {
    superkey::apply(main_window(), c.super_key.bit());
    session::enable(main_window(), c.restore_pins);
    set_config(c);
    pin::apply_config();
    unsafe {
        let mut d = tray_data();
        d.uFlags = NIF_TIP;
        set_text(&mut d.szTip, &tip());
        Shell_NotifyIconW(NIM_MODIFY, &d);
    }
}

/// Ends the program as if from the tray menu.
pub fn quit() {
    unsafe {
        PostMessageW(main_window(), WM_COMMAND, 8, 0);
    }
}

fn tip() -> String {
    trf!("Sniparuste  截图 {}", "Sniparuste  Snip: {}", config().snip_hotkey)
}

pub fn main_window() -> HWND {
    MAIN.load(Ordering::Relaxed) as HWND
}

fn set_text(dst: &mut [u16], s: &str) {
    let n = dst.len() - 1;
    for (d, c) in dst[..n].iter_mut().zip(s.encode_utf16()) {
        *d = c;
    }
}

unsafe fn tray_data() -> NOTIFYICONDATAW {
    let mut d: NOTIFYICONDATAW = std::mem::zeroed();
    d.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    d.hWnd = main_window();
    d.uID = 1;
    d
}

/// Tray balloon. Safe to call from worker threads.
pub fn notify(title: &str, body: &str) {
    if main_window().is_null() {
        return;
    }
    unsafe {
        let mut d = tray_data();
        d.uFlags = NIF_INFO;
        d.dwInfoFlags = NIIF_INFO;
        set_text(&mut d.szInfoTitle, title);
        set_text(&mut d.szInfo, body);
        Shell_NotifyIconW(NIM_MODIFY, &d);
    }
}

pub fn save_done(r: Result<PathBuf, String>) {
    match r {
        Ok(p) => notify(tr("已保存", "Saved"), &p.display().to_string()),
        Err(e) => notify(tr("保存失败", "Could not save"), &e),
    }
}

/// Icon resource ids from app.rc.
const ICON_APP: u16 = 1;
const ICON_TRAY_DARK: u16 = 2;
const ICON_TRAY_LIGHT: u16 = 3;

/// Shared icons are cached by Windows and need no cleanup.
unsafe fn icon(id: u16, size: i32) -> HICON {
    LoadImageW(GetModuleHandleW(null()), id as usize as *const u16, IMAGE_ICON, size, size, LR_SHARED) as HICON
}

pub fn window_icons() -> (HICON, HICON) {
    unsafe { (icon(ICON_APP, GetSystemMetrics(SM_CXICON)), icon(ICON_APP, GetSystemMetrics(SM_CXSMICON))) }
}

/// Matches the taskbar, which is dark unless Windows says otherwise.
pub fn tray_icon() -> HICON {
    let (mut light, mut size) = (0u32, 4u32);
    unsafe {
        let found = RegGetValueW(
            HKEY_CURRENT_USER,
            wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize").as_ptr(),
            wide("SystemUsesLightTheme").as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            &mut light as *mut u32 as _,
            &mut size,
        ) == 0;
        let id = if found && light != 0 { ICON_TRAY_LIGHT } else { ICON_TRAY_DARK };
        icon(id, GetSystemMetrics(SM_CXSMICON))
    }
}

unsafe fn add_tray() {
    let mut d = tray_data();
    d.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    d.uCallbackMessage = WM_TRAY;
    d.hIcon = tray_icon();
    set_text(&mut d.szTip, &tip());
    Shell_NotifyIconW(NIM_ADD, &d);
}

/// Only another always-on-top window can cover a pin, and it does so when it is
/// activated. Reacting to that event avoids any polling.
unsafe extern "system" fn on_foreground(_: HWINEVENTHOOK, _: u32, hwnd: HWND, _: i32, _: i32, _: u32, _: u32) {
    let topmost = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST != 0;
    if topmost && !overlay::is_open() && !menu_is_open() {
        pin::raise_all();
    }
}

/// Raising pins now would put them over our own menu: invisible, yet still
/// holding the mouse, which looks like a frozen program.
unsafe fn menu_is_open() -> bool {
    let mut g: GUITHREADINFO = std::mem::zeroed();
    g.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
    let busy = GUI_INMENUMODE | GUI_POPUPMENUMODE;
    GetGUIThreadInfo(GetCurrentThreadId(), &mut g) != 0 && g.flags & busy != 0
}

fn snip(quick: Option<(i32, i32)>, pin: bool) {
    let c = config();
    overlay::start(c.dim == Dim::Always, c.snap, quick, pin);
}

fn point(lp: LPARAM) -> (i32, i32) {
    (lp as u16 as i16 as i32, (lp >> 16) as u16 as i16 as i32)
}

/// Pins what is on the clipboard. Once that is done, the same key goes back
/// through the pins closed before.
fn pin_clipboard() {
    overlay::end_edit();
    if overlay::is_open() {
        return;
    }
    if !pin::has_clipboard() {
        let at = cursor();
        let text = || export::text_picture(&export::paste_text(main_window())?, scale_at(at));
        if let Some(img) = export::paste_image(main_window()).or_else(text) {
            if pin::from_clipboard(img, at).is_none() {
                notify(tr("贴图失败", "Could not pin"), tr("无法创建贴图窗口。", "The pin window could not be created."));
            }
            return;
        }
    }
    if pin::restore().is_none() && !pin::point_out_current() {
        notify(tr("没有可贴的内容", "Nothing to pin"), tr("剪贴板里没有图片或文字。", "There is no image or text on the clipboard."));
    }
}

pub unsafe fn shell_open(p: &Path) {
    let file = wide(&p.display().to_string());
    ShellExecuteW(null_mut(), wide("open").as_ptr(), file.as_ptr(), null(), null(), SW_SHOWNORMAL);
}

unsafe fn menu(hwnd: HWND) {
    if menu_is_open() {
        EndMenu(); // a second right click: close the menu instead of nesting
        return;
    }
    let m = CreatePopupMenu();
    let c = config();
    for (id, s) in [
        (1usize, trf!("截图\t{}", "Take screenshot\t{}", c.snip_hotkey)),
        (10, trf!("截图并贴图\t{}", "Snip and pin\t{}", c.snip_pin_hotkey)),
        (2, trf!("贴出剪贴板内容\t{}", "Pin clipboard\t{}", c.pin_hotkey)),
        (0, String::new()),
        (3, tr("显示/隐藏全部贴图", "Show/hide all pins").into()),
        (4, tr("关闭全部贴图", "Close all pins").into()),
        (9, tr("恢复刚关闭的贴图", "Restore last closed pin").into()),
        (0, String::new()),
        (5, tr("打开保存目录", "Open save folder").into()),
        (6, tr("设置...", "Settings...").into()),
        (7, tr("查看日志", "View log").into()),
        (0, String::new()),
        (8, tr("退出", "Exit").into()),
    ] {
        AppendMenuW(m, if id == 0 { MF_SEPARATOR } else { MF_STRING }, id, wide(&s).as_ptr());
    }
    let p = cursor();
    SetForegroundWindow(hwnd); // otherwise the menu would not close on click-away
    if GetForegroundWindow() != hwnd {
        log::write("tray menu: could not take the foreground");
    }
    SetLastError(0);
    let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.0, p.1, 0, hwnd, null());
    if cmd == 0 {
        let e = GetLastError();
        if e != 0 {
            log::write(&format!("tray menu closed, error {e}"));
        }
    }
    DestroyMenu(m);
    // Documented requirement for tray menus: without this message the next
    // menu may close at once or refuse to close.
    PostMessageW(hwnd, WM_NULL, 0, 0);
    pin::raise_all(); // postponed while the menu was open
    if cmd != 0 {
        // Run it only after the menu has been taken down completely.
        PostMessageW(hwnd, WM_COMMAND, cmd as usize, 0);
    }
}

unsafe fn command(hwnd: HWND, id: usize) {
    let t = Instant::now();
    match id {
        // Give the menu time to fade so it is not in the picture.
        1 => {
            SetTimer(hwnd, TIMER_SNIP, 200, None);
        }
        10 => {
            SetTimer(hwnd, TIMER_SNIP_PIN, 200, None);
        }
        2 => pin_clipboard(),
        3 => pin::toggle_all(),
        4 => pin::close_all(),
        9 => {
            if pin::restore().is_none() {
                notify(tr("没有可恢复的贴图", "Nothing to restore"), tr("最近没有关闭过贴图。", "No pins were closed recently."));
            }
        }
        5 => {
            let d = config().save_dir();
            let _ = std::fs::create_dir_all(&d);
            shell_open(&d);
        }
        6 => {
            settings::open();
        }
        7 => shell_open(&config::log_path()),
        8 => {
            DestroyWindow(hwnd);
        }
        _ => {}
    }
    let ms = t.elapsed().as_millis();
    if ms > 200 {
        log::write(&format!("tray command {id} was slow: {ms}ms"));
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY if wp as i32 == HK_SNIP => snip(None, false),
        WM_HOTKEY if wp as i32 == HK_SNIP_PIN => snip(None, true),
        WM_HOTKEY if wp as i32 == HK_PIN => pin_clipboard(),
        WM_TIMER if wp == TIMER_SNIP => {
            KillTimer(hwnd, TIMER_SNIP);
            snip(None, false);
        }
        WM_TIMER if wp == TIMER_SNIP_PIN => {
            KillTimer(hwnd, TIMER_SNIP_PIN);
            snip(None, true);
        }
        superkey::WM_DOWN => snip(Some(point(lp)), true),
        superkey::WM_UP => overlay::quick_end(Some(point(lp))),
        superkey::WM_CANCEL => overlay::quick_end(None),
        WM_TIMER if wp == session::TIMER => session::save(),
        session::WM_LOADED => session::take_loaded(),
        plugin::WM_DONE => plugin::deliver(),
        // Windows is shutting down and may end the process right after this.
        WM_ENDSESSION if wp != 0 => {
            overlay::end_edit();
            session::finish();
        }
        WM_COMMAND => command(hwnd, wp & 0xFFFF),
        WM_TRAY => match lp as u32 {
            WM_LBUTTONUP => snip(None, false),
            WM_RBUTTONUP => menu(hwnd),
            _ => {}
        },
        WM_DISPLAYCHANGE => {
            log::write(&format!("display changed, desktop is now {:?}", virtual_screen()));
        }
        // Sent, among other things, when the light or dark theme is chosen.
        WM_SETTINGCHANGE => {
            let mut d = tray_data();
            d.uFlags = NIF_ICON;
            d.hIcon = tray_icon();
            Shell_NotifyIconW(NIM_MODIFY, &d);
        }
        WM_DESTROY => {
            overlay::end_edit();
            session::finish();
            Shell_NotifyIconW(NIM_DELETE, &tray_data());
            PostQuitMessage(0);
        }
        // Explorer restarted, so the tray icon has to be added again.
        _ if msg != 0 && msg == TASKBAR_CREATED.load(Ordering::Relaxed) => add_tray(),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}

pub fn run() {
    let (cfg, warning) = Config::load();
    set_config(cfg);
    unsafe {
        let class = wide("SniparusteMain");
        let mut c: WNDCLASSEXW = std::mem::zeroed();
        c.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        c.lpfnWndProc = Some(proc);
        c.hInstance = GetModuleHandleW(null());
        c.lpszClassName = class.as_ptr();
        RegisterClassExW(&c);
        // A hidden top-level window: message-only windows miss broadcasts.
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            wide("Sniparuste").as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            c.hInstance,
            null(),
        );
        if hwnd.is_null() {
            log::write("main window creation failed");
            return;
        }
        MAIN.store(hwnd as isize, Ordering::Relaxed);
        TASKBAR_CREATED.store(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()), Ordering::Relaxed);
        // Explorer has fewer rights than an elevated instance.
        ChangeWindowMessageFilterEx(hwnd, TASKBAR_CREATED.load(Ordering::Relaxed), MSGFLT_ALLOW, null_mut());
        add_tray();

        SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            null_mut(),
            Some(on_foreground),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );

        if let Some(w) = warning {
            log::write(&w);
            notify("Sniparuste", &w);
        }
        resume_hotkeys();
        superkey::apply(hwnd, config().super_key.bit());
        session::start(hwnd, config().restore_pins);
        std::thread::spawn(plugin::installed); // so the first screenshot need not wait for it
        log::write(&format!("started, desktop {:?}", virtual_screen()));

        let mut m: MSG = std::mem::zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            if !plugin_list::dialog_message(&m) && !settings::dialog_message(&m) {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }
    export::wait_for_saves();
    log::write("exited");
}
