//! BMP: 1 to 32 bits per pixel, not compressed.

use crate::{Image, Result, check_size, room};

pub fn decode(d: &[u8]) -> Result<Image> {
    const SHORT: &str = "the BMP file ends early";
    let u32_at = |at: usize| d.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok_or(SHORT);
    let (data, head) = (u32_at(10)? as usize, u32_at(14)? as usize);
    if !(40..=124).contains(&head) {
        return Err("this kind of BMP is not known");
    }
    let (w, h) = (u32_at(18)? as i32, u32_at(22)? as i32);
    let (bits, packed) = ((u32_at(28)? & 0xFFFF) as usize, u32_at(30)?);
    if w <= 0 || h == 0 || h == i32::MIN {
        return Err("the picture is empty");
    }
    let (w, tall) = (w as usize, h.unsigned_abs() as usize);
    check_size(w, tall)?;
    // 3 = the masks are given; the usual ones for 32 bits are the same as without.
    let plain = packed == 0 || (packed == 3 && bits == 32 && u32_at(54)? == 0xFF_0000 && u32_at(58)? == 0xFF00);
    if !plain || !matches!(bits, 1 | 4 | 8 | 24 | 32) {
        return Err("this kind of BMP is not supported; save it as PNG or JPEG");
    }
    let stride = (w * bits).div_ceil(32) * 4;
    let mut px = room(w * tall, 0u32)?;
    for y in 0..tall {
        let from = data.checked_add(stride * if h > 0 { tall - 1 - y } else { y }).ok_or(SHORT)?;
        let row = d.get(from..from + (w * bits).div_ceil(8)).ok_or(SHORT)?;
        for (x, out) in px[y * w..(y + 1) * w].iter_mut().enumerate() {
            *out = if bits >= 24 {
                let p = &row[x * bits / 8..];
                (p[2] as u32) << 16 | (p[1] as u32) << 8 | p[0] as u32
            } else {
                let i = row[x * bits / 8] as usize >> (8 - bits - x * bits % 8) & ((1 << bits) - 1);
                u32_at(14 + head + 4 * i)? & 0xFF_FFFF
            };
        }
    }
    Ok(Image { w, h: tall, px })
}
