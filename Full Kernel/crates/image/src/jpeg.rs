//! JPEG: baseline and progressive, grey and colour, any subsampling, and the turn a camera notes down.

use crate::{Image, Result, check_size, room};
use alloc::vec::Vec;

const SHORT: &str = "the JPEG file ends early";
const BAD: &str = "bad JPEG data";

const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52,
    45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

struct Huff {
    /// For the next 9 bits: length << 8 | value, or 0 if the code is longer.
    fast: [u16; 512],
    /// The first code after those of each length (left-aligned in 16 bits), and what to add to get the value's index.
    max: [u32; 18],
    delta: [i32; 17],
    values: Vec<u8>,
}

impl Huff {
    fn new(counts: &[u8], values: &[u8]) -> Result<Self> {
        let mut h = Huff { fast: [0; 512], max: [0; 18], delta: [0; 17], values: values.into() };
        let (mut code, mut k) = (0u32, 0usize);
        for l in 1..=16 {
            h.delta[l] = k as i32 - code as i32;
            for _ in 0..counts[l - 1] {
                if l <= 9 {
                    let at = (code as usize) << (9 - l);
                    h.fast.get_mut(at..at + (1 << (9 - l))).ok_or(BAD)?.fill((l as u16) << 8 | values[k] as u16);
                }
                code += 1;
                k += 1;
            }
            if code > 1 << l {
                return Err(BAD);
            }
            h.max[l] = code << (16 - l);
            code <<= 1;
        }
        h.max[17] = u32::MAX;
        Ok(h)
    }
}

/// The bits of a scan. After the data ends (or a marker comes) they are all zero.
struct Bits<'a> {
    d: &'a [u8],
    at: usize,
    buf: u32,
    n: u32,
}

impl Bits<'_> {
    fn fill(&mut self) {
        while self.n <= 24 {
            let mut b = self.d.get(self.at).copied().unwrap_or(0) as u32;
            if b == 0xFF {
                if self.d.get(self.at + 1) == Some(&0) {
                    self.at += 2;
                } else {
                    b = 0; // a marker: stay before it
                }
            } else if self.at < self.d.len() {
                self.at += 1;
            }
            self.buf |= b << (24 - self.n);
            self.n += 8;
        }
    }

    fn take(&mut self, n: u32) -> i32 {
        if n == 0 {
            return 0;
        }
        if self.n < n {
            self.fill();
        }
        let v = self.buf >> (32 - n);
        self.buf <<= n;
        self.n -= n;
        v as i32
    }

    /// A signed number of `n` bits the way JPEG writes them.
    fn signed(&mut self, n: u32) -> i32 {
        let v = self.take(n);
        if n > 0 && v < 1 << (n - 1) { v - (1 << n) + 1 } else { v }
    }

    fn symbol(&mut self, h: &Huff) -> Result<u8> {
        if self.n < 16 {
            self.fill();
        }
        let f = h.fast[(self.buf >> 23) as usize];
        if f != 0 {
            self.take((f >> 8) as u32);
            return Ok(f as u8);
        }
        let top = self.buf >> 16;
        let l = (1..=17).find(|&l| top < h.max[l]).unwrap_or(17);
        if l > 16 {
            return Err(BAD);
        }
        let i = (self.buf >> (32 - l)) as i32 + h.delta[l];
        self.take(l as u32);
        h.values.get(i as usize).copied().ok_or(BAD)
    }

    /// Goes to the restart marker that has to be next. False if there is none.
    fn restart(&mut self) -> bool {
        (self.buf, self.n) = (0, 0);
        while let Some(&b) = self.d.get(self.at) {
            if b == 0xFF {
                match self.d.get(self.at + 1) {
                    Some(0xD0..=0xD7) => {
                        self.at += 2;
                        return true;
                    }
                    Some(0 | 0xFF) => {}
                    _ => return false,
                }
            }
            self.at += 1;
        }
        false
    }
}

struct Comp {
    id: u8,
    h: usize,
    v: usize,
    tq: usize,
    dc: usize,
    ac: usize,
    pred: i32,
    /// Blocks stored per row and rows (whole MCUs).
    bw: usize,
    bh: usize,
    /// Blocks that hold a part of the picture (scans of one component have only these).
    cw: usize,
    ch: usize,
    coef: Vec<i16>,
}

struct Scan {
    from: usize,
    to: usize,
    high: u32,
    low: u32,
    /// Blocks still to skip in a run of ended ones.
    eob: i32,
}

pub fn decode(d: &[u8]) -> Result<Image> {
    let mut quant = [[1u16; 64]; 4];
    let mut dc: [Option<Huff>; 4] = [const { None }; 4];
    let mut ac: [Option<Huff>; 4] = [const { None }; 4];
    let mut comps: Vec<Comp> = Vec::new();
    let (mut w, mut h, mut restart, mut progressive) = (0usize, 0usize, 0usize, false);
    let (mut adobe, mut turn, mut scans) = (None, 1u8, 0);
    let mut at = 2;
    loop {
        // To the next marker.
        while d.get(at).is_some_and(|&b| b != 0xFF) {
            at += 1;
        }
        while d.get(at) == Some(&0xFF) {
            at += 1;
        }
        let Some(&m) = d.get(at) else { break };
        at += 1;
        if m == 0xD9 {
            break;
        }
        if matches!(m, 0 | 1 | 0xD0..=0xD8) {
            continue;
        }
        let len = d.get(at..at + 2).map(|b| (b[0] as usize) << 8 | b[1] as usize).ok_or(SHORT)?;
        let s = d.get(at + 2..at + len.max(2)).ok_or(SHORT)?;
        at += len.max(2);
        match m {
            0xDB => {
                let mut s = s;
                while let [pt, rest @ ..] = s {
                    let wide = pt >> 4 != 0;
                    let n = if wide { 128 } else { 64 };
                    let t = rest.get(..n).ok_or(SHORT)?;
                    let q = quant.get_mut((pt & 15) as usize).ok_or(BAD)?;
                    for i in 0..64 {
                        q[ZIGZAG[i] as usize] = if wide { (t[2 * i] as u16) << 8 | t[2 * i + 1] as u16 } else { t[i] as u16 };
                    }
                    s = &rest[n..];
                }
            }
            0xC4 => {
                let mut s = s;
                while !s.is_empty() {
                    let counts = s.get(1..17).ok_or(SHORT)?;
                    let n: usize = counts.iter().map(|&c| c as usize).sum();
                    let t = Huff::new(counts, s.get(17..17 + n).ok_or(SHORT)?)?;
                    let set = if s[0] >> 4 == 0 { &mut dc } else { &mut ac };
                    *set.get_mut((s[0] & 15) as usize).ok_or(BAD)? = Some(t);
                    s = &s[17 + n..];
                }
            }
            0xDD => restart = s.get(..2).map(|b| (b[0] as usize) << 8 | b[1] as usize).ok_or(SHORT)?,
            0xE1 if s.starts_with(b"Exif\0\0") => turn = orientation(&s[6..]).unwrap_or(1),
            0xEE if s.starts_with(b"Adobe") => adobe = s.get(11).copied(),
            0xC0..=0xC2 => {
                if !comps.is_empty() || s.len() < 6 {
                    return Err(BAD);
                }
                if s[0] != 8 {
                    return Err("this kind of JPEG is not supported");
                }
                progressive = m == 0xC2;
                (h, w) = ((s[1] as usize) << 8 | s[2] as usize, (s[3] as usize) << 8 | s[4] as usize);
                check_size(w, h)?;
                let n = s[5] as usize;
                if !matches!(n, 1 | 3) {
                    return Err("JPEG pictures for printing (CMYK) are not supported");
                }
                let list = s.get(6..6 + 3 * n).ok_or(SHORT)?;
                let (mut hm, mut vm) = (1, 1);
                for c in list.chunks_exact(3) {
                    let (ch, cv) = ((c[1] >> 4) as usize, (c[1] & 15) as usize);
                    if !(1..=4).contains(&ch) || !(1..=4).contains(&cv) || c[2] > 3 {
                        return Err(BAD);
                    }
                    (hm, vm) = (hm.max(ch), vm.max(cv));
                }
                for c in list.chunks_exact(3) {
                    // One component alone is stored without grouping.
                    let (ch, cv) = if n == 1 { (1, 1) } else { ((c[1] >> 4) as usize, (c[1] & 15) as usize) };
                    let (hm, vm) = if n == 1 { (1, 1) } else { (hm, vm) };
                    let (bw, bh) = (w.div_ceil(8 * hm) * ch, h.div_ceil(8 * vm) * cv);
                    comps.push(Comp {
                        id: c[0],
                        h: ch,
                        v: cv,
                        tq: c[2] as usize,
                        dc: 0,
                        ac: 0,
                        pred: 0,
                        bw,
                        bh,
                        cw: (w * ch).div_ceil(8 * hm),
                        ch: (h * cv).div_ceil(8 * vm),
                        coef: room(bw * bh * 64, 0i16)?,
                    });
                }
            }
            0xC3 | 0xC5..=0xCF => return Err("this kind of JPEG is not supported"),
            0xDA => {
                let n = *s.first().ok_or(SHORT)? as usize;
                if comps.is_empty() || !(1..=comps.len()).contains(&n) || s.len() < 4 + 2 * n {
                    return Err(BAD);
                }
                // A file made of endless scans would keep the PC busy for hours.
                scans += 1;
                if scans > 100 {
                    return Err(BAD);
                }
                let mut which = Vec::new();
                for p in s[1..1 + 2 * n].chunks_exact(2) {
                    let i = comps.iter().position(|c| c.id == p[0]).ok_or(BAD)?;
                    if p[1] >> 4 > 3 || p[1] & 15 > 3 || which.contains(&i) {
                        return Err(BAD);
                    }
                    (comps[i].dc, comps[i].ac) = ((p[1] >> 4) as usize, (p[1] & 15) as usize);
                    which.push(i);
                }
                let e = &s[1 + 2 * n..];
                let mut scan = if progressive {
                    Scan { from: e[0] as usize, to: e[1] as usize, high: (e[2] >> 4) as u32, low: (e[2] & 15) as u32, eob: 0 }
                } else {
                    Scan { from: 0, to: 63, high: 0, low: 0, eob: 0 }
                };
                if scan.to > 63 || scan.from > scan.to || scan.low > 13 || (progressive && scan.from == 0 && scan.to != 0) || (progressive && scan.from > 0 && n != 1) {
                    return Err(BAD);
                }
                let mut b = Bits { d, at, buf: 0, n: 0 };
                read_scan(&mut b, &mut comps, &which, &mut scan, progressive, restart, &dc, &ac)?;
                at = b.at;
            }
            _ => {}
        }
    }
    if comps.is_empty() || scans == 0 {
        return Err("the JPEG file has no picture");
    }
    let img = assemble(w, h, &mut comps, &quant, adobe)?;
    Ok(turned(img, turn))
}

#[allow(clippy::too_many_arguments)]
fn read_scan(b: &mut Bits, comps: &mut [Comp], which: &[usize], scan: &mut Scan, progressive: bool, restart: usize, dc: &[Option<Huff>; 4], ac: &[Option<Huff>; 4]) -> Result<()> {
    for c in comps.iter_mut() {
        c.pred = 0;
    }
    let (mw, mh) = if let &[i] = which { (comps[i].cw, comps[i].ch) } else { (comps[0].bw / comps[0].h, comps[0].bh / comps[0].v) };
    let mut left = restart;
    for my in 0..mh {
        for mx in 0..mw {
            if restart > 0 {
                if left == 0 {
                    if !b.restart() {
                        return Ok(()); // the rest is missing: show what there is
                    }
                    for c in comps.iter_mut() {
                        c.pred = 0;
                    }
                    scan.eob = 0;
                    left = restart;
                }
                left -= 1;
            }
            for &i in which {
                let c = &mut comps[i];
                let (ch, cv) = if which.len() == 1 { (1, 1) } else { (c.h, c.v) };
                for y in 0..cv {
                    for x in 0..ch {
                        let at = ((my * cv + y) * c.bw + mx * ch + x) * 64;
                        let (dt, at_, pred) = (&dc[c.dc], &ac[c.ac], &mut c.pred);
                        let block = &mut c.coef[at..at + 64];
                        let done = if !progressive {
                            baseline(b, block, dt.as_ref().ok_or(BAD)?, at_.as_ref().ok_or(BAD)?, pred)
                        } else if scan.from == 0 {
                            first_dc(b, block, dt.as_ref(), pred, scan)
                        } else {
                            progressive_ac(b, block, at_.as_ref().ok_or(BAD)?, scan)
                        };
                        // Damaged data: keep what was read. A truncated download is still worth a look.
                        if done.is_err() {
                            return Ok(());
                        }
                    }
                }
            }
        }
        if b.at >= b.d.len() && b.buf == 0 {
            return Ok(());
        }
    }
    Ok(())
}

fn baseline(b: &mut Bits, block: &mut [i16], dc: &Huff, ac: &Huff, pred: &mut i32) -> Result<()> {
    let n = b.symbol(dc)? as u32;
    *pred = pred.wrapping_add(b.signed(n.min(15)));
    block[0] = *pred as i16;
    let mut k = 1;
    while k < 64 {
        let rs = b.symbol(ac)?;
        let (r, s) = ((rs >> 4) as usize, (rs & 15) as u32);
        if s == 0 {
            if r < 15 {
                break;
            }
            k += 16;
            continue;
        }
        k += r;
        if k > 63 {
            return Err(BAD);
        }
        block[ZIGZAG[k] as usize] = b.signed(s) as i16;
        k += 1;
    }
    Ok(())
}

fn first_dc(b: &mut Bits, block: &mut [i16], dc: Option<&Huff>, pred: &mut i32, s: &Scan) -> Result<()> {
    if s.high == 0 {
        let n = b.symbol(dc.ok_or(BAD)?)? as u32;
        *pred = pred.wrapping_add(b.signed(n.min(15)));
        block[0] = (*pred << s.low) as i16;
    } else if b.take(1) == 1 {
        block[0] |= 1 << s.low;
    }
    Ok(())
}

fn progressive_ac(b: &mut Bits, block: &mut [i16], ac: &Huff, s: &mut Scan) -> Result<()> {
    if s.high == 0 {
        if s.eob > 0 {
            s.eob -= 1;
            return Ok(());
        }
        let mut k = s.from;
        while k <= s.to {
            let rs = b.symbol(ac)?;
            let (r, n) = ((rs >> 4) as u32, (rs & 15) as u32);
            if n == 0 {
                if r < 15 {
                    s.eob = (1 << r) - 1 + b.take(r);
                    break;
                }
                k += 16;
                continue;
            }
            k += r as usize;
            if k > 63 {
                return Err(BAD);
            }
            block[ZIGZAG[k] as usize] = (b.signed(n) << s.low) as i16;
            k += 1;
        }
        return Ok(());
    }
    // One more bit for what is known already, and new values of one bit in between.
    let bit = 1i16 << s.low;
    let refine = |b: &mut Bits, v: &mut i16| {
        if b.take(1) == 1 && *v & bit == 0 {
            *v = if *v > 0 { v.wrapping_add(bit) } else { v.wrapping_sub(bit) };
        }
    };
    let mut k = s.from;
    if s.eob == 0 {
        while k <= s.to {
            let rs = b.symbol(ac)?;
            let (mut r, n) = ((rs >> 4) as i32, rs & 15);
            let mut new = 0;
            if n == 0 {
                if r < 15 {
                    s.eob = (1 << r) + b.take(r as u32);
                    break;
                }
            } else {
                new = if b.take(1) == 1 { bit } else { -bit };
            }
            while k <= s.to {
                let v = &mut block[ZIGZAG[k] as usize];
                k += 1;
                if *v != 0 {
                    refine(b, v);
                } else {
                    if r == 0 {
                        *v = new;
                        break;
                    }
                    r -= 1;
                }
            }
        }
    }
    if s.eob > 0 {
        while k <= s.to {
            let v = &mut block[ZIGZAG[k] as usize];
            if *v != 0 {
                refine(b, v);
            }
            k += 1;
        }
        s.eob -= 1;
    }
    Ok(())
}

/// The inverse cosine transform of one block, in 12-bit fixed point, to 8-bit samples.
fn idct(c: &[i16], q: &[u16; 64], out: &mut [u8], stride: usize) {
    const fn f(x: i64) -> i32 {
        ((x * 4096 + 500_000) / 1_000_000) as i32
    }
    const A: [i32; 12] = [f(541_196), f(1_847_759), f(765_367), f(1_175_876), f(298_631), f(2_053_120), f(3_072_711), f(1_501_321), f(899_976), f(2_562_915), f(1_961_571), f(390_181)];
    let line = |s: [i32; 8]| -> ([i32; 4], [i32; 4]) {
        let m = |a: i32, b: i32| a.wrapping_mul(b);
        let p1 = m(s[2].wrapping_add(s[6]), A[0]);
        let (t2, t3) = (p1.wrapping_sub(m(s[6], A[1])), p1.wrapping_add(m(s[2], A[2])));
        let (t0, t1) = (m(s[0].wrapping_add(s[4]), 4096), m(s[0].wrapping_sub(s[4]), 4096));
        let x = [t0.wrapping_add(t3), t1.wrapping_add(t2), t1.wrapping_sub(t2), t0.wrapping_sub(t3)];
        let (p3, p4) = (s[7].wrapping_add(s[3]), s[5].wrapping_add(s[1]));
        let (p1, p2) = (s[7].wrapping_add(s[1]), s[5].wrapping_add(s[3]));
        let p5 = m(p3.wrapping_add(p4), A[3]);
        let (p1, p2) = (p5.wrapping_sub(m(p1, A[8])), p5.wrapping_sub(m(p2, A[9])));
        let (p3, p4) = (m(p3, -A[10]), m(p4, -A[11]));
        let t = [
            m(s[1], A[7]).wrapping_add(p1).wrapping_add(p4),
            m(s[3], A[6]).wrapping_add(p2).wrapping_add(p3),
            m(s[5], A[5]).wrapping_add(p2).wrapping_add(p4),
            m(s[7], A[4]).wrapping_add(p1).wrapping_add(p3),
        ];
        (x, t)
    };
    let mut v = [0i32; 64];
    for i in 0..8 {
        let s: [i32; 8] = core::array::from_fn(|k| (c[k * 8 + i] as i32).wrapping_mul(q[k * 8 + i] as i32));
        if s[1..].iter().all(|&x| x == 0) {
            (0..8).for_each(|k| v[k * 8 + i] = s[0].wrapping_mul(4));
            continue;
        }
        let (x, t) = line(s);
        for k in 0..4 {
            v[k * 8 + i] = x[k].wrapping_add(512).wrapping_add(t[k]) >> 10;
            v[(7 - k) * 8 + i] = x[k].wrapping_add(512).wrapping_sub(t[k]) >> 10;
        }
    }
    for y in 0..8 {
        let (x, t) = line(core::array::from_fn(|k| v[y * 8 + k]));
        let row = &mut out[y * stride..y * stride + 8];
        for k in 0..4 {
            let r = x[k].wrapping_add(65536 + (128 << 17));
            row[k] = (r.wrapping_add(t[k]) >> 17).clamp(0, 255) as u8;
            row[7 - k] = (r.wrapping_sub(t[k]) >> 17).clamp(0, 255) as u8;
        }
    }
}

fn assemble(w: usize, h: usize, comps: &mut [Comp], quant: &[[u16; 64]; 4], adobe: Option<u8>) -> Result<Image> {
    let mut planes = Vec::new();
    for c in comps.iter_mut() {
        let stride = c.bw * 8;
        let mut p = room(stride * c.bh * 8, 0u8)?;
        for by in 0..c.bh {
            for bx in 0..c.bw {
                let at = (by * c.bw + bx) * 64;
                idct(&c.coef[at..at + 64], &quant[c.tq], &mut p[by * 8 * stride + bx * 8..], stride);
            }
        }
        c.coef = Vec::new();
        planes.push((p, stride));
    }
    let mut px = room(w * h, 0u32)?;
    if comps.len() == 1 {
        for (y, row) in px.chunks_exact_mut(w).enumerate() {
            for (x, out) in row.iter_mut().enumerate() {
                *out = planes[0].0[y * planes[0].1 + x] as u32 * 0x01_0101;
            }
        }
        return Ok(Image { w, h, px });
    }
    let (hm, vm) = (comps.iter().map(|c| c.h).max().unwrap_or(1), comps.iter().map(|c| c.v).max().unwrap_or(1));
    let is_rgb = adobe == Some(0) || (adobe.is_none() && comps.iter().map(|c| c.id).eq(*b"RGB"));
    // A colour sample between its neighbours, so that halved colour does not show steps.
    let sample = |i: usize, x: usize, y: usize| -> i32 {
        let ((p, stride), c) = (&planes[i], &comps[i]);
        if c.h == hm && c.v == vm {
            return p[y * stride + x] as i32;
        }
        let along = |v: usize, own: usize, max: usize, n: usize| {
            let at = ((2 * v + 1) * own * 128 / max).saturating_sub(128);
            let a = (at >> 8).min(n - 1);
            (a, (a + 1).min(n - 1), (at & 255) as i32)
        };
        let (x0, x1, fx) = along(x, c.h, hm, (w * c.h).div_ceil(hm));
        let (y0, y1, fy) = along(y, c.v, vm, (h * c.v).div_ceil(vm));
        let at = |x: usize, y: usize| p[y * stride + x] as i32;
        let (top, low) = (at(x0, y0) * (256 - fx) + at(x1, y0) * fx, at(x0, y1) * (256 - fx) + at(x1, y1) * fx);
        (top * (256 - fy) + low * fy + 32768) >> 16
    };
    for (y, row) in px.chunks_exact_mut(w).enumerate() {
        for (x, out) in row.iter_mut().enumerate() {
            let (a, b, c) = (sample(0, x, y), sample(1, x, y), sample(2, x, y));
            let (r, g, b) = if is_rgb {
                (a, b, c)
            } else {
                let (cb, cr) = (b - 128, c - 128);
                (a + ((91881 * cr + 32768) >> 16), a - ((22554 * cb + 46802 * cr + 32768) >> 16), a + ((116130 * cb + 32768) >> 16))
            };
            *out = (r.clamp(0, 255) << 16 | g.clamp(0, 255) << 8 | b.clamp(0, 255)) as u32;
        }
    }
    Ok(Image { w, h, px })
}

/// How the camera was held (EXIF tag 0x112), 1 to 8.
fn orientation(t: &[u8]) -> Option<u8> {
    let little = t.starts_with(b"II");
    let num = |at: usize, n: usize| -> Option<usize> {
        let b = t.get(at..at.checked_add(n)?)?;
        Some(b.iter().enumerate().fold(0, |v, (i, &x)| v | (x as usize) << (8 * if little { i } else { n - 1 - i })))
    };
    let dir = num(4, 4)?;
    let count = num(dir, 2)?;
    let entry = (0..count).map(|i| dir + 2 + 12 * i).find(|&e| num(e, 2) == Some(0x112))?;
    num(entry + 8, 2).filter(|v| (1..=8).contains(v)).map(|v| v as u8)
}

fn turned(i: Image, how: u8) -> Image {
    if !(2..=8).contains(&how) {
        return i;
    }
    let (w, h) = (i.w, i.h);
    let (nw, nh) = if how >= 5 { (h, w) } else { (w, h) };
    let Ok(mut px) = room(w * h, 0u32) else { return i };
    for (y, row) in px.chunks_exact_mut(nw).enumerate() {
        for (x, out) in row.iter_mut().enumerate() {
            let (sx, sy) = match how {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                _ => (w - 1 - y, x),
            };
            *out = i.px[sy * w + sx];
        }
    }
    Image { w: nw, h: nh, px }
}
