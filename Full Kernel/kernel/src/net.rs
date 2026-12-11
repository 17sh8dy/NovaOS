//! Networking in the kernel: finds the network card, runs the stack
//! (`crates/net`) on a thread, and implements the shell commands `ip`,
//! `ping`, `dns`, `dhcp` and `http`.
//!
//! Cards: virtio-net (QEMU, most hypervisors) and the Realtek RTL8168/8111
//! family (most desktop boards, the ASUS PC's RTL8111H). Each driver offers
//! the same three things (MAC address, receive, send), wrapped in [`Nic`].
//! Polled every 10 ms: a received frame waits at most one timer tick, which is
//! fine for DHCP, DNS and ping.

use crate::kmutex::KMutex;
use crate::pci::PciDevice;
use crate::rtl8168::Rtl8168;
use crate::virtio_net::{self, VirtioNet};
use crate::{interrupts, kprintln, sched};
use alloc::string::String;
use alloc::vec::Vec;
use nova_net::dhcp::Lease;
use nova_net::http::{self, Response};
use nova_net::stack::{Event, Stack, TcpId};
use nova_net::tcp::State;
use nova_net::wire::{self, Ip};

/// The card the stack uses.
enum Nic {
    Virtio(VirtioNet),
    Realtek(Rtl8168),
}

impl Nic {
    fn mac(&self) -> [u8; 6] {
        match self {
            Nic::Virtio(n) => n.mac,
            Nic::Realtek(n) => n.mac,
        }
    }

    fn recv(&mut self) -> Option<Vec<u8>> {
        match self {
            Nic::Virtio(n) => n.recv(),
            Nic::Realtek(n) => n.recv(),
        }
    }

    fn send(&mut self, frame: &[u8]) -> bool {
        match self {
            Nic::Virtio(n) => n.send(frame),
            Nic::Realtek(n) => n.send(frame),
        }
    }

    /// What the card itself reports (Realtek only).
    fn diagnostics(&mut self) -> Vec<String> {
        match self {
            Nic::Virtio(_) => Vec::new(),
            Nic::Realtek(n) => n.diagnostics(),
        }
    }

    /// The physical link, for cards that know it.
    fn link_text(&self) -> Option<String> {
        match self {
            Nic::Virtio(_) => None,
            Nic::Realtek(n) => {
                let l = n.link();
                Some(if l.up {
                    alloc::format!("link up, {} Mb/s {} duplex ({} receive errors)", l.mbps, if l.full_duplex { "full" } else { "half" }, n.rx_errors)
                } else {
                    String::from("no link (is the cable plugged in?)")
                })
            }
        }
    }
}

struct Net {
    nic: Nic,
    stack: Stack,
    /// Events nobody has picked up yet (requests wait for theirs).
    events: Vec<Event>,
    name: String,
    /// What the last few frames in and out were (for `ip`).
    recent_in: Vec<String>,
    recent_out: Vec<String>,
}

const RECENT: usize = 4;

fn remember(list: &mut Vec<String>, frame: &[u8]) {
    if list.len() == RECENT {
        list.remove(0);
    }
    list.push(wire::frame_summary(frame));
}

static NET: KMutex<Option<Net>> = KMutex::new(None);

fn now_ms() -> u64 {
    interrupts::ticks() * 1000 / interrupts::TICK_HZ as u64
}

/// Looks for a network card and sets it up. Returns whether there is one.
pub fn init(devices: &[PciDevice]) -> bool {
    let nics: Vec<&PciDevice> = devices.iter().filter(|d| d.class == 0x02).collect();
    if nics.is_empty() {
        kprintln!("net: no network controller found");
        return false;
    }
    for d in &nics {
        let found = if virtio_net::is_virtio_net(d) {
            VirtioNet::probe(d).map(|n| (Nic::Virtio(n), String::from("virtio-net"))).map_err(String::from)
        } else if nova_realtek::is_supported(d.vendor, d.device_id) {
            Rtl8168::probe(d).map(|n| {
                let chip = String::from(n.chip());
                (Nic::Realtek(n), alloc::format!("Realtek {chip}"))
            })
        } else {
            kprintln!("net: {} {:04x}:{:04x}: no driver for this network card yet (virtio-net and Realtek RTL8168/8111 only)", d.address(), d.vendor, d.device_id);
            continue;
        };
        match found {
            Ok((nic, kind)) => {
                let mac = nic.mac();
                let seed = (nova_x86::rdtsc() as u32) ^ u32::from_le_bytes([mac[2], mac[3], mac[4], mac[5]]);
                kprintln!("net: {kind} {} up, MAC {}", d.address(), wire::mac_text(mac));
                *NET.lock() = Some(Net {
                    nic,
                    stack: Stack::new(mac, seed),
                    events: Vec::new(),
                    name: alloc::format!("{kind} {}", d.address()),
                    recent_in: Vec::new(),
                    recent_out: Vec::new(),
                });
                return true;
            }
            Err(e) => kprintln!("net: {} {:04x}:{:04x}: {e}", d.address(), d.vendor, d.device_id),
        }
    }
    false
}

/// Sends frames out of the card.
fn transmit(net: &mut Net, frames: Vec<Vec<u8>>) {
    let n = frames.len();
    for f in frames {
        remember(&mut net.recent_out, &f);
        if !net.nic.send(&f) {
            net.stack.stats.dropped += 1;
        }
    }
    net.stack.count_sent(n);
}

/// Moves new events from the stack to the shared list, announcing the ones worth logging.
fn collect_events(net: &mut Net) {
    for e in net.stack.take_events() {
        match &e {
            Event::Leased(l) => kprintln!("net: DHCP lease: {}", lease_text(l)),
            Event::LeaseFailed => kprintln!("net: DHCP got no answer (will try again)"),
            _ => {}
        }
        net.events.push(e);
    }
    if net.events.len() > 64 {
        net.events.drain(..32);
    }
}

fn lease_text(l: &Lease) -> String {
    let prefix: u32 = l.mask.iter().map(|b| b.count_ones()).sum();
    alloc::format!(
        "{}/{} router {} dns {}",
        wire::ip_text(l.ip),
        prefix,
        l.router.map_or(String::from("none"), wire::ip_text),
        l.dns.map_or(String::from("none"), wire::ip_text)
    )
}

/// Starts the thread that runs the network: DHCP first, then receive and timers.
pub fn start_service() {
    if NET.lock().is_none() {
        return;
    }
    let spawned = sched::spawn("net", || {
        {
            let mut g = NET.lock();
            if let Some(net) = g.as_mut() {
                let frames = net.stack.start_dhcp(now_ms());
                transmit(net, frames);
                kprintln!("net: asking for an address (DHCP)");
            }
        }
        loop {
            {
                let mut g = NET.lock();
                if let Some(net) = g.as_mut() {
                    let now = now_ms();
                    while let Some(frame) = net.nic.recv() {
                        remember(&mut net.recent_in, &frame);
                        let out = net.stack.handle_frame(&frame, now);
                        transmit(net, out);
                    }
                    let out = net.stack.poll(now);
                    transmit(net, out);
                    collect_events(net);
                }
            }
            sched::sleep_ms(10);
        }
    });
    if spawned.is_none() {
        kprintln!("net: could not start the network thread");
    }
}

/// Lines for the System window and the `ip` command.
pub fn describe() -> Vec<String> {
    let mut g = NET.lock();
    let Some(net) = g.as_mut() else { return alloc::vec![String::from("no usable network card (drivers: virtio-net, Realtek RTL8168/8111)")] };
    let mut v = alloc::vec![alloc::format!("{}, MAC {}", net.name, wire::mac_text(net.stack.mac()))];
    if let Some(l) = net.nic.link_text() {
        v.push(l);
    }
    match net.stack.lease() {
        Some(l) => {
            v.push(alloc::format!("address {}", lease_text(l)));
        }
        None => v.push(String::from("no address yet (DHCP running or no server)")),
    }
    let s = net.stack.stats;
    v.push(alloc::format!("{} frames in, {} out, {} dropped", s.frames_in, s.frames_out, s.dropped));
    v.extend(net.nic.diagnostics());
    for (label, list) in [("in ", &net.recent_in), ("out", &net.recent_out)] {
        for f in list {
            v.push(alloc::format!("{label}: {f}"));
        }
    }
    v
}

/// The address as text, for the System window ("not connected" if there is none).
pub fn address_text() -> String {
    let g = NET.lock();
    match g.as_ref() {
        None => String::from("no network card"),
        Some(net) => net.stack.lease().map_or(String::from("not connected"), |l| wire::ip_text(l.ip)),
    }
}

/// Waits (up to `timeout_ms`) for an event `pick` likes; other events stay.
fn wait_event<T>(timeout_ms: u64, mut pick: impl FnMut(&Event) -> Option<T>) -> Option<T> {
    let end = now_ms() + timeout_ms;
    loop {
        {
            let mut g = NET.lock();
            let net = g.as_mut()?;
            if let Some(i) = net.events.iter().position(|e| pick(e).is_some()) {
                let e = net.events.remove(i);
                return pick(&e);
            }
        }
        if now_ms() >= end {
            return None;
        }
        sched::sleep_ms(10);
    }
}

fn with_net<T>(f: impl FnOnce(&mut Net, u64) -> T) -> Option<T> {
    let mut g = NET.lock();
    let net = g.as_mut()?;
    Some(f(net, now_ms()))
}

/// Resolves a name or dotted address (up to 8 s).
fn resolve(host: &str) -> Result<Ip, String> {
    let name = String::from(host);
    with_net(|net, now| {
        let frames = net.stack.resolve(&name, now);
        transmit(net, frames);
        collect_events(net);
    })
    .ok_or_else(|| String::from("no network card"))?;
    let want = name.clone();
    match wait_event(9_000, |e| match e {
        Event::Resolved { name, result } if *name == want => Some(*result),
        _ => None,
    }) {
        Some(Ok(ip)) => Ok(ip),
        Some(Err(why)) => Err(alloc::format!("cannot resolve {host}: {why}")),
        None => Err(alloc::format!("cannot resolve {host}: no answer")),
    }
}

/// The shell commands. `out(text, is_error)` prints a line.
pub fn command(cmd: &str, args: &str, out: &mut dyn FnMut(&str, bool)) {
    match cmd {
        "ip" | "net" | "ifconfig" => {
            for l in describe() {
                out(&l, false);
            }
        }
        "dhcp" => {
            if with_net(|net, now| {
                let frames = net.stack.start_dhcp(now);
                transmit(net, frames);
            })
            .is_none()
            {
                out("no network card", true);
                return;
            }
            out("asking for an address...", false);
            match wait_event(35_000, |e| match e {
                Event::Leased(l) => Some(Some(l.clone())),
                Event::LeaseFailed => Some(None),
                _ => None,
            }) {
                Some(Some(l)) => out(&alloc::format!("got {}", lease_text(&l)), false),
                Some(None) => out("no DHCP server answered", true),
                None => out("still waiting (see 'ip')", true),
            }
        }
        "dns" | "nslookup" => {
            let host = args.split_whitespace().next().unwrap_or("");
            if host.is_empty() {
                out("usage: dns NAME", true);
                return;
            }
            match resolve(host) {
                Ok(ip) => out(&alloc::format!("{host} is {}", wire::ip_text(ip)), false),
                Err(e) => out(&e, true),
            }
        }
        "ping" => ping(args, out),
        "http" => http_command(args, out),
        _ => out("unknown network command", true),
    }
}

fn ping(args: &str, out: &mut dyn FnMut(&str, bool)) {
    let host = args.split_whitespace().next().unwrap_or("");
    if host.is_empty() {
        out("usage: ping HOST (a name or an address)", true);
        return;
    }
    let ip = match resolve(host) {
        Ok(ip) => ip,
        Err(e) => {
            out(&e, true);
            return;
        }
    };
    out(&alloc::format!("pinging {host} ({}) with 32 bytes of data", wire::ip_text(ip)), false);
    let (mut got, mut total_ms) = (0u32, 0u64);
    for seq in 1..=4u16 {
        let sent = now_ms();
        if with_net(|net, now| {
            let frames = net.stack.ping(ip, seq, now);
            transmit(net, frames);
        })
        .is_none()
        {
            out("no network card", true);
            return;
        }
        let r = wait_event(2_000, |e| match e {
            Event::PingReply { seq: s, from, ms, ttl, bytes } if *s == seq => Some(Some((*from, *ms, *ttl, *bytes))),
            Event::Unreachable { ip: u } if *u == ip => Some(None),
            _ => None,
        });
        match r {
            Some(Some((from, ms, ttl, bytes))) => {
                got += 1;
                total_ms += ms;
                out(&alloc::format!("reply from {}: bytes={bytes} time={ms}ms ttl={ttl} seq={seq}", wire::ip_text(from)), false);
            }
            Some(None) => {
                out(&alloc::format!("{host}: host unreachable (nobody answered ARP)"), true);
                break;
            }
            None => out(&alloc::format!("request {seq} timed out"), true),
        }
        // One ping per second.
        let spent = now_ms().saturating_sub(sent);
        if seq < 4 && spent < 1000 {
            sched::sleep_ms(1000 - spent);
        }
    }
    let avg = if got > 0 { total_ms / got as u64 } else { 0 };
    out(&alloc::format!("{got} of 4 replies{}", if got > 0 { alloc::format!(", average {avg} ms") } else { String::new() }), got == 0);
}

/// How long a server may stay silent, and how long a whole transfer may take.
const HTTP_IDLE_MS: u64 = 15_000;
const HTTP_TOTAL_MS: u64 = 60_000;
/// How much of a text answer is printed.
const HTTP_LINES: usize = 20;

/// Runs one request over an open connection `id` and reads the answer.
fn exchange(id: TcpId, request: &[u8]) -> Result<Response, String> {
    let start = now_ms();
    let (mut sent, mut last_data) = (0, start);
    let mut got: Vec<u8> = Vec::new();
    let mut parsed_len = 0;
    loop {
        let step = with_net(|net, now| {
            let mut frames = Vec::new();
            if sent < request.len() {
                sent += net.stack.tcp_send(id, &request[sent..], now, &mut frames);
            }
            let data = net.stack.tcp_recv(id, now, &mut frames);
            transmit(net, frames);
            let c = net.stack.tcp(id)?;
            Some((data, c.state(), c.peer_closed(), c.error()))
        });
        let Some(Some((data, state, peer_closed, error))) = step else { return Err(String::from("the connection was lost")) };
        let now = now_ms();
        if !data.is_empty() {
            last_data = now;
            got.extend_from_slice(&data);
        }
        if let Some(why) = error {
            return Err(String::from(why));
        }
        let closed = peer_closed || state == State::Closed;
        if got.len() != parsed_len || closed {
            parsed_len = got.len();
            if let Some(r) = http::parse_response(&got, closed)? {
                return Ok(r);
            }
        }
        // Headers and chunk framing on top of the largest body.
        if got.len() > 2 * http::MAX_BODY {
            return Err(String::from("the answer is too large"));
        }
        if now - last_data > HTTP_IDLE_MS || now - start > HTTP_TOTAL_MS {
            return Err(String::from("timed out waiting for the answer"));
        }
        sched::sleep_ms(10);
    }
}

/// Fetches one `http://` address.
fn fetch(url: &http::Url) -> Result<Response, String> {
    let ip = resolve(&url.host)?;
    let id = with_net(|net, now| {
        let mut frames = Vec::new();
        let id = net.stack.tcp_connect(ip, url.port, now, &mut frames);
        transmit(net, frames);
        id
    })
    .flatten()
    .ok_or_else(|| String::from("cannot connect (no address yet?)"))?;
    // The stack gives up on its own if nobody answers.
    let result = exchange(id, &http::build_get(url));
    with_net(|net, now| {
        let mut frames = Vec::new();
        net.stack.tcp_release(id, now, &mut frames);
        transmit(net, frames);
    });
    result
}

/// Text from a server, with anything that is not printable ASCII made harmless.
fn clean(text: &str) -> String {
    text.chars().take(200).map(|c| if c == '\t' { ' ' } else if (' '..='~').contains(&c) { c } else { '.' }).collect()
}

fn http_command(args: &str, out: &mut dyn FnMut(&str, bool)) {
    let Some(address) = args.split_whitespace().next() else {
        out("usage: http ADDRESS (for example http example.com)", true);
        return;
    };
    let response = match http::parse_url(address).map_err(String::from).and_then(|u| fetch(&u)) {
        Ok(r) => r,
        Err(e) => {
            out(&alloc::format!("http: {e}"), true);
            return;
        }
    };
    out(&alloc::format!("HTTP {} {}", response.status, clean(&response.reason)), response.status >= 400);
    for name in ["content-type", "location", "server"] {
        if let Some(v) = response.header(name) {
            out(&alloc::format!("{name}: {}", clean(v)), false);
        }
    }
    let hash: String = nova_auth::sha256(&response.body).iter().map(|b| alloc::format!("{b:02x}")).collect();
    out(&alloc::format!("{} bytes, sha256 {hash}", response.body.len()), false);
    match core::str::from_utf8(&response.body) {
        Ok(text) => {
            for line in text.lines().take(HTTP_LINES) {
                out(&clean(line), false);
            }
            let more = text.lines().count().saturating_sub(HTTP_LINES);
            if more > 0 {
                out(&alloc::format!("({more} more lines)"), false);
            }
        }
        Err(_) => out("(not text, so not shown)", false),
    }
}
