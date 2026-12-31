//! PNG: every colour type and depth, transparency, and interlacing.

use crate::{Image, Result, check_size, inflate, lay_over, room};
use alloc::vec::Vec;

const SHORT: &str = "the PNG file ends early";

fn be(d: &[u8], at: usize) -> Result<usize> {
    d.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize).ok_or(SHORT)
}

pub fn decode(d: &[u8], bg: u32) -> Result<Image> {
    let mut at = 8;
    let mut head: Option<(usize, usize, u8, u8, u8)> = None;
    let (mut palette, mut clear, mut packed): (&[u8], &[u8], Vec<u8>) = (&[], &[], Vec::new());
    // A picture whose end is missing still shows what is there.
    while let Ok(len) = be(d, at) {
        let kind = d.get(at + 4..at + 8).ok_or(SHORT)?;
        let end = at.checked_add(8).and_then(|s| s.checked_add(len)).ok_or(SHORT)?;
        let body = d.get(at + 8..end.min(d.len())).ok_or(SHORT)?;
        match kind {
            b"IHDR" if len == 13 && body.len() == 13 => {
                let (w, h) = (be(body, 0)?, be(body, 4)?);
                check_size(w, h)?;
                let ok = matches!((body[9], body[8]), (0, 1 | 2 | 4 | 8 | 16) | (3, 1 | 2 | 4 | 8) | (2 | 4 | 6, 8 | 16));
                if !ok || body[10] != 0 || body[11] != 0 || body[12] > 1 {
                    return Err("this kind of PNG is not known");
                }
                head = Some((w, h, body[8], body[9], body[12]));
            }
            b"PLTE" => palette = body,
            b"tRNS" => clear = body,
            b"IDAT" => packed.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
        at = end.checked_add(4).ok_or(SHORT)?;
    }
    let (w, h, depth, kind, interlaced) = head.ok_or("the PNG file has no header")?;
    let channels = match kind {
        0 | 3 => 1,
        4 => 2,
        2 => 3,
        _ => 4,
    };
    let bits = channels * depth as usize;
    let row_bytes = |w: usize| (w * bits).div_ceil(8);
    // (first x, first y, step x, step y) of each pass.
    const PASSES: [(usize, usize, usize, usize); 7] = [(0, 0, 8, 8), (4, 0, 8, 8), (0, 4, 4, 8), (2, 0, 4, 4), (0, 2, 2, 4), (1, 0, 2, 2), (0, 1, 1, 2)];
    let passes: &[(usize, usize, usize, usize)] = if interlaced == 1 { &PASSES } else { &[(0, 0, 1, 1)] };
    let size = |p: &(usize, usize, usize, usize)| ((w + p.2 - 1).saturating_sub(p.0) / p.2, (h + p.3 - 1).saturating_sub(p.1) / p.3);
    let total: usize = passes.iter().map(size).filter(|s| s.0 > 0).map(|(pw, ph)| ph * (1 + row_bytes(pw))).sum();
    let mut raw = inflate::zlib(&packed, total)?;
    drop(packed);
    raw.resize(total, 0);

    let mut px = room(w * h, bg & 0xFF_FFFF)?;
    let bpp = bits.div_ceil(8);
    let max = (1u32 << depth.min(8)) - 1;
    // The one colour that is see-through, in the depth of the file.
    let key = |i: usize| clear.get(2 * i..2 * i + 2).map(|b| (b[0] as u32) << 8 | b[1] as u32);
    let mut start = 0;
    for p in passes {
        let (pw, ph) = size(p);
        if pw == 0 {
            continue;
        }
        let stride = row_bytes(pw);
        for y in 0..ph {
            let (before, here) = raw.split_at_mut(start);
            let row = &mut here[..1 + stride];
            let up = if y > 0 { &before[start - stride..] } else { &[] };
            unfilter(row, up, bpp)?;
            let row = &row[1..];
            let sample = |i: usize| -> u32 {
                match depth {
                    8 => row[i] as u32,
                    16 => (row[2 * i] as u32) << 8 | row[2 * i + 1] as u32,
                    _ => row[i * depth as usize / 8] as u32 >> (8 - depth as usize - i * depth as usize % 8) & max,
                }
            };
            // To 8 bits per channel.
            let full = |v: u32| if depth == 16 { (v >> 8) as u8 } else { (v * 255 / max) as u8 };
            for x in 0..pw {
                let (rgb, a) = match kind {
                    0 => {
                        let v = sample(x);
                        let g = full(v);
                        ((g, g, g), if key(0) == Some(v) { 0 } else { 255 })
                    }
                    3 => {
                        let i = sample(x) as usize;
                        let c = palette.get(3 * i..3 * i + 3).unwrap_or(&[0, 0, 0]);
                        ((c[0], c[1], c[2]), clear.get(i).copied().unwrap_or(255))
                    }
                    4 => {
                        let g = full(sample(2 * x));
                        ((g, g, g), full(sample(2 * x + 1)))
                    }
                    2 => {
                        let v = [sample(3 * x), sample(3 * x + 1), sample(3 * x + 2)];
                        let hidden = !clear.is_empty() && (0..3).all(|i| key(i) == Some(v[i]));
                        ((full(v[0]), full(v[1]), full(v[2])), if hidden { 0 } else { 255 })
                    }
                    _ => ((full(sample(4 * x)), full(sample(4 * x + 1)), full(sample(4 * x + 2))), full(sample(4 * x + 3))),
                };
                px[(p.1 + y * p.3) * w + p.0 + x * p.2] = lay_over(rgb, a, bg);
            }
            start += 1 + stride;
        }
    }
    Ok(Image { w, h, px })
}

fn unfilter(row: &mut [u8], up: &[u8], bpp: usize) -> Result<()> {
    let kind = row[0];
    let row = &mut row[1..];
    let above = |i: usize| up.get(i).copied().unwrap_or(0);
    match kind {
        0 => {}
        1 => (bpp..row.len()).for_each(|i| row[i] = row[i].wrapping_add(row[i - bpp])),
        2 => (0..row.len()).for_each(|i| row[i] = row[i].wrapping_add(above(i))),
        3 => {
            for i in 0..row.len() {
                let left = if i >= bpp { row[i - bpp] } else { 0 };
                row[i] = row[i].wrapping_add(((left as u16 + above(i) as u16) / 2) as u8);
            }
        }
        4 => {
            for i in 0..row.len() {
                let (a, c) = if i >= bpp { (row[i - bpp] as i32, above(i - bpp) as i32) } else { (0, 0) };
                let b = above(i) as i32;
                let (pa, pb, pc) = ((b - c).abs(), (a - c).abs(), (a + b - 2 * c).abs());
                let best = if pa <= pb && pa <= pc { a } else if pb <= pc { b } else { c };
                row[i] = row[i].wrapping_add(best as u8);
            }
        }
        _ => return Err("bad PNG data (filter)"),
    }
    Ok(())
}
