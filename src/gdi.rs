//! Thin safe-ish wrappers around the GDI objects the app uses.

use std::cell::OnceCell;
use crate::geom::R;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub fn rect(r: &R) -> RECT {
    RECT { left: r.l, top: r.t, right: r.r, bottom: r.b }
}

pub fn from_rect(r: &RECT) -> R {
    R::new(r.left, r.top, r.right, r.bottom)
}

/// COLORREF from 0xRRGGBB.
pub fn rgb(c: u32) -> u32 {
    (c & 0xFF) << 16 | (c & 0xFF00) | (c >> 16 & 0xFF)
}

/// A top-down 32-bit bitmap with its own memory DC. Pixels are 0x??RRGGBB.
pub struct Dib {
    pub dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    pub w: i32,
    pub h: i32,
    /// Coordinates of the top left pixel, for a copy of part of a larger picture.
    org: (i32, i32),
    small: OnceCell<Vec<u32>>,
}

/// Width and height of the squares averaged by `Dib::small`.
pub const CELL: i32 = 8;

impl Dib {
    pub fn new(w: i32, h: i32) -> Option<Dib> {
        if w <= 0 || h <= 0 {
            return None;
        }
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() {
                return None;
            }
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = w;
            bi.bmiHeader.biHeight = -h;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB;
            let mut bits = null_mut();
            let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bmp.is_null() || bits.is_null() {
                DeleteDC(dc);
                return None;
            }
            let old = SelectObject(dc, bmp);
            Some(Dib { dc, bmp, old, bits: bits as *mut u32, w, h, org: (0, 0), small: OnceCell::new() })
        }
    }

    /// A bitmap for the part `r` of a larger picture. Drawing, copying and
    /// `index` all keep using the coordinates of that picture.
    pub fn part(r: &R) -> Option<Dib> {
        let mut d = Dib::new(r.w(), r.h())?;
        d.org = (r.l, r.t);
        unsafe {
            SetWindowOrgEx(d.dc, r.l, r.t, null_mut());
        }
        Some(d)
    }

    /// Where a pixel is in `pixels()`. It must lie within `bounds()`.
    pub fn index(&self, x: i32, y: i32) -> usize {
        (y - self.org.1) as usize * self.w as usize + (x - self.org.0) as usize
    }

    pub fn bounds(&self) -> R {
        R::new(0, 0, self.w, self.h).offset(self.org.0, self.org.1)
    }

    pub fn pixels(&self) -> &[u32] {
        unsafe {
            GdiFlush();
            std::slice::from_raw_parts(self.bits, self.w as usize * self.h as usize)
        }
    }

    pub fn pixels_mut(&mut self) -> &mut [u32] {
        self.small.take();
        unsafe {
            GdiFlush();
            std::slice::from_raw_parts_mut(self.bits, self.w as usize * self.h as usize)
        }
    }

    pub fn get(&self, x: i32, y: i32) -> Option<u32> {
        self.bounds().contains((x, y)).then(|| self.pixels()[self.index(x, y)] & 0xFF_FFFF)
    }

    /// The picture at an eighth of its size, every pixel the average of a
    /// square. Made once, so only for pictures that no longer change.
    pub fn small(&self) -> (&[u32], i32) {
        let cells = self.small.get_or_init(|| {
            let mut out = Vec::with_capacity((self.w as usize / 8 + 1) * (self.h as usize / 8 + 1));
            for rows in self.pixels().chunks((self.w * CELL) as usize) {
                let mut sums = vec![[0u32; 4]; (self.w as usize).div_ceil(CELL as usize)];
                for row in rows.chunks_exact(self.w as usize) {
                    for (s, px) in sums.iter_mut().zip(row.chunks(CELL as usize)) {
                        for p in px {
                            s[0] += p >> 16 & 0xFF;
                            s[1] += p >> 8 & 0xFF;
                            s[2] += p & 0xFF;
                        }
                        s[3] += px.len() as u32;
                    }
                }
                out.extend(sums.iter().map(|s| (s[0] / s[3]) << 16 | (s[1] / s[3]) << 8 | s[2] / s[3]));
            }
            out
        });
        (cells, (self.w + CELL - 1) / CELL)
    }

    pub fn crop(&self, r: &R) -> Option<Dib> {
        let r = r.intersect(&self.bounds());
        let d = Dib::new(r.w(), r.h())?;
        unsafe {
            BitBlt(d.dc, 0, 0, d.w, d.h, self.dc, r.l, r.t, SRCCOPY);
        }
        Some(d)
    }

    /// Paints this image at half brightness, through a small `tile` so that no
    /// second copy of the screen is needed. Tiles that are clipped cost nothing.
    pub unsafe fn blit_dimmed(&self, dc: HDC, tile: &mut Dib) {
        let src = self.pixels();
        let (w, tw) = (self.w as usize, tile.w as usize);
        for y in (0..self.h).step_by(tile.h as usize) {
            if RectVisible(dc, &rect(&R::new(0, y, self.w, y + tile.h))) == 0 {
                continue;
            }
            for x in (0..self.w).step_by(tw) {
                let r = R::new(x, y, (x + tile.w).min(self.w), (y + tile.h).min(self.h));
                if RectVisible(dc, &rect(&r)) == 0 {
                    continue;
                }
                let n = r.w() as usize;
                for (i, out) in tile.pixels_mut().chunks_exact_mut(tw).take(r.h() as usize).enumerate() {
                    let at = (y as usize + i) * w + x as usize;
                    for (o, p) in out.iter_mut().zip(&src[at..at + n]) {
                        *o = (p & 0xFE_FEFE) >> 1;
                    }
                }
                blit(dc, &r, tile, 0, 0);
            }
        }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            DeleteObject(self.bmp);
            DeleteDC(self.dc);
        }
    }
}

pub fn virtual_screen() -> R {
    unsafe {
        let (x, y) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
        R::new(x, y, x + GetSystemMetrics(SM_CXVIRTUALSCREEN), y + GetSystemMetrics(SM_CYVIRTUALSCREEN))
    }
}

/// Copies the whole virtual desktop. Fails while the session is locked or
/// disconnected, because there is no desktop to read then.
pub fn capture() -> Option<(Dib, R)> {
    let v = virtual_screen();
    let d = Dib::new(v.w(), v.h())?;
    unsafe {
        let s = GetDC(null_mut());
        if s.is_null() {
            return None;
        }
        let ok = BitBlt(d.dc, 0, 0, d.w, d.h, s, v.l, v.t, SRCCOPY);
        ReleaseDC(null_mut(), s);
        (ok != 0).then_some((d, v))
    }
}

pub fn monitors() -> Vec<R> {
    unsafe extern "system" fn add(_: HMONITOR, _: HDC, r: *mut RECT, out: isize) -> i32 {
        (*(out as *mut Vec<R>)).push(from_rect(&*r));
        1
    }
    let mut v: Vec<R> = Vec::new();
    unsafe {
        EnumDisplayMonitors(null_mut(), null(), Some(add), &mut v as *mut _ as isize);
    }
    v
}

pub fn cursor() -> (i32, i32) {
    let mut p = POINT { x: 0, y: 0 };
    unsafe {
        GetCursorPos(&mut p);
    }
    (p.x, p.y)
}

pub fn scale_at(p: (i32, i32)) -> f32 {
    unsafe {
        let m = MonitorFromPoint(POINT { x: p.0, y: p.1 }, MONITOR_DEFAULTTONEAREST);
        let (mut x, mut y) = (96, 96);
        GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        x.max(96) as f32 / 96.0
    }
}

pub struct Font(pub HFONT);

impl Font {
    pub fn new(px: i32) -> Font {
        Font::with_quality(px, CLEARTYPE_QUALITY)
    }

    /// Gray anti-aliasing, without color fringes, for text inside pictures.
    pub fn smooth(px: i32) -> Font {
        Font::with_quality(px, ANTIALIASED_QUALITY)
    }

    fn with_quality(px: i32, quality: FONT_QUALITY) -> Font {
        let name = wide("Microsoft YaHei UI");
        Font(unsafe { CreateFontW(-px, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, quality as _, 0, name.as_ptr()) })
    }
}

impl Drop for Font {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.0);
        }
    }
}

pub unsafe fn fill(dc: HDC, r: &R, color: u32) {
    SetDCBrushColor(dc, rgb(color));
    FillRect(dc, &rect(r), GetStockObject(DC_BRUSH) as HBRUSH);
}

pub unsafe fn blit(dc: HDC, r: &R, src: &Dib, sx: i32, sy: i32) {
    BitBlt(dc, r.l, r.t, r.w(), r.h(), src.dc, sx, sy, SRCCOPY);
}

pub unsafe fn exclude(dc: HDC, r: &R) {
    ExcludeClipRect(dc, r.l, r.t, r.r, r.b);
}

pub unsafe fn text(dc: HDC, font: &Font, r: &R, s: &str, color: u32) {
    let w: Vec<u16> = s.encode_utf16().collect();
    if w.is_empty() {
        return; // DrawTextW reads the pointer even for length 0
    }
    let old = SelectObject(dc, font.0);
    SetBkMode(dc, TRANSPARENT as _);
    SetTextColor(dc, rgb(color));
    let mut rc = rect(r);
    DrawTextW(dc, w.as_ptr(), w.len() as i32, &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
    SelectObject(dc, old);
}

/// Several lines of text starting at `at`.
pub unsafe fn text_block(dc: HDC, font: &Font, at: (i32, i32), s: &str, color: u32) {
    let w: Vec<u16> = s.encode_utf16().collect();
    if w.is_empty() {
        return; // DrawTextW reads the pointer even for length 0
    }
    let old = SelectObject(dc, font.0);
    SetBkMode(dc, TRANSPARENT as _);
    SetTextColor(dc, rgb(color));
    let mut rc = RECT { left: at.0, top: at.1, right: at.0, bottom: at.1 };
    DrawTextW(dc, w.as_ptr(), w.len() as i32, &mut rc, DT_NOCLIP | DT_NOPREFIX);
    SelectObject(dc, old);
}

pub fn measure(font: &Font, s: &str) -> (i32, i32) {
    let w: Vec<u16> = s.encode_utf16().collect();
    if w.is_empty() {
        return (0, 0); // DrawTextW reads the pointer even for length 0
    }
    let mut rc = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    unsafe {
        let dc = CreateCompatibleDC(null_mut());
        let old = SelectObject(dc, font.0);
        DrawTextW(dc, w.as_ptr(), w.len() as i32, &mut rc, DT_CALCRECT | DT_NOPREFIX);
        SelectObject(dc, old);
        DeleteDC(dc);
    }
    (rc.right, rc.bottom)
}
