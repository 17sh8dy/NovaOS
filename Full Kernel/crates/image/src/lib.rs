//! Pictures from files nobody has checked: PNG, JPEG (baseline and progressive) and BMP, decoded with
//! integers only (the kernel is built without floating point), plus scaling.
//!
//! Every size is checked before memory is taken for it, and nothing here can read or write outside its
//! buffers: a broken or hostile file gives an error or a wrong picture, never more.

#![no_std]

extern crate alloc;

#[cfg(test)]
extern crate std;

use alloc::vec::Vec;

mod bmp;
pub mod inflate;
mod jpeg;
mod png;

/// The most pixels a picture may have (a 48-megapixel photo).
pub const MAX_PIXELS: usize = 50_000_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub w: usize,
    pub h: usize,
    /// `0x00RRGGBB`, row by row.
    pub px: Vec<u32>,
}

type Result<T> = core::result::Result<T, &'static str>;

/// Does this file name end like a picture this crate reads?
pub fn is_picture(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, e)| ["png", "jpg", "jpeg", "jfif", "bmp"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// Decodes a picture, whatever its name says it is. See-through parts are laid over `background`.
pub fn decode(d: &[u8], background: u32) -> Result<Image> {
    if d.starts_with(b"\x89PNG\r\n\x1a\n") {
        png::decode(d, background)
    } else if d.starts_with(&[0xFF, 0xD8]) {
        jpeg::decode(d)
    } else if d.starts_with(b"BM") {
        bmp::decode(d)
    } else if d.starts_with(b"RIFF") && d.get(8..12) == Some(b"WEBP") {
        Err("WebP pictures are not supported; save it as PNG or JPEG")
    } else if d.starts_with(b"GIF8") {
        Err("GIF pictures are not supported; save it as PNG or JPEG")
    } else if d.get(4..8) == Some(b"ftyp") {
        Err("HEIC and AVIF pictures are not supported; save it as PNG or JPEG")
    } else {
        Err("this is not a PNG, JPEG or BMP picture")
    }
}

/// The size a picture says it has, without decoding it.
pub fn size(d: &[u8]) -> Option<(usize, usize)> {
    let be = |i: usize, n: usize| d.get(i..i + n).map(|b| b.iter().fold(0usize, |a, b| a << 8 | *b as usize));
    let le = |i: usize| d.get(i..i + 4).map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]).unsigned_abs() as usize);
    if d.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some((be(16, 4)?, be(20, 4)?));
    }
    if d.starts_with(b"BM") {
        return Some((le(18)?, le(22)?));
    }
    if !d.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut i = 2;
    loop {
        match (*d.get(i)?, *d.get(i + 1)?) {
            (0xFF, 0xFF) => i += 1,
            (0xFF, 0xC0..=0xC3) => return Some((be(i + 7, 2)?, be(i + 5, 2)?)),
            (0xFF, 0x01 | 0xD0..=0xD8) => i += 2,
            (0xFF, 0xD9 | 0xDA) => return None,
            (0xFF, _) => i += 2 + be(i + 2, 2)?,
            _ => i += 1,
        }
    }
}

fn check_size(w: usize, h: usize) -> Result<()> {
    if w == 0 || h == 0 {
        return Err("the picture is empty");
    }
    if w.checked_mul(h).is_none_or(|n| n > MAX_PIXELS) {
        return Err("the picture has too many pixels");
    }
    Ok(())
}

/// Memory for `n` items, or an error instead of a crash when there is not enough.
fn room<T: Clone>(n: usize, v: T) -> Result<Vec<T>> {
    let mut out = Vec::new();
    out.try_reserve_exact(n).map_err(|_| "not enough memory for this picture")?;
    out.resize(n, v);
    Ok(out)
}

fn lay_over(rgb: (u8, u8, u8), a: u8, bg: u32) -> u32 {
    let mix = |c: u8, shift: u32| {
        let b = bg >> shift & 0xFF;
        (c as u32 * a as u32 + b * (255 - a as u32) + 127) / 255
    };
    mix(rgb.0, 16) << 16 | mix(rgb.1, 8) << 8 | mix(rgb.2, 0)
}

impl Image {
    /// Scaled to exactly `w` x `h`: averages when it gets smaller, blends neighbours when it gets larger.
    pub fn scaled(&self, w: usize, h: usize) -> Image {
        self.part(0, 0, self.w, self.h, w, h)
    }

    /// Fills `w` x `h` completely, cutting off what sticks out on two sides.
    pub fn cover(&self, w: usize, h: usize) -> Image {
        let (w, h) = (w.max(1), h.max(1));
        let (sw, sh) = if self.w * h > self.h * w { ((self.h * w / h).max(1), self.h) } else { (self.w, (self.w * h / w).max(1)) };
        self.part((self.w - sw) / 2, (self.h - sh) / 2, sw, sh, w, h)
    }

    /// The size this picture gets inside `w` x `h` with its shape kept (never larger than it is).
    pub fn fit(&self, w: usize, h: usize) -> (usize, usize) {
        fit(self.w, self.h, w, h)
    }

    fn part(&self, x0: usize, y0: usize, sw: usize, sh: usize, w: usize, h: usize) -> Image {
        // One direction after the other. Weights are in 1/256 of a source pixel.
        let steps = |from: usize, n: usize, to: usize| -> Vec<(usize, usize, u32, u32)> {
            // (first pixel, last pixel, weight of the first, weight of the last); those between count fully.
            (0..to)
                .map(|i| {
                    if n <= to {
                        // Between two neighbours, centre to centre.
                        let c = ((2 * i + 1) * n * 128 / to).saturating_sub(128);
                        let a = (c >> 8).min(n - 1);
                        let b = (a + 1).min(n - 1);
                        let f = (c & 255) as u32;
                        (from + a, from + b, 256 - f, f)
                    } else {
                        let (s, e) = (i * n * 256 / to, (i + 1) * n * 256 / to);
                        let (a, b) = (s >> 8, ((e - 1) >> 8).min(n - 1));
                        if a == b { (from + a, from + a, 256, 0) } else { (from + a, from + b, 256 - (s & 255) as u32, (e - (b << 8)) as u32) }
                    }
                })
                .collect()
        };
        let blend = |px: &mut dyn Iterator<Item = (u32, u32)>| -> u32 {
            let (mut r, mut g, mut b, mut n) = (0u64, 0u64, 0u64, 0u64);
            for (p, k) in px {
                let k = k as u64;
                r += (p >> 16 & 255) as u64 * k;
                g += (p >> 8 & 255) as u64 * k;
                b += (p & 255) as u64 * k;
                n += k;
            }
            let n = n.max(1);
            (((r + n / 2) / n) << 16 | ((g + n / 2) / n) << 8 | ((b + n / 2) / n)) as u32
        };
        let line = |(a, b, first, last): (usize, usize, u32, u32), get: &dyn Fn(usize) -> u32| {
            let mut it = (a..=b).map(|i| (get(i), if i == a { first } else if i == b { last } else { 256 }));
            if a == b { get(a) } else { blend(&mut it) }
        };
        let xs = steps(x0, sw, w);
        let mut mid = Vec::with_capacity(w * sh);
        for y in y0..y0 + sh {
            let row = &self.px[y * self.w..(y + 1) * self.w];
            mid.extend(xs.iter().map(|&s| line(s, &|i| row[i])));
        }
        let mut px = Vec::with_capacity(w * h);
        for s in steps(0, sh, h) {
            px.extend((0..w).map(|x| line(s, &|i| mid[i * w + x])));
        }
        Image { w, h, px }
    }
}

/// See [`Image::fit`].
pub fn fit(iw: usize, ih: usize, w: usize, h: usize) -> (usize, usize) {
    if iw <= w && ih <= h {
        return (iw, ih);
    }
    if iw * h > ih * w { (w, (ih * w / iw).max(1)) } else { ((iw * h / ih).max(1), h) }
}

#[cfg(test)]
mod tests;
