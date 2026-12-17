//! Runs Nova's TLS client on the host, to check it against real servers:
//!
//!   cargo run -p nova-tls --example get -- HOST [PORT] [EXTRA-ROOT.der]

use nova_tls::{Client, Roots, Secrets};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Good enough for a test tool; the kernel uses the CPU's random generator.
fn random() -> [u8; 32] {
    let mut out = [0; 32];
    for chunk in out.chunks_mut(8) {
        chunk.copy_from_slice(&RandomState::new().build_hasher().finish().to_le_bytes()[..chunk.len()]);
    }
    out
}

fn run() -> Result<String, String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let host = args.first().ok_or("usage: get HOST [PORT] [ROOT.der]")?;
    let port: u16 = args.get(1).map_or(Ok(443), |p| p.parse()).map_err(|_| "bad port")?;
    let extra = args.get(2).map(std::fs::read).transpose().map_err(|e| e.to_string())?;
    let mut roots = Roots::mozilla();
    if let Some(der) = &extra {
        roots.add(der);
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?.as_secs() as i64;
    let mut tls = Client::new(host, &roots, now, Secrets { random: random(), session_id: random(), key: random() });
    let mut tcp = TcpStream::connect((host.as_str(), port)).map_err(|e| e.to_string())?;
    tcp.set_read_timeout(Some(Duration::from_secs(10))).map_err(|e| e.to_string())?;
    let (mut asked, mut got, mut buf) = (false, Vec::new(), [0; 4096]);
    loop {
        tcp.write_all(&tls.take_outgoing()).map_err(|e| e.to_string())?;
        if tls.is_connected() && !asked {
            tls.send(format!("GET / HTTP/1.1\r\nHost: {host}\r\nUser-Agent: Nova\r\nConnection: close\r\n\r\n").as_bytes());
            asked = true;
            continue;
        }
        if tls.peer_closed() {
            break;
        }
        let n = tcp.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        tls.receive(&buf[..n]).map_err(|e| e.to_string())?;
        got.extend(tls.take_plaintext());
    }
    let first = String::from_utf8_lossy(&got).lines().next().unwrap_or("(nothing)").to_string();
    Ok(format!("{first} ({} bytes, close_notify: {})", got.len(), tls.peer_closed()))
}

fn main() {
    match run() {
        Ok(s) => println!("OK {s}"),
        Err(e) => println!("FAIL {e}"),
    }
}
