//! Drawing without a screen: a [`Canvas`] is a block of 0x00RRGGBB pixels in
//! memory with clipped drawing operations, and [`Rect`] is the rectangle maths
//! the desktop's damage tracking and hit testing are built on. The kernel
//! copies finished canvases to the framebuffer.
//!
//! No hardware access, so everything is unit-tested on the host.

#![no_std]

extern crate alloc;

#[cfg(test)]
extern crate std;

pub mod font;
mod ui;

pub use ui::*;

use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

/// Anti-aliased glyphs for printable ASCII at scales 1..=4 (made by `tools/make_font.py` from DejaVu Sans Mono;
/// see NOTICE-FONT.txt). Per scale `s`: 95 cells of (7s x 11s) coverage bytes.
static SMOOTH_FONT: &[u8] = include_bytes!("../smooth_font.bin");
const SMOOTH_W: i32 = 7;
const SMOOTH_H: i32 = 11;
const SMOOTH_MAX_SCALE: i32 = 4;

/// Whether text uses the smooth font (where it has the scale) instead of the 5x7 pixel font.
static SMOOTH: AtomicBool = AtomicBool::new(false);

/// Turns the smooth font on or off for everything drawn afterwards. Layout (cell and text sizes) follows,
/// so switch it before laying out a screen, not in the middle of one.
pub fn set_smooth(on: bool) {
    SMOOTH.store(on, Ordering::Relaxed);
}

pub fn smooth() -> bool {
    SMOOTH.load(Ordering::Relaxed)
}

/// True if text at `scale` is drawn with the smooth font.
fn smooth_at(scale: i32) -> bool {
    smooth() && (1..=SMOOTH_MAX_SCALE).contains(&scale)
}

/// Coverage bytes of `ch` at `scale` (a (7*scale) x (11*scale) cell), if the smooth font has it.
fn smooth_glyph(ch: char, scale: i32) -> Option<&'static [u8]> {
    let code = ch as u32;
    if !(0x20..=0x7E).contains(&code) || !(1..=SMOOTH_MAX_SCALE).contains(&scale) {
        return None;
    }
    let cell = |s: i32| (SMOOTH_W * s * SMOOTH_H * s) as usize;
    let before: usize = (1..scale).map(|s| 95 * cell(s)).sum();
    let at = before + (code - 0x20) as usize * cell(scale);
    SMOOTH_FONT.get(at..at + cell(scale))
}

/// A colour as 0x00RRGGBB.
pub type Color = u32;

pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
    (r as u32) << 16 | (g as u32) << 8 | b as u32
}

/// Mixes `a` and `b`: `t` = 0 gives `a`, 255 gives `b`.
pub const fn mix(a: Color, b: Color, t: u32) -> Color {
    // Red and blue are mixed together, green on its own; 255 becomes 256 so that the ends are exact.
    let t = t + (t >> 7);
    let rb = ((a & 0xFF00FF) * (256 - t) + (b & 0xFF00FF) * t) >> 8;
    let g = ((a & 0x00FF00) * (256 - t) + (b & 0x00FF00) * t) >> 8;
    (rb & 0xFF00FF) | (g & 0x00FF00)
}

/// A rectangle in pixels; may be partly or wholly off-canvas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    pub fn right(&self) -> i32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }

    /// The overlap of two rectangles (empty if they don't touch).
    pub fn intersect(&self, o: &Rect) -> Rect {
        let x = self.x.max(o.x);
        let y = self.y.max(o.y);
        let r = self.right().min(o.right());
        let b = self.bottom().min(o.bottom());
        if r <= x || b <= y { Rect::default() } else { Rect::new(x, y, r - x, b - y) }
    }

    pub fn intersects(&self, o: &Rect) -> bool {
        !self.intersect(o).is_empty()
    }

    /// The smallest rectangle holding both (an empty one is ignored).
    pub fn union(&self, o: &Rect) -> Rect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        let x = self.x.min(o.x);
        let y = self.y.min(o.y);
        Rect::new(x, y, self.right().max(o.right()) - x, self.bottom().max(o.bottom()) - y)
    }

    pub fn offset(&self, dx: i32, dy: i32) -> Rect {
        Rect::new(self.x + dx, self.y + dy, self.w, self.h)
    }

    /// Shrinks by `n` on every side.
    pub fn inset(&self, n: i32) -> Rect {
        Rect::new(self.x + n, self.y + n, self.w - 2 * n, self.h - 2 * n)
    }

    pub fn area(&self) -> i64 {
        if self.is_empty() { 0 } else { self.w as i64 * self.h as i64 }
    }
}

/// A block of pixels in memory.
#[derive(Clone)]
pub struct Canvas {
    w: usize,
    h: usize,
    px: Vec<Color>,
}

impl Canvas {
    pub fn new(w: usize, h: usize, fill: Color) -> Self {
        Self { w, h, px: vec![fill; w * h] }
    }

    pub fn width(&self) -> usize {
        self.w
    }

    pub fn height(&self) -> usize {
        self.h
    }

    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.w as i32, self.h as i32)
    }

    pub fn pixels(&self) -> &[Color] {
        &self.px
    }

    /// Row `y` from column `x0`, `n` pixels long (caller keeps it in bounds).
    pub fn span(&self, x0: usize, y: usize, n: usize) -> &[Color] {
        &self.px[y * self.w + x0..y * self.w + x0 + n]
    }

    pub fn get(&self, x: i32, y: i32) -> Option<Color> {
        self.bounds().contains(x, y).then(|| self.px[y as usize * self.w + x as usize])
    }

    pub fn put(&mut self, x: i32, y: i32, c: Color) {
        if self.bounds().contains(x, y) {
            self.px[y as usize * self.w + x as usize] = c;
        }
    }

    /// Fills `r` (clipped to the canvas).
    pub fn fill(&mut self, r: Rect, c: Color) {
        let r = r.intersect(&self.bounds());
        for y in r.y..r.bottom() {
            let start = y as usize * self.w + r.x as usize;
            self.px[start..start + r.w as usize].fill(c);
        }
    }

    /// Fills `r`, but only inside `clip`.
    pub fn fill_clipped(&mut self, r: Rect, c: Color, clip: Rect) {
        self.fill(r.intersect(&clip), c);
    }

    /// A one-pixel-wide frame along the inside of `r`.
    pub fn outline(&mut self, r: Rect, c: Color, clip: Rect) {
        self.fill_clipped(Rect::new(r.x, r.y, r.w, 1), c, clip);
        self.fill_clipped(Rect::new(r.x, r.bottom() - 1, r.w, 1), c, clip);
        self.fill_clipped(Rect::new(r.x, r.y, 1, r.h), c, clip);
        self.fill_clipped(Rect::new(r.right() - 1, r.y, 1, r.h), c, clip);
    }

    /// Copies `src_rect` of `src` so that its top-left lands at (`dx`, `dy`),
    /// only where it falls inside `clip` (and the canvas).
    pub fn blit(&mut self, src: &Canvas, src_rect: Rect, dx: i32, dy: i32, clip: Rect) {
        let src_rect = src_rect.intersect(&src.bounds());
        let dest = Rect::new(dx, dy, src_rect.w, src_rect.h).intersect(&clip).intersect(&self.bounds());
        if dest.is_empty() {
            return;
        }
        let (sx, sy) = (src_rect.x + dest.x - dx, src_rect.y + dest.y - dy);
        for row in 0..dest.h {
            let s = (sy + row) as usize * src.w + sx as usize;
            let d = (dest.y + row) as usize * self.w + dest.x as usize;
            self.px[d..d + dest.w as usize].copy_from_slice(&src.px[s..s + dest.w as usize]);
        }
    }

    /// A vertical gradient over the whole canvas.
    pub fn gradient(&mut self, top: Color, bottom: Color) {
        let h = self.h.max(2) - 1;
        for y in 0..self.h {
            let c = mix(top, bottom, (y * 255 / h) as u32);
            self.px[y * self.w..(y + 1) * self.w].fill(c);
        }
    }

    /// A four-pointed star centred at (cx, cy) with arm length `r`.
    pub fn star(&mut self, cx: i32, cy: i32, r: i32, c: Color) {
        let waist = (r / 5).max(1);
        for dy in -r..=r {
            for dx in -r..=r {
                if dx.abs() * dy.abs() <= waist * waist && dx.abs() + dy.abs() <= r {
                    self.put(cx + dx, cy + dy, c);
                }
            }
        }
    }

    /// Text at `scale`: the smooth font (cells of 7s x 11s) when it is on, else the 5x7 pixel font with each
    /// font pixel `scale` x `scale`. Clipped to `clip`.
    pub fn text(&mut self, x: i32, y: i32, scale: i32, c: Color, s: &str, clip: Rect) {
        let clip = clip.intersect(&self.bounds());
        let adv = cell_size(scale).0;
        for (i, ch) in s.chars().enumerate() {
            let ox = x + i as i32 * adv;
            if ox >= clip.right() {
                break;
            }
            if ox + adv <= clip.x {
                continue;
            }
            self.glyph(ox, y, scale, ch, c, None, clip);
        }
    }

    /// One character cell with its background.
    pub fn cell(&mut self, x: i32, y: i32, scale: i32, fg: Color, bg: Color, ch: char) {
        let (cw, chh) = cell_size(scale);
        self.fill(Rect::new(x, y, cw, chh), bg);
        let clip = self.bounds();
        self.glyph(x, y, scale, ch, fg, Some(bg), clip);
    }

    /// Draws one character whose cell has its top-left at (`ox`, `oy`). `bg` is what is under it when known
    /// (the smooth font then mixes against it exactly instead of reading the pixel back).
    #[allow(clippy::too_many_arguments)]
    fn glyph(&mut self, ox: i32, oy: i32, scale: i32, ch: char, c: Color, bg: Option<Color>, clip: Rect) {
        if smooth_at(scale) {
            let (cw, chh) = (SMOOTH_W * scale, SMOOTH_H * scale);
            if let Some(g) = smooth_glyph(ch, scale) {
                let area = Rect::new(ox, oy, cw, chh).intersect(&clip).intersect(&self.bounds());
                for y in area.y..area.bottom() {
                    let row = &g[((y - oy) * cw) as usize..][..cw as usize];
                    for x in area.x..area.right() {
                        let cov = row[(x - ox) as usize] as u32;
                        if cov == 0 {
                            continue;
                        }
                        match bg {
                            Some(b) => self.put(x, y, mix(b, c, cov)),
                            None => self.blend(x, y, c, cov),
                        }
                    }
                }
                return;
            }
            // A character the smooth font lacks: the pixel font, centred in the bigger cell.
            let g = font::glyph9(ch);
            let (dx, dy) = ((cw - font::WIDTH as i32 * scale) / 2, scale);
            for (row, bits) in g.iter().enumerate() {
                for col in 0..font::WIDTH {
                    if bits & (0x10 >> col) != 0 {
                        self.fill_clipped(Rect::new(ox + dx + col as i32 * scale, oy + dy + row as i32 * scale, scale, scale), c, clip);
                    }
                }
            }
            return;
        }
        let g = font::glyph9(ch);
        for (row, bits) in g.iter().enumerate() {
            for col in 0..font::WIDTH {
                if bits & (0x10 >> col) != 0 {
                    self.fill_clipped(Rect::new(ox + col as i32 * scale, oy + row as i32 * scale, scale, scale), c, clip);
                }
            }
        }
    }
}

/// Integer square root (floor).
fn isqrt(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    let mut x = n;
    let mut y = x.div_ceil(2);
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x
}

/// Coverage (0..=255) of the pixel at (`px`, `py`) by a quarter circle of `radius` whose centre is at
/// pixel-edge coordinates (`cx`, `cy`): 255 inside, 0 outside, graded across one pixel at the edge.
fn corner_coverage(px: i32, py: i32, cx: i32, cy: i32, radius: i32) -> u32 {
    // Sixteenths of a pixel; the pixel's centre is half a pixel in.
    let dx = (cx * 16 - (px * 16 + 8)) as i64;
    let dy = (cy * 16 - (py * 16 + 8)) as i64;
    let dist = isqrt((dx * dx + dy * dy) as u64) as i32;
    let c = (radius * 16 - dist + 8).clamp(0, 16);
    (c * 255 / 16) as u32
}

/// Coverage (0..=255) of the pixel at (`x`, `y`), which is inside `r`, by `r` with corners of radius `rad`.
pub(crate) fn round_coverage(x: i32, y: i32, r: Rect, rad: i32) -> u32 {
    let (left, top) = (x < r.x + rad, y < r.y + rad);
    if !(left || x >= r.right() - rad) || !(top || y >= r.bottom() - rad) {
        return 255;
    }
    corner_coverage(x, y, if left { r.x + rad } else { r.right() - rad }, if top { r.y + rad } else { r.bottom() - rad }, rad)
}

/// The four corner blocks of a rectangle, saved so a rounded shape can be cut out of what was drawn over them.
pub struct Corners {
    radius: i32,
    blocks: [Vec<Color>; 4],
}

impl Canvas {
    /// Blends `c` over the pixel at (`x`, `y`): `alpha` 0 leaves it, 255 replaces it.
    pub fn blend(&mut self, x: i32, y: i32, c: Color, alpha: u32) {
        if alpha == 0 || !self.bounds().contains(x, y) {
            return;
        }
        let i = y as usize * self.w + x as usize;
        self.px[i] = mix(self.px[i], c, alpha.min(255));
    }

    /// The corner rectangles of `r` (top-left, top-right, bottom-left, bottom-right), `radius` square each.
    fn corner_rects(r: Rect, radius: i32) -> [Rect; 4] {
        let rad = radius.min(r.w / 2).min(r.h / 2).max(0);
        [Rect::new(r.x, r.y, rad, rad), Rect::new(r.right() - rad, r.y, rad, rad), Rect::new(r.x, r.bottom() - rad, rad, rad), Rect::new(r.right() - rad, r.bottom() - rad, rad, rad)]
    }

    /// Remembers the pixels under the four corners of `r`, to be given to [`Canvas::round_corners`].
    pub fn save_corners(&self, r: Rect, radius: i32) -> Corners {
        let rects = Self::corner_rects(r, radius);
        let radius = rects[0].w;
        let mut blocks: [Vec<Color>; 4] = Default::default();
        for (b, cr) in blocks.iter_mut().zip(rects) {
            for y in cr.y..cr.bottom() {
                for x in cr.x..cr.right() {
                    b.push(self.get(x, y).unwrap_or(0));
                }
            }
        }
        Corners { radius, blocks }
    }

    /// Makes the corners of `r` round: outside the quarter circles the saved pixels come back, with a
    /// one-pixel soft edge. Call after drawing something that filled `r`, with the corners saved before.
    pub fn round_corners(&mut self, r: Rect, saved: &Corners) {
        let rad = saved.radius;
        if rad <= 0 {
            return;
        }
        let rects = Self::corner_rects(r, rad);
        // Circle centres in pixel-edge coordinates, one per corner.
        let centres = [(r.x + rad, r.y + rad), (r.right() - rad, r.y + rad), (r.x + rad, r.bottom() - rad), (r.right() - rad, r.bottom() - rad)];
        for k in 0..4 {
            let cr = rects[k];
            let (cx, cy) = centres[k];
            let mut i = 0;
            for y in cr.y..cr.bottom() {
                for x in cr.x..cr.right() {
                    let under = saved.blocks[k][i];
                    i += 1;
                    let cov = corner_coverage(x, y, cx, cy, rad);
                    if cov < 255
                        && let Some(now) = self.get(x, y)
                    {
                        self.put(x, y, mix(under, now, cov));
                    }
                }
            }
        }
    }

    /// Fills `r` with rounded corners (soft one-pixel edge), only inside `clip`.
    pub fn fill_round(&mut self, r: Rect, radius: i32, c: Color, clip: Rect) {
        self.tint_round(r, radius, c, 255, clip);
    }

    /// Blends `c` over a rounded rectangle by `amount`/255 (a translucent highlight), inside `clip`.
    pub fn tint_round(&mut self, r: Rect, radius: i32, c: Color, amount: u32, clip: Rect) {
        let rad = radius.min(r.w / 2).min(r.h / 2).max(0);
        let area = r.intersect(&clip).intersect(&self.bounds());
        for y in area.y..area.bottom() {
            // Only the corner columns of the top and bottom rows need the circle; the rest is a plain run.
            let corner_row = y < r.y + rad || y >= r.bottom() - rad;
            let (x0, x1) = if corner_row { ((r.x + rad).max(area.x), (r.right() - rad).min(area.right())) } else { (area.x, area.right()) };
            if corner_row {
                for x in (area.x..x0.min(area.right())).chain(x1.max(area.x)..area.right()) {
                    let cov = round_coverage(x, y, r, rad);
                    self.blend(x, y, c, amount * cov / 255);
                }
            }
            if x0 < x1 {
                let start = y as usize * self.w;
                let run = &mut self.px[start + x0 as usize..start + x1 as usize];
                if amount >= 255 {
                    run.fill(c);
                } else {
                    for p in run {
                        *p = mix(*p, c, amount);
                    }
                }
            }
        }
    }

    /// A soft shadow around the rounded rectangle `r`: black fading out over `spread` pixels (strongest,
    /// `strength`/255, right at the edge), drawn only where `clip` allows. The middle of `r` is
    /// skipped (the window is drawn over it), but not its last `radius` rows: a window sits a little higher than its
    /// shadow and would leave a bright line there.
    pub fn shadow(&mut self, r: Rect, radius: i32, spread: i32, strength: u32, clip: Rect) {
        let outer = Rect::new(r.x - spread, r.y - spread, r.w + 2 * spread, r.h + 2 * spread);
        let area = outer.intersect(&clip).intersect(&self.bounds());
        let rad = radius.min(r.w / 2).min(r.h / 2).max(0);
        // How dark it is `d` sixteenths of a pixel outside the shape: quadratic, strongest at the edge.
        let darkness = |d: i32| -> u32 {
            if d >= spread * 16 {
                return 0;
            }
            let t = (d.max(0) as i64) * 256 / (spread as i64 * 16);
            (strength as i64 * ((256 - t) * (256 - t) / 256) / 256) as u32
        };
        // The straight parts of the shape: columns between the corners, rows between the corners.
        let (cx0, cx1, cy0, cy1) = (r.x + rad, r.right() - rad, r.y + rad, r.bottom() - rad);
        for y in area.y..area.bottom() {
            let mid_row = y >= cy0 && y < cy1;
            let mut x = area.x;
            while x < area.right() {
                let mid_col = x >= cx0 && x < cx1;
                if mid_col {
                    // Above or below the shape the whole run is equally dark; inside it nothing is drawn.
                    let end = cx1.min(area.right());
                    let d = (r.y - y).max(y + 1 - r.bottom());
                    if d > 0 || y >= cy1 {
                        self.tint(Rect::new(x, y, end - x, 1), 0, darkness(d * 16 - 8), clip);
                    }
                    x = end;
                    continue;
                }
                let d = if mid_row {
                    (r.x - x).max(x + 1 - r.right()) * 16 - 8
                } else {
                    let dx = ((cx0 - x) * 16 - 8).max((x - cx1) * 16 + 8).max(0) as i64;
                    let dy = ((cy0 - y) * 16 - 8).max((y - cy1) * 16 + 8).max(0) as i64;
                    isqrt((dx * dx + dy * dy) as u64) as i32 - rad * 16
                };
                if !mid_row || d > 0 {
                    self.blend(x, y, 0, darkness(d));
                    x += 1;
                } else {
                    // Inside the shape, left or right of the middle columns.
                    x += 1;
                }
            }
        }
    }
}

/// Width in pixels of `s` at `scale`.
pub fn text_width(s: &str, scale: i32) -> i32 {
    let n = s.chars().count() as i32;
    if n == 0 {
        0
    } else if smooth_at(scale) {
        n * SMOOTH_W * scale
    } else {
        (n * (font::WIDTH as i32 + 1) - 1) * scale
    }
}

/// Height of a line of text (with descenders) at `scale`.
pub fn text_height(scale: i32) -> i32 {
    cell_size(scale).1
}

/// Size of a console cell at `scale`.
pub fn cell_size(scale: i32) -> (i32, i32) {
    if smooth_at(scale) { (SMOOTH_W * scale, SMOOTH_H * scale) } else { ((font::WIDTH as i32 + 1) * scale, (font::HEIGHT as i32 + 2) * scale) }
}

/// Cuts `s` to at most `max_px` wide at `scale`, ending in ".." if shortened.
pub fn fit(s: &str, scale: i32, max_px: i32) -> alloc::string::String {
    if text_width(s, scale) <= max_px {
        return alloc::string::String::from(s);
    }
    let per = cell_size(scale).0;
    let n = ((max_px / per) - 2).max(0) as usize;
    let mut out: alloc::string::String = s.chars().take(n).collect();
    out.push_str("..");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_maths() {
        let a = Rect::new(0, 0, 10, 10);
        let b = Rect::new(5, 5, 10, 10);
        assert_eq!(a.intersect(&b), Rect::new(5, 5, 5, 5));
        assert!(a.intersect(&Rect::new(10, 0, 5, 5)).is_empty(), "touching edges don't overlap");
        assert_eq!(a.union(&b), Rect::new(0, 0, 15, 15));
        assert_eq!(Rect::default().union(&b), b);
        assert!(a.contains(9, 9) && !a.contains(10, 9));
        assert_eq!(a.inset(2), Rect::new(2, 2, 6, 6));
        assert_eq!(b.offset(-5, 1), Rect::new(0, 6, 10, 10));
        assert_eq!(Rect::new(0, 0, -1, 5).area(), 0);
    }

    #[test]
    fn fill_is_clipped() {
        let mut c = Canvas::new(4, 4, 0);
        c.fill(Rect::new(-2, -2, 4, 4), 7);
        assert_eq!(c.get(0, 0), Some(7));
        assert_eq!(c.get(1, 1), Some(7));
        assert_eq!(c.get(2, 2), Some(0));
        c.fill(Rect::new(3, 3, 100, 100), 9);
        assert_eq!(c.get(3, 3), Some(9));
        assert_eq!(c.get(4, 4), None);
        c.fill_clipped(Rect::new(0, 0, 4, 4), 5, Rect::new(0, 3, 1, 1));
        assert_eq!(c.pixels().iter().filter(|&&p| p == 5).count(), 1);
    }

    #[test]
    fn blit_with_offsets_and_clip() {
        let mut src = Canvas::new(3, 3, 0);
        for y in 0..3 {
            for x in 0..3 {
                src.put(x, y, (y * 3 + x) as u32 + 1);
            }
        }
        let mut dst = Canvas::new(5, 5, 0);
        // Whole source at (-1, -1): only its bottom-right 2x2 lands.
        dst.blit(&src, src.bounds(), -1, -1, dst.bounds());
        assert_eq!(dst.get(0, 0), Some(5));
        assert_eq!(dst.get(1, 1), Some(9));
        assert_eq!(dst.get(2, 2), Some(0));
        // A clip lets through one pixel.
        let mut dst = Canvas::new(5, 5, 0);
        dst.blit(&src, src.bounds(), 2, 2, Rect::new(3, 3, 1, 1));
        assert_eq!(dst.pixels().iter().filter(|&&p| p != 0).count(), 1);
        assert_eq!(dst.get(3, 3), Some(5));
        // Part of the source.
        let mut dst = Canvas::new(5, 5, 0);
        dst.blit(&src, Rect::new(1, 1, 2, 1), 0, 4, dst.bounds());
        assert_eq!((dst.get(0, 4), dst.get(1, 4)), (Some(5), Some(6)));
    }

    #[test]
    fn colours() {
        assert_eq!(rgb(0x12, 0x34, 0x56), 0x123456);
        assert_eq!(mix(0, 0xFFFFFF, 0), 0);
        assert_eq!(mix(0, 0xFFFFFF, 255), 0xFFFFFF);
        assert_eq!(mix(0x000000, 0x0000FF, 128), 0x80);
        let mut c = Canvas::new(1, 3, 0);
        c.gradient(0x000000, 0xFF0000);
        assert_eq!((c.get(0, 0), c.get(0, 2)), (Some(0), Some(0xFF0000)));
    }

    #[test]
    fn text_draws_and_clips() {
        let mut c = Canvas::new(40, 12, 0);
        c.text(0, 0, 1, 1, "I", c.bounds());
        // 'I' is a vertical bar in column 2 with serifs: (2, 3) is lit.
        assert_eq!(c.get(2, 3), Some(1));
        let lit = c.pixels().iter().filter(|&&p| p == 1).count();
        assert!(lit > 5);
        let mut c2 = Canvas::new(40, 12, 0);
        c2.text(0, 0, 1, 1, "II", Rect::new(0, 0, 6, 12));
        assert_eq!(c2.pixels().iter().filter(|&&p| p == 1).count(), lit, "second glyph clipped away");
        assert_eq!(text_width("ab", 2), 22);
        assert_eq!(cell_size(2), (12, 18));
        assert_eq!(fit("hello world", 1, 30), "hel..");
        assert_eq!(fit("hi", 1, 30), "hi");
    }

    #[test]
    fn cell_paints_background() {
        let mut c = Canvas::new(6, 9, 0);
        c.cell(0, 0, 1, 1, 2, ' ');
        assert!(c.pixels().iter().all(|&p| p == 2));
    }

    #[test]
    fn smooth_font_data_is_complete_and_has_ink() {
        assert_eq!(SMOOTH_FONT.len(), 95 * (SMOOTH_W * SMOOTH_H) as usize * (1 + 4 + 9 + 16));
        for scale in 1..=SMOOTH_MAX_SCALE {
            let a = smooth_glyph('A', scale).unwrap();
            assert_eq!(a.len(), (SMOOTH_W * SMOOTH_H * scale * scale) as usize);
            assert!(a.iter().any(|&b| b > 200), "an A has solid ink at scale {scale}");
            assert!(smooth_glyph(' ', scale).unwrap().iter().all(|&b| b == 0), "a space is empty");
        }
        assert!(smooth_glyph('\u{e9}', 2).is_none() && smooth_glyph('A', 5).is_none());
    }

    #[test]
    fn rounded_fill_cuts_the_corners_and_keeps_the_middle() {
        let mut c = Canvas::new(40, 30, 0);
        c.fill_round(Rect::new(0, 0, 40, 30), 8, 0xFFFFFF, c.bounds());
        assert_eq!(c.get(20, 15), Some(0xFFFFFF));
        assert_eq!(c.get(20, 0), Some(0xFFFFFF), "the straight edge is full");
        assert_eq!(c.get(0, 0), Some(0), "the very corner is outside the circle");
        assert_eq!(c.get(39, 29), Some(0));
        let edge = c.get(1, 3).unwrap() & 0xFF;
        assert!(edge > 0 && edge < 0xFF || c.get(1, 3) == Some(0xFFFFFF) || c.get(1, 3) == Some(0), "soft or hard, never garbage");
    }

    #[test]
    fn corners_are_restored_after_a_square_fill() {
        let mut c = Canvas::new(50, 40, 0x102030);
        let r = Rect::new(5, 5, 40, 30);
        let saved = c.save_corners(r, 8);
        c.fill(r, 0xFFFFFF);
        c.round_corners(r, &saved);
        assert_eq!(c.get(5, 5), Some(0x102030), "the corner shows what was underneath");
        assert_eq!(c.get(44, 34), Some(0x102030));
        assert_eq!(c.get(25, 20), Some(0xFFFFFF));
        assert_eq!(c.get(25, 5), Some(0xFFFFFF), "straight edges stay");
    }

    #[test]
    fn shadow_fades_with_distance_and_leaves_the_inside_alone() {
        let mut c = Canvas::new(100, 100, 0xFFFFFF);
        let r = Rect::new(30, 30, 40, 40);
        c.shadow(r, 6, 12, 200, c.bounds());
        assert_eq!(c.get(50, 50), Some(0xFFFFFF), "under the window is untouched");
        let near = c.get(50, 29).unwrap() & 0xFF;
        let far = c.get(50, 22).unwrap() & 0xFF;
        assert!(near < far, "darker near the window ({near} < {far})");
        assert_eq!(c.get(50, 10), Some(0xFFFFFF), "beyond the spread nothing");
    }
}
