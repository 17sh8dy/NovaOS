//! Inflate (RFC 1951), with the zlib and gzip wrappers.

use crate::Result;
use alloc::vec::Vec;

struct Bits<'a> {
    d: &'a [u8],
    at: usize,
    buf: u64,
    n: u32,
    /// Bits taken beyond the end of the data (they read as zero).
    over: u32,
}

impl Bits<'_> {
    fn fill(&mut self) {
        while self.n <= 48 {
            match self.d.get(self.at) {
                Some(&b) => {
                    self.buf |= (b as u64) << self.n;
                    self.at += 1;
                }
                None => self.over += 8,
            }
            self.n += 8;
        }
    }

    fn take(&mut self, n: u32) -> Result<u32> {
        if self.n < n {
            self.fill();
        }
        let v = (self.buf & ((1 << n) - 1)) as u32;
        self.buf >>= n;
        self.n -= n;
        if self.over > self.n { Err("the compressed data ends early") } else { Ok(v) }
    }
}

const FAST: u32 = 10;

struct Huff {
    /// For the next `FAST` bits: symbol << 4 | length, or 0 if the code is longer.
    fast: [u16; 1 << FAST],
    count: [u16; 16],
    symbols: Vec<u16>,
}

impl Huff {
    fn new(lengths: &[u8]) -> Result<Self> {
        let mut h = Huff { fast: [0; 1 << FAST], count: [0; 16], symbols: alloc::vec![0; lengths.len()] };
        for &l in lengths {
            h.count[l as usize] += 1;
        }
        h.count[0] = 0;
        let mut left = 1i32;
        for l in 1..16 {
            left = (left << 1) - h.count[l] as i32;
            if left < 0 {
                return Err("bad compressed data (codes)");
            }
        }
        let (mut offs, mut next) = ([0u16; 16], [0u16; 16]);
        for l in 1..15 {
            offs[l + 1] = offs[l] + h.count[l];
            next[l + 1] = (next[l] + h.count[l]) << 1;
        }
        for (s, &l) in lengths.iter().enumerate().filter(|(_, l)| **l != 0) {
            let l = l as usize;
            h.symbols[offs[l] as usize] = s as u16;
            offs[l] += 1;
            let code = next[l];
            next[l] += 1;
            if l as u32 <= FAST {
                let mut i = (code.reverse_bits() >> (16 - l)) as usize;
                while i < 1 << FAST {
                    h.fast[i] = (s as u16) << 4 | l as u16;
                    i += 1 << l;
                }
            }
        }
        Ok(h)
    }

    fn read(&self, b: &mut Bits) -> Result<u16> {
        if b.n < 15 {
            b.fill();
        }
        let f = self.fast[(b.buf & ((1 << FAST) - 1)) as usize];
        if f != 0 {
            b.take((f & 15) as u32)?;
            return Ok(f >> 4);
        }
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for l in 1..16 {
            code |= b.take(1)? as i32;
            let count = self.count[l] as i32;
            if code - count < first {
                return Ok(self.symbols[(index + code - first) as usize]);
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err("bad compressed data (no such code)")
    }
}

const LEN_BASE: [u16; 29] = [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LEN_BITS: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE: [u16; 30] = [1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577];
const DIST_BITS: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];

/// Unpacks raw deflate data; more than `limit` bytes is an error.
pub fn inflate(d: &[u8], limit: usize) -> Result<Vec<u8>> {
    let mut b = Bits { d, at: 0, buf: 0, n: 0, over: 0 };
    let mut out: Vec<u8> = Vec::new();
    let _ = out.try_reserve(limit.min(d.len().saturating_mul(4)));
    const FULL: &str = "the unpacked data is larger than expected";
    loop {
        let last = b.take(1)?;
        match b.take(2)? {
            0 => {
                b.take(b.n % 8)?;
                let len = b.take(16)? as usize;
                if b.take(16)? as usize != len ^ 0xFFFF {
                    return Err("bad compressed data (stored block)");
                }
                if out.len() + len > limit {
                    return Err(FULL);
                }
                for _ in 0..len {
                    out.push(b.take(8)? as u8);
                }
            }
            t @ (1 | 2) => {
                let (lit, dist) = if t == 1 {
                    let mut l = [8u8; 288];
                    l[144..256].fill(9);
                    l[256..280].fill(7);
                    (Huff::new(&l)?, Huff::new(&[5; 30])?)
                } else {
                    let (nl, nd, nc) = (b.take(5)? as usize + 257, b.take(5)? as usize + 1, b.take(4)? as usize + 4);
                    if nl > 286 || nd > 30 {
                        return Err("bad compressed data (table sizes)");
                    }
                    let mut l = [0u8; 320];
                    for &i in &[16usize, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15][..nc] {
                        l[i] = b.take(3)? as u8;
                    }
                    let codes = Huff::new(&l[..19])?;
                    l = [0; 320];
                    let mut i = 0;
                    while i < nl + nd {
                        let s = codes.read(&mut b)?;
                        let (v, n) = match s {
                            0..=15 => (s as u8, 1),
                            16 if i == 0 => return Err("bad compressed data (repeat)"),
                            16 => (l[i - 1], 3 + b.take(2)? as usize),
                            17 => (0, 3 + b.take(3)? as usize),
                            _ => (0, 11 + b.take(7)? as usize),
                        };
                        if i + n > nl + nd {
                            return Err("bad compressed data (repeat)");
                        }
                        l[i..i + n].fill(v);
                        i += n;
                    }
                    (Huff::new(&l[..nl])?, Huff::new(&l[nl..nl + nd])?)
                };
                loop {
                    let s = lit.read(&mut b)? as usize;
                    if s < 256 {
                        if out.len() >= limit {
                            return Err(FULL);
                        }
                        out.push(s as u8);
                        continue;
                    }
                    if s == 256 {
                        break;
                    }
                    let i = s - 257;
                    if i >= 29 {
                        return Err("bad compressed data (length)");
                    }
                    let len = LEN_BASE[i] as usize + b.take(LEN_BITS[i] as u32)? as usize;
                    let j = dist.read(&mut b)? as usize;
                    if j >= 30 {
                        return Err("bad compressed data (distance)");
                    }
                    let back = DIST_BASE[j] as usize + b.take(DIST_BITS[j] as u32)? as usize;
                    if back > out.len() {
                        return Err("bad compressed data (distance)");
                    }
                    if out.len() + len > limit {
                        return Err(FULL);
                    }
                    let from = out.len() - back;
                    for k in 0..len {
                        out.push(out[from + k]);
                    }
                }
            }
            _ => return Err("bad compressed data (block type)"),
        }
        if last == 1 {
            return Ok(out);
        }
    }
}

/// Unpacks zlib data. (Its checksum is not compared: a wrong picture shows itself.)
pub fn zlib(d: &[u8], limit: usize) -> Result<Vec<u8>> {
    match d {
        [cmf, flg, rest @ ..] if cmf & 15 == 8 && (*cmf as u32 * 256 + *flg as u32).is_multiple_of(31) && flg & 0x20 == 0 => inflate(rest, limit),
        _ => Err("bad compressed data (header)"),
    }
}

/// Unpacks a gzip file (what web servers send).
pub fn gzip(d: &[u8], limit: usize) -> Result<Vec<u8>> {
    const BAD: &str = "bad gzip data";
    if d.len() < 18 || d[..3] != [0x1F, 0x8B, 8] {
        return Err(BAD);
    }
    let flags = d[3];
    let mut at = 10;
    if flags & 4 != 0 {
        at += 2 + *d.get(at).ok_or(BAD)? as usize + 256 * *d.get(at + 1).ok_or(BAD)? as usize;
    }
    for bit in [8, 16] {
        if flags & bit != 0 {
            at += d.get(at..).and_then(|r| r.iter().position(|&c| c == 0)).ok_or(BAD)? + 1;
        }
    }
    if flags & 2 != 0 {
        at += 2;
    }
    inflate(d.get(at..).ok_or(BAD)?, limit)
}
