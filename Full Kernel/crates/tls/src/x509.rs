//! Reading an X.509 certificate (RFC 5280).

use crate::der::*;
use nova_crypto::ecdsa::Curve;
use nova_crypto::hash::Hash;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PublicKey<'a> {
    Rsa { n: &'a [u8], e: &'a [u8] },
    Ec { curve: Curve, point: &'a [u8] },
    /// A kind Nova cannot check.
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignatureAlgorithm {
    RsaPkcs1(Hash),
    RsaPss(Hash),
    Ecdsa(Hash),
    /// SHA-1, MD5, Ed25519...: never accepted.
    Other,
}

#[derive(Clone, Copy)]
pub struct Certificate<'a> {
    /// The signed part, as it was signed.
    pub tbs: &'a [u8],
    pub signature_algorithm: SignatureAlgorithm,
    pub signature: &'a [u8],
    /// Names are compared as encoded.
    pub issuer: &'a [u8],
    pub subject: &'a [u8],
    /// Seconds since 1970.
    pub not_before: i64,
    pub not_after: i64,
    pub key: PublicKey<'a>,
    /// basicConstraints says this is an authority.
    pub is_ca: bool,
    pub path_len: Option<u32>,
    /// keyUsage allows signing certificates (true if there is no keyUsage).
    pub may_sign_certificates: bool,
    /// keyUsage allows signing handshakes (true if there is no keyUsage).
    pub may_sign: bool,
    /// extendedKeyUsage allows TLS servers (true if there is none).
    pub for_servers: bool,
    /// The contents of subjectAltName.
    pub alt_names: Option<&'a [u8]>,
    /// The contents of nameConstraints.
    pub name_constraints: Option<&'a [u8]>,
}

const OID_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
const OID_RSA_PSS: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0a];
const OID_PKCS1: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01]; // + 0x0b/0c/0d
const OID_ECDSA: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03]; // + 02/03/04
const OID_EC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_P256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const OID_P384: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x22];
const OID_SHA2: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02]; // + 01/02/03
const OID_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x0f];
const OID_ALT_NAME: &[u8] = &[0x55, 0x1d, 0x11];
const OID_BASIC: &[u8] = &[0x55, 0x1d, 0x13];
const OID_NAME_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 0x1e];
const OID_POLICIES: &[u8] = &[0x55, 0x1d, 0x20];
const OID_EXT_USAGE: &[u8] = &[0x55, 0x1d, 0x25];
const OID_SERVER_AUTH: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];
const OID_ANY_USAGE: &[u8] = &[0x55, 0x1d, 0x25, 0x00];

fn hash_of(last: u8) -> Option<Hash> {
    match last {
        1 => Some(Hash::Sha256),
        2 => Some(Hash::Sha384),
        3 => Some(Hash::Sha512),
        _ => None,
    }
}

fn algorithm(mut a: Der<'_>) -> Option<SignatureAlgorithm> {
    use SignatureAlgorithm::*;
    let oid = a.expect(OID)?.value;
    let (&last, prefix) = oid.split_last()?;
    Some(if prefix == OID_PKCS1 && (0x0b..=0x0d).contains(&last) {
        RsaPkcs1(hash_of(last - 0x0a)?)
    } else if prefix == OID_ECDSA && (2..=4).contains(&last) {
        Ecdsa(hash_of(last - 1)?)
    } else if oid == OID_RSA_PSS {
        // RSASSA-PSS-params: [0] hash, [1] MGF, [2] salt length. Only the usual
        // matched sets (salt as long as the hash) are accepted.
        let mut params = a.open(SEQUENCE)?;
        let mut hash_alg = params.open(0xa0)?.open(SEQUENCE)?;
        let h = hash_alg.expect(OID)?.value;
        let (&n, prefix) = h.split_last()?;
        let hash = if prefix == OID_SHA2 { hash_of(n)? } else { return Some(Other) };
        params.expect(0xa1)?;
        let salt = params.open(0xa2)?.expect(INTEGER)?.value;
        if salt == [hash.size() as u8] { RsaPss(hash) } else { Other }
    } else {
        Other
    })
}

fn public_key<'a>(mut spki: Der<'a>) -> Option<PublicKey<'a>> {
    let mut alg = spki.open(SEQUENCE)?;
    let kind = alg.expect(OID)?.value;
    let bits = spki.expect(BIT_STRING)?.value;
    let (&unused, key) = bits.split_first()?;
    if unused != 0 {
        return None;
    }
    if kind == OID_RSA {
        let mut k = Der(key).open(SEQUENCE)?;
        let n = k.expect(INTEGER)?.value;
        let e = k.expect(INTEGER)?.value;
        Some(PublicKey::Rsa { n, e })
    } else if kind == OID_EC_KEY {
        let curve = match alg.expect(OID)?.value {
            c if c == OID_P256 => Curve::P256,
            c if c == OID_P384 => Curve::P384,
            _ => return Some(PublicKey::Other),
        };
        Some(PublicKey::Ec { curve, point: key })
    } else {
        Some(PublicKey::Other)
    }
}

/// Days from 1970-01-01 to a date in the Gregorian calendar.
fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Seconds since 1970 for a UTC date and time.
pub fn unix_time(year: i64, month: i64, day: i64, hour: i64, minute: i64, second: i64) -> i64 {
    days(year, month, day) * 86400 + hour * 3600 + minute * 60 + second
}

fn time(t: Tlv<'_>) -> Option<i64> {
    let v = t.value;
    let digits = |a: usize, n: usize| -> Option<i64> { v.get(a..a + n)?.iter().try_fold(0i64, |acc, &c| c.is_ascii_digit().then(|| acc * 10 + (c - b'0') as i64)) };
    let (year, rest) = match t.tag {
        UTC_TIME if v.len() == 13 => {
            let y = digits(0, 2)?;
            (if y >= 50 { 1900 + y } else { 2000 + y }, 2)
        }
        GENERALIZED_TIME if v.len() == 15 => (digits(0, 4)?, 4),
        _ => return None,
    };
    if v.last() != Some(&b'Z') {
        return None;
    }
    let (m, d, h, min, s) = (digits(rest, 2)?, digits(rest + 2, 2)?, digits(rest + 4, 2)?, digits(rest + 6, 2)?, digits(rest + 8, 2)?);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || h > 23 || min > 59 || s > 60 {
        return None;
    }
    Some(unix_time(year, m, d, h, min, s))
}

pub fn parse(der: &[u8]) -> Option<Certificate<'_>> {
    let mut outer = Der(der);
    let mut cert = outer.open(SEQUENCE)?;
    if !outer.is_empty() {
        return None;
    }
    let tbs = cert.expect(SEQUENCE)?;
    let outer_algorithm = cert.expect(SEQUENCE)?;
    let sig_bits = cert.expect(BIT_STRING)?.value;
    let signature = sig_bits.split_first().filter(|(unused, _)| **unused == 0)?.1;

    let mut t = Der(tbs.value);
    let version = t.optional(0xa0)?;
    t.expect(INTEGER)?; // serial number
    // The algorithm inside the signed part must match the outer one.
    if t.expect(SEQUENCE)?.raw != outer_algorithm.raw {
        return None;
    }
    let issuer = t.expect(SEQUENCE)?.raw;
    let mut validity = t.open(SEQUENCE)?;
    let not_before = time(validity.read()?)?;
    let not_after = time(validity.read()?)?;
    let subject = t.expect(SEQUENCE)?.raw;
    let key = public_key(t.open(SEQUENCE)?)?;

    let mut c = Certificate {
        tbs: tbs.raw,
        signature_algorithm: algorithm(Der(outer_algorithm.value))?,
        signature,
        issuer,
        subject,
        not_before,
        not_after,
        key,
        is_ca: false,
        path_len: None,
        may_sign_certificates: true,
        may_sign: true,
        for_servers: true,
        alt_names: None,
        name_constraints: None,
    };
    // issuerUniqueID, subjectUniqueID, then [3] extensions.
    t.optional(0x81)?;
    t.optional(0x82)?;
    if let Some(wrapper) = t.optional(0xa3)? {
        version.as_ref()?;
        let mut list = Der(wrapper.value).open(SEQUENCE)?;
        while !list.is_empty() {
            extension(&mut c, list.open(SEQUENCE)?)?;
        }
    }
    t.is_empty().then_some(c)
}

fn extension<'a>(c: &mut Certificate<'a>, mut e: Der<'a>) -> Option<()> {
    let oid = e.expect(OID)?.value;
    let critical = e.optional(BOOLEAN)?.is_some_and(|b| b.value != [0]);
    let value = e.expect(OCTET_STRING)?.value;
    let mut v = Der(value);
    if oid == OID_BASIC {
        let mut s = v.open(SEQUENCE)?;
        c.is_ca = s.optional(BOOLEAN)?.is_some_and(|b| b.value != [0]);
        if let Some(n) = s.optional(INTEGER)? {
            c.path_len = Some(n.value.iter().try_fold(0u32, |a, &b| a.checked_mul(256)?.checked_add(b as u32))?);
        }
    } else if oid == OID_KEY_USAGE {
        let bits = v.expect(BIT_STRING)?.value;
        let first = bits.get(1).copied().unwrap_or(0);
        c.may_sign = first & 0x80 != 0;
        c.may_sign_certificates = first & 0x04 != 0;
    } else if oid == OID_EXT_USAGE {
        let mut s = v.open(SEQUENCE)?;
        c.for_servers = false;
        while !s.is_empty() {
            let u = s.expect(OID)?.value;
            c.for_servers |= u == OID_SERVER_AUTH || u == OID_ANY_USAGE;
        }
    } else if oid == OID_ALT_NAME {
        c.alt_names = Some(v.expect(SEQUENCE)?.value);
    } else if oid == OID_NAME_CONSTRAINTS {
        c.name_constraints = Some(v.expect(SEQUENCE)?.value);
    } else if critical && oid != OID_POLICIES {
        // An unknown rule marked "must be understood".
        return None;
    }
    Some(())
}
