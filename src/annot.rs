//! Annotation shapes and the small anti-aliased rasterizer that draws them.

use crate::gdi::{measure, text_block, Dib, Font, CELL};
use crate::geom::R;
use windows_sys::Win32::Graphics::Gdi::{IntersectClipRect, RestoreDC, SaveDC};

type P = (f32, f32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Rect,
    Ellipse,
    Arrow,
    Pen,
    Mosaic,
    /// Mosaic painted along a freehand stroke.
    Smear,
    /// Colors dragged along a freehand stroke, like oil pastel.
    Smudge,
    Text,
    Number,
}

#[derive(Clone, Debug)]
pub struct Shape {
    pub kind: Kind,
    pub color: u32,
    /// Line width, font height, number radius, mosaic block or
    /// smudge radius, by kind.
    pub size: f32,
    pub pts: Vec<(i32, i32)>,
    pub text: String,
    /// Measured text size, kept up to date by `remeasure`.
    pub extent: (i32, i32),
    /// What a smudge has painted so far, kept up to date by `extend`.
    pub trail: Trail,
}

/// The dabs of a smudge. They depend only on the untouched screenshot and the
/// points, and later points never change earlier dabs. So a growing stroke
/// only paints its new dabs, and replaying them gives the same pixels.
#[derive(Clone, Debug, Default)]
pub struct Trail {
    dabs: Vec<((i32, i32), u32)>,
    /// Points already followed, and the brush radius used for them.
    done: usize,
    radius: f32,
    /// Distance left to the next dab.
    left: f32,
    /// Color on the brush.
    paint: [f32; 3],
}

impl Trail {
    fn dab(&mut self, p: P, shot: &Dib) {
        let here = average(shot, p, self.radius);
        for (c, h) in self.paint.iter_mut().zip(here) {
            // The brush takes up only some of the color it passes.
            *c = if self.dabs.is_empty() { h } else { *c + (h - *c) * 0.15 };
        }
        let c = self.paint.iter().fold(0, |c, v| c << 8 | (v + 0.5) as u32);
        self.dabs.push(((p.0.floor() as i32, p.1.floor() as i32), c));
    }

    #[inline(never)] // used in several places; copies would only add size
    fn follow(&mut self, pts: &[(i32, i32)], radius: f32, shot: &Dib) {
        if self.radius != radius {
            *self = Trail { radius, ..Trail::default() };
        }
        let f = |p: (i32, i32)| (p.0 as f32 + 0.5, p.1 as f32 + 0.5);
        let step = (radius / 8.0).max(1.0);
        for i in self.done..pts.len() {
            let b = f(pts[i]);
            if i == 0 {
                // Enough paint to cover the spot even without moving.
                (0..8).for_each(|_| self.dab(b, shot));
                self.left = step;
                continue;
            }
            let a = f(pts[i - 1]);
            let len = (b.0 - a.0).hypot(b.1 - a.1);
            let mut at = self.left;
            while at <= len {
                let t = at / len;
                self.dab((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t), shot);
                at += step;
            }
            self.left = at - len;
        }
        self.done = pts.len();
    }

    /// Paints the dabs from number `from` on, inside `clip`.
    #[inline(never)]
    fn paint(&self, from: usize, d: &mut Dib, clip: &R) {
        let r2 = self.radius * self.radius;
        let reach = self.radius.ceil() as i32;
        for (p, c) in &self.dabs[from..] {
            let q = R::from_points(*p, *p).inflate(reach).intersect(clip);
            if q.is_empty() {
                continue;
            }
            let (crb, cg) = (c & 0xFF00FF, c & 0xFF00);
            let (at, w) = (d.index(q.l, q.t), d.w as usize);
            for (y, row) in (q.t..q.b).zip(d.pixels_mut()[at..].chunks_mut(w)) {
                let dy = r2 - ((y - p.1) * (y - p.1)) as f32;
                for (x, o) in (q.l..q.r).zip(row) {
                    // Half in the middle, so that a few dabs leave nothing of the
                    // picture, then smoothly down to nothing at the rim.
                    let k = ((dy - ((x - p.0) * (x - p.0)) as f32) / r2 * 1.2).clamp(0.0, 1.0);
                    let a = (k * k * (3.0 - 2.0 * k) * 128.0 + 0.5) as i32 as u32;
                    let rb = ((*o & 0xFF00FF) * (256 - a) + crb * a + 0x800080) >> 8 & 0xFF00FF;
                    let g = ((*o & 0xFF00) * (256 - a) + cg * a + 0x8000) >> 8 & 0xFF00;
                    *o = rb | g;
                }
            }
        }
    }
}

/// Average color under a round brush, from the reduced screenshot.
fn average(shot: &Dib, p: P, radius: f32) -> [f32; 3] {
    let (cells, w) = shot.small();
    let h = cells.len() as i32 / w;
    let n = CELL as f32;
    let (cx, cy, r) = (p.0 / n - 0.5, p.1 / n - 0.5, radius / n);
    let (mut sum, mut count) = ([0u32; 3], 0);
    let mut add = |c: u32| {
        sum[0] += c >> 16 & 0xFF;
        sum[1] += c >> 8 & 0xFF;
        sum[2] += c & 0xFF;
        count += 1;
    };
    for y in ((cy - r).ceil() as i32).max(0)..=((cy + r).floor() as i32).min(h - 1) {
        let half = (r * r - (y as f32 - cy).powi(2)).max(0.0).sqrt();
        let (a, b) = (((cx - half).ceil() as i32).max(0), ((cx + half).floor() as i32).min(w - 1));
        if a <= b {
            cells[(y * w + a) as usize..=(y * w + b) as usize].iter().for_each(|c| add(*c));
        }
    }
    if count == 0 {
        // Smaller than a cell, or beyond the edge of the screen.
        let near = |v: f32, n: i32| (v.round() as i32).clamp(0, n - 1);
        let c = cells[(near(cy, h) * w + near(cx, w)) as usize];
        return [c >> 16 & 0xFF, c >> 8 & 0xFF, c & 0xFF].map(|v| v as f32);
    }
    sum.map(|v| v as f32 / count as f32)
}

/// Coverage of one shape; overlapping parts never blend twice.
pub struct Mask {
    r: R,
    a: Vec<u8>,
}

impl Mask {
    pub fn new(r: R) -> Mask {
        let n = r.w().max(0) as usize * r.h().max(0) as usize;
        Mask { r, a: vec![0; n] }
    }

    fn cover(&mut self, area: R, f: impl Fn(P) -> f32) {
        let q = area.intersect(&self.r);
        if q.is_empty() {
            return;
        }
        for y in q.t..q.b {
            let row = (y - self.r.t) as usize * self.r.w() as usize;
            let cells = &mut self.a[row + (q.l - self.r.l) as usize..][..q.w() as usize];
            for (x, a) in (q.l..).zip(cells) {
                // Scrubbing over the same place covers it again and again.
                if *a < 255 {
                    let c = f((x as f32 + 0.5, y as f32 + 0.5)).clamp(0.0, 1.0);
                    *a = (*a).max((c * 255.0) as u8);
                }
            }
        }
    }

    fn area(p: &[P], pad: f32) -> R {
        let lo = |f: fn(&P) -> f32| p.iter().map(f).fold(f32::MAX, f32::min);
        let hi = |f: fn(&P) -> f32| p.iter().map(f).fold(f32::MIN, f32::max);
        R::new(
            (lo(|p| p.0) - pad).floor() as i32,
            (lo(|p| p.1) - pad).floor() as i32,
            (hi(|p| p.0) + pad).ceil() as i32,
            (hi(|p| p.1) + pad).ceil() as i32,
        )
    }

    /// A round-ended line. Long lines go in pieces, so that a diagonal does not
    /// have to visit every pixel of its bounding box.
    pub fn line(&mut self, a: P, b: P, radius: f32) {
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let n = (dx.hypot(dy) / 48.0).ceil().max(1.0);
        for i in 0..n as i32 {
            let at = |t: f32| (a.0 + dx * t / n, a.1 + dy * t / n);
            let (s, e) = (at(i as f32), at(i as f32 + 1.0));
            let (vx, vy) = (e.0 - s.0, e.1 - s.1);
            let len2 = (vx * vx + vy * vy).max(1e-6);
            self.cover(Mask::area(&[s, e], radius + 1.0), |p| {
                let t = (((p.0 - s.0) * vx + (p.1 - s.1) * vy) / len2).clamp(0.0, 1.0);
                radius + 0.5 - (p.0 - s.0 - vx * t).hypot(p.1 - s.1 - vy * t)
            });
        }
    }

    pub fn path(&mut self, p: &[P], radius: f32) {
        if let [only] = p {
            self.line(*only, *only, radius);
        }
        // Newest first: while drawing, that part covers most of the clip.
        for w in p.windows(2).rev() {
            self.line(w[0], w[1], radius);
        }
    }

    /// A filled convex polygon.
    pub fn polygon(&mut self, p: &[P]) {
        let n = p.len();
        let twice: f32 = (0..n).map(|i| p[i].0 * p[(i + 1) % n].1 - p[(i + 1) % n].0 * p[i].1).sum();
        let sign = twice.signum();
        self.cover(Mask::area(p, 1.0), |q| {
            (0..n)
                .map(|i| {
                    let (a, b) = (p[i], p[(i + 1) % n]);
                    let (ex, ey) = (b.0 - a.0, b.1 - a.1);
                    sign * (ex * (q.1 - a.1) - ey * (q.0 - a.0)) / ex.hypot(ey).max(1e-3)
                })
                .fold(f32::MAX, f32::min)
                + 0.5
        });
    }

    fn hit(&self, x: i32, y: i32) -> bool {
        self.a[(y - self.r.t) as usize * self.r.w() as usize + (x - self.r.l) as usize] > 0
    }

    pub fn blend(&self, d: &mut Dib, color: u32) {
        let r = self.r;
        if self.a.is_empty() {
            return;
        }
        let (start, w) = (d.index(r.l, r.t), d.w as usize);
        let px = d.pixels_mut();
        for (i, row) in self.a.chunks_exact(r.w() as usize).enumerate() {
            let out = &mut px[start + i * w..][..r.w() as usize];
            for (o, a) in out.iter_mut().zip(row) {
                if *a > 0 {
                    *o = mix(*o, color, *a as u32);
                }
            }
        }
    }
}

/// Blends `c` over `base`; `a` runs from 0 to 255.
pub fn mix(base: u32, c: u32, a: u32) -> u32 {
    let ch = |s: u32| (((base >> s & 0xFF) * (255 - a) + (c >> s & 0xFF) * a + 127) / 255) << s;
    ch(16) | ch(8) | ch(0)
}

pub fn ellipse(c: P, rx: f32, ry: f32) -> Vec<P> {
    let n = ((rx.max(ry) * 0.8) as usize).clamp(24, 360);
    (0..=n)
        .map(|i| {
            let (s, k) = (i as f32 / n as f32 * std::f32::consts::TAU).sin_cos();
            (c.0 + rx * k, c.1 + ry * s)
        })
        .collect()
}

/// Rounds the corners of a hand-drawn line with quadratic curves.
fn smooth(p: &[P]) -> Vec<P> {
    if p.len() < 3 {
        return p.to_vec();
    }
    let mid = |a: P, b: P| ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    let mut out = vec![p[0]];
    for w in p.windows(3) {
        let (a, c, b) = (mid(w[0], w[1]), w[1], mid(w[1], w[2]));
        for i in 0..=4 {
            let t = i as f32 / 4.0;
            let k = |a: f32, c: f32, b: f32| (1.0 - t) * (1.0 - t) * a + 2.0 * t * (1.0 - t) * c + t * t * b;
            out.push((k(a.0, c.0, b.0), k(a.1, c.1, b.1)));
        }
    }
    out.push(p[p.len() - 1]);
    out
}

/// Replaces `area` with blocks averaged from the untouched screenshot, so no
/// original pixel shows through. With a mask, only pixels it touches change;
/// they change fully, because soft edges would let the original through.
fn mosaic(d: &mut Dib, shot: &Dib, area: &R, block: i32, mask: Option<&Mask>) {
    let all = shot.bounds();
    let src = shot.pixels();
    for by in area.t.div_euclid(block)..=(area.b - 1).div_euclid(block) {
        for bx in area.l.div_euclid(block)..=(area.r - 1).div_euclid(block) {
            let cell = R::new(bx * block, by * block, (bx + 1) * block, (by + 1) * block).intersect(&all);
            let out = cell.intersect(area);
            let any = |m: &Mask| (out.t..out.b).any(|y| (out.l..out.r).any(|x| m.hit(x, y)));
            if !mask.map_or(true, any) {
                continue;
            }
            let mut sum = [0u32; 3];
            for y in cell.t..cell.b {
                for p in &src[shot.index(cell.l, y)..][..cell.w() as usize] {
                    sum[0] += p >> 16 & 0xFF;
                    sum[1] += p >> 8 & 0xFF;
                    sum[2] += p & 0xFF;
                }
            }
            let n = (cell.w() * cell.h()).max(1) as u32;
            let c = (sum[0] / n) << 16 | (sum[1] / n) << 8 | sum[2] / n;
            for y in out.t..out.b {
                let at = d.index(out.l, y);
                let row = &mut d.pixels_mut()[at..][..out.w() as usize];
                match mask {
                    None => row.fill(c),
                    Some(m) => {
                        for (x, p) in (out.l..).zip(row) {
                            if m.hit(x, y) {
                                *p = c;
                            }
                        }
                    }
                }
            }
        }
    }
}

impl Shape {
    /// Follows the mouse freely instead of spanning two points.
    pub fn is_stroke(&self) -> bool {
        matches!(self.kind, Kind::Pen | Kind::Smear | Kind::Smudge)
    }

    /// How far the drawing reaches from the points of a stroke.
    fn reach(&self) -> f32 {
        match self.kind {
            Kind::Smear => self.size * 1.5,
            Kind::Smudge => self.size,
            _ => self.size / 2.0,
        }
    }

    /// Lets a smudge follow the points added since the last call. Returns the
    /// number of the first new dab, for `paint_from`.
    pub fn extend(&mut self, shot: &Dib) -> usize {
        let n = self.trail.dabs.len();
        if self.kind == Kind::Smudge {
            self.trail.follow(&self.pts, self.size, shot);
        }
        n
    }

    /// Adds only the newest dabs to a picture that shows all earlier ones.
    pub fn paint_from(&self, from: usize, d: &mut Dib) -> R {
        let all = d.bounds();
        self.trail.paint(from, d, &all);
        let dabs = self.trail.dabs[from..].iter().map(|(p, _)| R::from_points(*p, *p));
        dabs.reduce(|a, b| R::new(a.l.min(b.l), a.t.min(b.t), a.r.max(b.r), a.b.max(b.b)))
            .map_or(R::default(), |r| r.inflate(self.size.ceil() as i32).intersect(&all))
    }

    /// The only area that changes when a point is added to a stroke: the curve
    /// is fixed up to the middle of the last but one segment.
    pub fn tail(&self) -> R {
        let last = &self.pts[self.pts.len().saturating_sub(4)..];
        last.iter()
            .map(|p| R::from_points(*p, *p))
            .reduce(|a, b| R::new(a.l.min(b.l), a.t.min(b.t), a.r.max(b.r), a.b.max(b.b)))
            .unwrap_or_default()
            .inflate(self.reach() as i32 + 2)
    }

    fn head(&self) -> f32 {
        self.size * 3.2 + 6.0
    }

    pub fn bounds(&self) -> R {
        let b = self.pts.iter().fold(R::from_points(self.pts[0], self.pts[0]), |r, p| {
            R::new(r.l.min(p.0), r.t.min(p.1), r.r.max(p.0 + 1), r.b.max(p.1 + 1))
        });
        match self.kind {
            Kind::Mosaic => b,
            Kind::Arrow => b.inflate(self.head() as i32 + 2),
            Kind::Number => b.inflate(self.size as i32 + 2),
            // Room for the caret and for glyphs that overhang their cell.
            Kind::Text => R::new(b.l, b.t, b.l + self.extent.0, b.t + self.extent.1).inflate(self.size as i32 / 2 + 2),
            _ => b.inflate(self.reach() as i32 + 2),
        }
    }

    pub fn remeasure(&mut self) {
        // The space gives an empty last line its height.
        self.extent = measure(&Font::smooth(self.size as i32), &format!("{} ", self.text));
    }

    pub fn caret(&self) -> R {
        let font = Font::smooth(self.size as i32);
        let last = self.text.rsplit('\n').next().unwrap_or("");
        let x = self.pts[0].0 + if last.is_empty() { 0 } else { measure(&font, last).0 };
        let line = measure(&font, " ").1;
        let b = self.pts[0].1 + self.extent.1;
        R::new(x, b - line, x + (self.size as i32 / 12).max(1), b)
    }

    /// This shape for a picture that was shown at `at` while drawing, where one
    /// pixel on screen is `k` pixels of the picture.
    pub fn moved_into(&self, at: (i32, i32), k: f32) -> Shape {
        let map = |v: i32, o: i32, part: f32| (((v - o) as f32 + part) * k).floor() as i32;
        let mut s = self.clone();
        s.trail = Trail::default();
        s.size = (s.size * k).max(1.0);
        match s.kind {
            Kind::Mosaic => {
                // Covers every pixel that was covered on screen.
                let b = self.bounds();
                let end = |v: i32, o: i32| (((v - o) as f32 * k).ceil() as i32) - 1;
                s.pts = vec![(map(b.l, at.0, 0.0), map(b.t, at.1, 0.0)), (end(b.r, at.0), end(b.b, at.1))];
            }
            Kind::Text => s.pts[0] = (map(s.pts[0].0, at.0, 0.0), map(s.pts[0].1, at.1, 0.0)),
            _ => s.pts.iter_mut().for_each(|p| *p = (map(p.0, at.0, 0.5), map(p.1, at.1, 0.5))),
        }
        if matches!(s.kind, Kind::Mosaic | Kind::Smear | Kind::Smudge) {
            s.size = s.size.max(8.0); // text stays readable under anything smaller
        }
        if s.kind == Kind::Text {
            s.remeasure();
        }
        s
    }

    /// Too small to have been drawn on purpose.
    pub fn is_stray(&self) -> bool {
        let (a, b) = (self.pts[0], self.pts[self.pts.len() - 1]);
        match self.kind {
            Kind::Pen | Kind::Smear | Kind::Smudge | Kind::Number => false,
            Kind::Text => self.text.trim().is_empty(),
            _ => (a.0 - b.0).abs().max((a.1 - b.1).abs()) < 4,
        }
    }

    /// Draws the part inside `clip`, which must lie within the bitmap.
    #[inline(never)]
    pub fn draw(&self, d: &mut Dib, shot: &Dib, clip: &R) {
        let area = self.bounds().intersect(clip);
        if area.is_empty() {
            return;
        }
        let f = |p: &(i32, i32)| (p.0 as f32 + 0.5, p.1 as f32 + 0.5);
        let (a, b) = (f(&self.pts[0]), f(&self.pts[self.pts.len() - 1]));
        let half = self.size / 2.0;
        match self.kind {
            Kind::Mosaic => return mosaic(d, shot, &area, self.size as i32, None),
            Kind::Text => return self.draw_text(d, clip, &self.text, self.color, None),
            Kind::Smudge if self.trail.done == self.pts.len() && self.trail.radius == self.size => {
                return self.trail.paint(0, d, &area);
            }
            Kind::Smudge => {
                // Moved into another picture: its colors decide.
                let mut t = Trail::default();
                t.follow(&self.pts, self.size, shot);
                return t.paint(0, d, &area);
            }
            _ => {}
        }
        let mut m = Mask::new(area);
        match self.kind {
            Kind::Rect => m.path(&[a, (b.0, a.1), b, (a.0, b.1), a], half),
            Kind::Ellipse => {
                let c = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
                m.path(&ellipse(c, (b.0 - a.0).abs() / 2.0, (b.1 - a.1).abs() / 2.0), half);
            }
            Kind::Pen | Kind::Smear => m.path(&smooth(&self.pts.iter().map(f).collect::<Vec<_>>()), self.reach()),
            Kind::Arrow => {
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let len = dx.hypot(dy).max(1.0);
                let (ux, uy) = (dx / len, dy / len);
                let h = self.head().min(len);
                let base = (b.0 - ux * h, b.1 - uy * h);
                let s = h * 0.5;
                // The shaft ends inside the head so its round end stays hidden.
                m.line(a, (b.0 - ux * h * 0.7, b.1 - uy * h * 0.7), half.min(s * 0.6));
                m.polygon(&[b, (base.0 - uy * s, base.1 + ux * s), (base.0 + uy * s, base.1 - ux * s)]);
            }
            Kind::Number => m.line(a, a, self.size),
            Kind::Mosaic | Kind::Smudge | Kind::Text => {}
        }
        if self.kind == Kind::Smear {
            return mosaic(d, shot, &area, self.size as i32, Some(&m));
        }
        m.blend(d, self.color);
        if self.kind == Kind::Number {
            let r = R::from_points(self.pts[0], self.pts[0]).inflate(self.size as i32);
            // White or black digits, whichever reads better on the color.
            let luma = (self.color >> 16 & 0xFF) * 3 + (self.color >> 8 & 0xFF) * 6 + (self.color & 0xFF);
            let ink = if luma > 1700 { 0x202020 } else { 0xFFFFFF };
            self.draw_text(d, clip, &self.text, ink, Some(r));
        }
    }

    /// At the first point, or centered in `center`.
    fn draw_text(&self, d: &mut Dib, clip: &R, s: &str, color: u32, center: Option<R>) {
        let font = Font::smooth((self.size * if center.is_some() { 1.15 } else { 1.0 }) as i32);
        unsafe {
            let saved = SaveDC(d.dc);
            IntersectClipRect(d.dc, clip.l, clip.t, clip.r, clip.b);
            match center {
                Some(r) => crate::gdi::text(d.dc, &font, &r, s, color),
                None => text_block(d.dc, &font, self.pts[0], s, color),
            }
            RestoreDC(d.dc, saved);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moving_into_a_picture() {
        let shape = |kind, size: f32, pts: &[(i32, i32)]| Shape { kind, color: 0, size, pts: pts.to_vec(), text: String::new(), extent: (0, 0), trail: Trail::default() };
        let pen = shape(Kind::Pen, 3.0, &[(110, 60), (119, 69)]);
        let same = pen.moved_into((100, 50), 1.0);
        assert_eq!((same.size, same.pts), (3.0, vec![(10, 10), (19, 19)]));
        assert_eq!(pen.moved_into((100, 50), 2.0).pts, [(21, 21), (39, 39)]);
        // All of the 20 x 20 pixels on screen, whatever the direction.
        let m = shape(Kind::Mosaic, 8.0, &[(119, 69), (100, 50)]).moved_into((100, 50), 3.0);
        assert_eq!((m.bounds(), m.size), (R::new(0, 0, 60, 60), 24.0));
        let m = shape(Kind::Mosaic, 8.0, &[(101, 51), (110, 60)]).moved_into((100, 50), 0.25);
        assert_eq!((m.bounds(), m.size), (R::new(0, 0, 3, 3), 8.0));
    }

    fn shape(kind: Kind, pts: &[(i32, i32)], size: f32) -> Shape {
        let mut s = Shape { kind, color: 0xFF0000, size, pts: pts.to_vec(), text: "7".into(), extent: (0, 0), trail: Trail::default() };
        s.remeasure();
        s
    }

    fn noise() -> Dib {
        let mut d = Dib::new(200, 160).unwrap();
        for (i, p) in d.pixels_mut().iter_mut().enumerate() {
            *p = (i as u32).wrapping_mul(2654435761) >> 8;
        }
        d
    }

    fn everything() -> Vec<Shape> {
        vec![
            shape(Kind::Rect, &[(20, 20), (150, 100)], 5.0),
            shape(Kind::Ellipse, &[(150, 100), (30, 30)], 4.0),
            shape(Kind::Arrow, &[(10, 140), (120, 30)], 6.0),
            shape(Kind::Pen, &[(5, 5), (60, 80), (90, 20), (190, 150)], 7.0),
            shape(Kind::Mosaic, &[(33, 41), (97, 88)], 10.0),
            shape(Kind::Smear, &[(40, 130), (90, 70), (170, 60)], 8.0),
            shape(Kind::Smudge, &[(20, 90), (110, 110), (180, 20)], 22.0),
            shape(Kind::Text, &[(70, 60)], 24.0),
            shape(Kind::Number, &[(120, 120)], 14.0),
        ]
    }

    /// Undo and live preview rely on this: nothing is drawn outside bounds().
    #[test]
    fn shapes_stay_inside_their_bounds() {
        let shot = noise();
        for s in everything() {
            let mut d = shot.crop(&shot.bounds()).unwrap();
            s.draw(&mut d, &shot, &shot.bounds());
            let (b, mut changed) = (s.bounds(), 0);
            for y in 0..d.h {
                for x in 0..d.w {
                    if d.get(x, y) != shot.get(x, y) {
                        assert!(b.contains((x, y)), "{:?} drew at {x},{y} outside {b:?}", s.kind);
                        changed += 1;
                    }
                }
            }
            assert!(changed > 20, "{:?} drew nothing", s.kind);
        }
    }

    /// A copy of only part of the picture shows the same as the whole one.
    #[test]
    fn partial_copies_match() {
        let (shot, shapes) = (noise(), everything());
        let mut full = shot.crop(&shot.bounds()).unwrap();
        shapes.iter().for_each(|s| s.draw(&mut full, &shot, &shot.bounds()));
        for r in [R::new(0, 0, 64, 64), R::new(31, 17, 158, 131), R::new(90, 60, 200, 160)] {
            let mut part = Dib::part(&r).unwrap();
            unsafe { crate::gdi::blit(part.dc, &r, &shot, r.l, r.t) };
            shapes.iter().for_each(|s| s.draw(&mut part, &shot, &r));
            let same = (r.t..r.b).all(|y| (r.l..r.r).all(|x| part.get(x, y) == full.get(x, y)));
            assert!(same, "{r:?}");
        }
    }

    /// Redrawing any part must give the same pixels as drawing it all at once.
    #[test]
    fn partial_redraw_matches_full_draw() {
        let shot = noise();
        let mut full = shot.crop(&shot.bounds()).unwrap();
        let mut parts = shot.crop(&shot.bounds()).unwrap();
        for s in everything() {
            s.draw(&mut full, &shot, &shot.bounds());
            // Many small tiles, so that clips miss parts of a shape in every way.
            for y in (0..160).step_by(13) {
                for x in (0..200).step_by(17) {
                    let tile = R::new(x, y, x + 17, y + 13).intersect(&shot.bounds());
                    s.draw(&mut parts, &shot, &tile);
                }
            }
            let same = full.pixels().iter().zip(parts.pixels()).all(|(a, b)| (a ^ b) & 0xFF_FFFF == 0);
            assert!(same, "{:?}", s.kind);
        }
    }

    #[test]
    fn mosaic_hides_detail() {
        let shot = noise();
        let mut d = shot.crop(&shot.bounds()).unwrap();
        shape(Kind::Mosaic, &[(0, 0), (199, 159)], 20.0).draw(&mut d, &shot, &shot.bounds());
        let mut colors: Vec<u32> = d.pixels().to_vec();
        colors.sort();
        colors.dedup();
        assert!(colors.len() <= 80);
    }

    /// Point by point gives the same as all at once, also after a new size,
    /// and nothing of the picture is left where the brush went.
    #[test]
    fn smudge_grows_and_hides() {
        // Black and white stripes, as sharp as text can be.
        let mut shot = Dib::new(400, 200).unwrap();
        for (i, p) in shot.pixels_mut().iter_mut().enumerate() {
            *p = if i % 400 / 5 % 2 == 0 { 0xFFFFFF } else { 0 };
        }
        let pts = [(60, 100), (75, 98), (76, 98), (200, 104), (340, 100)];
        let mut live = shot.crop(&shot.bounds()).unwrap();
        let mut s = shape(Kind::Smudge, &pts[..1], 40.0);
        let from = s.extend(&shot);
        s.paint_from(from, &mut live);
        for p in &pts[1..] {
            s.pts.push(*p);
            let from = s.extend(&shot);
            s.paint_from(from, &mut live);
        }
        let draw = |s: &Shape| {
            let mut d = shot.crop(&shot.bounds()).unwrap();
            s.draw(&mut d, &shot, &shot.bounds());
            d.pixels().iter().map(|p| p & 0xFF_FFFF).collect::<Vec<_>>()
        };
        let grown: Vec<u32> = live.pixels().iter().map(|p| p & 0xFF_FFFF).collect();
        assert!(grown == draw(&s) && grown == draw(&shape(Kind::Smudge, &pts, 40.0)));
        s.size = 30.0;
        s.extend(&shot);
        assert!(draw(&s) == draw(&shape(Kind::Smudge, &pts, 30.0)));
        // The core, from the first point to the last, without a gap.
        for y in 90..110 {
            let row = &grown[y * 400 + 55..y * 400 + 345];
            let (lo, hi) = row.iter().fold((255, 0), |(l, h), p| (l.min(p & 0xFF), h.max(p & 0xFF)));
            assert!(hi - lo < 12, "row {y}: {lo} to {hi}");
        }
        // Across the rim the picture returns little by little.
        let mut kept: Vec<i32> = Vec::new();
        for y in 100..150 {
            let row = &grown[y * 400 + 150..y * 400 + 250];
            kept.push((row.iter().map(|p| p & 0xFF).max().unwrap() - row.iter().map(|p| p & 0xFF).min().unwrap()) as i32);
        }
        assert!(kept[49] == 255 && kept.windows(2).all(|w| (w[1] - w[0]).abs() < 40), "{kept:?}");
        // A single click covers, too.
        let dot = draw(&shape(Kind::Smudge, &[(200, 100)], 40.0));
        assert!((dot[100 * 400 + 197] & 0xFF).abs_diff(dot[100 * 400 + 202] & 0xFF) < 4);
    }

    /// Draws a smudge over a picture: SCENE=in.png OUT=out.png RADIUS=50
    /// STROKES="x,y x,y ..." with strokes separated by a slash.
    #[test]
    #[ignore = "a tool, not a check"]
    fn smudge_picture() {
        let var = |n: &str| std::env::var(n).unwrap();
        let mut r = png::Decoder::new(std::fs::File::open(var("SCENE")).unwrap()).read_info().unwrap();
        let mut buf = vec![0; r.output_buffer_size()];
        let i = r.next_frame(&mut buf).unwrap();
        let mut shot = Dib::new(i.width as i32, i.height as i32).unwrap();
        for (o, p) in shot.pixels_mut().iter_mut().zip(buf.chunks_exact(i.color_type.samples())) {
            *o = (p[0] as u32) << 16 | (p[1] as u32) << 8 | p[2] as u32;
        }
        let mut d = shot.crop(&shot.bounds()).unwrap();
        for stroke in var("STROKES").split('/') {
            let pts: Vec<(i32, i32)> =
                stroke.split_whitespace().map(|p| p.split_once(',').unwrap()).map(|(x, y)| (x.parse().unwrap(), y.parse().unwrap())).collect();
            shape(Kind::Smudge, &pts, var("RADIUS").parse().unwrap()).draw(&mut d, &shot, &shot.bounds());
        }
        let out = std::fs::File::create(var("OUT")).unwrap();
        crate::export::encode_png(&mut std::io::BufWriter::new(out), d.pixels(), d.w as u32, d.h as u32).unwrap();
    }

    /// The text tool starts out empty; this used to crash inside Windows.
    #[test]
    fn empty_text_draws_nothing() {
        let shot = noise();
        let mut d = shot.crop(&shot.bounds()).unwrap();
        let mut s = shape(Kind::Text, &[(50, 50)], 24.0);
        s.text.clear();
        s.remeasure();
        s.draw(&mut d, &shot, &shot.bounds());
        s.caret();
        assert!(d.pixels() == shot.pixels());
        assert_eq!(measure(&Font::smooth(20), ""), (0, 0));
    }

    #[test]
    fn off_screen_and_tiny_shapes_are_safe() {
        let shot = noise();
        let mut d = shot.crop(&shot.bounds()).unwrap();
        for k in [Kind::Rect, Kind::Ellipse, Kind::Arrow, Kind::Pen, Kind::Mosaic, Kind::Smear, Kind::Smudge, Kind::Text, Kind::Number] {
            for p in [[(-50, -50), (300, 300)], [(0, 0), (0, 0)], [(199, 159), (199, 159)], [(900, 900), (950, 950)]] {
                shape(k, &p, 9.0).draw(&mut d, &shot, &shot.bounds());
            }
        }
    }
}
