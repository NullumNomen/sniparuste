//! `--selftest <dir>`: runs the real drawing and window code on a synthetic 4K
//! screen, writing timings and pictures. Works without a connected display.

use crate::gdi::*;
use crate::geom::R;
use crate::overlay::Overlay;
use crate::toolbar::{Brush, Btn, Tool};
use crate::{export, pin};
use std::fmt::Write;
use std::path::Path;
use std::time::Instant;
use windows_sys::Win32::Graphics::Gdi::{GdiFlush, IntersectClipRect, RestoreDC, SaveDC};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS, GR_USEROBJECTS};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const W: i32 = 3840;
const H: i32 = 2160;

fn fake_screen() -> Dib {
    let mut d = Dib::new(W, H).expect("4K bitmap");
    for (i, p) in d.pixels_mut().iter_mut().enumerate() {
        let (x, y) = (i as u32 % W as u32, i as u32 / W as u32);
        let tile = (x / 120 + y / 120) % 2 * 24 + (x / 3 ^ y / 3) % 5 * 8;
        *p = (90 + tile + x * 90 / W as u32) << 16 | (120 + tile + y * 80 / H as u32) << 8 | (150 + tile);
    }
    d
}

fn ms(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1e3
}

fn handles() -> (u32, u32) {
    unsafe {
        let p = GetCurrentProcess();
        (GetGuiResources(p, GR_GDIOBJECTS), GetGuiResources(p, GR_USEROBJECTS))
    }
}

fn picture(dir: &Path, name: &str, d: &Dib) {
    let f = std::fs::File::create(dir.join(name)).expect("create png");
    export::encode_png(&mut std::io::BufWriter::new(f), d.pixels(), d.w as u32, d.h as u32).expect("encode png");
}

/// Covers two pins with a foreign topmost window, then raises them again.
unsafe fn stacking() -> String {
    unsafe fn above(a: *mut core::ffi::c_void, b: *mut core::ffi::c_void) -> bool {
        let mut h = GetWindow(a, GW_HWNDNEXT);
        while !h.is_null() && h != b {
            h = GetWindow(h, GW_HWNDNEXT);
        }
        h == b
    }
    let small = || Dib::new(80, 80).expect("small");
    let low = pin::create(small(), 0, 0).expect("pin");
    let high = pin::create(small(), 20, 20).expect("pin");
    let (n, z) = (std::ptr::null(), std::ptr::null_mut());
    let other = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        wide("STATIC").as_ptr(), n, WS_POPUP, 0, 0, 80, 80, z, z, z, std::ptr::null(),
    );
    SetWindowPos(other, HWND_TOPMOST, 0, 0, 80, 80, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    let covered = above(other, high);
    pin::raise_all();
    let r = format!(
        "stacking: covered first={covered}, raised={}, order kept={}",
        above(low, other),
        above(high, low)
    );
    for h in [other, high, low] {
        DestroyWindow(h);
    }
    r
}

pub fn run(dir: &str) {
    let dir = Path::new(dir);
    let mut out = String::new();
    let mon = [R::new(0, 0, W, H)];

    let t = Instant::now();
    let live = capture();
    let _ = writeln!(out, "real capture: ok={} {:?} {:.1}ms", live.is_some(), live.as_ref().map(|c| c.1), ms(t));
    if let Some((d, _)) = &live {
        let _ = writeln!(out, "{}", crate::overlay::edges_of(d));
    }
    drop(live);

    let (big, small) = crate::app::window_icons();
    let ok = ![big, small, crate::app::tray_icon()].iter().any(|i| i.is_null());
    let _ = writeln!(out, "icons embedded: {ok}");

    let canvas = Dib::new(W, H).expect("canvas");
    for dim in [true, false] {
        let shot = fake_screen();
        let t = Instant::now();
        let mut o = Overlay::new(shot, (0, 0), dim, &mon, (500, 400), 1.5).expect("overlay");
        let prep = ms(t);
        let t = Instant::now();
        unsafe {
            o.paint(canvas.dc);
            GdiFlush();
        }
        let _ = writeln!(out, "4K overlay dim={dim}: prepare {prep:.1}ms, first full paint {:.1}ms", ms(t));

        o.mouse_down((600, 500));
        let (mut total, mut max) = (0f64, 0f64);
        for i in 1..=200 {
            let p = (600 + i * 12, 500 + i * 6);
            let t = Instant::now();
            o.mouse_move(p);
            unsafe {
                // Clip to a typical changed area; region clipping itself needs a window.
                let s = SaveDC(canvas.dc);
                IntersectClipRect(canvas.dc, p.0 - 40, p.1 - 40, p.0 + 300, p.1 + 300);
                o.paint(canvas.dc);
                GdiFlush();
                RestoreDC(canvas.dc, s);
            }
            let e = ms(t);
            total += e;
            max = max.max(e);
        }
        let _ = writeln!(out, "  drag step: avg {:.2}ms, max {max:.2}ms", total / 200.0);
        unsafe {
            o.paint(canvas.dc);
        }
        picture(dir, &format!("drag-dim-{dim}.png"), &canvas);
        o.mouse_up((3000, 1700));
        unsafe {
            o.paint(canvas.dc);
        }
        picture(dir, &format!("selected-dim-{dim}.png"), &canvas);
        let _ = writeln!(out, "  {}", crate::overlay::exercise(&mut o));
        unsafe {
            o.paint(canvas.dc);
        }
        picture(dir, &format!("annotated-dim-{dim}.png"), &canvas);
        if dim {
            for tool in [Tool::Pen, Tool::Mosaic] {
                let _ = writeln!(out, "  {}", crate::overlay::scribble(&mut o, tool));
            }
            o.press(Btn::Brush(Brush::Smudge));
            let _ = writeln!(out, "  {}", crate::overlay::scribble(&mut o, Tool::Mosaic));
            o.press(Btn::Brush(Brush::Blocks));
            let _ = writeln!(out, "  {}", crate::overlay::reshape(&mut o));
        }
    }

    let line = crate::overlay::hover(fake_screen(), &mon, &canvas).expect("hover");
    let _ = writeln!(out, "{line}");
    picture(dir, "hover.png", &canvas);

    let shot = fake_screen();
    let mut times = Vec::new();
    for _ in 0..10 {
        let t = Instant::now();
        let h = pin::create(shot.crop(&shot.bounds()).expect("crop"), 0, 0).expect("pin window");
        times.push(ms(t));
        unsafe {
            DestroyWindow(h);
        }
    }
    let _ = writeln!(out, "4K pin, crop to painted: {times:.1?} ms");

    let _ = writeln!(out, "{}", unsafe { stacking() });

    let small = shot.crop(&R::new(300, 300, 700, 540)).expect("crop");
    let _ = writeln!(out, "{}", pin::exercise(small, (300, 300)));
    if let Some(h) = pin::create(shot.crop(&R::new(300, 300, 700, 540)).expect("crop"), 300, 300) {
        std::thread::sleep(std::time::Duration::from_millis(150)); // let the desktop compose it
        if let Some((d, v)) = capture() {
            if let Some(c) = d.crop(&R::new(260, 260, 740, 580).offset(-v.l, -v.t)) {
                picture(dir, "pin.png", &c);
            }
        }
        unsafe {
            DestroyWindow(h);
        }
    }

    let before = handles();
    for _ in 0..200 {
        let h = pin::create(shot.crop(&R::new(10, 10, 210, 210)).expect("crop"), 0, 0).expect("pin window");
        unsafe {
            DestroyWindow(h);
        }
        let small = Dib::new(64, 64).expect("small");
        drop(Overlay::new(small, (0, 0), true, &mon, (5, 5), 1.0).expect("overlay"));
    }
    let _ = writeln!(out, "handles (gdi, user) before/after 200 cycles: {before:?} / {:?}", handles());

    let t = Instant::now();
    let _ = export::encode_png(&mut std::io::sink(), shot.pixels(), W as u32, H as u32);
    let _ = writeln!(out, "4K PNG encode (worker thread in the app): {:.1}ms", ms(t));
    std::fs::write(dir.join("selftest.txt"), out).expect("write report");
}
