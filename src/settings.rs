//! The settings window. Changes apply as soon as they are saved.

use crate::config::{hotkey_name, parse_hotkey, works_alone, Config, Dim, Super};
use crate::gdi::*;
use crate::lang::{tr, trf, Language};
use crate::{admin, app, autostart, log, plugin, plugin_list};
use std::cell::{Cell, RefCell};
use std::path::Path;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::Ime::ImmAssociateContext;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Centers a label vertically (missing from the bindings used here).
const SS_CENTERIMAGE: u32 = 0x200;
const SNIP: i32 = 10;
const PIN: i32 = 11;
const DIM: i32 = 12;
const BORDER: i32 = 13;
const SHADOW: i32 = 14;
const DIR: i32 = 15;
const BROWSE: i32 = 16;
const SNAP: i32 = 17;
const SUPER: i32 = 18;
const AUTOSTART: i32 = 20;
const RESTORE: i32 = 21;
const ADMIN: i32 = 22;
const LANGUAGE: i32 = 19;
const PLUGINS: i32 = 23;
const SNIP_PIN: i32 = 24;
/// In the order of `Config::hotkeys`.
const HOTKEYS: [i32; 3] = [SNIP, SNIP_PIN, PIN];
/// The remark beside a hotkey field has the id of the field plus this.
const REMARK: i32 = 100;
/// A key press caught by the hook: wparam is the modifiers << 16 | key.
const WM_CAUGHT: u32 = WM_APP + 2;
/// The plugin window was closed.
pub const WM_PLUGINS: u32 = WM_APP + 3;

thread_local! {
    static OPEN: Cell<HWND> = const { Cell::new(null_mut()) };
    /// The hotkey field being filled in, and the hook feeding it.
    static FIELD: Cell<HWND> = const { Cell::new(null_mut()) };
    static HOOK: Cell<HHOOK> = const { Cell::new(null_mut()) };
    static FONT: RefCell<Option<Font>> = const { RefCell::new(None) };
}

/// Lets Tab, Enter and Esc work in the window. True if `m` was handled.
pub fn dialog_message(m: &MSG) -> bool {
    let h = OPEN.get();
    !h.is_null() && unsafe { IsDialogMessageW(h, m) != 0 }
}

pub fn register() {
    unsafe {
        let name = wide("SniparusteSettings");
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

unsafe fn get_text(parent: HWND, id: i32) -> String {
    let h = GetDlgItem(parent, id);
    let mut buf = vec![0u16; GetWindowTextLengthW(h) as usize + 1];
    let n = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
    String::from_utf16_lossy(&buf[..n as usize])
}

unsafe fn warn(hwnd: HWND, s: &str) {
    MessageBoxW(hwnd, wide(s).as_ptr(), wide(tr("Sniparuste 设置", "Sniparuste settings")).as_ptr(), MB_OK | MB_ICONWARNING);
}

/// Opens the window, or brings the open one to the front.
pub fn open() -> HWND {
    let old = OPEN.get();
    if !old.is_null() {
        unsafe {
            SetForegroundWindow(old);
        }
        return old;
    }
    unsafe {
        let at = cursor();
        let scale = scale_at(at);
        let px = |v: i32| (v as f32 * scale).round() as i32;
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
        let mut r = RECT { left: 0, top: 0, right: px(440), bottom: px(602) };
        AdjustWindowRectEx(&mut r, style, 0, 0);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(MonitorFromPoint(POINT { x: at.0, y: at.1 }, MONITOR_DEFAULTTONEAREST), &mut mi);
        let (w, h, work) = (r.right - r.left, r.bottom - r.top, mi.rcWork);
        let hwnd = CreateWindowExW(
            WS_EX_CONTROLPARENT | WS_EX_TOPMOST,
            wide("SniparusteSettings").as_ptr(),
            wide(tr("Sniparuste 设置", "Sniparuste settings")).as_ptr(),
            style,
            (work.left + work.right - w) / 2,
            (work.top + work.bottom - h) / 2,
            w,
            h,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        if hwnd.is_null() {
            log::write("settings window creation failed");
            return hwnd;
        }
        OPEN.set(hwnd);
        // Otherwise pressing the current hotkey would act instead of being read.
        app::suspend_hotkeys();
        let font = Font::new(px(13));
        let add = |class: &str, text: &str, style: u32, id: i32, x: i32, y: i32, w: i32, h: i32| {
            let edge = if class == "EDIT" { WS_EX_CLIENTEDGE } else { 0 };
            let c = CreateWindowExW(
                edge,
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
            SendMessageW(c, WM_SETFONT, font.0 as usize, 1);
            c
        };
        let c = app::config();
        let edit = WS_TABSTOP | ES_AUTOHSCROLL as u32;
        let push = WS_TABSTOP | BS_PUSHBUTTON as u32;
        for ((id, (label, value)), y) in HOTKEYS.into_iter().zip(c.hotkeys()).zip([20, 56, 92]) {
            add("STATIC", label, SS_CENTERIMAGE, 0, 20, y, 80, 26);
            let e = add("EDIT", value, edit | ES_READONLY as u32, id, 104, y, 150, 26);
            add("STATIC", tr("点进输入框后按键", "Click, then press keys"), SS_CENTERIMAGE, id + REMARK, 264, y, 170, 26);
            ImmAssociateContext(e, null_mut());
            SetWindowSubclass(e, Some(hotkey_proc), 1, 0);
        }
        add("STATIC", tr("拖动贴图", "Drag to pin"), SS_CENTERIMAGE, 0, 20, 128, 80, 26);
        // The height includes the opened list.
        let list = WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32;
        let b = add("COMBOBOX", "", list, SUPER, 104, 128, 150, 200);
        for (i, k) in Super::ALL.iter().enumerate() {
            SendMessageW(b, CB_ADDSTRING, 0, wide(k.0.name()).as_ptr() as LPARAM);
            if k.0 == c.super_key {
                SendMessageW(b, CB_SETCURSEL, i, 0);
            }
        }
        add("STATIC", tr("按住此键拖出范围，松开即贴", "Hold, drag, release to pin"), SS_CENTERIMAGE, 0, 264, 128, 176, 26);
        let check = WS_TABSTOP | BS_AUTOCHECKBOX as u32;
        for (id, label, on, y) in [
            (SNAP, tr("截图时自动识别窗口和边框（滚轮切换范围）", "Detect windows and boxes (scroll for larger areas)"), c.snap, 170),
            (DIM, tr("截图时让选区外变暗", "Dim the screen outside the selection"), c.dim == Dim::Always, 200),
            (BORDER, tr("贴图显示 1 像素边框", "Show a 1-pixel border around pins"), c.pin_border, 230),
            (SHADOW, tr("贴图显示发光阴影", "Show a glow around pins"), c.pin_shadow, 260),
            (RESTORE, tr("启动时恢复上次的贴图（图片会存在本机）", "Restore pins on startup (stores them on this PC)"), c.restore_pins, 290),
            (AUTOSTART, tr("开机时自动启动", "Start with Windows"), autostart::is_on(), 320),
            (ADMIN, tr("以管理员身份运行（在管理员窗口上也能拖动贴图）", "Run as administrator (to drag over admin windows)"), c.admin, 350),
        ] {
            let b = add("BUTTON", label, check, id, 20, y, 400, 24);
            SendMessageW(b, BM_SETCHECK, on as usize, 0);
            if id == ADMIN && !admin::is_switchable() && !admin::is_elevated() {
                EnableWindow(b, 0); // a standard user
            }
        }
        add("STATIC", tr("保存目录（留空则存到“图片\\Sniparuste”）", "Save folder (leave empty for Pictures\\Sniparuste)"), 0, 0, 20, 388, 400, 20);
        add("EDIT", &c.save_dir, edit, DIR, 20, 412, 312, 26);
        add("BUTTON", tr("浏览...", "Browse..."), push, BROWSE, 340, 412, 80, 26);
        add("STATIC", tr("界面语言", "Language"), SS_CENTERIMAGE, 0, 20, 456, 80, 26);
        let b = add("COMBOBOX", "", list, LANGUAGE, 104, 456, 150, 200);
        for (i, l) in Language::ALL.iter().enumerate() {
            SendMessageW(b, CB_ADDSTRING, 0, wide(l.2).as_ptr() as LPARAM);
            if l.0 == c.language {
                SendMessageW(b, CB_SETCURSEL, i, 0);
            }
        }
        add("STATIC", tr("插件", "Plugins"), SS_CENTERIMAGE, 0, 20, 492, 80, 26);
        add("BUTTON", tr("管理插件...", "Manage plugins..."), push, PLUGINS, 104, 492, 150, 26);
        add("STATIC", &plugin_count(), SS_CENTERIMAGE, PLUGINS + REMARK, 264, 492, 170, 26);
        add("BUTTON", tr("保存", "Save"), WS_TABSTOP | BS_DEFPUSHBUTTON as u32, IDOK, 240, 554, 86, 30);
        add("BUTTON", tr("取消", "Cancel"), push, IDCANCEL, 334, 554, 86, 30);
        FONT.set(Some(font));
        remarks(hwnd, true);
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        SetFocus(GetDlgItem(hwnd, IDOK));
        hwnd
    }
}

fn plugin_count() -> String {
    match plugin::installed().len() {
        0 => tr("未安装", "None installed").into(),
        n => trf!("已启用 {} / {}", "{} of {} turned on", plugin::active().len(), n),
    }
}

unsafe fn browse(hwnd: HWND) {
    CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
    let title = wide(tr("选择截图保存目录", "Choose where to save screenshots"));
    let mut b: BROWSEINFOW = std::mem::zeroed();
    b.hwndOwner = hwnd;
    b.lpszTitle = title.as_ptr();
    b.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE;
    let id = SHBrowseForFolderW(&b);
    if !id.is_null() {
        let mut path = [0u16; 260];
        if SHGetPathFromIDListW(id, path.as_mut_ptr()) != 0 {
            SetWindowTextW(GetDlgItem(hwnd, DIR), path.as_ptr());
        }
        CoTaskMemFree(id as _);
    }
}

unsafe fn save(hwnd: HWND) {
    let on = |id: i32| SendMessageW(GetDlgItem(hwnd, id), BM_GETCHECK, 0, 0) != 0;
    let mut c = Config {
        snip_hotkey: get_text(hwnd, SNIP),
        snip_pin_hotkey: get_text(hwnd, SNIP_PIN),
        pin_hotkey: get_text(hwnd, PIN),
        super_key: Super::ALL
            .get(SendMessageW(GetDlgItem(hwnd, SUPER), CB_GETCURSEL, 0, 0) as usize)
            .map_or(Super::Off, |k| k.0),
        snap: on(SNAP),
        dim: if on(DIM) { Dim::Always } else { Dim::Never },
        save_dir: get_text(hwnd, DIR).trim().trim_matches('"').to_string(),
        pin_border: on(BORDER),
        pin_shadow: on(SHADOW),
        restore_pins: on(RESTORE),
        admin: on(ADMIN),
        plugins_off: app::config().plugins_off.clone(),
        language: Language::ALL
            .get(SendMessageW(GetDlgItem(hwnd, LANGUAGE), CB_GETCURSEL, 0, 0) as usize)
            .map_or(Language::Auto, |l| l.0),
    };
    if !c.save_dir.is_empty() && !Path::new(&c.save_dir).is_absolute() {
        return warn(hwnd, tr("保存目录要写完整路径，例如 D:\\截图。", "Enter the full path of the save folder, for example D:\\Screenshots."));
    }
    if let Some(s) = c.clash_text() {
        return warn(hwnd, &s);
    }
    let taken = app::try_hotkeys(&c);
    app::suspend_hotkeys();
    if !taken.is_empty() {
        return warn(hwnd, &trf!(
            "热键 {} 已被其他程序占用。\n请换一个，或先退出占用它的程序（例如 Snipaste 默认使用 F1 和 F3）。",
            "Already used by another program: {}.\nChoose another hotkey, or exit that program first (Snipaste, for example, uses F1 and F3 by default).",
            taken.join(tr("、", ", "))
        ));
    }
    let had_admin = app::config().admin;
    if c.admin && !had_admin && !may_use_admin(hwnd) {
        return;
    }
    if let Err(e) = c.store() {
        return warn(hwnd, &trf!("无法写入配置文件：\n{}", "Could not write the settings file:\n{}", e));
    }
    app::apply_config(c.clone());
    let auto = on(AUTOSTART);
    if c.admin && !admin::is_elevated() {
        let then = if auto { "autostart" } else { "manual" };
        if admin::launch(&format!("--takeover {} {then}", std::process::id()), false) {
            DestroyWindow(hwnd);
            return app::quit();
        }
        c.admin = false;
        let _ = c.store();
        app::apply_config(c.clone());
        SendMessageW(GetDlgItem(hwnd, ADMIN), BM_SETCHECK, 0, 0);
        warn(hwnd, tr("没有获得管理员权限，将继续以普通权限运行。", "Administrator rights were not granted. Sniparuste keeps running without them."));
    }
    let changed = auto != autostart::is_on() || c.admin != had_admin;
    if changed && !autostart::apply(auto, c.admin) {
        log::write("autostart could not be changed");
        warn(hwnd, tr("无法修改开机启动设置，其他设置已保存。", "The startup setting could not be changed. Everything else was saved."));
    }
    DestroyWindow(hwnd);
}

/// Explains the risks of administrator rights where there are any.
unsafe fn may_use_admin(hwnd: HWND) -> bool {
    if admin::on_network() {
        warn(hwnd, tr(
            "程序在网络位置上，以管理员身份运行时 Windows 可能找不到它。\n请先把它复制到本机，例如 C:\\Program Files\\Sniparuste。",
            "Sniparuste is on a network drive, where Windows may not find it when it runs as administrator.\nCopy it to this PC first, for example to C:\\Program Files\\Sniparuste.",
        ));
        return false;
    }
    let text = tr(
        "程序不在 Program Files 里，其他程序有可能替换它，从而获得管理员权限。\n建议先把它移到 C:\\Program Files\\Sniparuste。\n\n仍要启用吗？",
        "Sniparuste is not in Program Files, so another program could replace it and gain administrator rights.\nMoving it to C:\\Program Files\\Sniparuste first is safer.\n\nTurn this on anyway?",
    );
    let title = wide(tr("Sniparuste 设置", "Sniparuste settings"));
    admin::in_safe_place()
        || MessageBoxW(hwnd, wide(text).as_ptr(), title.as_ptr(), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES
}

unsafe fn modifiers() -> u32 {
    // The asynchronous state is also right inside the hook.
    let down = |k: u16| (GetAsyncKeyState(k as i32) < 0) as u32;
    down(VK_MENU) | down(VK_CONTROL) << 1 | down(VK_SHIFT) << 2 | (down(VK_LWIN) | down(VK_RWIN)) << 3
}

fn is_modifier(vk: u16) -> bool {
    matches!(vk, VK_SHIFT | VK_CONTROL | VK_MENU | VK_LWIN | VK_RWIN) || (VK_LSHIFT..=VK_RMENU).contains(&vk)
}

/// A hotkey owned by another program never arrives as a normal key press: it
/// just triggers that program. The hook sees keys earlier, so the field can
/// show the key and say that it is taken.
unsafe extern "system" fn on_key(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let field = FIELD.get();
    if code == HC_ACTION as i32 && !field.is_null() && matches!(wp as u32, WM_KEYDOWN | WM_SYSKEYDOWN) {
        let vk = (*(lp as *const KBDLLHOOKSTRUCT)).vkCode as u16;
        let mods = modifiers();
        let leaves = mods & !4 == 0 && matches!(vk, VK_TAB | VK_ESCAPE | VK_RETURN);
        let system = mods == 1 && matches!(vk, VK_TAB | VK_F4 | VK_ESCAPE);
        if !is_modifier(vk) && !leaves && !system {
            PostMessageW(field, WM_CAUGHT, (mods << 16 | vk as u32) as usize, 0);
            return 1;
        }
    }
    CallNextHookEx(null_mut(), code, wp, lp)
}

unsafe fn catch_keys(field: HWND) {
    release_keys();
    FIELD.set(field);
    HOOK.set(SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), GetModuleHandleW(null()), 0));
}

unsafe fn release_keys() {
    FIELD.set(null_mut());
    let h = HOOK.replace(null_mut());
    if !h.is_null() {
        UnhookWindowsHookEx(h);
    }
}

unsafe fn remark(parent: HWND, id: i32, s: &str) {
    SetWindowTextW(GetDlgItem(parent, id + REMARK), wide(s).as_ptr());
}

/// Says beside each hotkey whether it works. When `new`, those that do get a
/// hint on how to change them instead.
unsafe fn remarks(parent: HWND, new: bool) {
    let text = HOTKEYS.map(|id| get_text(parent, id));
    let keys = text.each_ref().map(|t| parse_hotkey(t));
    let names = app::config().hotkeys().map(|k| k.0);
    for (i, id) in HOTKEYS.into_iter().enumerate() {
        let same = (0..3).find(|&n| n != i && keys[i].is_some() && keys[n] == keys[i]);
        let s = match (keys[i], same) {
            (_, Some(n)) => trf!("✗ 与“{}”冲突", "✗ Same as \"{}\"", names[n]),
            (Some((m, k)), _) if !app::hotkey_is_free(m, k) => tr("✗ 已被其他程序占用", "✗ Used by another app").into(),
            _ if new => tr("点进输入框后按键", "Click, then press keys").into(),
            (Some(_), _) => tr("✓ 可用", "✓ Available").into(),
            _ => tr("未设置", "Not set").into(),
        };
        remark(parent, id, &s);
    }
}

/// Puts a pressed combination in the field if it can be used.
unsafe fn take_hotkey(h: HWND, mods: u32, vk: u16) {
    let parent = GetParent(h);
    // A key needed for typing must not be taken away from every other program.
    let safe = mods & !4 != 0 || works_alone(vk as u32);
    let problem = match hotkey_name(mods, vk as u32) {
        _ if mods == 0 && vk == VK_BACK => {
            SetWindowTextW(h, wide("").as_ptr());
            return remarks(parent, false);
        }
        None => tr("这个键不支持", "This key can't be used"),
        Some(_) if !safe => tr("请加上 Ctrl、Alt 或 Win", "Add Ctrl, Alt or Win"),
        Some(s) => {
            SetWindowTextW(h, wide(&s).as_ptr());
            return remarks(parent, false);
        }
    };
    remark(parent, GetDlgCtrlID(h), problem);
}

/// A read-only edit field that shows the key combination being pressed.
unsafe extern "system" fn hotkey_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _: usize, _: usize) -> LRESULT {
    let vk = wp as u16;
    match msg {
        WM_GETDLGCODE => return DLGC_WANTALLKEYS as LRESULT,
        WM_SETFOCUS => {
            catch_keys(h);
            remark(GetParent(h), GetDlgCtrlID(h), tr("按下新热键，退格键清除", "Press keys or Backspace"));
        }
        WM_KILLFOCUS => {
            release_keys();
            remarks(GetParent(h), false);
        }
        WM_DESTROY => release_keys(),
        WM_CAUGHT => {
            take_hotkey(h, wp as u32 >> 16, vk);
            return 0;
        }
        // Only keys the hook let through, or all of them if it is missing.
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let (mods, parent) = (modifiers(), GetParent(h));
            match vk {
                VK_TAB => {
                    SetFocus(GetNextDlgTabItem(parent, h, (mods & 4 != 0) as i32));
                }
                VK_ESCAPE if mods == 0 => {
                    PostMessageW(parent, WM_CLOSE, 0, 0);
                }
                VK_RETURN if mods == 0 => {
                    PostMessageW(parent, WM_COMMAND, IDOK as usize, 0);
                }
                // Alt+F4 has to reach the window.
                VK_F4 if mods == 1 => return DefSubclassProc(h, msg, wp, lp),
                _ if is_modifier(vk) => {}
                _ => take_hotkey(h, mods, vk),
            }
            return 0;
        }
        WM_CHAR | WM_SYSCHAR => return 0,
        _ => {}
    }
    DefSubclassProc(h, msg, wp, lp)
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_COMMAND => match (wp & 0xFFFF) as i32 {
            IDOK => save(hwnd),
            IDCANCEL => {
                DestroyWindow(hwnd);
            }
            BROWSE => browse(hwnd),
            PLUGINS => plugin_list::open(hwnd),
            _ => {}
        },
        WM_PLUGINS => {
            SetWindowTextW(GetDlgItem(hwnd, PLUGINS + REMARK), wide(&plugin_count()).as_ptr());
        }
        // Plain window background behind labels and check boxes.
        WM_CTLCOLORSTATIC => {
            SetBkColor(wp as HDC, GetSysColor(COLOR_WINDOW));
            return GetSysColorBrush(COLOR_WINDOW) as LRESULT;
        }
        WM_CLOSE => {
            DestroyWindow(hwnd);
        }
        WM_DESTROY => {
            OPEN.set(null_mut());
            release_keys();
            app::resume_hotkeys();
        }
        WM_NCDESTROY => FONT.set(None),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}
