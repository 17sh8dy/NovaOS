//! Vexa, the browser: tabs, the address field, bookmarks, and the page. What a page looks like is worked out by
//! `crates/web`; fetching is the kernel's job, which this asks for with a [`VexaReq`] and which hands back
//! what arrived with [`Vexa::show`], [`Vexa::more`] and [`Vexa::failed`].
//!
//! It keeps no cookies and no history on disk, and runs no scripts. Bookmarks are the only thing it stores.

use crate::theme::Palette;
use crate::ui::KeyIn;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use nova_gfx::{Canvas, Color, Face, Icon, Rect, label_fit, label_height, label_width, mix, rgb};
use nova_image::Image;
use nova_web::css::Css;
use nova_web::html::{Doc, FieldKind, NONE, Sheet, quote};
use nova_web::layout::{Layout, What, layout};
use nova_web::url;

/// Vexa's own page, shown in new tabs.
pub const START: &str = "vexa:start";
const MAX_TABS: usize = 12;
const MAX_BOOKMARKS: usize = 40;
const VIOLET: Color = rgb(0x8B, 0x5C, 0xF6);

/// What Vexa needs the kernel to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VexaReq {
    /// Fetch this page for tab `tab`. Answers carry `serial`, so that late ones can be told apart.
    Load { tab: u32, serial: u32, url: String },
    /// The window has a new width: lay the page out again.
    Again { tab: u32, serial: u32 },
    /// Store the bookmarks.
    Bookmarks(String),
}

/// A page as it arrived, cheap to copy: what a layout is made from.
#[derive(Clone)]
pub struct Parts {
    pub doc: Arc<Doc>,
    pub css: Arc<Css>,
    /// The pictures that are there already, in the order of `doc.images`.
    pub pics: Vec<Option<Arc<Image>>>,
}

/// A page laid out for one width.
pub struct Drawn {
    layout: Layout,
    /// The pictures at the size they are shown.
    pics: Vec<Option<Canvas>>,
}

impl Parts {
    pub fn new(doc: Doc, css: Css) -> Self {
        let n = doc.images.len();
        Self { doc: Arc::new(doc), css: Arc::new(css), pics: alloc::vec![None; n] }
    }

    /// A page without outside help (style sheets and pictures from elsewhere are left out).
    pub fn local(html: &str, address: &str) -> Self {
        let doc = Doc::parse(html, address);
        let css = Css::new(doc.sheets.iter().filter_map(|s| if let Sheet::Here(t) = s { Some(t.as_str()) } else { None }));
        Self::new(doc, css)
    }

    /// Lays the page out. Slow for large pages, so the kernel does this outside the lock of the screen.
    pub fn draw(&self, width: i32, u: i32) -> Drawn {
        let sizes: Vec<Option<(i32, i32)>> = self.pics.iter().map(|p| p.as_ref().map(|p| (p.w as i32, p.h as i32))).collect();
        let layout = layout(&self.doc, &self.css, width, u, &sizes);
        let mut pics: Vec<Option<Canvas>> = self.pics.iter().map(|_| None).collect();
        for i in &layout.items {
            if let What::Image(n) = i.what
                && let Some(p) = &self.pics[n]
                && pics[n].is_none()
            {
                let (w, h) = (i.r.w.max(1) as usize, i.r.h.max(1) as usize);
                let s = if (w, h) == (p.w, p.h) { (**p).clone() } else { p.scaled(w, h) };
                pics[n] = Some(Canvas::from_pixels(s.w, s.px));
            }
        }
        Drawn { layout, pics }
    }
}

struct Page {
    parts: Parts,
    drawn: Drawn,
    /// What the fields hold now, and whether they are ticked.
    values: Vec<(String, bool)>,
}

impl Page {
    fn new(parts: Parts, drawn: Drawn) -> Self {
        let values = parts.doc.fields.iter().map(|f| (f.value.clone(), f.checked)).collect();
        Self { parts, drawn, values }
    }
}

struct Place {
    url: String,
    title: String,
    scroll: i32,
}

struct Pending {
    url: String,
    serial: u32,
    /// The place in the tab's history this goes to; `None`: a new one.
    to: Option<usize>,
    note: String,
}

struct Tab {
    id: u32,
    places: Vec<Place>,
    at: usize,
    page: Page,
    /// The number its page was loaded with.
    serial: u32,
    pending: Option<Pending>,
    scroll: i32,
}

/// A line being edited.
#[derive(Default)]
struct Edit {
    text: Vec<char>,
    at: usize,
    /// All of it is selected: typing replaces it.
    all: bool,
}

impl Edit {
    fn new(s: &str, all: bool) -> Self {
        let text: Vec<char> = s.chars().collect();
        Self { at: text.len(), text, all }
    }

    fn string(&self) -> String {
        self.text.iter().collect()
    }

    fn key(&mut self, k: KeyIn) -> bool {
        let all = core::mem::replace(&mut self.all, false);
        match k {
            KeyIn::Char(c) if self.text.len() < 2000 || all => {
                if all {
                    self.text.clear();
                    self.at = 0;
                }
                self.text.insert(self.at, c);
                self.at += 1;
            }
            KeyIn::Backspace | KeyIn::Delete if all => {
                self.text.clear();
                self.at = 0;
            }
            KeyIn::Backspace if self.at > 0 => {
                self.at -= 1;
                self.text.remove(self.at);
            }
            KeyIn::Delete if self.at < self.text.len() => {
                self.text.remove(self.at);
            }
            KeyIn::Left => self.at = if all { 0 } else { self.at.saturating_sub(1) },
            KeyIn::Right => self.at = if all { self.text.len() } else { (self.at + 1).min(self.text.len()) },
            KeyIn::Home => self.at = 0,
            KeyIn::End => self.at = self.text.len(),
            KeyIn::Ctrl('a') => self.all = true,
            _ => return false,
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    /// Draws the text with its cursor, moved so that the cursor can be seen.
    fn draw(&self, c: &mut Canvas, r: Rect, u: i32, ink: Color, hidden: bool, focus: bool, clip: Rect) {
        let clip = r.intersect(&clip);
        let shown: String = if hidden { self.text.iter().map(|_| '•').collect() } else { self.string() };
        let before: String = shown.chars().take(self.at).collect();
        let x = label_width(Face::Body, u, &before);
        let shift = if focus { (x + 4 * u - r.w).max(0) } else { 0 };
        let y = r.y + (r.h - label_height(Face::Body, u)) / 2;
        if focus && self.all && !shown.is_empty() {
            c.tint(Rect::new(r.x - shift, y, label_width(Face::Body, u, &shown), label_height(Face::Body, u)).intersect(&clip), VIOLET, 110, clip);
        }
        c.label(r.x - shift, y, Face::Body, u, ink, &shown, clip);
        if focus {
            c.fill_clipped(Rect::new(r.x - shift + x, y, 2 * u, label_height(Face::Body, u)), VIOLET, clip);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Focus {
    Page,
    Address,
    Field(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hot {
    Back,
    Forward,
    Reload,
    Home,
    Star,
    Address,
    NewTab,
    Tab(usize),
    CloseTab(usize),
    Bar,
    /// A link: an index into the page's.
    Link(u32),
    Field(usize),
}

pub struct Vexa {
    tabs: Vec<Tab>,
    active: usize,
    focus: Focus,
    edit: Edit,
    hot: Option<Hot>,
    bookmarks: Vec<(String, String)>,
    /// Something to tell the user, until the next click or key.
    note: String,
    count: u32,
    /// The page area's size when the pages were last laid out.
    size: (i32, i32),
    pub p: Palette,
    u: i32,
}

/// The bookmarks Vexa starts with: places that work without scripts.
const FIRST: [(&str, &str); 4] = [
    ("https://en.wikipedia.org/wiki/Main_Page", "Wikipedia"),
    ("https://news.ycombinator.com/", "Hacker News"),
    ("https://lite.cnn.com/", "CNN Lite"),
    ("https://www.rust-lang.org/", "Rust"),
];

impl Vexa {
    pub fn new(u: i32) -> Self {
        let mut v = Self {
            tabs: Vec::new(),
            active: 0,
            focus: Focus::Address,
            edit: Edit::default(),
            hot: None,
            bookmarks: FIRST.iter().map(|(u, t)| (String::from(*u), String::from(*t))).collect(),
            note: String::new(),
            count: 0,
            size: (800, 500),
            p: Palette::default(),
            u,
        };
        v.new_tab();
        v
    }

    // ---- Vexa's own pages ----

    fn own(&self, body: &str, title: &str, address: &str) -> Page {
        let html = alloc::format!(
            "<title>{}</title><style>body{{background:#120d22;color:#ece8fb;margin:0;padding:22px 24px;text-align:center}} h1{{color:#fff}} a{{color:#c4b0ff;text-decoration:none}} \
             .w{{width:640px;max-width:100%;margin:0 auto}} .c{{background:#1e1636;border:1px solid #3a2c66;padding:10px 14px;margin:0 auto 10px}} .g{{display:grid;grid-template-columns:1fr 1fr;gap:10px;text-align:left}} \
             .d{{color:#a398c9;font-size:14px}}</style><div class=w>{body}</div>",
            quote(title)
        );
        let parts = Parts::local(&html, address);
        let drawn = parts.draw(self.size.0, self.u);
        Page::new(parts, drawn)
    }

    fn start_page(&self) -> Page {
        let mut b = String::from(
            "<h1>Vexa</h1><p class=d>Search the web, or type an address above.</p><form action='https://html.duckduckgo.com/html/'>\
             <input name=q size=44 placeholder='Search with DuckDuckGo'> <input type=submit value=Search></form><br>",
        );
        if !self.bookmarks.is_empty() {
            b.push_str("<h3>Bookmarks</h3><div class=g>");
        }
        for (u, t) in &self.bookmarks {
            b.push_str(&alloc::format!("<div class=c><a href=\"{}\"><b>{}</b></a><br><span class=d>{}</span></div>", quote(u), quote(t), quote(url::host(u))));
        }
        if !self.bookmarks.is_empty() {
            b.push_str("</div>");
        }
        b.push_str("<p class=d>Vexa for Nova shows text, pictures, links and searches. It runs no JavaScript and keeps no cookies or history, so signing in and web apps do not work.</p>");
        self.own(&b, "New tab", START)
    }

    fn error_page(&self, address: &str, why: &str) -> Page {
        let body = alloc::format!(
            "<h2>This page did not open</h2><div class=c>{}</div><p>{}</p><p><a href=\"{}\"><b>Try again</b></a></p>",
            quote(address),
            quote(why),
            quote(address)
        );
        self.own(&body, "Did not open", address)
    }

    // ---- State ----

    fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    fn here(&self) -> &Place {
        let t = self.tab();
        &t.places[t.at]
    }

    pub fn address(&self) -> &str {
        &self.here().url
    }

    pub fn page_title(&self) -> &str {
        &self.here().title
    }

    pub fn loading(&self) -> bool {
        self.tab().pending.is_some()
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    /// The window's title.
    pub fn title(&self) -> String {
        let t = self.page_title();
        if t.is_empty() || self.address() == START { String::from("Vexa") } else { alloc::format!("{t} - Vexa") }
    }

    /// Opens a tab with the start page.
    pub fn new_tab(&mut self) {
        if self.tabs.len() >= MAX_TABS {
            self.note = String::from("There are as many tabs open as Vexa can hold.");
            return;
        }
        self.count += 1;
        let page = self.start_page();
        self.tabs.push(Tab {
            id: self.count,
            places: alloc::vec![Place { url: String::from(START), title: String::from("New tab"), scroll: 0 }],
            at: 0,
            page,
            serial: 0,
            pending: None,
            scroll: 0,
        });
        self.active = self.tabs.len() - 1;
        self.focus_address();
    }

    fn close_tab(&mut self, i: usize) {
        if i < self.tabs.len() {
            self.tabs.remove(i);
            if self.tabs.is_empty() {
                self.new_tab();
                return;
            }
            if self.active > i || self.active >= self.tabs.len() {
                self.active -= 1;
            }
            self.focus = Focus::Page;
        }
    }

    fn focus_address(&mut self) {
        let a = self.address();
        self.edit = Edit::new(if a == START { "" } else { a }, true);
        self.focus = Focus::Address;
    }

    pub fn bookmarks_text(&self) -> String {
        self.bookmarks.iter().map(|(u, t)| alloc::format!("{u} {t}\n")).collect()
    }

    /// The stored bookmarks: an address and a name on each line.
    pub fn set_bookmarks(&mut self, text: &str) {
        let line = |l: &str| {
            let (u, t) = l.trim().split_once(' ').unwrap_or((l.trim(), ""));
            url::join("https://x/", u).filter(|_| u.contains("://")).map(|u| (u.clone(), String::from(if t.is_empty() { url::host(&u) } else { t })))
        };
        self.bookmarks = text.lines().filter_map(line).take(MAX_BOOKMARKS).collect();
        self.refresh_start();
    }

    fn refresh_start(&mut self) {
        for i in 0..self.tabs.len() {
            if self.tabs[i].places[self.tabs[i].at].url == START {
                self.tabs[i].page = self.start_page();
            }
        }
    }

    fn starred(&self) -> bool {
        self.bookmarks.iter().any(|b| b.0 == self.address())
    }

    fn star(&mut self) -> Option<VexaReq> {
        let (a, t) = (String::from(self.address()), String::from(self.page_title()));
        if a == START {
            return None;
        }
        if self.starred() {
            self.bookmarks.retain(|b| b.0 != a);
            self.note = String::from("The bookmark is gone.");
        } else if self.bookmarks.len() >= MAX_BOOKMARKS {
            self.note = String::from("There are as many bookmarks as Vexa can hold.");
            return None;
        } else {
            let t = if t.is_empty() { String::from(url::host(&a)) } else { t.chars().filter(|c| !c.is_control()).take(80).collect() };
            self.bookmarks.push((a, t));
            self.note = String::from("Kept as a bookmark: new tabs show it.");
        }
        self.refresh_start();
        Some(VexaReq::Bookmarks(self.bookmarks_text()))
    }

    // ---- Going places ----

    /// Goes to an address (in the tab on screen).
    pub fn go(&mut self, address: &str) -> Option<VexaReq> {
        self.load(String::from(address), None)
    }

    fn load(&mut self, address: String, to: Option<usize>) -> Option<VexaReq> {
        self.focus = Focus::Page;
        self.note.clear();
        self.count += 1;
        let serial = self.count;
        self.remember_scroll();
        if address == START {
            let page = self.start_page();
            self.arrive(self.active, String::from(START), to, page, serial);
            self.focus_address();
            return None;
        }
        // Another place on the page that is here already.
        if to.is_none()
            && url::page(&address) == url::page(self.address())
            && let Some(f) = url::fragment(&address)
        {
            let f = url::decode(f);
            let t = self.tab_mut();
            if let Some(y) = mark(&t.page, &f) {
                t.scroll = y;
                self.clamp();
            }
            return None;
        }
        let note = alloc::format!("Opening {}...", url::host(&address));
        let t = self.tab_mut();
        t.pending = Some(Pending { url: address.clone(), serial, to, note });
        Some(VexaReq::Load { tab: t.id, serial, url: address })
    }

    fn remember_scroll(&mut self) {
        let t = self.tab_mut();
        t.places[t.at].scroll = t.scroll;
    }

    fn step(&mut self, by: isize) -> Option<VexaReq> {
        let t = self.tab();
        let to = t.at.checked_add_signed(by).filter(|i| *i < t.places.len())?;
        self.load(t.places[to].url.clone(), Some(to))
    }

    fn reload(&mut self) -> Option<VexaReq> {
        if self.tab_mut().pending.take().is_some() {
            self.note = String::from("Stopped.");
            return None;
        }
        let at = self.tab().at;
        self.load(String::from(self.address()), Some(at))
    }

    /// Is somebody still waiting for this?
    pub fn wants(&self, tab: u32, serial: u32) -> bool {
        self.tabs.iter().any(|t| t.id == tab && (t.serial == serial || t.pending.as_ref().is_some_and(|p| p.serial == serial)))
    }

    /// The width a page has to be laid out for, and the size step.
    pub fn page_width(&self) -> (i32, i32) {
        (self.size.0, self.u)
    }

    /// Says how loading goes on. True if that changed what is on screen.
    pub fn progress(&mut self, tab: u32, serial: u32, note: &str) -> bool {
        let shown = self.tab().id == tab;
        match self.tabs.iter_mut().find(|t| t.id == tab).and_then(|t| t.pending.as_mut()).filter(|p| p.serial == serial) {
            Some(p) => {
                p.note = String::from(note);
                shown
            }
            None => false,
        }
    }

    /// Puts a page into tab `i`.
    fn arrive(&mut self, i: usize, address: String, to: Option<usize>, page: Page, serial: u32) {
        let title = page.parts.doc.title.clone();
        let t = &mut self.tabs[i];
        t.scroll = 0;
        match to.filter(|i| *i < t.places.len()) {
            Some(i) => {
                t.at = i;
                t.scroll = t.places[i].scroll;
                (t.places[i].url, t.places[i].title) = (address, title);
            }
            None => {
                t.places.truncate(t.at + 1);
                t.places.push(Place { url: address, title, scroll: 0 });
                if t.places.len() > 60 {
                    t.places.remove(0);
                }
                t.at = t.places.len() - 1;
            }
        }
        if to.is_none()
            && let Some(y) = url::fragment(&t.places[t.at].url).and_then(|f| mark(&page, &url::decode(f)))
        {
            t.scroll = y;
        }
        t.page = page;
        t.serial = serial;
        t.pending = None;
        if i == self.active && matches!(self.focus, Focus::Field(_)) {
            self.focus = Focus::Page;
        }
        self.hot = None;
        self.clamp();
    }

    /// A page is there. `address` is where it came from in the end.
    pub fn show(&mut self, tab: u32, serial: u32, address: &str, parts: Parts, drawn: Drawn) -> bool {
        let Some(i) = self.tabs.iter().position(|t| t.id == tab && t.pending.as_ref().is_some_and(|p| p.serial == serial)) else { return false };
        let to = self.tabs[i].pending.as_ref().and_then(|p| p.to);
        // The place on the page that was asked for survives being sent elsewhere.
        let mut address = String::from(address);
        if let Some(f) = self.tabs[i].pending.as_ref().and_then(|p| url::fragment(&p.url))
            && url::fragment(&address).is_none()
        {
            address = alloc::format!("{address}#{f}");
        }
        self.arrive(i, address, to, Page::new(parts, drawn), serial);
        true
    }

    /// A page did not come.
    pub fn failed(&mut self, tab: u32, serial: u32, why: &str) -> bool {
        let Some(i) = self.tabs.iter().position(|t| t.id == tab && t.pending.as_ref().is_some_and(|p| p.serial == serial)) else { return false };
        let (to, address) = self.tabs[i].pending.as_ref().map(|p| (p.to, p.url.clone())).unwrap_or_default();
        let page = self.error_page(&address, why);
        self.arrive(i, address, to, page, serial);
        true
    }

    /// The same page again with more of it there (pictures), or at another width. What is being read stays
    /// where it is.
    pub fn more(&mut self, tab: u32, serial: u32, pics: Option<Vec<Option<Arc<Image>>>>, drawn: Drawn) -> bool {
        let shown = self.tab().id == tab;
        let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab && t.serial == serial) else { return false };
        let text = |l: &Layout| l.items.iter().enumerate().filter(|(_, i)| matches!(i.what, What::Text { .. })).map(|(_, i)| i.r.y).collect::<Vec<i32>>();
        if t.scroll > 0 && t.page.drawn.layout.width == drawn.layout.width {
            let (old, new) = (text(&t.page.drawn.layout), text(&drawn.layout));
            if let Some((a, b)) = old.iter().zip(&new).find(|(a, _)| **a >= t.scroll) {
                t.scroll += b - a;
            }
        } else {
            let (old, new) = (t.page.drawn.layout.height.max(1) as i64, drawn.layout.height as i64);
            t.scroll = (t.scroll as i64 * new / old) as i32;
        }
        if let Some(p) = pics {
            t.page.parts.pics = p;
        }
        t.page.drawn = drawn;
        self.clamp();
        shown
    }

    /// What the page on screen (or in tab `tab`) is made of.
    pub fn parts(&self, tab: u32, serial: u32) -> Option<Parts> {
        self.tabs.iter().find(|t| t.id == tab && t.serial == serial).map(|t| t.page.parts.clone())
    }

    /// The window's content is `w` x `h` now. Pages that no longer fit have to be laid out again.
    pub fn resize(&mut self, w: i32, h: i32) -> Vec<VexaReq> {
        let area = self.area(w, h);
        let new = ((area.w - self.bar_w()).max(100), area.h);
        let old = core::mem::replace(&mut self.size, new);
        let mut out = Vec::new();
        if old.0 != new.0 {
            self.refresh_start();
            out = self.tabs.iter().filter(|t| t.places[t.at].url != START).map(|t| VexaReq::Again { tab: t.id, serial: t.serial }).collect();
        }
        self.clamp();
        out
    }

    fn clamp(&mut self) {
        let h = self.size.1;
        for t in &mut self.tabs {
            t.scroll = t.scroll.clamp(0, (t.page.drawn.layout.height - h).max(0));
        }
    }

    pub fn scroll(&self) -> i32 {
        self.tab().scroll
    }

    // ---- Where things are ----

    fn bar_w(&self) -> i32 {
        12 * self.u
    }

    fn strip_h(&self) -> i32 {
        34 * self.u
    }

    /// The page's part of the window.
    fn area(&self, w: i32, h: i32) -> Rect {
        let top = self.strip_h() + 44 * self.u;
        Rect::new(0, top, w, (h - top).max(1))
    }

    fn tab_rect(&self, i: usize, w: i32) -> Rect {
        let u = self.u;
        let room = w - 44 * u;
        let tw = (room / self.tabs.len().max(1) as i32).min(210 * u);
        Rect::new(6 * u + i as i32 * tw, 5 * u, tw - 4 * u, self.strip_h() - 5 * u)
    }

    fn new_tab_rect(&self, w: i32) -> Rect {
        let last = self.tab_rect(self.tabs.len() - 1, w);
        Rect::new(last.right() + 4 * self.u, 6 * self.u, 28 * self.u, 26 * self.u)
    }

    fn tool(&self, hot: Hot, w: i32) -> Rect {
        let u = self.u;
        let b = |i: i32| Rect::new(6 * u + i * 36 * u, self.strip_h() + 6 * u, 32 * u, 32 * u);
        match hot {
            Hot::Back => b(0),
            Hot::Forward => b(1),
            Hot::Reload => b(2),
            Hot::Home => b(3),
            Hot::Star => Rect::new(w - 40 * u, self.strip_h() + 6 * u, 32 * u, 32 * u),
            _ => Rect::new(154 * u, self.strip_h() + 5 * u, (w - 154 * u - 46 * u).max(60 * u), 34 * u),
        }
    }

    /// The scroll bar's handle.
    fn handle(&self, area: Rect) -> Option<Rect> {
        let t = self.tab();
        let all = t.page.drawn.layout.height.max(1) as i64;
        if all <= area.h as i64 {
            return None;
        }
        let h = (area.h as i64 * area.h as i64 / all).max(30 * self.u as i64) as i32;
        let y = (area.h - h) as i64 * t.scroll as i64 / (all - area.h as i64);
        Some(Rect::new(area.right() - self.bar_w(), area.y + y as i32, self.bar_w(), h))
    }

    fn hit(&self, x: i32, y: i32, w: i32, h: i32) -> Option<Hot> {
        for i in 0..self.tabs.len() {
            let r = self.tab_rect(i, w);
            if r.contains(x, y) {
                return Some(if x >= r.right() - 26 * self.u && (i == self.active || r.w > 90 * self.u) { Hot::CloseTab(i) } else { Hot::Tab(i) });
            }
        }
        if self.new_tab_rect(w).contains(x, y) {
            return Some(Hot::NewTab);
        }
        for t in [Hot::Back, Hot::Forward, Hot::Reload, Hot::Home, Hot::Star, Hot::Address] {
            if self.tool(t, w).contains(x, y) {
                return Some(t);
            }
        }
        let area = self.area(w, h);
        if !area.contains(x, y) {
            return None;
        }
        if x >= area.right() - self.bar_w() {
            return Some(Hot::Bar);
        }
        let t = self.tab();
        let (px, py) = (x - area.x, y - area.y + t.scroll);
        let near = 2 * self.u;
        t.page.drawn.layout.items.iter().rev().find_map(|i| match i.what {
            What::Field(f) if i.r.contains(px, py) => Some(Hot::Field(f)),
            What::Text { .. } | What::Image(_) if i.link != NONE && i.r.inset(-near).contains(px, py) => Some(Hot::Link(i.link)),
            _ => None,
        })
    }

    // ---- Input ----

    /// The pointer moved. True if something looks different now.
    pub fn hover(&mut self, at: Option<(i32, i32)>, w: i32, h: i32) -> bool {
        let new = at.and_then(|(x, y)| self.hit(x, y, w, h));
        core::mem::replace(&mut self.hot, new) != new
    }

    pub fn click(&mut self, x: i32, y: i32, w: i32, h: i32) -> Option<VexaReq> {
        self.note.clear();
        self.keep_field();
        let hot = self.hit(x, y, w, h);
        if hot != Some(Hot::Address) {
            self.focus = Focus::Page;
        }
        match hot? {
            Hot::Back => return self.step(-1),
            Hot::Forward => return self.step(1),
            Hot::Reload => return self.reload(),
            Hot::Home => return self.load(String::from(START), None),
            Hot::Star => return self.star(),
            Hot::Address => {
                if self.focus == Focus::Address {
                    self.edit.all = false;
                    self.edit.at = self.edit.text.len();
                } else {
                    self.focus_address();
                }
            }
            Hot::NewTab => self.new_tab(),
            Hot::Tab(i) => {
                self.active = i;
                if self.address() == START {
                    self.focus_address();
                }
            }
            Hot::CloseTab(i) => self.close_tab(i),
            Hot::Bar => {
                let area = self.area(w, h);
                if let Some(b) = self.handle(area) {
                    let all = self.tab().page.drawn.layout.height - area.h;
                    let at = (y - area.y - b.h / 2).clamp(0, area.h - b.h) as i64;
                    self.tab_mut().scroll = (at * all as i64 / (area.h - b.h).max(1) as i64) as i32;
                }
            }
            Hot::Link(l) => {
                let to = self.tab().page.parts.doc.links.get(l as usize)?.clone();
                return self.load(to, None);
            }
            Hot::Field(f) => return self.press_field(f),
        }
        None
    }

    fn press_field(&mut self, i: usize) -> Option<VexaReq> {
        let page = &mut self.tab_mut().page;
        let doc = page.parts.doc.clone();
        let f = doc.fields.get(i)?;
        match f.kind {
            FieldKind::Submit => return self.submit(i),
            FieldKind::Check => page.values[i].1 ^= true,
            FieldKind::Radio => {
                for (o, v) in doc.fields.iter().zip(&mut page.values) {
                    if o.kind == FieldKind::Radio && o.form == f.form && o.name == f.name {
                        v.1 = false;
                    }
                }
                page.values[i].1 = true;
            }
            FieldKind::Select => {
                // The next choice with every click.
                let at = f.options.iter().position(|o| o.0 == page.values[i].0).map_or(0, |p| p + 1);
                if let Some(o) = f.options.get(at % f.options.len().max(1)) {
                    page.values[i].0 = o.0.clone();
                }
            }
            FieldKind::Text | FieldKind::Password => {
                self.edit = Edit::new(&page.values[i].0, false);
                self.focus = Focus::Field(i);
            }
            FieldKind::Hidden => {}
        }
        None
    }

    /// What was typed so far goes into the page.
    fn keep_field(&mut self) {
        if let Focus::Field(i) = self.focus {
            let s = self.edit.string();
            if let Some(v) = self.tab_mut().page.values.get_mut(i) {
                v.0 = s;
            }
        }
    }

    fn submit(&mut self, by: usize) -> Option<VexaReq> {
        self.keep_field();
        let page = &self.tab().page;
        match page.parts.doc.submit(by, &|i| page.values.get(i).cloned().unwrap_or_default()) {
            Ok(to) => self.load(to, None),
            Err(why) => {
                self.note = String::from(why);
                None
            }
        }
    }

    /// The next field to type into, for Tab.
    fn next_field(&mut self, back: bool) {
        self.keep_field();
        let fields = &self.tab().page.parts.doc.fields;
        let on: Vec<usize> = fields.iter().enumerate().filter(|(_, f)| matches!(f.kind, FieldKind::Text | FieldKind::Password)).map(|(i, _)| i).collect();
        let now = if let Focus::Field(i) = self.focus { on.iter().position(|o| *o == i) } else { None };
        let next = match (now, back) {
            (None, false) => on.first(),
            (None, true) => on.last(),
            (Some(i), false) => on.get(i + 1),
            (Some(i), true) => i.checked_sub(1).and_then(|i| on.get(i)),
        };
        match next.copied() {
            Some(i) => {
                let _ = self.press_field(i);
                // Bring it into view.
                let (h, t) = (self.size.1, self.tab_mut());
                if let Some(r) = t.page.drawn.layout.items.iter().find(|x| x.what == What::Field(i)).map(|x| x.r)
                    && (r.y < t.scroll || r.bottom() > t.scroll + h)
                {
                    t.scroll = r.y - h / 3;
                }
                self.clamp();
            }
            None => self.focus_address(),
        }
    }

    pub fn key(&mut self, k: KeyIn) -> Option<VexaReq> {
        self.note.clear();
        match k {
            KeyIn::Ctrl('l') => {
                self.keep_field();
                self.focus_address();
                return None;
            }
            KeyIn::Ctrl('t') => {
                self.keep_field();
                self.new_tab();
                return None;
            }
            KeyIn::Ctrl('w') => {
                self.close_tab(self.active);
                return None;
            }
            KeyIn::Ctrl('r') => return self.reload(),
            KeyIn::Ctrl('d') => return self.star(),
            KeyIn::Tab | KeyIn::BackTab => {
                self.next_field(k == KeyIn::BackTab);
                return None;
            }
            _ => {}
        }
        match self.focus {
            Focus::Address => match k {
                KeyIn::Enter => {
                    let to = url::typed(&self.edit.string())?;
                    self.load(to, None)
                }
                KeyIn::Escape => {
                    self.focus = Focus::Page;
                    None
                }
                KeyIn::Down | KeyIn::PageDown | KeyIn::Up | KeyIn::PageUp => {
                    self.move_page(k);
                    None
                }
                _ => {
                    self.edit.key(k);
                    None
                }
            },
            Focus::Field(i) => match k {
                KeyIn::Enter => self.submit(i),
                KeyIn::Escape => {
                    self.keep_field();
                    self.focus = Focus::Page;
                    None
                }
                KeyIn::Down | KeyIn::PageDown | KeyIn::Up | KeyIn::PageUp => {
                    self.move_page(k);
                    None
                }
                _ => {
                    self.edit.key(k);
                    self.keep_field();
                    None
                }
            },
            Focus::Page => match k {
                KeyIn::Backspace => self.step(-1),
                KeyIn::Escape if self.loading() => self.reload(),
                _ => {
                    self.move_page(k);
                    None
                }
            },
        }
    }

    fn move_page(&mut self, k: KeyIn) {
        let (line, page) = (40 * self.u, (self.size.1 - 60 * self.u).max(40));
        let t = self.tab_mut();
        t.scroll = match k {
            KeyIn::Down => t.scroll + line,
            KeyIn::Up => t.scroll - line,
            KeyIn::PageDown | KeyIn::Char(' ') => t.scroll + page,
            KeyIn::PageUp => t.scroll - page,
            KeyIn::Home => 0,
            KeyIn::End => i32::MAX / 2,
            _ => t.scroll,
        };
        self.clamp();
    }

    pub fn wheel(&mut self, rows: i32) -> bool {
        let old = self.tab().scroll;
        self.tab_mut().scroll += rows * 60 * self.u;
        self.clamp();
        self.tab().scroll != old
    }

    // ---- Drawing ----

    pub fn render(&self, c: &mut Canvas) {
        let (w, h) = (c.width() as i32, c.height() as i32);
        let (u, p, all) = (self.u, &self.p, c.bounds());
        let area = self.area(w, h);
        c.fill(Rect::new(0, 0, w, self.strip_h()), p.side);
        c.fill(Rect::new(0, self.strip_h(), w, 44 * u), p.panel);
        for (i, t) in self.tabs.iter().enumerate() {
            let r = self.tab_rect(i, w);
            let on = i == self.active;
            let back = if on { p.panel } else if matches!(self.hot, Some(Hot::Tab(t) | Hot::CloseTab(t)) if t == i) { p.card_hover } else { p.card };
            c.fill_round(Rect::new(r.x, r.y, r.w, r.h + 8 * u), 8 * u, back, Rect::new(0, 0, w, self.strip_h()));
            if on {
                c.fill_round(Rect::new(r.x + 10 * u, r.y, r.w - 20 * u, 2 * u), u, VIOLET, all);
            }
            let title = &t.places[t.at].title;
            let title = if t.pending.is_some() { "Loading..." } else if title.is_empty() { url::host(&t.places[t.at].url) } else { title };
            let closes = on || r.w > 90 * u;
            let room = Rect::new(r.x + 10 * u, r.y, r.w - if closes { 36 * u } else { 14 * u }, r.h);
            c.label_left(room, Face::Small, u, if on { p.ink } else { p.dim }, title, all);
            if closes {
                let x = Rect::new(r.right() - 26 * u, r.y, 24 * u, r.h);
                c.icon_center(x, Icon::X, 14, u, if self.hot == Some(Hot::CloseTab(i)) { p.danger } else { p.dim }, all);
            }
        }
        self.tool_button(c, self.new_tab_rect(w), Icon::Plus, Hot::NewTab, true);
        let t = self.tab();
        self.tool_button(c, self.tool(Hot::Back, w), Icon::ArrowLeft, Hot::Back, t.at > 0);
        self.tool_button(c, self.tool(Hot::Forward, w), Icon::ArrowRight, Hot::Forward, t.at + 1 < t.places.len());
        self.tool_button(c, self.tool(Hot::Reload, w), if self.loading() { Icon::X } else { Icon::RefreshCw }, Hot::Reload, true);
        self.tool_button(c, self.tool(Hot::Home, w), Icon::House, Hot::Home, true);
        let star = self.tool(Hot::Star, w);
        self.tool_button(c, star, Icon::Star, Hot::Star, self.address() != START);
        if self.starred() {
            c.icon_center(star, Icon::Star, 18, u, VIOLET, all);
            c.fill_round(Rect::new(star.x + 13 * u, star.bottom() - 4 * u, 6 * u, 2 * u), u, VIOLET, all);
        }
        self.address_field(c, self.tool(Hot::Address, w));

        self.page(c, area);

        // Notes at the bottom: where a link leads, how loading goes.
        let note = match (&t.pending, self.hot) {
            _ if !self.note.is_empty() => Some((self.note.as_str(), p.warn)),
            (Some(n), _) => Some((n.note.as_str(), p.ink)),
            (None, Some(Hot::Link(l))) => t.page.parts.doc.links.get(l as usize).map(|l| (l.as_str(), p.dim)),
            _ => None,
        };
        if let Some((s, ink)) = note {
            let s = label_fit(Face::Small, u, s, w * 2 / 3);
            let r = Rect::new(0, h - 26 * u, label_width(Face::Small, u, &s) + 20 * u, 26 * u);
            c.fill_round(r, 6 * u, p.card, all);
            c.ring(r, 6 * u, u, p.edge, all);
            c.label_left(Rect::new(r.x + 10 * u, r.y, r.w, r.h), Face::Small, u, ink, &s, all);
        }
        if self.loading() {
            c.fill(Rect::new(0, area.y - 2 * u, w * 2 / 5, 2 * u), VIOLET);
        } else {
            c.fill(Rect::new(0, area.y - u, w, u), p.edge);
        }
    }

    fn tool_button(&self, c: &mut Canvas, r: Rect, icon: Icon, hot: Hot, on: bool) {
        let (u, p, all) = (self.u, &self.p, c.bounds());
        if on && self.hot == Some(hot) {
            c.fill_round(r, 8 * u, p.button_hover, all);
        }
        c.icon_center(r, icon, 18, u, if on { p.ink } else { mix(p.panel, p.dim, 110) }, all);
    }

    fn address_field(&self, c: &mut Canvas, r: Rect) {
        let (u, p, all) = (self.u, &self.p, c.bounds());
        let focus = self.focus == Focus::Address;
        c.fill_round(r, r.h / 2, p.field, all);
        c.ring(r, r.h / 2, if focus { 2 * u } else { u }, if focus { VIOLET } else { p.edge }, all);
        let a = self.address();
        let (icon, tint) = if a == START {
            (Icon::Search, p.dim)
        } else if url::is_secure(a) {
            (Icon::Lock, p.ok)
        } else {
            (Icon::TriangleAlert, p.warn)
        };
        c.icon_center(Rect::new(r.x + 6 * u, r.y, 26 * u, r.h), icon, 14, u, tint, all);
        let mut text = Rect::new(r.x + 34 * u, r.y, r.w - 46 * u, r.h);
        if focus {
            self.edit.draw(c, text, u, p.ink, false, true, all);
            return;
        }
        if a != START && !url::is_secure(a) {
            text.x = c.label(text.x, r.y + (r.h - label_height(Face::Small, u)) / 2, Face::Small, u, p.warn, "Not encrypted", all) + 10 * u;
            text.w = r.right() - 12 * u - text.x;
        }
        let shown = if a == START { "Search or type an address" } else { a.strip_prefix("https://").unwrap_or(a) };
        c.label_left(text, Face::Body, u, if a == START { p.dim } else { p.ink }, shown, all);
    }

    fn page(&self, c: &mut Canvas, area: Rect) {
        let (u, p) = (self.u, &self.p);
        let t = self.tab();
        let l = &t.page.drawn.layout;
        let clip = Rect::new(area.x, area.y, area.w - self.bar_w(), area.h).intersect(&c.bounds());
        c.fill(area, l.background);
        let doc = &t.page.parts.doc;
        for i in &l.items {
            let r = i.r.offset(area.x, area.y - t.scroll);
            if r.y >= clip.bottom() || r.bottom() <= clip.y {
                continue;
            }
            match &i.what {
                What::Text { face, color, text, under, strike } => {
                    let lit = i.link != NONE && self.hot == Some(Hot::Link(i.link));
                    let w = c.label(r.x, r.y, *face, u, *color, text, clip) - r.x;
                    if *under != lit {
                        c.fill_clipped(Rect::new(r.x, r.bottom() - 2 * u, w.min(r.w), u), *color, clip);
                    }
                    if *strike {
                        c.fill_clipped(Rect::new(r.x, r.y + r.h * 11 / 20, w.min(r.w), u), *color, clip);
                    }
                }
                What::Box { fill, edge, round } => {
                    if let Some(f) = fill {
                        if *round { c.fill_round(r, (6 * u).min(r.h / 2), *f, clip) } else { c.fill_clipped(r, *f, clip) }
                    }
                    let sides = [Rect::new(r.x, r.y, r.w, u), Rect::new(r.right() - u, r.y, u, r.h), Rect::new(r.x, r.bottom() - u, r.w, u), Rect::new(r.x, r.y, u, r.h)];
                    if *round && edge.iter().all(|e| e.is_some() && *e == edge[0]) {
                        c.ring(r, (6 * u).min(r.h / 2), u, edge[0].unwrap_or(p.edge), clip);
                    } else {
                        for (s, e) in sides.into_iter().zip(edge) {
                            if let Some(e) = e {
                                c.fill_clipped(s, *e, clip);
                            }
                        }
                    }
                }
                What::Image(n) => match t.page.drawn.pics.get(*n).and_then(Option::as_ref) {
                    Some(pic) => c.blit(pic, pic.bounds(), r.x, r.y, clip),
                    None if r.w > 24 * u && r.h > 16 * u => {
                        c.tint(r, rgb(0x80, 0x80, 0x90), 40, clip);
                        c.label_left(Rect::new(r.x + 6 * u, r.y, r.w - 10 * u, r.h), Face::Small, u, rgb(0x70, 0x70, 0x80), &doc.images[*n].alt, clip.intersect(&r));
                    }
                    None => {}
                },
                What::Field(n) => self.field(c, *n, r, &t.page, clip),
            }
        }
        let bar = Rect::new(area.right() - self.bar_w(), area.y, self.bar_w(), area.h);
        c.fill(bar, p.side);
        if let Some(b) = self.handle(area) {
            c.fill_round(b.inset(3 * u), 3 * u, if self.hot == Some(Hot::Bar) { VIOLET } else { p.button_hover }, bar);
        }
    }

    fn field(&self, c: &mut Canvas, n: usize, r: Rect, page: &Page, clip: Rect) {
        let u = self.u;
        let (Some(f), Some((value, ticked))) = (page.parts.doc.fields.get(n), page.values.get(n)) else { return };
        let (paper, ink, faint, edge) = (rgb(0xFF, 0xFF, 0xFF), rgb(0x1B, 0x1D, 0x26), rgb(0x78, 0x7B, 0x8C), rgb(0xA6, 0xA9, 0xB8));
        let focus = self.focus == Focus::Field(n);
        let hot = self.hot == Some(Hot::Field(n));
        match f.kind {
            FieldKind::Submit => {
                c.fill_round(r, 7 * u, if hot { rgb(0x7C, 0x3A, 0xED) } else { rgb(0x6D, 0x4A, 0xE0) }, clip);
                c.label_center(r, Face::Strong, u, paper, &f.hint, clip);
            }
            FieldKind::Check | FieldKind::Radio => {
                let radius = if f.kind == FieldKind::Radio { r.w / 2 } else { 4 * u };
                c.fill_round(r, radius, if *ticked { VIOLET } else { paper }, clip);
                c.ring(r, radius, u, if hot { VIOLET } else { edge }, clip);
                if *ticked {
                    c.icon_center(r, Icon::Check, 14, u, paper, clip);
                }
            }
            _ => {
                c.fill_round(r, 7 * u, paper, clip);
                c.ring(r, 7 * u, if focus { 2 * u } else { u }, if focus || hot { VIOLET } else { edge }, clip);
                let text = Rect::new(r.x + 10 * u, r.y, r.w - 20 * u, r.h);
                if f.kind == FieldKind::Select {
                    let label = f.options.iter().find(|o| o.0 == *value).map_or("", |o| &o.1);
                    c.label_left(Rect::new(text.x, text.y, text.w - 16 * u, text.h), Face::Body, u, ink, label, clip);
                    c.icon_center(Rect::new(r.right() - 26 * u, r.y, 22 * u, r.h), Icon::ChevronDown, 14, u, faint, clip);
                } else if focus {
                    self.edit.draw(c, text, u, ink, f.kind == FieldKind::Password, true, clip);
                } else if value.is_empty() {
                    c.label_left(text, Face::Body, u, faint, &f.hint, clip);
                } else {
                    Edit::new(value, false).draw(c, text, u, ink, f.kind == FieldKind::Password, false, clip);
                }
            }
        }
    }

    /// Where the buttons, and the links and fields that can be seen, are (for the tests).
    pub fn describe(&self, w: i32, h: i32, (dx, dy): (i32, i32)) -> String {
        let mut out = Vec::new();
        let mut add = |name: &str, r: Rect| out.push(alloc::format!("{name} at ({}, {})", dx + r.x + r.w / 2, dy + r.y + r.h / 2));
        for (n, t) in [("back", Hot::Back), ("forward", Hot::Forward), ("reload", Hot::Reload), ("home", Hot::Home), ("star", Hot::Star), ("address", Hot::Address)] {
            add(n, self.tool(t, w));
        }
        add("new tab", self.new_tab_rect(w));
        for i in 0..self.tabs.len() {
            let r = self.tab_rect(i, w);
            add(&alloc::format!("tab {}", i + 1), Rect::new(r.x, r.y, r.w / 2, r.h));
        }
        let (area, t) = (self.area(w, h), self.tab());
        for i in &t.page.drawn.layout.items {
            let r = i.r.offset(area.x, area.y - t.scroll);
            if !area.contains(r.x + r.w / 2, r.y + r.h / 2) {
                continue;
            }
            match &i.what {
                What::Text { text, .. } if i.link != NONE && !text.contains(" at (") => add(&alloc::format!("[{}]", text.trim()), r),
                What::Field(f) => add(&alloc::format!("<{}>", t.page.parts.doc.fields[*f].name), r),
                _ => {}
            }
        }
        out.truncate(60);
        out.join(", ")
    }

    /// The page as text (for the tests).
    pub fn text(&self) -> String {
        let l = &self.tab().page.drawn.layout;
        l.items.iter().filter_map(|i| if let What::Text { text, .. } = &i.what { Some(text.trim()) } else { None }).collect::<Vec<_>>().join(" | ")
    }

    /// (items, pictures shown, height) of the page on screen.
    pub fn numbers(&self) -> (usize, usize, i32) {
        let d = &self.tab().page.drawn;
        (d.layout.items.len(), d.pics.iter().flatten().count(), d.layout.height)
    }
}

/// Where the place called `name` is on a page.
fn mark(page: &Page, name: &str) -> Option<i32> {
    let doc = &page.parts.doc;
    page.drawn.layout.marks.iter().find(|(n, _)| doc.attr(*n, "id") == Some(name) || doc.attr(*n, "name") == Some(name)).map(|m| m.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: i32 = 900;
    const H: i32 = 600;

    fn arrive(v: &mut Vexa, r: Option<VexaReq>, html: &str) -> String {
        let Some(VexaReq::Load { tab, serial, url }) = r else { panic!("no request: {r:?}") };
        let parts = Parts::local(html, &url);
        let d = parts.draw(v.page_width().0, 1);
        assert!(v.wants(tab, serial) && v.show(tab, serial, &url, parts, d));
        url
    }

    fn click(v: &mut Vexa, what: &str) -> Option<VexaReq> {
        let all = v.describe(W, H, (0, 0));
        let at = all.split(&alloc::format!("{what} at (")).nth(1).unwrap_or_else(|| panic!("no {what} in {all}"));
        let (x, y) = at.split(')').next().unwrap().split_once(", ").unwrap();
        v.click(x.parse().unwrap(), y.parse().unwrap(), W, H)
    }

    fn typed(v: &mut Vexa, s: &str) {
        for c in s.chars() {
            assert_eq!(v.key(KeyIn::Char(c)), None);
        }
    }

    fn new() -> Vexa {
        let mut v = Vexa::new(1);
        v.resize(W, H);
        v
    }

    #[test]
    fn browsing_goes_forth_and_back() {
        let mut v = new();
        assert_eq!((v.address(), v.title().as_str()), (START, "Vexa"));
        typed(&mut v, "nova.test/one");
        let r = v.key(KeyIn::Enter);
        assert!(v.loading());
        assert_eq!(arrive(&mut v, r, "<title>One</title><a href=two#deep>next</a><p style='margin:3000px 0'>x"), "https://nova.test/one");
        assert_eq!((v.title().as_str(), v.loading()), ("One - Vexa", false));
        v.key(KeyIn::Down);
        assert_eq!(v.scroll(), 40);
        v.key(KeyIn::Home);
        let r = click(&mut v, "[next]");
        arrive(&mut v, r, "<title>Two</title><p style='margin:2000px 0'>a<h2 id=deep>Deep</h2><p style='margin-top:2000px'>b<a href='#deep'>up</a>");
        assert!(v.scroll() > 1900, "the place on the page that the link named: {}", v.scroll());
        v.key(KeyIn::End);
        let end = v.scroll();
        assert_eq!(click(&mut v, "[up]"), None, "on the same page nothing is loaded");
        assert!(v.scroll() < end);
        let r = v.key(KeyIn::Backspace);
        assert_eq!(arrive(&mut v, r, "<title>One</title>"), "https://nova.test/one");
        let r = click(&mut v, "forward");
        assert_eq!(arrive(&mut v, r, "<title>Two</title>"), "https://nova.test/two#deep");
        assert_eq!(click(&mut v, "forward"), None);
    }

    #[test]
    fn late_and_failed_answers() {
        let mut v = new();
        let a = v.go("https://a.test/");
        let b = v.go("https://b.test/");
        let Some(VexaReq::Load { tab, serial, .. }) = a else { panic!() };
        assert!(!v.wants(tab, serial), "the first one is not wanted any more");
        assert!(!v.failed(tab, serial, "late") && v.loading());
        let Some(VexaReq::Load { tab, serial, .. }) = b else { panic!() };
        assert!(v.failed(tab, serial, "no <network>"));
        assert!(v.text().contains("no <network>") && v.address() == "https://b.test/" && !v.loading());
        let r = click(&mut v, "[Try again]");
        assert_eq!(arrive(&mut v, r, "ok"), "https://b.test/");
        // Stopping.
        let _ = v.go("https://c.test/");
        assert_eq!(click(&mut v, "reload"), None);
        assert!(!v.loading() && v.address() == "https://b.test/");
    }

    #[test]
    fn searching_and_forms() {
        let mut v = new();
        let _ = click(&mut v, "<q>");
        typed(&mut v, "nova os");
        assert_eq!(v.key(KeyIn::Enter).map(|r| if let VexaReq::Load { url, .. } = r { url } else { String::new() }).unwrap(), "https://html.duckduckgo.com/html/?q=nova+os");
        let r = v.go("https://f.test/");
        arrive(&mut v, r, "<form action=/s><input name=a><input name=t type=checkbox><input name=r type=radio value=1 checked><input name=r type=radio value=2><select name=o><option>x<option>y</select><input type=submit name=b value=Go></form>");
        v.key(KeyIn::Tab);
        typed(&mut v, "1&2");
        let _ = click(&mut v, "<t>");
        let _ = click(&mut v, "<o>");
        let r = click(&mut v, "<b>");
        assert_eq!(arrive(&mut v, r, "<form method=post><input name=p type=submit></form>"), "https://f.test/s?a=1%262&t=on&r=1&o=y&b=Go");
        assert_eq!(click(&mut v, "<p>"), None);
        let mut c = Canvas::new(W as usize, H as usize, 0);
        v.render(&mut c);
        assert!(v.note.contains("POST"));
    }

    #[test]
    fn tabs_and_bookmarks() {
        let mut v = new();
        let r = v.go("https://a.test/");
        arrive(&mut v, r, "<title>A page</title>");
        let saved = click(&mut v, "star");
        assert!(matches!(&saved, Some(VexaReq::Bookmarks(t)) if t.ends_with("https://a.test/ A page\n")), "{saved:?}");
        v.key(KeyIn::Ctrl('t'));
        assert_eq!(v.tab_count(), 2);
        assert!(v.text().contains("A page"), "new tabs show the bookmarks");
        let r = click(&mut v, "[A page]");
        arrive(&mut v, r, "<title>B</title>");
        let _ = click(&mut v, "tab 1");
        assert_eq!(v.page_title(), "A page");
        v.key(KeyIn::Ctrl('w'));
        v.key(KeyIn::Ctrl('w'));
        assert_eq!((v.tab_count(), v.address()), (1, START), "there is always one");
        v.set_bookmarks("https://x.test/a Name of it\njavascript:x bad\n\nhttp://y.test/");
        assert_eq!(v.bookmarks_text(), "https://x.test/a Name of it\nhttp://y.test/ y.test\n");
        for _ in 0..30 {
            v.new_tab();
        }
        assert_eq!(v.tab_count(), MAX_TABS);
        for (w, h) in [(300, 200), (1600, 900)] {
            v.resize(w, h);
            let mut c = Canvas::new(w as usize, h as usize, 0);
            v.render(&mut c);
        }
    }

    #[test]
    fn pictures_arrive_later_without_moving_the_text() {
        let mut v = new();
        let r = v.go("https://p.test/");
        let Some(VexaReq::Load { tab, serial, .. }) = r else { panic!() };
        arrive(&mut v, r.clone(), "<img src=a.png><p style='margin:900px 0'>one<p>two<p style='margin:900px 0'>three");
        v.key(KeyIn::PageDown);
        v.key(KeyIn::PageDown);
        let before = v.scroll();
        let mut parts = v.parts(tab, serial).unwrap();
        parts.pics[0] = Some(Arc::new(Image { w: 100, h: 300, px: alloc::vec![0xFF0000; 30_000] }));
        let d = parts.draw(v.page_width().0, 1);
        assert!(v.more(tab, serial, Some(parts.pics.clone()), d));
        assert!((290..=320).contains(&(v.scroll() - before)), "{} {before}", v.scroll());
        v.key(KeyIn::Home);
        let mut c = Canvas::new(W as usize, H as usize, 0);
        v.render(&mut c);
        assert_eq!(c.get(60, 200), Some(0xFF0000), "the picture is drawn");
        let again = v.resize(700, H);
        assert_eq!(again, [VexaReq::Again { tab, serial }], "{}", again.len());
    }
}
