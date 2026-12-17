//! The TLS 1.3 client handshake and record layer (RFC 8446).

use crate::Error;
use crate::verify::{self, Roots};
use crate::x509::SignatureAlgorithm;
use alloc::string::String;
use alloc::vec::Vec;
use nova_crypto::hash::{Hash, Sha256, sha256};
use nova_crypto::kdf::{expand_label, extract};
use nova_crypto::{chapoly, ct_eq, hmac_sha256, x25519};

const CHANGE_CIPHER_SPEC: u8 = 20;
const ALERT: u8 = 21;
const HANDSHAKE: u8 = 22;
const APPLICATION_DATA: u8 = 23;

const SERVER_HELLO: u8 = 2;
const NEW_SESSION_TICKET: u8 = 4;
const ENCRYPTED_EXTENSIONS: u8 = 8;
const CERTIFICATE: u8 = 11;
const CERTIFICATE_REQUEST: u8 = 13;
const CERTIFICATE_VERIFY: u8 = 15;
const FINISHED: u8 = 20;
const KEY_UPDATE: u8 = 24;

const SUITE: u16 = 0x1303; // TLS_CHACHA20_POLY1305_SHA256
const X25519_GROUP: u16 = 0x001d;
const MAX_PLAINTEXT: usize = 1 << 14;
const MAX_HANDSHAKE: usize = 64 * 1024;

/// The random values one connection needs. They must come from a good source.
pub struct Secrets {
    pub random: [u8; 32],
    pub session_id: [u8; 32],
    pub key: [u8; 32],
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    ServerHello,
    Extensions,
    Certificate,
    CertificateVerify,
    Finished,
    Connected,
}

/// One direction's record protection.
struct Cipher {
    secret: Vec<u8>,
    key: [u8; 32],
    iv: [u8; 12],
    sequence: u64,
}

impl Cipher {
    fn new(secret: Vec<u8>) -> Self {
        let mut c = Cipher { key: [0; 32], iv: [0; 12], sequence: 0, secret };
        c.key.copy_from_slice(&expand_label(&c.secret, "key", &[], 32));
        c.iv.copy_from_slice(&expand_label(&c.secret, "iv", &[], 12));
        c
    }

    fn nonce(&mut self) -> [u8; 12] {
        let mut n = self.iv;
        for (a, b) in n[4..].iter_mut().zip(self.sequence.to_be_bytes()) {
            *a ^= b;
        }
        self.sequence += 1;
        n
    }

    /// The next generation of keys (KeyUpdate).
    fn update(&mut self) {
        *self = Cipher::new(expand_label(&self.secret, "traffic upd", &[], 32));
    }
}

pub struct Client<'a> {
    server_name: String,
    roots: &'a Roots<'a>,
    now: i64,
    secrets: Secrets,
    state: State,
    transcript: Sha256,
    /// Bytes from the network not yet a whole record.
    incoming: Vec<u8>,
    /// Handshake bytes not yet a whole message.
    handshake: Vec<u8>,
    outgoing: Vec<u8>,
    plaintext: Vec<u8>,
    read: Option<Cipher>,
    write: Option<Cipher>,
    master: [u8; 32],
    client_handshake: Vec<u8>,
    server_handshake: Vec<u8>,
    /// The server's certificate key and algorithm check, kept for CertificateVerify.
    certificate: Vec<u8>,
    certificate_requested: Option<Vec<u8>>,
    peer_closed: bool,
}

fn u16s(out: &mut Vec<u8>, v: usize) {
    out.extend_from_slice(&(v as u16).to_be_bytes());
}

/// `body` behind a two-byte length.
fn block(body: &[u8]) -> Vec<u8> {
    let mut v = Vec::new();
    u16s(&mut v, body.len());
    v.extend_from_slice(body);
    v
}

fn message(kind: u8, body: &[u8]) -> Vec<u8> {
    let mut m = alloc::vec![kind, 0];
    u16s(&mut m, body.len());
    m.extend_from_slice(body);
    m
}

/// A bounds-checked reader of TLS structures.
struct Read<'a>(&'a [u8]);

impl<'a> Read<'a> {
    fn bytes(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let (head, rest) = self.0.split_at_checked(n).ok_or(Error("the server sent a damaged message"))?;
        self.0 = rest;
        Ok(head)
    }

    fn number(&mut self, n: usize) -> Result<usize, Error> {
        Ok(self.bytes(n)?.iter().fold(0, |a, &b| a << 8 | b as usize))
    }

    /// A vector with an `n`-byte length.
    fn vector(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let len = self.number(n)?;
        self.bytes(len)
    }

    fn end(&self) -> Result<(), Error> {
        if self.0.is_empty() { Ok(()) } else { Err(Error("the server sent a damaged message")) }
    }
}

impl<'a> Client<'a> {
    /// Starts a connection to `server_name` at time `now` (seconds since 1970).
    /// The ClientHello is ready in [`Client::take_outgoing`].
    pub fn new(server_name: &str, roots: &'a Roots<'a>, now: i64, secrets: Secrets) -> Self {
        let mut c = Client {
            server_name: String::from(server_name),
            roots,
            now,
            secrets,
            state: State::ServerHello,
            transcript: Sha256::new(),
            incoming: Vec::new(),
            handshake: Vec::new(),
            outgoing: Vec::new(),
            plaintext: Vec::new(),
            read: None,
            write: None,
            master: [0; 32],
            client_handshake: Vec::new(),
            server_handshake: Vec::new(),
            certificate: Vec::new(),
            certificate_requested: None,
            peer_closed: false,
        };
        let hello = c.client_hello();
        c.transcript.update(&hello);
        c.plain_record(HANDSHAKE, 0x0301, &hello);
        c
    }

    fn client_hello(&self) -> Vec<u8> {
        let mut extensions = Vec::new();
        let mut extension = |kind: u16, body: &[u8]| {
            u16s(&mut extensions, kind as usize);
            extensions.extend_from_slice(&block(body));
        };
        // server_name is for host names only, never addresses.
        let name = self.server_name.strip_suffix('.').unwrap_or(&self.server_name);
        if !name.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
            let mut entry = alloc::vec![0];
            entry.extend_from_slice(&block(name.as_bytes()));
            extension(0, &block(&entry));
        }
        extension(10, &block(&X25519_GROUP.to_be_bytes()));
        // ecdsa p256/p384, rsa-pss, rsa-pkcs1 (the last for certificates only).
        let schemes: [u16; 8] = [0x0403, 0x0503, 0x0804, 0x0805, 0x0806, 0x0401, 0x0501, 0x0601];
        extension(13, &block(&schemes.iter().flat_map(|s| s.to_be_bytes()).collect::<Vec<u8>>()));
        extension(16, &block(b"\x08http/1.1")); // ALPN
        extension(43, &[2, 3, 4]); // supported_versions: TLS 1.3
        let mut share = X25519_GROUP.to_be_bytes().to_vec();
        share.extend_from_slice(&block(&x25519::public_key(&self.secrets.key)));
        extension(51, &block(&share));

        let mut body = alloc::vec![3, 3];
        body.extend_from_slice(&self.secrets.random);
        body.push(32);
        body.extend_from_slice(&self.secrets.session_id);
        body.extend_from_slice(&block(&SUITE.to_be_bytes()));
        body.extend_from_slice(&[1, 0]); // no compression
        body.extend_from_slice(&block(&extensions));
        message(1, &body)
    }

    // ---- Records ----

    fn plain_record(&mut self, kind: u8, version: u16, data: &[u8]) {
        self.outgoing.push(kind);
        u16s(&mut self.outgoing, version as usize);
        u16s(&mut self.outgoing, data.len());
        self.outgoing.extend_from_slice(data);
    }

    fn encrypted_record(&mut self, kind: u8, data: &[u8]) {
        let Some(c) = self.write.as_mut() else { return };
        let mut inner = data.to_vec();
        inner.push(kind);
        let len = inner.len() + 16;
        let header = [APPLICATION_DATA, 3, 3, (len >> 8) as u8, len as u8];
        let nonce = c.nonce();
        let sealed = chapoly::seal(&c.key, &nonce, &header, &inner);
        self.outgoing.extend_from_slice(&header);
        self.outgoing.extend_from_slice(&sealed);
    }

    /// Handles bytes from the network. After an error the connection is unusable.
    pub fn receive(&mut self, bytes: &[u8]) -> Result<(), Error> {
        self.incoming.extend_from_slice(bytes);
        let mut at = 0;
        let result = loop {
            let d = &self.incoming[at..];
            if d.len() < 5 {
                break Ok(());
            }
            let len = u16::from_be_bytes([d[3], d[4]]) as usize;
            if len > MAX_PLAINTEXT + 256 || d[1] != 3 {
                break Err(Error("that is not a TLS server"));
            }
            if d.len() < 5 + len {
                break Ok(());
            }
            let record = d[..5 + len].to_vec();
            at += 5 + len;
            if let Err(e) = self.record(&record) {
                break Err(e);
            }
        };
        self.incoming.drain(..at);
        result
    }

    fn record(&mut self, record: &[u8]) -> Result<(), Error> {
        let (header, body) = record.split_at(5);
        let mut kind = header[0];
        let mut data = body.to_vec();
        // The compatibility "change cipher spec" is ignored during the handshake.
        if kind == CHANGE_CIPHER_SPEC {
            return if self.state != State::Connected && body == [1] { Ok(()) } else { Err(Error("unexpected message from the server")) };
        }
        if let Some(c) = self.read.as_mut() {
            if kind != APPLICATION_DATA {
                return Err(Error("the server sent an unencrypted message"));
            }
            let nonce = c.nonce();
            data = chapoly::open(&c.key, &nonce, header, body).ok_or(Error("a message was damaged or tampered with"))?;
            // The real type is the last byte that is not padding.
            while data.last() == Some(&0) {
                data.pop();
            }
            kind = data.pop().ok_or(Error("the server sent an empty message"))?;
            if data.len() > MAX_PLAINTEXT {
                return Err(Error("the server sent an oversized message"));
            }
        }
        match kind {
            ALERT => self.alert(&data),
            HANDSHAKE => {
                if data.is_empty() {
                    return Err(Error("the server sent an empty message"));
                }
                self.handshake.extend_from_slice(&data);
                while self.handshake.len() >= 4 {
                    let len = (self.handshake[1] as usize) << 16 | (self.handshake[2] as usize) << 8 | self.handshake[3] as usize;
                    if len > MAX_HANDSHAKE {
                        return Err(Error("the server's handshake is too large"));
                    }
                    if self.handshake.len() < 4 + len {
                        break;
                    }
                    let message: Vec<u8> = self.handshake.drain(..4 + len).collect();
                    self.message(&message)?;
                }
                Ok(())
            }
            APPLICATION_DATA if self.state == State::Connected && self.handshake.is_empty() => {
                self.plaintext.extend_from_slice(&data);
                Ok(())
            }
            _ => Err(Error("unexpected message from the server")),
        }
    }

    fn alert(&mut self, data: &[u8]) -> Result<(), Error> {
        let &[_, code] = data else { return Err(Error("the server sent a damaged alert")) };
        match code {
            0 if self.state == State::Connected => {
                self.peer_closed = true;
                Ok(())
            }
            40 => Err(Error("the server refused: no cipher or key exchange in common")),
            70 => Err(Error("the server does not speak TLS 1.3")),
            112 => Err(Error("the server does not know that host name")),
            _ => Err(Error("the server ended the connection with an error")),
        }
    }

    // ---- The handshake ----

    fn message(&mut self, m: &[u8]) -> Result<(), Error> {
        let (kind, body) = (m[0], &m[4..]);
        // The transcript hash before this message.
        let before = self.transcript.clone().finish();
        if kind != KEY_UPDATE && kind != NEW_SESSION_TICKET {
            self.transcript.update(m);
        }
        match (self.state, kind) {
            (State::ServerHello, SERVER_HELLO) => self.server_hello(body),
            (State::Extensions, ENCRYPTED_EXTENSIONS) => {
                self.state = State::Certificate;
                Ok(())
            }
            (State::Certificate, CERTIFICATE_REQUEST) if self.certificate_requested.is_none() => {
                let mut r = Read(body);
                self.certificate_requested = Some(r.vector(1)?.to_vec());
                Ok(())
            }
            (State::Certificate, CERTIFICATE) => {
                self.certificate = body.to_vec();
                self.check_certificates(None)?;
                self.state = State::CertificateVerify;
                Ok(())
            }
            (State::CertificateVerify, CERTIFICATE_VERIFY) => {
                self.check_certificates(Some((body, &before)))?;
                self.state = State::Finished;
                Ok(())
            }
            (State::Finished, FINISHED) => self.finished(body, &before),
            (State::Connected, NEW_SESSION_TICKET) => Ok(()),
            (State::Connected, KEY_UPDATE) => self.key_update(body),
            _ => Err(Error("unexpected message from the server")),
        }
    }

    fn server_hello(&mut self, body: &[u8]) -> Result<(), Error> {
        // SHA-256("HelloRetryRequest").
        const RETRY: [u8; 32] = [
            0xcf, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11, 0xbe, 0x1d, 0x8c, 0x02, 0x1e, 0x65, 0xb8, 0x91, 0xc2, 0xa2, 0x11, 0x16, 0x7a, 0xbb, 0x8c, 0x5e, 0x07,
            0x9e, 0x09, 0xe2, 0xc8, 0xa8, 0x33, 0x9c,
        ];
        let mut r = Read(body);
        r.bytes(2)?;
        if r.bytes(32)? == RETRY {
            return Err(Error("the server wants a key exchange Nova does not have"));
        }
        if r.vector(1)? != self.secrets.session_id || r.number(2)? != SUITE as usize || r.number(1)? != 0 {
            return Err(Error("the server does not speak TLS 1.3 with a cipher Nova has"));
        }
        let mut extensions = Read(r.vector(2)?);
        r.end()?;
        let (mut version, mut peer) = (false, None);
        while !extensions.0.is_empty() {
            let kind = extensions.number(2)?;
            let mut e = Read(extensions.vector(2)?);
            match kind {
                43 => version = e.number(2)? == 0x0304,
                51 => {
                    if e.number(2)? == X25519_GROUP as usize {
                        peer = <[u8; 32]>::try_from(e.vector(2)?).ok();
                    }
                }
                _ => return Err(Error("the server sent an unexpected extension")),
            }
            e.end()?;
        }
        let (true, Some(peer)) = (version, peer) else { return Err(Error("the server does not speak TLS 1.3")) };
        // Nothing may follow the ServerHello in the same unencrypted record.
        if !self.handshake.is_empty() {
            return Err(Error("unexpected message from the server"));
        }
        let shared = x25519::x25519(&self.secrets.key, &peer);
        if ct_eq(&shared, &[0; 32]) {
            return Err(Error("the server sent a bad key"));
        }
        let empty = sha256(b"");
        let early = extract(&[0; 32], &[0; 32]);
        let handshake = extract(&expand_label(&early, "derived", &empty, 32), &shared);
        let hash = self.transcript.clone().finish();
        self.client_handshake = expand_label(&handshake, "c hs traffic", &hash, 32);
        self.server_handshake = expand_label(&handshake, "s hs traffic", &hash, 32);
        self.master = extract(&expand_label(&handshake, "derived", &empty, 32), &[0; 32]);
        self.read = Some(Cipher::new(self.server_handshake.clone()));
        self.state = State::Extensions;
        Ok(())
    }

    /// Without `proof`: checks the chain. With it: that the server holds the
    /// certificate's private key.
    fn check_certificates(&mut self, proof: Option<(&[u8], &[u8; 32])>) -> Result<(), Error> {
        let mut r = Read(&self.certificate);
        if !r.vector(1)?.is_empty() {
            return Err(Error("the server sent a damaged message"));
        }
        let mut list = Read(r.vector(3)?);
        r.end()?;
        let mut chain: Vec<&[u8]> = Vec::new();
        while !list.0.is_empty() {
            chain.push(list.vector(3)?);
            list.vector(2)?; // per-certificate extensions
        }
        let leaf = verify::verify(&chain, &self.server_name, self.roots, self.now)?;
        let Some((body, hash)) = proof else { return Ok(()) };
        let mut r = Read(body);
        let scheme = r.number(2)?;
        let signature = r.vector(2)?;
        r.end()?;
        let algorithm = match scheme {
            0x0403 => SignatureAlgorithm::Ecdsa(Hash::Sha256),
            0x0503 => SignatureAlgorithm::Ecdsa(Hash::Sha384),
            0x0804 => SignatureAlgorithm::RsaPss(Hash::Sha256),
            0x0805 => SignatureAlgorithm::RsaPss(Hash::Sha384),
            0x0806 => SignatureAlgorithm::RsaPss(Hash::Sha512),
            _ => return Err(Error("the server signed with a method Nova does not accept")),
        };
        let mut signed = alloc::vec![0x20u8; 64];
        signed.extend_from_slice(b"TLS 1.3, server CertificateVerify\0");
        signed.extend_from_slice(hash);
        if !verify::check_signature(&leaf.key, algorithm, &signed, signature) {
            return Err(Error("the server could not prove the certificate is its own"));
        }
        Ok(())
    }

    fn finished(&mut self, body: &[u8], before: &[u8; 32]) -> Result<(), Error> {
        let mac = |secret: &[u8], hash: &[u8]| hmac_sha256(&expand_label(secret, "finished", &[], 32), hash);
        if !ct_eq(body, &mac(&self.server_handshake, before)) {
            return Err(Error("the handshake was damaged or tampered with"));
        }
        if !self.handshake.is_empty() {
            return Err(Error("unexpected message from the server"));
        }
        // Application keys cover the transcript up to the server's Finished.
        let hash = self.transcript.clone().finish();
        let server = expand_label(&self.master, "s ap traffic", &hash, 32);
        let client = expand_label(&self.master, "c ap traffic", &hash, 32);

        self.plain_record(CHANGE_CIPHER_SPEC, 0x0303, &[1]);
        self.write = Some(Cipher::new(self.client_handshake.clone()));
        if let Some(context) = self.certificate_requested.take() {
            // We have no certificate: say so with an empty list.
            let mut empty = alloc::vec![context.len() as u8];
            empty.extend_from_slice(&context);
            empty.extend_from_slice(&[0, 0, 0]);
            let m = message(CERTIFICATE, &empty);
            self.transcript.update(&m);
            self.encrypted_record(HANDSHAKE, &m);
        }
        let verify_data = mac(&self.client_handshake, &self.transcript.clone().finish());
        self.encrypted_record(HANDSHAKE, &message(FINISHED, &verify_data));
        self.read = Some(Cipher::new(server));
        self.write = Some(Cipher::new(client));
        self.certificate = Vec::new();
        self.state = State::Connected;
        Ok(())
    }

    fn key_update(&mut self, body: &[u8]) -> Result<(), Error> {
        let &[requested @ (0 | 1)] = body else { return Err(Error("the server sent a damaged message")) };
        if !self.handshake.is_empty() {
            return Err(Error("unexpected message from the server"));
        }
        if let Some(c) = self.read.as_mut() {
            c.update();
        }
        if requested == 1 {
            self.encrypted_record(HANDSHAKE, &message(KEY_UPDATE, &[0]));
            if let Some(c) = self.write.as_mut() {
                c.update();
            }
        }
        Ok(())
    }

    // ---- What the caller uses ----

    /// Bytes to put on the network.
    pub fn take_outgoing(&mut self) -> Vec<u8> {
        core::mem::take(&mut self.outgoing)
    }

    /// Data the server sent.
    pub fn take_plaintext(&mut self) -> Vec<u8> {
        core::mem::take(&mut self.plaintext)
    }

    /// The handshake is done and the server is who it says.
    pub fn is_connected(&self) -> bool {
        self.state == State::Connected
    }

    /// The server said it has finished. Without this, an end of the TCP
    /// connection may have cut the data short.
    pub fn peer_closed(&self) -> bool {
        self.peer_closed
    }

    /// Encrypts data for the server. Only after [`Client::is_connected`].
    pub fn send(&mut self, data: &[u8]) {
        if self.state == State::Connected {
            for chunk in data.chunks(MAX_PLAINTEXT) {
                self.encrypted_record(APPLICATION_DATA, chunk);
            }
        }
    }
}
