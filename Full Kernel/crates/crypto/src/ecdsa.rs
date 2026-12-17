//! ECDSA signature verification on NIST P-256 and P-384 (FIPS 186-4).

use crate::bignum::{self, Limbs, Modulus};
use alloc::vec;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Curve {
    P256,
    P384,
}

struct Constants {
    p: &'static str,
    n: &'static str,
    b: &'static str,
    gx: &'static str,
    gy: &'static str,
}

const P256: Constants = Constants {
    p: "ffffffff00000001000000000000000000000000ffffffffffffffffffffffff",
    n: "ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551",
    b: "5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b",
    gx: "6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296",
    gy: "4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5",
};

const P384: Constants = Constants {
    p: "fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffeffffffff0000000000000000ffffffff",
    n: "ffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf581a0db248b0a77aecec196accc52973",
    b: "b3312fa7e23ee7e4988e056be3f82d19181d9c6efe8141120314088f5013875ac656398d8a2ed19d2a85c8edd3ec2aef",
    gx: "aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a385502f25dbf55296c3a545e3872760ab7",
    gy: "3617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8c00a60b1ce1d7e819d7a431d7c90ea0e5f",
};

fn unhex(s: &str) -> Vec<u8> {
    s.as_bytes().chunks(2).map(|c| c.iter().fold(0, |v, &d| v << 4 | (d as char).to_digit(16).unwrap_or(0) as u8)).collect()
}

/// A point in Jacobian coordinates, in Montgomery form; z = 0 is the point at infinity.
#[derive(Clone)]
struct Point {
    x: Limbs,
    y: Limbs,
    z: Limbs,
}

struct Field {
    p: Modulus,
}

impl Field {
    fn mul(&self, a: &[u64], b: &[u64]) -> Limbs {
        self.p.mont_mul(a, b)
    }

    fn infinity(&self) -> Point {
        let zero = vec![0; self.p.limbs()];
        Point { x: zero.clone(), y: zero.clone(), z: zero }
    }

    /// 2P, using a = -3.
    fn double(&self, q: &Point) -> Point {
        let f = &self.p;
        if bignum::is_zero(&q.z) || bignum::is_zero(&q.y) {
            return self.infinity();
        }
        let delta = self.mul(&q.z, &q.z);
        let gamma = self.mul(&q.y, &q.y);
        let beta = self.mul(&q.x, &gamma);
        let t = self.mul(&f.sub(&q.x, &delta), &f.add(&q.x, &delta));
        let alpha = f.add(&f.add(&t, &t), &t);
        let beta4 = f.add(&f.add(&beta, &beta), &f.add(&beta, &beta));
        let x = f.sub(&self.mul(&alpha, &alpha), &f.add(&beta4, &beta4));
        let yz = f.add(&q.y, &q.z);
        let z = f.sub(&f.sub(&self.mul(&yz, &yz), &gamma), &delta);
        let g2 = self.mul(&gamma, &gamma);
        let g4 = f.add(&g2, &g2);
        let g8 = f.add(&f.add(&g4, &g4), &f.add(&g4, &g4));
        let y = f.sub(&self.mul(&alpha, &f.sub(&beta4, &x)), &g8);
        Point { x, y, z }
    }

    fn add(&self, a: &Point, b: &Point) -> Point {
        let f = &self.p;
        if bignum::is_zero(&a.z) {
            return b.clone();
        }
        if bignum::is_zero(&b.z) {
            return a.clone();
        }
        let z1z1 = self.mul(&a.z, &a.z);
        let z2z2 = self.mul(&b.z, &b.z);
        let u1 = self.mul(&a.x, &z2z2);
        let u2 = self.mul(&b.x, &z1z1);
        let s1 = self.mul(&a.y, &self.mul(&b.z, &z2z2));
        let s2 = self.mul(&b.y, &self.mul(&a.z, &z1z1));
        let h = f.sub(&u2, &u1);
        let r = f.sub(&s2, &s1);
        if bignum::is_zero(&h) {
            return if bignum::is_zero(&r) { self.double(a) } else { self.infinity() };
        }
        let hh = self.mul(&h, &h);
        let hhh = self.mul(&h, &hh);
        let v = self.mul(&u1, &hh);
        let x = f.sub(&f.sub(&self.mul(&r, &r), &hhh), &f.add(&v, &v));
        let y = f.sub(&self.mul(&r, &f.sub(&v, &x)), &self.mul(&s1, &hhh));
        let z = self.mul(&h, &self.mul(&a.z, &b.z));
        Point { x, y, z }
    }
}

/// v mod n for v < 2n.
fn reduce_once(mut v: Limbs, n: &Modulus) -> Limbs {
    if !bignum::less(&v, &n.n) {
        let mut borrow = 0;
        for (x, &y) in v.iter_mut().zip(&n.n) {
            let (d, b1) = x.overflowing_sub(y);
            let (d, b2) = d.overflowing_sub(borrow);
            *x = d;
            borrow = (b1 | b2) as u64;
        }
    }
    v
}

/// Reads one DER INTEGER, returning its bytes and what follows.
fn integer(d: &[u8]) -> Option<(&[u8], &[u8])> {
    let (&tag, rest) = d.split_first()?;
    let (&len, rest) = rest.split_first()?;
    if tag != 0x02 || len == 0 || len >= 0x80 || len as usize > rest.len() {
        return None;
    }
    let (value, rest) = rest.split_at(len as usize);
    if value[0] & 0x80 != 0 {
        return None; // negative
    }
    let zeros = value.iter().take_while(|&&b| b == 0).count();
    Some((&value[zeros..], rest))
}

/// SEQUENCE { INTEGER r, INTEGER s }.
fn signature_parts(d: &[u8]) -> Option<(&[u8], &[u8])> {
    let (&tag, rest) = d.split_first()?;
    let (&first, mut rest) = rest.split_first()?;
    let len = if first == 0x81 {
        let (&l, r) = rest.split_first()?;
        rest = r;
        l as usize
    } else if first < 0x80 {
        first as usize
    } else {
        return None;
    };
    if tag != 0x30 || len != rest.len() {
        return None;
    }
    let (r, rest) = integer(rest)?;
    let (s, rest) = integer(rest)?;
    rest.is_empty().then_some((r, s))
}

/// Is `signature` (DER) over the hash `digest` by the public key `point`
/// (uncompressed: 04, x, y)?
pub fn verify(curve: Curve, point: &[u8], digest: &[u8], signature: &[u8]) -> bool {
    check(curve, point, digest, signature).unwrap_or(false)
}

fn check(curve: Curve, point: &[u8], digest: &[u8], signature: &[u8]) -> Option<bool> {
    let c = match curve {
        Curve::P256 => &P256,
        Curve::P384 => &P384,
    };
    let f = Field { p: Modulus::new(&unhex(c.p))? };
    let order = Modulus::new(&unhex(c.n))?;
    let k = f.p.limbs();
    let size = c.p.len() / 2;

    // The public key must be a point on the curve.
    if point.len() != 1 + 2 * size || point[0] != 4 {
        return None;
    }
    let qx = bignum::from_be(&point[1..1 + size], k)?;
    let qy = bignum::from_be(&point[1 + size..], k)?;
    if !bignum::less(&qx, &f.p.n) || !bignum::less(&qy, &f.p.n) {
        return None;
    }
    let (qx, qy) = (f.p.to_mont(&qx), f.p.to_mont(&qy));
    let b = f.p.to_mont(&bignum::from_be(&unhex(c.b), k)?);
    let x3 = f.mul(&f.mul(&qx, &qx), &qx);
    let three_x = f.p.add(&f.p.add(&qx, &qx), &qx);
    if f.mul(&qy, &qy) != f.p.add(&f.p.sub(&x3, &three_x), &b) {
        return None;
    }

    let (r, s) = signature_parts(signature)?;
    let r = bignum::from_be(r, k)?;
    let s = bignum::from_be(s, k)?;
    for v in [&r, &s] {
        if bignum::is_zero(v) || !bignum::less(v, &order.n) {
            return None;
        }
    }
    // The leftmost bits of the hash, as many as the order has.
    let z = reduce_once(bignum::from_be(&digest[..digest.len().min(size)], k)?, &order);
    // w = s^(n-2) = 1/s mod n.
    let mut exp = unhex(c.n);
    *exp.last_mut()? -= 2;
    let w = order.pow(&s, &exp);
    let u1 = order.mont_mul(&order.to_mont(&z), &w);
    let u2 = order.mont_mul(&order.to_mont(&r), &w);

    // u1*G + u2*Q, both scalars scanned together.
    let mut one = vec![0u64; k];
    one[0] = 1;
    let one = f.p.to_mont(&one);
    let g = Point { x: f.p.to_mont(&bignum::from_be(&unhex(c.gx), k)?), y: f.p.to_mont(&bignum::from_be(&unhex(c.gy), k)?), z: one.clone() };
    let q = Point { x: qx, y: qy, z: one };
    let gq = f.add(&g, &q);
    let mut acc = f.infinity();
    for bit in (0..size * 8).rev() {
        acc = f.double(&acc);
        let b1 = u1[bit / 64] >> (bit % 64) & 1;
        let b2 = u2[bit / 64] >> (bit % 64) & 1;
        match (b1, b2) {
            (1, 0) => acc = f.add(&acc, &g),
            (0, 1) => acc = f.add(&acc, &q),
            (1, 1) => acc = f.add(&acc, &gq),
            _ => {}
        }
    }
    if bignum::is_zero(&acc.z) {
        return Some(false);
    }
    // x = X / Z^2, then compare modulo n.
    let mut exp = unhex(c.p);
    *exp.last_mut()? -= 2;
    let z_inv = f.p.to_mont(&f.p.pow(&f.p.from_mont(&acc.z), &exp));
    let x = f.p.from_mont(&f.mul(&acc.x, &f.mul(&z_inv, &z_inv)));
    Some(reduce_once(x, &order) == r)
}
