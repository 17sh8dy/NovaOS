//! The cryptography Nova's TLS client needs, written for Nova and tested on the
//! host against published test vectors (and, in `crates/tls`, against
//! signatures and servers made by OpenSSL).
//!
//! * [`hash`]: SHA-256/384/512; [`kdf`]: HKDF for the TLS 1.3 key schedule.
//! * [`x25519`], [`chapoly`]: key agreement and the record cipher. These touch
//!   secrets, so they take no secret-dependent branches or table indexes.
//! * [`rsa`], [`ecdsa`]: signature *verification* only (everything they see is
//!   public, so they need not be constant-time).
//!
//! This has not been reviewed by anyone but its author. Treat it accordingly.

#![no_std]

extern crate alloc;

#[cfg(test)]
extern crate std;

pub mod bignum;
pub mod chapoly;
pub mod ecdsa;
pub mod hash;
pub mod kdf;
pub mod rsa;
pub mod x25519;

pub use nova_auth::{Hmac, ct_eq, hmac_sha256};

#[cfg(test)]
pub(crate) fn hex(s: &str) -> alloc::vec::Vec<u8> {
    let s: alloc::vec::Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    s.chunks(2).map(|c| u8::from_str_radix(core::str::from_utf8(c).unwrap(), 16).unwrap()).collect()
}
