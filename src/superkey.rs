//! Hold a modifier and drag: the area is pinned at once.
//!
//! The hooks live on a thread of their own that does nothing else, so taking or
//! saving a picture never delays anyone's input. The mouse is only watched
//! while the modifier is down.

use crate::{log, overlay};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering::Relaxed};
use std::sync::mpsc;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Sent to the main window; lparam holds the position.
pub const WM_DOWN: u32 = WM_APP + 3;
pub const WM_UP: u32 = WM_APP + 4;
pub const WM_CANCEL: u32 = WM_APP + 5;

/// Sent to the hook thread itself.
const ARM: u32 = WM_APP + 10;
const DISARM: u32 = WM_APP + 11;
/// Release the modifier, given in wparam, without opening the Start menu.
const RELEASE: u32 = WM_APP + 12;

/// An unassigned key: programs ignore it, but Windows then no longer takes the
/// modifier for a single key press that opens the Start menu. It has to come
/// right before the release, because a held key keeps repeating and every
/// repeat counts as a new press.
const NO_KEY: u16 = 0xE8;

/// Holding Win longer than this (ms) was meant for a drag, not for the Start menu.
const LONG: u32 = 400;

const NONE: u32 = 0;
const DRAG: u32 = 1;
/// Cancelled, but the button is still down.
const DONE: u32 = 2;

static KEY: AtomicU32 = AtomicU32::new(0);
static MAIN: AtomicIsize = AtomicIsize::new(0);
static THREAD: AtomicU32 = AtomicU32::new(0);
static HELD: AtomicBool = AtomicBool::new(false);
static STATE: AtomicU32 = AtomicU32::new(NONE);
/// When the modifier went down.
static SINCE: AtomicU32 = AtomicU32::new(0);
/// It was used for a drag.
static USED: AtomicBool = AtomicBool::new(false);
/// Another key was pressed with it, so Windows sees a normal shortcut.
static CHORD: AtomicBool = AtomicBool::new(false);

/// Watches for `key`, a RegisterHotKey modifier bit; 0 turns the feature off.
pub fn apply(main: HWND, key: u32) {
    MAIN.store(main as isize, Relaxed);
    KEY.store(key, Relaxed);
    let id = THREAD.load(Relaxed);
    if key == 0 && id != 0 {
        THREAD.store(0, Relaxed);
        unsafe {
            PostThreadMessageW(id, WM_QUIT, 0, 0);
        }
    } else if key != 0 && id == 0 {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || unsafe { watch(tx) });
        THREAD.store(rx.recv().unwrap_or(0), Relaxed);
    }
}

unsafe fn watch(ready: mpsc::Sender<u32>) {
    let mut m: MSG = std::mem::zeroed();
    PeekMessageW(&mut m, null_mut(), 0, 0, PM_NOREMOVE); // creates the queue
    SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
    HELD.store(false, Relaxed);
    STATE.store(NONE, Relaxed);
    let module = GetModuleHandleW(std::ptr::null());
    let keys = SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), module, 0);
    if keys.is_null() {
        log::write("super key: keyboard hook failed");
    }
    let _ = ready.send(GetCurrentThreadId());
    let mut mouse: HHOOK = null_mut();
    while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
        match m.message {
            ARM if mouse.is_null() => mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), module, 0),
            DISARM if !mouse.is_null() && !HELD.load(Relaxed) && STATE.load(Relaxed) == NONE => {
                UnhookWindowsHookEx(mouse);
                mouse = null_mut();
            }
            RELEASE => {
                let vk = m.wParam as u16;
                let extended = if m.lParam != 0 { KEYEVENTF_EXTENDEDKEY } else { 0 };
                let mut i: [INPUT; 3] = std::mem::zeroed();
                let keys = [(NO_KEY, 0), (NO_KEY, KEYEVENTF_KEYUP), (vk, KEYEVENTF_KEYUP | extended)];
                for (i, (vk, flags)) in i.iter_mut().zip(keys) {
                    i.r#type = INPUT_KEYBOARD;
                    i.Anonymous.ki.wVk = vk;
                    i.Anonymous.ki.dwFlags = flags;
                }
                if SendInput(3, i.as_ptr(), std::mem::size_of::<INPUT>() as i32) != 3 {
                    log::write("super key: release was blocked");
                }
            }
            _ => {}
        }
    }
    for h in [mouse, keys] {
        if !h.is_null() {
            UnhookWindowsHookEx(h);
        }
    }
}

unsafe fn tell_main(msg: u32, p: POINT) {
    let at = (p.x as u16 as u32 | (p.y as u16 as u32) << 16) as LPARAM;
    PostMessageW(MAIN.load(Relaxed) as HWND, msg, 0, at);
}

unsafe fn tell_self(msg: u32) {
    PostThreadMessageW(GetCurrentThreadId(), msg, 0, 0);
}

fn bit(vk: u16) -> u32 {
    match vk {
        VK_LMENU | VK_RMENU | VK_MENU => 1,
        VK_LCONTROL | VK_RCONTROL | VK_CONTROL => 2,
        VK_LSHIFT | VK_RSHIFT | VK_SHIFT => 4,
        VK_LWIN | VK_RWIN => 8,
        _ => 0,
    }
}

unsafe fn held() -> u32 {
    [VK_MENU, VK_CONTROL, VK_SHIFT, VK_LWIN, VK_RWIN]
        .iter()
        .filter(|k| GetAsyncKeyState(**k as i32) < 0)
        .fold(0, |m, k| m | bit(*k))
}

unsafe extern "system" fn on_key(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = &*(lp as *const KBDLLHOOKSTRUCT);
        let vk = k.vkCode as u16;
        let down = matches!(wp as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        if bit(vk) != 0 && bit(vk) == KEY.load(Relaxed) {
            if HELD.swap(down, Relaxed) != down {
                tell_self(if down { ARM } else { DISARM });
                if down {
                    SINCE.store(k.time, Relaxed);
                    USED.store(false, Relaxed);
                    CHORD.store(false, Relaxed);
                } else {
                    let long = bit(vk) == 8 && k.time.wrapping_sub(SINCE.load(Relaxed)) > LONG;
                    if USED.load(Relaxed) || long && !CHORD.load(Relaxed) {
                        // Hold this release back and send it after the mask.
                        let extended = (k.flags & LLKHF_EXTENDED != 0) as LPARAM;
                        if PostThreadMessageW(GetCurrentThreadId(), RELEASE, vk as WPARAM, extended) != 0 {
                            return 1;
                        }
                    }
                }
            }
        } else if down && vk == VK_ESCAPE && STATE.load(Relaxed) == DRAG {
            STATE.store(DONE, Relaxed);
            tell_main(WM_CANCEL, POINT { x: 0, y: 0 });
            return 1;
        } else if down {
            CHORD.store(true, Relaxed);
        }
    }
    CallNextHookEx(null_mut(), code, wp, lp)
}

unsafe extern "system" fn on_mouse(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let (msg, at) = (wp as u32, (*(lp as *const MSLLHOOKSTRUCT)).pt);
        match (msg, STATE.load(Relaxed)) {
            (WM_LBUTTONDOWN, NONE) if held() == KEY.load(Relaxed) && !overlay::OPEN.load(Relaxed) => {
                STATE.store(DRAG, Relaxed);
                tell_main(WM_DOWN, at);
                USED.store(true, Relaxed);
                return 1; // the window below must not notice the drag
            }
            (WM_LBUTTONUP, s) if s != NONE => {
                STATE.store(NONE, Relaxed);
                if s == DRAG {
                    tell_main(WM_UP, at);
                }
                tell_self(DISARM);
                return 1;
            }
            // The release went elsewhere, for example to the lock screen.
            (_, NONE) if held() & KEY.load(Relaxed) == 0 => {
                HELD.store(false, Relaxed);
                tell_self(DISARM);
            }
            _ => {}
        }
    }
    CallNextHookEx(null_mut(), code, wp, lp)
}
