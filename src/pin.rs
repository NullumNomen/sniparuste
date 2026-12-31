//! Pinned images. Each is a plain borderless window, so moving it is done by
//! the window manager and an idle pin costs no CPU.

use crate::fx::{self, Turn};
use crate::gdi::{self, *};
use crate::geom::{zoom_origin, R};
use crate::lang::tr;
use crate::session::{self, Pixels, State};
use crate::annot::Shape;
use crate::toolbar::Action;
use crate::{app, dialog, export, log, overlay, plugin};
use std::cell::RefCell;
use std::ptr::{null, null_mut};
use std::thread::JoinHandle;
use std::time::Instant;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::Ime::ImmAssociateContext;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const TIMER_SMOOTH: usize = 1;
const TIMER_FLASH: usize = 2;
const FLASH: u32 = 0xFF6A13;
const BORDER: u32 = 0x1F8BFF;
/// Closed pins kept for restoring: at most this many, and this many pixels.
const KEEP_COUNT: usize = 10;
const KEEP_PIXELS: i64 = 48_000_000;

struct Pin {
    img: Dib,
    /// Number of `img` on disk; a changed image gets a new one.
    id: u64,
    /// `img` with the color effects applied, when any is on.
    fx: Option<Dib>,
    gray: bool,
    invert: bool,
    /// High quality rendering at the current size, made once zooming settles.
    scaled: Option<Dib>,
    scale: f64,
    alpha: u8,
    topmost: bool,
    shadow: bool,
    /// Top, bottom, left and right edge; empty until first shown.
    glow: Vec<HWND>,
    /// Size and opacity the glow was last drawn for.
    glow_for: (i32, i32, u8),
    zooming: bool,
    /// Clipboard content this came from, 0 for none.
    clip: u32,
    /// Color changes left while pointing the pin out.
    flash: u8,
    /// Set when closing: how to bring the pin back.
    keep: Option<State>,
}

/// A closed pin. Its picture is compressed by the thread, which also starts
/// out as the only owner of the pixels.
struct Closed {
    state: State,
    clip: u32,
    pixels: i64,
    png: JoinHandle<Vec<u8>>,
}

impl Pin {
    fn new(img: Dib) -> Pin {
        Pin {
            img,
            id: session::new_id(),
            fx: None,
            gray: false,
            invert: false,
            scaled: None,
            scale: 1.0,
            alpha: 255,
            topmost: true,
            shadow: app::config().pin_shadow,
            glow: Vec::new(),
            glow_for: (0, 0, 0),
            zooming: false,
            clip: 0,
            flash: 0,
            keep: None,
        }
    }

    fn source(&self) -> &Dib {
        self.fx.as_ref().unwrap_or(&self.img)
    }

    fn size(&self) -> (i32, i32) {
        let dim = |v: i32| ((v as f64 * self.scale).round() as i32).max(1);
        (dim(self.img.w), dim(self.img.h))
    }

    fn rebuild_fx(&mut self) {
        self.scaled = None;
        self.fx = None;
        if self.gray || self.invert {
            self.fx = self.img.crop(&self.img.bounds());
            if let Some(d) = &mut self.fx {
                fx::recolor(d.pixels_mut(), self.gray, self.invert);
            }
        }
    }

    /// The image at its on-screen size.
    fn render(&self) -> Option<Dib> {
        let s = self.source();
        let (w, h) = self.size();
        let d = Dib::new(w, h)?;
        unsafe {
            // Beyond 2x, hard pixel edges are more useful than blur.
            SetStretchBltMode(d.dc, if self.scale >= 2.0 { COLORONCOLOR } else { HALFTONE });
            SetBrushOrgEx(d.dc, 0, 0, null_mut());
            StretchBlt(d.dc, 0, 0, w, h, s.dc, 0, 0, s.w, s.h, SRCCOPY);
        }
        Some(d)
    }

    unsafe fn draw(&self, dc: HDC, c: &R) {
        let s = self.source();
        if (c.w(), c.h()) == (s.w, s.h) {
            blit(dc, c, s, 0, 0);
        } else if let Some(d) = self.scaled.as_ref().filter(|d| (d.w, d.h) == (c.w(), c.h())) {
            blit(dc, c, d, 0, 0);
        } else {
            SetStretchBltMode(dc, COLORONCOLOR);
            StretchBlt(dc, c.l, c.t, c.w(), c.h(), s.dc, 0, 0, s.w, s.h, SRCCOPY);
        }
    }

    fn turn(&mut self, op: Turn) -> bool {
        let (w, h) = (self.img.w, self.img.h);
        let (nw, nh) = if op.swaps_sides() { (h, w) } else { (w, h) };
        let Some(mut d) = Dib::new(nw, nh) else { return false };
        fx::turn(self.img.pixels(), w as usize, op, d.pixels_mut());
        self.img = d;
        self.id = session::new_id();
        self.rebuild_fx();
        true
    }
}

thread_local! {
    static PINS: RefCell<Vec<HWND>> = const { RefCell::new(Vec::new()) };
    static CLOSED: RefCell<Vec<Closed>> = const { RefCell::new(Vec::new()) };
}

fn all() -> Vec<HWND> {
    PINS.with(|p| p.borrow().clone())
}

pub fn close_all() {
    overlay::end_edit();
    for h in all() {
        close(h);
    }
}

/// Applies changed border and shadow settings to the pins on screen.
pub fn apply_config() {
    let shadow = app::config().pin_shadow;
    for h in all() {
        unsafe {
            with(h, |p| p.shadow = shadow);
            InvalidateRect(h, null(), 0);
            sync_glow(h);
        }
    }
}

/// Closes a pin but remembers it for `restore`.
pub fn close(hwnd: HWND) {
    unsafe {
        let s = state(hwnd);
        with(hwnd, |p| p.keep = s);
        DestroyWindow(hwnd);
    }
}

/// Brings back the most recently closed pin.
pub fn restore() -> Option<HWND> {
    loop {
        let c = CLOSED.with(|c| c.borrow_mut().pop())?;
        let t = Instant::now();
        let img = session::read_png(&mut &c.png.join().ok()?[..]).ok()?.to_dib()?;
        log::write(&format!("restore {}x{} unpacked in {:.1}ms", img.w, img.h, t.elapsed().as_secs_f64() * 1e3));
        // It may have been pinned again since.
        if find(|p| same(&p.img, &img)).is_none() {
            let hwnd = revive(img, c.state)?;
            unsafe {
                with(hwnd, |p| p.clip = c.clip);
            }
            return Some(hwnd);
        }
    }
}

unsafe fn state(h: HWND) -> Option<State> {
    let r = window_rect(h);
    with(h, |p| State {
        image: p.id,
        x: r.l,
        y: r.t,
        scale: p.scale,
        alpha: p.alpha,
        topmost: p.topmost,
        gray: p.gray,
        invert: p.invert,
    })
}

/// What to save, bottom pin first.
pub fn states() -> Vec<State> {
    stacked().into_iter().rev().filter_map(|h| unsafe { state(h) }).collect()
}

/// Calls `f` with the unmodified image of the given number.
pub fn with_image(id: u64, f: impl FnOnce(&Dib)) {
    let has = |h: &HWND| unsafe { with(*h, |p| p.id == id) == Some(true) };
    if let Some(h) = all().into_iter().find(has) {
        unsafe {
            with(h, |p| f(&p.img));
        }
    }
}

/// Shows a pin that was closed, or saved in an earlier run.
pub fn revive(img: Dib, s: State) -> Option<HWND> {
    let mut p = Pin::new(img);
    p.id = s.image;
    p.scale = if s.scale.is_finite() { s.scale.clamp(0.001, 8.0) } else { 1.0 };
    p.alpha = s.alpha.max(40);
    (p.topmost, p.gray, p.invert) = (s.topmost, s.gray, s.invert);
    p.rebuild_fx();
    let hwnd = show(p, s.x, s.y)?;
    unsafe {
        rescue(hwnd);
        smooth(hwnd);
    }
    Some(hwnd)
}

fn remember(img: Dib, state: State, clip: u32) {
    let (px, pixels) = (Pixels::of(&img), img.w as i64 * img.h as i64);
    drop(img);
    let png = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = px.write_png(&mut out); // memory only, cannot fail
        out.shrink_to_fit();
        out
    });
    CLOSED.with(|c| {
        let mut c = c.borrow_mut();
        c.push(Closed { state, clip, pixels, png });
        while c.len() > 1 && (c.len() > KEEP_COUNT || c.iter().map(|p| p.pixels).sum::<i64>() > KEEP_PIXELS) {
            c.remove(0);
        }
    });
}

pub fn toggle_all() {
    overlay::end_edit();
    let v = all();
    unsafe {
        let show = v.iter().all(|h| IsWindowVisible(*h) == 0);
        for h in v {
            ShowWindow(h, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
        }
    }
}

/// All pins, the one in front first.
fn stacked() -> Vec<HWND> {
    unsafe extern "system" fn add(h: HWND, out: LPARAM) -> i32 {
        (*(out as *mut Vec<HWND>)).push(h);
        1
    }
    let pins = all();
    if pins.is_empty() {
        return pins;
    }
    let mut order: Vec<HWND> = Vec::new();
    unsafe {
        EnumWindows(Some(add), &mut order as *mut _ as isize);
    }
    order.retain(|h| pins.contains(h));
    order
}

/// Puts the topmost pins back above other always-on-top windows, keeping the
/// order the pins have among themselves.
pub fn raise_all() {
    if overlay::is_open() {
        return; // they would cover it
    }
    unsafe {
        for h in stacked().into_iter().rev() {
            if with(h, |p| p.topmost) == Some(true) {
                SetWindowPos(h, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
    }
}

unsafe extern "system" fn glow_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_DPICHANGED {
        return 0; // `sync_glow` decides the size
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

pub fn register() {
    unsafe {
        let mut c: WNDCLASSEXW = std::mem::zeroed();
        c.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        c.style = CS_DBLCLKS;
        c.lpfnWndProc = Some(proc);
        c.hInstance = GetModuleHandleW(null());
        c.hCursor = LoadCursorW(null_mut(), IDC_ARROW);
        let name = wide("SniparustePin");
        c.lpszClassName = name.as_ptr();
        RegisterClassExW(&c);
        let name = wide("SniparusteGlow");
        c.style = 0;
        c.lpfnWndProc = Some(glow_proc);
        c.lpszClassName = name.as_ptr();
        RegisterClassExW(&c);
    }
}

/// Shows `img` with its top-left corner at (x, y) and paints it before returning.
pub fn create(img: Dib, x: i32, y: i32) -> Option<HWND> {
    show(Pin::new(img), x, y)
}

fn same(a: &Dib, b: &Dib) -> bool {
    // The highest byte has no meaning.
    (a.w, a.h) == (b.w, b.h) && a.pixels().iter().zip(b.pixels()).all(|(a, b)| (a ^ b) & 0xFF_FFFF == 0)
}

/// Whether what is on the clipboard now has a pin, open or closed.
pub fn has_clipboard() -> bool {
    let now = unsafe { GetClipboardSequenceNumber() };
    let closed = || CLOSED.with(|c| c.borrow().iter().any(|c| c.clip == now));
    now != 0 && (find(|p| p.clip == now).is_some() || closed())
}

/// Pins a picture from the clipboard, unless it is on screen already.
pub fn from_clipboard(img: Dib, at: (i32, i32)) -> Option<HWND> {
    let hwnd = match find(|p| same(&p.img, &img)) {
        Some(h) => {
            point_out(h);
            h
        }
        None => {
            // All of it on the monitor, or its top left corner if it is larger.
            let r = R::new(at.0, at.1, at.0 + img.w, at.1 + img.h);
            let near = R::new(at.0, at.1, at.0 + 1, at.1 + 1);
            let m = from_rect(&unsafe { monitor_info(&near) }.rcMonitor);
            let r = r.shift_into(&m);
            create(img, r.l.max(m.l), r.t.max(m.t))?
        }
    };
    unsafe {
        with(hwnd, |p| p.clip = GetClipboardSequenceNumber());
    }
    Some(hwnd)
}

/// If the clipboard has not changed since it was pinned and the pin is still
/// there, shows where. Also finds pins that were rotated since.
pub fn point_out_current() -> bool {
    let now = unsafe { GetClipboardSequenceNumber() };
    let h = find(|p| now != 0 && p.clip == now);
    h.map(point_out).is_some()
}

fn find(f: impl Fn(&Pin) -> bool) -> Option<HWND> {
    all().into_iter().find(|h| unsafe { with(*h, |p| f(p)) } == Some(true))
}

/// Brings a pin to the front and lets its border blink.
fn point_out(hwnd: HWND) {
    unsafe {
        let top = with(hwnd, |p| {
            p.flash = 6;
            p.topmost
        });
        rescue(hwnd);
        let z = if top == Some(true) { HWND_TOPMOST } else { HWND_TOP };
        SetWindowPos(hwnd, z, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        flash(hwnd);
    }
}

unsafe fn flash(hwnd: HWND) {
    let left = with(hwnd, |p| {
        p.flash = p.flash.saturating_sub(1);
        p.flash
    });
    InvalidateRect(hwnd, null(), 0);
    if left == Some(0) {
        KillTimer(hwnd, TIMER_FLASH);
    } else {
        SetTimer(hwnd, TIMER_FLASH, 130, None);
    }
}

fn show(pin: Pin, x: i32, y: i32) -> Option<HWND> {
    let ((w, h), alpha, topmost) = (pin.size(), pin.alpha, pin.topmost);
    let pin = Box::into_raw(Box::new(pin));
    unsafe {
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | if topmost { WS_EX_TOPMOST } else { 0 },
            wide("SniparustePin").as_ptr(),
            wide(tr("Sniparuste 贴图", "Sniparuste pin")).as_ptr(),
            WS_POPUP,
            x,
            y,
            w,
            h,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        if hwnd.is_null() {
            drop(Box::from_raw(pin));
            return None;
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, pin as isize);
        PINS.with(|p| p.borrow_mut().push(hwnd));
        ImmAssociateContext(hwnd, null_mut());
        apply_alpha(hwnd, alpha);
        // Windows clamps new windows to the desktop size; restore the real one.
        SetWindowPos(hwnd, if topmost { HWND_TOPMOST } else { HWND_TOP }, x, y, w, h, SWP_NOACTIVATE);
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        UpdateWindow(hwnd);
        Some(hwnd)
    }
}

/// Borrow only for the duration of `f`; `f` must not call anything that sends
/// messages back to this window, or the borrow would be aliased.
unsafe fn with<T>(hwnd: HWND, f: impl FnOnce(&mut Pin) -> T) -> Option<T> {
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Pin;
    p.as_mut().map(f)
}

unsafe fn client(hwnd: HWND) -> R {
    let mut r: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut r);
    from_rect(&r)
}

unsafe fn window_rect(hwnd: HWND) -> R {
    let mut r: RECT = std::mem::zeroed();
    GetWindowRect(hwnd, &mut r);
    from_rect(&r)
}

unsafe fn monitor_info(r: &R) -> MONITORINFO {
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(MonitorFromRect(&rect(r), MONITOR_DEFAULTTONEAREST), &mut mi);
    mi
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let dc = BeginPaint(hwnd, &mut ps);
    let c = client(hwnd);
    let flash = with(hwnd, |p| p.flash % 2 == 1) == Some(true);
    if flash || app::config().pin_border {
        let (t, color) = if flash { ((4.0 * scale_at((0, 0))) as i32, FLASH) } else { (1, BORDER) };
        let inner = c.inflate(-t);
        for f in inner.frame(t) {
            fill(dc, &f, color);
        }
        IntersectClipRect(dc, inner.l, inner.t, inner.r, inner.b);
    }
    with(hwnd, |p| {
        p.draw(dc, &c);
    });
    EndPaint(hwnd, &ps);
}

/// Where a pin is on screen.
pub fn place_of(hwnd: HWND) -> R {
    unsafe { window_rect(hwnd) }
}

/// Paints the picture of a pin into `r`.
pub fn draw_into(hwnd: HWND, dc: HDC, r: &R) {
    unsafe {
        with(hwnd, |p| p.draw(dc, r));
    }
}

/// Draws `shapes`, made while the pin was shown at `at`, on its picture.
/// Color effects become part of the picture, so that they spare the shapes.
pub fn annotate(hwnd: HWND, shapes: &[Shape], at: &R) {
    // The tray menu may have closed it in the meantime.
    if shapes.is_empty() || !all().contains(&hwnd) {
        return;
    }
    unsafe {
        let ok = with(hwnd, |p| {
            let Some(mut d) = p.source().crop(&p.source().bounds()) else { return false };
            let k = d.w as f32 / at.w().max(1) as f32;
            let all = d.bounds();
            for s in shapes {
                s.moved_into((at.l, at.t), k).draw(&mut d, p.source(), &all);
            }
            p.img = d;
            p.id = session::new_id();
            (p.gray, p.invert) = (false, false);
            p.rebuild_fx();
            true
        });
        if ok != Some(true) {
            return app::notify(tr("操作失败", "Something went wrong"), tr("内存不足。", "Out of memory."));
        }
        smooth(hwnd);
        UpdateWindow(hwnd);
        session::changed();
    }
}

/// After annotating: does what was asked for and takes the keyboard back,
/// unless the user has moved on to another window.
pub fn end_annotating(hwnd: HWND, action: Action, focus: bool) {
    if !all().contains(&hwnd) {
        return;
    }
    unsafe {
        if focus {
            SetForegroundWindow(hwnd);
        }
        match action {
            Action::Copy => command(hwnd, COPY),
            Action::Save => command(hwnd, SAVE),
            Action::Run(i) => command(hwnd, PLUGIN + i),
            Action::Pin | Action::Cancel => {}
        }
    }
}

/// Resizes the window to match the pin's state, with its corner at (x, y).
unsafe fn place(hwnd: HWND, x: i32, y: i32) {
    if let Some((w, h)) = with(hwnd, |p| p.size()) {
        SetWindowPos(hwnd, null_mut(), x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS);
        InvalidateRect(hwnd, null(), 0);
    }
}

unsafe fn set_scale(hwnd: HWND, scale: f64, anchor: (i32, i32)) {
    let Some((w, h)) = with(hwnd, |p| {
        // Keep at least a grabbable size, and avoid absurdly large windows.
        let lo = (24.0 / p.img.w.min(p.img.h) as f64).min(1.0);
        let hi = (16000.0 / p.img.w.max(p.img.h) as f64).clamp(1.0, 8.0);
        p.scale = scale.clamp(lo, hi);
        if (p.scale - 1.0).abs() < 0.03 {
            p.scale = 1.0;
        }
        p.scaled = None;
        p.zooming = true;
        p.size()
    }) else {
        return;
    };
    let (x, y) = zoom_origin(&window_rect(hwnd), anchor, w, h);
    place(hwnd, x, y);
    SetTimer(hwnd, TIMER_SMOOTH, 150, None);
}

/// Finishes a size or content change: best quality picture, glow back on.
unsafe fn smooth(hwnd: HWND) {
    KillTimer(hwnd, TIMER_SMOOTH);
    with(hwnd, |p| {
        p.zooming = false;
        p.scaled = if p.scale == 1.0 || p.scale >= 2.0 { None } else { p.render() };
    });
    InvalidateRect(hwnd, null(), 0);
    sync_glow(hwnd);
}

unsafe fn apply_alpha(hwnd: HWND, a: u8) {
    // Layered only while translucent: opaque windows are cheaper to compose.
    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    let layered = WS_EX_LAYERED as isize;
    if a < 255 {
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex | layered);
        SetLayeredWindowAttributes(hwnd, 0, a, LWA_ALPHA);
    } else if ex & layered != 0 {
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex & !layered);
        RedrawWindow(hwnd, null(), null_mut(), RDW_INVALIDATE | RDW_FRAME);
    }
}

unsafe fn set_alpha(hwnd: HWND, delta: i32) {
    let a = with(hwnd, |p| {
        p.alpha = (p.alpha as i32 + delta).clamp(40, 255) as u8;
        p.alpha
    });
    if let Some(a) = a {
        apply_alpha(hwnd, a);
        sync_glow(hwnd);
        session::changed();
    }
}

/// Keeps the glow window right behind its pin, redrawing it only if needed.
unsafe fn sync_glow(hwnd: HWND) {
    let Some((glow, on, alpha, drawn)) =
        with(hwnd, |p| (p.glow.clone(), p.shadow && !p.zooming, p.alpha, p.glow_for))
    else {
        return;
    };
    let r = window_rect(hwnd);
    // Around a full-screen pin the glow would be off-screen anyway.
    let mon = from_rect(&monitor_info(&r).rcMonitor);
    let covers = r.intersect(&mon) == mon;
    if !on || covers || IsWindowVisible(hwnd) == 0 {
        for g in glow {
            ShowWindow(g, SW_HIDE);
        }
        return;
    }
    let glow = if glow.is_empty() {
        let v: Vec<HWND> = (0..4).map(|_| new_glow()).collect();
        with(hwnd, |p| p.glow = v.clone());
        v
    } else {
        glow
    };
    let d = (9.0 * scale_at((r.l, r.t))) as i32;
    let o = r.inflate(d);
    let edges = glow_edges(o.w(), o.h(), d);
    if drawn != (o.w(), o.h(), alpha) {
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        for (g, e) in glow.iter().zip(&edges) {
            let Some(img) = draw_glow(o.w(), o.h(), d, e) else { return };
            let size = SIZE { cx: e.w(), cy: e.h() };
            let (at, from) = (POINT { x: o.l + e.l, y: o.t + e.t }, POINT { x: 0, y: 0 });
            UpdateLayeredWindow(*g, null_mut(), &at, &size, img.dc, &from, 0, &blend, ULW_ALPHA);
        }
        with(hwnd, |p| p.glow_for = (o.w(), o.h(), alpha));
    }
    // Together, so the edges stay joined while the pin is dragged.
    let mut batch = BeginDeferWindowPos(4);
    for (g, e) in glow.iter().zip(&edges) {
        if batch.is_null() {
            return;
        }
        batch = DeferWindowPos(batch, *g, hwnd, o.l + e.l, o.t + e.t, e.w(), e.h(), SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
    EndDeferWindowPos(batch);
}

unsafe fn new_glow() -> HWND {
    CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
        wide("SniparusteGlow").as_ptr(),
        null(),
        WS_POPUP,
        0,
        0,
        1,
        1,
        null_mut(),
        null_mut(),
        GetModuleHandleW(null()),
        null(),
    )
}

/// The four edges of a `w` x `h` ring of width `d`. Windows keeps a picture of
/// every glow window, so one window over the whole pin would double its memory.
fn glow_edges(w: i32, h: i32, d: i32) -> [R; 4] {
    [R::new(0, 0, w, d), R::new(0, h - d, w, h), R::new(0, d, d, h - d), R::new(w - d, d, w, h - d)]
}

/// The `part` of a soft ring of width `d`, premultiplied.
fn draw_glow(w: i32, h: i32, d: i32, part: &R) -> Option<Dib> {
    let mut img = Dib::new(part.w(), part.h())?;
    let at = |x: i32, y: i32| {
        let dx = (d - x).max(x - (w - 1 - d)).max(0) as f32;
        let dy = (d - y).max(y - (h - 1 - d)).max(0) as f32;
        let k = (1.0 - dx.hypot(dy) / d as f32).max(0.0);
        let a = (k * k * 170.0) as u32;
        let ch = |s: u32| ((BORDER >> s & 0xFF) * a / 255) << s;
        a << 24 | ch(16) | ch(8) | ch(0)
    };
    for (y, row) in img.pixels_mut().chunks_exact_mut(part.w() as usize).enumerate() {
        for (x, p) in row.iter_mut().enumerate() {
            *p = at(part.l + x as i32, part.t + y as i32);
        }
    }
    Some(img)
}

unsafe fn turn(hwnd: HWND, op: Turn) {
    let r = window_rect(hwnd);
    let Some((true, (w, h))) = with(hwnd, |p| (p.turn(op), p.size())) else {
        return;
    };
    place(hwnd, r.l + (r.w() - w) / 2, r.t + (r.h() - h) / 2);
    smooth(hwnd);
}

/// Copies a pin just made from a snip; pasting that then points it out.
pub fn copy_new(hwnd: HWND) {
    unsafe {
        copy(hwnd);
        with(hwnd, |p| p.clip = GetClipboardSequenceNumber());
    }
}

unsafe fn copy(hwnd: HWND) {
    // The clipboard may send messages to this window, so hold no borrow then.
    let own = with(hwnd, |p| p.source().crop(&p.source().bounds())).flatten();
    if own.is_some_and(|d| !export::copy_image(hwnd, &d)) {
        app::notify(tr("复制失败", "Could not copy"), tr("剪贴板正被其他程序占用，请重试。", "Another program is using the clipboard. Please try again."));
    }
}

unsafe fn save_as(hwnd: HWND) {
    if let Some(path) = dialog::save_png(hwnd) {
        with(hwnd, |p| export::save_as(p.source(), path, app::save_done));
    }
}

const COPY: usize = 1;
const SAVE: usize = 2;
const SAVE_AS: usize = 3;
const TOPMOST: usize = 4;
const CLOSE: usize = 5;
const LEFT: usize = 10;
const RIGHT: usize = 11;
const FLIP_H: usize = 12;
const FLIP_V: usize = 13;
const GRAY: usize = 14;
const INVERT: usize = 15;
const ANNOTATE: usize = 16;
/// Plugins follow from here.
const PLUGIN: usize = 100;

unsafe fn item(m: HMENU, id: usize, s: &str, flags: u32) {
    AppendMenuW(m, MF_STRING | flags, id, wide(s).as_ptr());
}

/// Kept short on purpose; zoom, opacity and the rest live on mouse and keys.
unsafe fn build_menu(hwnd: HWND) -> Option<HMENU> {
    let (gray, invert, topmost) = with(hwnd, |p| (p.gray, p.invert, p.topmost))?;
    let check = |on: bool| if on { MF_CHECKED } else { 0 };
    let e = CreatePopupMenu();
    item(e, ANNOTATE, tr("标注\t空格", "Annotate\tSpace"), 0);
    item(e, LEFT, tr("向左旋转", "Rotate left"), 0);
    item(e, RIGHT, tr("向右旋转", "Rotate right"), 0);
    item(e, FLIP_H, tr("水平翻转", "Flip horizontally"), 0);
    item(e, FLIP_V, tr("垂直翻转", "Flip vertically"), 0);
    item(e, GRAY, tr("灰度", "Grayscale"), check(gray));
    item(e, INVERT, tr("反色", "Invert colors"), check(invert));
    let m = CreatePopupMenu();
    item(m, COPY, tr("复制\tCtrl+C", "Copy\tCtrl+C"), 0);
    item(m, SAVE, tr("保存\tCtrl+S", "Save\tCtrl+S"), 0);
    item(m, SAVE_AS, tr("另存为...\tCtrl+Shift+S", "Save as...\tCtrl+Shift+S"), 0);
    for (i, p) in plugin::active().iter().enumerate() {
        item(m, PLUGIN + i, p.label(), 0);
    }
    AppendMenuW(m, MF_SEPARATOR, 0, null());
    item(m, TOPMOST, tr("保持最上", "Always on top"), check(topmost));
    item(m, e as usize, tr("图像处理", "Edit image"), MF_POPUP);
    AppendMenuW(m, MF_SEPARATOR, 0, null());
    item(m, CLOSE, tr("关闭\tEsc", "Close\tEsc"), 0);
    Some(m)
}

unsafe fn command(hwnd: HWND, id: usize) {
    match id {
        COPY => copy(hwnd),
        SAVE => {
            with(hwnd, |p| export::save(p.source(), app::config().save_dir(), app::save_done));
        }
        SAVE_AS => save_as(hwnd),
        TOPMOST => {
            if let Some(on) = with(hwnd, |p| {
                p.topmost = !p.topmost;
                p.topmost
            }) {
                let z = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
                SetWindowPos(hwnd, z, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
        CLOSE => close(hwnd),
        ANNOTATE => {
            smooth(hwnd); // zooming may not have settled yet
            overlay::annotate(hwnd);
        }
        PLUGIN.. => {
            with(hwnd, |p| plugin::run(id - PLUGIN, p.source()));
        }
        LEFT => turn(hwnd, Turn::Left),
        RIGHT => turn(hwnd, Turn::Right),
        FLIP_H => turn(hwnd, Turn::FlipH),
        FLIP_V => turn(hwnd, Turn::FlipV),
        GRAY | INVERT => {
            with(hwnd, |p| {
                if id == GRAY {
                    p.gray = !p.gray;
                } else {
                    p.invert = !p.invert;
                }
                p.rebuild_fx();
            });
            smooth(hwnd);
        }
        _ => {}
    }
    session::changed();
}

unsafe fn menu(hwnd: HWND) {
    let Some(m) = build_menu(hwnd) else { return };
    let p = cursor();
    SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.0, p.1, 0, hwnd, null());
    DestroyMenu(m); // also destroys the submenu
    command(hwnd, cmd as usize);
}

/// Monitors come and go when a remote client reconnects; keep pins reachable.
unsafe fn rescue(hwnd: HWND) {
    let r = window_rect(hwnd);
    if MonitorFromRect(&rect(&r), MONITOR_DEFAULTTONULL).is_null() {
        let n = r.shift_into(&from_rect(&monitor_info(&r).rcWork));
        SetWindowPos(hwnd, null_mut(), n.l, n.t, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

unsafe fn key(hwnd: HWND, vk: u16) {
    let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
    let shift = GetKeyState(VK_SHIFT as i32) < 0;
    match vk {
        // Shift+Esc closes for good, without keeping it for restoring.
        VK_ESCAPE if shift => {
            DestroyWindow(hwnd);
        }
        VK_ESCAPE => command(hwnd, CLOSE),
        0x43 if ctrl => command(hwnd, COPY),
        0x53 if ctrl => command(hwnd, if shift { SAVE_AS } else { SAVE }),
        0x31 => set_scale(hwnd, 1.0, gdi::cursor()),
        _ => {}
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => paint(hwnd),
        WM_ERASEBKGND => return 1,
        // Covers moving, sizing, stacking, showing and hiding.
        WM_WINDOWPOSCHANGED => {
            sync_glow(hwnd);
            session::changed();
        }
        WM_LBUTTONDOWN => {
            ReleaseCapture();
            SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as usize, GetMessagePos() as isize);
        }
        WM_LBUTTONDBLCLK => close(hwnd),
        WM_RBUTTONUP => menu(hwnd),
        WM_MOUSEWHEEL => {
            let up = (wp >> 16) as u16 as i16 > 0;
            if wp & 0x0008 != 0 {
                set_alpha(hwnd, if up { 20 } else { -20 });
            } else if let Some(s) = with(hwnd, |p| p.scale) {
                set_scale(hwnd, if up { s * 1.1 } else { s / 1.1 }, gdi::cursor());
            }
        }
        WM_TIMER if wp == TIMER_SMOOTH => smooth(hwnd),
        WM_TIMER if wp == TIMER_FLASH => flash(hwnd),
        // Held down, it would open and close the toolbar all the time.
        WM_KEYDOWN if wp as u16 == VK_SPACE => {
            if lp & 1 << 30 == 0 {
                command(hwnd, ANNOTATE);
            }
        }
        WM_KEYDOWN => key(hwnd, wp as u16),
        WM_DISPLAYCHANGE => rescue(hwnd),
        // Pins stay pixel exact. Dragging one to a monitor with another scale
        // would resize the window, but not the picture in it.
        WM_GETDPISCALEDSIZE => {
            if let Some((w, h)) = with(hwnd, |p| p.size()) {
                *(lp as *mut SIZE) = SIZE { cx: w, cy: h };
                return 1;
            }
        }
        WM_DPICHANGED => {}
        WM_WINDOWPOSCHANGING => {
            let p = lp as *mut WINDOWPOS;
            if (*p).flags & SWP_NOSIZE == 0 {
                if let Some(size) = with(hwnd, |p| p.size()) {
                    ((*p).cx, (*p).cy) = size;
                }
            }
        }
        WM_NCDESTROY => {
            overlay::pin_closed(hwnd);
            PINS.with(|p| p.borrow_mut().retain(|h| *h != hwnd));
            session::changed();
            let p = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut Pin;
            if !p.is_null() {
                let p = *Box::from_raw(p);
                for g in p.glow {
                    DestroyWindow(g);
                }
                if let Some(s) = p.keep {
                    remember(p.img, s, p.clip);
                }
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}

/// Drives the menu commands on a real window; used by `--selftest`.
pub fn exercise(img: Dib, at: (i32, i32)) -> String {
    let (w, h) = (img.w, img.h);
    let Some(hwnd) = create(img, at.0, at.1) else { return "pin menu: no window".into() };
    let mut bad = Vec::new();
    let size = || unsafe {
        let r = window_rect(hwnd);
        (r.w(), r.h())
    };
    let mut check = |name: &str, ok: bool| {
        if !ok {
            bad.push(name.to_string());
        }
    };
    unsafe {
        let first = with(hwnd, |p| p.source().pixels().to_vec()).unwrap_or_default();
        let same = |v: &[u32]| with(hwnd, |p| p.source().pixels() == v) == Some(true);
        command(hwnd, RIGHT);
        check("rotate swaps size", size() == (h, w));
        command(hwnd, LEFT);
        check("rotate back", size() == (w, h) && same(&first));
        command(hwnd, INVERT);
        check("invert changes", !same(&first));
        command(hwnd, INVERT);
        check("invert is a toggle", same(&first));
        command(hwnd, GRAY);
        set_scale(hwnd, 0.5, at);
        smooth(hwnd);
        let half = (((w as f64) / 2.0).round() as i32, ((h as f64) / 2.0).round() as i32);
        check("zoom 50%", size() == half);
        check("source stays full size", with(hwnd, |p| (p.source().w, p.source().h)) == Some((w, h)));
        let mut other = SIZE { cx: 7, cy: 7 };
        let asked = SendMessageW(hwnd, WM_GETDPISCALEDSIZE, 192, &mut other as *mut _ as isize);
        SetWindowPos(hwnd, null_mut(), at.0, at.1, w / 3, h / 3, SWP_NOZORDER | SWP_NOACTIVATE);
        check("another monitor keeps the size", asked == 1 && (other.cx, other.cy) == half && size() == half);
        command(hwnd, TOPMOST);
        let ex = || GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST;
        check("topmost off", ex() == 0);
        command(hwnd, TOPMOST);
        check("topmost on", ex() != 0);
        let glow = with(hwnd, |p| p.glow.clone()).unwrap_or_default();
        let visible = |n: usize| glow.iter().filter(|g| IsWindowVisible(**g) != 0).count() == n;
        check("glow shown", visible(4));
        check("glow is behind", glow.contains(&GetWindow(hwnd, GW_HWNDNEXT)));
        with(hwnd, |p| p.shadow = false);
        sync_glow(hwnd);
        check("glow off", visible(0));
        if let Some(m) = build_menu(hwnd) {
            check("menu items", GetMenuItemCount(m) == 8 + plugin::active().len() as i32);
            DestroyMenu(m);
        }
        let again = |px: &[u32]| {
            let mut d = Dib::new(w, h)?;
            d.pixels_mut().copy_from_slice(px);
            from_clipboard(d, at)
        };
        ShowWindow(hwnd, SW_HIDE);
        check("same picture is not pinned twice", again(&first) == Some(hwnd) && all().len() == 1);
        check("same picture is pointed out", IsWindowVisible(hwnd) != 0 && with(hwnd, |p| p.flash) == Some(5));
        let mut other = first.clone();
        other[(w * h - 1) as usize] ^= 1;
        match again(&other) {
            Some(h2) => {
                check("different picture is pinned", h2 != hwnd);
                DestroyWindow(h2);
            }
            None => check("different picture is pinned", false),
        }
        command(hwnd, CLOSE);
        check("closed", IsWindow(hwnd) == 0 && glow.iter().all(|g| IsWindow(*g) == 0));
        match restore() {
            Some(h2) => {
                let r = window_rect(h2);
                check("restored state", (r.w(), r.h()) == half && with(h2, |p| p.gray) == Some(true));
                DestroyWindow(h2);
            }
            None => check("restore", false),
        }
        check("destroy is final", restore().is_none());
    }
    if bad.is_empty() {
        "pin menu: all checks ok".into()
    } else {
        format!("pin menu: FAILED {bad:?}")
    }
}
