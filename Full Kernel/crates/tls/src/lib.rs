//! A TLS 1.3 client (RFC 8446) with certificate checking (RFC 5280), as pure
//! logic: bytes from the network go in, bytes to send and plaintext come out.
//!
//! * One cipher suite (`TLS_CHACHA20_POLY1305_SHA256`), one key exchange
//!   (X25519). No TLS 1.2, no session resumption, no client certificates.
//! * The server's certificate must chain to one of the built-in [`Roots`]
//!   (Mozilla's list), be in date and name the host. Revocation is **not**
//!   checked.
//!
//! This has not been reviewed by anyone but its author.

#![no_std]

extern crate alloc;

#[cfg(test)]
extern crate std;

mod client;
pub mod der;
pub mod verify;
pub mod x509;

pub use client::{Client, Secrets};
pub use verify::Roots;

/// Why a connection cannot be trusted or continued.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error(pub &'static str);

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.0)
    }
}
