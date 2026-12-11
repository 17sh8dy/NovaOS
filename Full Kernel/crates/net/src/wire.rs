//! Packet formats: Ethernet II, ARP, IPv4, ICMP echo, UDP and TCP, with the
//! Internet checksum. Parsers are bounds-checked and return `None` for
//! anything malformed (wrong length, bad checksum, fragments); builders return
//! ready-to-send bytes.

use alloc::vec::Vec;

pub type Mac = [u8; 6];
pub type Ip = [u8; 4];

pub const BROADCAST_MAC: Mac = [0xFF; 6];
pub const BROADCAST_IP: Ip = [255; 4];
pub const NO_IP: Ip = [0; 4];

pub const ETH_IPV4: u16 = 0x0800;
pub const ETH_ARP: u16 = 0x0806;

pub const PROTO_ICMP: u8 = 1;
pub const PROTO_TCP: u8 = 6;
pub const PROTO_UDP: u8 = 17;

/// Smallest Ethernet frame without the FCS (shorter ones are padded).
pub const MIN_FRAME: usize = 60;
/// Largest frame we send or accept (no VLAN tag, no jumbo frames).
pub const MAX_FRAME: usize = 1514;

fn be16(d: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([d[at], d[at + 1]])
}

/// The Internet checksum (RFC 1071) over `parts` joined together. Only the last part may have an odd length.
pub fn checksum(parts: &[&[u8]]) -> u16 {
    let mut sum: u32 = 0;
    for p in parts {
        let mut chunks = p.chunks_exact(2);
        for c in &mut chunks {
            sum += u16::from_be_bytes([c[0], c[1]]) as u32;
        }
        if let [last] = chunks.remainder() {
            sum += (*last as u32) << 8;
        }
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

/// Parses "a.b.c.d".
pub fn parse_ip(s: &str) -> Option<Ip> {
    let mut ip = [0u8; 4];
    let mut parts = s.split('.');
    for b in &mut ip {
        let p = parts.next()?;
        if p.is_empty() || p.len() > 3 || !p.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        *b = p.parse().ok()?;
    }
    parts.next().is_none().then_some(ip)
}

pub fn ip_text(ip: Ip) -> alloc::string::String {
    alloc::format!("{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3])
}

pub fn mac_text(m: Mac) -> alloc::string::String {
    alloc::format!("{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", m[0], m[1], m[2], m[3], m[4], m[5])
}

/// Are `a` and `b` on the same network under `mask`?
pub fn same_subnet(a: Ip, b: Ip, mask: Ip) -> bool {
    (0..4).all(|i| a[i] & mask[i] == b[i] & mask[i])
}

// ---- Ethernet ---------------------------------------------------------------------------------

pub struct Eth<'a> {
    pub dst: Mac,
    pub src: Mac,
    pub ethertype: u16,
    pub payload: &'a [u8],
}

pub fn parse_eth(frame: &[u8]) -> Option<Eth<'_>> {
    if frame.len() < 14 || frame.len() > MAX_FRAME + 4 {
        return None;
    }
    Some(Eth { dst: frame[0..6].try_into().ok()?, src: frame[6..12].try_into().ok()?, ethertype: be16(frame, 12), payload: &frame[14..] })
}

pub fn build_eth(dst: Mac, src: Mac, ethertype: u16, payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(14 + payload.len().max(MIN_FRAME - 14));
    f.extend_from_slice(&dst);
    f.extend_from_slice(&src);
    f.extend_from_slice(&ethertype.to_be_bytes());
    f.extend_from_slice(payload);
    if f.len() < MIN_FRAME {
        f.resize(MIN_FRAME, 0);
    }
    f
}

// ---- ARP --------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Arp {
    /// 1 = request, 2 = reply.
    pub op: u16,
    pub sha: Mac,
    pub spa: Ip,
    pub tha: Mac,
    pub tpa: Ip,
}

pub fn parse_arp(d: &[u8]) -> Option<Arp> {
    // Ethernet (1) / IPv4 (0x0800), hardware size 6, protocol size 4.
    if d.len() < 28 || be16(d, 0) != 1 || be16(d, 2) != ETH_IPV4 || d[4] != 6 || d[5] != 4 {
        return None;
    }
    let op = be16(d, 6);
    if op != 1 && op != 2 {
        return None;
    }
    Some(Arp { op, sha: d[8..14].try_into().ok()?, spa: d[14..18].try_into().ok()?, tha: d[18..24].try_into().ok()?, tpa: d[24..28].try_into().ok()? })
}

pub fn build_arp(a: &Arp) -> Vec<u8> {
    let mut d = Vec::with_capacity(28);
    d.extend_from_slice(&1u16.to_be_bytes());
    d.extend_from_slice(&ETH_IPV4.to_be_bytes());
    d.extend_from_slice(&[6, 4]);
    d.extend_from_slice(&a.op.to_be_bytes());
    d.extend_from_slice(&a.sha);
    d.extend_from_slice(&a.spa);
    d.extend_from_slice(&a.tha);
    d.extend_from_slice(&a.tpa);
    d
}

// ---- IPv4 -------------------------------------------------------------------------------------

pub struct Ipv4<'a> {
    pub src: Ip,
    pub dst: Ip,
    pub proto: u8,
    pub ttl: u8,
    pub payload: &'a [u8],
}

/// Parses an IPv4 packet. Fragments, options-only garbage and bad checksums give `None`
/// (padding after the packet's own length, which Ethernet adds, is cut off).
pub fn parse_ipv4(d: &[u8]) -> Option<Ipv4<'_>> {
    if d.len() < 20 || d[0] >> 4 != 4 {
        return None;
    }
    let ihl = (d[0] & 15) as usize * 4;
    let total = be16(d, 2) as usize;
    if ihl < 20 || total < ihl || total > d.len() {
        return None;
    }
    if checksum(&[&d[..ihl]]) != 0 {
        return None;
    }
    let frag = be16(d, 6);
    if frag & 0x3FFF != 0 {
        return None; // more-fragments flag or a fragment offset: reassembly is not supported
    }
    Some(Ipv4 { src: d[12..16].try_into().ok()?, dst: d[16..20].try_into().ok()?, proto: d[9], ttl: d[8], payload: &d[ihl..total] })
}

pub fn build_ipv4(src: Ip, dst: Ip, proto: u8, id: u16, ttl: u8, payload: &[u8]) -> Vec<u8> {
    let total = 20 + payload.len();
    let mut h = Vec::with_capacity(total);
    h.extend_from_slice(&[0x45, 0]);
    h.extend_from_slice(&(total as u16).to_be_bytes());
    h.extend_from_slice(&id.to_be_bytes());
    h.extend_from_slice(&0x4000u16.to_be_bytes()); // don't fragment
    h.extend_from_slice(&[ttl, proto, 0, 0]);
    h.extend_from_slice(&src);
    h.extend_from_slice(&dst);
    let c = checksum(&[&h]);
    h[10..12].copy_from_slice(&c.to_be_bytes());
    h.extend_from_slice(payload);
    h
}

// ---- ICMP -------------------------------------------------------------------------------------

pub const ICMP_ECHO_REPLY: u8 = 0;
pub const ICMP_ECHO_REQUEST: u8 = 8;

pub struct Icmp<'a> {
    pub kind: u8,
    pub code: u8,
    pub id: u16,
    pub seq: u16,
    pub payload: &'a [u8],
}

pub fn parse_icmp(d: &[u8]) -> Option<Icmp<'_>> {
    if d.len() < 8 || checksum(&[d]) != 0 {
        return None;
    }
    Some(Icmp { kind: d[0], code: d[1], id: be16(d, 4), seq: be16(d, 6), payload: &d[8..] })
}

pub fn build_icmp_echo(kind: u8, id: u16, seq: u16, payload: &[u8]) -> Vec<u8> {
    let mut d = Vec::with_capacity(8 + payload.len());
    d.extend_from_slice(&[kind, 0, 0, 0]);
    d.extend_from_slice(&id.to_be_bytes());
    d.extend_from_slice(&seq.to_be_bytes());
    d.extend_from_slice(payload);
    let c = checksum(&[&d]);
    d[2..4].copy_from_slice(&c.to_be_bytes());
    d
}

// ---- TCP --------------------------------------------------------------------------------------

pub struct Tcp<'a> {
    pub src_port: u16,
    pub dst_port: u16,
    pub seq: u32,
    pub ack: u32,
    pub flags: u8,
    pub window: u16,
    /// The maximum segment size option, if there is one.
    pub mss: Option<u16>,
    pub payload: &'a [u8],
}

/// Parses a TCP segment carried from `src` to `dst` (the checksum is required).
pub fn parse_tcp(src: Ip, dst: Ip, d: &[u8]) -> Option<Tcp<'_>> {
    if d.len() < 20 {
        return None;
    }
    let header = (d[12] >> 4) as usize * 4;
    if header < 20 || header > d.len() || checksum(&[&pseudo(src, dst, PROTO_TCP, d.len()), d]) != 0 {
        return None;
    }
    let mut options = &d[20..header];
    let mut mss = None;
    while let Some(&kind) = options.first() {
        match kind {
            0 => break,
            1 => options = &options[1..],
            _ => {
                let len = *options.get(1)? as usize;
                if len < 2 || len > options.len() {
                    return None;
                }
                if kind == 2 && len == 4 {
                    mss = Some(be16(options, 2));
                }
                options = &options[len..];
            }
        }
    }
    Some(Tcp {
        src_port: be16(d, 0),
        dst_port: be16(d, 2),
        seq: u32::from_be_bytes(d[4..8].try_into().ok()?),
        ack: u32::from_be_bytes(d[8..12].try_into().ok()?),
        flags: d[13] & 0x3F,
        window: be16(d, 14),
        mss,
        payload: &d[header..],
    })
}

pub fn build_tcp(src: Ip, dst: Ip, src_port: u16, dst_port: u16, s: &crate::tcp::Segment) -> Vec<u8> {
    let header = if s.mss.is_some() { 24 } else { 20 };
    let mut d = Vec::with_capacity(header + s.payload.len());
    d.extend_from_slice(&src_port.to_be_bytes());
    d.extend_from_slice(&dst_port.to_be_bytes());
    d.extend_from_slice(&s.seq.to_be_bytes());
    d.extend_from_slice(&s.ack.to_be_bytes());
    d.extend_from_slice(&[(header as u8 / 4) << 4, s.flags]);
    d.extend_from_slice(&s.window.to_be_bytes());
    d.extend_from_slice(&[0, 0, 0, 0]); // checksum, urgent pointer
    if let Some(mss) = s.mss {
        d.extend_from_slice(&[2, 4]);
        d.extend_from_slice(&mss.to_be_bytes());
    }
    d.extend_from_slice(&s.payload);
    let c = checksum(&[&pseudo(src, dst, PROTO_TCP, d.len()), &d]);
    d[16..18].copy_from_slice(&c.to_be_bytes());
    d
}

// ---- UDP --------------------------------------------------------------------------------------

pub struct Udp<'a> {
    pub src_port: u16,
    pub dst_port: u16,
    pub payload: &'a [u8],
}

fn pseudo(src: Ip, dst: Ip, proto: u8, len: usize) -> [u8; 12] {
    let mut p = [0u8; 12];
    p[0..4].copy_from_slice(&src);
    p[4..8].copy_from_slice(&dst);
    p[9] = proto;
    p[10..12].copy_from_slice(&(len as u16).to_be_bytes());
    p
}

/// Parses a UDP datagram carried from `src` to `dst` (a checksum of 0 means "none" and is accepted).
pub fn parse_udp(src: Ip, dst: Ip, d: &[u8]) -> Option<Udp<'_>> {
    if d.len() < 8 {
        return None;
    }
    let len = be16(d, 4) as usize;
    if len < 8 || len > d.len() {
        return None;
    }
    let d = &d[..len];
    if be16(d, 6) != 0 && checksum(&[&pseudo(src, dst, PROTO_UDP, len), d]) != 0 {
        return None;
    }
    Some(Udp { src_port: be16(d, 0), dst_port: be16(d, 2), payload: &d[8..] })
}

pub fn build_udp(src: Ip, dst: Ip, src_port: u16, dst_port: u16, payload: &[u8]) -> Vec<u8> {
    let len = 8 + payload.len();
    let mut d = Vec::with_capacity(len);
    d.extend_from_slice(&src_port.to_be_bytes());
    d.extend_from_slice(&dst_port.to_be_bytes());
    d.extend_from_slice(&(len as u16).to_be_bytes());
    d.extend_from_slice(&[0, 0]);
    d.extend_from_slice(payload);
    let mut c = checksum(&[&pseudo(src, dst, PROTO_UDP, len), &d]);
    if c == 0 {
        c = 0xFFFF;
    }
    d[6..8].copy_from_slice(&c.to_be_bytes());
    d
}

/// A one-line description of a frame, for diagnostics: e.g. `ARP who-has 10.0.2.2 tell 10.0.2.15`,
/// `UDP 10.0.2.2:67 > 255.255.255.255:68 DHCP`, `ICMP 10.0.2.2 > 10.0.2.15 echo-reply`, `IPv6`, `type 0x88cc`.
pub fn frame_summary(frame: &[u8]) -> alloc::string::String {
    use alloc::format;
    let Some(e) = parse_eth(frame) else { return format!("short frame ({} bytes)", frame.len()) };
    let to = if e.dst == BROADCAST_MAC { "broadcast" } else if e.dst[0] & 1 != 0 { "multicast" } else { "unicast" };
    match e.ethertype {
        ETH_ARP => match parse_arp(e.payload) {
            Some(a) if a.op == 1 => format!("ARP who-has {} tell {}", ip_text(a.tpa), ip_text(a.spa)),
            Some(a) => format!("ARP {} is-at {}", ip_text(a.spa), mac_text(a.sha)),
            None => alloc::string::String::from("ARP (malformed)"),
        },
        ETH_IPV4 => {
            let Some(ip) = parse_ipv4(e.payload) else { return format!("IPv4 (bad header or fragment), {to}") };
            match ip.proto {
                PROTO_UDP => match parse_udp(ip.src, ip.dst, ip.payload) {
                    Some(u) => {
                        let what = match (u.src_port, u.dst_port) {
                            (67, 68) | (68, 67) => " DHCP",
                            (53, _) | (_, 53) => " DNS",
                            _ => "",
                        };
                        format!("UDP {}:{} > {}:{}{what}", ip_text(ip.src), u.src_port, ip_text(ip.dst), u.dst_port)
                    }
                    None => format!("UDP {} > {} (bad checksum)", ip_text(ip.src), ip_text(ip.dst)),
                },
                PROTO_ICMP => {
                    let kind = match parse_icmp(ip.payload).map(|i| i.kind) {
                        Some(ICMP_ECHO_REQUEST) => "echo-request",
                        Some(ICMP_ECHO_REPLY) => "echo-reply",
                        Some(_) => "other",
                        None => "bad",
                    };
                    format!("ICMP {} > {} {kind}", ip_text(ip.src), ip_text(ip.dst))
                }
                PROTO_TCP => match parse_tcp(ip.src, ip.dst, ip.payload) {
                    Some(t) => {
                        let flags: alloc::string::String = [(0x02, 'S'), (0x10, 'A'), (0x08, 'P'), (0x01, 'F'), (0x04, 'R')].iter().filter(|f| t.flags & f.0 != 0).map(|f| f.1).collect();
                        format!("TCP {}:{} > {}:{} {flags} {} bytes", ip_text(ip.src), t.src_port, ip_text(ip.dst), t.dst_port, t.payload.len())
                    }
                    None => format!("TCP {} > {} (bad checksum)", ip_text(ip.src), ip_text(ip.dst)),
                },
                p => format!("IPv4 proto {p} {} > {}", ip_text(ip.src), ip_text(ip.dst)),
            }
        }
        0x86DD => format!("IPv6, {to}"),
        t => format!("type {t:#06x}, {to}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries_name_what_matters() {
        let me = [10, 0, 2, 15];
        let arp = build_eth(BROADCAST_MAC, [2; 6], ETH_ARP, &build_arp(&Arp { op: 1, sha: [2; 6], spa: me, tha: [0; 6], tpa: [10, 0, 2, 2] }));
        assert_eq!(frame_summary(&arp), "ARP who-has 10.0.2.2 tell 10.0.2.15");
        let udp = build_udp(NO_IP, BROADCAST_IP, 68, 67, b"x");
        let dhcp = build_eth(BROADCAST_MAC, [2; 6], ETH_IPV4, &build_ipv4(NO_IP, BROADCAST_IP, PROTO_UDP, 1, 64, &udp));
        assert_eq!(frame_summary(&dhcp), "UDP 0.0.0.0:68 > 255.255.255.255:67 DHCP");
        let echo = build_icmp_echo(ICMP_ECHO_REPLY, 1, 1, b"");
        let ping = build_eth([2; 6], [3; 6], ETH_IPV4, &build_ipv4([10, 0, 2, 2], me, PROTO_ICMP, 1, 64, &echo));
        assert_eq!(frame_summary(&ping), "ICMP 10.0.2.2 > 10.0.2.15 echo-reply");
        assert_eq!(frame_summary(&build_eth([0x33, 0x33, 0, 0, 0, 1], [3; 6], 0x86DD, &[0; 40])), "IPv6, multicast");
        assert_eq!(frame_summary(&build_eth(BROADCAST_MAC, [3; 6], 0x88CC, &[0; 40])), "type 0x88cc, broadcast");
        assert_eq!(frame_summary(&[1, 2, 3]), "short frame (3 bytes)");
    }

    #[test]
    fn checksum_matches_the_rfc_example() {
        // RFC 1071 section 3: 00 01 f2 03 f4 f5 f6 f7 sums to ddf2 (so the checksum is 220d).
        assert_eq!(checksum(&[&[0x00, 0x01, 0xf2, 0x03, 0xf4, 0xf5, 0xf6, 0xf7]]), 0x220d);
        // Odd length and split across parts give the same answer as one slice.
        assert_eq!(checksum(&[&[1, 2, 3]]), checksum(&[&[1, 2], &[3]]));
        // A header with its own checksum included sums to zero.
        let h = build_ipv4([10, 0, 0, 1], [10, 0, 0, 2], PROTO_UDP, 7, 64, b"");
        assert_eq!(checksum(&[&h]), 0);
        // The classic worked example: 45 00 00 73 00 00 40 00 40 11 b8 61 c0 a8 00 01 c0 a8 00 c7.
        let real = [0x45, 0, 0, 0x73, 0, 0, 0x40, 0, 0x40, 0x11, 0xb8, 0x61, 0xc0, 0xa8, 0, 1, 0xc0, 0xa8, 0, 0xc7];
        assert_eq!(checksum(&[&real]), 0);
    }

    #[test]
    fn ip_text_round_trip() {
        assert_eq!(parse_ip("10.0.2.15"), Some([10, 0, 2, 15]));
        for bad in ["", "1.2.3", "1.2.3.4.5", "256.1.1.1", "a.b.c.d", "1..2.3", "1.2.3.-4", "1.2.3.4 "] {
            assert_eq!(parse_ip(bad), None, "{bad:?}");
        }
        assert_eq!(ip_text([192, 168, 1, 9]), "192.168.1.9");
        assert_eq!(mac_text([0x52, 0x54, 0, 0x12, 0x34, 0x56]), "52:54:00:12:34:56");
        assert!(same_subnet([10, 0, 2, 15], [10, 0, 2, 2], [255, 255, 255, 0]));
        assert!(!same_subnet([10, 0, 2, 15], [10, 0, 3, 2], [255, 255, 255, 0]));
    }

    #[test]
    fn ethernet_pads_short_frames() {
        let f = build_eth(BROADCAST_MAC, [1, 2, 3, 4, 5, 6], ETH_ARP, &[9; 28]);
        assert_eq!(f.len(), MIN_FRAME);
        let e = parse_eth(&f).unwrap();
        assert_eq!((e.dst, e.src, e.ethertype, e.payload.len()), (BROADCAST_MAC, [1, 2, 3, 4, 5, 6], ETH_ARP, 46));
        assert!(parse_eth(&[0; 13]).is_none());
    }

    #[test]
    fn arp_round_trip_and_rejects() {
        let a = Arp { op: 1, sha: [1; 6], spa: [10, 0, 2, 15], tha: [0; 6], tpa: [10, 0, 2, 2] };
        let b = build_arp(&a);
        assert_eq!(b.len(), 28);
        assert_eq!(parse_arp(&b), Some(a));
        let mut bad = b.clone();
        bad[7] = 9; // an opcode that is neither request nor reply
        assert_eq!(parse_arp(&bad), None);
        assert_eq!(parse_arp(&b[..27]), None);
    }

    #[test]
    fn ipv4_round_trip_padding_and_rejects() {
        let p = build_ipv4([10, 0, 2, 15], [10, 0, 2, 2], PROTO_ICMP, 5, 64, b"abc");
        let mut padded = p.clone();
        padded.extend_from_slice(&[0; 20]); // Ethernet padding
        let ip = parse_ipv4(&padded).unwrap();
        assert_eq!((ip.src, ip.dst, ip.proto, ip.ttl, ip.payload), ([10, 0, 2, 15], [10, 0, 2, 2], PROTO_ICMP, 64, &b"abc"[..]));
        let mut bad = p.clone();
        bad[8] ^= 1; // flips the TTL: the header checksum no longer matches
        assert!(parse_ipv4(&bad).is_none());
        let mut frag = p.clone();
        frag[6] = 0x20; // more fragments
        let c = {
            frag[10] = 0;
            frag[11] = 0;
            checksum(&[&frag[..20]])
        };
        frag[10..12].copy_from_slice(&c.to_be_bytes());
        assert!(parse_ipv4(&frag).is_none(), "fragments are dropped");
        assert!(parse_ipv4(&p[..19]).is_none());
        let mut short = p.clone();
        short[2..4].copy_from_slice(&200u16.to_be_bytes()); // claims more than there is
        assert!(parse_ipv4(&short).is_none());
    }

    #[test]
    fn icmp_and_udp_round_trip() {
        let e = build_icmp_echo(ICMP_ECHO_REQUEST, 0x1234, 7, b"hello");
        let i = parse_icmp(&e).unwrap();
        assert_eq!((i.kind, i.id, i.seq, i.payload), (ICMP_ECHO_REQUEST, 0x1234, 7, &b"hello"[..]));
        let mut bad = e.clone();
        bad[9] ^= 0xFF;
        assert!(parse_icmp(&bad).is_none());

        let (a, b) = ([10, 0, 2, 15], [10, 0, 2, 3]);
        let u = build_udp(a, b, 5000, 53, b"query");
        let p = parse_udp(a, b, &u).unwrap();
        assert_eq!((p.src_port, p.dst_port, p.payload), (5000, 53, &b"query"[..]));
        assert!(parse_udp(a, [10, 0, 2, 4], &u).is_none(), "the pseudo header covers the addresses");
        let mut none = u.clone();
        none[6] = 0;
        none[7] = 0;
        assert!(parse_udp(a, b, &none).is_some(), "a zero checksum means none");
    }
}
