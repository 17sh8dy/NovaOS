//! Web addresses: putting relative ones together, what was typed into the address field, and searches.

use alloc::string::String;
use alloc::vec::Vec;

/// The longest address that is followed.
pub const MAX: usize = 4096;

/// Percent-encodes what may not stand in an address as it is (and leaves everything that may).
fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b <= b' ' || b >= 0x7F || matches!(b, b'"' | b'<' | b'>' | b'`' | b'\\' | b'^' | b'{' | b'|' | b'}') {
            out.push_str(&alloc::format!("%{b:02X}"));
        } else {
            out.push(b as char);
        }
    }
    out
}

/// One name or value of a form, the way it is put into an address.
pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&alloc::format!("%{b:02X}")),
        }
    }
    out
}

/// Undoes percent-encoding (and `+`).
pub fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        match b[i] {
            b'%' if i + 2 < b.len() && hex(b[i + 1]).is_some() && hex(b[i + 2]).is_some() => {
                out.push((hex(b[i + 1]).unwrap_or(0) * 16 + hex(b[i + 2]).unwrap_or(0)) as u8);
                i += 2;
            }
            b'+' => out.push(b' '),
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `scheme:` at the start, if there is one.
fn scheme(s: &str) -> Option<&str> {
    let (a, _) = s.split_once(':')?;
    (!a.is_empty() && a.starts_with(|c: char| c.is_ascii_alphabetic()) && a.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))).then_some(a)
}

/// Splits `https://host/path` into `https://host` and `/path` (without `#...`).
fn split(url: &str) -> Option<(&str, &str)> {
    let url = url.split('#').next().unwrap_or("");
    let start = url.find("://")? + 3;
    let end = url[start..].find(['/', '?']).map_or(url.len(), |i| start + i);
    Some((&url[..end], &url[end..]))
}

/// The host an address leads to.
pub fn host(url: &str) -> &str {
    split(url).and_then(|(o, _)| o.split_once("://")).map_or("", |(_, h)| h)
}

pub fn is_secure(url: &str) -> bool {
    url.starts_with("https://")
}

/// The part after `#`.
pub fn fragment(url: &str) -> Option<&str> {
    url.split_once('#').map(|(_, f)| f).filter(|f| !f.is_empty())
}

/// The address without its `#` part.
pub fn page(url: &str) -> &str {
    url.split('#').next().unwrap_or("")
}

/// Takes `.` and `..` out of a path.
fn clean(path: &str) -> String {
    let (p, q) = path.split_at(path.find('?').unwrap_or(path.len()));
    let mut parts: Vec<&str> = Vec::new();
    let n = p.split('/').count();
    for (i, s) in p.split('/').enumerate().skip(1) {
        match s {
            "." | ".." => {
                if s == ".." {
                    parts.pop();
                }
                if i + 1 == n {
                    parts.push("");
                }
            }
            s => parts.push(s),
        }
    }
    alloc::format!("/{}{q}", parts.join("/"))
}

/// The full address of `href` on the page `base`. `None` if it is not a web address (a script, an e-mail).
pub fn join(base: &str, href: &str) -> Option<String> {
    let href: String = href.trim().chars().filter(|c| !matches!(c, '\n' | '\r' | '\t')).collect();
    if href.len() > MAX {
        return None;
    }
    let full = if let Some(s) = scheme(&href) {
        let s = s.to_ascii_lowercase();
        let rest = href[s.len() + 1..].strip_prefix("//")?;
        if s != "http" && s != "https" {
            return None;
        }
        alloc::format!("{s}://{rest}")
    } else {
        let (origin, path) = split(base)?;
        if let Some(rest) = href.strip_prefix("//") {
            alloc::format!("{}://{rest}", scheme(base)?)
        } else if href.is_empty() {
            String::from(page(base))
        } else if href.starts_with('#') {
            alloc::format!("{}{href}", page(base))
        } else {
            let old = path.split('?').next().unwrap_or("");
            let (h, frag) = href.split_at(href.find('#').unwrap_or(href.len()));
            let path = match h.as_bytes()[0] {
                b'/' => clean(h),
                b'?' => alloc::format!("{}{h}", if old.is_empty() { "/" } else { old }),
                _ => clean(&alloc::format!("{}/{h}", old.rsplit_once('/').map_or("", |(d, _)| d))),
            };
            alloc::format!("{origin}{path}{frag}")
        }
    };
    // The host in lower case; the rest as it is, with odd characters escaped.
    let start = full.find("://")? + 3;
    let end = full[start..].find(['/', '?', '#']).map_or(full.len(), |i| start + i);
    let host = full[start..end].to_ascii_lowercase();
    if host.is_empty() || !host.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._:".contains(&b)) {
        return None;
    }
    let rest = &full[end..];
    Some(alloc::format!("{}{host}{}{}", &full[..start], if rest.starts_with('/') { "" } else { "/" }, escape(rest)))
}

/// Where a search for these words goes: DuckDuckGo's page for browsers without scripts.
pub fn search(words: &str) -> String {
    alloc::format!("https://html.duckduckgo.com/html/?q={}", encode(words.trim()))
}

/// What typing this into the address field means: an address, or words to search for.
pub fn typed(text: &str) -> Option<String> {
    let t = text.trim();
    if t.is_empty() {
        return None;
    }
    if t.starts_with("http://") || t.starts_with("https://") {
        return join("https://x/", t);
    }
    let host = t.split(['/', '?', '#']).next().unwrap_or("");
    let (name, port) = host.split_once(':').map_or((host, None), |(n, p)| (n, Some(p)));
    let port_ok = port.is_none_or(|p| p.parse::<u16>().is_ok());
    let numeric = name.split('.').count() == 4 && name.split('.').all(|p| p.parse::<u8>().is_ok());
    let last = name.rsplit('.').next().unwrap_or("");
    let named = name.contains('.') && !name.starts_with('.') && last.len() >= 2 && last.bytes().all(|b| b.is_ascii_alphabetic());
    if !t.contains(' ') && port_ok && (numeric || named || name == "localhost") {
        // Machines in the house rarely have a certificate.
        let s = if numeric || name == "localhost" { "http" } else { "https" };
        if let Some(u) = join("https://x/", &alloc::format!("{s}://{t}")) {
            return Some(u);
        }
    }
    Some(search(t))
}

/// The value of `name` in an address's `?name=value&...`.
pub fn query(url: &str, name: &str) -> Option<String> {
    let q = page(url).split_once('?')?.1;
    q.split('&').filter_map(|p| p.split_once('=')).find(|(n, _)| *n == name).map(|(_, v)| decode(v))
}

/// Search results lead through the search engine, which then sends the browser on. This goes there directly.
pub fn direct(url: String) -> String {
    let h = host(&url);
    if (h == "duckduckgo.com" || h.ends_with(".duckduckgo.com"))
        && split(&url).is_some_and(|(_, p)| p.starts_with("/l/"))
        && let Some(u) = query(&url, "uddg").and_then(|u| join("https://x/", &u))
    {
        return u;
    }
    url
}

/// The bytes of a `data:...;base64,` address (small pictures inside a page).
pub fn data(url: &str) -> Option<Vec<u8>> {
    let (head, body) = url.strip_prefix("data:")?.split_once(',')?;
    if !head.ends_with(";base64") {
        return None;
    }
    let (mut out, mut acc, mut bits) = (Vec::with_capacity(body.len() / 4 * 3), 0u32, 0);
    for b in body.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            _ => continue,
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}
