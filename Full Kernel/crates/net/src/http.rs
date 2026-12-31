//! A small HTTP/1.1 client's messages: split a URL, build a GET request, and
//! read the response (Content-Length, chunked, or until the connection closes).
//! `https` is the same messages inside TLS, which the kernel adds (`crates/tls`).

use alloc::string::String;
use alloc::vec::Vec;

/// The largest body accepted.
pub const MAX_BODY: usize = 2 * 1024 * 1024;
const MAX_HEAD: usize = 16 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub struct Url {
    /// `https`: the connection is to be encrypted.
    pub secure: bool,
    pub host: String,
    pub port: u16,
    /// Starts with `/` and includes any query.
    pub path: String,
}

/// `http://host[:port][/path]` or `https://...`; without either it is `http`.
pub fn parse_url(url: &str) -> Result<Url, &'static str> {
    let (secure, rest) = match url.strip_prefix("https://") {
        Some(rest) => (true, rest),
        None => (false, url.strip_prefix("http://").unwrap_or(url)),
    };
    if rest.contains("://") {
        return Err("only http:// and https:// addresses work");
    }
    // Spaces or control characters would let a URL add its own request lines.
    if rest.bytes().any(|b| b <= b' ' || b >= 0x7F) {
        return Err("the address has spaces or unsupported characters");
    }
    let rest = rest.split('#').next().unwrap_or("");
    let (authority, path) = match rest.find(['/', '?']) {
        Some(i) => rest.split_at(i),
        None => (rest, ""),
    };
    if authority.contains('@') {
        return Err("user names in addresses are not supported");
    }
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().ok().filter(|p| *p != 0).ok_or("not a valid port")?),
        None => (authority, if secure { 443 } else { 80 }),
    };
    if host.is_empty() {
        return Err("no host name in the address");
    }
    let path = if path.starts_with('/') { String::from(path) } else { alloc::format!("/{path}") };
    Ok(Url { secure, host: String::from(host), port, path })
}

pub fn build_get(url: &Url) -> Vec<u8> {
    build_request(url, "Nova", "*/*", "identity")
}

/// A GET request that says who asks, what kinds of answer it can use, and how they may be packed.
pub fn build_request(url: &Url, agent: &str, accept: &str, encoding: &str) -> Vec<u8> {
    let port = if url.port == if url.secure { 443 } else { 80 } { String::new() } else { alloc::format!(":{}", url.port) };
    alloc::format!(
        "GET {} HTTP/1.1\r\nHost: {}{port}\r\nUser-Agent: {agent}\r\nAccept: {accept}\r\nAccept-Encoding: {encoding}\r\nConnection: close\r\n\r\n",
        url.path, url.host
    )
    .into_bytes()
}

#[derive(Debug, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub reason: String,
    /// Names are lower-case.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|h| h.0 == name).map(|h| h.1.as_str())
    }
}

fn find(d: &[u8], what: &[u8]) -> Option<usize> {
    d.windows(what.len()).position(|w| w == what)
}

/// Reads a response from the bytes received so far. `Ok(None)` means more are
/// needed; `closed` says that no more will come.
pub fn parse_response(mut d: &[u8], closed: bool) -> Result<Option<Response>, &'static str> {
    let need_more = if closed { Err("the connection closed before the whole answer arrived") } else { Ok(None) };
    let (status, reason, headers) = loop {
        let Some(end) = find(d, b"\r\n\r\n") else {
            return if d.len() > MAX_HEAD { Err("the response headers are too long") } else { need_more };
        };
        let head = String::from_utf8_lossy(&d[..end]);
        let mut lines = head.split("\r\n");
        let mut first = lines.next().unwrap_or("").splitn(3, ' ');
        if !first.next().unwrap_or("").starts_with("HTTP/1.") {
            return Err("that is not an HTTP answer");
        }
        let status: u16 = first.next().and_then(|s| s.parse().ok()).ok_or("bad status line")?;
        let reason = String::from(first.next().unwrap_or(""));
        let headers: Vec<(String, String)> = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_ascii_lowercase(), String::from(v.trim()))).collect();
        d = &d[end + 4..];
        // "100 Continue" and friends come before the real answer.
        if !(100..200).contains(&status) {
            break (status, reason, headers);
        }
    };
    let response = |body: Vec<u8>| Ok(Some(Response { status, reason: reason.clone(), headers: headers.clone(), body }));
    let get = |name: &str| headers.iter().find(|h| h.0 == name).map(|h| h.1.as_str());
    if status == 204 || status == 304 {
        return response(Vec::new());
    }
    if get("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().ends_with("chunked")) {
        let mut body = Vec::new();
        loop {
            let Some(line) = find(d, b"\r\n") else { return need_more };
            let size = core::str::from_utf8(&d[..line]).ok().and_then(|s| usize::from_str_radix(s.split(';').next().unwrap_or("").trim(), 16).ok()).ok_or("bad chunk size")?;
            d = &d[line + 2..];
            if size == 0 {
                return response(body);
            }
            if size > MAX_BODY - body.len() {
                return Err("the answer is larger than 2 MiB");
            }
            if d.len() < size + 2 {
                return need_more;
            }
            if &d[size..size + 2] != b"\r\n" {
                return Err("bad chunk");
            }
            body.extend_from_slice(&d[..size]);
            d = &d[size + 2..];
        }
    }
    if let Some(len) = get("content-length") {
        let len: usize = len.parse().map_err(|_| "bad Content-Length")?;
        if len > MAX_BODY {
            return Err("the answer is larger than 2 MiB");
        }
        return if d.len() >= len { response(d[..len].to_vec()) } else { need_more };
    }
    if d.len() > MAX_BODY {
        return Err("the answer is larger than 2 MiB");
    }
    if closed { response(d.to_vec()) } else { Ok(None) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        let u = |h: &str, port, p: &str| Ok(Url { secure: false, host: h.into(), port, path: p.into() });
        assert_eq!(parse_url("http://example.com"), u("example.com", 80, "/"));
        assert_eq!(parse_url("10.0.2.2:8000/a/b?c=1#top"), u("10.0.2.2", 8000, "/a/b?c=1"));
        assert_eq!(parse_url("example.com?x"), u("example.com", 80, "/?x"));
        assert_eq!(parse_url("https://example.com/x"), Ok(Url { secure: true, host: "example.com".into(), port: 443, path: "/x".into() }));
        for bad in ["ftp://x", "http://", "a b", "x/\r\nEvil: 1", "me@host", "host:0", "host:99999"] {
            assert!(parse_url(bad).is_err(), "{bad:?}");
        }
        let get = String::from_utf8(build_get(&parse_url("h:81/p").unwrap())).unwrap();
        assert!(get.starts_with("GET /p HTTP/1.1\r\nHost: h:81\r\n") && get.ends_with("\r\n\r\n"));
    }

    #[test]
    fn content_length_waits_for_the_whole_body() {
        let full = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 5\r\n\r\nhello";
        for cut in 0..full.len() {
            assert_eq!(parse_response(&full[..cut], false), Ok(None), "cut at {cut}");
            assert!(parse_response(&full[..cut], true).is_err(), "cut at {cut}");
        }
        let r = parse_response(full, false).unwrap().unwrap();
        assert_eq!((r.status, r.reason.as_str(), r.header("content-type"), &r.body[..]), (200, "OK", Some("text/plain"), &b"hello"[..]));
    }

    #[test]
    fn chunked_until_close_and_continue() {
        let c = b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\nA;x=y\r\n0123456789\r\n0\r\n\r\n";
        assert_eq!(parse_response(c, false).unwrap().unwrap().body, b"abc0123456789");
        assert_eq!(parse_response(&c[..c.len() - 12], false), Ok(None));
        let u = b"HTTP/1.0 404 Not Found\r\n\r\ngone";
        assert_eq!(parse_response(u, false), Ok(None));
        assert_eq!(parse_response(u, true).unwrap().unwrap().body, b"gone");
    }

    #[test]
    fn refuses_nonsense_and_oversize() {
        assert!(parse_response(b"SSH-2.0\r\n\r\n", false).is_err());
        assert!(parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 99999999\r\n\r\n", false).is_err());
        assert!(parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffff\r\n", false).is_err());
        assert!(parse_response(&[b'a'; MAX_HEAD + 1], false).is_err());
    }
}
