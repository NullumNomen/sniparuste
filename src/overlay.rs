//! The full-screen selection window.
//!
//! Everything is painted front to back, excluding each finished part from the
//! clip region. No pixel is drawn twice, so there is no flicker and no need for
//! a back buffer; only regions that really changed are invalidated.

use crate::gdi::*;
use crate::annot::{mix, Kind, Shape, Trail};
use crate::geom::*;
use crate::lang::tr;
use crate::toolbar::{self, Action, Brush, Btn, Layout, State, Style, Tool, ACCENT, INK, PANEL, TOOLS};
use crate::snap::{self, Edges};
use crate::{app, export, log, pin, plugin};
use std::cell::Cell;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::time::Instant;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmFlush;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;
use windows_sys::Win32::UI::Input::Ime::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// Spare room around the selection in the annotated copy, in pixels.
const MARGIN: i32 = 64;
const COLS: i32 = 17;
const ROWS: i32 = 11;
/// The search for boxes in the picture is done.
const WM_EDGES: u32 = WM_APP + 1;

/// Whether the overlay is on screen, readable from any thread.
pub static OPEN: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Idle,
    /// Button is down, but the mouse has not moved far enough to be a drag.
    Pressed((i32, i32)),
    Dragging((i32, i32)),
    Selected,
    Moving((i32, i32), R),
    Resizing(u8, R),
    Drawing,
}

/// What is on screen, used to work out what must be repainted.
#[derive(Clone, Copy, Default)]
struct Scene {
    sel: Option<R>,
    handles: bool,
    mag: Option<R>,
    bar: Option<R>,
    label: Option<R>,
    tip: Option<R>,
}

pub struct Overlay {
    hwnd: HWND,
    origin: (i32, i32),
    shot: Dib,
    /// Darkens what is not selected.
    dim: bool,
    tile: Dib,
    monitors: Vec<R>,
    scale: f32,
    font: Font,
    mode: Mode,
    cursor: (i32, i32),
    scene: Scene,
    mag: Dib,
    bar: Dib,
    layout: Layout,
    hover: Option<Btn>,
    tip: Dib,
    tool: Option<Tool>,
    style: Style,
    /// The selected part of the screenshot, and a little more, with the
    /// annotations drawn in; made when first needed.
    work: Option<Dib>,
    shapes: Vec<Shape>,
    undone: Vec<Shape>,
    live: Option<Shape>,
    /// Shown beside the cursor until the mouse moves on.
    note: Option<String>,
    /// Wheel travel not yet turned into a step.
    wheel: i32,
    /// First half of a character typed as a UTF-16 surrogate pair.
    surrogate: Option<u16>,
    label: Dib,
    /// Offer windows and boxes under the cursor.
    snap: bool,
    /// Windows from front to back.
    windows: Vec<R>,
    edges: Option<Edges>,
    finding: Option<Receiver<Edges>>,
    /// Chosen with the wheel; kept until the cursor leaves it.
    locked: Option<R>,
    /// Started by the super key: letting go pins at once.
    quick: bool,
    /// Pins and copies as soon as something is selected.
    pin: bool,
    /// The pin being annotated and where it is in `shot`.
    edit: Option<(HWND, R)>,
    /// While annotating a pin, the only parts of the window that exist.
    shown: Vec<R>,
    /// Scratch bitmap for blending one round handle.
    knob: Dib,
    paints: u32,
    paint_total: f64,
    paint_max: f64,
    /// When the last paint ended, and the longest wait between two of them (ms).
    painted: Option<Instant>,
    gap_max: f64,
}

thread_local! {
    static CURRENT: Cell<HWND> = const { Cell::new(null_mut()) };
    /// Color and size carry over to the next screenshot.
    static STYLE: Cell<Style> = const { Cell::new(Style { color: toolbar::COLORS[0], size: toolbar::PRESETS[1], ellipse: false, brush: Brush::Blocks }) };
    static IME_ON: Cell<bool> = const { Cell::new(false) };
}

impl Overlay {
    pub fn new(shot: Dib, origin: (i32, i32), dim: bool, mons: &[R], cur: (i32, i32), scale: f32) -> Option<Overlay> {
        let px = |v: f32| (v * scale).round() as i32;
        let cell = px(8.0);
        let layout = toolbar::layout(None, scale, plugin::active().len());
        let style = STYLE.get();
        let state = State { tool: None, style, can_undo: false, can_redo: false };
        Some(Overlay {
            hwnd: null_mut(),
            origin,
            dim,
            tile: Dib::new(256, 64)?,
            monitors: mons.iter().map(|m| m.offset(-origin.0, -origin.1)).collect(),
            scale,
            font: Font::new(px(13.0)),
            mode: Mode::Idle,
            cursor: (cur.0 - origin.0, cur.1 - origin.1),
            scene: Scene::default(),
            mag: Dib::new(COLS * cell + 2, ROWS * cell + 2 + px(44.0))?,
            bar: toolbar::draw(&layout, &state, scale)?,
            layout,
            hover: None,
            tip: Dib::new(px(116.0), px(26.0))?,
            tool: None,
            style,
            work: None,
            shapes: Vec::new(),
            undone: Vec::new(),
            live: None,
            note: None,
            wheel: 0,
            surrogate: None,
            label: Dib::new(px(110.0), px(24.0))?,
            snap: false,
            windows: Vec::new(),
            edges: None,
            finding: None,
            locked: None,
            quick: false,
            pin: false,
            edit: None,
            shown: Vec::new(),
            knob: Dib::new(2 * (px(5.0) + 1), 2 * (px(5.0) + 1))?,
            shot,
            paints: 0,
            paint_total: 0.0,
            paint_max: 0.0,
            painted: None,
            gap_max: 0.0,
        })
    }

    fn px(&self, v: f32) -> i32 {
        ((v * self.scale).round() as i32).max(1)
    }

    fn monitor(&self, p: (i32, i32)) -> R {
        self.monitors.iter().copied().find(|m| m.contains(p)).unwrap_or(self.shot.bounds())
    }

    /// What a click at `p` could take, from the smallest box to the monitor.
    fn targets(&self, p: (i32, i32)) -> Vec<R> {
        let mon = self.monitor(p);
        let window = self.windows.iter().copied().find(|w| w.contains(p));
        let outer = window.unwrap_or(mon);
        let mut v = self.edges.as_ref().map_or(Vec::new(), |e| e.boxes(p, &outer));
        v.push(outer);
        if outer != mon {
            v.push(mon);
        }
        v
    }

    /// The area to highlight before anything is selected.
    fn target(&mut self) -> Option<R> {
        if !self.snap {
            return None;
        }
        self.locked = self.locked.filter(|r| r.contains(self.cursor));
        self.locked.or_else(|| self.targets(self.cursor).first().copied())
    }

    /// The wheel switches to the next larger or smaller area.
    fn step_target(&mut self, delta: i32) {
        self.wheel += delta;
        let steps = self.wheel / 120;
        self.wheel %= 120;
        if steps == 0 || !self.snap {
            return;
        }
        let v = self.targets(self.cursor);
        let now = self.scene.sel.and_then(|s| v.iter().position(|r| *r == s)).unwrap_or(0) as i32;
        let i = (now + steps).clamp(0, v.len() as i32 - 1) as usize;
        self.locked = (i > 0).then(|| v[i]);
        self.update(Mode::Idle, Some(v[i]));
    }

    /// `windows` in screen coordinates, front to back.
    pub fn offer(&mut self, windows: Vec<R>) {
        let all = self.shot.bounds();
        let local = windows.iter().map(|w| w.offset(-self.origin.0, -self.origin.1).intersect(&all));
        self.windows = local.filter(|w| !w.is_empty()).collect();
        self.snap = true;
    }

    /// Looks for boxes on another thread, which takes a few dozen milliseconds.
    fn find_edges(&mut self) {
        let gray = snap::brightness(self.shot.pixels());
        let (w, h, scale) = (self.shot.w as usize, self.shot.h as usize, self.scale);
        let (tx, rx) = channel();
        self.finding = Some(rx);
        let hwnd = self.hwnd as isize;
        std::thread::spawn(move || {
            let t = Instant::now();
            let e = Edges::find(&gray, w, h, scale);
            log::write(&format!("{} edges found in {:.1}ms", e.len(), t.elapsed().as_secs_f64() * 1e3));
            if tx.send(e).is_ok() {
                unsafe {
                    PostMessageW(hwnd as HWND, WM_EDGES, 0, 0);
                }
            }
        });
    }

    fn take_edges(&mut self) {
        if let Some(e) = self.finding.take().and_then(|r| r.try_recv().ok()) {
            self.edges = Some(e);
            if self.mode == Mode::Idle {
                let t = self.target();
                self.update(Mode::Idle, t);
            }
        }
    }

    unsafe fn draw_label(&self, sel: &R) {
        fill(self.label.dc, &self.label.bounds(), PANEL);
        text(self.label.dc, &self.font, &self.label.bounds(), &format!("{} × {}", sel.w(), sel.h()), INK);
    }

    unsafe fn draw_magnifier(&mut self) {
        let (cx, cy) = self.cursor;
        let cell = (self.mag.w - 2) / COLS;
        let (mw, stride) = (COLS * cell, self.mag.w as usize);
        fill(self.mag.dc, &self.mag.bounds(), PANEL);
        for row in 0..ROWS {
            for col in 0..COLS {
                let c = self.shot.get(cx - COLS / 2 + col, cy - ROWS / 2 + row).unwrap_or(0);
                let (x, y) = ((1 + col * cell) as usize, (1 + row * cell) as usize);
                let px = self.mag.pixels_mut();
                for line in y..y + cell as usize {
                    px[line * stride + x..][..cell as usize].fill(c);
                }
            }
        }
        let dc = self.mag.dc;
        let c = R::new(1 + COLS / 2 * cell, 1 + ROWS / 2 * cell, 1 + (COLS / 2 + 1) * cell, 1 + (ROWS / 2 + 1) * cell);
        for f in c.frame(1) {
            fill(dc, &f, 0xFFFFFF);
        }
        for f in c.inflate(1).frame(1) {
            fill(dc, &f, 0x000000);
        }
        for f in self.mag.bounds().inflate(-1).frame(1) {
            fill(dc, &f, ACCENT);
        }
        let top = 2 + ROWS * cell;
        let mid = (top + self.mag.h) / 2;
        let pos = format!("{}, {}", cx + self.origin.0, cy + self.origin.1);
        text(dc, &self.font, &R::new(1, top, 1 + mw, mid), &pos, INK);
        let color = self.shot.get(cx, cy).unwrap_or(0);
        text(dc, &self.font, &R::new(1, mid, 1 + mw, self.mag.h - 1), &format!("#{color:06X}  {}", tr("按 C 复制", "C: copy")), INK);
    }

    /// Applies a new selection/mode, redraws widgets and invalidates changes.
    fn update(&mut self, mode: Mode, sel: Option<R>) {
        self.mode = mode;
        let old = self.scene;
        let mon = self.monitor(self.cursor);
        let settled = matches!(mode, Mode::Selected | Mode::Drawing);
        let bar = sel.filter(|_| settled).map(|s| {
            let m = self.monitor((s.r - 1, s.b - 1));
            place_toolbar(&s, self.bar.w, self.bar.h, self.px(8.0), &m)
        });
        self.hover = bar.filter(|_| mode == Mode::Selected).and_then(|r| self.item_at(&r, self.cursor));
        let magnify = matches!(mode, Mode::Idle | Mode::Pressed(_) | Mode::Dragging(_) | Mode::Resizing(..));
        let gap = self.px(8.0);
        let new = Scene {
            sel,
            // On a very small selection the handles would hide the content.
            handles: self.edit.is_none() && !matches!(mode, Mode::Idle | Mode::Pressed(_)) && sel.is_some_and(|s| s.w().min(s.h()) >= 3 * self.knob.w),
            mag: magnify.then(|| place_magnifier(self.cursor, self.mag.w, self.mag.h, self.px(20.0), &mon)),
            bar,
            tip: bar.filter(|_| self.hover.is_some() || self.note.is_some()).map(|r| {
                let (w, h) = (self.tip.w, self.tip.h);
                if self.note.is_some() {
                    return place_magnifier(self.cursor, w, h, self.px(18.0), &mon);
                }
                let t = if r.b + gap / 2 + h <= mon.b { r.b + gap / 2 } else { r.t - gap / 2 - h };
                let l = self.cursor.0 - w / 2;
                R::new(l, t, l + w, t + h).shift_into(&mon)
            }),
            label: sel.filter(|_| self.edit.is_none()).map(|s| {
                let (w, h) = (self.label.w, self.label.h);
                let t = if s.t - gap - h >= 0 { s.t - gap - h } else { s.t + gap };
                R::new(s.l, t, s.l + w, t + h).shift_into(&self.shot.bounds())
            }),
        };
        unsafe {
            if new.mag.is_some() {
                self.draw_magnifier();
            }
            if let Some(s) = self.note.as_deref().or(self.hover.map(|b| match b {
                Btn::Act(Action::Pin) if self.edit.is_some() => tr("完成  空格", "Done  Space"),
                b => b.hint(),
            })) {
                fill(self.tip.dc, &self.tip.bounds(), 0x3A4049);
                text(self.tip.dc, &self.font, &self.tip.bounds(), s, INK);
            }
            if let Some(s) = sel.filter(|_| old.sel != sel) {
                self.draw_label(&s);
            }
        }
        self.scene = new;
        if self.work.is_some() && !self.covered() {
            self.work = None;
            if !self.shapes.is_empty() || self.live.is_some() {
                self.render(R::default());
            }
        }
        self.cut_out();
        self.invalidate(&old, &new);
    }

    /// Around a pin being annotated the real desktop stays visible and usable,
    /// so the window is reduced to the pin, the toolbar and its hint.
    fn cut_out(&mut self) {
        if self.edit.is_none() || self.hwnd.is_null() {
            return;
        }
        let sel = self.scene.sel.map(|s| s.inflate(self.px(2.0)));
        let parts: Vec<R> = [sel, self.scene.bar, self.scene.tip].into_iter().flatten().collect();
        if parts == self.shown {
            return;
        }
        unsafe {
            let all = CreateRectRgn(0, 0, 0, 0);
            for r in &parts {
                let one = CreateRectRgn(r.l, r.t, r.r, r.b);
                CombineRgn(all, all, one, RGN_OR);
                DeleteObject(one);
            }
            SetWindowRgn(self.hwnd, all, 0); // now owned by the window
        }
        self.shown = parts;
    }

    fn invalidate(&self, old: &Scene, new: &Scene) {
        if self.hwnd.is_null() {
            return; // a null window would invalidate the entire desktop
        }
        unsafe {
            let inv = |r: &R| {
                InvalidateRect(self.hwnd, &rect(r), 0);
            };
            if old.sel != new.sel || old.handles != new.handles {
                for s in [old.sel, new.sel].into_iter().flatten() {
                    s.bands(self.px(7.0)).iter().for_each(inv);
                }
                if (self.dim || self.work.is_some()) && old.sel != new.sel {
                    let a = old.sel.unwrap_or_default();
                    let b = new.sel.unwrap_or_default();
                    let ra = CreateRectRgn(a.l, a.t, a.r, a.b);
                    let rb = CreateRectRgn(b.l, b.t, b.r, b.b);
                    CombineRgn(ra, ra, rb, RGN_XOR);
                    InvalidateRgn(self.hwnd, ra, 0);
                    DeleteObject(ra);
                    DeleteObject(rb);
                }
                [old.label, new.label].iter().flatten().for_each(inv);
            }
            [old.mag, new.mag].iter().flatten().for_each(inv);
            [old.tip, new.tip].iter().flatten().for_each(inv);
            if old.bar != new.bar {
                [old.bar, new.bar].iter().flatten().for_each(inv);
            }
        }
    }

    pub unsafe fn paint(&mut self, dc: HDC) {
        let saved = SaveDC(dc);
        for (r, d) in [(self.scene.tip, &self.tip), (self.scene.mag, &self.mag), (self.scene.bar, &self.bar), (self.scene.label, &self.label)] {
            if let Some(r) = r {
                blit(dc, &r, d, 0, 0);
                exclude(dc, &r);
            }
        }
        if let Some(s) = self.scene.sel.filter(|_| self.scene.handles) {
            for h in s.handles(self.knob.w / 2) {
                if RectVisible(dc, &rect(&h)) != 0 {
                    self.draw_knob(&h);
                    blit(dc, &h, &self.knob, 0, 0);
                    exclude(dc, &h);
                }
            }
        }
        self.paint_base(dc);
        RestoreDC(dc, saved);
    }

    /// A round handle with a white ring, blended over what lies beneath it.
    unsafe fn draw_knob(&mut self, at: &R) {
        let dc = self.knob.dc;
        let saved = SaveDC(dc);
        SetViewportOrgEx(dc, -at.l, -at.t, null_mut());
        self.paint_base(dc);
        RestoreDC(dc, saved);
        let (w, half) = (self.knob.w, self.knob.w as f32 / 2.0);
        let outer = half - 1.0;
        let inner = outer - (1.5 * self.scale).max(1.0);
        let cover = |v: f32| ((v + 0.5).clamp(0.0, 1.0) * 255.0) as u32;
        for (i, p) in self.knob.pixels_mut().iter_mut().enumerate() {
            let x = (i as i32 % w) as f32 + 0.5 - half;
            let y = (i as i32 / w) as f32 + 0.5 - half;
            let d = x.hypot(y);
            *p = mix(*p, 0xFFFFFF, cover(outer - d));
            *p = mix(*p, ACCENT, cover(inner - d));
        }
    }

    /// Border, selected area and surroundings.
    unsafe fn paint_base(&mut self, dc: HDC) {
        if let Some(s) = self.scene.sel {
            let t = self.px(2.0);
            // At a screen edge the border moves inside so it stays visible.
            let inner = s.inflate(t).intersect(&self.shot.bounds()).inflate(-t);
            for f in inner.frame(t) {
                fill(dc, &f, ACCENT);
                exclude(dc, &f);
            }
            if self.dim || self.work.is_some() {
                blit(dc, &s, self.work.as_ref().unwrap_or(&self.shot), s.l, s.t);
                exclude(dc, &s);
            }
        }
        if self.dim {
            self.shot.blit_dimmed(dc, &mut self.tile);
        } else {
            blit(dc, &self.shot.bounds(), &self.shot, 0, 0);
        }
    }

    fn item_at(&self, bar: &R, p: (i32, i32)) -> Option<Btn> {
        let q = (p.0 - bar.l, p.1 - bar.t);
        self.layout.items.iter().find(|(r, _)| r.contains(q)).map(|i| i.1)
    }

    fn button_at(&self, p: (i32, i32)) -> Option<Btn> {
        self.item_at(&self.scene.bar?, p)
    }

    /// Redraws the toolbar after a tool, style or history change.
    fn refresh_bar(&mut self) {
        self.layout = toolbar::layout(self.tool, self.scale, plugin::active().len());
        let state = State {
            tool: self.tool,
            style: self.style,
            can_undo: !self.shapes.is_empty() || self.live.is_some(),
            can_redo: !self.undone.is_empty(),
        };
        if let Some(d) = toolbar::draw(&self.layout, &state, self.scale) {
            self.bar = d;
        }
        // Same place, new picture: the comparison in invalidate() misses that.
        self.invalidate_rect(self.scene.bar);
        self.update(self.mode, self.scene.sel);
    }

    fn invalidate_rect(&self, r: Option<R>) {
        if let Some(r) = r.filter(|_| !self.hwnd.is_null()) {
            unsafe {
                InvalidateRect(self.hwnd, &rect(&r), 0);
            }
        }
    }

    /// Whether the annotated copy holds everything that is selected.
    fn covered(&self) -> bool {
        matches!((&self.work, self.scene.sel), (Some(w), Some(s)) if w.bounds().intersect(&s) == s)
    }

    /// Rebuilds `area` of the annotated picture and shows it.
    fn redraw(&mut self, area: R) {
        let r = self.render(area);
        self.invalidate_rect(r);
    }

    /// Draws `area` of the annotated picture from the screenshot and the list
    /// of shapes. If the copy misses part of the selection, a new one is made
    /// and drawn completely, so old and new pixels never have to be joined.
    #[inline(never)]
    fn render(&mut self, area: R) -> Option<R> {
        let mut r = area;
        if !self.covered() {
            let s = self.scene.sel?;
            self.work = None; // freed first: never two at a time
            r = s.inflate(MARGIN).align(MARGIN).intersect(&self.shot.bounds());
            self.work = Dib::part(&r);
        }
        let work = self.work.as_mut()?;
        r = r.intersect(&work.bounds());
        if r.is_empty() {
            return None;
        }
        unsafe {
            blit(work.dc, &r, &self.shot, r.l, r.t);
        }
        for s in self.shapes.iter().chain(&self.live) {
            s.draw(work, &self.shot, &r);
        }
        if let Some(t) = self.live.as_ref().filter(|s| s.kind == Kind::Text) {
            unsafe {
                fill(work.dc, &t.caret(), t.color);
            }
        }
        Some(r)
    }

    /// The selected picture with its annotations.
    fn picture(&mut self, r: &R) -> Option<Dib> {
        if self.shapes.is_empty() {
            return self.shot.crop(r);
        }
        if !self.covered() {
            self.render(*r); // there was no memory for it before
        }
        self.work.as_ref().filter(|_| self.covered())?.crop(r)
    }

    /// Changes the shape in progress and redraws what that affects.
    fn edit_live(&mut self, f: impl FnOnce(&mut Shape)) {
        let Some(s) = &mut self.live else { return };
        let a = s.bounds();
        f(s);
        if s.kind == Kind::Text {
            s.remeasure();
        }
        s.extend(&self.shot);
        let b = s.bounds();
        self.redraw(R::new(a.l.min(b.l), a.t.min(b.t), a.r.max(b.r), a.b.max(b.b)));
    }

    pub fn is_typing(&self) -> bool {
        self.live.as_ref().is_some_and(|s| s.kind == Kind::Text)
    }

    fn size_for(&self, kind: Kind) -> f32 {
        let n = self.style.size as f32;
        self.scale
            * match kind {
                // Smaller blocks would leave text readable.
                Kind::Mosaic | Kind::Smear => (3.5 + 1.6 * n).max(8.0),
                // Meant for faces, so larger than the others from the start.
                Kind::Smudge => 16.0 + 2.2 * n,
                Kind::Text => 8.0 + 2.0 * n,
                Kind::Number => 7.0 + n,
                _ => n / 2.0,
            }
    }

    fn begin(&mut self, tool: Tool, p: (i32, i32)) {
        let kind = match tool {
            Tool::Shape if self.style.ellipse => Kind::Ellipse,
            Tool::Shape => Kind::Rect,
            Tool::Arrow => Kind::Arrow,
            Tool::Pen => Kind::Pen,
            Tool::Mosaic => match self.style.brush {
                Brush::Blocks => Kind::Smear,
                Brush::Smudge => Kind::Smudge,
                Brush::Area => Kind::Mosaic,
            },
            Tool::Text => Kind::Text,
            Tool::Number => Kind::Number,
        };
        let n = self.shapes.iter().filter(|s| s.kind == Kind::Number).count() + 1;
        let size = self.size_for(kind);
        let mut s = Shape {
            kind,
            color: self.style.color,
            size,
            pts: vec![p],
            text: if kind == Kind::Number { n.to_string() } else { String::new() },
            extent: (0, 0),
            trail: Trail::default(),
        };
        if kind == Kind::Text {
            s.remeasure();
            s.pts[0].1 -= s.extent.1 / 2; // the click marks the middle of the line
        }
        s.extend(&self.shot);
        let area = s.bounds();
        self.live = Some(s);
        self.redraw(area);
        if self.work.is_none() {
            self.live = None;
            log::write("annotation: out of memory");
            return;
        }
        match kind {
            Kind::Number => self.commit(),
            Kind::Text => self.refresh_bar(),
            _ => self.update(Mode::Drawing, self.scene.sel),
        }
    }

    /// Finishes the shape in progress, dropping it if there is nothing to see.
    pub fn commit(&mut self) {
        let Some(s) = self.live.take() else { return };
        let area = s.bounds();
        if !s.is_stray() {
            self.shapes.push(s);
            self.undone.clear();
        }
        self.redraw(area);
        self.refresh_bar();
    }

    fn undo(&mut self) {
        let Some(s) = self.live.take().or_else(|| self.shapes.pop()) else { return };
        let area = s.bounds();
        if !s.is_stray() {
            self.undone.push(s);
        }
        self.redraw(area);
        self.refresh_bar();
    }

    fn redo(&mut self) {
        let Some(s) = self.undone.pop() else { return };
        let area = s.bounds();
        self.shapes.push(s);
        self.redraw(area);
        self.refresh_bar();
    }

    /// One UTF-16 unit from the keyboard or the IME.
    pub fn type_unit(&mut self, unit: u16) {
        if !self.is_typing() {
            return;
        }
        let units: Vec<u16> = self.surrogate.take().into_iter().chain([unit]).collect();
        if (0xD800..0xDC00).contains(&unit) {
            self.surrogate = Some(unit);
            return;
        }
        let Some(c) = String::from_utf16(&units).ok().and_then(|s| s.chars().next()) else { return };
        self.edit_live(|s| match c {
            '\u{8}' => {
                s.text.pop();
            }
            '\r' => s.text.push('\n'),
            c if c.is_control() => {}
            c => s.text.push(c),
        });
    }

    fn set_style(&mut self, style: Style) {
        self.style = style;
        STYLE.set(style);
        if let Some(kind) = self.live.as_ref().map(|s| s.kind) {
            let size = self.size_for(kind);
            self.edit_live(|s| (s.color, s.size) = (style.color, size));
        }
        self.refresh_bar();
    }

    /// The wheel resizes the active tool, also in the middle of a stroke.
    pub fn scroll(&mut self, delta: i32) {
        if self.mode == Mode::Idle {
            return self.step_target(delta);
        }
        let Some(tool) = self.tool else { return };
        self.wheel += delta;
        let steps = self.wheel / 120;
        self.wheel %= 120;
        if steps == 0 {
            return;
        }
        let size = (self.style.size + steps).clamp(1, toolbar::MAX_SIZE);
        let name = match tool {
            Tool::Text => tr("字号", "Font size"),
            Tool::Number | Tool::Mosaic => tr("大小", "Size"),
            _ => tr("粗细", "Thickness"),
        };
        self.note = Some(format!("{name}  {size}"));
        self.set_style(Style { size, ..self.style });
    }

    pub fn press(&mut self, b: Btn) -> Option<Action> {
        let style = self.style;
        match b {
            Btn::Tool(t) => {
                self.commit();
                self.tool = if self.tool == Some(t) { None } else { Some(t) };
                self.refresh_bar();
            }
            Btn::Undo => self.undo(),
            Btn::Redo => self.redo(),
            Btn::Act(a) => return Some(a),
            Btn::Ellipse(ellipse) => self.set_style(Style { ellipse, ..style }),
            Btn::Brush(brush) => self.set_style(Style { brush, ..style }),
            Btn::Size(i) => self.set_style(Style { size: toolbar::PRESETS[i], ..style }),
            Btn::Color(color) => self.set_style(Style { color, ..style }),
        }
        None
    }

    /// Drops the active tool; false if there was none.
    fn leave_tool(&mut self) -> bool {
        self.commit();
        let had = self.tool.take().is_some();
        if had {
            self.refresh_bar();
        }
        had
    }

    fn touched(&self, p: (i32, i32)) -> u8 {
        match (self.scene.sel, self.edit) {
            (Some(s), Some(_)) => if s.contains(p) { INSIDE } else { 0 },
            (s, _) => s.map_or(0, |s| hit(&s, p, self.px(7.0))),
        }
    }

    pub fn mouse_down(&mut self, p: (i32, i32)) -> Option<Action> {
        self.cursor = p;
        if self.mode == Mode::Selected {
            if let Some(b) = self.button_at(p) {
                return self.press(b);
            }
            if self.scene.bar.is_some_and(|r| r.contains(p)) {
                return None;
            }
            if self.is_typing() {
                self.commit();
                return None;
            }
            let sel = self.scene.sel.unwrap_or_default();
            let part = self.touched(p);
            if let Some(t) = self.tool.filter(|_| part == INSIDE) {
                self.begin(t, p);
                return None;
            }
            if self.edit.is_some() {
                return None;
            }
            // Starting a new selection would throw the annotations away.
            if part == 0 && (self.tool.is_some() || !self.shapes.is_empty()) {
                return None;
            }
            match part {
                0 => self.update(Mode::Pressed(p), None),
                INSIDE => self.update(Mode::Moving(p, sel), Some(sel)),
                edges => self.update(Mode::Resizing(edges, sel), Some(sel)),
            }
        } else {
            self.update(Mode::Pressed(p), self.scene.sel);
        }
        None
    }

    pub fn mouse_move(&mut self, p: (i32, i32)) {
        if p == self.cursor {
            return;
        }
        self.cursor = p;
        if self.note.take().is_some() {
            self.update(self.mode, self.scene.sel);
        }
        let all = self.shot.bounds();
        match self.mode {
            Mode::Idle => {
                let t = self.target();
                self.update(Mode::Idle, t);
            }
            Mode::Pressed(a) => {
                if (p.0 - a.0).abs().max((p.1 - a.1).abs()) >= self.px(3.0) {
                    self.update(Mode::Dragging(a), Some(R::from_points(a, p)));
                }
            }
            Mode::Dragging(a) => self.update(self.mode, Some(R::from_points(a, p).intersect(&all))),
            Mode::Moving(a, o) => {
                self.update(self.mode, Some(o.offset(p.0 - a.0, p.1 - a.1).shift_into(&all)))
            }
            Mode::Resizing(e, o) => self.update(self.mode, Some(resize(&o, e, p, &all))),
            Mode::Drawing => {
                let s = self.scene.sel.unwrap_or(all);
                let q = (p.0.clamp(s.l, s.r - 1), p.1.clamp(s.t, s.b - 1));
                if let Some(l) = self.live.as_mut().filter(|l| l.is_stroke()) {
                    // Only the end of the stroke changes, however long it is.
                    if l.pts.last() != Some(&q) {
                        l.pts.push(q);
                        let (from, smudge) = (l.extend(&self.shot), l.kind == Kind::Smudge);
                        match &mut self.work {
                            // Always on top, so new dabs can go straight in.
                            Some(work) if smudge => {
                                let area = l.paint_from(from, work);
                                self.invalidate_rect(Some(area).filter(|r| !r.is_empty()));
                            }
                            _ => {
                                let area = l.tail();
                                self.redraw(area);
                            }
                        }
                    }
                } else {
                    self.edit_live(|l| {
                        l.pts.truncate(1);
                        l.pts.push(q);
                    });
                }
            }
            Mode::Selected => {
                if self.scene.bar.map(|r| self.item_at(&r, p)) != Some(self.hover) {
                    self.update(self.mode, self.scene.sel);
                }
            }
        }
    }

    pub fn mouse_up(&mut self, p: (i32, i32)) {
        self.mouse_move(p);
        match self.mode {
            // A click takes what is highlighted, or else the whole monitor.
            Mode::Pressed(_) => {
                let t = self.scene.sel.or_else(|| self.target()).unwrap_or(self.monitor(p));
                self.locked = None;
                self.update(Mode::Selected, Some(t));
            }
            Mode::Drawing => {
                self.mode = Mode::Selected;
                self.commit();
            }
            Mode::Dragging(_) | Mode::Moving(..) | Mode::Resizing(..) => {
                self.update(Mode::Selected, self.scene.sel)
            }
            _ => {}
        }
    }

    fn nudge(&mut self, dx: i32, dy: i32, grow: bool) {
        let (Mode::Selected, Some(s), None) = (self.mode, self.scene.sel, self.edit) else { return };
        let all = self.shot.bounds();
        let n = if grow {
            resize(&s, RIGHT | BOTTOM, ((s.r + dx).max(s.l + 1), (s.b + dy).max(s.t + 1)), &all)
        } else {
            s.offset(dx, dy).shift_into(&all)
        };
        self.update(Mode::Selected, Some(n));
    }

    fn cursor_shape(&self) -> *const u16 {
        if self.mode != Mode::Selected {
            return match self.mode {
                Mode::Moving(..) => IDC_SIZEALL,
                _ => IDC_CROSS,
            };
        }
        if self.button_at(self.cursor).is_some() {
            return IDC_HAND;
        }
        let idle = self.tool.is_none() && self.shapes.is_empty();
        match self.touched(self.cursor) {
            0 => if idle && self.edit.is_none() { IDC_CROSS } else { IDC_ARROW },
            INSIDE if self.tool == Some(Tool::Text) => IDC_IBEAM,
            INSIDE if self.tool.is_some() => IDC_CROSS,
            INSIDE => if self.edit.is_some() { IDC_ARROW } else { IDC_SIZEALL },
            e if e == LEFT || e == RIGHT => IDC_SIZEWE,
            e if e == TOP || e == BOTTOM => IDC_SIZENS,
            e if e == LEFT | TOP || e == RIGHT | BOTTOM => IDC_SIZENWSE,
            _ => IDC_SIZENESW,
        }
    }
}

pub fn register() {
    unsafe {
        let name = wide("SniparusteOverlay");
        let mut c: WNDCLASSEXW = std::mem::zeroed();
        c.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        c.style = CS_DBLCLKS;
        c.lpfnWndProc = Some(proc);
        c.hInstance = GetModuleHandleW(null());
        c.lpszClassName = name.as_ptr();
        RegisterClassExW(&c);
    }
}

pub fn is_open() -> bool {
    !CURRENT.get().is_null()
}

/// Ends annotating a pin and keeps what was drawn. The desktop stays usable
/// meanwhile, so anything that deals with pins or snips calls this first.
pub fn end_edit() {
    let hwnd = CURRENT.get();
    unsafe {
        if with(hwnd, |o| o.edit.is_some()) == Some(true) {
            finish(hwnd, Action::Pin);
        }
    }
}

/// The pin is gone, so there is nothing left to annotate.
pub fn pin_closed(pin: HWND) {
    let hwnd = CURRENT.get();
    unsafe {
        if with(hwnd, |o| o.edit.is_some_and(|e| e.0 == pin)) == Some(true) {
            DestroyWindow(hwnd);
        }
    }
}

/// Takes a screenshot and opens the selection window on top of it. With
/// `quick` the button went down there while the super key was held.
pub fn start(dim: bool, snap: bool, quick: Option<(i32, i32)>, pin: bool) {
    end_edit();
    if is_open() {
        return;
    }
    let t = Instant::now();
    let Some((shot, v)) = capture() else {
        log::write("capture failed");
        app::notify(tr("截图失败", "Could not take screenshot"), tr("无法读取屏幕，可能是会话已断开或锁定。", "The screen could not be read. The session may be locked or disconnected."));
        return;
    };
    let captured = t.elapsed();
    let cur = quick.unwrap_or_else(cursor);
    let windows = if snap || quick.is_some() { Some(snap::windows()) } else { None };
    let Some(mut o) = Overlay::new(shot, (v.l, v.t), dim, &monitors(), cur, scale_at(cur)) else {
        log::write("overlay: out of memory");
        app::notify(tr("截图失败", "Could not take screenshot"), tr("内存不足。", "Out of memory."));
        return;
    };
    if let Some(w) = windows {
        o.offer(w);
    }
    o.quick = quick.is_some();
    o.pin = pin;
    let prepared = t.elapsed();
    if !open(o, v) {
        log::write("overlay: window creation failed");
        return;
    }
    log::write(&format!(
        "snip {}x{} dim={dim} capture={:.1}ms prepare={:.1}ms visible={:.1}ms",
        v.w(),
        v.h(),
        captured.as_secs_f64() * 1e3,
        (prepared - captured).as_secs_f64() * 1e3,
        t.elapsed().as_secs_f64() * 1e3
    ));
    if quick.is_none() && snap {
        unsafe {
            with(CURRENT.get(), |o| o.find_edges());
        }
    }
}

/// Opens the toolbar on a pin.
pub fn annotate(pin: HWND) {
    end_edit();
    if is_open() {
        return;
    }
    let Some((shot, v)) = capture() else { return log::write("capture failed") };
    let at = pin::place_of(pin).offset(-v.l, -v.t);
    let sel = at.intersect(&shot.bounds());
    if sel.is_empty() {
        return;
    }
    // The pin itself may be translucent or partly covered.
    pin::draw_into(pin, shot.dc, &at);
    let scale = scale_at(((sel.l + sel.r) / 2 + v.l, (sel.t + sel.b) / 2 + v.t));
    let Some(mut o) = Overlay::new(shot, (v.l, v.t), false, &monitors(), cursor(), scale) else {
        return log::write("overlay: out of memory");
    };
    o.edit = Some((pin, at));
    if !open(o, v) {
        log::write("overlay: window creation failed");
    }
}

/// The button came up at `at`, or the quick pin was cancelled.
pub fn quick_end(at: Option<(i32, i32)>) {
    let hwnd = CURRENT.get();
    unsafe {
        let ready = with(hwnd, |o| {
            if !o.quick {
                return None;
            }
            let Some(p) = at else { return Some(false) };
            let p = (p.0 - o.origin.0, p.1 - o.origin.1);
            o.mouse_move(p);
            // A plain click takes a window, but never the bare desktop.
            let click = matches!(o.mode, Mode::Pressed(_));
            let ok = !click || o.windows.iter().any(|w| w.contains(p));
            o.mouse_up(p);
            Some(ok)
        });
        match ready.flatten() {
            Some(true) => finish(hwnd, Action::Pin),
            Some(false) => finish(hwnd, Action::Cancel),
            None => {}
        }
    }
}

fn open(o: Overlay, v: R) -> bool {
    unsafe {
        let hwnd = CreateWindowExW(
            // A quick pin leaves the keyboard focus where it is.
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | if o.quick { WS_EX_NOACTIVATE } else { 0 },
            wide("SniparusteOverlay").as_ptr(),
            wide("Sniparuste").as_ptr(),
            WS_POPUP,
            v.l,
            v.t,
            v.w(),
            v.h(),
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        if hwnd.is_null() {
            return false;
        }
        let o = Box::into_raw(Box::new(o));
        (*o).hwnd = hwnd;
        if (*o).edit.is_some() {
            // Cut out or not, a window of this size counts as a full-screen
            // app, and the taskbar would step back behind the other windows.
            SetPropW(hwnd, wide("NonRudeHWND").as_ptr(), 1 as HANDLE);
        }
        let quick = (*o).quick;
        if quick {
            let p = (*o).cursor;
            (*o).mouse_down(p);
        } else {
            match (*o).edit {
                Some((_, at)) => {
                    let s = at.intersect(&(*o).shot.bounds());
                    (*o).update(Mode::Selected, Some(s));
                }
                None => {
                    let t = (*o).target();
                    (*o).update(Mode::Idle, t);
                }
            }
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, o as isize);
        CURRENT.set(hwnd);
        // The super key still works while a pin is being annotated.
        OPEN.store((*o).edit.is_none(), Ordering::Relaxed);
        // Without this an active Chinese IME would swallow the letter shortcuts.
        ImmAssociateContext(hwnd, null_mut());
        IME_ON.set(false);
        SetWindowPos(hwnd, HWND_TOPMOST, v.l, v.t, v.w(), v.h(), SWP_NOACTIVATE);
        ShowWindow(hwnd, if quick { SW_SHOWNOACTIVATE } else { SW_SHOW });
        if !quick {
            SetForegroundWindow(hwnd);
        }
        UpdateWindow(hwnd);
        true
    }
}

unsafe fn with<T>(hwnd: HWND, f: impl FnOnce(&mut Overlay) -> T) -> Option<T> {
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Overlay;
    p.as_mut().map(f)
}

unsafe fn finish(hwnd: HWND, action: Action) {
    let t = Instant::now();
    with(hwnd, |o| o.commit()); // text still being typed counts too
    if let Some(Some((pin, at, shapes))) = with(hwnd, |o| o.edit.map(|(p, at)| (p, at, std::mem::take(&mut o.shapes)))) {
        if action != Action::Cancel {
            pin::annotate(pin, &shapes, &at);
        }
        let focus = GetForegroundWindow() == hwnd;
        DestroyWindow(hwnd);
        return pin::end_annotating(pin, action, focus);
    }
    let mut to_copy = None;
    if action != Action::Cancel {
        let Some(Some((r, o))) = with(hwnd, |o| o.scene.sel.map(|s| (s, o.origin))) else { return };
        let Some(Some(img)) = with(hwnd, |o| o.picture(&r)) else {
            app::notify(tr("操作失败", "Something went wrong"), tr("内存不足。", "Out of memory."));
            return;
        };
        match action {
            // The pin is painted before the overlay goes away: no gap, no flash.
            Action::Pin => {
                let pinned = pin::create(img, r.l + o.0, r.t + o.1);
                let ok = pinned.is_some();
                to_copy = pinned.filter(|_| with(hwnd, |o| o.pin) == Some(true));
                log::write(&format!(
                    "pin {}x{} ok={ok} visible={:.1}ms",
                    r.w(),
                    r.h(),
                    t.elapsed().as_secs_f64() * 1e3
                ));
                if !ok {
                    app::notify(tr("贴图失败", "Could not pin"), tr("无法创建贴图窗口。", "The pin window could not be created."));
                }
            }
            Action::Copy => {
                if !export::copy_image(hwnd, &img) {
                    app::notify(tr("复制失败", "Could not copy"), tr("剪贴板正被其他程序占用，请重试。", "Another program is using the clipboard. Please try again."));
                    return;
                }
            }
            Action::Save => export::save(&img, app::config().save_dir(), app::save_done),
            Action::Run(i) => plugin::run(i, &img),
            Action::Cancel => {}
        }
    }
    DestroyWindow(hwnd);
    // Last, since another program may hold the clipboard for a moment.
    if let Some(h) = to_copy {
        pin::copy_new(h);
    }
}

/// Drops a snip, but keeps what was drawn on a pin.
unsafe fn give_up(hwnd: HWND) {
    let edit = with(hwnd, |o| o.edit.is_some()) == Some(true);
    finish(hwnd, if edit { Action::Pin } else { Action::Cancel });
}

unsafe fn key(hwnd: HWND, vk: u16) {
    let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
    let shift = GetKeyState(VK_SHIFT as i32) < 0;
    if with(hwnd, |o| o.is_typing()) == Some(true) {
        // Letters belong to the text, so only a few keys act here.
        match vk {
            VK_ESCAPE => with(hwnd, |o| o.commit()),
            VK_RETURN if ctrl => with(hwnd, |o| o.commit()),
            0x5A if ctrl => with(hwnd, |o| o.undo()),
            _ => None,
        };
        return;
    }
    match vk {
        VK_ESCAPE => {
            if with(hwnd, |o| o.leave_tool()) != Some(true) {
                finish(hwnd, Action::Cancel);
            }
        }
        0x31..=0x36 => {
            with(hwnd, |o| {
                if o.mode == Mode::Selected {
                    o.press(Btn::Tool(TOOLS[vk as usize - 0x31]));
                }
            });
        }
        0x5A if ctrl => {
            with(hwnd, |o| if shift { o.redo() } else { o.undo() });
        }
        0x59 if ctrl => {
            with(hwnd, |o| o.redo());
        }
        VK_RETURN => finish(hwnd, Action::Copy),
        0x43 if ctrl => finish(hwnd, Action::Copy),
        0x54 => finish(hwnd, Action::Pin),
        0x53 => finish(hwnd, Action::Save),
        0x43 => {
            let c = with(hwnd, |o| o.scene.mag.and_then(|_| o.shot.get(o.cursor.0, o.cursor.1))).flatten();
            if let Some(c) = c {
                export::copy_text(hwnd, &format!("#{c:06X}"));
                finish(hwnd, Action::Cancel);
            }
        }
        0x41 if ctrl => {
            with(hwnd, |o| {
                if o.edit.is_none() {
                    o.update(Mode::Selected, Some(o.monitor(o.cursor)));
                }
            });
        }
        VK_LEFT => {
            with(hwnd, |o| o.nudge(-1, 0, shift));
        }
        VK_RIGHT => {
            with(hwnd, |o| o.nudge(1, 0, shift));
        }
        VK_UP => {
            with(hwnd, |o| o.nudge(0, -1, shift));
        }
        VK_DOWN => {
            with(hwnd, |o| o.nudge(0, 1, shift));
        }
        _ => {}
    }
}

/// The IME is on only while typing text; otherwise it would eat shortcuts.
unsafe fn sync_ime(hwnd: HWND) {
    let Some(caret) = with(hwnd, |o| o.live.as_ref().filter(|s| s.kind == Kind::Text).map(|s| s.caret())) else {
        return;
    };
    if IME_ON.get() != caret.is_some() {
        IME_ON.set(caret.is_some());
        ImmAssociateContextEx(hwnd, null_mut(), if caret.is_some() { IACE_DEFAULT } else { 0 });
    }
    let Some(c) = caret else { return };
    let imc = ImmGetContext(hwnd);
    if !imc.is_null() {
        let mut f: COMPOSITIONFORM = std::mem::zeroed();
        f.dwStyle = CFS_POINT;
        f.ptCurrentPos = POINT { x: c.l, y: c.t };
        ImmSetCompositionWindow(imc, &f);
        ImmReleaseContext(hwnd, imc);
    }
}

fn point(lp: LPARAM) -> (i32, i32) {
    (lp as u16 as i16 as i32, (lp >> 16) as u16 as i16 as i32)
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let t = Instant::now();
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let dc = BeginPaint(hwnd, &mut ps);
            with(hwnd, |o| o.paint(dc));
            EndPaint(hwnd, &ps);
            with(hwnd, |o| {
                let ms = t.elapsed().as_secs_f64() * 1e3;
                o.paints += 1;
                o.paint_total += ms;
                o.paint_max = o.paint_max.max(ms);
                // Longer pauses mean that nobody moved the mouse.
                let gap = o.painted.map_or(0.0, |p| p.elapsed().as_secs_f64() * 1e3);
                if gap < 250.0 {
                    o.gap_max = o.gap_max.max(gap);
                }
                o.painted = Some(Instant::now());
            });
        }
        WM_ERASEBKGND => return 1,
        WM_SETCURSOR => {
            if let Some(c) = with(hwnd, |o| o.cursor_shape()) {
                SetCursor(LoadCursorW(null_mut(), c));
            }
            return 1;
        }
        WM_MOUSEMOVE => {
            if with(hwnd, |o| o.edit.is_some()) == Some(true) {
                let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
                TrackMouseEvent(&mut t);
            }
            let area = with(hwnd, |o| {
                o.mouse_move(point(lp));
                matches!(o.mode, Mode::Dragging(_) | Mode::Moving(..) | Mode::Resizing(..))
            });
            // Windows paints only when no input is waiting, and a fast mouse
            // always has some. So paint now, then wait for the screen to show
            // it: the moves made meanwhile arrive as one. Strokes need them all.
            UpdateWindow(hwnd);
            if area == Some(true) {
                DwmFlush();
            }
        }
        // Off to another window: takes the hint and the highlight away.
        WM_MOUSELEAVE => {
            let p = cursor();
            with(hwnd, |o| o.mouse_move((p.0 - o.origin.0, p.1 - o.origin.1)));
        }
        // It covers the whole desktop, whatever the scale of each monitor.
        WM_DPICHANGED => {}
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let p = point(lp);
            let copy = msg == WM_LBUTTONDBLCLK
                && with(hwnd, |o| o.edit.is_none() && o.tool.is_none() && o.button_at(p).is_none() && o.touched(p) == INSIDE)
                    == Some(true);
            if copy {
                finish(hwnd, Action::Copy);
                return 0;
            }
            SetCapture(hwnd);
            if let Some(Some(a)) = with(hwnd, |o| o.mouse_down(p)) {
                ReleaseCapture();
                finish(hwnd, a);
                return 0;
            }
            sync_ime(hwnd);
        }
        WM_MOUSEWHEEL => {
            with(hwnd, |o| o.scroll((wp >> 16) as u16 as i16 as i32));
            sync_ime(hwnd);
        }
        WM_CHAR => {
            with(hwnd, |o| o.type_unit(wp as u16));
            sync_ime(hwnd);
        }
        WM_LBUTTONUP => {
            // Normally the hook keeps this message; it is a way out if not.
            if let Some(Some(o)) = with(hwnd, |o| o.quick.then_some(o.origin)) {
                let p = point(lp);
                quick_end(Some((p.0 + o.0, p.1 + o.1)));
                return 0;
            }
            let pin = with(hwnd, |o| {
                o.mouse_up(point(lp));
                o.pin && matches!(o.mode, Mode::Selected)
            });
            ReleaseCapture();
            if pin == Some(true) {
                finish(hwnd, Action::Pin);
            }
        }
        // Right click leaves the tool, then the selection, then the overlay.
        WM_RBUTTONUP => {
            let cleared = with(hwnd, |o| {
                o.cursor = point(lp);
                if o.quick {
                    return false;
                }
                if o.leave_tool() {
                    return true;
                }
                if o.edit.is_some() {
                    return false;
                }
                o.shapes.clear();
                o.undone.clear();
                let had = o.mode != Mode::Idle;
                let t = o.target();
                o.update(Mode::Idle, t);
                o.work = None;
                had
            });
            if cleared != Some(true) {
                give_up(hwnd);
            }
            sync_ime(hwnd);
        }
        // Not when it is still held down from opening the toolbar.
        WM_KEYDOWN if wp as u16 == VK_SPACE && with(hwnd, |o| o.edit.is_some() && !o.is_typing()) == Some(true) => {
            if lp & 1 << 30 == 0 {
                finish(hwnd, Action::Pin);
            }
        }
        WM_KEYDOWN => {
            key(hwnd, wp as u16);
            sync_ime(hwnd);
        }
        // The frozen picture no longer matches the desktop: give up cleanly.
        WM_DISPLAYCHANGE => {
            log::write("display changed during snip");
            give_up(hwnd);
        }
        WM_EDGES => {
            with(hwnd, |o| o.take_edges());
        }
        WM_NCDESTROY => {
            RemovePropW(hwnd, wide("NonRudeHWND").as_ptr());
            CURRENT.set(null_mut());
            OPEN.store(false, Ordering::Relaxed);
            let p = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) as *mut Overlay;
            if !p.is_null() {
                let o = Box::from_raw(p);
                log::write(&format!(
                    "snip closed: {} paints, avg {:.2}ms, max {:.2}ms, longest gap {:.0}ms",
                    o.paints,
                    o.paint_total / o.paints.max(1) as f64,
                    o.paint_max,
                    o.gap_max
                ));
            }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    0
}

/// Draws one of everything through the real input path; used by `--selftest`.
pub fn exercise(o: &mut Overlay) -> String {
    let t = Instant::now();
    let mut max = 0f64;
    let mut drag = |o: &mut Overlay, pts: &[(i32, i32)]| {
        o.mouse_down(pts[0]);
        for w in pts.windows(2) {
            for i in 1..=20 {
                let t = Instant::now();
                o.mouse_move((w[0].0 + (w[1].0 - w[0].0) * i / 20, w[0].1 + (w[1].1 - w[0].1) * i / 20));
                max = max.max(t.elapsed().as_secs_f64() * 1e3);
            }
        }
        o.mouse_up(pts[pts.len() - 1]);
    };
    let color = |i: usize| Btn::Color(toolbar::COLORS[i]);
    let old = o.style;
    let mut bad = Vec::new();
    o.press(Btn::Size(1));
    o.press(Btn::Ellipse(false));
    o.press(color(0));
    o.press(Btn::Tool(Tool::Shape));
    drag(o, &[(700, 600), (1300, 950)]);
    o.press(Btn::Ellipse(true));
    o.press(color(4));
    drag(o, &[(1400, 600), (2000, 950)]);
    o.press(Btn::Tool(Tool::Arrow));
    o.press(color(1));
    drag(o, &[(2100, 950), (2800, 620)]);
    o.press(Btn::Tool(Tool::Pen));
    o.press(color(3));
    drag(o, &[(700, 1300), (850, 1050), (1000, 1300), (1150, 1050), (1300, 1300)]);
    o.press(Btn::Tool(Tool::Mosaic));
    o.press(Btn::Brush(Brush::Area));
    drag(o, &[(1400, 1050), (2000, 1180)]);
    o.press(Btn::Brush(Brush::Blocks));
    drag(o, &[(1430, 1300), (1700, 1240), (1970, 1330)]);
    o.press(Btn::Tool(Tool::Text));
    o.press(color(5));
    o.mouse_down((2100, 1150));
    if !o.is_typing() {
        bad.push("typing");
    }
    for u in "中文 Text 😀x\u{8}\r第二行".encode_utf16() {
        o.type_unit(u);
    }
    if o.live.as_ref().map(|s| s.text.as_str()) != Some("中文 Text 😀\n第二行") {
        bad.push("typed text");
    }
    o.press(Btn::Tool(Tool::Number)); // also finishes the text
    o.press(color(0));
    for x in [2150, 2300, 2450] {
        o.mouse_down((x, 1400));
        o.mouse_up((x, 1400));
    }
    if o.shapes.len() != 10 || o.shapes[9].text != "3" {
        bad.push("shape count");
    }
    let all = |o: &Overlay| o.work.as_ref().map(|w| w.pixels().iter().map(|p| p & 0xFF_FFFF).collect::<Vec<_>>());
    let done = all(o);
    for _ in 0..10 {
        o.press(Btn::Undo);
    }
    let clean = o.work.as_ref().and_then(|w| o.shot.crop(&w.bounds()));
    if !o.shapes.is_empty() || all(o) != clean.map(|d| d.pixels().iter().map(|p| p & 0xFF_FFFF).collect()) {
        bad.push("undo restores the screenshot");
    }
    for _ in 0..10 {
        o.press(Btn::Redo);
    }
    if o.shapes.len() != 10 || all(o) != done {
        bad.push("redo restores the drawing");
    }
    o.mouse_down((20, 20)); // outside: must not discard the work
    o.mouse_up((20, 20));
    if o.shapes.len() != 10 || o.mode != Mode::Selected {
        bad.push("click outside keeps the drawing");
    }
    // The wheel: whole notches, split notches, limits, and during a stroke.
    o.press(Btn::Tool(Tool::Pen));
    o.scroll(240);
    o.scroll(-60);
    o.scroll(-60);
    if o.style.size != 9 {
        bad.push("wheel steps");
    }
    o.scroll(-120 * 99);
    let low = o.style.size;
    o.scroll(120 * 99);
    if (low, o.style.size) != (1, toolbar::MAX_SIZE) {
        bad.push("wheel limits");
    }
    o.press(Btn::Size(1));
    o.mouse_down((900, 800));
    for i in 1..60 {
        o.mouse_move((900 + i * 10, 800 + i % 7 * 9));
        if i % 6 == 0 {
            o.scroll(if i < 30 { 360 } else { -480 });
        }
    }
    let live = all(o);
    o.redraw(o.shot.bounds());
    if live != all(o) {
        bad.push("wheel during a stroke");
    }
    o.mouse_up((1490, 800));
    o.press(Btn::Undo);
    if all(o) != done {
        bad.push("undo after wheel");
    }
    o.press(Btn::Size(1));
    o.press(Btn::Tool(Tool::Shape));
    o.mouse_move((1000, 700));
    o.scroll(240);
    STYLE.set(old);
    let result = if bad.is_empty() { "all checks ok".into() } else { format!("FAILED {bad:?}") };
    format!("annotations: {result}, slowest step {max:.1}ms, total {:.0}ms", t.elapsed().as_secs_f64() * 1e3)
}

/// Hovers, scrolls and clicks through windows and boxes; used by `--selftest`.
pub fn hover(shot: Dib, mon: &[R], canvas: &Dib) -> Option<String> {
    let mut shot = shot;
    let (w, stride) = (R::new(600, 400, 2600, 1800), shot.w as usize);
    let (panel, button) = (R::new(1000, 500, 2500, 1700), R::new(1200, 700, 1500, 760));
    for (r, c) in [(w, 0xFFFFFF), (panel, 0xF3F3F3), (button, 0x0078D4)] {
        for y in r.t..r.b {
            shot.pixels_mut()[y as usize * stride..][r.l as usize..r.r as usize].fill(c);
        }
    }
    let t = Instant::now();
    let gray = snap::brightness(shot.pixels());
    let gray_ms = t.elapsed().as_secs_f64() * 1e3;
    let t = Instant::now();
    let edges = Edges::find(&gray, shot.w as usize, shot.h as usize, 1.5);
    let find_ms = t.elapsed().as_secs_f64() * 1e3;
    let count = edges.len();
    let t = Instant::now();
    let n = snap::windows().len();
    let list_ms = t.elapsed().as_secs_f64() * 1e3;

    let mut o = Overlay::new(shot, (0, 0), true, mon, (100, 100), 1.5)?;
    o.offer(vec![w]);
    let mut bad = Vec::new();
    o.mouse_move((1300, 730));
    if o.scene.sel != Some(w) {
        bad.push("window before the edges are known");
    }
    o.edges = Some(edges);
    o.mouse_move((1301, 730));
    if o.scene.sel != Some(button) || o.scene.handles {
        bad.push("button");
    }
    for (step, want) in [(120, panel), (120, w), (120, mon[0]), (120, mon[0]), (-240, panel)] {
        o.scroll(step);
        if o.scene.sel != Some(want) {
            bad.push("wheel");
        }
    }
    o.mouse_move((2000, 1500));
    let kept = o.scene.sel == Some(panel);
    o.mouse_move((700, 1000));
    if !kept || o.scene.sel != Some(w) {
        bad.push("the chosen area is kept until the cursor leaves it");
    }
    o.mouse_move((1300, 730));
    unsafe {
        o.paint(canvas.dc);
    }
    o.mouse_down((1300, 730));
    o.mouse_up((1300, 730));
    if o.mode != Mode::Selected || o.scene.sel != Some(button) {
        bad.push("click");
    }
    o.mouse_down((100, 100));
    o.mouse_move((400, 300));
    o.mouse_up((400, 300));
    if o.scene.sel != Some(R::new(100, 100, 401, 301)) {
        bad.push("free drag");
    }
    o.update(Mode::Idle, None);
    let mut ms = Vec::new();
    for i in 0..1000 {
        let t = Instant::now();
        o.mouse_move((300 + i * 3, 200 + i * 17 % 1800));
        ms.push(t.elapsed().as_secs_f64() * 1e3);
    }
    let result = if bad.is_empty() { "all checks ok".into() } else { format!("FAILED {bad:?}") };
    Some(format!(
        "hover: {result}, step avg {:.2}ms, max {:.2}ms; brightness {gray_ms:.1}ms, {count} edges in {find_ms:.1}ms; {n} windows listed in {list_ms:.2}ms",
        ms.iter().sum::<f64>() / ms.len() as f64,
        ms.iter().fold(0f64, |a, b| a.max(*b)),
    ))
}

/// Edges in the real screen: time, and a picture of what would be offered.
pub fn edges_of(shot: &Dib) -> String {
    let t = Instant::now();
    let gray = snap::brightness(shot.pixels());
    let e = Edges::find(&gray, shot.w as usize, shot.h as usize, 1.5);
    let find = t.elapsed().as_secs_f64() * 1e3;
    let (all, mut found, mut max) = (shot.bounds(), 0, 0f64);
    for i in 0..1000 {
        let t = Instant::now();
        found += (!e.boxes((i * 7919 % all.r, i * 104729 % all.b), &all).is_empty()) as i32;
        max = max.max(t.elapsed().as_secs_f64() * 1e3);
    }
    format!("real screen: {} edges in {find:.1}ms, boxes at {found} of 1000 points, slowest {max:.2}ms", e.len())
}

/// Moves and resizes the selection after drawing: time per step.
pub fn reshape(o: &mut Overlay) -> String {
    let Some(first) = o.scene.sel else { return "reshape: FAILED".into() };
    if let Some(t) = o.tool {
        o.press(Btn::Tool(t)); // put it away, so that dragging moves the selection
    }
    let mut line = String::from("annotated selection");
    for (name, from, to) in [("shrink", (first.r, first.b), (1500, 1000)), ("grow", (1500, 1000), (3700, 2100)), ("move", (2000, 1500), (1450, 1050))] {
        o.mouse_down(from);
        let (mut sum, mut max, mut made) = (0f64, 0f64, 0);
        for i in 1..=100 {
            let was = o.work.as_ref().map(|w| w.bounds());
            let t = Instant::now();
            o.mouse_move((from.0 + (to.0 - from.0) * i / 100, from.1 + (to.1 - from.1) * i / 100));
            let e = t.elapsed().as_secs_f64() * 1e3;
            sum += e;
            max = max.max(e);
            made += (was != o.work.as_ref().map(|w| w.bounds())) as u32;
        }
        o.mouse_up(to);
        line += &format!(", {name}: avg {:.2}ms max {max:.1}ms {made} copies", sum / 100.0);
    }
    format!("{line}, matches={}, {:?}", matches_shapes(o), o.scene.sel)
}

/// Compares what is selected with the shapes drawn on a whole screenshot.
fn matches_shapes(o: &mut Overlay) -> bool {
    let (Some(s), Some(mut full)) = (o.scene.sel, o.shot.crop(&o.shot.bounds())) else { return false };
    let all = full.bounds();
    o.shapes.iter().for_each(|s| s.draw(&mut full, &o.shot, &all));
    let (Some(a), Some(b)) = (full.crop(&s), o.picture(&s)) else { return false };
    a.pixels().iter().zip(b.pixels()).all(|(a, b)| (a ^ b) & 0xFF_FFFF == 0)
}

/// A long scribble, as with a fast mouse: time per step early and late.
#[inline(never)]
pub fn scribble(o: &mut Overlay, tool: Tool) -> String {
    if o.tool != Some(tool) {
        o.press(Btn::Tool(tool));
    }
    let at = |i: i32| {
        let a = i as f32 * 0.05;
        (1800 + (a.cos() * (200.0 + i as f32 * 0.3)) as i32, 1100 + (a.sin() * 500.0) as i32)
    };
    o.mouse_down(at(0));
    let mut ms = Vec::new();
    for i in 1..=2000 {
        let t = Instant::now();
        o.mouse_move(at(i));
        ms.push(t.elapsed().as_secs_f64() * 1e3);
    }
    let avg = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
    let brush = if tool == Tool::Mosaic { format!(" {:?}", o.style.brush) } else { String::new() };
    let line = format!("{tool:?}{brush} stroke of 2000 points: first 100 avg {:.2}ms, last 100 avg {:.2}ms", avg(&ms[..100]), avg(&ms[1900..]));
    let px = |o: &Overlay| o.work.as_ref().map(|w| w.pixels().iter().map(|p| p & 0xFF_FFFF).collect::<Vec<_>>());
    let stepwise = px(o);
    o.redraw(o.shot.bounds());
    let same = stepwise == px(o);
    o.mouse_up(at(2000));
    o.press(Btn::Undo);
    format!("{line}, matches full redraw={same}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Any mix of drawing, undoing and changing the selection shows the same
    /// as drawing all shapes on a whole screenshot.
    #[test]
    fn selection_changes_keep_the_drawing() {
        let mut shot = Dib::new(450, 350).unwrap();
        for (i, p) in shot.pixels_mut().iter_mut().enumerate() {
            *p = (i as u32).wrapping_mul(2654435761) >> 8;
        }
        let all = shot.bounds();
        let mut o = Overlay::new(shot, (0, 0), true, &[all], (10, 10), 1.0).unwrap();
        let mut seed = 7u32;
        let mut rnd = |n: i32| {
            seed = seed.wrapping_mul(1103515245).wrapping_add(12345);
            (seed >> 16) as i32 % n
        };
        o.update(Mode::Selected, Some(R::new(150, 100, 250, 200)));
        let kinds = [Kind::Rect, Kind::Ellipse, Kind::Arrow, Kind::Pen, Kind::Smear, Kind::Smudge, Kind::Mosaic, Kind::Number, Kind::Text];
        let mut rebuilt = 0;
        for step in 0..300 {
            match rnd(10) {
                0 | 1 if o.shapes.len() < 12 => {
                    let kind = kinds[rnd(9) as usize];
                    let mut s = Shape {
                        kind,
                        color: toolbar::COLORS[rnd(5) as usize],
                        size: 8.0 + rnd(20) as f32,
                        pts: (0..if matches!(kind, Kind::Number | Kind::Text) { 1 } else { 2 }).map(|_| (rnd(450), rnd(350))).collect(),
                        text: "7 字".into(),
                        extent: (0, 0),
                        trail: Trail::default(),
                    };
                    if kind == Kind::Text {
                        s.remeasure();
                    }
                    let area = s.bounds();
                    o.live = Some(s);
                    o.redraw(area);
                    o.commit();
                }
                2 => o.undo(),
                3 => o.redo(),
                n => {
                    let s = o.scene.sel.unwrap();
                    let d = if n < 8 { 20 } else { 200 };
                    let r = if n % 2 == 0 {
                        s.offset(rnd(2 * d) - d, rnd(2 * d) - d).shift_into(&all)
                    } else {
                        R::from_points((s.l, s.t), (s.r + rnd(2 * d) - d, s.b + rnd(2 * d) - d)).intersect(&all)
                    };
                    let was = o.work.as_ref().map(|w| w.bounds());
                    o.update(Mode::Selected, Some(r));
                    rebuilt += (was.is_some() && was != o.work.as_ref().map(|w| w.bounds())) as i32;
                }
            }
            let s = o.scene.sel.unwrap();
            assert!(o.shapes.is_empty() || o.covered(), "step {step}");
            assert!(matches_shapes(&mut o), "step {step}: {s:?} {} shapes", o.shapes.len());
        }
        assert!(rebuilt > 20, "{rebuilt}");
        // Undo everything, select elsewhere, redo.
        let n = o.shapes.len();
        (0..n).for_each(|_| o.undo());
        for s in [R::new(0, 0, 90, 70), R::new(200, 150, 440, 340)] {
            o.update(Mode::Selected, Some(s));
            assert!(matches_shapes(&mut o));
        }
        o.work = None;
        (0..n).for_each(|_| o.redo());
        assert!(n > 3 && o.shapes.len() == n && o.covered() && matches_shapes(&mut o));
    }

    /// Draws the README picture from a background image:
    /// SCENE=in.png OUT=out.png cargo test readme_picture -- --ignored
    #[test]
    #[ignore = "a tool, not a check"]
    fn readme_picture() {
        let input = std::fs::File::open(std::env::var("SCENE").unwrap()).unwrap();
        let mut r = png::Decoder::new(input).read_info().unwrap();
        let mut buf = vec![0; r.output_buffer_size()];
        let i = r.next_frame(&mut buf).unwrap();
        let mut shot = Dib::new(i.width as i32, i.height as i32).unwrap();
        for (o, p) in shot.pixels_mut().iter_mut().zip(buf.chunks_exact(i.color_type.samples())) {
            *o = (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32;
        }
        let all = shot.bounds();
        let mut o = Overlay::new(shot, (0, 0), true, &[all], (90, 160), 1.5).unwrap();
        let drag = |o: &mut Overlay, a: (i32, i32), b: (i32, i32)| {
            o.mouse_down(a);
            for i in 1..=30 {
                o.mouse_move((a.0 + (b.0 - a.0) * i / 30, a.1 + (b.1 - a.1) * i / 30));
            }
            o.mouse_up(b);
        };
        let color = |i: usize| Btn::Color(toolbar::COLORS[i]);
        drag(&mut o, (110, 180), (1609, 899));
        o.press(Btn::Size(1));
        o.press(color(0));
        o.press(Btn::Tool(Tool::Shape));
        drag(&mut o, (1453, 327), (1521, 388));
        o.press(Btn::Tool(Tool::Mosaic));
        o.press(Btn::Size(0));
        drag(&mut o, (1278, 588), (1405, 588));
        o.press(Btn::Size(1));
        o.press(Btn::Tool(Tool::Arrow));
        o.press(color(2));
        o.scroll(240);
        drag(&mut o, (600, 600), (436, 742));
        o.press(Btn::Size(1));
        o.press(Btn::Tool(Tool::Text));
        o.press(color(5));
        o.mouse_down((612, 585));
        "Land here".encode_utf16().for_each(|u| o.type_unit(u));
        o.press(Btn::Tool(Tool::Number));
        o.press(color(0));
        for p in [(170, 240), (1550, 215), (1550, 465)] {
            o.mouse_down(p);
            o.mouse_up(p);
        }
        o.mouse_move((800, 850));
        let canvas = Dib::new(all.w(), all.h()).unwrap();
        unsafe {
            o.paint(canvas.dc);
        }
        let out = std::fs::File::create(std::env::var("OUT").unwrap()).unwrap();
        export::encode_png(&mut std::io::BufWriter::new(out), canvas.pixels(), all.w() as u32, all.h() as u32).unwrap();
    }
}
