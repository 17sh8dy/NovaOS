//! Modular arithmetic on big numbers (Montgomery form), for signature checks.
//! Not constant-time: only public values may be used with it.

use alloc::vec;
use alloc::vec::Vec;

/// Little-endian 64-bit limbs; as long as the modulus it belongs to.
pub type Limbs = Vec<u64>;

/// Big-endian bytes into `len` limbs. `None` if the number does not fit.
pub fn from_be(bytes: &[u8], len: usize) -> Option<Limbs> {
    let mut out = vec![0u64; len];
    for (i, &b) in bytes.iter().rev().enumerate() {
        if b != 0 {
            *out.get_mut(i / 8)? |= (b as u64) << (8 * (i % 8));
        }
    }
    Some(out)
}

pub fn is_zero(a: &[u64]) -> bool {
    a.iter().all(|&x| x == 0)
}

pub fn less(a: &[u64], b: &[u64]) -> bool {
    for i in (0..a.len()).rev() {
        if a[i] != b[i] {
            return a[i] < b[i];
        }
    }
    false
}

/// a -= b, returning the borrow.
fn sub_assign(a: &mut [u64], b: &[u64]) -> u64 {
    let mut borrow = 0;
    for (x, &y) in a.iter_mut().zip(b) {
        let (d, b1) = x.overflowing_sub(y);
        let (d, b2) = d.overflowing_sub(borrow);
        *x = d;
        borrow = (b1 | b2) as u64;
    }
    borrow
}

/// An odd modulus and what Montgomery multiplication needs for it.
pub struct Modulus {
    pub n: Limbs,
    /// -n^-1 mod 2^64.
    n0: u64,
    /// R^2 mod n, where R = 2^(64 * limbs).
    rr: Limbs,
}

impl Modulus {
    /// `n` as big-endian bytes; it must be odd and larger than 1.
    pub fn new(n: &[u8]) -> Option<Self> {
        let n: &[u8] = &n[n.iter().position(|&b| b != 0)?..];
        let n = from_be(n, n.len().div_ceil(8))?;
        if n[0] & 1 == 0 || (n.len() == 1 && n[0] == 1) {
            return None;
        }
        let mut inv = 1u64;
        for _ in 0..6 {
            inv = inv.wrapping_mul(2u64.wrapping_sub(n[0].wrapping_mul(inv)));
        }
        let mut m = Modulus { n0: inv.wrapping_neg(), rr: vec![0; n.len()], n };
        // R^2 mod n by doubling 1 that many times.
        let mut x = vec![0u64; m.n.len()];
        x[0] = 1;
        for _ in 0..128 * m.n.len() {
            x = m.add(&x, &x);
        }
        m.rr = x;
        Some(m)
    }

    pub fn limbs(&self) -> usize {
        self.n.len()
    }

    /// (a + b) mod n, for a, b < n.
    pub fn add(&self, a: &[u64], b: &[u64]) -> Limbs {
        let mut r = vec![0u64; self.limbs()];
        let mut carry = 0;
        for i in 0..self.limbs() {
            let (s, c1) = a[i].overflowing_add(b[i]);
            let (s, c2) = s.overflowing_add(carry);
            r[i] = s;
            carry = (c1 | c2) as u64;
        }
        if carry != 0 || !less(&r, &self.n) {
            sub_assign(&mut r, &self.n);
        }
        r
    }

    /// (a - b) mod n, for a, b < n.
    pub fn sub(&self, a: &[u64], b: &[u64]) -> Limbs {
        let mut r = a.to_vec();
        if sub_assign(&mut r, b) != 0 {
            let mut carry = 0;
            for (x, &y) in r.iter_mut().zip(&self.n) {
                let (s, c1) = x.overflowing_add(y);
                let (s, c2) = s.overflowing_add(carry);
                *x = s;
                carry = (c1 | c2) as u64;
            }
        }
        r
    }

    /// Montgomery product a * b / R mod n.
    pub fn mont_mul(&self, a: &[u64], b: &[u64]) -> Limbs {
        let k = self.limbs();
        let mut t = vec![0u64; k + 2];
        for &bi in b.iter().take(k) {
            let mut carry = 0u128;
            for j in 0..k {
                let s = t[j] as u128 + a[j] as u128 * bi as u128 + carry;
                t[j] = s as u64;
                carry = s >> 64;
            }
            let s = t[k] as u128 + carry;
            t[k] = s as u64;
            t[k + 1] = (s >> 64) as u64;
            let m = t[0].wrapping_mul(self.n0);
            let mut carry = (t[0] as u128 + m as u128 * self.n[0] as u128) >> 64;
            for j in 1..k {
                let s = t[j] as u128 + m as u128 * self.n[j] as u128 + carry;
                t[j - 1] = s as u64;
                carry = s >> 64;
            }
            let s = t[k] as u128 + carry;
            t[k - 1] = s as u64;
            t[k] = t[k + 1] + (s >> 64) as u64;
        }
        let high = t[k];
        t.truncate(k);
        if high != 0 || !less(&t, &self.n) {
            sub_assign(&mut t, &self.n);
        }
        t
    }

    pub fn to_mont(&self, a: &[u64]) -> Limbs {
        self.mont_mul(a, &self.rr)
    }

    pub fn from_mont(&self, a: &[u64]) -> Limbs {
        let mut one = vec![0u64; self.limbs()];
        one[0] = 1;
        self.mont_mul(a, &one)
    }

    /// base^exp mod n, with `base` < n and `exp` big-endian. Plain form in and out.
    pub fn pow(&self, base: &[u64], exp: &[u8]) -> Limbs {
        let b = self.to_mont(base);
        let mut one = vec![0u64; self.limbs()];
        one[0] = 1;
        let mut r = self.to_mont(&one);
        for &byte in exp {
            for bit in (0..8).rev() {
                r = self.mont_mul(&r, &r);
                if byte >> bit & 1 != 0 {
                    r = self.mont_mul(&r, &b);
                }
            }
        }
        self.from_mont(&r)
    }
}

pub fn to_be(a: &[u64], len: usize) -> Vec<u8> {
    (0..len).rev().map(|i| a.get(i / 8).map_or(0, |l| (l >> (8 * (i % 8))) as u8)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_numbers_behave() {
        let m = Modulus::new(&[0x03, 0xE9]).unwrap(); // 1001
        let seven = from_be(&[7], 1).unwrap();
        // 7^5 = 16807 = 16 * 1001 + 791.
        assert_eq!(m.pow(&seven, &[5]), [791]);
        assert_eq!(m.add(&[1000], &[2]), [1]);
        assert_eq!(m.sub(&[1], &[2]), [1000]);
        assert!(Modulus::new(&[2]).is_none());
        assert!(Modulus::new(&[0]).is_none());
    }

    #[test]
    fn fermat_holds_on_a_large_prime() {
        // 2^127 - 1 is prime.
        let mut p = [0xffu8; 16];
        p[0] = 0x7f;
        let m = Modulus::new(&p).unwrap();
        let a = from_be(&[0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0, 0x11], 2).unwrap();
        let mut e = p;
        e[15] -= 1;
        assert_eq!(m.pow(&a, &e), [1, 0]);
        assert_eq!(to_be(&a, 9), [0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0, 0x11]);
    }
}
