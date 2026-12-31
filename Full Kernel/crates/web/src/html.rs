//! HTML to a tree. Forgiving in the ways that matter in practice (missing end tags, stray ones, unquoted
//! attributes), without the full rule book of the standard.

use crate::url;
use alloc::string::String;
use alloc::vec::Vec;

/// "No node". The root is node 0.
pub const NONE: u32 = u32::MAX;
/// A page stops here; what is after it is not shown.
pub const MAX_NODES: usize = 60_000;
/// How far up an end tag looks for its start.
const SCOPE: usize = 256;

#[derive(Debug)]
pub enum Kind {
    /// The name in lower case, and the attributes.
    Element(String, Vec<(String, String)>),
    Text(String),
}

#[derive(Debug)]
pub struct Node {
    pub parent: u32,
    pub first: u32,
    pub last: u32,
    pub next: u32,
    pub kind: Kind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldKind {
    Text,
    Password,
    Check,
    Radio,
    Submit,
    Select,
    Hidden,
}

/// Something to fill in or press.
#[derive(Clone, Debug)]
pub struct Field {
    pub node: u32,
    /// Its `<form>`, or [`NONE`].
    pub form: u32,
    pub kind: FieldKind,
    pub name: String,
    pub value: String,
    pub hint: String,
    pub checked: bool,
    /// Of a list: (value, what it says).
    pub options: Vec<(String, String)>,
    /// Width in characters.
    pub size: i32,
}

/// Where styles come from, in the page's order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sheet {
    Here(String),
    /// Still to be fetched.
    At(String),
}

pub struct Doc {
    pub nodes: Vec<Node>,
    /// The page's own address.
    pub url: String,
    pub title: String,
    pub links: Vec<String>,
    /// For each node, the link it is (an index into `links`), if it is one.
    pub link_of: Vec<(u32, u32)>,
    pub images: Vec<Image>,
    pub fields: Vec<Field>,
    pub sheets: Vec<Sheet>,
    /// "Go there instead" (`<meta http-equiv=refresh>`), if it means right away.
    pub refresh: Option<String>,
    /// The page was longer than [`MAX_NODES`].
    pub cut: bool,
}

#[derive(Clone, Debug)]
pub struct Image {
    pub node: u32,
    pub src: String,
    pub alt: String,
}

const VOID: [&str; 14] = ["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source", "track", "wbr"];
/// Their content is text, not tags.
const RAW: [&str; 7] = ["script", "style", "textarea", "title", "xmp", "iframe", "noframes"];
/// These end an open paragraph.
const ENDS_P: [&str; 30] = [
    "address", "article", "aside", "blockquote", "center", "details", "dialog", "dir", "div", "dl", "fieldset", "figure", "footer", "form", "h1", "h2", "h3", "h4", "h5",
    "h6", "header", "hr", "main", "menu", "nav", "ol", "p", "pre", "section", "ul",
];

const ENTITIES: [(&str, char); 118] = [
    ("amp", '&'), ("lt", '<'), ("gt", '>'), ("quot", '"'), ("apos", '\''), ("nbsp", '\u{A0}'), ("copy", '©'), ("reg", '®'), ("trade", '™'), ("hellip", '…'),
    ("mdash", '—'), ("ndash", '–'), ("lsquo", '‘'), ("rsquo", '’'), ("ldquo", '“'), ("rdquo", '”'), ("sbquo", '‚'), ("bdquo", '„'), ("laquo", '«'), ("raquo", '»'),
    ("lsaquo", '‹'), ("rsaquo", '›'), ("bull", '•'), ("middot", '·'), ("deg", '°'), ("times", '×'), ("divide", '÷'), ("plusmn", '±'), ("frac12", '½'), ("frac14", '¼'),
    ("frac34", '¾'), ("sup1", '¹'), ("sup2", '²'), ("sup3", '³'), ("micro", 'µ'), ("para", '¶'), ("sect", '§'), ("euro", '€'), ("pound", '£'), ("yen", '¥'), ("cent", '¢'),
    ("curren", '¤'), ("iexcl", '¡'), ("iquest", '¿'), ("larr", '←'), ("rarr", '→'), ("uarr", '↑'), ("darr", '↓'), ("minus", '−'), ("shy", '\u{AD}'), ("ensp", ' '),
    ("emsp", ' '), ("thinsp", ' '), ("zwnj", '\u{200C}'), ("zwj", '\u{200D}'), ("acute", '´'), ("ordm", 'º'), ("ordf", 'ª'), ("not", '¬'), ("szlig", 'ß'), ("Agrave", 'À'),
    ("Aacute", 'Á'), ("Acirc", 'Â'), ("Atilde", 'Ã'), ("Auml", 'Ä'), ("Aring", 'Å'), ("AElig", 'Æ'), ("Ccedil", 'Ç'), ("Egrave", 'È'), ("Eacute", 'É'), ("Ecirc", 'Ê'),
    ("Euml", 'Ë'), ("Iacute", 'Í'), ("Icirc", 'Î'), ("Ntilde", 'Ñ'), ("Oacute", 'Ó'), ("Ocirc", 'Ô'), ("Otilde", 'Õ'), ("Ouml", 'Ö'), ("Oslash", 'Ø'), ("Uacute", 'Ú'),
    ("Ucirc", 'Û'), ("Uuml", 'Ü'), ("agrave", 'à'), ("aacute", 'á'), ("acirc", 'â'), ("atilde", 'ã'), ("auml", 'ä'), ("aring", 'å'), ("aelig", 'æ'), ("ccedil", 'ç'),
    ("egrave", 'è'), ("eacute", 'é'), ("ecirc", 'ê'), ("euml", 'ë'), ("igrave", 'ì'), ("iacute", 'í'), ("icirc", 'î'), ("iuml", 'ï'), ("ntilde", 'ñ'), ("ograve", 'ò'),
    ("oacute", 'ó'), ("ocirc", 'ô'), ("otilde", 'õ'), ("ouml", 'ö'), ("oslash", 'ø'), ("ugrave", 'ù'), ("uacute", 'ú'), ("ucirc", 'û'), ("uuml", 'ü'), ("yacute", 'ý'),
    ("yuml", 'ÿ'), ("OElig", 'Œ'), ("oelig", 'œ'), ("check", '✓'), ("star", '☆'), ("num", '#'), ("lbrack", '['),
];

/// Text with its `&...;` turned into characters.
pub fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return String::from(s);
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let body = &rest[1..];
        let (c, used) = if let Some(num) = body.strip_prefix('#') {
            let (digits, radix, skip) = match num.strip_prefix(['x', 'X']) {
                Some(h) => (h, 16, 3),
                None => (num, 10, 2),
            };
            let n = digits.bytes().take(8).take_while(|b| (*b as char).is_digit(radix)).count();
            let c = u32::from_str_radix(&digits[..n], radix).ok().and_then(windows_1252).filter(|_| n > 0);
            (c, skip + n)
        } else {
            let n = body.bytes().take(10).take_while(|b| b.is_ascii_alphanumeric()).count();
            // `&copy=1` in an address is not a copyright sign.
            let c = ENTITIES.iter().find(|(e, _)| *e == &body[..n]).map(|e| e.1).filter(|_| !body[n..].starts_with('='));
            (c, 1 + n)
        };
        match c {
            Some(c) => {
                out.push(c);
                rest = &rest[used..];
                rest = rest.strip_prefix(';').unwrap_or(rest);
            }
            None => {
                out.push('&');
                rest = body;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Characters 128 to 159, which pages mean the Windows way.
const C1: [char; 32] = [
    '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8D}', 'Ž', '\u{8F}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9D}',
    'ž', 'Ÿ',
];

fn windows_1252(n: u32) -> Option<char> {
    if (128..160).contains(&n) { Some(C1[n as usize - 128]) } else { char::from_u32(n).filter(|c| *c != '\0') }
}

/// A page's bytes as text. `charset` is what the server said, if it did.
pub fn text(bytes: &[u8], charset: Option<&str>) -> String {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(2048)]).to_ascii_lowercase();
    let said = charset.map(|c| c.to_ascii_lowercase()).or_else(|| {
        let at = head.find("charset=")? + 8;
        Some(head[at..].trim_start_matches(['"', '\'']).chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '-').collect())
    });
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    match said.as_deref() {
        Some("iso-8859-1" | "windows-1252" | "latin1" | "us-ascii" | "iso-8859-15") if core::str::from_utf8(bytes).is_err() => bytes.iter().filter_map(|b| windows_1252(*b as u32)).collect(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Characters that end a piece of HTML text being put into a page Vexa writes itself.
pub fn quote(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

struct Tag<'a> {
    name: String,
    attrs: Vec<(String, String)>,
    end: bool,
    closed: bool,
    rest: &'a str,
}

/// Reads a tag; `s` starts after `<`. `None` if this is not a tag after all.
fn tag(s: &str) -> Option<Tag<'_>> {
    let end = s.starts_with('/');
    let s = if end { &s[1..] } else { s };
    if !s.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    let n = s.find(|c: char| c.is_whitespace() || c == '>' || c == '/').unwrap_or(s.len());
    let mut t = Tag { name: s[..n].to_ascii_lowercase(), attrs: Vec::new(), end, closed: false, rest: "" };
    let mut s = &s[n..];
    loop {
        s = s.trim_start();
        if let Some(r) = s.strip_prefix('>') {
            t.rest = r;
            return Some(t);
        }
        if let Some(r) = s.strip_prefix('/') {
            t.closed = r.trim_start().starts_with('>');
            s = r;
            continue;
        }
        if s.is_empty() {
            return Some(t);
        }
        let n = s.char_indices().skip(1).find(|(_, c)| c.is_whitespace() || matches!(c, '=' | '>' | '/')).map_or(s.len(), |(i, _)| i);
        let name = s[..n].to_ascii_lowercase();
        s = s[n..].trim_start();
        let mut value = "";
        if let Some(r) = s.strip_prefix('=') {
            let r = r.trim_start();
            if let Some(q) = r.chars().next().filter(|c| *c == '"' || *c == '\'') {
                let e = r[1..].find(q).map_or(r.len(), |i| i + 1);
                value = &r[1..e.max(1)];
                s = r.get(e + 1..).unwrap_or("");
            } else {
                let e = r.find(|c: char| c.is_whitespace() || c == '>').unwrap_or(r.len());
                value = &r[..e];
                s = &r[e..];
            }
        }
        if t.attrs.len() < 40 && !t.attrs.iter().any(|a| a.0 == name) {
            t.attrs.push((name, unescape(value)));
        }
    }
}

/// Finds `</name` in any case.
fn find_end(s: &str, name: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = 0;
    while let Some(k) = s[i..].find("</") {
        i += k;
        let e = i + 2 + name.len();
        if b.len() >= e && b[i + 2..e].eq_ignore_ascii_case(name.as_bytes()) && b.get(e).is_none_or(|c| !c.is_ascii_alphanumeric()) {
            return Some(i);
        }
        i += 2;
    }
    None
}

impl Doc {
    pub fn name(&self, n: u32) -> &str {
        match self.nodes.get(n as usize).map(|n| &n.kind) {
            Some(Kind::Element(name, _)) => name,
            _ => "",
        }
    }

    pub fn attr(&self, n: u32, name: &str) -> Option<&str> {
        match self.nodes.get(n as usize).map(|n| &n.kind) {
            Some(Kind::Element(_, a)) => a.iter().find(|a| a.0 == name).map(|a| a.1.as_str()),
            _ => None,
        }
    }

    pub fn children(&self, n: u32) -> impl Iterator<Item = u32> + '_ {
        let mut at = self.nodes.get(n as usize).map_or(NONE, |n| n.first);
        core::iter::from_fn(move || {
            let n = self.nodes.get(at as usize)?;
            Some(core::mem::replace(&mut at, n.next))
        })
    }

    /// The node after `n` in reading order that is not inside it, staying inside `top`.
    fn after(&self, mut n: u32, top: u32) -> u32 {
        while n != top && n != NONE {
            let x = &self.nodes[n as usize];
            if x.next != NONE {
                return x.next;
            }
            n = x.parent;
        }
        NONE
    }

    /// All text inside a node, spaces tidied.
    pub fn text_of(&self, top: u32) -> String {
        let mut out = String::new();
        let mut n = self.nodes[top as usize].first;
        while n != NONE && out.len() < 2000 {
            let x = &self.nodes[n as usize];
            if let Kind::Text(t) = &x.kind {
                out.push_str(t);
            }
            n = if x.first != NONE { x.first } else { self.after(n, top) };
        }
        out.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn add(&mut self, parent: u32, kind: Kind) -> u32 {
        let id = self.nodes.len() as u32;
        self.nodes.push(Node { parent, first: NONE, last: NONE, next: NONE, kind });
        let p = &mut self.nodes[parent as usize];
        let last = core::mem::replace(&mut p.last, id);
        if last == NONE {
            p.first = id;
        } else {
            self.nodes[last as usize].next = id;
        }
        id
    }

    fn open_body(&mut self, open: &mut Vec<u32>, attrs: Vec<(String, String)>) {
        open.truncate(1);
        open.push(self.add(0, Kind::Element(String::from("body"), attrs)));
    }

    pub fn parse(html: &str, address: &str) -> Doc {
        let root = Node { parent: NONE, first: NONE, last: NONE, next: NONE, kind: Kind::Element(String::from("html"), Vec::new()) };
        let mut d = Doc {
            nodes: alloc::vec![root],
            url: String::from(address),
            title: String::new(),
            links: Vec::new(),
            link_of: Vec::new(),
            images: Vec::new(),
            fields: Vec::new(),
            sheets: Vec::new(),
            refresh: None,
            cut: false,
        };
        let mut open: Vec<u32> = alloc::vec![0];
        let mut base = String::from(address);
        let mut form = NONE;
        let mut in_body = false;
        let mut s = html;
        while !s.is_empty() {
            if d.nodes.len() >= MAX_NODES {
                d.cut = true;
                break;
            }
            let lt = s.find('<').unwrap_or(s.len());
            if lt > 0 {
                if !in_body && !s[..lt].trim().is_empty() {
                    in_body = true;
                    d.open_body(&mut open, Vec::new());
                }
                d.add(*open.last().unwrap_or(&0), Kind::Text(unescape(&s[..lt])));
                s = &s[lt..];
                continue;
            }
            if let Some(r) = s.strip_prefix("<!--") {
                s = r.find("-->").map_or("", |i| &r[i + 3..]);
                continue;
            }
            if s.starts_with("<!") || s.starts_with("<?") {
                s = s.find('>').map_or("", |i| &s[i + 1..]);
                continue;
            }
            let Some(t) = tag(&s[1..]) else {
                d.add(*open.last().unwrap_or(&0), Kind::Text(String::from("<")));
                s = &s[1..];
                continue;
            };
            s = t.rest;
            if t.end {
                if t.name == "form" {
                    form = NONE;
                }
                let depth = open.iter().skip(1).rev().take(SCOPE).position(|n| d.name(*n) == t.name);
                // A stray </div> in a table cell must not close the table.
                let wall = open.iter().skip(1).rev().take(SCOPE).position(|n| matches!(d.name(*n), "td" | "th" | "table"));
                let table = matches!(t.name.as_str(), "table" | "tr" | "td" | "th" | "tbody" | "thead" | "tfoot" | "body" | "html");
                if let Some(i) = depth.filter(|i| table || wall.is_none_or(|w| *i <= w)) {
                    open.truncate(open.len() - 1 - i);
                } else if t.name == "br" {
                    d.add(*open.last().unwrap_or(&0), Kind::Element(t.name, Vec::new()));
                }
                continue;
            }
            if t.name == "html" {
                if let Kind::Element(_, a) = &mut d.nodes[0].kind {
                    a.extend(t.attrs);
                }
                continue;
            }
            if t.name == "body" {
                if !in_body {
                    in_body = true;
                    d.open_body(&mut open, t.attrs);
                }
                continue;
            }
            // Many pages leave out the tag; style sheets speak of a body all the same.
            if !in_body && !matches!(t.name.as_str(), "head" | "title" | "meta" | "link" | "style" | "script" | "base" | "noscript" | "template") {
                in_body = true;
                d.open_body(&mut open, Vec::new());
            }
            // Tags that close others by themselves.
            let mut close = |stop: &[&str], what: &[&str]| {
                for (i, n) in open.iter().enumerate().skip(1).rev().take(SCOPE) {
                    let name = d.name(*n);
                    if what.contains(&name) {
                        open.truncate(i);
                        return;
                    }
                    if stop.contains(&name) {
                        return;
                    }
                }
            };
            match t.name.as_str() {
                "li" => close(&["ul", "ol", "menu", "table"], &["li"]),
                "dt" | "dd" => close(&["dl", "table"], &["dt", "dd"]),
                "tr" => close(&["table"], &["tr"]),
                "td" | "th" => close(&["table", "tr"], &["td", "th"]),
                "tbody" | "thead" | "tfoot" => close(&["table"], &["tbody", "thead", "tfoot"]),
                "option" | "optgroup" => close(&["select"], &["option"]),
                "a" => close(&["td", "th", "table"], &["a"]),
                _ => {}
            }
            if ENDS_P.contains(&t.name.as_str()) {
                close(&["td", "th", "table", "button", "li", "div", "section", "article"], &["p"]);
            }
            let parent = *open.last().unwrap_or(&0);
            let id = d.add(parent, Kind::Element(t.name.clone(), t.attrs));
            let mut raw = "";
            let is_raw = RAW.contains(&t.name.as_str()) && !t.closed;
            if is_raw {
                let e = find_end(s, &t.name).unwrap_or(s.len());
                raw = &s[..e];
                s = s[e..].find('>').map_or("", |i| &s[e + i + 1..]);
            }
            d.note(id, &t.name, raw, &mut base, &mut form);
            let drawing = t.closed && matches!(t.name.as_str(), "path" | "svg" | "g" | "circle" | "rect" | "use");
            if !is_raw && !drawing && !VOID.contains(&t.name.as_str()) {
                open.push(id);
            }
        }
        d.finish_fields();
        d
    }

    /// Keeps what a new element means for the page.
    fn note(&mut self, id: u32, name: &str, raw: &str, base: &mut String, form: &mut u32) {
        let get = |d: &Doc, a: &str| d.attr(id, a).map(String::from);
        match name {
            "title" if self.title.is_empty() => self.title = unescape(raw).split_whitespace().collect::<Vec<_>>().join(" "),
            "base" => {
                if let Some(b) = get(self, "href").and_then(|h| url::join(&self.url, &h)) {
                    *base = b;
                }
            }
            "style" if self.sheets.len() < 60 => self.sheets.push(Sheet::Here(String::from(raw))),
            "link" => {
                let rel = get(self, "rel").unwrap_or_default().to_ascii_lowercase();
                let print = self.attr(id, "media").is_some_and(|m| m.trim().eq_ignore_ascii_case("print"));
                if rel.split_whitespace().any(|r| r == "stylesheet")
                    && !rel.contains("alternate")
                    && !print
                    && self.sheets.len() < 60
                    && let Some(u) = get(self, "href").and_then(|h| url::join(base, &h))
                {
                    self.sheets.push(Sheet::At(u));
                }
            }
            "meta" if self.attr(id, "http-equiv").is_some_and(|h| h.eq_ignore_ascii_case("refresh")) => {
                let c = get(self, "content").unwrap_or_default();
                let (secs, rest) = c.split_once([';', ',']).unwrap_or((&c, ""));
                let to = rest.trim().split_once('=').filter(|(k, _)| k.trim().eq_ignore_ascii_case("url")).map(|(_, v)| v.trim().trim_matches(['"', '\'']));
                if secs.trim().split('.').next().and_then(|s| s.parse::<u32>().ok()).is_some_and(|s| s <= 5) {
                    self.refresh = to.and_then(|t| url::join(base, t));
                }
            }
            "a" | "area" => {
                if let Some(u) = get(self, "href").and_then(|h| url::join(base, &h)) {
                    self.link_of.push((id, self.links.len() as u32));
                    self.links.push(url::direct(u));
                }
            }
            "img" => {
                let set = |d: &Doc, a: &str| get(d, a).and_then(|s| s.split_whitespace().next().map(String::from));
                let real = |s: &String| !s.is_empty() && (!s.starts_with("data:") || s.starts_with("data:image/png;base64") || s.starts_with("data:image/jpeg;base64"));
                let lazy = get(self, "data-src").filter(real);
                let src = lazy.or_else(|| get(self, "src").filter(real)).or_else(|| set(self, "srcset")).or_else(|| set(self, "data-srcset"));
                let src = src.and_then(|s| if s.starts_with("data:") { Some(s) } else { url::join(base, &s) }).unwrap_or_default();
                let alt = get(self, "alt").unwrap_or_default();
                self.images.push(Image { node: id, src, alt });
            }
            "form" => {
                *form = id;
                let action = get(self, "action").unwrap_or_default();
                let full = url::join(base, &action).unwrap_or_default();
                if let Kind::Element(_, a) = &mut self.nodes[id as usize].kind {
                    a.retain(|a| a.0 != "action");
                    a.push((String::from("action"), full));
                }
            }
            "input" | "textarea" | "select" | "button" => {
                let ty = get(self, "type").unwrap_or_default().to_ascii_lowercase();
                let kind = match (name, ty.as_str()) {
                    ("textarea", _) => FieldKind::Text,
                    ("select", _) => FieldKind::Select,
                    ("button", "button" | "reset") => return,
                    ("button", _) | (_, "submit" | "image") => FieldKind::Submit,
                    (_, "button" | "reset" | "file" | "color" | "range") => return,
                    (_, "hidden") => FieldKind::Hidden,
                    (_, "checkbox") => FieldKind::Check,
                    (_, "radio") => FieldKind::Radio,
                    (_, "password") => FieldKind::Password,
                    _ => FieldKind::Text,
                };
                let mut value = get(self, "value").unwrap_or_default();
                if name == "textarea" {
                    value = unescape(raw);
                } else if value.is_empty() && matches!(kind, FieldKind::Check | FieldKind::Radio) && self.attr(id, "value").is_none() {
                    value = String::from("on");
                }
                let hint = get(self, "placeholder").or_else(|| get(self, "aria-label")).or_else(|| get(self, "title")).unwrap_or_default();
                let size = get(self, if name == "textarea" { "cols" } else { "size" }).and_then(|s| s.trim().parse().ok()).unwrap_or(22);
                self.fields.push(Field { node: id, form: *form, kind, name: get(self, "name").unwrap_or_default(), value, hint, checked: self.attr(id, "checked").is_some(), options: Vec::new(), size });
            }
            _ => {}
        }
    }

    /// What lists offer and buttons say is only known once the whole page is read.
    fn finish_fields(&mut self) {
        for i in 0..self.fields.len() {
            let (node, kind) = (self.fields[i].node, self.fields[i].kind);
            if kind == FieldKind::Select {
                let mut options = Vec::new();
                let mut chosen = None;
                let mut n = self.nodes[node as usize].first;
                while n != NONE && options.len() < 300 {
                    if self.name(n) == "option" {
                        let label = self.text_of(n);
                        if self.attr(n, "selected").is_some() {
                            chosen = Some(options.len());
                        }
                        options.push((self.attr(n, "value").map_or_else(|| label.clone(), String::from), label));
                    }
                    let first = self.nodes[n as usize].first;
                    n = if first != NONE { first } else { self.after(n, node) };
                }
                self.fields[i].value = options.get(chosen.unwrap_or(0)).map(|o: &(String, String)| o.0.clone()).unwrap_or_default();
                self.fields[i].options = options;
            } else if kind == FieldKind::Submit {
                let label = if self.name(node) == "button" { self.text_of(node) } else { self.fields[i].value.clone() };
                let label = [label, self.fields[i].hint.clone(), String::from("Send")].into_iter().find(|l| !l.is_empty());
                self.fields[i].hint = label.unwrap_or_default();
            }
        }
    }

    /// The link a node is.
    pub fn link(&self, node: u32) -> Option<u32> {
        self.link_of.binary_search_by_key(&node, |l| l.0).ok().map(|i| self.link_of[i].1)
    }

    /// Where sending the form of field `by` leads. `values` are what the fields hold now (text, ticked).
    pub fn submit(&self, by: usize, values: &dyn Fn(usize) -> (String, bool)) -> Result<String, &'static str> {
        let form = self.fields.get(by).map_or(NONE, |f| f.form);
        if form == NONE {
            return Err("This field belongs to a script, and Vexa for Nova does not run scripts.");
        }
        if self.attr(form, "method").is_some_and(|m| m.trim().eq_ignore_ascii_case("post")) {
            return Err("This form sends data in a way (POST) that Vexa for Nova cannot do yet.");
        }
        if self.fields.iter().any(|f| f.form == form && f.kind == FieldKind::Password) {
            return Err("Vexa for Nova does not send passwords: this form would put yours into the address.");
        }
        let action = self.attr(form, "action").unwrap_or("");
        if action.is_empty() {
            return Err("This form does not lead to a web page.");
        }
        let mut q = String::new();
        for (i, f) in self.fields.iter().enumerate().filter(|(_, f)| f.form == form && !f.name.is_empty()) {
            let (value, ticked) = values(i);
            let send = match f.kind {
                FieldKind::Submit => i == by,
                FieldKind::Check | FieldKind::Radio => ticked,
                _ => true,
            };
            if send {
                q.push_str(if q.is_empty() { "" } else { "&" });
                q.push_str(&alloc::format!("{}={}", url::encode(&f.name), url::encode(&value)));
            }
        }
        Ok(alloc::format!("{}?{q}", url::page(action).split('?').next().unwrap_or("")))
    }
}
