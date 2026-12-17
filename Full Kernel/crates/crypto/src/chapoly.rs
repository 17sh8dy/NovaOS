//! ChaCha20-Poly1305 (RFC 8439), the AEAD of `TLS_CHACHA20_POLY1305_SHA256`.
//! No tables and no secret-dependent branches.

use crate::ct_eq;
use alloc::vec::Vec;

fn block(key: &[u8; 32], counter: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let le = |d: &[u8], i: usize| u32::from_le_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]]);
    let mut s = [0u32; 16];
    s[..4].copy_from_slice(&[0x61707865, 0x3320646e, 0x79622d32, 0x6b206574]);
    for i in 0..8 {
        s[4 + i] = le(key, 4 * i);
    }
    s[12] = counter;
    for i in 0..3 {
        s[13 + i] = le(nonce, 4 * i);
    }
    let mut x = s;
    fn quarter(x: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
        x[a] = x[a].wrapping_add(x[b]);
        x[d] = (x[d] ^ x[a]).rotate_left(16);
        x[c] = x[c].wrapping_add(x[d]);
        x[b] = (x[b] ^ x[c]).rotate_left(12);
        x[a] = x[a].wrapping_add(x[b]);
        x[d] = (x[d] ^ x[a]).rotate_left(8);
        x[c] = x[c].wrapping_add(x[d]);
        x[b] = (x[b] ^ x[c]).rotate_left(7);
    }
    for _ in 0..10 {
        quarter(&mut x, 0, 4, 8, 12);
        quarter(&mut x, 1, 5, 9, 13);
        quarter(&mut x, 2, 6, 10, 14);
        quarter(&mut x, 3, 7, 11, 15);
        quarter(&mut x, 0, 5, 10, 15);
        quarter(&mut x, 1, 6, 11, 12);
        quarter(&mut x, 2, 7, 8, 13);
        quarter(&mut x, 3, 4, 9, 14);
    }
    let mut out = [0u8; 64];
    for i in 0..16 {
        out[4 * i..4 * i + 4].copy_from_slice(&x[i].wrapping_add(s[i]).to_le_bytes());
    }
    out
}

fn xor_stream(key: &[u8; 32], nonce: &[u8; 12], data: &mut [u8]) {
    for (i, chunk) in data.chunks_mut(64).enumerate() {
        let k = block(key, 1 + i as u32, nonce);
        for (d, k) in chunk.iter_mut().zip(k) {
            *d ^= k;
        }
    }
}

/// Poly1305 over `msg` (whose length is a multiple of 16, as the AEAD pads it).
fn poly1305(key: &[u8], msg: &[u8]) -> [u8; 16] {
    let le = |d: &[u8], i: usize| u32::from_le_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]]);
    // r, clamped, in five 26-bit limbs.
    let r0 = le(key, 0) & 0x03ff_ffff;
    let r1 = (le(key, 3) >> 2) & 0x03ff_ff03;
    let r2 = (le(key, 6) >> 4) & 0x03ff_c0ff;
    let r3 = (le(key, 9) >> 6) & 0x03f0_3fff;
    let r4 = (le(key, 12) >> 8) & 0x000f_ffff;
    let r = [r0 as u64, r1 as u64, r2 as u64, r3 as u64, r4 as u64];
    let s = [0, r[1] * 5, r[2] * 5, r[3] * 5, r[4] * 5];
    let mut h = [0u64; 5];
    for m in msg.chunks_exact(16) {
        h[0] += (le(m, 0) & 0x03ff_ffff) as u64;
        h[1] += ((le(m, 3) >> 2) & 0x03ff_ffff) as u64;
        h[2] += ((le(m, 6) >> 4) & 0x03ff_ffff) as u64;
        h[3] += ((le(m, 9) >> 6) & 0x03ff_ffff) as u64;
        h[4] += ((le(m, 12) >> 8) | (1 << 24)) as u64;
        let d0 = h[0] * r[0] + h[1] * s[4] + h[2] * s[3] + h[3] * s[2] + h[4] * s[1];
        let mut d1 = h[0] * r[1] + h[1] * r[0] + h[2] * s[4] + h[3] * s[3] + h[4] * s[2];
        let mut d2 = h[0] * r[2] + h[1] * r[1] + h[2] * r[0] + h[3] * s[4] + h[4] * s[3];
        let mut d3 = h[0] * r[3] + h[1] * r[2] + h[2] * r[1] + h[3] * r[0] + h[4] * s[4];
        let mut d4 = h[0] * r[4] + h[1] * r[3] + h[2] * r[2] + h[3] * r[1] + h[4] * r[0];
        d1 += d0 >> 26;
        d2 += d1 >> 26;
        d3 += d2 >> 26;
        d4 += d3 >> 26;
        h = [d0 & 0x03ff_ffff, d1 & 0x03ff_ffff, d2 & 0x03ff_ffff, d3 & 0x03ff_ffff, d4 & 0x03ff_ffff];
        h[0] += (d4 >> 26) * 5;
        h[1] += h[0] >> 26;
        h[0] &= 0x03ff_ffff;
    }
    // Full carry, then reduce modulo 2^130 - 5 without branching.
    for i in 1..4 {
        h[i + 1] += h[i] >> 26;
        h[i] &= 0x03ff_ffff;
    }
    h[0] += (h[4] >> 26) * 5;
    h[4] &= 0x03ff_ffff;
    h[1] += h[0] >> 26;
    h[0] &= 0x03ff_ffff;
    let mut g = [0u64; 5];
    let mut carry = 5;
    for i in 0..5 {
        g[i] = h[i] + carry;
        carry = g[i] >> 26;
        g[i] &= 0x03ff_ffff;
    }
    // carry is 1 exactly when h >= 2^130 - 5.
    let mask = 0u64.wrapping_sub(carry);
    for i in 0..5 {
        h[i] = (h[i] & !mask) | (g[i] & mask);
    }
    let h128 = (h[0] as u128) | (h[1] as u128) << 26 | (h[2] as u128) << 52 | (h[3] as u128) << 78 | (h[4] as u128) << 104;
    let s128 = u128::from_le_bytes(key[16..32].try_into().unwrap_or_default());
    h128.wrapping_add(s128).to_le_bytes()
}

fn tag(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], ciphertext: &[u8]) -> [u8; 16] {
    let otk = block(key, 0, nonce);
    let mut m = Vec::with_capacity(aad.len() + ciphertext.len() + 48);
    for part in [aad, ciphertext] {
        m.extend_from_slice(part);
        m.resize(m.len().next_multiple_of(16), 0);
    }
    m.extend_from_slice(&(aad.len() as u64).to_le_bytes());
    m.extend_from_slice(&(ciphertext.len() as u64).to_le_bytes());
    poly1305(&otk[..32], &m)
}

/// Encrypts: the ciphertext followed by its 16-byte tag.
pub fn seal(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
    let mut out = plaintext.to_vec();
    xor_stream(key, nonce, &mut out);
    let t = tag(key, nonce, aad, &out);
    out.extend_from_slice(&t);
    out
}

/// Checks the tag and decrypts. `None` if anything was altered.
pub fn open(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
    let (ciphertext, t) = sealed.split_at_checked(sealed.len().checked_sub(16)?)?;
    if !ct_eq(&tag(key, nonce, aad, ciphertext), t) {
        return None;
    }
    let mut out = ciphertext.to_vec();
    xor_stream(key, nonce, &mut out);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hex;

    #[test]
    fn rfc8439_section_2_8_2() {
        let key: [u8; 32] = core::array::from_fn(|i| 0x80 + i as u8);
        let nonce: [u8; 12] = hex("070000004041424344454647").try_into().unwrap();
        let aad = hex("50515253c0c1c2c3c4c5c6c7");
        let text = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
        let sealed = seal(&key, &nonce, &aad, text);
        assert_eq!(
            sealed,
            hex("d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d63dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b3692ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc3ff4def08e4b7a9de576d26586cec64b61161ae10b594f09e26a7e902ecbd0600691")
        );
        assert_eq!(open(&key, &nonce, &aad, &sealed).as_deref(), Some(&text[..]));
        let mut bad = sealed.clone();
        bad[3] ^= 1;
        assert!(open(&key, &nonce, &aad, &bad).is_none());
        assert!(open(&key, &nonce, b"other", &sealed).is_none());
        assert!(open(&key, &nonce, &aad, &sealed[..10]).is_none());
    }

    #[test]
    fn rfc8439_poly1305_and_wraparound() {
        // Section 2.5.2 (its message is 34 bytes; the AEAD only ever pads, so use the A.3 vectors).
        // A.3 test 5: h wraps past 2^130 - 5.
        let mut key = [0u8; 32];
        key[0] = 2;
        let msg = [0xffu8; 16];
        let mut want = [0u8; 16];
        want[0] = 3;
        assert_eq!(poly1305(&key, &msg), want);
        // A.3 test 6: adding s wraps past 2^128.
        let mut key = [0u8; 32];
        key[0] = 2;
        key[16..].fill(0xff);
        let mut msg = [0u8; 16];
        msg[0] = 2;
        assert_eq!(poly1305(&key, &msg), want);
    }
}
