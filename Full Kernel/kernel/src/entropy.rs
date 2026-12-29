//! Random bytes for the account: the NovaOS ID, password salts and the recovery key.
//!
//! With RDRAND (every x86-64 PC since about 2013) the bytes come from the CPU's generator, whitened with
//! SHA-256 together with everything below, so a weak generator alone cannot make them predictable.
//!
//! Without it (some virtual machines) they come from timing: how long small pieces of work take in CPU
//! cycles, and when interrupts for keys and mouse movements arrived. That is much better than a clock, but
//! nobody has measured how unpredictable it is on every machine, so [`from_cpu`] lets the account code say so.

use crate::log::SpinLock;
use core::sync::atomic::{AtomicU64, Ordering};
use nova_auth::Sha256;

/// Carried from call to call, so no output can repeat or be worked out from a later one.
static POOL: SpinLock<[u8; 32]> = SpinLock::new([0; 32]);
/// The arrival times of input, folded together (cheap enough for an interrupt handler).
static ARRIVALS: AtomicU64 = AtomicU64::new(0);

/// Something unpredictable just happened (a key, a mouse packet).
pub fn stir() {
    let old = ARRIVALS.load(Ordering::Relaxed);
    ARRIVALS.store(old.rotate_left(7) ^ nova_x86::rdtsc().wrapping_mul(0x9E37_79B9_7F4A_7C15), Ordering::Relaxed);
}

/// Does this CPU have a random number generator?
pub fn from_cpu() -> bool {
    nova_x86::rdrand64().is_some()
}

/// 32 fresh random bytes.
fn block() -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(&POOL.with(|p| *p));
    let mut hardware = 0;
    for _ in 0..8 {
        if let Some(v) = nova_x86::rdrand64() {
            h.update(&v.to_le_bytes());
            hardware += 1;
        }
    }
    // Timing: how long a little hashing takes varies with caches, interrupts and the other CPUs.
    let rounds = if hardware == 8 { 16 } else { 4096 };
    let mut last = nova_x86::rdtsc();
    for i in 0..rounds as u64 {
        core::hint::black_box(nova_auth::sha256(&(i ^ last).to_le_bytes()));
        let now = nova_x86::rdtsc();
        h.update(&now.wrapping_sub(last).to_le_bytes());
        last = now;
    }
    h.update(&last.to_le_bytes());
    h.update(&ARRIVALS.load(Ordering::Relaxed).to_le_bytes());
    h.update(&crate::interrupts::ticks().to_le_bytes());
    if let Some(t) = crate::rtc::now() {
        h.update(&[t.second, t.minute, t.hour, t.day, t.month]);
    }
    let mixed = h.finish();
    // Two different hashes of the mix: one is given out, the other becomes the new pool.
    let mut out = Sha256::new();
    out.update(b"out");
    out.update(&mixed);
    let mut keep = Sha256::new();
    keep.update(b"keep");
    keep.update(&mixed);
    let next = keep.finish();
    POOL.with(|p| {
        for (a, b) in p.iter_mut().zip(next) {
            *a ^= b;
        }
    });
    out.finish()
}

/// `N` (at most 32) random bytes.
pub fn bytes<const N: usize>() -> [u8; N] {
    const { assert!(N <= 32) };
    let mut out = [0u8; N];
    out.copy_from_slice(&block()[..N]);
    out
}
