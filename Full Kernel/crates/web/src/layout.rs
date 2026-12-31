//! Where everything on a page goes: from the tree and its styles to a list of texts, boxes, pictures and
//! fields with their places. Blocks stack, text flows into lines, tables and rows of boxes stand side by side.
//!
//! Three passes over the page, all without recursion: styles (parents come before their children in the
//! list of nodes), the narrowest and widest each node can be (children first), and then placing them.

use crate::css::{Align, BOTTOM, Css, Display, Justify, LEFT, Len, Prop, RIGHT, TOP};
use crate::html::{Doc, FieldKind, Kind, NONE};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use nova_gfx::{Color, Face, Rect, label_ascent, label_height, label_units, rgb};

/// A page stops growing here.
const MAX_ITEMS: usize = 80_000;
const MAX_HEIGHT: i32 = 4_000_000;
/// The height that `vh` lengths are parts of.
const VIEW_H: i32 = 800;

pub const INK: Color = rgb(0x1B, 0x1D, 0x26);
pub const PAPER: Color = rgb(0xFF, 0xFF, 0xFF);
const LINK: Color = rgb(0x5B, 0x34, 0xD6);
const FAINT: Color = rgb(0x62, 0x66, 0x78);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum What {
    Text { face: Face, color: Color, text: String, under: bool, strike: bool },
    Box { fill: Option<Color>, edge: [Option<Color>; 4], round: bool },
    /// An index into [`Doc::images`].
    Image(usize),
    /// An index into [`Doc::fields`].
    Field(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub r: Rect,
    pub what: What,
    /// An index into [`Doc::links`], or [`NONE`].
    pub link: u32,
}

#[derive(Default)]
pub struct Layout {
    pub width: i32,
    pub height: i32,
    pub background: Color,
    pub items: Vec<Item>,
    /// Where named places of the page are: (element, y).
    pub marks: Vec<(u32, i32)>,
}

#[derive(Clone)]
struct Style {
    // Inherited.
    color: Color,
    /// The background this stands on, as far as it is known.
    on: Color,
    align: Align,
    bold: bool,
    /// Thousandths of a CSS pixel.
    size: i32,
    under: bool,
    strike: bool,
    pre: bool,
    mono: bool,
    upper: bool,
    bullets: bool,
    hidden: bool,
    link: u32,
    /// Padding of table cells, in px.
    cell_pad: i32,
    // Its own.
    display: Display,
    fill: Option<Color>,
    width: Len,
    max_width: Len,
    margin: [Len; 4],
    padding: [Len; 4],
    border: [Option<Color>; 4],
    round: bool,
    justify: Justify,
    column: bool,
    wrap: bool,
    grow: bool,
    gap: Len,
    columns: Option<(u8, i16, i16)>,
    middle: bool,
    clip: bool,
    tiny: bool,
}

const ZERO: Len = Len::Px(0);

const ROOT: Style = Style {
    color: INK,
    on: PAPER,
    align: Align::Left,
    bold: false,
    size: 16_000,
    under: false,
    strike: false,
    pre: false,
    mono: false,
    upper: false,
    bullets: true,
    hidden: false,
    link: NONE,
    cell_pad: 3,
    display: Display::Inline,
    fill: None,
    width: Len::Auto,
    max_width: Len::Auto,
    margin: [ZERO; 4],
    padding: [ZERO; 4],
    border: [None; 4],
    round: false,
    justify: Justify::Start,
    column: false,
    wrap: false,
    grow: false,
    gap: ZERO,
    columns: None,
    middle: false,
    clip: false,
    tiny: false,
};

impl Style {
    /// What a child starts with.
    fn child(&self) -> Style {
        Style {
            color: self.color,
            on: self.on,
            align: self.align,
            bold: self.bold,
            size: self.size,
            under: self.under,
            strike: self.strike,
            pre: self.pre,
            mono: self.mono,
            upper: self.upper,
            bullets: self.bullets,
            hidden: self.hidden,
            link: self.link,
            cell_pad: self.cell_pad,
            ..ROOT
        }
    }

    fn face(&self) -> Face {
        let px = self.size / 1000;
        match (self.mono, px) {
            (true, ..19) => Face::Mono,
            (_, 28..) => Face::Big,
            (_, 19..) => Face::Title,
            _ if self.bold => Face::Strong,
            (_, ..15) => Face::Small,
            _ => Face::Body,
        }
    }

    fn apply(&mut self, p: Prop) {
        match p {
            Prop::Display(d) => self.display = d,
            Prop::Hidden(h) => self.hidden = h,
            Prop::Color(c) => self.color = c,
            Prop::Background(c) => self.fill = c,
            Prop::Align(a) => self.align = a,
            Prop::Bold(b) => self.bold = b,
            // Sizes are worked out by the caller, who knows the parent's.
            Prop::Size(_) => {}
            Prop::Underline(b) => self.under = b,
            Prop::Strike(b) => self.strike = b,
            Prop::Pre(b) => self.pre = b,
            Prop::Mono(b) => self.mono = b,
            Prop::Upper(b) => self.upper = b,
            Prop::Width(l) => self.width = l,
            Prop::MaxWidth(l) => self.max_width = l,
            Prop::Margin(i, l) => self.margin[i] = l,
            Prop::Padding(i, l) => self.padding[i] = l,
            Prop::Border(i, c) => self.border[i] = c,
            Prop::Round(b) => self.round = b,
            Prop::Bullets(b) => self.bullets = b,
            Prop::Justify(j) => self.justify = j,
            Prop::Column(b) => self.column = b,
            Prop::Wrap(b) => self.wrap = b,
            Prop::Grow(b) => self.grow = b,
            Prop::Gap(l) => self.gap = l,
            Prop::Columns(n, a, b) => self.columns = Some((n, a, b)),
            Prop::Middle(b) => self.middle = b,
            Prop::Clip(b) => self.clip = b,
            Prop::TinyHeight(b) => self.tiny = b,
        }
    }

    /// Lengths that depend on the text size become pixels.
    fn settle(&mut self) {
        let em = self.size as i64;
        let fix = |l: &mut Len| {
            if let Len::Em(n) = *l {
                *l = Len::Px((n as i64 * em / 1000).clamp(-9_000_000, 9_000_000) as i32);
            }
        };
        fix(&mut self.width);
        fix(&mut self.max_width);
        fix(&mut self.gap);
        self.margin.iter_mut().for_each(fix);
        self.padding.iter_mut().for_each(fix);
    }
}

fn px(n: i32) -> Len {
    Len::Px(n * 1000)
}

/// The old way of giving sizes: `width="50%"`, `width="120"`.
fn old_length(s: &str) -> Option<Len> {
    let s = s.trim();
    let n: i32 = s.trim_end_matches(['%', 'p', 'x']).trim().parse().ok().filter(|n| (0..=9000).contains(n))?;
    Some(if s.ends_with('%') { Len::Pct(n * 1000) } else { px(n) })
}

/// What an element looks like before any style sheet.
fn defaults(d: &Doc, n: u32, s: &mut Style) {
    use Display::*;
    let block = |s: &mut Style, top: i32, bottom: i32| {
        s.display = Block;
        (s.margin[TOP], s.margin[BOTTOM]) = (px(top), px(bottom));
    };
    let attr = |a: &str| d.attr(n, a);
    match d.name(n) {
        "html" => {
            s.display = Block;
            if !d.children(n).any(|c| d.name(c) == "body") {
                s.padding = [px(12), px(16), px(12), px(16)];
            }
        }
        "body" => {
            s.display = Block;
            s.margin = [px(12), px(16), px(12), px(16)];
        }
        "div" | "section" | "article" | "main" | "header" | "footer" | "nav" | "aside" | "address" | "form" | "hgroup" | "details" | "summary" | "figcaption" | "dl" | "dt"
        | "search" | "legend" | "caption" | "optgroup" => s.display = Block,
        "center" => {
            s.display = Block;
            s.align = Align::Center;
        }
        "p" => block(s, 12, 12),
        "figure" => block(s, 12, 12),
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
            let (size, m) = match d.name(n) {
                "h1" => (32, 20),
                "h2" => (24, 18),
                "h3" => (19, 16),
                "h4" => (16, 14),
                _ => (14, 14),
            };
            block(s, m, m * 2 / 3);
            s.size = size * 1000;
            s.bold = true;
        }
        "ul" | "ol" | "menu" | "dir" => {
            let nested = d.name(d.nodes[n as usize].parent) == "li";
            block(s, if nested { 0 } else { 10 }, if nested { 0 } else { 10 });
            s.padding[LEFT] = px(30);
        }
        "li" => s.display = ListItem,
        "dd" => {
            s.display = Block;
            s.margin[LEFT] = px(30);
        }
        "blockquote" => {
            block(s, 12, 12);
            s.margin[LEFT] = px(12);
            s.padding[LEFT] = px(16);
            s.border[LEFT] = Some(rgb(0xC9, 0xBD, 0xF2));
        }
        "pre" | "xmp" | "listing" => {
            block(s, 12, 12);
            (s.pre, s.mono) = (true, true);
        }
        "code" | "kbd" | "samp" | "tt" | "var" => s.mono = true,
        "b" | "strong" => s.bold = true,
        "u" | "ins" => s.under = true,
        "s" | "del" | "strike" => s.strike = true,
        "small" | "sub" | "sup" => s.size = s.size * 83 / 100,
        "big" => s.size = s.size * 120 / 100,
        "mark" => {
            s.fill = Some(rgb(0xFF, 0xF1, 0x8A));
            s.color = INK;
        }
        "a" if s.link != NONE => {
            s.color = LINK;
            s.under = true;
        }
        "fieldset" => {
            block(s, 10, 10);
            s.border = [Some(rgb(0xC8, 0xCA, 0xD4)); 4];
            s.padding = [px(10); 4];
        }
        "table" => {
            s.display = Table;
            s.cell_pad = attr("cellpadding").and_then(|c| c.trim().parse().ok()).filter(|n| (0..100).contains(n)).unwrap_or(3);
            s.gap = attr("cellspacing").and_then(old_length).unwrap_or(px(2));
            if attr("border").is_some_and(|b| b.trim() != "0") {
                s.border = [Some(rgb(0xA8, 0xAA, 0xB4)); 4];
            }
            // Old pages do not hand their text size down into tables; newer ones say so themselves.
            s.align = Align::Left;
        }
        "tr" => s.display = Row,
        "tbody" | "thead" | "tfoot" => s.display = Block,
        "td" | "th" => {
            s.display = Cell;
            s.padding = [px(s.cell_pad); 4];
            s.middle = true;
            if d.name(n) == "th" {
                s.bold = true;
                s.align = Align::Center;
            }
        }
        "font" => {
            if let Some(Some(c)) = attr("color").and_then(crate::css::color) {
                s.color = c;
            }
            if let Some(z) = attr("size").and_then(|z| z.trim().parse::<i32>().ok()) {
                s.size = [10, 13, 16, 18, 24, 32, 40][(if attr("size").is_some_and(|z| z.starts_with(['+', '-'])) { z + 3 } else { z }.clamp(1, 7) - 1) as usize] * 1000;
            }
        }
        "head" | "script" | "style" | "template" | "title" | "meta" | "link" | "base" | "svg" | "iframe" | "object" | "embed" | "canvas" | "video" | "audio" | "map" | "math"
        | "datalist" | "option" | "source" | "track" | "param" | "col" | "colgroup" | "noframes" | "frameset" | "progress" | "meter" => s.display = None,
        "dialog" if attr("open").is_none() => s.display = None,
        // Its text is the value of a field, or a label that is drawn with it.
        "textarea" | "select" | "button" | "input" => {
            s.display = Inline;
            s.under = false;
        }
        _ => {}
    }
    if attr("hidden").is_some() {
        s.display = None;
    }
    if let Some(a) = attr("align") {
        match a.to_ascii_lowercase().as_str() {
            "center" | "middle" if d.name(n) != "table" => s.align = Align::Center,
            "center" => (s.margin[LEFT], s.margin[RIGHT]) = (Len::Auto, Len::Auto),
            "right" if d.name(n) != "table" && d.name(n) != "img" => s.align = Align::Right,
            _ => {}
        }
    }
    if let Some(v) = attr("valign") {
        s.middle = v.eq_ignore_ascii_case("middle");
    }
    if let Some(Some(c)) = attr("bgcolor").and_then(|c| crate::css::color(c).or_else(|| crate::css::color(&alloc::format!("#{c}")))) {
        s.fill = Some(c);
    }
    if matches!(d.name(n), "table" | "td" | "th" | "hr")
        && let Some(w) = attr("width").and_then(old_length)
    {
        s.width = w;
    }
    if d.name(n) == "body"
        && let Some(Some(c)) = attr("text").and_then(crate::css::color)
    {
        s.color = c;
    }
}

fn brightness(c: Color) -> i32 {
    ((c >> 16 & 255) * 299 + (c >> 8 & 255) * 587 + (c & 255) * 114) as i32 / 1000
}

/// The colour itself, or black or white if it could not be read on `on` (a page may rely on a background
/// picture or something else that is not drawn here).
fn readable(c: Color, on: Color) -> Color {
    if (brightness(c) - brightness(on)).abs() >= 60 {
        c
    } else if brightness(on) > 128 {
        INK
    } else {
        PAPER
    }
}

/// Characters the typeface lacks, as something it has.
fn fold(c: char, out: &mut String) {
    let s = match c {
        ' '..='~' | '\u{A1}'..='\u{FF}' if c != '\u{AD}' => {
            out.push(c);
            return;
        }
        '–' | '—' | '‘' | '’' | '‚' | '“' | '”' | '„' | '•' | '…' | '‹' | '›' | '€' | '™' | '↑' | '↓' | '−' | 'Œ' | 'œ' | 'ı' => {
            out.push(c);
            return;
        }
        '\u{A0}' => " ",
        '\u{AD}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\0'..='\u{1F}' | '\u{7F}'..='\u{9F}' | '\u{300}'..='\u{36F}' => "",
        '\u{2000}'..='\u{200A}' | '\u{202F}' | '\u{3000}' => " ",
        '\u{2010}'..='\u{2012}' => "-",
        '―' => "—",
        '‛' => "‘",
        '′' => "'",
        '″' => "\"",
        '←' | '⟵' | '◀' | '◂' => "‹",
        '→' | '⟶' | '▶' | '▸' | '►' | '➜' => "›",
        '↗' => "↑",
        '▲' | '△' | '▴' | '⬆' => "↑",
        '▼' | '▽' | '▾' | '⬇' | '⌄' => "↓",
        '■' | '●' | '◦' | '‣' | '∙' | '⋅' | '○' | '◆' => "•",
        '✓' | '✔' => "√",
        '✕' | '✖' | '✗' | '✘' => "×",
        '⋮' | '≡' | '☰' => "…",
        '≤' => "<=",
        '≥' => ">=",
        '≠' => "!=",
        '≈' | '∼' => "~",
        '∞' => "oo",
        'ﬁ' => "fi",
        'ﬂ' => "fl",
        '†' => "+",
        '№' => "No",
        'Ā' | 'Ă' | 'Ą' | 'Ǎ' => "A",
        'ā' | 'ă' | 'ą' | 'ǎ' => "a",
        'Ć' | 'Ĉ' | 'Ċ' | 'Č' => "C",
        'ć' | 'ĉ' | 'ċ' | 'č' => "c",
        'Ď' | 'Đ' => "D",
        'ď' | 'đ' => "d",
        'Ē' | 'Ĕ' | 'Ė' | 'Ę' | 'Ě' => "E",
        'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
        'Ĝ' | 'Ğ' | 'Ġ' | 'Ģ' => "G",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
        'Ĥ' | 'Ħ' => "H",
        'ĥ' | 'ħ' => "h",
        'Ĩ' | 'Ī' | 'Ĭ' | 'Į' | 'İ' => "I",
        'ĩ' | 'ī' | 'ĭ' | 'į' => "i",
        'Ĵ' => "J",
        'ĵ' => "j",
        'Ķ' => "K",
        'ķ' => "k",
        'Ĺ' | 'Ļ' | 'Ľ' | 'Ł' => "L",
        'ĺ' | 'ļ' | 'ľ' | 'ł' => "l",
        'Ń' | 'Ņ' | 'Ň' => "N",
        'ń' | 'ņ' | 'ň' => "n",
        'Ō' | 'Ŏ' | 'Ő' => "O",
        'ō' | 'ŏ' | 'ő' => "o",
        'Ŕ' | 'Ŗ' | 'Ř' => "R",
        'ŕ' | 'ŗ' | 'ř' => "r",
        'Ś' | 'Ŝ' | 'Ş' | 'Š' | 'Ș' => "S",
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => "s",
        'Ţ' | 'Ť' | 'Ț' => "T",
        'ţ' | 'ť' | 'ț' => "t",
        'Ũ' | 'Ū' | 'Ŭ' | 'Ů' | 'Ű' | 'Ų' => "U",
        'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
        'Ŵ' => "W",
        'ŵ' => "w",
        'Ŷ' | 'Ÿ' => "Y",
        'ŷ' => "y",
        'Ź' | 'Ż' | 'Ž' => "Z",
        'ź' | 'ż' | 'ž' => "z",
        // Emoji and private symbols: nothing is better than a row of question marks.
        '\u{2190}'..='\u{2BFF}' | '\u{E000}'..='\u{F8FF}' | '\u{1F000}'..='\u{1FAFF}' | '\u{E0000}'..='\u{E007F}' => "",
        _ => "?",
    };
    out.push_str(s);
}

/// A piece of a line.
enum Piece {
    Text(String, Face),
    Image(usize, i32),
    Field(usize, i32),
    /// Empty room (the sides of a coloured word).
    Gap,
}

struct Frag {
    piece: Piece,
    /// The element whose style it has.
    who: u32,
    /// 1/64 pixel.
    units: i32,
}

struct Slot {
    node: u32,
    row: usize,
    x: i32,
    w: i32,
}

/// Things standing side by side: a table, or a flex or grid box.
struct Side {
    slots: Vec<Slot>,
    next: usize,
    row_y: i32,
    gap: i32,
    /// Of this row: (first item, end, its box, bottom, in the middle).
    done: Vec<(usize, usize, Option<usize>, i32, bool)>,
}

struct Frame {
    node: u32,
    x: i32,
    w: i32,
    align: Align,
    block: bool,
    rect: Option<usize>,
    /// Bottom padding and margin of a block; right padding of a coloured word.
    pad: i32,
    margin: i32,
    side: bool,
    /// Of a list: the number of its next item.
    count: i64,
    /// Where the items of this slot start.
    slot: Option<usize>,
}

struct Flow<'a> {
    d: &'a Doc,
    st: Vec<Option<Box<Style>>>,
    /// Narrowest and widest, in pixels.
    m: Vec<(i32, i32)>,
    sizes: &'a [Option<(i32, i32)>],
    u: i32,
    view: i32,
    out: Layout,
    x: i32,
    w: i32,
    y: i32,
    /// Empty space owed before the next thing (margins overlap instead of adding up).
    margin: i32,
    align: Align,
    line: Vec<Frag>,
    used: i32,
    space: bool,
    marker: Option<(String, u32)>,
    sides: Vec<Side>,
    frames: Vec<Frame>,
}

/// Lays out a page `width` pixels wide at the desktop's size step `u`. `sizes` are the pictures' own sizes, as
/// far as they are known.
pub fn layout(d: &Doc, css: &Css, width: i32, u: i32, sizes: &[Option<(i32, i32)>]) -> Layout {
    let width = width.max(80);
    let mut f = Flow {
        d,
        st: Vec::new(),
        m: Vec::new(),
        sizes,
        u,
        view: width,
        out: Layout { width, background: PAPER, ..Layout::default() },
        x: 0,
        w: width,
        y: 0,
        margin: 0,
        align: Align::Left,
        line: Vec::new(),
        used: 0,
        space: false,
        marker: None,
        sides: Vec::new(),
        frames: Vec::new(),
    };
    f.styles(css);
    f.measure();
    f.run();
    f.out
}

impl Flow<'_> {
    fn styles(&mut self, css: &Css) {
        let d = self.d;
        let page = self.view / self.u;
        self.st.reserve(d.nodes.len());
        let mut props = Vec::new();
        for (i, node) in d.nodes.iter().enumerate() {
            let Kind::Element(..) = node.kind else {
                self.st.push(None);
                continue;
            };
            let n = i as u32;
            let parent = self.st.get(node.parent as usize).and_then(|p| p.as_deref());
            if parent.is_some_and(|p| p.display == Display::None) {
                // Everything inside is gone too.
                self.st.push(Some(Box::new(Style { display: Display::None, ..ROOT })));
                continue;
            }
            let outer = parent.map_or(16_000, |p| p.size);
            let mut s = parent.map_or(ROOT, Style::child);
            if let Some(l) = d.link(n) {
                s.link = l;
            }
            let on = s.on;
            defaults(d, n, &mut s);
            props.clear();
            css.matching(d, n, page, &mut props);
            if let Some(own) = d.attr(n, "style") {
                props.extend(css.inline(own));
            }
            for strong in [false, true] {
                for (p, _) in props.iter().filter(|p| p.1 == strong) {
                    if let Prop::Size(l) = *p {
                        let v = match l {
                            Len::Px(n) => n as i64,
                            Len::Em(k) => outer as i64 * k as i64 / 1000,
                            Len::Pct(k) => outer as i64 * k as i64 / 100_000,
                            Len::Rem(k) => k as i64 * 16,
                            Len::Vw(k) => page as i64 * k as i64 / 100,
                            _ => outer as i64,
                        };
                        s.size = v.clamp(9_000, 80_000) as i32;
                    } else {
                        s.apply(*p);
                    }
                }
            }
            s.settle();
            // One pixel, cut off: text meant for screen readers only.
            if s.clip && (s.tiny || matches!(s.width, Len::Px(..=1000))) {
                s.display = Display::None;
            }
            s.on = s.fill.unwrap_or(on);
            s.color = readable(s.color, s.on);
            if let Some(c) = s.fill.filter(|_| n == 0 || d.name(n) == "body") {
                self.out.background = c;
            }
            self.st.push(Some(Box::new(s)));
        }
    }

    fn style(&self, n: u32) -> &Style {
        self.st.get(n as usize).and_then(|s| s.as_deref()).unwrap_or(&ROOT)
    }

    /// A length in screen pixels; `of` is what percentages are parts of.
    fn len(&self, l: Len, of: i32) -> Option<i32> {
        let v = match l {
            Len::Px(n) => n as i64 * self.u as i64 / 1000,
            Len::Em(n) | Len::Rem(n) => n as i64 * 16 * self.u as i64 / 1000,
            Len::Pct(n) => of as i64 * n as i64 / 100_000,
            Len::Vw(n) => self.view as i64 * n as i64 / 100_000,
            Len::Vh(n) => VIEW_H as i64 * self.u as i64 * n as i64 / 100_000,
            Len::Auto => return None,
        };
        Some(v.clamp(-100_000, 100_000) as i32)
    }

    fn plain(&self, l: Len) -> i32 {
        self.len(l, self.w).unwrap_or(0).max(0)
    }

    /// The size of picture `i` when there is `avail` room; `None` if nothing is known about it yet.
    fn image_size(&self, i: usize, avail: i32) -> Option<(i32, i32)> {
        let img = &self.d.images[i];
        let s = self.style(img.node);
        let attr = |a: &str| self.d.attr(img.node, a).and_then(old_length).and_then(|l| if let Len::Px(n) = l { Some(n / 1000) } else { None });
        let own = self.sizes.get(i).copied().flatten();
        let shape = match (attr("width"), attr("height")) {
            (Some(w), Some(h)) if w > 0 && h > 0 => Some((w, h)),
            (Some(w), None) => own.filter(|o| o.0 > 0).map(|(ow, oh)| (w, (w as i64 * oh as i64 / ow as i64) as i32)),
            (None, Some(h)) => own.filter(|o| o.1 > 0).map(|(ow, oh)| ((h as i64 * ow as i64 / oh as i64) as i32, h)),
            _ => own,
        }?;
        let (mut w, mut h) = (shape.0.min(8000) * self.u, shape.1.min(8000) * self.u);
        let fit = |(w, h): (i32, i32), to: i32| (to, (h as i64 * to as i64 / w.max(1) as i64) as i32);
        if let Some(to) = self.len(s.width, avail).filter(|w| *w > 0) {
            (w, h) = fit((w, h), to);
        }
        let most = self.len(s.max_width, avail).filter(|w| *w > 0).unwrap_or(avail).min(avail).max(1);
        if w > most {
            (w, h) = fit((w, h), most);
        }
        Some((w.max(1), h.clamp(1, 20_000)))
    }

    fn field_size(&self, i: usize, avail: i32) -> Option<(i32, i32)> {
        let f = &self.d.fields[i];
        let u = self.u;
        let of = |s: &str| (label_units(Face::Body, u, s) >> 6) + 1;
        let (w, h) = match f.kind {
            FieldKind::Hidden => return None,
            FieldKind::Check | FieldKind::Radio => (20 * u, 20 * u),
            FieldKind::Submit => (of(&f.hint) + 28 * u, 34 * u),
            FieldKind::Select => (f.options.iter().map(|o| of(&o.1)).max().unwrap_or(0).clamp(40 * u, 320 * u) + 40 * u, 34 * u),
            _ => (self.len(self.style(f.node).width, avail).filter(|w| *w > 40 * u).unwrap_or(f.size.clamp(6, 60) * 9 * u + 20 * u), 34 * u),
        };
        Some((w.min(avail).max(20 * u), h))
    }

    fn image_at(&self, n: u32) -> Option<usize> {
        self.d.images.binary_search_by_key(&n, |i| i.node).ok()
    }

    fn field_at(&self, n: u32) -> Option<usize> {
        self.d.fields.binary_search_by_key(&n, |f| f.node).ok()
    }

    fn gone(&self, n: u32) -> bool {
        self.st[n as usize].as_deref().is_some_and(|s| s.display == Display::None || s.hidden)
    }

    fn inline(&self, n: u32) -> bool {
        self.st[n as usize].as_deref().is_none_or(|s| matches!(s.display, Display::Inline | Display::Contents))
    }

    /// The narrowest and the widest every node can sensibly be, children first.
    fn measure(&mut self) {
        let d = self.d;
        self.m = alloc::vec![(0, 0); d.nodes.len()];
        let mut word = String::new();
        for i in (0..d.nodes.len()).rev() {
            let n = i as u32;
            let node = &d.nodes[i];
            if let Kind::Text(t) = &node.kind {
                if self.gone(node.parent) {
                    continue;
                }
                let s = self.style(node.parent);
                let (face, u) = (s.face(), self.u);
                let (mut all, mut line, mut widest) = (0i64, 0i64, 0);
                let blank = label_units(face, u, " ") as i64;
                let split: fn(char) -> bool = if s.pre { |c| c == '\n' } else { char::is_whitespace };
                for w in t.split(split) {
                    word.clear();
                    w.chars().for_each(|c| fold(c, &mut word));
                    let n = label_units(face, u, &word);
                    if s.pre {
                        line = line.max(n as i64);
                    } else if n > 0 {
                        all += n as i64 + blank;
                        widest = widest.max(n);
                    }
                }
                let max = if s.pre { line } else { all };
                self.m[i] = (((widest >> 6) + 1).min(260 * u), (max >> 6).min(50_000) as i32 + 1);
                continue;
            }
            if self.gone(n) {
                continue;
            }
            let avail = self.view;
            if let Some(k) = self.image_at(n) {
                let (w, _) = self.image_size(k, avail).unwrap_or((0, 0));
                self.m[i] = (w.min(120 * self.u), w);
                continue;
            }
            if let Some(k) = self.field_at(n) {
                let (w, _) = self.field_size(k, avail).unwrap_or((0, 0));
                self.m[i] = (w.min(120 * self.u), w + 6 * self.u);
                continue;
            }
            let s = self.style(n);
            let across = s.display == Display::Row || s.display == Display::Flex && !s.column;
            let gap = if across { self.len(s.gap, 0).unwrap_or(0).max(0) } else { 0 };
            let (mut min, mut max, mut run) = (0, 0i32, 0i32);
            for c in d.children(n) {
                if self.gone(c) {
                    continue;
                }
                let (a, b) = self.m[c as usize];
                if across {
                    run = run.saturating_add(b + gap);
                    min = if s.display == Display::Row { min + a } else { min.max(a) };
                } else if self.inline(c) && d.name(c) != "br" {
                    run = run.saturating_add(b);
                    min = min.max(a);
                } else {
                    max = max.max(run).max(b);
                    run = 0;
                    min = min.max(a);
                }
            }
            max = max.max(run);
            let pad = [LEFT, RIGHT].iter().map(|&i| self.len(s.padding[i], 0).unwrap_or(0).max(0) + self.len(s.margin[i], 0).unwrap_or(0).max(0)).sum::<i32>();
            if let Len::Px(_) | Len::Rem(_) = s.width {
                max = self.len(s.width, 0).unwrap_or(max);
                min = min.min(max);
            }
            if let Len::Px(_) | Len::Rem(_) = s.max_width {
                max = max.min(self.len(s.max_width, 0).unwrap_or(max));
            }
            self.m[i] = (min.min(max) + pad, (max + pad).min(100_000));
        }
    }

    // ---- Lines ----

    fn flush_margin(&mut self) {
        self.y += core::mem::take(&mut self.margin);
    }

    /// Puts what is on the line where it belongs.
    fn finish_line(&mut self) {
        self.space = false;
        if self.line.is_empty() {
            return;
        }
        let line = core::mem::take(&mut self.line);
        self.used = 0;
        self.flush_margin();
        let u = self.u;
        let (mut up, mut down) = (0, 0);
        for f in &line {
            let (a, b) = match &f.piece {
                Piece::Text(_, face) => {
                    let (a, h) = (label_ascent(*face, u), label_height(*face, u));
                    (a + h / 8, h - a + h / 8)
                }
                Piece::Image(_, h) => (*h, 2 * u),
                Piece::Field(_, h) => (h * 2 / 3 + 2 * u, h - h * 2 / 3 + 2 * u),
                Piece::Gap => (0, 0),
            };
            (up, down) = (up.max(a), down.max(b));
        }
        let total: i32 = line.iter().map(|f| f.units).sum::<i32>() >> 6;
        let left = self.w - total;
        let mut at = (self.x + match self.align {
            Align::Left => 0,
            Align::Center => (left / 2).max(0),
            Align::Right => left.max(0),
        }) << 6;
        if let Some((text, who)) = self.marker.take() {
            let s = self.style(who);
            let (face, color) = (s.face(), s.color);
            let w = label_units(face, u, &text) >> 6;
            let r = Rect::new((at >> 6) - w - 8 * u, self.y + up - label_ascent(face, u), w, label_height(face, u));
            self.push(r, What::Text { face, color, text, under: false, strike: false }, NONE);
        }
        for f in line {
            let (x, end) = (at >> 6, (at + f.units) >> 6);
            at += f.units;
            let s = self.style(f.who);
            let (link, color, under, strike, fill) = (s.link, s.color, s.under, s.strike, s.fill.filter(|_| self.inline(f.who)));
            if let Some(c) = fill {
                self.push(Rect::new(x, self.y, end - x, up + down), What::Box { fill: Some(c), edge: [None; 4], round: false }, NONE);
            }
            match f.piece {
                Piece::Text(text, face) => {
                    let r = Rect::new(x, self.y + up - label_ascent(face, u), end - x, label_height(face, u));
                    self.push(r, What::Text { face, color, text, under, strike }, link);
                }
                Piece::Image(i, h) => self.push(Rect::new(x, self.y + up - h, end - x, h), What::Image(i), link),
                Piece::Field(i, h) => self.push(Rect::new(x, self.y + up - h * 2 / 3, end - x - 6 * u, h), What::Field(i), NONE),
                Piece::Gap => {}
            }
        }
        self.y += up + down;
    }

    fn push(&mut self, r: Rect, what: What, link: u32) {
        self.out.items.push(Item { r, what, link });
    }

    fn add(&mut self, piece: Piece, who: u32, units: i32) {
        self.used += units;
        self.line.push(Frag { piece, who, units });
    }

    fn word(&mut self, w: &str, who: u32, face: Face) {
        let u = self.u;
        let room = self.w << 6;
        let mut n = label_units(face, u, w);
        let blank = if self.space && !self.line.is_empty() { label_units(face, u, " ") } else { 0 };
        let glued = blank == 0 && w.chars().count() < 3 && !w.starts_with(char::is_alphanumeric);
        if !self.line.is_empty() && self.used + blank + n > room && !glued {
            self.finish_line();
        } else if blank > 0 {
            self.used += blank;
            if let Some(l) = self.line.last_mut() {
                l.units += blank;
                // (Not at the end of a link: the space is not underlined.)
                if let Piece::Text(t, f) = &mut l.piece
                    && l.who == who
                    && *f == face
                {
                    t.push(' ');
                }
            }
        }
        self.space = false;
        let mut w = w;
        // A word wider than the line is cut where it has to be.
        if n > room {
            let (mut from, mut k) = (0, 0);
            for (i, c) in w.char_indices() {
                let one = label_units(face, u, &w[i..i + c.len_utf8()]);
                if k + one > room && i > from {
                    self.add(Piece::Text(String::from(&w[from..i]), face), who, k);
                    self.finish_line();
                    (from, k) = (i, 0);
                }
                k += one;
            }
            (w, n) = (&w[from..], k);
        }
        self.used += n;
        if let Some(Frag { piece: Piece::Text(t, f), who: o, units }) = self.line.last_mut()
            && *o == who
            && *f == face
        {
            t.push_str(w);
            *units += n;
        } else {
            self.line.push(Frag { piece: Piece::Text(String::from(w), face), who, units: n });
        }
    }

    fn text(&mut self, t: &str, who: u32) {
        let s = self.style(who);
        let (face, upper, pre) = (s.face(), s.upper, s.pre);
        let mut out = String::new();
        let tidy = |w: &str, out: &mut String| {
            out.clear();
            for c in w.chars() {
                if upper { c.to_uppercase().for_each(|c| fold(c, out)) } else { fold(c, out) }
            }
        };
        if pre {
            let first = self.d.nodes[who as usize].first;
            let t = if self.d.nodes.get(first as usize).is_some_and(|n| matches!(&n.kind, Kind::Text(x) if core::ptr::eq(x.as_str(), t))) { t.strip_prefix('\n').unwrap_or(t) } else { t };
            for (i, l) in t.split('\n').enumerate() {
                if i > 0 {
                    self.new_line(face);
                }
                tidy(&l.replace('\t', "    "), &mut out);
                if !out.is_empty() {
                    self.word(&out, who, face);
                }
            }
            return;
        }
        for w in t.split_inclusive(char::is_whitespace) {
            let bare = w.trim_end();
            tidy(bare, &mut out);
            if !out.is_empty() {
                self.word(&out, who, face);
            }
            if bare.len() < w.len() {
                self.space = true;
            }
        }
    }

    /// `<br>`: ends the line, or leaves an empty one.
    fn new_line(&mut self, face: Face) {
        if self.line.is_empty() {
            self.flush_margin();
            self.y += label_height(face, self.u) * 5 / 4;
        } else {
            self.finish_line();
        }
    }

    // ---- Side by side ----

    /// Shares `room` among columns that need at least `min` and would like `max`.
    fn share(min: &[i32], max: &[i32], fixed: &[Option<i32>], room: i32, fill: bool) -> Vec<i32> {
        let n = min.len();
        let mut w: Vec<i32> = (0..n).map(|i| fixed[i].unwrap_or(max[i]).max(min[i])).collect();
        let sum = |w: &[i32]| w.iter().map(|w| *w as i64).sum::<i64>();
        let total = sum(&w);
        if total > room as i64 {
            let least = sum(min);
            if least >= room as i64 {
                for (w, m) in w.iter_mut().zip(min) {
                    *w = ((*m as i64 * room as i64 / least.max(1)) as i32).max(8);
                }
            } else {
                let (extra, wish) = (room as i64 - least, (total - least).max(1));
                for (w, m) in w.iter_mut().zip(min) {
                    *w = *m + ((*w - *m) as i64 * extra / wish) as i32;
                }
            }
        } else if fill && total > 0 {
            let extra = room as i64 - total;
            // Columns without a width of their own take what is left.
            let free: i64 = (0..n).filter(|i| fixed[*i].is_none()).map(|i| max[i] as i64 + 1).sum();
            for i in 0..n {
                let part = if free > 0 { if fixed[i].is_none() { max[i] as i64 + 1 } else { 0 } } else { w[i] as i64 };
                w[i] += (extra * part / if free > 0 { free } else { total }) as i32;
            }
        }
        w
    }

    /// Finds the columns of a table.
    fn table(&mut self, n: u32, given: Option<i32>) -> Option<Side> {
        let d = self.d;
        let gap = self.plain(self.style(n).gap);
        // (cell, row, column, how many columns)
        let mut cells: Vec<(u32, usize, usize, usize)> = Vec::new();
        let (mut row, mut cols) = (0, 0);
        let mut busy: Vec<u32> = Vec::new(); // rows each column is still taken by a tall cell
        let mut rows: Vec<u32> = Vec::new();
        for c in d.children(n) {
            match self.style(c).display {
                Display::Row => rows.push(c),
                Display::Block => rows.extend(d.children(c).filter(|r| self.style(*r).display == Display::Row)),
                _ => {}
            }
        }
        for r in rows {
            let mut col = 0;
            for c in d.children(r) {
                if self.st[c as usize].is_none() || self.gone(c) {
                    continue;
                }
                while busy.get(col).is_some_and(|b| *b > 0) {
                    col += 1;
                }
                let num = |a: &str| d.attr(c, a).and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(1);
                let wide = num("colspan").clamp(1, 60);
                if col + wide > 120 {
                    break;
                }
                cells.push((c, row, col, wide));
                let tall = num("rowspan").clamp(1, 1000) as u32;
                busy.resize(busy.len().max(col + wide), 0);
                busy[col..col + wide].iter_mut().for_each(|b| *b = tall);
                col += wide;
                cols = cols.max(col);
            }
            busy.iter_mut().for_each(|b| *b = b.saturating_sub(1));
            row += 1;
        }
        if cells.is_empty() {
            return None;
        }
        let gaps = gap * (cols as i32 + 1);
        let room = (given.unwrap_or(self.w) - gaps).max(20);
        let (mut min, mut max, mut fixed) = (alloc::vec![0; cols], alloc::vec![0; cols], alloc::vec![None; cols]);
        for &(c, _, col, wide) in &cells {
            let (a, b) = self.m[c as usize];
            let own = self.len(self.style(c).width, room).filter(|w| *w > 0);
            if wide == 1 {
                min[col] = min[col].max(a);
                max[col] = max[col].max(b);
                if own.is_some() {
                    fixed[col] = fixed[col].max(own);
                }
            }
        }
        for &(c, _, col, wide) in cells.iter().filter(|c| c.3 > 1) {
            let (a, b) = self.m[c as usize];
            for (list, need) in [(&mut min, a), (&mut max, b)] {
                let have: i32 = list[col..col + wide].iter().sum();
                let more = (need - have - gap * (wide as i32 - 1)).max(0) / wide as i32;
                list[col..col + wide].iter_mut().for_each(|w| *w += more);
            }
        }
        let w = Self::share(&min, &max, &fixed, room, given.is_some());
        let mut xs = alloc::vec![gap];
        for w in &w {
            xs.push(xs.last().unwrap_or(&0) + w + gap);
        }
        let slots = cells.iter().map(|&(node, row, col, wide)| Slot { node, row, x: xs[col], w: (xs[col + wide] - gap - xs[col]).max(1) }).collect();
        Some(Side { slots, next: 0, row_y: 0, gap, done: Vec::new() })
    }

    /// The boxes of a flex or grid container, or `None` if they are better put below each other.
    fn boxes(&mut self, n: u32) -> Option<Side> {
        let d = self.d;
        let s = self.style(n).clone();
        let mut kids = Vec::new();
        for c in d.children(n) {
            match &d.nodes[c as usize].kind {
                Kind::Text(t) if t.trim().is_empty() => {}
                Kind::Text(_) => return None,
                _ if self.gone(c) || d.name(c) == "br" => {}
                _ => kids.push(c),
            }
        }
        // Pictures without a size yet and hidden fields take no room.
        kids.retain(|c| self.m[*c as usize].1 > 0 || d.nodes[*c as usize].first != NONE);
        let count = kids.len();
        if count == 0 || count > 500 || s.column && s.display == Display::Flex {
            return None;
        }
        let gap = self.plain(s.gap);
        let room = self.w;
        let mut slots = Vec::new();
        if s.display == Display::Grid {
            let (n, first, last) = s.columns?;
            let n = if n == 0 { (room / (240 * self.u)).clamp(1, 6) as usize } else { n as usize };
            if n < 2 || (room - gap * (n as i32 - 1)) / (n as i32) < 90 * self.u {
                return None;
            }
            let mut fixed = alloc::vec![0; n];
            (fixed[0], fixed[n - 1]) = (first as i32 * self.u, last as i32 * self.u);
            if fixed.iter().all(|f| *f > 0) {
                fixed[n - 1] = 0;
            }
            let (open, taken) = (fixed.iter().filter(|f| **f == 0).count() as i32, fixed.iter().sum::<i32>());
            let each = (room - gap * (n as i32 - 1) - taken) / open.max(1);
            if each < 60 * self.u {
                return None;
            }
            let mut x = 0;
            for (i, node) in kids.into_iter().enumerate() {
                let col = i % n;
                x = if col == 0 { 0 } else { x };
                let w = if fixed[col] > 0 { fixed[col] } else { each };
                slots.push(Slot { node, row: i / n, x, w });
                x += w + gap;
            }
            return Some(Side { slots, next: 0, row_y: 0, gap, done: Vec::new() });
        }
        let want: Vec<i32> = kids.iter().map(|c| self.len(self.style(*c).width, room).unwrap_or(self.m[*c as usize].1).clamp(1, room.max(1))).collect();
        let least: Vec<i32> = kids.iter().map(|c| self.m[*c as usize].0).collect();
        let gaps = |n: usize| gap * (n as i32 - 1).max(0);
        // Break into rows, each with its own widths.
        let mut rows: Vec<(usize, usize)> = Vec::new();
        if s.wrap {
            let (mut from, mut sum) = (0, 0);
            for (i, w) in want.iter().enumerate() {
                if i > from && sum + w > room {
                    rows.push((from, i));
                    (from, sum) = (i, 0);
                }
                sum += w + gap;
            }
            rows.push((from, count));
        } else if least.iter().sum::<i32>() + gaps(count) <= room {
            rows.push((0, count));
        } else {
            return None;
        }
        for (row, (a, b)) in rows.into_iter().enumerate() {
            let inside = room - gaps(b - a);
            let none = alloc::vec![None; b - a];
            let mut w = Self::share(&least[a..b], &want[a..b], &none, inside.max(1), false);
            let left = (inside - w.iter().sum::<i32>()).max(0);
            let growing = kids[a..b].iter().filter(|c| self.style(**c).grow).count() as i32;
            let (mut x, mut between) = (0, gap);
            if growing > 0 {
                for (w, c) in w.iter_mut().zip(&kids[a..b]) {
                    if self.style(*c).grow {
                        *w += left / growing;
                    }
                }
            } else {
                // A block alone in a row keeps to the left unless told otherwise.
                match s.justify {
                    Justify::Start => {}
                    Justify::Center => x = left / 2,
                    Justify::End => x = left,
                    Justify::Between if b - a > 1 => between += left / (b - a - 1) as i32,
                    Justify::Between => {}
                }
            }
            for (w, node) in w.into_iter().zip(&kids[a..b]) {
                slots.push(Slot { node: *node, row, x, w });
                x += w + between;
            }
        }
        Some(Side { slots, next: 0, row_y: 0, gap, done: Vec::new() })
    }

    /// The row is complete: everything in it gets its height.
    fn finish_row(&mut self) {
        let Some(side) = self.sides.last_mut() else { return };
        let done = core::mem::take(&mut side.done);
        let Some(bottom) = done.iter().map(|d| d.3).max() else { return };
        for (from, to, rect, end, middle) in done {
            if middle && end < bottom {
                let down = (bottom - end) / 2;
                for (i, item) in self.out.items[from..to].iter_mut().enumerate() {
                    if Some(from + i) != rect {
                        item.r.y += down;
                    }
                }
            }
            if let Some(i) = rect {
                let r = &mut self.out.items[i].r;
                r.h = bottom - r.y;
            }
        }
        side.row_y = bottom + side.gap;
        self.y = bottom;
        self.margin = 0;
    }

    // ---- The walk ----

    fn run(&mut self) {
        let d = self.d;
        let mut n = 0;
        loop {
            let down = self.enter(n) && self.out.items.len() < MAX_ITEMS && self.y < MAX_HEIGHT;
            let first = d.nodes[n as usize].first;
            if down && first != NONE {
                n = first;
                continue;
            }
            // Up until there is a next one.
            loop {
                self.leave(n);
                if n == 0 {
                    self.finish_line();
                    self.flush_margin();
                    self.out.height = self.y + 8 * self.u;
                    return;
                }
                let x = &d.nodes[n as usize];
                if x.next != NONE {
                    n = x.next;
                    break;
                }
                n = x.parent;
            }
        }
    }

    /// Starts node `n`; true if its children come next.
    fn enter(&mut self, n: u32) -> bool {
        let d = self.d;
        if let Kind::Text(t) = &d.nodes[n as usize].kind {
            // Loose text between the boxes of a row or table has no place.
            let loose = self.sides.last().is_some() && self.frames.last().is_some_and(|f| f.side) && t.trim().is_empty();
            if !loose {
                self.text(t, d.nodes[n as usize].parent);
            }
            return false;
        }
        if self.gone(n) {
            return false;
        }
        let u = self.u;
        let s = self.style(n).clone();
        if d.attr(n, "id").is_some() || d.attr(n, "name").is_some() && d.name(n) == "a" {
            self.out.marks.push((n, self.y + self.margin));
        }
        let slot = self.sides.last().and_then(|x| x.slots.get(x.next)).filter(|s| s.node == n).map(|s| (s.row, s.x, s.w));
        let (x, w, align) = (self.x, self.w, self.align);
        let mut start = None;
        if let Some((_, sx, sw)) = slot {
            self.finish_line();
            let side = self.sides.last().map_or((0, 0), |s| (s.next, s.done.len()));
            // The first of a new row?
            let new_row = side.1 > 0 && self.sides.last().is_some_and(|s| s.slots[s.next].row != s.slots[s.next - 1].row);
            if new_row {
                self.finish_row();
            }
            if let Some(s) = self.sides.last_mut() {
                s.next += 1;
                self.y = s.row_y;
            }
            self.margin = 0;
            (self.x, self.w) = (x + sx, sw);
            start = Some(self.out.items.len());
        }
        let mut frame = Frame { node: n, x, w, align, block: false, rect: None, pad: 0, margin: 0, side: false, count: d.attr(n, "start").and_then(|s| s.trim().parse().ok()).unwrap_or(1), slot: start };
        if let Some(i) = self.image_at(n) {
            self.align = if slot.is_some() { s.align } else { self.align };
            match self.image_size(i, self.w) {
                Some((w, h)) => {
                    if matches!(s.display, Display::Block) {
                        self.finish_line();
                    }
                    let blank = if self.space && !self.line.is_empty() { 4 * u } else { 0 };
                    if !self.line.is_empty() && (self.used >> 6) + blank + w > self.w {
                        self.finish_line();
                    } else if blank > 0 {
                        self.add(Piece::Gap, n, blank << 6);
                    }
                    self.space = false;
                    self.add(Piece::Image(i, h), n, w << 6);
                }
                None => self.text(&d.images[i].alt, n),
            }
            self.frames.push(frame);
            return false;
        }
        if let Some(i) = self.field_at(n) {
            if let Some((w, h)) = self.field_size(i, self.w - 6 * u) {
                if !self.line.is_empty() && (self.used >> 6) + w + 6 * u > self.w {
                    self.finish_line();
                }
                self.add(Piece::Field(i, h), n, (w + 6 * u) << 6);
            }
            self.frames.push(frame);
            return false;
        }
        match d.name(n) {
            "br" => {
                self.new_line(s.face());
                return false;
            }
            "hr" => {
                self.finish_line();
                self.margin = self.margin.max(10 * u);
                self.flush_margin();
                self.push(Rect::new(self.x, self.y, self.w, u), What::Box { fill: Some(rgb(0xC8, 0xCA, 0xD4)), edge: [None; 4], round: false }, NONE);
                self.y += u;
                self.margin = 10 * u;
                return false;
            }
            "button" | "input" | "select" | "textarea" => return false,
            _ => {}
        }
        if matches!(s.display, Display::Inline | Display::Contents) && slot.is_none() {
            let pad = if s.fill.is_some() { self.plain(s.padding[LEFT]) } else { 0 };
            if pad > 0 {
                self.add(Piece::Gap, n, pad << 6);
                frame.pad = pad;
            }
            self.frames.push(frame);
            return true;
        }
        // A block.
        self.finish_line();
        self.align = s.align;
        let (ml, mr) = (self.len(s.margin[LEFT], self.w), self.len(s.margin[RIGHT], self.w));
        let (l, r) = (ml.unwrap_or(0).max(0), mr.unwrap_or(0).max(0));
        let room = (self.w - l - r).max(20 * u);
        let given = if slot.is_some() && s.display != Display::Table { None } else { self.len(s.width, self.w).filter(|w| *w > 0).map(|w| w.min(room)) };
        let mut side = if s.display == Display::Table { self.table(n, given) } else { None };
        let mut bw = given.unwrap_or(room);
        if let (Some(t), None) = (&side, given) {
            // A table is as wide as its columns.
            bw = t.slots.iter().map(|s| s.x + s.w).max().unwrap_or(0) + t.gap;
        }
        if let Some(m) = self.len(s.max_width, self.w).filter(|m| *m > 0) {
            bw = bw.min(m);
        }
        let spare = room - bw;
        let auto = (ml.is_none(), mr.is_none());
        let center = auto == (true, true) || s.display == Display::Table && align == Align::Center;
        self.x += l + if spare > 0 && center { spare / 2 } else if spare > 0 && auto == (true, false) { spare } else { 0 };
        self.w = bw;
        frame.block = true;
        frame.margin = self.plain(s.margin[BOTTOM]);
        self.margin = self.margin.max(self.plain(s.margin[TOP]));
        let edge = |i: usize| if s.border[i].is_some() { u } else { 0 };
        let pad = |f: &Self, i: usize| f.plain(s.padding[i]) + edge(i);
        let page = n == 0 || d.name(n) == "body";
        if (s.fill.is_some() && !page) || s.border.iter().any(Option::is_some) {
            self.flush_margin();
            frame.rect = Some(self.out.items.len());
            self.push(Rect::new(self.x, self.y, self.w, 0), What::Box { fill: s.fill, edge: s.border, round: s.round }, NONE);
        }
        let (t, b, l, r) = (pad(self, TOP), pad(self, BOTTOM), pad(self, LEFT), pad(self, RIGHT));
        if t > 0 || slot.is_some() {
            self.flush_margin();
            self.y += t;
        }
        frame.pad = b;
        self.x += l;
        self.w = (self.w - l - r).max(12 * u);
        if s.display == Display::ListItem && s.bullets {
            let text = self.number(n);
            self.marker = Some((text, n));
        }
        if matches!(s.display, Display::Flex | Display::Grid) {
            side = self.boxes(n);
        }
        if let Some(mut t) = side {
            self.flush_margin();
            t.row_y = self.y + if s.display == Display::Table { t.gap } else { 0 };
            self.sides.push(t);
            frame.side = true;
        }
        self.frames.push(frame);
        true
    }

    /// What stands before a list item.
    fn number(&mut self, n: u32) -> String {
        let own = self.d.attr(n, "value").and_then(|v| v.trim().parse::<i64>().ok());
        match self.frames.last_mut() {
            Some(list) if self.d.name(list.node) == "ol" => {
                let i = own.unwrap_or(list.count);
                list.count = i.saturating_add(1);
                alloc::format!("{i}.")
            }
            _ => String::from("•"),
        }
    }

    fn leave(&mut self, n: u32) {
        if self.frames.last().is_none_or(|f| f.node != n) {
            return;
        }
        let Some(f) = self.frames.pop() else { return };
        if f.block {
            self.finish_line();
            if f.side {
                self.finish_row();
                if let Some(s) = self.sides.pop() {
                    self.y = self.y.max(s.row_y);
                }
            }
            if self.marker.as_ref().is_some_and(|m| m.1 == n) {
                self.marker = None;
            }
            if f.rect.is_some() || f.pad > 0 {
                self.flush_margin();
                self.y += f.pad;
            }
            if let Some(i) = f.rect {
                let r = &mut self.out.items[i].r;
                r.h = self.y - r.y;
            }
            self.margin = self.margin.max(f.margin);
        } else if f.pad > 0 {
            self.add(Piece::Gap, n, f.pad << 6);
        }
        if let Some(from) = f.slot {
            self.finish_line();
            let (to, y) = (self.out.items.len(), self.y);
            let middle = self.style(n).middle || self.style(self.d.nodes[n as usize].parent).middle;
            if let Some(s) = self.sides.last_mut() {
                s.done.push((from, to, f.rect, y, middle));
            }
            self.margin = 0;
        }
        if f.block || f.slot.is_some() {
            (self.x, self.w, self.align) = (f.x, f.w, f.align);
        }
    }
}

/// The colour of notes about the page itself.
pub fn faint() -> Color {
    FAINT
}
