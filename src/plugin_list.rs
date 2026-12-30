//! The window behind Settings > Plugins: turns plugins on and off and removes
//! them. Everything here takes effect at once.

use crate::gdi::*;
use crate::lang::{tr, trf};
use crate::{app, log, plugin};
use std::cell::{Cell, RefCell};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// A check box has this id plus the number of its plugin, likewise for REMOVE.
const ON: i32 = 100;
const REMOVE: i32 = 200;
const FOLDER: i32 = 10;
/// Label styles missing from the bindings used here.
const SS_CENTERIMAGE: u32 = 0x200;
const SS_ETCHEDHORZ: u32 = 0x10;
/// The list has changed: build the content again.
const WM_REFILL: u32 = WM_APP + 1;
/// Removing has ended: wparam says whether it worked, lparam is the plugin.
const WM_REMOVED: u32 = WM_APP + 2;
const W: i32 = 440;

thread_local! {
    static OPEN: Cell<HWND> = const { Cell::new(null_mut()) };
    static FONT: RefCell<Option<Font>> = const { RefCell::new(None) };
}

/// Lets Tab, Enter and Esc work in the window. True if `m` was handled.
pub fn dialog_message(m: &MSG) -> bool {
    let h = OPEN.get();
    !h.is_null() && unsafe { IsDialogMessageW(h, m) != 0 }
}

pub fn register() {
    unsafe {
        let name = wide("SniparustePlugins");
        let mut c: WNDCLASSEXW = std::mem::zeroed();
        c.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        c.lpfnWndProc = Some(proc);
        c.hInstance = GetModuleHandleW(null());
        c.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        c.hbrBackground = GetSysColorBrush(COLOR_WINDOW);
        (c.hIcon, c.hIconSm) = app::window_icons();
        c.lpszClassName = name.as_ptr();
        RegisterClassExW(&c);
    }
}

fn title() -> &'static str {
    tr("插件管理", "Plugins")
}

unsafe fn ask(hwnd: HWND, s: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    MessageBoxW(hwnd, wide(s).as_ptr(), wide(title()).as_ptr(), style)
}

/// Opens the window over the settings, which wait until it is closed.
pub unsafe fn open(parent: HWND) {
    plugin::rescan();
    let mut r: RECT = std::mem::zeroed();
    GetWindowRect(parent, &mut r);
    let scale = scale_at(((r.left + r.right) / 2, (r.top + r.bottom) / 2));
    let hwnd = CreateWindowExW(
        WS_EX_CONTROLPARENT | WS_EX_TOPMOST,
        wide("SniparustePlugins").as_ptr(),
        wide(title()).as_ptr(),
        WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN,
        r.left + (20.0 * scale) as i32,
        r.top + (60.0 * scale) as i32,
        0,
        0,
        parent,
        null_mut(),
        GetModuleHandleW(null()),
        null(),
    );
    if hwnd.is_null() {
        return log::write("plugin window creation failed");
    }
    OPEN.set(hwnd);
    FONT.set(Some(Font::new((13.0 * scale).round() as i32)));
    SetWindowLongPtrW(hwnd, GWLP_USERDATA, (scale * 100.0).round() as isize);
    fill_window(hwnd);
    EnableWindow(parent, 0);
    ShowWindow(hwnd, SW_SHOW);
}

/// Creates one row per plugin and fits the window around them.
unsafe fn fill_window(hwnd: HWND) {
    loop {
        let c = GetWindow(hwnd, GW_CHILD);
        if c.is_null() || DestroyWindow(c) == 0 {
            break;
        }
    }
    let scale = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as f32 / 100.0;
    let px = |v: i32| (v as f32 * scale).round() as i32;
    let font = FONT.with_borrow(|f| f.as_ref().map_or(null_mut(), |f| f.0));
    let add = |class: &str, text: &str, style: u32, id: i32, x: i32, y: i32, w: i32, h: i32| {
        let c = CreateWindowExW(
            0,
            wide(class).as_ptr(),
            wide(text).as_ptr(),
            WS_CHILD | WS_VISIBLE | style,
            px(x),
            px(y),
            px(w),
            px(h),
            hwnd,
            id as isize as HMENU,
            GetModuleHandleW(null()),
            null(),
        );
        SendMessageW(c, WM_SETFONT, font as usize, 1);
        c
    };
    let push = WS_TABSTOP | BS_PUSHBUTTON as u32;
    let all = plugin::installed();
    let mut y = 18;
    for (i, p) in all.iter().enumerate() {
        if i == 0 || all[i - 1].category != p.category {
            y += if i == 0 { 0 } else { 8 };
            add("STATIC", p.category.label(), SS_CENTERIMAGE, 0, 20, y, 110, 22);
            add("STATIC", "", SS_ETCHEDHORZ, 0, 136, y + 11, W - 156, 2);
            y += 26;
        }
        let mut text = format!("{}  ({})", p.label(), p.id).replace('&', "&&");
        if !p.fits() {
            text += &trf!(" · 仅支持 {}", " · {} only", p.systems());
        } else if !p.systems().is_empty() {
            text += &format!(" · {}", p.systems());
        }
        let b = add("BUTTON", &text, WS_TABSTOP | (BS_AUTOCHECKBOX | BS_LEFT) as u32, ON + i as i32, 20, y, W - 130, 28);
        EnableWindow(b, p.fits() as i32);
        SendMessageW(b, BM_SETCHECK, p.is_on() as usize, 0);
        add("BUTTON", tr("移除...", "Remove..."), push, REMOVE + i as i32, W - 100, y, 80, 28);
        y += 36;
    }
    let note = if all.is_empty() {
        tr("还没有安装插件。\n把插件文件夹放进“插件文件夹”，这里就会显示。", "No plugins are installed.\nPut the folder of a plugin into the plugins folder and it appears here.")
    } else {
        tr("勾选即启用，立即生效。", "Checked plugins are on. Changes apply at once.")
    };
    add("STATIC", note, 0, 0, 20, y + 4, W - 40, 40);
    y += 56;
    add("BUTTON", tr("打开插件文件夹", "Open plugins folder"), push, FOLDER, 20, y, 150, 30);
    let close = add("BUTTON", tr("关闭", "Close"), WS_TABSTOP | BS_DEFPUSHBUTTON as u32, IDCANCEL, W - 106, y, 86, 30);
    let mut r = RECT { left: 0, top: 0, right: px(W), bottom: px(y + 48) };
    AdjustWindowRectEx(&mut r, GetWindowLongPtrW(hwnd, GWL_STYLE) as u32, 0, 0);
    SetWindowPos(hwnd, null_mut(), 0, 0, r.right - r.left, r.bottom - r.top, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
    InvalidateRect(hwnd, null(), 1);
    SetFocus(close);
}

/// Remembers whether the plugin is on; false if that could not be saved.
unsafe fn switch(hwnd: HWND, id: &str, on: bool) -> bool {
    let mut c = (*app::config()).clone();
    c.plugins_off.retain(|p| p != id);
    if !on {
        c.plugins_off.push(id.into());
    }
    if let Err(e) = c.store() {
        ask(hwnd, &trf!("无法写入配置文件：\n{}", "Could not write the settings file:\n{}", e), MB_OK | MB_ICONWARNING);
        return false;
    }
    app::set_config(c);
    true
}

unsafe fn remove(hwnd: HWND, p: &'static plugin::Plugin) {
    let question = trf!(
        "要移除插件“{}”吗？\n它的文件夹会放进回收站：\n{}",
        "Remove the plugin \"{}\"?\nIts folder goes to the Recycle Bin:\n{}",
        p.label(),
        p.dir().display()
    );
    if ask(hwnd, &question, MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2) != IDYES {
        return;
    }
    let window = hwnd as isize;
    plugin::remove(p, move |ok| unsafe {
        PostMessageW(window as HWND, WM_REMOVED, ok as usize, p as *const _ as LPARAM);
    });
}

unsafe fn removed(hwnd: HWND, p: &'static plugin::Plugin, ok: bool) {
    fill_window(hwnd);
    if ok {
        switch(hwnd, &p.id, true); // on again if it is ever installed again
    } else {
        let s = tr(
            "无法移除。插件可能正在使用，或者没有权限修改这个文件夹。",
            "It could not be removed. The plugin may be in use, or its folder may be protected.",
        );
        ask(hwnd, s, MB_OK | MB_ICONWARNING);
    }
}

unsafe fn command(hwnd: HWND, id: i32) {
    let all = plugin::installed();
    match id {
        IDOK | IDCANCEL => {
            SendMessageW(hwnd, WM_CLOSE, 0, 0);
        }
        FOLDER => {
            let d = plugin::dir();
            match std::fs::create_dir_all(&d) {
                Ok(()) => app::shell_open(&d),
                Err(e) => {
                    ask(hwnd, &trf!("无法创建文件夹：\n{}", "Could not create the folder:\n{}", e), MB_OK | MB_ICONWARNING);
                }
            }
        }
        REMOVE.. => {
            if let Some(p) = all.get((id - REMOVE) as usize) {
                remove(hwnd, p);
            }
        }
        ON.. => {
            if let Some(p) = all.get((id - ON) as usize) {
                let b = GetDlgItem(hwnd, id);
                let on = SendMessageW(b, BM_GETCHECK, 0, 0) != 0;
                if !switch(hwnd, &p.id, on) {
                    SendMessageW(b, BM_SETCHECK, !on as usize, 0);
                }
            }
        }
        _ => {}
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => command(hwnd, (wp & 0xFFFF) as i32),
        WM_REFILL => fill_window(hwnd),
        WM_REMOVED => removed(hwnd, &*(lp as *const plugin::Plugin), wp != 0),
        // Back from Explorer, where a plugin may have been added.
        WM_ACTIVATE if wp & 0xFFFF != 0 => {
            if plugin::rescan() {
                PostMessageW(hwnd, WM_REFILL, 0, 0);
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        WM_CTLCOLORSTATIC => {
            SetBkColor(wp as HDC, GetSysColor(COLOR_WINDOW));
            return GetSysColorBrush(COLOR_WINDOW) as LRESULT;
        }
        WM_CLOSE => {
            // Before this window goes away, or another program comes to the front.
            EnableWindow(GetWindow(hwnd, GW_OWNER), 1);
            DestroyWindow(hwnd);
        }
        WM_DESTROY => {
            OPEN.set(null_mut());
            let parent = GetWindow(hwnd, GW_OWNER);
            EnableWindow(parent, 1);
            PostMessageW(parent, crate::settings::WM_PLUGINS, 0, 0);
        }
        WM_NCDESTROY => FONT.set(None),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}
