//! Networking in the kernel: finds the network card, runs the stack
//! (`crates/net`) on a thread, and implements the shell commands `ip`,
//! `ping`, `dns`, `dhcp`, `http` and `https`.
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
use nova_tls::{Client, Roots, Secrets};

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

    /// Resets a Realtek card and starts it again (other cards: nothing).
    fn reinit(&mut self) -> Result<(), String> {
        match self {
            Nic::Virtio(_) => Err(String::from("only the Realtek card can be restarted")),
            Nic::Realtek(n) => n.reinit(),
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
                // A Realtek card has been receiving since it was probed, into rings nobody emptied:
                // start it again from clean rings now that the stack is ready.
                if net.nic.reinit().is_ok() {
                    kprintln!("net: network card restarted with empty rings");
                }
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

/// Is there an address? `None`: there is no network card.
pub fn connected() -> Option<bool> {
    NET.lock().as_ref().map(|net| net.stack.lease().is_some())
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
        "selftest" => {
            // Runs each step through the same code as its own command and reports pass or fail.
            let router = with_net(|net, _| net.stack.lease().and_then(|l| l.router).map(wire::ip_text)).flatten();
            let mut steps: Vec<(String, &str, String)> = Vec::new();
            if router.is_none() {
                steps.push((String::from("address (DHCP)"), "dhcp", String::new()));
            }
            if let Some(r) = &router {
                steps.push((alloc::format!("ping the router {r}"), "ping", r.clone()));
            }
            steps.push((String::from("look up example.com"), "dns", String::from("example.com")));
            steps.push((String::from("ping 1.1.1.1"), "ping", String::from("1.1.1.1")));
            steps.push((String::from("http://example.com"), "http", String::from("example.com")));
            steps.push((String::from("https://example.com (TLS + certificate)"), "https", String::from("example.com")));
            let (mut passed, total) = (0usize, steps.len());
            for (label, c, a) in steps {
                out(&alloc::format!("--- {label}"), false);
                let mut failed = false;
                let mut last = String::new();
                command(c, &a, &mut |text, err| {
                    failed |= err;
                    if !text.trim().is_empty() {
                        last = String::from(text);
                    }
                });
                if failed {
                    out(&alloc::format!("FAIL: {label}: {last}"), true);
                } else {
                    passed += 1;
                    out(&alloc::format!("PASS: {label}"), false);
                }
            }
            out(&alloc::format!("selftest: {passed} of {total} passed"), passed != total);
            for l in describe() {
                if l.starts_with("zero-header") || l.starts_with("card:") || l.starts_with("rx buffers") || l.contains("frames in") {
                    out(&l, false);
                }
            }
        }
        "nicreset" => {
            let r = with_net(|net, _| net.nic.reinit());
            match r {
                Some(Ok(())) => out("network card reset and restarted: run 'dhcp', then 'ip'", false),
                Some(Err(e)) => out(&e, true),
                None => out("no network card", true),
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
        "http" | "https" => http_command(cmd, args, out),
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

/// A certificate authority trusted only by test builds (empty otherwise).
const TEST_ROOT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/test_root.der"));

/// Seconds since 1970 by the PC's clock. A PC set up for Windows keeps local
/// time there, so this can be some hours out, which certificates (valid for
/// weeks at least) tolerate except right at their edges.
fn clock() -> Option<i64> {
    let t = crate::rtc::now()?;
    Some(nova_tls::x509::unix_time(t.year.into(), t.month.into(), t.day.into(), t.hour.into(), t.minute.into(), t.second.into()))
}

/// Unpredictable bytes: the CPU's random generator, whitened, with the cycle counter mixed in.
fn random() -> Option<[u8; 32]> {
    let mut hash = nova_crypto::hash::Sha256::new();
    for _ in 0..8 {
        hash.update(&nova_x86::rdrand64()?.to_le_bytes());
        hash.update(&nova_x86::rdtsc().to_le_bytes());
    }
    Some(hash.finish())
}

fn trusted() -> Roots<'static> {
    let mut roots = Roots::mozilla();
    if !TEST_ROOT.is_empty() {
        kprintln!("net: TEST build: also trusting the test certificate authority");
        roots.add(TEST_ROOT);
    }
    roots
}

/// Runs one request over an open connection `id` and reads the answer. With
/// `tls`, everything goes through it.
fn exchange(id: TcpId, request: &[u8], mut tls: Option<Client<'_>>) -> Result<Response, String> {
    let start = now_ms();
    let mut last_data = start;
    // Bytes waiting for TCP to take them.
    let mut queue: Vec<u8> = if tls.is_none() { request.to_vec() } else { Vec::new() };
    let mut requested = tls.is_none();
    let mut got: Vec<u8> = Vec::new();
    let mut parsed_len = 0;
    loop {
        if let Some(t) = tls.as_mut() {
            queue.extend(t.take_outgoing());
        }
        // The network is only locked for this; the cryptography runs outside it.
        let step = with_net(|net, now| {
            let mut frames = Vec::new();
            let mut sent = 0;
            if !queue.is_empty() {
                sent = net.stack.tcp_send(id, &queue, now, &mut frames);
            }
            let data = net.stack.tcp_recv(id, now, &mut frames);
            transmit(net, frames);
            let c = net.stack.tcp(id)?;
            Some((sent, data, c.state(), c.peer_closed(), c.error()))
        });
        let Some(Some((sent, data, state, peer_closed, error))) = step else { return Err(String::from("the connection was lost")) };
        queue.drain(..sent);
        if !data.is_empty() {
            last_data = now_ms();
        }
        let tcp_closed = peer_closed || state == State::Closed;
        // `complete`: nothing more can come, and nobody could have cut it short.
        let complete = match tls.as_mut() {
            None => {
                got.extend_from_slice(&data);
                tcp_closed
            }
            Some(t) => {
                if !data.is_empty() {
                    t.receive(&data).map_err(|e| String::from(e.0))?;
                    got.extend(t.take_plaintext());
                }
                if t.is_connected() && !requested {
                    t.send(request);
                    requested = true;
                    continue;
                }
                t.peer_closed()
            }
        };
        if let Some(why) = error {
            return Err(String::from(why));
        }
        if got.len() != parsed_len || complete || tcp_closed {
            parsed_len = got.len();
            if let Some(r) = http::parse_response(&got, complete)? {
                return Ok(r);
            }
            if tcp_closed {
                return Err(String::from("the connection closed before the whole answer arrived"));
            }
        }
        // Headers and chunk framing on top of the largest body.
        if got.len() > 2 * http::MAX_BODY {
            return Err(String::from("the answer is too large"));
        }
        let now = now_ms();
        if now - last_data > HTTP_IDLE_MS || now - start > HTTP_TOTAL_MS {
            return Err(String::from("timed out waiting for the answer"));
        }
        if data.is_empty() {
            sched::sleep_ms(10);
        }
    }
}

/// Fetches one `http://` or `https://` address.
fn fetch(url: &http::Url) -> Result<Response, String> {
    send(url, &http::build_get(url))
}

/// Sends a request and waits for the answer.
pub fn send(url: &http::Url, request: &[u8]) -> Result<Response, String> {
    // Get everything TLS needs before touching the network.
    let secure = match url.secure {
        false => None,
        true => {
            let now = clock().ok_or_else(|| String::from("cannot read the clock, so certificates cannot be checked"))?;
            let (Some(random_bytes), Some(session_id), Some(key)) = (random(), random(), random()) else {
                return Err(String::from("this CPU has no random number generator (RDRAND), so https is not safe here"));
            };
            Some((now, Secrets { random: random_bytes, session_id, key }, trusted()))
        }
    };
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
    let result = match secure {
        None => exchange(id, request, None),
        Some((now, secrets, roots)) => exchange(id, request, Some(Client::new(&url.host, &roots, now, secrets))),
    };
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

fn http_command(cmd: &str, args: &str, out: &mut dyn FnMut(&str, bool)) {
    let Some(address) = args.split_whitespace().next() else {
        out("usage: http ADDRESS or https ADDRESS (for example https example.com)", true);
        return;
    };
    // "https example.com" means "http https://example.com".
    let address = if cmd == "https" && !address.contains("://") { alloc::format!("https://{address}") } else { String::from(address) };
    let response = match http::parse_url(&address).map_err(String::from).and_then(|u| fetch(&u)) {
        Ok(r) => r,
        Err(e) => {
            out(&alloc::format!("{cmd}: {e}"), true);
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
