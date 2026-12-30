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
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus, VK_DELETE};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const LIST: i32 = 11;
const REMOVE: i32 = 12;
const NOTE: i32 = 13;
const FOLDER: i32 = 10;
/// The list has changed: fill it again.
const WM_REFILL: u32 = WM_APP + 1;
/// Removing has ended: wparam says whether it worked, lparam is the plugin.
const WM_REMOVED: u32 = WM_APP + 2;
const W: i32 = 520;

thread_local! {
    static OPEN: Cell<HWND> = const { Cell::new(null_mut()) };
    static FONT: RefCell<Option<Font>> = const { RefCell::new(None) };
    /// Set while the program itself changes the list.
    static FILLING: Cell<bool> = const { Cell::new(false) };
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
    build(hwnd, scale);
    fill_list(hwnd);
    EnableWindow(parent, 0);
    ShowWindow(hwnd, SW_SHOW);
}

unsafe fn build(hwnd: HWND, scale: f32) {
    let px = |v: i32| (v as f32 * scale).round() as i32;
    let font = FONT.with_borrow(|f| f.as_ref().map_or(null_mut(), |f| f.0));
    let add = |class: &str, text: &str, style: u32, id: i32, x: i32, y: i32, w: i32, h: i32| {
        let c = CreateWindowExW(
            if id == LIST { WS_EX_CLIENTEDGE } else { 0 },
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
    let list = add("SysListView32", "", WS_TABSTOP | LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS, LIST, 20, 18, W - 40, 220);
    let extra = LVS_EX_CHECKBOXES | LVS_EX_FULLROWSELECT | LVS_EX_DOUBLEBUFFER;
    SendMessageW(list, LVM_SETEXTENDEDLISTVIEWSTYLE, 0, extra as LPARAM);
    let columns = [
        (tr("插件", "Plugin"), 150),
        (tr("功能", "Category"), 110),
        (tr("系统", "System"), 100),
        (tr("文件夹", "Folder"), 114),
    ];
    for (i, (text, width)) in columns.into_iter().enumerate() {
        let text = wide(text);
        let mut c: LVCOLUMNW = std::mem::zeroed();
        c.mask = LVCF_TEXT | LVCF_WIDTH;
        c.cx = px(width);
        c.pszText = text.as_ptr() as *mut u16;
        SendMessageW(list, LVM_INSERTCOLUMNW, i, &c as *const _ as LPARAM);
    }
    let push = WS_TABSTOP | BS_PUSHBUTTON as u32;
    add("STATIC", "", 0, NOTE, 20, 246, W - 40, 40);
    add("BUTTON", tr("移除...", "Remove..."), push, REMOVE, 20, 292, 90, 30);
    add("BUTTON", tr("打开插件文件夹", "Open plugins folder"), push, FOLDER, 118, 292, 150, 30);
    add("BUTTON", tr("关闭", "Close"), WS_TABSTOP | BS_DEFPUSHBUTTON as u32, IDCANCEL, W - 106, 292, 86, 30);
    let mut r = RECT { left: 0, top: 0, right: px(W), bottom: px(340) };
    AdjustWindowRectEx(&mut r, GetWindowLongPtrW(hwnd, GWL_STYLE) as u32, 0, 0);
    SetWindowPos(hwnd, null_mut(), 0, 0, r.right - r.left, r.bottom - r.top, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
    SetFocus(list);
}

/// One row per plugin, in the order of plugin::installed().
unsafe fn fill_list(hwnd: HWND) {
    let list = GetDlgItem(hwnd, LIST);
    FILLING.set(true);
    SendMessageW(list, LVM_DELETEALLITEMS, 0, 0);
    let all = plugin::installed();
    for (row, p) in all.iter().enumerate() {
        let system = match p.systems() {
            s if !p.fits() => trf!("仅 {}", "{} only", s),
            s if s.is_empty() => "-".into(),
            s => s,
        };
        for (column, text) in [p.label(), p.category.label(), &system, &p.id].into_iter().enumerate() {
            let text = wide(text);
            let mut i: LVITEMW = std::mem::zeroed();
            i.mask = LVIF_TEXT;
            i.iItem = row as i32;
            i.iSubItem = column as i32;
            i.pszText = text.as_ptr() as *mut u16;
            let message = if column == 0 { LVM_INSERTITEMW } else { LVM_SETITEMW };
            SendMessageW(list, message, 0, &i as *const _ as LPARAM);
        }
        // Without a box, a plugin for another system cannot be turned on.
        set_box(list, row, if p.fits() { 1 + p.is_on() as u32 } else { 0 });
    }
    FILLING.set(false);
    let note = if all.is_empty() {
        tr("还没有安装插件。把插件的文件夹放进“插件文件夹”，这里就会显示。", "No plugins are installed. Put the folder of a plugin into the plugins folder and it appears here.")
    } else {
        tr("勾选即启用，立即生效。", "Checked plugins are on. Changes apply at once.")
    };
    SetWindowTextW(GetDlgItem(hwnd, NOTE), wide(note).as_ptr());
    EnableWindow(GetDlgItem(hwnd, REMOVE), 0); // nothing is selected
}

/// Shows no box (0), an empty one (1) or a checked one (2).
unsafe fn set_box(list: HWND, row: usize, image: u32) {
    let mut i: LVITEMW = std::mem::zeroed();
    i.stateMask = LVIS_STATEIMAGEMASK;
    i.state = image << 12;
    SendMessageW(list, LVM_SETITEMSTATE, row, &i as *const _ as LPARAM);
}

unsafe fn selected(hwnd: HWND) -> Option<&'static plugin::Plugin> {
    let row = SendMessageW(GetDlgItem(hwnd, LIST), LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as LPARAM);
    plugin::installed().get(usize::try_from(row).ok()?)
}

unsafe fn notified(hwnd: HWND, n: *const NMHDR) -> LRESULT {
    if (*n).idFrom != LIST as usize {
        return 0;
    }
    match (*n).code {
        // The space key would give a row without a box one.
        LVN_ITEMCHANGING if !FILLING.get() => {
            let c = &*(n as *const NMLISTVIEW);
            let boxes = (c.uOldState ^ c.uNewState) & LVIS_STATEIMAGEMASK != 0;
            let other = plugin::installed().get(c.iItem as usize).is_some_and(|p| !p.fits());
            return (boxes && other) as LRESULT;
        }
        LVN_ITEMCHANGED if !FILLING.get() => {
            let c = &*(n as *const NMLISTVIEW);
            let (old, new) = ((c.uOldState & LVIS_STATEIMAGEMASK) >> 12, (c.uNewState & LVIS_STATEIMAGEMASK) >> 12);
            let row = c.iItem as usize;
            if let Some(p) = plugin::installed().get(row).filter(|p| old != new && new != 0 && p.fits()) {
                if !switch(hwnd, &p.id, new == 2) {
                    FILLING.set(true);
                    set_box((*n).hwndFrom, row, old);
                    FILLING.set(false);
                }
            }
            EnableWindow(GetDlgItem(hwnd, REMOVE), selected(hwnd).is_some() as i32);
        }
        LVN_KEYDOWN if (*(n as *const NMLVKEYDOWN)).wVKey == VK_DELETE => {
            PostMessageW(hwnd, WM_COMMAND, REMOVE as usize, 0);
        }
        NM_CUSTOMDRAW => {
            let d = &mut *(n as *mut NMLVCUSTOMDRAW);
            match d.nmcd.dwDrawStage {
                CDDS_PREPAINT => return CDRF_NOTIFYITEMDRAW as LRESULT,
                CDDS_ITEMPREPAINT if plugin::installed().get(d.nmcd.dwItemSpec).is_some_and(|p| !p.fits()) => {
                    d.clrText = GetSysColor(COLOR_GRAYTEXT);
                }
                _ => {}
            }
        }
        _ => {}
    }
    0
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
    fill_list(hwnd);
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
        REMOVE => {
            if let Some(p) = selected(hwnd) {
                remove(hwnd, p);
            }
        }
        _ => {}
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => command(hwnd, (wp & 0xFFFF) as i32),
        WM_NOTIFY => return notified(hwnd, lp as *const NMHDR),
        WM_REFILL => fill_list(hwnd),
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
