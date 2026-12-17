//! Deciding whether to trust a server's certificate: a chain of signatures from
//! it to a built-in root, every link in date and allowed to sign, and the
//! certificate naming the host we asked for.

use crate::Error;
use crate::der::{Der, SEQUENCE};
use crate::x509::{self, Certificate, PublicKey, SignatureAlgorithm};
use alloc::vec::Vec;
use nova_crypto::rsa::{self, Padding};
use nova_crypto::{ecdsa, hash::Hash};

/// Mozilla's root certificates, as `tools/make_roots.py` packed them.
const MOZILLA: &[u8] = include_bytes!("../roots.bin");
const MAX_DEPTH: usize = 6;
/// Bounds the work a hostile chain can cause.
const MAX_SIGNATURE_CHECKS: u32 = 32;

/// The trusted certificates.
pub struct Roots<'a> {
    certs: Vec<&'a [u8]>,
}

impl Roots<'static> {
    pub fn mozilla() -> Self {
        let mut certs = Vec::new();
        let mut d = MOZILLA;
        while d.len() >= 2 {
            let n = u16::from_be_bytes([d[0], d[1]]) as usize;
            let Some(c) = d.get(2..2 + n) else { break };
            certs.push(c);
            d = &d[2 + n..];
        }
        Roots { certs }
    }
}

impl<'a> Roots<'a> {
    pub fn only(certs: Vec<&'a [u8]>) -> Self {
        Roots { certs }
    }

    /// Adds one more trusted certificate (the tests' own authority).
    pub fn add(&mut self, der: &'a [u8]) {
        self.certs.push(der);
    }

    pub fn len(&self) -> usize {
        self.certs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.certs.is_empty()
    }
}

/// Checks `signature` over `message` by `key`.
pub fn check_signature(key: &PublicKey<'_>, algorithm: SignatureAlgorithm, message: &[u8], signature: &[u8]) -> bool {
    match (*key, algorithm) {
        (PublicKey::Rsa { n, e }, SignatureAlgorithm::RsaPkcs1(h)) => rsa::verify(n, e, Padding::Pkcs1, h, message, signature),
        (PublicKey::Rsa { n, e }, SignatureAlgorithm::RsaPss(h)) => rsa::verify(n, e, Padding::Pss, h, message, signature),
        (PublicKey::Ec { curve, point }, SignatureAlgorithm::Ecdsa(h)) => ecdsa::verify(curve, point, &digest(h, message), signature),
        _ => false,
    }
}

fn digest(h: Hash, message: &[u8]) -> Vec<u8> {
    h.digest(&[message])
}

/// The name a connection is for.
enum Host<'a> {
    Name(&'a str),
    Address([u8; 4]),
}

fn host(name: &str) -> Host<'_> {
    let mut ip = [0u8; 4];
    let mut parts = name.split('.');
    let is_ip = ip.iter_mut().all(|b| parts.next().and_then(|p| p.parse().ok()).map(|v| *b = v).is_some()) && parts.next().is_none();
    if is_ip { Host::Address(ip) } else { Host::Name(name.strip_suffix('.').unwrap_or(name)) }
}

/// subjectAltName entry tags.
const DNS_NAME: u8 = 0x82;
const IP_ADDRESS: u8 = 0x87;

/// Does the certificate's pattern (maybe `*.example.com`) cover `name`?
fn dns_matches(pattern: &[u8], name: &str) -> bool {
    if let Some(suffix) = pattern.strip_prefix(b"*.") {
        // One whole label, and never a whole top-level domain.
        match name.split_once('.') {
            Some((first, rest)) => !first.is_empty() && suffix.contains(&b'.') && rest.as_bytes().eq_ignore_ascii_case(suffix),
            None => false,
        }
    } else {
        name.as_bytes().eq_ignore_ascii_case(pattern)
    }
}

fn names_host(cert: &Certificate<'_>, wanted: &Host<'_>) -> bool {
    let mut names = Der(cert.alt_names.unwrap_or_default());
    while let Some(n) = names.read() {
        let hit = match wanted {
            Host::Name(h) => n.tag == DNS_NAME && dns_matches(n.value, h),
            Host::Address(ip) => n.tag == IP_ADDRESS && n.value == ip,
        };
        if hit {
            return true;
        }
    }
    false
}

/// Is `name` inside the constraint `base` (itself, or any name under it)?
fn dns_within(name: &[u8], base: &[u8]) -> bool {
    if base.is_empty() {
        return true;
    }
    if base[0] == b'.' {
        return name.len() > base.len() && name[name.len() - base.len()..].eq_ignore_ascii_case(base);
    }
    name.len() >= base.len()
        && name[name.len() - base.len()..].eq_ignore_ascii_case(base)
        && (name.len() == base.len() || name[name.len() - base.len() - 1] == b'.')
}

/// May an authority with these name constraints vouch for `leaf`? Understands
/// DNS names and IPv4 addresses; other kinds of name are never relied on.
fn constraints_allow(constraints: &[u8], leaf: &Certificate<'_>) -> bool {
    let mut permitted: Vec<(u8, &[u8])> = Vec::new();
    let mut excluded: Vec<(u8, &[u8])> = Vec::new();
    let mut c = Der(constraints);
    while let Some(part) = c.read() {
        let list = match part.tag {
            0xa0 => &mut permitted,
            0xa1 => &mut excluded,
            _ => return false,
        };
        let mut subtrees = Der(part.value);
        while !subtrees.is_empty() {
            let Some(base) = subtrees.open(SEQUENCE).and_then(|mut s| s.read()) else { return false };
            list.push((base.tag, base.value));
        }
    }
    let inside = |tag: u8, name: &[u8], base: &[u8]| match tag {
        DNS_NAME => dns_within(name, base),
        IP_ADDRESS => name.len() == 4 && base.len() == 8 && (0..4).all(|i| name[i] & base[4 + i] == base[i] & base[4 + i]),
        _ => false,
    };
    let mut names = Der(leaf.alt_names.unwrap_or_default());
    while let Some(n) = names.read() {
        if n.tag != DNS_NAME && n.tag != IP_ADDRESS {
            continue;
        }
        // A wildcard covers names under its suffix.
        let name = n.value.strip_prefix(b"*.").unwrap_or(n.value);
        if excluded.iter().any(|&(t, base)| t == n.tag && inside(t, name, base)) {
            return false;
        }
        let mut of_kind = permitted.iter().filter(|p| p.0 == n.tag).peekable();
        if of_kind.peek().is_some() && !of_kind.any(|&(t, base)| inside(t, name, base)) {
            return false;
        }
    }
    true
}

struct Search<'a, 'r> {
    roots: Vec<Certificate<'r>>,
    intermediates: Vec<Certificate<'a>>,
    leaf: Certificate<'a>,
    now: i64,
    checks: u32,
    /// The most useful reason seen for rejecting a path.
    why: &'static str,
}

impl<'a> Search<'a, '_> {
    /// One signature check, counted. False once the budget is spent.
    fn signed(&mut self, key: &PublicKey<'_>, cert: &Certificate<'_>) -> bool {
        if self.checks == MAX_SIGNATURE_CHECKS {
            return false;
        }
        self.checks += 1;
        let ok = check_signature(key, cert.signature_algorithm, cert.tbs, cert.signature);
        if !ok {
            self.why = "a signature in the certificate chain is wrong";
        }
        ok
    }

    /// May this authority issue a certificate with `below` authorities between it and the leaf?
    fn may_issue(&mut self, ca: &Certificate<'_>, below: usize) -> bool {
        if self.now > ca.not_after || self.now < ca.not_before {
            self.why = "a certificate in the chain is out of date";
            return false;
        }
        if !ca.may_sign_certificates || !ca.for_servers || ca.path_len.is_some_and(|m| below as u32 > m) {
            self.why = "a certificate in the chain is not allowed to issue it";
            return false;
        }
        if ca.name_constraints.is_some_and(|nc| !constraints_allow(nc, &self.leaf)) {
            self.why = "the authority may not vouch for this name";
            return false;
        }
        true
    }

    /// Is there a path from `cert` to a root? `path` holds the intermediates
    /// already used below it.
    fn trusted(&mut self, cert: &Certificate<'_>, path: &mut Vec<usize>) -> bool {
        for i in 0..self.roots.len() {
            if self.roots[i].subject != cert.issuer {
                continue;
            }
            let (key, not_before, not_after, path_len, constraints) = {
                let r = &self.roots[i];
                (r.key, r.not_before, r.not_after, r.path_len, r.name_constraints)
            };
            if self.now > not_after || self.now < not_before {
                self.why = "the root certificate has expired";
                continue;
            }
            if path_len.is_some_and(|m| path.len() as u32 > m) || constraints.is_some_and(|nc| !constraints_allow(nc, &self.leaf)) {
                self.why = "the authority may not vouch for this name";
                continue;
            }
            if self.signed(&key, cert) {
                return true;
            }
        }
        if path.len() >= MAX_DEPTH {
            return false;
        }
        for i in 0..self.intermediates.len() {
            if path.contains(&i) || self.intermediates[i].subject != cert.issuer {
                continue;
            }
            let ca = self.intermediates[i];
            if !ca.is_ca {
                self.why = "a certificate in the chain is not allowed to issue it";
                continue;
            }
            if !self.may_issue(&ca, path.len()) || !self.signed(&ca.key, cert) {
                continue;
            }
            path.push(i);
            let ok = self.trusted(&ca, path);
            path.pop();
            if ok {
                return true;
            }
        }
        false
    }
}

/// Checks the certificates a server sent (its own first) for `server_name` at
/// time `now` (seconds since 1970). Returns the server's certificate.
pub fn verify<'a>(chain: &[&'a [u8]], server_name: &str, roots: &Roots<'_>, now: i64) -> Result<Certificate<'a>, Error> {
    let first = chain.first().ok_or(Error("the server sent no certificate"))?;
    let leaf = x509::parse(first).ok_or(Error("the server's certificate cannot be read"))?;
    if !names_host(&leaf, &host(server_name)) {
        return Err(Error("the certificate is for a different name"));
    }
    if now > leaf.not_after {
        return Err(Error("the certificate has expired (is the PC's clock right?)"));
    }
    if now < leaf.not_before {
        return Err(Error("the certificate is not valid yet (is the PC's clock right?)"));
    }
    if !leaf.for_servers || !leaf.may_sign {
        return Err(Error("the certificate is not meant for a web server"));
    }
    let mut search = Search {
        roots: roots.certs.iter().filter_map(|c| x509::parse(c)).collect(),
        // Anything unreadable is simply no use for building a path.
        intermediates: chain[1..].iter().take(10).filter_map(|c| x509::parse(c)).collect(),
        leaf,
        now,
        checks: 0,
        why: "the certificate is not signed by an authority Nova trusts",
    };
    if search.trusted(&leaf, &mut Vec::new()) { Ok(leaf) } else { Err(Error(search.why)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! cert {
        ($name:literal) => {
            include_bytes!(concat!("../testdata/", $name, ".der")).as_slice()
        };
    }

    // The test certificates run from the day they were made for 100 years.
    const NOW: i64 = 2_000_000_000;

    fn roots() -> Roots<'static> {
        Roots::only(alloc::vec![cert!("root"), cert!("root-ec")])
    }

    fn check(chain: &[&[u8]], name: &str) -> Result<(), &'static str> {
        verify(chain, name, &roots(), NOW).map(|_| ()).map_err(|e| e.0)
    }

    #[test]
    fn good_chains_of_every_key_kind() {
        assert_eq!(check(&[cert!("rsa"), cert!("inter")], "localhost"), Ok(()));
        assert_eq!(check(&[cert!("rsa-pss-signed"), cert!("inter")], "LOCALHOST."), Ok(()));
        assert_eq!(check(&[cert!("p256"), cert!("inter-ec")], "127.0.0.1"), Ok(()));
        // Extra and misordered certificates do not matter.
        assert_eq!(check(&[cert!("p384"), cert!("inter"), cert!("selfsigned"), cert!("inter-ec")], "localhost"), Ok(()));
    }

    #[test]
    fn bad_chains_are_refused() {
        let untrusted = Err("the certificate is not signed by an authority Nova trusts");
        assert_eq!(check(&[cert!("untrusted"), cert!("other-root")], "localhost"), untrusted);
        assert_eq!(check(&[cert!("selfsigned")], "localhost"), untrusted);
        assert_eq!(check(&[cert!("p256")], "localhost"), untrusted, "the intermediate is missing");
        assert_eq!(check(&[cert!("sha1"), cert!("inter")], "localhost"), Err("a signature in the certificate chain is wrong"));
        assert_eq!(check(&[cert!("expired"), cert!("inter-ec")], "localhost"), Err("the certificate has expired (is the PC's clock right?)"));
        assert_eq!(check(&[cert!("wrong-name"), cert!("inter-ec")], "localhost"), Err("the certificate is for a different name"));
        assert_eq!(check(&[cert!("under-leaf"), cert!("p256"), cert!("inter-ec")], "localhost"), Err("a certificate in the chain is not allowed to issue it"));
        assert_eq!(check(&[cert!("outside-constraint"), cert!("constrained")], "localhost"), Err("the authority may not vouch for this name"));
        assert_eq!(check(&[], "localhost"), Err("the server sent no certificate"));
    }

    #[test]
    fn one_flipped_bit_breaks_the_signature() {
        let mut leaf = cert!("p256").to_vec();
        let at = leaf.len() - 5;
        leaf[at] ^= 1;
        assert!(check(&[&leaf, cert!("inter-ec")], "localhost").is_err());
        // Truncations never panic.
        for n in 0..leaf.len() {
            assert!(check(&[&leaf[..n]], "localhost").is_err());
        }
    }

    #[test]
    fn name_rules() {
        assert!(dns_matches(b"*.example.com", "www.Example.com"));
        for (p, n) in [("*.example.com", "example.com"), ("*.example.com", "a.b.example.com"), ("*.com", "example.com"), ("w*.example.com", "www.example.com"), ("example.com", "example.com.evil.net")] {
            assert!(!dns_matches(p.as_bytes(), n), "{p} {n}");
        }
        assert!(dns_within(b"a.example.com", b"example.com") && dns_within(b"example.com", b"example.com"));
        assert!(!dns_within(b"badexample.com", b"example.com") && !dns_within(b"example.com", b".example.com"));
    }

    #[test]
    fn the_built_in_roots_can_be_read() {
        let roots = Roots::mozilla();
        let readable = roots.certs.iter().filter(|c| x509::parse(c).is_some()).count();
        assert!(roots.len() > 100);
        assert_eq!(readable, roots.len());
    }
}
