//! The part of CSS that decides what is there and what it looks like: colours, sizes, weights, alignment,
//! hiding, margins, borders, and rows of boxes (flex and grid). No positioning, floats, or animation.

use crate::html::{Doc, NONE};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use nova_gfx::{Color, mix, rgb};

/// Limits on what a page may bring along.
const MAX_RULES: usize = 12_000;
const MAX_DECLS: usize = 60_000;
/// How far up a selector looks for an ancestor.
const UP: usize = 128;

/// A length in thousandths of its unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Len {
    Px(i32),
    Em(i32),
    Rem(i32),
    Pct(i32),
    Vw(i32),
    Vh(i32),
    Auto,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Display {
    None,
    Inline,
    Block,
    ListItem,
    Table,
    Row,
    Cell,
    /// Boxes side by side, if they fit.
    Flex,
    Grid,
    /// Its children count as if it were not there.
    Contents,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Justify {
    Start,
    Center,
    End,
    Between,
}

/// The four sides, in CSS's order.
pub const TOP: usize = 0;
pub const RIGHT: usize = 1;
pub const BOTTOM: usize = 2;
pub const LEFT: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Prop {
    Display(Display),
    Hidden(bool),
    Color(Color),
    Background(Option<Color>),
    Align(Align),
    Bold(bool),
    Size(Len),
    Underline(bool),
    Strike(bool),
    Pre(bool),
    Mono(bool),
    Upper(bool),
    Width(Len),
    MaxWidth(Len),
    Margin(usize, Len),
    Padding(usize, Len),
    Border(usize, Option<Color>),
    Round(bool),
    Bullets(bool),
    Justify(Justify),
    Column(bool),
    Wrap(bool),
    Grow(bool),
    Gap(Len),
    /// How many columns (0: as many as fit), and the widths in px of the first and last if they are fixed.
    Columns(u8, i16, i16),
    Middle(bool),
    Clip(bool),
    TinyHeight(bool),
}

/// What an attribute has to be: present, equal, one of the words, containing, starting or ending with.
#[derive(Clone, Debug, PartialEq, Eq)]
struct AttrTest {
    name: String,
    op: u8,
    value: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Compound {
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
    attrs: Vec<AttrTest>,
    root: bool,
}

/// From the right end leftwards: the part itself, then (is it the direct parent?, part).
struct Selector {
    this: Compound,
    up: Vec<(bool, Compound)>,
    weight: u32,
}

struct Rule {
    selector: Selector,
    /// Page widths (in px) it applies to.
    from: i32,
    to: i32,
    decls: (u32, u32),
}

#[derive(Default)]
pub struct Css {
    rules: Vec<Rule>,
    /// (what, does it override later ones?)
    decls: Vec<(Prop, bool)>,
    /// Rules by the last part's id, class or tag, so that each element only looks at a few.
    by_id: BTreeMap<String, Vec<u32>>,
    by_class: BTreeMap<String, Vec<u32>>,
    by_tag: BTreeMap<String, Vec<u32>>,
    rest: Vec<u32>,
    vars: BTreeMap<String, String>,
}

fn strip_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("/*") {
        out.push_str(&rest[..i]);
        rest = rest[i + 2..].find("*/").map_or("", |e| &rest[i + 2 + e + 2..]);
    }
    out.push_str(rest);
    out
}

/// Splits at the first `end` that is not inside brackets, quotes or a block.
fn cut<'a>(s: &'a str, end: &[u8]) -> (&'a str, Option<u8>, &'a str) {
    let b = s.as_bytes();
    let (mut depth, mut quote, mut i) = (0i32, 0u8, 0);
    while i < b.len() {
        let c = b[i];
        if quote != 0 {
            if c == b'\\' {
                i += 1;
            } else if c == quote || c == b'\n' {
                quote = 0;
            }
        } else if depth <= 0 && end.contains(&c) {
            return (&s[..i], Some(c), &s[i + 1..]);
        } else {
            match c {
                b'"' | b'\'' => quote = c,
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b'\\' => i += 1,
                _ => {}
            }
        }
        i += 1;
    }
    (s, None, "")
}

/// The pieces between commas that are not inside brackets.
fn commas(s: &str) -> impl Iterator<Item = &str> {
    let mut rest = Some(s);
    core::iter::from_fn(move || {
        let (a, end, r) = cut(rest?, b",");
        rest = end.map(|_| r);
        Some(a.trim())
    })
}

/// Pieces between spaces that are not inside brackets.
fn words(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = s.trim();
    while !rest.is_empty() && out.len() < 32 {
        let (a, _, r) = cut(rest, b" \t\n\r");
        if !a.is_empty() {
            out.push(a);
        }
        rest = r.trim_start();
    }
    out
}

/// A decimal number in thousandths, and what follows it.
fn number(s: &str) -> Option<(i32, &str)> {
    let t = s.strip_prefix('-');
    let (neg, t) = (t.is_some(), t.unwrap_or(s.strip_prefix('+').unwrap_or(s)));
    let whole = t.bytes().take_while(u8::is_ascii_digit).count();
    let mut n = if whole > 0 { t[..whole.min(6)].parse::<i64>().ok()? * 1000 } else { 0 };
    let mut rest = &t[whole..];
    let mut any = whole > 0;
    if let Some(f) = rest.strip_prefix('.') {
        let digits = f.bytes().take_while(u8::is_ascii_digit).count();
        let mut scale = 100;
        for b in f.bytes().take(digits.min(3)) {
            n += (b - b'0') as i64 * scale;
            scale /= 10;
        }
        any |= digits > 0;
        rest = &f[digits..];
    }
    any.then_some((if neg { -n } else { n } as i32, rest))
}

pub fn length(s: &str) -> Option<Len> {
    let s = s.trim();
    if s == "auto" {
        return Some(Len::Auto);
    }
    // calc(), min(), clamp(...) and friends: the first plain length in it is close enough.
    if let Some(i) = s.find('(').filter(|_| s.starts_with(['c', 'm'])) {
        return s[i + 1..].split([',', ' ', ')', '(']).find_map(|p| length(p).filter(|l| *l != Len::Auto));
    }
    let (n, unit) = number(s)?;
    Some(match unit.trim() {
        "px" => Len::Px(n),
        "" if n == 0 => Len::Px(0),
        "em" => Len::Em(n),
        "ex" | "ch" => Len::Em(n / 2),
        "rem" => Len::Rem(n),
        "%" => Len::Pct(n),
        "vw" | "vmin" | "dvw" | "svw" => Len::Vw(n),
        "vh" | "vmax" | "dvh" | "svh" => Len::Vh(n),
        "pt" => Len::Px(n / 3 * 4),
        "cm" => Len::Px(n * 38),
        "in" => Len::Px(n * 96),
        _ => return None,
    })
}

const NAMED: [(&str, u32); 76] = [
    ("black", 0), ("white", 0xFFFFFF), ("red", 0xFF0000), ("green", 0x008000), ("blue", 0x0000FF), ("yellow", 0xFFFF00), ("orange", 0xFFA500), ("purple", 0x800080),
    ("gray", 0x808080), ("grey", 0x808080), ("silver", 0xC0C0C0), ("maroon", 0x800000), ("navy", 0x000080), ("teal", 0x008080), ("olive", 0x808000), ("lime", 0x00FF00),
    ("aqua", 0x00FFFF), ("cyan", 0x00FFFF), ("fuchsia", 0xFF00FF), ("magenta", 0xFF00FF), ("pink", 0xFFC0CB), ("brown", 0xA52A2A), ("gold", 0xFFD700), ("beige", 0xF5F5DC),
    ("ivory", 0xFFFFF0), ("tan", 0xD2B48C), ("khaki", 0xF0E68C), ("coral", 0xFF7F50), ("salmon", 0xFA8072), ("tomato", 0xFF6347), ("crimson", 0xDC143C), ("indigo", 0x4B0082),
    ("violet", 0xEE82EE), ("lavender", 0xE6E6FA), ("plum", 0xDDA0DD), ("orchid", 0xDA70D6), ("turquoise", 0x40E0D0), ("skyblue", 0x87CEEB), ("steelblue", 0x4682B4),
    ("royalblue", 0x4169E1), ("dodgerblue", 0x1E90FF), ("slateblue", 0x6A5ACD), ("rebeccapurple", 0x663399), ("darkblue", 0x00008B), ("darkred", 0x8B0000),
    ("darkgreen", 0x006400), ("darkorange", 0xFF8C00), ("darkgray", 0xA9A9A9), ("darkgrey", 0xA9A9A9), ("dimgray", 0x696969), ("dimgrey", 0x696969), ("lightgray", 0xD3D3D3),
    ("lightgrey", 0xD3D3D3), ("lightblue", 0xADD8E6), ("lightgreen", 0x90EE90), ("lightyellow", 0xFFFFE0), ("lightpink", 0xFFB6C1), ("whitesmoke", 0xF5F5F5),
    ("gainsboro", 0xDCDCDC), ("snow", 0xFFFAFA), ("aliceblue", 0xF0F8FF), ("ghostwhite", 0xF8F8FF), ("azure", 0xF0FFFF), ("honeydew", 0xF0FFF0), ("linen", 0xFAF0E6),
    ("seagreen", 0x2E8B57), ("forestgreen", 0x228B22), ("slategray", 0x708090), ("slategrey", 0x708090), ("midnightblue", 0x191970), ("firebrick", 0xB22222),
    ("chocolate", 0xD2691E), ("sienna", 0xA0522D), ("wheat", 0xF5DEB3), ("hotpink", 0xFF69B4), ("limegreen", 0x32CD32),
];

/// A colour; `Some(None)` is a transparent one. Half-transparent colours are laid over white.
pub fn color(s: &str) -> Option<Option<Color>> {
    let s = s.trim();
    let over = |c: Color, a: i64| Some(if a < 80 { None } else { Some(mix(rgb(255, 255, 255), c, (a * 255 / 1000).clamp(0, 255) as u32)) });
    if let Some(h) = s.strip_prefix('#') {
        if !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let v = u32::from_str_radix(h, 16).ok()?;
        let wide = |n: u32| (n & 15) * 17;
        return match h.len() {
            3 => Some(Some(rgb(wide(v >> 8) as u8, wide(v >> 4) as u8, wide(v) as u8))),
            4 => over(rgb(wide(v >> 12) as u8, wide(v >> 8) as u8, wide(v >> 4) as u8), wide(v) as i64 * 1000 / 255),
            6 => Some(Some(rgb((v >> 16) as u8, (v >> 8) as u8, v as u8))),
            8 => over(rgb((v >> 24) as u8, (v >> 16) as u8, (v >> 8) as u8), (v & 255) as i64 * 1000 / 255),
            _ => None,
        };
    }
    let low = s.to_ascii_lowercase();
    if low == "transparent" {
        return Some(None);
    }
    if let Some((f, args)) = low.split_once('(') {
        let mut v: [i64; 4] = [0, 0, 0, 1000];
        let mut n = 0;
        for p in args.trim_end_matches(')').split([',', ' ', '/']).filter(|p| !p.is_empty()).take(4) {
            let (x, unit) = number(p)?;
            v[n] = match (f, n, unit) {
                ("rgb" | "rgba", 0..=2, "%") => x as i64 * 255 / 100,
                (_, 3, "%") => x as i64 / 100,
                _ => x as i64,
            };
            n += 1;
        }
        if n < 3 {
            return None;
        }
        let c = match f {
            "rgb" | "rgba" => {
                let b = |x: i64| (x / 1000).clamp(0, 255) as u8;
                rgb(b(v[0]), b(v[1]), b(v[2]))
            }
            "hsl" | "hsla" => hsl(v[0] / 1000, v[1] / 100, v[2] / 100),
            _ => return None,
        };
        return over(c, v[3]);
    }
    NAMED.iter().find(|(n, _)| *n == low).map(|(_, c)| Some(rgb((c >> 16) as u8, (c >> 8) as u8, *c as u8)))
}

/// `h` in degrees, `s` and `l` in thousandths.
fn hsl(h: i64, s: i64, l: i64) -> Color {
    let (h, s, l) = (h.rem_euclid(360), s.clamp(0, 1000), l.clamp(0, 1000));
    let a = s * l.min(1000 - l) / 1000;
    let f = |n: i64| {
        let k = (n * 1000 + h * 1000 / 30) % 12_000;
        let t = (k - 3000).min(9000 - k).clamp(-1000, 1000);
        ((l - a * t / 1000).clamp(0, 1000) * 255 / 1000) as u8
    };
    rgb(f(0), f(8), f(4))
}

/// The first colour in a value (`1px solid #ccc`, `linear-gradient(...)`, `url(x) red`).
fn any_color(s: &str) -> Option<Option<Color>> {
    for w in words(s) {
        if let Some(c) = color(w) {
            return Some(c);
        }
        if w.contains("gradient(")
            && let Some(i) = w.find('(')
        {
            let inside = &w[i + 1..w.len() - usize::from(w.ends_with(')'))];
            if let Some(c) = commas(inside).flat_map(|p| words(p)).find_map(color).flatten() {
                return Some(Some(c));
            }
        }
    }
    None
}

/// Turns one declaration into what it means here (nothing, for most of CSS).
fn declare(name: &str, value: &str, out: &mut Vec<(Prop, bool)>) {
    let mut v = value.trim();
    let strong = v.len() > 10 && v.is_char_boundary(v.len() - 10) && v[v.len() - 10..].eq_ignore_ascii_case("!important");
    if strong {
        v = v[..v.len() - 10].trim_end();
    }
    let low = v.to_ascii_lowercase();
    let mut add = |p: Prop| out.push((p, strong));
    let sides = |v: &str| -> Option<[Len; 4]> {
        let w: Vec<Len> = words(v).into_iter().map(length).collect::<Option<_>>()?;
        Some(match w[..] {
            [a] => [a; 4],
            [a, b] => [a, b, a, b],
            [a, b, c] => [a, b, c, b],
            [a, b, c, d] => [a, b, c, d],
            _ => return None,
        })
    };
    let side = |n: &str| match n {
        "top" | "block-start" => Some(TOP),
        "right" | "inline-end" => Some(RIGHT),
        "bottom" | "block-end" => Some(BOTTOM),
        "left" | "inline-start" => Some(LEFT),
        _ => None,
    };
    let border = |v: &str| -> Option<Color> {
        let none = words(v).iter().any(|w| matches!(*w, "none" | "0" | "0px" | "hidden"));
        if none { None } else { any_color(v).unwrap_or(Some(rgb(0x80, 0x80, 0x80))) }
    };
    match name {
        "display" => {
            let d = match low.as_str() {
                "none" => Display::None,
                "inline" | "inline-block" | "inline-flex" | "inline-grid" => Display::Inline,
                "block" | "flow-root" => Display::Block,
                "list-item" => Display::ListItem,
                "table" | "inline-table" => Display::Table,
                "table-row" => Display::Row,
                "table-cell" => Display::Cell,
                "flex" | "-webkit-flex" | "-webkit-box" => Display::Flex,
                "grid" => Display::Grid,
                "contents" => Display::Contents,
                _ => return,
            };
            add(Prop::Display(d));
        }
        "visibility" => add(Prop::Hidden(low == "hidden" || low == "collapse")),
        "color" => {
            if let Some(Some(c)) = color(v) {
                add(Prop::Color(c));
            }
        }
        "background" | "background-color" => {
            if low == "none" || low == "inherit" {
                add(Prop::Background(None));
            } else if let Some(c) = any_color(v) {
                add(Prop::Background(c));
            }
        }
        "background-image" if low.contains("gradient(") => {
            if let Some(Some(c)) = any_color(v) {
                add(Prop::Background(Some(c)));
            }
        }
        "text-align" => match low.as_str() {
            "center" | "-webkit-center" => add(Prop::Align(Align::Center)),
            "right" | "end" => add(Prop::Align(Align::Right)),
            "left" | "start" | "justify" => add(Prop::Align(Align::Left)),
            _ => {}
        },
        "font-weight" => match low.as_str() {
            "bold" | "bolder" => add(Prop::Bold(true)),
            "normal" | "lighter" => add(Prop::Bold(false)),
            n => {
                if let Some((n, "")) = number(n) {
                    add(Prop::Bold(n >= 550_000));
                }
            }
        },
        "font-size" => {
            if let Some(l) = font_size(&low) {
                add(Prop::Size(l));
            }
        }
        "font" => {
            let w = words(&low);
            add(Prop::Bold(w.iter().any(|w| matches!(*w, "bold" | "600" | "700" | "800" | "900"))));
            if let Some(l) = w.iter().find_map(|w| font_size(w.split('/').next().unwrap_or("")).filter(|l| *l != Len::Px(0))) {
                add(Prop::Size(l));
            }
            add(Prop::Mono(low.contains("monospace")));
        }
        "font-family" => add(Prop::Mono(low.contains("mono") || low.contains("courier") || low.contains("consolas"))),
        "text-decoration" | "text-decoration-line" => {
            add(Prop::Underline(low.contains("underline")));
            add(Prop::Strike(low.contains("line-through")));
        }
        "text-transform" => add(Prop::Upper(low == "uppercase")),
        "white-space" => add(Prop::Pre(low.starts_with("pre") && low != "pre-line")),
        "width" => {
            if let Some(l) = length(&low) {
                add(Prop::Width(l));
            }
        }
        "max-width" => add(Prop::MaxWidth(length(&low).unwrap_or(Len::Auto))),
        "height" | "max-height" => {
            if let Some(l) = length(&low) {
                add(Prop::TinyHeight(matches!(l, Len::Px(..=1000))));
            }
        }
        "overflow" | "overflow-y" | "overflow-x" => add(Prop::Clip(low.contains("hidden") || low.contains("clip"))),
        "text-indent" | "left" | "top" => {
            // The usual ways of putting text outside the page so that only screen readers find it.
            if let Some(Len::Px(..=-900_000) | Len::Em(..=-90_000)) = length(&low) {
                add(Prop::Hidden(true));
            }
        }
        "margin" | "padding" => {
            if let Some(all) = sides(&low) {
                for (i, l) in all.into_iter().enumerate() {
                    add(if name == "margin" { Prop::Margin(i, l) } else { Prop::Padding(i, l) });
                }
            }
        }
        "margin-inline" | "margin-block" | "padding-inline" | "padding-block" => {
            if let Some(s) = sides(&low) {
                let (a, b) = if name.ends_with("inline") { (LEFT, RIGHT) } else { (TOP, BOTTOM) };
                for (i, l) in [(a, s[0]), (b, s[1])] {
                    add(if name.starts_with("margin") { Prop::Margin(i, l) } else { Prop::Padding(i, l) });
                }
            }
        }
        "border" => {
            let c = border(&low);
            for i in 0..4 {
                add(Prop::Border(i, c));
            }
        }
        "border-radius" => add(Prop::Round(!low.starts_with('0'))),
        "list-style" | "list-style-type" => add(Prop::Bullets(!low.contains("none"))),
        "justify-content" => add(Prop::Justify(match low.as_str() {
            "center" | "space-around" | "space-evenly" => Justify::Center,
            "flex-end" | "end" | "right" => Justify::End,
            "space-between" => Justify::Between,
            _ => Justify::Start,
        })),
        "flex-direction" => add(Prop::Column(low.starts_with("column"))),
        "flex-wrap" => add(Prop::Wrap(low.starts_with("wrap"))),
        "flex-flow" => {
            add(Prop::Column(low.contains("column")));
            add(Prop::Wrap(low.contains("wrap") && !low.contains("nowrap")));
        }
        "flex" | "flex-grow" => add(Prop::Grow(low == "auto" || number(&low).is_some_and(|(n, _)| n > 0))),
        "gap" | "grid-gap" | "column-gap" => {
            if let Some(l) = words(&low).last().and_then(|w| length(w)) {
                add(Prop::Gap(l));
            }
        }
        "grid-template-columns" => {
            let n = words(&low).iter().map(|w| w.strip_prefix("repeat(").map_or(1, |r| r.split(',').next().and_then(|n| n.trim().parse::<u32>().ok()).unwrap_or(0))).sum::<u32>();
            let w = words(&low);
            let fixed = |w: Option<&&str>| match w.and_then(|w| length(w)) {
                Some(Len::Px(n)) => (n / 1000).clamp(0, 2000) as i16,
                Some(Len::Rem(n) | Len::Em(n)) => (n / 1000 * 16).clamp(0, 2000) as i16,
                _ => 0,
            };
            if low != "none" {
                add(Prop::Columns(if low.contains("auto-fi") { 0 } else { n.min(24) as u8 }, fixed(w.first()), fixed(w.last())));
            }
        }
        "align-items" | "vertical-align" | "align-self" => add(Prop::Middle(matches!(low.as_str(), "center" | "middle"))),
        _ => {
            if let Some(s) = name.strip_prefix("margin-").and_then(side)
                && let Some(l) = length(&low)
            {
                add(Prop::Margin(s, l));
            } else if let Some(s) = name.strip_prefix("padding-").and_then(side)
                && let Some(l) = length(&low)
            {
                add(Prop::Padding(s, l));
            } else if let Some(s) = name.strip_prefix("border-").and_then(side) {
                add(Prop::Border(s, border(&low)));
            }
        }
    }
}

fn font_size(s: &str) -> Option<Len> {
    Some(match s {
        "xx-small" | "x-small" => Len::Px(11_000),
        "small" => Len::Px(13_000),
        "medium" => Len::Px(16_000),
        "large" => Len::Px(18_000),
        "x-large" => Len::Px(24_000),
        "xx-large" => Len::Px(32_000),
        "smaller" => Len::Em(830),
        "larger" => Len::Em(1200),
        s => length(s).filter(|l| *l != Len::Auto)?,
    })
}

/// Does `@media ...` hold, and for which page widths? `None`: never.
fn media(q: &str) -> Option<(i32, i32)> {
    commas(q).find_map(|q| {
        let q = q.to_ascii_lowercase();
        let (mut from, mut to) = (0, i32::MAX);
        for part in q.split(" and ") {
            let p = part.trim();
            let Some(p) = p.strip_prefix('(').map(|p| p.trim_end_matches(')')) else {
                if matches!(p, "all" | "screen" | "only screen" | "only all" | "") {
                    continue;
                }
                return None;
            };
            let px = |v: &str| match length(v)? {
                Len::Px(n) => Some(n / 1000),
                Len::Em(n) | Len::Rem(n) => Some(n * 16 / 1000),
                _ => None,
            };
            match p.split_once(':').map(|(a, b)| (a.trim(), b.trim())) {
                Some(("min-width", v)) => from = from.max(px(v)?),
                Some(("max-width", v)) => to = to.min(px(v)?),
                Some(("prefers-color-scheme", "light") | ("hover", "hover") | ("pointer", "fine") | ("prefers-reduced-motion", "reduce")) => {}
                None if p.starts_with("width") => {
                    let v = p.trim_start_matches("width").trim();
                    if let Some(v) = v.strip_prefix(">=").or_else(|| v.strip_prefix('>')) {
                        from = from.max(px(v.trim())?);
                    } else if let Some(v) = v.strip_prefix("<=").or_else(|| v.strip_prefix('<')) {
                        to = to.min(px(v.trim())?);
                    }
                }
                _ => return None,
            }
        }
        Some((from, to))
    })
}

fn is_name(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'-' || c == b'_' || c >= 0x80 || c == b'\\'
}

/// One part of a selector between spaces, such as `a.button[href]`. `None` if it needs something unknown.
fn compound(s: &str) -> Option<Compound> {
    let mut c = Compound::default();
    let mut rest = s;
    let take = |s: &str| s.bytes().take_while(|b| is_name(*b)).count();
    while let Some(b) = rest.bytes().next() {
        match b {
            b'*' => rest = &rest[1..],
            b'.' | b'#' => {
                let n = take(&rest[1..]);
                let name = rest[1..1 + n].replace('\\', "");
                if n == 0 {
                    return None;
                }
                if b == b'.' { c.classes.push(name) } else { c.id = Some(name) }
                rest = &rest[1 + n..];
                // `.sm\:hidden`: the escaped sign belongs to the name.
                while rest.starts_with([':', '/', '.', '%', '[', ']']) && s[..s.len() - rest.len()].ends_with('\\') {
                    let n = 1 + take(&rest[1..]);
                    let more = rest[..n].replace('\\', "");
                    if b == b'.' && let Some(l) = c.classes.last_mut() {
                        l.push_str(&more);
                    }
                    rest = &rest[n..];
                }
            }
            b'[' => {
                let (inside, _, r) = cut(&rest[1..], b"]");
                rest = r;
                let n = take(inside);
                let name = inside[..n].to_ascii_lowercase();
                let t = inside[n..].trim();
                let (op, v) = match t.split_once('=') {
                    Some((o, v)) => (o.trim().bytes().next().unwrap_or(b'='), v),
                    None => (0, ""),
                };
                let v = v.trim().trim_end_matches(" i").trim_matches(['"', '\'']);
                c.attrs.push(AttrTest { name, op, value: String::from(v) });
            }
            b':' => {
                let n = take(&rest[1..]);
                match &rest[1..1 + n] {
                    "root" => c.root = true,
                    "link" | "any-link" => {}
                    _ => return None,
                }
                rest = &rest[1 + n..];
            }
            b if is_name(b) => {
                let n = take(rest);
                c.tag = Some(rest[..n].to_ascii_lowercase());
                rest = &rest[n..];
            }
            _ => return None,
        }
    }
    Some(c)
}

fn selector(s: &str) -> Option<Selector> {
    if s.len() > 400 {
        return None;
    }
    // `a>b` as `a > b`, but not inside brackets.
    let mut parts: Vec<(bool, Compound)> = Vec::new();
    let mut direct = false;
    let mut rest = s.trim();
    while !rest.is_empty() {
        let (a, end, r) = cut(rest, b" >+~\t\n\r");
        if !a.is_empty() {
            parts.push((direct, compound(a)?));
            direct = false;
        }
        match end {
            Some(b'>') => direct = true,
            Some(b'+' | b'~') => return None,
            _ => {}
        }
        rest = r;
    }
    if parts.len() > 12 {
        return None;
    }
    let weight = parts.iter().map(|(_, c)| c.id.iter().count() as u32 * 10_000 + (c.classes.len() + c.attrs.len() + usize::from(c.root)) as u32 * 100 + c.tag.iter().count() as u32).sum();
    let (mut direct, this) = parts.pop()?;
    let mut up = Vec::new();
    while let Some((d, c)) = parts.pop() {
        up.push((direct, c));
        direct = d;
    }
    Some(Selector { this, up, weight })
}

impl Css {
    /// Reads style sheets, the first one first.
    pub fn new<'a>(sheets: impl Iterator<Item = &'a str>) -> Css {
        let mut css = Css::default();
        let sheets: Vec<String> = sheets.map(strip_comments).collect();
        // Variables first: they are used before and after where they are set.
        for s in &sheets {
            css.walk(s, true);
        }
        for s in &sheets {
            css.walk(s, false);
        }
        css
    }

    fn walk(&mut self, sheet: &str, vars: bool) {
        // Blocks that hold rules: what is left to read of each, and the page widths it is for.
        let mut open: Vec<(&str, i32, i32)> = alloc::vec![(sheet, 0, i32::MAX)];
        while let Some((s, from, to)) = open.pop() {
            let s = s.trim_start_matches(|c: char| c.is_whitespace() || c == '}');
            if s.is_empty() || self.rules.len() >= MAX_RULES || self.decls.len() >= MAX_DECLS {
                continue;
            }
            let (head, end, rest) = cut(s, b"{;");
            if end != Some(b'{') {
                open.push((rest, from, to));
                continue;
            }
            let (body, _, rest) = cut(rest, b"}");
            open.push((rest, from, to));
            let head = head.trim();
            if let Some(at) = head.strip_prefix('@') {
                let (name, q) = at.split_once([' ', '(']).unwrap_or((at, ""));
                let inner = match name {
                    "media" => media(at["media".len()..].trim()),
                    "supports" | "layer" => Some((0, i32::MAX)),
                    "container" if q.is_empty() => Some((0, i32::MAX)),
                    _ => None,
                };
                if let Some((a, b)) = inner.filter(|_| open.len() < 16) {
                    open.push((body, from.max(a), to.min(b)));
                }
                continue;
            }
            if vars {
                // Themes for the dark hang on classes and attributes: only what always holds counts.
                if commas(head).any(|h| matches!(h, ":root" | "html" | "body" | ":host" | "*")) && from <= 1000 && to >= 1000 {
                    self.read_vars(body);
                }
                continue;
            }
            let first = self.decls.len() as u32;
            let mut all = Vec::new();
            self.read_decls(body, &mut all);
            self.decls.append(&mut all);
            let decls = (first, self.decls.len() as u32);
            if decls.0 == decls.1 {
                continue;
            }
            for sel in commas(head).filter_map(selector) {
                let id = self.rules.len() as u32;
                let t = &sel.this;
                let list = if let Some(i) = &t.id {
                    self.by_id.entry(i.clone()).or_default()
                } else if let Some(c) = t.classes.first() {
                    self.by_class.entry(c.clone()).or_default()
                } else if let Some(g) = &t.tag {
                    self.by_tag.entry(g.clone()).or_default()
                } else {
                    &mut self.rest
                };
                list.push(id);
                self.rules.push(Rule { selector: sel, from, to, decls });
            }
        }
    }

    fn read_vars(&mut self, body: &str) {
        let mut rest = body;
        while !rest.is_empty() && self.vars.len() < 4000 {
            let (d, _, r) = cut(rest, b";");
            rest = r;
            if let Some((n, v)) = d.split_once(':').map(|(n, v)| (n.trim(), v.trim())).filter(|(n, v)| n.starts_with("--") && v.len() < 300) {
                self.vars.insert(String::from(n), String::from(v));
            }
        }
    }

    /// `var(--name, otherwise)` replaced by what it stands for.
    fn fill_in(&self, v: &str) -> Option<String> {
        let mut v = String::from(v);
        for _ in 0..12 {
            let Some(i) = v.rfind("var(") else { return Some(v) };
            let (inside, _, rest) = cut(&v[i + 4..], b")");
            let (name, other) = inside.split_once(',').map_or((inside, None), |(n, o)| (n, Some(o)));
            let value = self.vars.get(name.trim()).map(String::as_str).or(other)?;
            v = alloc::format!("{}{}{rest}", &v[..i], value.trim());
            if v.len() > 2000 {
                return None;
            }
        }
        None
    }

    fn read_decls(&self, body: &str, out: &mut Vec<(Prop, bool)>) {
        let mut rest = body;
        while !rest.is_empty() && out.len() < 400 {
            let (d, _, r) = cut(rest, b";");
            rest = r;
            let Some((n, v)) = d.split_once(':') else { continue };
            let n = n.trim().to_ascii_lowercase();
            if n.starts_with("--") || n.contains('{') {
                continue;
            }
            if v.contains("var(") {
                if let Some(v) = self.fill_in(v) {
                    declare(&n, &v, out);
                }
            } else {
                declare(&n, v, out);
            }
        }
    }

    /// What a `style="..."` attribute says.
    pub fn inline(&self, style: &str) -> Vec<(Prop, bool)> {
        let mut out = Vec::new();
        self.read_decls(style, &mut out);
        out
    }

    /// Everything the style sheets say about `node`, the strongest last. `width`: the page's, in CSS pixels.
    pub fn matching(&self, d: &Doc, node: u32, width: i32, out: &mut Vec<(Prop, bool)>) {
        let mut hits: Vec<(u32, u32)> = Vec::new();
        let mut look = |list: Option<&Vec<u32>>| {
            for &r in list.into_iter().flatten() {
                let rule = &self.rules[r as usize];
                if (rule.from..=rule.to).contains(&width) && fits(d, node, &rule.selector) {
                    hits.push((rule.selector.weight, r));
                }
            }
        };
        look(Some(&self.rest));
        look(self.by_tag.get(d.name(node)));
        for c in d.attr(node, "class").unwrap_or("").split_whitespace() {
            look(self.by_class.get(c));
        }
        if let Some(i) = d.attr(node, "id") {
            look(self.by_id.get(i));
        }
        hits.sort_unstable();
        for (_, r) in hits {
            let (a, b) = self.rules[r as usize].decls;
            out.extend_from_slice(&self.decls[a as usize..b as usize]);
        }
    }
}

fn is(d: &Doc, n: u32, c: &Compound) -> bool {
    if c.root && n != 0 || c.tag.as_deref().is_some_and(|t| t != d.name(n)) || c.id.as_deref().is_some_and(|i| d.attr(n, "id") != Some(i)) {
        return false;
    }
    if !c.classes.is_empty() {
        let has = d.attr(n, "class").unwrap_or("");
        if !c.classes.iter().all(|c| has.split_whitespace().any(|h| h == c)) {
            return false;
        }
    }
    c.attrs.iter().all(|a| {
        d.attr(n, &a.name).is_some_and(|v| match a.op {
            0 => true,
            b'~' => v.split_whitespace().any(|w| w == a.value),
            b'^' => v.starts_with(&a.value),
            b'$' => v.ends_with(&a.value),
            b'*' => v.contains(&a.value),
            b'|' => v == a.value || v.strip_prefix(&a.value).is_some_and(|r| r.starts_with('-')),
            _ => v == a.value,
        })
    })
}

fn fits(d: &Doc, node: u32, s: &Selector) -> bool {
    if !is(d, node, &s.this) {
        return false;
    }
    let mut n = node;
    for (direct, c) in &s.up {
        let mut left = if *direct { 1 } else { UP };
        loop {
            n = d.nodes[n as usize].parent;
            if n == NONE || left == 0 {
                return false;
            }
            left -= 1;
            if is(d, n, c) {
                break;
            }
        }
    }
    true
}
