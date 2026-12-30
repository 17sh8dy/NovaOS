//! The account around the password: the NovaOS ID, the recovery key, and advice on choosing a password.
//!
//! * The **NovaOS ID** is a random UUID (version 4, RFC 9562). It names this installation's account. It is
//!   an identifier, not a secret: knowing it proves nothing, and nothing in Nova accepts it as a login.
//! * The **recovery key** is 120 random bits written as six groups of four characters. It is the only way
//!   back in when the password is forgotten, so it is treated like a password: only its salted PBKDF2
//!   [`Record`](crate::Record) is stored and the key itself is shown once.
//!
//! The caller supplies the random bytes; this module never invents any.

use alloc::string::String;
use core::fmt;

// ---- NovaOS ID ----

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct NovaId([u8; 16]);

impl NovaId {
    /// A version 4 UUID made from 16 random bytes.
    pub fn from_random(mut b: [u8; 16]) -> Self {
        b[6] = b[6] & 0x0F | 0x40;
        b[8] = b[8] & 0x3F | 0x80;
        Self(b)
    }

    /// Parses the usual 8-4-4-4-12 form. Only version 4 IDs are ours.
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        if s.len() != 36 || !s.is_ascii() || [8, 13, 18, 23].iter().any(|&i| s.as_bytes()[i] != b'-') {
            return None;
        }
        let hex: String = s.chars().filter(|c| *c != '-').collect();
        let b = crate::unhex::<16>(&hex)?;
        (b[6] >> 4 == 4 && b[8] >> 6 == 2).then_some(Self(b))
    }
}

impl fmt::Display for NovaId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, b) in self.0.iter().enumerate() {
            if matches!(i, 4 | 6 | 8 | 10) {
                f.write_str("-")?;
            }
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

// ---- Recovery key ----

/// Crockford's base 32: no I, L, O or U, so nothing in a handwritten key can be mistaken for something else.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
pub const KEY_BYTES: usize = 15;
/// Characters in a key, without the dashes.
pub const KEY_CHARS: usize = 24;
pub const KEY_GROUPS: usize = KEY_CHARS / 4;

/// Writes 120 random bits as `XXXX-XXXX-XXXX-XXXX-XXXX-XXXX`.
pub fn recovery_key(random: &[u8; KEY_BYTES]) -> String {
    let mut out = String::with_capacity(KEY_CHARS + KEY_GROUPS);
    for i in 0..KEY_CHARS {
        if i > 0 && i.is_multiple_of(4) {
            out.push('-');
        }
        let bit = i * 5;
        let pair = (random[bit / 8] as u16) << 8 | *random.get(bit / 8 + 1).unwrap_or(&0) as u16;
        out.push(ALPHABET[(pair >> (11 - bit % 8) & 31) as usize] as char);
    }
    out
}

/// What was typed, brought into the exact form the key was made in: any case, with or without dashes and
/// spaces, O for 0 and I or L for 1. `None` if it cannot be a recovery key.
pub fn normalize_key(typed: &str) -> Option<String> {
    let mut out = String::with_capacity(KEY_CHARS + KEY_GROUPS);
    let mut n = 0;
    for c in typed.chars().filter(|c| !matches!(c, '-' | ' ')) {
        let c = match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        };
        if !c.is_ascii() || !ALPHABET.contains(&(c as u8)) || n == KEY_CHARS {
            wipe(&mut out);
            return None;
        }
        if n > 0 && n % 4 == 0 {
            out.push('-');
        }
        out.push(c);
        n += 1;
    }
    if n == KEY_CHARS {
        return Some(out);
    }
    wipe(&mut out);
    None
}

/// Overwrites a secret before its memory is given back.
pub fn wipe(s: &mut String) {
    // SAFETY: zero bytes are valid UTF-8, and the length does not change until `clear`.
    for b in unsafe { s.as_mut_vec() } {
        // SAFETY: `b` is a valid, exclusive reference; volatile so the write is not optimised away.
        unsafe { core::ptr::write_volatile(b, 0) };
    }
    s.clear();
}

// ---- Choosing a password ----

/// The shortest new password Nova accepts (passwords set by earlier versions keep working).
pub const MIN_LEN: usize = 3;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Strength {
    TooShort,
    Weak,
    Fair,
    Good,
    Strong,
}

impl Strength {
    pub fn label(self) -> &'static str {
        match self {
            Self::TooShort => "Too short",
            Self::Weak => "Weak",
            Self::Fair => "Fair",
            Self::Good => "Good",
            Self::Strong => "Strong",
        }
    }

    /// Filled bars of a four-bar meter.
    pub fn bars(self) -> usize {
        match self {
            Self::TooShort => 0,
            Self::Weak => 1,
            Self::Fair => 2,
            Self::Good => 3,
            Self::Strong => 4,
        }
    }
}

/// Passwords (and starts of passwords) that guessing programs try first.
const COMMON: [&str; 30] = [
    "password", "passw0rd", "qwerty", "qwertz", "azerty", "12345", "123123", "abc123", "abcdef", "letmein", "welcome", "iloveyou", "monkey", "dragon", "football", "baseball", "superman", "batman", "sunshine",
    "princess", "admin", "master", "shadow", "secret", "login", "starwars", "trustno1", "novaos", "changeme", "11111",
];

/// A rough guess at how hard `pw` is to guess, and the most useful advice. It is guidance, not a guarantee.
pub fn strength(pw: &str) -> (Strength, &'static str) {
    let n = pw.chars().count();
    if n < MIN_LEN {
        return (Strength::TooShort, "Use at least 3 characters");
    }
    if n < 8 {
        return (Strength::Weak, "Short passwords are quick to guess");
    }
    let lower: String = pw.chars().map(|c| c.to_ascii_lowercase()).collect();
    if COMMON.iter().any(|c| lower.contains(c) && lower.len() < c.len() + 7) {
        return (Strength::Weak, "This is based on a very common password");
    }
    // Repeats (aaa) and runs (abc, 321) add almost nothing to guess.
    let codes: alloc::vec::Vec<i32> = lower.chars().map(|c| c as i32).collect();
    let predictable = codes.windows(3).filter(|w| w[1] - w[0] == w[2] - w[1] && (w[1] - w[0]).abs() <= 1).count();
    let effective = n - predictable.min(n);
    let classes = [pw.chars().any(|c| c.is_ascii_lowercase()), pw.chars().any(|c| c.is_ascii_uppercase()), pw.chars().any(|c| c.is_ascii_digit()), pw.chars().any(|c| !c.is_ascii_alphanumeric())];
    let classes = classes.iter().filter(|&&b| b).count();
    // Length counts most: each class is worth about two more characters.
    let score = effective + 2 * (classes - classes.min(1));
    match score {
        0..=8 => (Strength::Weak, if predictable > 2 { "Avoid repeats and runs like 1234" } else { "Longer is better: try three random words" }),
        9..=12 => (Strength::Fair, "A few more characters would help"),
        13..=16 => (Strength::Good, "Good. Longer is better still"),
        _ => (Strength::Strong, "Hard to guess"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::string::ToString;

    #[test]
    fn ids_are_version_4_uuids_and_round_trip() {
        let id = NovaId::from_random([0xFF; 16]);
        assert_eq!(id.to_string(), "ffffffff-ffff-4fff-bfff-ffffffffffff");
        assert_eq!(NovaId::from_random([0; 16]).to_string(), "00000000-0000-4000-8000-000000000000");
        assert_eq!(NovaId::parse(&(id.to_string() + "\n")), Some(id));
        assert_ne!(NovaId::from_random([1; 16]), NovaId::from_random([2; 16]));
        for bad in ["", "ffffffff-ffff-4fff-bfff-fffffffffff", "ffffffff-ffff-1fff-bfff-ffffffffffff", "ffffffff-ffff-4fff-0fff-ffffffffffff", "gfffffff-ffff-4fff-bfff-ffffffffffff", "ffffffffffff-4fff-bfff-ffff-ffffffff"] {
            assert_eq!(NovaId::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn recovery_keys_use_every_bit() {
        assert_eq!(recovery_key(&[0; KEY_BYTES]), "0000-0000-0000-0000-0000-0000");
        assert_eq!(recovery_key(&[0xFF; KEY_BYTES]), "ZZZZ-ZZZZ-ZZZZ-ZZZZ-ZZZZ-ZZZZ");
        let mut seen = std::collections::HashSet::new();
        for bit in 0..KEY_BYTES * 8 {
            let mut r = [0u8; KEY_BYTES];
            r[bit / 8] = 0x80 >> (bit % 8);
            assert!(seen.insert(recovery_key(&r)), "bit {bit} changes the key");
        }
        assert_eq!(seen.len(), 120);
    }

    #[test]
    fn typed_keys_are_forgiven_their_form_but_not_their_content() {
        let key = recovery_key(&[0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC, 0xDE, 0xF0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(normalize_key(&key).as_deref(), Some(key.as_str()));
        assert_eq!(normalize_key(&key.to_lowercase().replace('-', " ")).as_deref(), Some(key.as_str()));
        assert_eq!(normalize_key("oooo-iiii-llll-0000-1111-0000").as_deref(), Some("0000-1111-1111-0000-1111-0000"));
        assert_eq!(normalize_key(&key[..key.len() - 1]), None, "too short");
        assert_eq!(normalize_key(&(key.clone() + "0")), None, "too long");
        assert_eq!(normalize_key("UUUU-0000-0000-0000-0000-0000"), None, "U is not in the alphabet");
        assert_eq!(normalize_key(""), None);
    }

    #[test]
    fn a_recovery_key_is_checked_like_a_password() {
        let key = recovery_key(&[7; KEY_BYTES]);
        let r = crate::Record::new(&key, [3; crate::SALT_LEN], 10);
        assert!(r.verify(&normalize_key(&key.to_lowercase()).unwrap()));
        assert!(!r.verify(&recovery_key(&[8; KEY_BYTES])));
        assert!(!r.to_line().contains(&key), "the record does not hold the key");
    }

    #[test]
    fn strength_advice() {
        assert_eq!(strength("ab").0, Strength::TooShort);
        assert_eq!(strength("abc").0, Strength::Weak);
        assert_eq!(strength("aB3$xYz").0, Strength::Weak, "short is weak however mixed");
        assert_eq!(strength("password1").0, Strength::Weak);
        assert_eq!(strength("Qwerty123!").0, Strength::Weak);
        assert_eq!(strength("aaaaaaaaaaaa").0, Strength::Weak);
        assert_eq!(strength("1234567890").0, Strength::Weak);
        assert!(strength("tr7mzekq").0 <= Strength::Fair);
        assert!(strength("Tr7m-Zekq9").0 >= Strength::Good);
        assert_eq!(strength("copper lantern orbit fig").0, Strength::Strong);
        assert!(strength("Second-pw2").0 >= Strength::Fair);
        for s in [Strength::TooShort, Strength::Weak, Strength::Fair, Strength::Good, Strength::Strong] {
            assert!(!s.label().is_empty() && s.bars() <= 4);
        }
    }

    #[test]
    fn wiping_empties_the_string() {
        let mut s = String::from("hunter2");
        wipe(&mut s);
        assert!(s.is_empty());
    }
}
