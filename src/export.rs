//! Clipboard access and PNG saving.

use crate::gdi::{fill, rgb, Dib, Font};
use crate::lang::tr;
use crate::log;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::Mutex;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{GlobalFree, HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::Memory::*;

const CF_BITMAP: u32 = 2;
const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;

/// Remote desktop clipboard sync often holds the clipboard briefly, so retry.
unsafe fn open(owner: HWND) -> bool {
    for _ in 0..10 {
        if OpenClipboard(owner) != 0 {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    log::write("clipboard is held by another program");
    false
}

unsafe fn put(owner: HWND, format: u32, data: &[u8]) -> bool {
    let h = GlobalAlloc(GMEM_MOVEABLE, data.len());
    if h.is_null() {
        return false;
    }
    let p = GlobalLock(h) as *mut u8;
    if p.is_null() {
        GlobalFree(h);
        return false;
    }
    std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
    GlobalUnlock(h);
    if !open(owner) {
        GlobalFree(h);
        return false;
    }
    EmptyClipboard();
    let ok = !SetClipboardData(format, h as _).is_null();
    CloseClipboard();
    if !ok {
        GlobalFree(h);
    }
    ok
}

/// Packed 24-bit bottom-up DIB. No alpha byte, so no program can mistake the
/// image for a transparent one.
fn packed_dib(px: &[u32], w: usize, h: usize) -> Vec<u8> {
    let stride = (w * 3 + 3) & !3;
    let mut v = vec![0u8; 40 + stride * h];
    v[0..4].copy_from_slice(&40u32.to_le_bytes());
    v[4..8].copy_from_slice(&(w as i32).to_le_bytes());
    v[8..12].copy_from_slice(&(h as i32).to_le_bytes());
    v[12..14].copy_from_slice(&1u16.to_le_bytes());
    v[14..16].copy_from_slice(&24u16.to_le_bytes());
    v[20..24].copy_from_slice(&((stride * h) as u32).to_le_bytes());
    for (row, out) in px.chunks_exact(w).rev().zip(v[40..].chunks_exact_mut(stride)) {
        for (p, o) in row.iter().zip(out.chunks_exact_mut(3)) {
            o.copy_from_slice(&p.to_le_bytes()[..3]);
        }
    }
    v
}

pub fn copy_image(owner: HWND, img: &Dib) -> bool {
    let t = Instant::now();
    let data = packed_dib(img.pixels(), img.w as usize, img.h as usize);
    let ok = unsafe { put(owner, CF_DIB, &data) };
    log::write(&format!("copy {}x{} ok={ok} {:.1}ms", img.w, img.h, t.elapsed().as_secs_f64() * 1e3));
    ok
}

pub fn copy_text(owner: HWND, s: &str) -> bool {
    let bytes: Vec<u8> = s.encode_utf16().chain(Some(0)).flat_map(u16::to_le_bytes).collect();
    unsafe { put(owner, CF_UNICODETEXT, &bytes) }
}

pub fn paste_image(owner: HWND) -> Option<Dib> {
    unsafe {
        if IsClipboardFormatAvailable(CF_BITMAP) == 0 && IsClipboardFormatAvailable(CF_DIB) == 0 {
            return None;
        }
        if !open(owner) {
            return None;
        }
        let img = load_bitmap(GetClipboardData(CF_BITMAP) as HBITMAP);
        CloseClipboard();
        img
    }
}

/// The text on the clipboard, without blank lines around it.
pub fn paste_text(owner: HWND) -> Option<String> {
    unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT) == 0 || !open(owner) {
            return None;
        }
        let h = GetClipboardData(CF_UNICODETEXT);
        let mut s = None;
        if !h.is_null() {
            let p = GlobalLock(h) as *const u16;
            if !p.is_null() {
                let all = std::slice::from_raw_parts(p, GlobalSize(h) / 2);
                let end = all.iter().take(MAX_TEXT + 1).position(|c| *c == 0).unwrap_or(all.len().min(MAX_TEXT));
                s = Some(String::from_utf16_lossy(&all[..end]));
                GlobalUnlock(h);
            }
        }
        CloseClipboard();
        s.as_deref().and_then(tidy)
    }
}

/// More than this cannot be read in a pin anyway.
const MAX_TEXT: usize = 20_000;

/// Keeps the indentation of the first line. None if nothing is visible.
fn tidy(s: &str) -> Option<String> {
    let s = s.trim_end();
    let first = s.find(|c: char| !c.is_whitespace())?;
    let start = s[..first].rfind('\n').map_or(0, |n| n + 1);
    Some(s[start..].to_string())
}

/// Text as a picture, like a note: dark on white, long lines wrapped.
pub fn text_picture(s: &str, scale: f32) -> Option<Dib> {
    let px = |v: f32| (v * scale).round() as i32;
    let (font, pad) = (Font::smooth(px(15.0)), px(12.0));
    let mut w: Vec<u16> = s.encode_utf16().collect();
    let flags = DT_NOPREFIX | DT_EXPANDTABS | DT_WORDBREAK | DT_EDITCONTROL;
    unsafe {
        let mut r = RECT { left: 0, top: 0, right: px(720.0), bottom: 0 };
        let dc = CreateCompatibleDC(null_mut());
        let old = SelectObject(dc, font.0);
        DrawTextW(dc, w.as_mut_ptr(), w.len() as i32, &mut r, flags | DT_CALCRECT);
        SelectObject(dc, old);
        DeleteDC(dc);
        let d = Dib::new(r.right + 2 * pad, r.bottom.min(px(4000.0)) + 2 * pad)?;
        fill(d.dc, &d.bounds(), 0xFFFFFF);
        let old = SelectObject(d.dc, font.0);
        SetBkMode(d.dc, TRANSPARENT as _);
        SetTextColor(d.dc, rgb(0x1C1C1E));
        let mut r = RECT { left: pad, top: pad, right: d.w - pad, bottom: d.h - pad };
        DrawTextW(d.dc, w.as_mut_ptr(), w.len() as i32, &mut r, flags);
        SelectObject(d.dc, old);
        Some(d)
    }
}

unsafe fn load_bitmap(h: HBITMAP) -> Option<Dib> {
    if h.is_null() {
        return None;
    }
    let mut b: BITMAP = std::mem::zeroed();
    if GetObjectW(h, std::mem::size_of::<BITMAP>() as i32, &mut b as *mut _ as _) == 0 {
        return None;
    }
    let d = Dib::new(b.bmWidth, b.bmHeight)?;
    let src = CreateCompatibleDC(null_mut());
    let old = SelectObject(src, h);
    let ok = BitBlt(d.dc, 0, 0, d.w, d.h, src, 0, 0, SRCCOPY);
    SelectObject(src, old);
    DeleteDC(src);
    (ok != 0).then_some(d)
}

/// `dyn`, so that the program holds the encoder only once.
pub fn encode_png(out: &mut dyn Write, px: &[u32], w: u32, h: u32) -> Result<(), png::EncodingError> {
    let mut data = vec![0u8; px.len() * 3];
    for (o, p) in data.chunks_exact_mut(3).zip(px) {
        o.copy_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, *p as u8]);
    }
    let mut e = png::Encoder::new(out, w, h);
    e.set_color(png::ColorType::Rgb);
    e.set_depth(png::BitDepth::Eight);
    e.set_compression(png::Compression::Fast);
    let mut w = e.write_header()?;
    w.write_image_data(&data)?;
    w.finish()
}

/// File name stem from the current time.
pub fn stamp() -> String {
    let t = log::now();
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}-{:03}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    )
}

fn write_png(dir: &Path, px: &[u32], w: u32, h: u32) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let base = stamp();
    for n in 0..100 {
        let name = if n == 0 { format!("{base}.png") } else { format!("{base}-{n}.png") };
        let path = dir.join(name);
        // create_new: never overwrite an existing screenshot
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(f) => {
                let mut b = BufWriter::new(f);
                encode_png(&mut b, px, w, h).map_err(|e| e.to_string())?;
                b.flush().map_err(|e| e.to_string())?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err(tr("找不到可用的文件名。", "No free file name was found.").into())
}

static PENDING: Mutex<Vec<JoinHandle<()>>> = Mutex::new(Vec::new());

/// Encodes and writes on a worker thread so the UI never waits; `done` runs there.
pub fn save(img: &Dib, dir: PathBuf, done: impl FnOnce(Result<PathBuf, String>) + Send + 'static) {
    spawn(img, move |px, w, h| write_png(&dir, px, w, h), done);
}

/// Saves to a path the user picked, replacing the file if it exists.
pub fn save_as(img: &Dib, path: PathBuf, done: impl FnOnce(Result<PathBuf, String>) + Send + 'static) {
    let write = move |px: &[u32], w, h| {
        let mut b = BufWriter::new(std::fs::File::create(&path).map_err(|e| e.to_string())?);
        encode_png(&mut b, px, w, h).map_err(|e| e.to_string())?;
        b.flush().map_err(|e| e.to_string())?;
        Ok(path)
    };
    spawn(img, write, done);
}

fn spawn(
    img: &Dib,
    write: impl FnOnce(&[u32], u32, u32) -> Result<PathBuf, String> + Send + 'static,
    done: impl FnOnce(Result<PathBuf, String>) + Send + 'static,
) {
    let (px, w, h) = (img.pixels().to_vec(), img.w as u32, img.h as u32);
    let job = std::thread::spawn(move || {
        let t = Instant::now();
        let r = write(&px, w, h);
        log::write(&format!("save {w}x{h} {r:?} {:.1}ms", t.elapsed().as_secs_f64() * 1e3));
        done(r);
    });
    if let Ok(mut p) = PENDING.lock() {
        p.retain(|j| !j.is_finished());
        p.push(job);
    }
}

/// Called on exit so a save in progress is not cut off.
pub fn wait_for_saves() {
    let jobs = PENDING.lock().map(|mut p| std::mem::take(&mut *p)).unwrap_or_default();
    for j in jobs {
        let _ = j.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dib_is_bottom_up_bgr_with_padding() {
        let v = packed_dib(&[0x112233, 0x445566, 0x778899, 0xAABBCC], 2, 2);
        assert_eq!(v.len(), 40 + 16);
        assert_eq!(&v[40..46], &[0x99, 0x88, 0x77, 0xCC, 0xBB, 0xAA]);
        assert_eq!(&v[48..54], &[0x33, 0x22, 0x11, 0x66, 0x55, 0x44]);
    }

    #[test]
    fn text_becomes_a_picture() {
        assert_eq!(tidy("\r\n  \r\n    a\r\n  b \r\n\r\n").as_deref(), Some("    a\r\n  b"));
        assert_eq!((tidy(" \r\n\t"), tidy("")), (None, None));
        let size = |s: &str| text_picture(s, 1.0).map(|d| (d.w, d.h)).unwrap();
        let (one, two) = (size("abc"), size("abc\r\nabc"));
        assert!(one.0 == two.0 && one.1 < two.1);
        let long = size(&"x".repeat(5000));
        assert!(long.0 <= 744 && long.1 > 10 * one.1, "{long:?}");
        assert!(size(&"a\n".repeat(10_000)).1 <= 4024);
        let d = text_picture("&a 中文", 1.0).unwrap();
        assert!(d.pixels().iter().any(|p| p & 0xFF_FFFF == 0x1C1C1E));
    }

    #[test]
    fn png_round_trip() {
        let mut out = Vec::new();
        encode_png(&mut out, &[0xFF112233, 0x00445566], 2, 1).unwrap();
        let mut r = png::Decoder::new(&out[..]).read_info().unwrap();
        let mut buf = vec![0; r.output_buffer_size()];
        r.next_frame(&mut buf).unwrap();
        assert_eq!(buf, [0x11, 0x22, 0x33, 0x44, 0x55, 0x66]);
    }
}
