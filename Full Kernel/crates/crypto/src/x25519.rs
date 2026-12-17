//! X25519 (RFC 7748). A Montgomery ladder with constant-time swaps.

/// A field element modulo 2^255 - 19 in five 51-bit limbs.
#[derive(Clone, Copy)]
struct Fe([u64; 5]);

const MASK: u64 = (1 << 51) - 1;

impl Fe {
    const ZERO: Fe = Fe([0; 5]);
    const ONE: Fe = Fe([1, 0, 0, 0, 0]);

    fn from_bytes(b: &[u8; 32]) -> Fe {
        let load = |i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap_or_default());
        // The top bit is ignored, as the RFC requires.
        Fe([load(0) & MASK, (load(6) >> 3) & MASK, (load(12) >> 6) & MASK, (load(19) >> 1) & MASK, (load(24) >> 12) & MASK])
    }

    fn add(self, o: Fe) -> Fe {
        Fe(core::array::from_fn(|i| self.0[i] + o.0[i])).carry()
    }

    fn sub(self, o: Fe) -> Fe {
        // Add 4p first so nothing goes negative.
        const FOUR_P: [u64; 5] = [(1 << 53) - 76, (1 << 53) - 4, (1 << 53) - 4, (1 << 53) - 4, (1 << 53) - 4];
        Fe(core::array::from_fn(|i| self.0[i] + FOUR_P[i] - o.0[i])).carry()
    }

    fn carry(mut self) -> Fe {
        for i in 0..4 {
            self.0[i + 1] += self.0[i] >> 51;
            self.0[i] &= MASK;
        }
        self.0[0] += (self.0[4] >> 51) * 19;
        self.0[4] &= MASK;
        self.0[1] += self.0[0] >> 51;
        self.0[0] &= MASK;
        self
    }

    fn mul(self, o: Fe) -> Fe {
        let (a, b) = (self.0, o.0);
        let m = |x: u64, y: u64| x as u128 * y as u128;
        let (b1, b2, b3, b4) = (b[1] * 19, b[2] * 19, b[3] * 19, b[4] * 19);
        let mut t = [
            m(a[0], b[0]) + m(a[1], b4) + m(a[2], b3) + m(a[3], b2) + m(a[4], b1),
            m(a[0], b[1]) + m(a[1], b[0]) + m(a[2], b4) + m(a[3], b3) + m(a[4], b2),
            m(a[0], b[2]) + m(a[1], b[1]) + m(a[2], b[0]) + m(a[3], b4) + m(a[4], b3),
            m(a[0], b[3]) + m(a[1], b[2]) + m(a[2], b[1]) + m(a[3], b[0]) + m(a[4], b4),
            m(a[0], b[4]) + m(a[1], b[3]) + m(a[2], b[2]) + m(a[3], b[1]) + m(a[4], b[0]),
        ];
        let mut out = [0u64; 5];
        for i in 0..4 {
            t[i + 1] += t[i] >> 51;
            out[i] = t[i] as u64 & MASK;
        }
        out[4] = t[4] as u64 & MASK;
        out[0] += (t[4] >> 51) as u64 * 19;
        Fe(out).carry()
    }

    /// self^(p-2), the inverse.
    fn invert(self) -> Fe {
        // p - 2 = 2^255 - 21: all ones except bits 2 and 4.
        let mut r = Fe::ONE;
        for i in (0..255).rev() {
            r = r.mul(r);
            if i != 2 && i != 4 {
                r = r.mul(self);
            }
        }
        r
    }

    fn swap(a: &mut Fe, b: &mut Fe, flag: u64) {
        let mask = 0u64.wrapping_sub(flag);
        for i in 0..5 {
            let t = mask & (a.0[i] ^ b.0[i]);
            a.0[i] ^= t;
            b.0[i] ^= t;
        }
    }

    fn to_bytes(self) -> [u8; 32] {
        let mut h = self.carry().carry().0;
        // h < 2^255; subtract p if h >= p.
        let mut q = (h[0] + 19) >> 51;
        for limb in &h[1..] {
            q = (limb + q) >> 51;
        }
        h[0] += 19 * q;
        for i in 0..4 {
            h[i + 1] += h[i] >> 51;
            h[i] &= MASK;
        }
        h[4] &= MASK;
        let words = [h[0] | h[1] << 51, h[1] >> 13 | h[2] << 38, h[2] >> 26 | h[3] << 25, h[3] >> 39 | h[4] << 12];
        let mut out = [0u8; 32];
        for (i, w) in words.iter().enumerate() {
            out[8 * i..8 * i + 8].copy_from_slice(&w.to_le_bytes());
        }
        out
    }
}

/// The scalar times the point with u-coordinate `u`.
pub fn x25519(scalar: &[u8; 32], u: &[u8; 32]) -> [u8; 32] {
    let mut k = *scalar;
    k[0] &= 248;
    k[31] &= 127;
    k[31] |= 64;
    let x1 = Fe::from_bytes(u);
    let (mut x2, mut z2, mut x3, mut z3) = (Fe::ONE, Fe::ZERO, x1, Fe::ONE);
    let a24 = Fe([121665, 0, 0, 0, 0]);
    let mut swapped = 0u64;
    for t in (0..255).rev() {
        let bit = ((k[t / 8] >> (t % 8)) & 1) as u64;
        swapped ^= bit;
        Fe::swap(&mut x2, &mut x3, swapped);
        Fe::swap(&mut z2, &mut z3, swapped);
        swapped = bit;
        let a = x2.add(z2);
        let aa = a.mul(a);
        let b = x2.sub(z2);
        let bb = b.mul(b);
        let e = aa.sub(bb);
        let c = x3.add(z3);
        let d = x3.sub(z3);
        let da = d.mul(a);
        let cb = c.mul(b);
        let s = da.add(cb);
        x3 = s.mul(s);
        let df = da.sub(cb);
        z3 = x1.mul(df.mul(df));
        x2 = aa.mul(bb);
        z2 = e.mul(aa.add(a24.mul(e)));
    }
    Fe::swap(&mut x2, &mut x3, swapped);
    Fe::swap(&mut z2, &mut z3, swapped);
    x2.mul(z2.invert()).to_bytes()
}

/// The public key for a private scalar.
pub fn public_key(scalar: &[u8; 32]) -> [u8; 32] {
    let mut base = [0u8; 32];
    base[0] = 9;
    x25519(scalar, &base)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hex;

    fn b(s: &str) -> [u8; 32] {
        hex(s).try_into().unwrap()
    }

    #[test]
    fn rfc7748_vectors() {
        assert_eq!(
            x25519(&b("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4"), &b("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c")),
            b("c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552")
        );
        let alice = b("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a");
        let bob = b("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb");
        assert_eq!(public_key(&alice), b("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a"));
        let shared = b("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");
        assert_eq!(x25519(&alice, &public_key(&bob)), shared);
        assert_eq!(x25519(&bob, &public_key(&alice)), shared);
    }

    #[test]
    fn rfc7748_iterated_1000() {
        let mut k = b("0900000000000000000000000000000000000000000000000000000000000000");
        let mut u = k;
        for _ in 0..1000 {
            let r = x25519(&k, &u);
            u = k;
            k = r;
        }
        assert_eq!(k, b("684cf59ba83309552800ef566f2f4d3c1c3887c49360e3875f2eb94d99532c51"));
    }
}
