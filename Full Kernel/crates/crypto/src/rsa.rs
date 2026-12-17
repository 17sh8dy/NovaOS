//! RSA signature verification (RFC 8017): PKCS#1 v1.5 and PSS.

use crate::bignum::{self, Modulus};
use crate::ct_eq;
use crate::hash::Hash;
use alloc::vec;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Padding {
    Pkcs1,
    /// With MGF1 over the same hash and a salt as long as the hash (what TLS requires).
    Pss,
}

/// Is `signature` the signature of `message` by the key (`n`, `e`)? Keys from 2048 to 8192 bits.
pub fn verify(n: &[u8], e: &[u8], padding: Padding, hash: Hash, message: &[u8], signature: &[u8]) -> bool {
    let strip = |x: &[u8]| -> usize { x.iter().position(|&b| b != 0).unwrap_or(x.len()) };
    let n = &n[strip(n)..];
    let e = &e[strip(e)..];
    if !(256..=1024).contains(&n.len()) || n[0] == 0 || e.is_empty() || e.len() > 4 || (e.len() == 1 && e[0] < 3) || e[e.len() - 1] & 1 == 0 {
        return false;
    }
    if signature.len() != n.len() {
        return false;
    }
    let Some(m) = Modulus::new(n) else { return false };
    let Some(s) = bignum::from_be(signature, m.limbs()) else { return false };
    if !bignum::less(&s, &m.n) {
        return false;
    }
    let em = bignum::to_be(&m.pow(&s, e), n.len());
    let digest = hash.digest(&[message]);
    match padding {
        Padding::Pkcs1 => ct_eq(&em, &pkcs1(hash, &digest, n.len())),
        Padding::Pss => {
            let bits = n.len() * 8 - n[0].leading_zeros() as usize - 1;
            let len = bits.div_ceil(8);
            // When the modulus is 8k+1 bits long the first byte of `em` must be zero.
            em[..em.len() - len].iter().all(|&b| b == 0) && pss(hash, &digest, &em[em.len() - len..], bits)
        }
    }
}

/// The only valid encoded message for PKCS#1 v1.5.
fn pkcs1(hash: Hash, digest: &[u8], len: usize) -> Vec<u8> {
    let id = match hash {
        Hash::Sha256 => 1,
        Hash::Sha384 => 2,
        Hash::Sha512 => 3,
    };
    let d = digest.len() as u8;
    let mut t = vec![0x30, 0x11 + d, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, id, 0x05, 0x00, 0x04, d];
    t.extend_from_slice(digest);
    let mut em = vec![0xff; len];
    em[0] = 0;
    em[1] = 1;
    em[len - t.len() - 1] = 0;
    em[len - t.len()..].copy_from_slice(&t);
    em
}

fn pss(hash: Hash, digest: &[u8], em: &[u8], bits: usize) -> bool {
    let h_len = hash.size();
    if em.len() < 2 * h_len + 2 || em[em.len() - 1] != 0xbc {
        return false;
    }
    let (masked, rest) = em.split_at(em.len() - h_len - 1);
    let h = &rest[..h_len];
    let top_mask = 0xffu8 >> (8 * em.len() - bits);
    if masked[0] & !top_mask != 0 {
        return false;
    }
    let mut db = masked.to_vec();
    for (i, chunk) in db.chunks_mut(h_len).enumerate() {
        let mask = hash.digest(&[h, &(i as u32).to_be_bytes()]);
        for (d, m) in chunk.iter_mut().zip(mask) {
            *d ^= m;
        }
    }
    db[0] &= top_mask;
    let zeros = db.len() - h_len - 1;
    if db[..zeros].iter().any(|&b| b != 0) || db[zeros] != 1 {
        return false;
    }
    let salt = &db[zeros + 1..];
    ct_eq(&hash.digest(&[&[0; 8], digest, salt]), h)
}
