//! What the desktop draws with besides the monospaced text: proportional labels (Inter), one-colour
//! icons (Lucide), and the blending operations behind translucency and animation.
//!
//! Both sets of bitmaps are made by `tools/make_ui_art.py`; the licences are in NOTICE-FONT.txt.
//! Sizes come in two steps: UI unit 1, and twice that for UI units 2 and up.

use crate::{Canvas, Color, Rect, mix};
use alloc::string::String;
use alloc::vec::Vec;

include!("icon_names.rs");

static UI_FONT: &[u8] = include_bytes!("../ui_font.bin");
static ICON_DATA: &[u8] = include_bytes!("../icons.bin");

/// A size and weight of the UI typeface.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Face {
    /// 14 px: captions and hints.
    Small,
    /// 16 px: most text.
    Body,
    /// 16 px semibold: buttons and row titles.
    Strong,
    /// 22 px: section titles.
    Title,
    /// 34 px: the headline of a page.
    Big,
    /// 84 px thin digits: the lock screen's clock.
    Clock,
    /// 14 px, every character as wide as the others: code on web pages.
    Mono,
}

struct FaceData {
    ascent: i32,
    line: i32,
    count: usize,
    table: usize,
}

struct Glyph {
    /// Advance in 1/64 pixel.
    advance: i32,
    left: i32,
    top: i32,
    w: i32,
    h: i32,
    data: &'static [u8],
}

fn u16_at(i: usize) -> usize {
    u16::from_le_bytes([UI_FONT[i], UI_FONT[i + 1]]) as usize
}
fn i16_at(i: usize) -> i32 {
    i16::from_le_bytes([UI_FONT[i], UI_FONT[i + 1]]) as i32
}
fn u32_at(i: usize) -> usize {
    u32::from_le_bytes([UI_FONT[i], UI_FONT[i + 1], UI_FONT[i + 2], UI_FONT[i + 3]]) as usize
}

const GLYPH_ENTRY: usize = 18;

fn face_data(face: Face, u: i32) -> FaceData {
    let at = 2 + 12 * (face as usize * 2 + usize::from(u >= 2));
    FaceData { ascent: u16_at(at + 2) as i32, line: u16_at(at + 4) as i32, count: u16_at(at + 6), table: u32_at(at + 8) }
}

fn glyph(f: &FaceData, ch: char) -> Option<Glyph> {
    let code = ch as usize;
    let entry = |i: usize| f.table + i * GLYPH_ENTRY;
    // Printable ASCII is stored first and in order; everything else is searched for.
    let guess = code.wrapping_sub(0x20);
    let i = if guess < f.count && u32_at(entry(guess)) == code { guess } else { (0..f.count).find(|&i| u32_at(entry(i)) == code)? };
    let e = entry(i);
    let (w, h) = (u16_at(e + 10), u16_at(e + 12));
    let start = f.table + f.count * GLYPH_ENTRY + u32_at(e + 14);
    Some(Glyph { advance: i16_at(e + 4), left: i16_at(e + 6), top: i16_at(e + 8), w: w as i32, h: h as i32, data: &UI_FONT[start..start + w * h] })
}

/// The glyph of `ch`, or of `?` for a character the typeface lacks.
fn glyph_or(f: &FaceData, ch: char) -> Option<Glyph> {
    glyph(f, ch).or_else(|| glyph(f, '?'))
}

/// Height of a line of `face`.
pub fn label_height(face: Face, u: i32) -> i32 {
    face_data(face, u).line
}

/// Width of `s` in 1/64 pixel (so that words can be added up without rounding each).
pub fn label_units(face: Face, u: i32, s: &str) -> i32 {
    let f = face_data(face, u);
    s.chars().filter_map(|c| glyph_or(&f, c)).map(|g| g.advance).sum()
}

/// The line above which letters stand, measured from the top of the line.
pub fn label_ascent(face: Face, u: i32) -> i32 {
    face_data(face, u).ascent
}

/// Width of `s` in pixels.
pub fn label_width(face: Face, u: i32, s: &str) -> i32 {
    let f = face_data(face, u);
    let sum: i32 = s.chars().filter_map(|c| glyph_or(&f, c)).map(|g| g.advance).sum();
    (sum + 32) >> 6
}

/// Cuts `s` to at most `max` pixels, ending in an ellipsis if shortened.
pub fn label_fit(face: Face, u: i32, s: &str, max: i32) -> String {
    if s.is_empty() || label_width(face, u, s) <= max {
        return String::from(s);
    }
    let f = face_data(face, u);
    let dots = glyph_or(&f, '\u{2026}').map_or(0, |g| g.advance);
    let mut out = String::new();
    let mut x = dots;
    for c in s.chars() {
        x += glyph_or(&f, c).map_or(0, |g| g.advance);
        if (x + 32) >> 6 > max {
            break;
        }
        out.push(c);
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('\u{2026}');
    out
}

/// Breaks `s` into lines of at most `max` pixels, between words where possible.
pub fn label_wrap(face: Face, u: i32, s: &str, max: i32) -> Vec<String> {
    let mut lines = Vec::new();
    for para in s.split('\n') {
        let mut line = String::new();
        for word in para.split(' ') {
            let with = if line.is_empty() { String::from(word) } else { alloc::format!("{line} {word}") };
            if line.is_empty() || label_width(face, u, &with) <= max {
                line = with;
            } else {
                lines.push(core::mem::replace(&mut line, String::from(word)));
            }
        }
        lines.push(line);
    }
    lines
}

/// The nearest stored icon size for `size` pixels at UI unit 1, and where its bitmaps start within one icon.
fn icon_slot(size: i32, u: i32) -> (i32, usize) {
    let want = ICON_SIZES.iter().position(|&s| s >= size).unwrap_or(ICON_SIZES.len() - 1);
    let mut at = 0;
    for (i, &s) in ICON_SIZES.iter().enumerate() {
        for k in [1, 2] {
            if i == want && k == if u >= 2 { 2 } else { 1 } {
                return (s * k, at);
            }
            at += (s * k * s * k) as usize;
        }
    }
    (0, 0)
}

/// Side in pixels of an icon drawn at `size`.
pub fn icon_side(size: i32, u: i32) -> i32 {
    icon_slot(size, u).0
}

impl Canvas {
    /// Blends coverage `data` (`w` wide) in colour `c` with its top-left at (`x`, `y`).
    fn mask(&mut self, x: i32, y: i32, (w, h): (i32, i32), data: &[u8], c: Color, clip: Rect) {
        let area = Rect::new(x, y, w, h).intersect(&clip).intersect(&self.bounds());
        for py in area.y..area.bottom() {
            let src = &data[((py - y) * w + area.x - x) as usize..][..area.w as usize];
            let start = py as usize * self.w + area.x as usize;
            for (d, &cov) in self.px[start..start + area.w as usize].iter_mut().zip(src) {
                match cov {
                    0 => {}
                    255 => *d = c,
                    _ => *d = mix(*d, c, cov as u32),
                }
            }
        }
    }

    /// Proportional text: (`x`, `y`) is the top-left of the line. Returns where it ends.
    #[allow(clippy::too_many_arguments)]
    pub fn label(&mut self, x: i32, y: i32, face: Face, u: i32, c: Color, s: &str, clip: Rect) -> i32 {
        let f = face_data(face, u);
        let mut pen = x * 64;
        if y >= clip.bottom() || y + f.line <= clip.y {
            return x + label_width(face, u, s);
        }
        for ch in s.chars() {
            let Some(g) = glyph_or(&f, ch) else { continue };
            self.mask(((pen + 32) >> 6) + g.left, y + g.top, (g.w, g.h), g.data, c, clip);
            pen += g.advance;
        }
        let _ = f.ascent;
        (pen + 32) >> 6
    }

    /// A label centred in `r` (shortened to fit).
    pub fn label_center(&mut self, r: Rect, face: Face, u: i32, c: Color, s: &str, clip: Rect) {
        let s = label_fit(face, u, s, r.w);
        let x = r.x + (r.w - label_width(face, u, &s)) / 2;
        self.label(x, r.y + (r.h - label_height(face, u)) / 2, face, u, c, &s, clip);
    }

    /// A label at the left of `r`, vertically centred (shortened to fit).
    pub fn label_left(&mut self, r: Rect, face: Face, u: i32, c: Color, s: &str, clip: Rect) {
        let s = label_fit(face, u, s, r.w);
        self.label(r.x, r.y + (r.h - label_height(face, u)) / 2, face, u, c, &s, clip);
    }

    /// An icon whose top-left is at (`x`, `y`); `size` is one of [`ICON_SIZES`] (at UI unit 1).
    #[allow(clippy::too_many_arguments)]
    pub fn icon(&mut self, x: i32, y: i32, icon: Icon, size: i32, u: i32, c: Color, clip: Rect) {
        let (side, at) = icon_slot(size, u);
        let per: usize = ICON_SIZES.iter().map(|&s| (s * s * 5) as usize).sum();
        let start = icon as usize * per + at;
        self.mask(x, y, (side, side), &ICON_DATA[start..start + (side * side) as usize], c, clip);
    }

    /// An icon in the middle of `r`.
    pub fn icon_center(&mut self, r: Rect, icon: Icon, size: i32, u: i32, c: Color, clip: Rect) {
        let side = icon_side(size, u);
        self.icon(r.x + (r.w - side) / 2, r.y + (r.h - side) / 2, icon, size, u, c, clip);
    }

    /// Blends `c` over every pixel of `r` by `amount`/255.
    pub fn tint(&mut self, r: Rect, c: Color, amount: u32, clip: Rect) {
        let r = r.intersect(&clip).intersect(&self.bounds());
        for y in r.y..r.bottom() {
            let start = y as usize * self.w + r.x as usize;
            for p in &mut self.px[start..start + r.w as usize] {
                *p = mix(*p, c, amount);
            }
        }
    }

    /// Copies `r` out of the canvas (clipped to it): what a fade needs to remember.
    pub fn copy_rect(&self, r: Rect) -> Canvas {
        let r = r.intersect(&self.bounds());
        let mut out = Canvas { w: r.w as usize, h: r.h as usize, px: Vec::with_capacity((r.w * r.h) as usize) };
        for y in r.y..r.bottom() {
            out.px.extend_from_slice(self.span(r.x as usize, y as usize, r.w as usize));
        }
        out
    }

    /// Draws `src` with its top-left at (`x`, `y`) and `alpha`/255 opacity (crossfades).
    pub fn blit_alpha(&mut self, src: &Canvas, x: i32, y: i32, alpha: u32, clip: Rect) {
        let r = Rect::new(x, y, src.w as i32, src.h as i32).intersect(&clip).intersect(&self.bounds());
        if r.is_empty() || alpha == 0 {
            return;
        }
        for row in r.y..r.bottom() {
            let from = src.span((r.x - x) as usize, (row - y) as usize, r.w as usize);
            let start = row as usize * self.w + r.x as usize;
            for (d, &s) in self.px[start..start + r.w as usize].iter_mut().zip(from) {
                *d = mix(*d, s, alpha);
            }
        }
    }

    /// Draws all of `src` scaled into `dst` with round corners and `alpha`/255 opacity (window animations).
    /// `smooth` averages neighbouring pixels; without it the nearest one is taken, which is quicker.
    pub fn blit_scaled(&mut self, src: &Canvas, dst: Rect, radius: i32, alpha: u32, smooth: bool, clip: Rect) {
        let area = dst.intersect(&clip).intersect(&self.bounds());
        if area.is_empty() || src.w == 0 || src.h == 0 {
            return;
        }
        // 16.16 steps through the source.
        let (sx, sy) = (((src.w as u64) << 16) / dst.w as u64, ((src.h as u64) << 16) / dst.h as u64);
        let rad = radius.min(dst.w / 2).min(dst.h / 2).max(0);
        for y in area.y..area.bottom() {
            let fy = ((y - dst.y) as u64 * sy + sy / 2).saturating_sub(0x8000 * u64::from(smooth));
            let (y0, ty) = ((fy >> 16) as usize, (fy >> 8 & 0xFF) as u32);
            let y0 = y0.min(src.h - 1);
            let r0 = &src.px[y0 * src.w..][..src.w];
            let r1 = &src.px[(y0 + 1).min(src.h - 1) * src.w..][..src.w];
            let start = y as usize * self.w;
            for x in area.x..area.right() {
                let fx = ((x - dst.x) as u64 * sx + sx / 2).saturating_sub(0x8000 * u64::from(smooth));
                let x0 = ((fx >> 16) as usize).min(src.w - 1);
                let c = if smooth {
                    let (x1, tx) = ((x0 + 1).min(src.w - 1), (fx >> 8 & 0xFF) as u32);
                    mix(mix(r0[x0], r0[x1], tx), mix(r1[x0], r1[x1], tx), ty)
                } else {
                    r0[x0]
                };
                let a = alpha * crate::round_coverage(x, y, dst, rad) / 255;
                let d = &mut self.px[start + x as usize];
                *d = if a >= 255 { c } else { mix(*d, c, a) };
            }
        }
    }

    /// Fills `r` with `src`, its shape kept and its middle shown (what sticks out on two sides is left out).
    pub fn cover(&mut self, src: &Canvas, r: Rect) {
        let (sw, sh, w, h) = (src.w as i64, src.h as i64, r.w as i64, r.h as i64);
        if sw * h <= 0 || sh * w <= 0 {
            return;
        }
        let full = if sw * h > sh * w { Rect::new(0, r.y, (sw * h / sh) as i32, r.h) } else { Rect::new(r.x, 0, r.w, (sh * w / sw) as i32) };
        let at = Rect::new(r.x + (r.w - full.w) / 2, r.y + (r.h - full.h) / 2, full.w, full.h);
        self.blit_scaled(src, at, 0, 255, at.w != src.w as i32, r);
    }

    /// A canvas of ready pixels (`0x00RRGGBB`, `w` in a row).
    pub fn from_pixels(w: usize, px: alloc::vec::Vec<Color>) -> Canvas {
        let h = px.len().checked_div(w).unwrap_or(0);
        Canvas { w, h, px }
    }

    /// A vertical gradient inside a rounded rectangle (app tiles, buttons).
    pub fn fill_round_gradient(&mut self, r: Rect, radius: i32, top: Color, bottom: Color, clip: Rect) {
        let rows = r.intersect(&clip).intersect(&self.bounds());
        for y in rows.y..rows.bottom() {
            let c = mix(top, bottom, ((y - r.y) * 255 / (r.h - 1).max(1)) as u32);
            self.fill_round(r, radius, c, Rect::new(rows.x, y, rows.w, 1));
        }
    }

    /// A one-`width` ring along the inside of a rounded rectangle.
    pub fn ring(&mut self, r: Rect, radius: i32, width: i32, c: Color, clip: Rect) {
        let rad = radius.min(r.w / 2).min(r.h / 2).max(0);
        let inner = r.inset(width);
        let area = r.intersect(&clip).intersect(&self.bounds());
        let edge = rad.max(width);
        for y in area.y..area.bottom() {
            let straight = y >= r.y + edge && y < r.bottom() - edge;
            let mut x = area.x;
            while x < area.right() {
                // Between the two sides of a middle row there is nothing to draw.
                if straight && x >= r.x + width && x < r.right() - width {
                    x = r.right() - width;
                    continue;
                }
                let a = crate::round_coverage(x, y, r, rad);
                let hole = if inner.contains(x, y) { crate::round_coverage(x, y, inner, (rad - width).max(0)) } else { 0 };
                self.blend(x, y, c, a.saturating_sub(hole));
                x += 1;
            }
        }
    }

    /// A soft round light: `c` strongest (`strength`/255) at the centre, gone at `radius`.
    pub fn glow(&mut self, cx: i32, cy: i32, radius: i32, c: Color, strength: u32) {
        let area = Rect::new(cx - radius, cy - radius, 2 * radius, 2 * radius).intersect(&self.bounds());
        let rr = (radius as i64 * radius as i64).max(1);
        for y in area.y..area.bottom() {
            for x in area.x..area.right() {
                let (dx, dy) = ((x - cx) as i64, (y - cy) as i64);
                let d = dx * dx + dy * dy;
                if d < rr {
                    // (1 - d²)² falls to zero without an edge; an ordered dither hides the steps between shades.
                    let t = ((rr - d) << 12) / rr;
                    let a = (((t * t) >> 12) * strength as i64 * 16) >> 12;
                    let a = (a as u32 + dither(x, y)) / 16;
                    self.blend(x, y, c, a.min(255));
                }
            }
        }
    }

    /// A vertical gradient over the whole canvas whose steps are dithered, so dark skies show no bands.
    pub fn sky(&mut self, top: Color, bottom: Color) {
        let h = (self.h.max(2) - 1) as u32;
        for y in 0..self.h {
            for x in 0..self.w {
                let ch = |s: u32| {
                    let (a, b) = ((top >> s) & 0xFF, (bottom >> s) & 0xFF);
                    let v = (a * 16 * (h - y as u32) + b * 16 * y as u32) / h;
                    ((v + dither(x as i32, y as i32)) / 16).min(255) << s
                };
                self.px[y * self.w + x] = ch(16) | ch(8) | ch(0);
            }
        }
    }

    /// A strongly blurred copy (frosted-glass backgrounds): shrunk to a quarter, box-blurred, enlarged again.
    pub fn blurred(&self) -> Canvas {
        const N: usize = 4;
        let (w, h) = (self.w.div_ceil(N).max(1), self.h.div_ceil(N).max(1));
        let mut small = Canvas::new(w, h, 0);
        for y in 0..h {
            for x in 0..w {
                let (mut r, mut g, mut b, mut n) = (0, 0, 0, 0);
                for sy in (y * N..((y + 1) * N).min(self.h)).step_by(2) {
                    for sx in (x * N..((x + 1) * N).min(self.w)).step_by(2) {
                        let p = self.px[sy * self.w + sx];
                        r += p >> 16 & 0xFF;
                        g += p >> 8 & 0xFF;
                        b += p & 0xFF;
                        n += 1;
                    }
                }
                let n = n.max(1);
                small.px[y * w + x] = (r / n) << 16 | (g / n) << 8 | (b / n);
            }
        }
        for _ in 0..2 {
            small.box_blur(6, false);
            small.box_blur(6, true);
        }
        let mut out = Canvas::new(self.w, self.h, 0);
        let all = out.bounds();
        out.blit_scaled(&small, all, 0, 255, true, all);
        out
    }

    /// One pass of a running-average blur along the rows (or columns).
    fn box_blur(&mut self, radius: usize, vertical: bool) {
        let (lines, len, step) = if vertical { (self.w, self.h, self.w) } else { (self.h, self.w, 1) };
        let mut line: Vec<Color> = Vec::with_capacity(len);
        for l in 0..lines {
            let base = if vertical { l } else { l * self.w };
            line.clear();
            line.extend((0..len).map(|i| self.px[base + i * step]));
            let at = |i: isize| line[i.clamp(0, len as isize - 1) as usize];
            let n = 2 * radius as u32 + 1;
            let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
            for i in -(radius as isize)..=radius as isize {
                let p = at(i);
                r += p >> 16 & 0xFF;
                g += p >> 8 & 0xFF;
                b += p & 0xFF;
            }
            for i in 0..len {
                self.px[base + i * step] = (r / n) << 16 | (g / n) << 8 | (b / n);
                let (inn, out) = (at(i as isize + radius as isize + 1), at(i as isize - radius as isize));
                r = r + (inn >> 16 & 0xFF) - (out >> 16 & 0xFF);
                g = g + (inn >> 8 & 0xFF) - (out >> 8 & 0xFF);
                b = b + (inn & 0xFF) - (out & 0xFF);
            }
        }
    }
}

/// A 4x4 ordered dither threshold, 0..16.
fn dither(x: i32, y: i32) -> u32 {
    const M: [u32; 16] = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];
    M[((y & 3) * 4 + (x & 3)) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    const FACES: [Face; 7] = [Face::Small, Face::Body, Face::Strong, Face::Title, Face::Big, Face::Clock, Face::Mono];

    #[test]
    fn every_face_has_its_letters() {
        for u in [1, 2] {
            for face in FACES {
                let f = face_data(face, u);
                assert!(f.line > f.ascent && f.ascent > 0);
                let sample: &str = if face == Face::Clock { "0123456789:AP" } else { "Aqg0~'\u{2026}\u{2022}" };
                for c in sample.chars() {
                    let g = glyph(&f, c).unwrap_or_else(|| panic!("{face:?} lacks {c}"));
                    assert!(g.advance > 0 && g.w > 0 && g.data.iter().any(|&b| b > 150), "{face:?} {c}");
                    assert!(g.top >= 0 && g.top + g.h <= f.line + 4, "{face:?} {c} stays in its line");
                }
            }
        }
        assert!(label_height(Face::Body, 2) > label_height(Face::Body, 1));
    }

    #[test]
    fn labels_measure_fit_and_wrap() {
        let w = label_width(Face::Body, 1, "Settings");
        assert!(w > label_width(Face::Body, 1, "Set") && label_width(Face::Body, 1, "") == 0);
        assert!(label_width(Face::Body, 1, "iii") < label_width(Face::Body, 1, "WWW"), "proportional");
        let cut = label_fit(Face::Body, 1, "A rather long title", 60);
        assert!(cut.ends_with('\u{2026}') && label_width(Face::Body, 1, &cut) <= 60, "{cut}");
        assert_eq!(label_fit(Face::Body, 1, "Hi", 60), "Hi");
        let lines = label_wrap(Face::Body, 1, "one two three four five six\nseven", 80);
        assert!(lines.len() > 2 && lines.iter().all(|l| label_width(Face::Body, 1, l) <= 80));
        assert_eq!(lines.last().unwrap(), "seven");
        // An unknown character shows as '?', never as nothing.
        assert_eq!(label_width(Face::Body, 1, "\u{4e2d}"), label_width(Face::Body, 1, "?"));
    }

    #[test]
    fn labels_and_icons_draw_inside_the_clip() {
        let mut c = Canvas::new(200, 60, 0);
        let clip = Rect::new(0, 0, 40, 60);
        let end = c.label(4, 4, Face::Strong, 1, 0xFFFFFF, "Welcome", clip);
        assert!(end > 40);
        assert!(c.pixels().contains(&0xFFFFFF));
        for y in 0..60 {
            assert!((40..200).all(|x| c.get(x, y) == Some(0)));
        }
        let mut c = Canvas::new(80, 80, 0);
        c.icon(2, 2, Icon::Compass, 32, 2, 0x00FF00, c.bounds());
        assert!(c.pixels().iter().filter(|&&p| p == 0x00FF00).count() > 50);
        assert_eq!((icon_side(18, 1), icon_side(18, 2), icon_side(99, 1)), (18, 36, 32));
        assert_eq!(ICON_DATA.len(), ICON_COUNT * ICON_SIZES.iter().map(|s| (s * s * 5) as usize).sum::<usize>());
    }

    #[test]
    fn fades_go_from_the_old_picture_to_the_new() {
        let mut c = Canvas::new(20, 20, 0x000000);
        let r = Rect::new(5, 5, 10, 10);
        let under = c.copy_rect(r);
        for (alpha, want) in [(0, 0x000000), (255, 0xFFFFFF)] {
            c.fill(r, 0xFFFFFF);
            c.blit_alpha(&under, r.x, r.y, 255 - alpha, r);
            assert_eq!(c.get(8, 8), Some(want));
        }
        c.fill(r, 0xFFFFFF);
        c.blit_alpha(&under, r.x, r.y, 128, r);
        let mid = c.get(8, 8).unwrap() & 0xFF;
        assert!((120..=136).contains(&mid));
        assert_eq!(c.get(2, 2), Some(0));
    }

    #[test]
    fn scaling_keeps_the_picture() {
        let mut src = Canvas::new(10, 10, 0xFF0000);
        src.fill(Rect::new(5, 0, 5, 10), 0x0000FF);
        for smooth in [false, true] {
            let mut c = Canvas::new(40, 40, 0);
            c.blit_scaled(&src, Rect::new(0, 0, 40, 40), 0, 255, smooth, c.bounds());
            assert_eq!((c.get(2, 20), c.get(37, 20)), (Some(0xFF0000), Some(0x0000FF)));
            // The same size gives the same pixels.
            let mut same = Canvas::new(10, 10, 0);
            same.blit_scaled(&src, Rect::new(0, 0, 10, 10), 0, 255, smooth, same.bounds());
            assert_eq!(same.pixels(), src.pixels());
        }
        let mut c = Canvas::new(40, 40, 0);
        c.blit_scaled(&src, Rect::new(0, 0, 40, 40), 10, 255, false, c.bounds());
        assert_eq!(c.get(0, 0), Some(0), "round corners");
    }

    #[test]
    fn blur_and_sky_keep_the_overall_colour() {
        let mut c = Canvas::new(64, 64, 0);
        c.sky(0x101010, 0x303030);
        let avg = |c: &Canvas| c.pixels().iter().map(|p| (p & 0xFF) as u64).sum::<u64>() / c.pixels().len() as u64;
        let b = c.blurred();
        assert!(avg(&b).abs_diff(avg(&c)) <= 2);
        let flat = Canvas::new(30, 30, 0x445566).blurred();
        assert!(flat.pixels().iter().all(|&p| p == 0x445566), "a flat picture stays flat");
        let mut g = Canvas::new(64, 64, 0);
        g.glow(32, 32, 30, 0xFFFFFF, 200);
        assert!(g.get(32, 32).unwrap() & 0xFF > 150 && g.get(0, 0) == Some(0));
    }

    #[test]
    fn rings_are_hollow() {
        let mut c = Canvas::new(40, 40, 0);
        c.ring(Rect::new(0, 0, 40, 40), 8, 2, 0xFFFFFF, c.bounds());
        assert_eq!((c.get(20, 0), c.get(20, 1), c.get(20, 2)), (Some(0xFFFFFF), Some(0xFFFFFF), Some(0)));
        assert_eq!((c.get(20, 20), c.get(0, 0), c.get(39, 20)), (Some(0), Some(0), Some(0xFFFFFF)));
    }
}
