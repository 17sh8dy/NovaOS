//! First-run setup ("Let's get you started"): the pages a new Nova walks through once.
//!
//! Nothing here is a second copy of a setting: every choice is made on the same rows as in Settings and
//! goes straight into the settings, so a power cut in the middle loses nothing. What setup itself
//! remembers is only [`Progress`]: which page, finished or not, put off or not.

use crate::catalog::APPS;
use crate::settings::{Appearance, Facts, Key, SetAct, Settings, VEXA, draw_row, offset_text, paragraph, row, row_height, row_widgets};
use crate::theme::{ACCENTS, Palette, Perf};
use crate::ui::{self, KeyIn, Kind, Widget};
use alloc::string::String;
use alloc::vec::Vec;
use nova_gfx::{Canvas, Color, Face, Icon, Rect, icon_side, label_height, label_width, mix, rgb};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Welcome,
    Browser,
    Apps,
    Personalize,
    Tips,
    Account,
    Ready,
}

pub const PAGES: [(Page, &str, Icon); 7] = [
    (Page::Welcome, "Welcome", Icon::Sparkles),
    (Page::Browser, "Browser", Icon::Compass),
    (Page::Apps, "Apps", Icon::LayoutGrid),
    (Page::Personalize, "Personalize", Icon::Palette),
    (Page::Tips, "Tips", Icon::Rocket),
    (Page::Account, "Account", Icon::ShieldCheck),
    (Page::Ready, "Ready", Icon::Check),
];

/// What is stored in `/system/setup`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Progress {
    pub step: usize,
    pub done: bool,
    /// "Set up later" was chosen: do not come up by itself again.
    pub later: bool,
}

impl Progress {
    pub fn parse(text: &str) -> Self {
        let mut p = Self::default();
        for line in text.lines() {
            match line.split_once('=').map(|(k, v)| (k.trim(), v.trim())) {
                Some(("step", v)) => p.step = v.parse::<usize>().unwrap_or(0).min(PAGES.len() - 1),
                Some(("done", v)) => p.done = v == "yes",
                Some(("later", v)) => p.later = v == "yes",
                _ => {}
            }
        }
        p
    }

    pub fn to_text(self) -> String {
        let yes = |b: bool| if b { "yes" } else { "no" };
        alloc::format!("# First-run setup: where it is (written by Nova)\nstep = {}\ndone = {}\nlater = {}\n", self.step, yes(self.done), yes(self.later))
    }

    /// Should setup come up by itself?
    pub fn pending(self) -> bool {
        !self.done && !self.later
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupAct {
    Next,
    Back,
    Later,
    Finish,
    Set(SetAct),
}

/// What a key or click did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetupOut {
    None,
    Redraw,
    /// A setting changed: save and apply it.
    Changed,
    /// Another page (true: forwards): save the progress.
    Moved(bool),
    /// A button for the kernel (the password card).
    Press(Key),
    Later,
    Finish,
}

pub struct Setup {
    pub s: Settings,
    pub facts: Facts,
    pub p: Palette,
    step: usize,
    scroll: i32,
    hover: Option<usize>,
    focus: Option<usize>,
    u: i32,
}

struct Layout {
    rows: Vec<(crate::settings::Row, Rect)>,
    widgets: Vec<Widget<SetupAct>>,
    /// Widgets of the page itself; the rest are the footer's.
    scrolled: usize,
    total_h: i32,
}

const TIPS: [(Icon, &str, &str); 6] = [
    (Icon::LayoutGrid, "Open anything", "Press the Windows key, or click Nova, and start typing a name."),
    (Icon::AppWindow, "Switch windows", "Alt+Tab goes through every open window, minimised ones too."),
    (Icon::Square, "Make room", "Double-click a title bar to fill the screen. Drag an edge to resize."),
    (Icon::MousePointer, "Right-click", "The desktop, icons, title bars, the taskbar and Files all have menus."),
    (Icon::Pencil, "Edit a file", "Select it in Files and press Ctrl+E. Del moves it to the Recycle Bin."),
    (Icon::Terminal, "Go deeper", "Type help in the Terminal. Shift+PageUp scrolls back."),
];

impl Setup {
    pub fn new(s: Settings, facts: Facts, p: Palette, step: usize, u: i32) -> Self {
        Self { s, facts, p, step: step.min(PAGES.len() - 1), scroll: 0, hover: None, focus: None, u }
    }

    pub fn step(&self) -> usize {
        self.step
    }

    pub fn page(&self) -> Page {
        PAGES[self.step].0
    }

    /// Size of the card on a `w` x `h` screen.
    pub fn size(w: i32, h: i32, u: i32) -> (i32, i32) {
        ((1040 * u).min(w - 40 * u), (660 * u).min(h - 40 * u))
    }

    /// The coloured panel with the steps on the left (nothing on narrow screens).
    fn side(&self, w: i32, h: i32) -> Rect {
        Rect::new(0, 0, if w >= 840 * self.u { 250 * self.u } else { 0 }, h)
    }

    /// The part that changes from page to page (and slides).
    pub fn body(&self, w: i32, h: i32) -> Rect {
        let u = self.u;
        let x = self.side(w, h).right();
        Rect::new(x, 0, w - x, h - 72 * u)
    }

    /// Below the page's title.
    fn content(&self, w: i32, h: i32) -> Rect {
        let u = self.u;
        let b = self.body(w, h);
        let top = 34 * u + label_height(Face::Title, u) + label_height(Face::Body, u) + 22 * u;
        Rect::new(b.x + 36 * u, top, b.w - 72 * u, b.h - top)
    }

    fn preview(&self, w: i32, h: i32) -> Rect {
        let u = self.u;
        let c = self.content(w, h);
        let pw = if c.w >= 620 * u { c.w * 45 / 100 } else { 0 };
        Rect::new(c.right() - pw, c.y, pw, pw * 10 / 16)
    }

    fn keys(&self) -> &'static [Key] {
        match self.page() {
            Page::Personalize => &[
                Key::Appearance,
                Key::Accent,
                Key::Wallpaper,
                Key::Perf,
                Key::Motion,
                Key::Density,
                Key::TaskbarPlace,
                Key::TaskbarLabels,
                Key::OneClick,
                Key::Pointer,
                Key::Clock,
                Key::TimeZone,
                Key::LockIdle,
                Key::Notify,
            ],
            _ => &[],
        }
    }

    /// Rectangles of the cards a page is made of.
    fn cards(&self, c: Rect, n: usize, cols: i32, h: i32) -> Vec<Rect> {
        let gap = 12 * self.u;
        let cw = (c.w - gap * (cols - 1)) / cols;
        (0..n as i32).map(|i| Rect::new(c.x + i % cols * (cw + gap), c.y - self.scroll + i / cols * (h + gap), cw, h)).collect()
    }

    fn layout(&self, w: i32, h: i32) -> Layout {
        let u = self.u;
        let c = self.content(w, h);
        let mut rows = Vec::new();
        let mut widgets: Vec<Widget<SetupAct>> = Vec::new();
        let mut bottom = c.y - self.scroll;
        match self.page() {
            Page::Welcome => {}
            Page::Browser => {
                let choices = self.facts.browser_choices();
                // Vexa first, then what is installed, then "decide later".
                let order: Vec<usize> = (1..choices.len()).chain([0]).collect();
                for (r, &i) in self.cards(c, order.len(), 1, 78 * u).iter().zip(&order) {
                    let on = if i == 0 { self.s.browser.is_empty() } else { choices[i].eq_ignore_ascii_case(&self.s.browser) };
                    widgets.push(Widget::new(*r, Kind::Card(on), &choices[i], SetupAct::Set(SetAct::Pick(Key::Browser, i))));
                    bottom = r.bottom();
                }
            }
            Page::Apps => {
                for (i, r) in self.cards(c, APPS.len(), 2, 72 * u).iter().enumerate() {
                    widgets.push(Widget::new(*r, Kind::Card(self.s.icons & 1 << i != 0), APPS[i].name, SetupAct::Set(SetAct::Flip(Key::AppIcon(i)))).enabled(APPS[i].removable));
                    bottom = r.bottom();
                }
            }
            Page::Personalize => {
                let pv = self.preview(w, h);
                let rw = if pv.w > 0 { pv.x - c.x - 20 * u } else { c.w };
                let mut y = c.y - self.scroll;
                for &key in self.keys() {
                    let r = row(key, &self.s, &self.facts);
                    let rect = Rect::new(c.x, y, rw, row_height(&r, rw, u));
                    for x in row_widgets(&r, rect, u) {
                        widgets.push(Widget { rect: x.rect, kind: x.kind, label: x.label, icon: x.icon, act: SetupAct::Set(x.act), enabled: x.enabled });
                    }
                    y = rect.bottom() + 8 * u;
                    rows.push((r, rect));
                }
                bottom = y;
            }
            Page::Tips => bottom = self.cards(c, TIPS.len(), 2, 104 * u).last().map_or(bottom, Rect::bottom),
            Page::Account => {
                let mut y = c.y - self.scroll;
                for key in [Key::Id, Key::Password, Key::RecoveryKey] {
                    let r = row(key, &self.s, &self.facts);
                    let rect = Rect::new(c.x, y, c.w, row_height(&r, c.w, u));
                    for x in row_widgets(&r, rect, u) {
                        // Creating a password is the point of this page, so that button stands out.
                        let kind = if key == Key::Password && !self.facts.password_set { Kind::Primary } else { x.kind };
                        widgets.push(Widget { rect: x.rect, kind, label: x.label, icon: x.icon, act: SetupAct::Set(x.act), enabled: x.enabled });
                    }
                    y = rect.bottom() + 8 * u;
                    rows.push((r, rect));
                }
                bottom = y + 110 * u;
            }
            Page::Ready => bottom = c.y - self.scroll + self.summary().len() as i32 * 46 * u,
        }
        let scrolled = widgets.len();
        // The footer.
        let b = self.body(w, h);
        let (bh, y) = (40 * u, h - 56 * u);
        let mut x = b.right() - 36 * u;
        let (label, act, icon) = match self.page() {
            Page::Welcome => ("Start", SetupAct::Next, Icon::ArrowRight),
            Page::Ready => ("Finish Setup", SetupAct::Finish, Icon::Check),
            Page::Account if !self.facts.password_set => ("Skip for now", SetupAct::Next, Icon::ArrowRight),
            _ => ("Next", SetupAct::Next, Icon::ArrowRight),
        };
        let bw = ui::button_w(u, label, true).max(130 * u);
        x -= bw;
        // On the account page the way on is there, but creating a password is the highlighted action.
        let kind = if label == "Skip for now" { Kind::Button } else { Kind::Primary };
        widgets.push(Widget::new(Rect::new(x, y, bw, bh), kind, label, act).icon(icon));
        if self.step > 0 {
            let bw = ui::button_w(u, "Back", true);
            x -= bw + 10 * u;
            widgets.push(Widget::new(Rect::new(x, y, bw, bh), Kind::Button, "Back", SetupAct::Back).icon(Icon::ArrowLeft));
        }
        if self.page() != Page::Ready {
            widgets.push(Widget::new(Rect::new(b.x + 28 * u, y, ui::button_w(u, "Set up later", false), bh), Kind::Quiet, "Set up later", SetupAct::Later));
        }
        Layout { rows, widgets, scrolled, total_h: bottom + self.scroll + 16 * u }
    }

    /// The last page's list: what was chosen, exactly as it is stored.
    pub fn summary(&self) -> Vec<(Icon, &'static str, String)> {
        let s = &self.s;
        let look = match s.appearance {
            Appearance::Dark => "Dark",
            Appearance::Light => "Light",
            Appearance::Auto => "Light by day, dark by night",
        };
        let browser = if s.browser.is_empty() {
            String::from("Decide later, in Settings")
        } else if self.facts.installed(&s.browser) {
            s.browser.clone()
        } else {
            alloc::format!("{}, once it is installed", s.browser)
        };
        let n = s.icons.count_ones();
        let perf = match s.perf {
            Perf::Balanced => "Balanced",
            Perf::Performance => "Performance",
            Perf::Quality => "Visual quality",
        };
        alloc::vec![
            (Icon::Palette, "Look", alloc::format!("{look}, {}, {} wallpaper", ACCENTS[s.accent.min(ACCENTS.len() - 1)].name, s.paper().name)),
            (Icon::Gauge, "Performance", alloc::format!("{perf}{}", if s.reduce_motion { ", reduced motion" } else { "" })),
            (Icon::Compass, "Browser", browser),
            (Icon::LayoutGrid, "Desktop", alloc::format!("{n} app{}", if n == 1 { "" } else { "s" })),
            (Icon::Clock, "Time", alloc::format!("{}, {} clock", offset_text(s.utc_offset_min), if s.clock_24h { "24-hour" } else { "12-hour" })),
            (Icon::Lock, "Password", String::from(if self.facts.password_set { "Set" } else { "Not set: the desktop opens without one" })),
            (
                Icon::KeyRound,
                "Recovery key",
                String::from(match (self.facts.password_set, self.facts.recovery_set) {
                    (true, true) => "Saved",
                    (true, false) => "None: a forgotten password cannot be reset",
                    _ => "Not needed without a password",
                })
            ),
        ]
    }

    /// The labelled controls in view, for the log.
    pub fn describe(&self, w: i32, h: i32, at: (i32, i32)) -> String {
        let l = self.layout(w, h);
        let c = self.content(w, h);
        let shown: Vec<Widget<SetupAct>> = l.widgets.into_iter().enumerate().filter(|(i, x)| *i >= l.scrolled || x.rect.y >= c.y && x.rect.bottom() <= c.bottom()).map(|(_, x)| x).collect();
        ui::describe(&shown, at)
    }

    fn go(&mut self, step: usize) {
        self.step = step;
        self.scroll = 0;
        self.focus = None;
        self.hover = None;
    }

    fn act(&mut self, a: SetupAct) -> SetupOut {
        match a {
            SetupAct::Next if self.step + 1 < PAGES.len() => {
                self.go(self.step + 1);
                SetupOut::Moved(true)
            }
            SetupAct::Next | SetupAct::Finish => SetupOut::Finish,
            SetupAct::Back if self.step > 0 => {
                self.go(self.step - 1);
                SetupOut::Moved(false)
            }
            SetupAct::Back => SetupOut::None,
            SetupAct::Later => SetupOut::Later,
            SetupAct::Set(SetAct::Press(k)) => SetupOut::Press(k),
            SetupAct::Set(s) if self.s.apply(s, &self.facts) => SetupOut::Changed,
            SetupAct::Set(_) => SetupOut::None,
        }
    }

    fn find(&self, l: &Layout, x: i32, y: i32, w: i32, h: i32) -> Option<usize> {
        // What has scrolled out of the content area cannot be clicked.
        let c = self.content(w, h);
        ui::at(&l.widgets, x, y).filter(|&i| i >= l.scrolled || y >= c.y - 4 * self.u && y < c.bottom())
    }

    pub fn click(&mut self, x: i32, y: i32, w: i32, h: i32) -> SetupOut {
        let l = self.layout(w, h);
        self.focus = None;
        match self.find(&l, x, y, w, h) {
            Some(i) => self.act(l.widgets[i].act),
            None => SetupOut::Redraw,
        }
    }

    /// Returns true if something lights up differently.
    pub fn hover(&mut self, at: Option<(i32, i32)>, w: i32, h: i32) -> bool {
        let l = self.layout(w, h);
        let now = at.and_then(|(x, y)| self.find(&l, x, y, w, h));
        core::mem::replace(&mut self.hover, now) != now
    }

    pub fn wheel(&mut self, rows: i32, w: i32, h: i32) -> bool {
        let max = (self.layout(w, h).total_h - self.content(w, h).bottom()).max(0);
        let to = (self.scroll + rows * 48 * self.u).clamp(0, max);
        core::mem::replace(&mut self.scroll, to) != to
    }

    pub fn key(&mut self, k: KeyIn, w: i32, h: i32) -> SetupOut {
        let l = self.layout(w, h);
        match k {
            KeyIn::Tab | KeyIn::BackTab | KeyIn::Down | KeyIn::Up | KeyIn::Left | KeyIn::Right => {
                self.focus = ui::tab(&l.widgets, self.focus, matches!(k, KeyIn::BackTab | KeyIn::Up | KeyIn::Left));
                // Bring it into view.
                if let Some(r) = self.focus.filter(|&i| i < l.scrolled).map(|i| l.widgets[i].rect) {
                    let c = self.content(w, h);
                    if r.y < c.y {
                        self.scroll = (self.scroll + r.y - c.y - 8 * self.u).max(0);
                    } else if r.bottom() > c.bottom() {
                        self.scroll += r.bottom() - c.bottom() + 8 * self.u;
                    }
                }
                SetupOut::Redraw
            }
            KeyIn::Enter | KeyIn::Char(' ') if self.focus.is_some_and(|i| i < l.widgets.len()) => {
                let (focus, step) = (self.focus, self.step);
                let out = self.act(l.widgets[focus.unwrap_or(0)].act);
                if self.step == step {
                    self.focus = focus;
                }
                out
            }
            KeyIn::Enter => self.act(if self.page() == Page::Ready { SetupAct::Finish } else { SetupAct::Next }),
            KeyIn::Backspace => self.act(SetupAct::Back),
            KeyIn::Escape => SetupOut::Later,
            KeyIn::PageDown | KeyIn::PageUp => {
                self.wheel(if k == KeyIn::PageDown { 5 } else { -5 }, w, h);
                SetupOut::Redraw
            }
            _ => SetupOut::None,
        }
    }

    // ---- Drawing ----

    fn heading(&self) -> (&'static str, &'static str) {
        match self.page() {
            Page::Welcome => ("", ""),
            Page::Browser => ("Choose your browser", "You can change this any time in Settings, Apps & browser."),
            Page::Apps => ("Your apps", "All of these come with Nova. Pick the ones that get an icon on the desktop."),
            Page::Personalize => ("Make it yours", "Every change applies straight away."),
            Page::Tips => ("Good to know", "Six things that make Nova quicker to use."),
            Page::Account => ("Protect your account", "Optional, and you can do it later in Settings."),
            Page::Ready => ("Ready to go", "This is what you chose. Nothing here is final."),
        }
    }

    pub fn render(&self, c: &mut Canvas) {
        let (w, h) = (c.width() as i32, c.height() as i32);
        let (u, p) = (self.u, &self.p);
        let all = c.bounds();
        c.fill(all, p.panel);
        self.draw_side(c, w, h);
        let l = self.layout(w, h);
        let b = self.body(w, h);
        let area = self.content(w, h);
        // A little room above and beside the cards for the keyboard ring.
        let clip = Rect::new(b.x, area.y - 6 * u, b.w, b.bottom() - area.y + 6 * u);
        let (title, about) = self.heading();
        let th = label_height(Face::Title, u);
        c.label(b.x + 36 * u, 34 * u, Face::Title, u, p.ink, title, b);
        c.label(b.x + 36 * u, 34 * u + th + 4 * u, Face::Body, u, p.dim, about, b);

        for (row, r) in &l.rows {
            draw_row(c, row, *r, p, u, clip);
        }
        let draw = |c: &mut Canvas, i: usize, clip: Rect| ui::draw(c, &l.widgets[i], p, u, if self.hover == Some(i) { 255 } else { 0 }, self.focus == Some(i), clip);
        for i in 0..l.scrolled {
            draw(c, i, clip);
        }
        match self.page() {
            Page::Welcome => self.draw_welcome(c, b),
            Page::Browser => {
                for x in &l.widgets[..l.scrolled] {
                    self.draw_browser(c, x, clip);
                }
                let y = l.total_h - self.scroll + 4 * u;
                let text = "This Vexa is made for Nova. It shows text, pictures, links and searches, but it does not run JavaScript, so sites that are really programs (video, maps, web apps) do not work in it.";
                self.draw_note(c, Icon::Info, Rect::new(area.x, y, area.w, 0), text, clip);
            }
            Page::Apps => {
                for (i, x) in l.widgets[..l.scrolled].iter().enumerate() {
                    let (app, r) = (&APPS[i], x.rect);
                    let t = Rect::new(r.x + 14 * u, r.y + (r.h - 44 * u) / 2, 44 * u, 44 * u);
                    c.fill_round_gradient(t, 11 * u, app.tile.0, app.tile.1, clip);
                    c.icon_center(t, app.icon, 22, u, rgb(255, 255, 255), clip);
                    let tx = t.right() + 12 * u;
                    let room = r.right() - tx - 44 * u;
                    let y = r.y + (r.h - label_height(Face::Strong, u) - label_height(Face::Small, u)) / 2;
                    c.label(tx, y, Face::Strong, u, p.ink, app.name, clip);
                    c.label(tx, y + label_height(Face::Strong, u), Face::Small, u, p.dim, &nova_gfx::label_fit(Face::Small, u, app.about, room), clip);
                    self.draw_check(c, r, self.s.icons & 1 << i != 0, clip);
                }
            }
            Page::Personalize => {
                let pv = self.preview(w, h);
                if pv.w > 0 {
                    draw_preview(c, &self.s, p, u, pv);
                    let y = pv.bottom() + 10 * u;
                    c.label_center(Rect::new(pv.x, y, pv.w, label_height(Face::Small, u)), Face::Small, u, p.dim, "Live preview", b);
                }
            }
            Page::Tips => {
                for ((icon, title, text), r) in TIPS.iter().zip(self.cards(area, TIPS.len(), 2, 104 * u)) {
                    c.fill_round(r, 12 * u, p.card, clip);
                    c.ring(r, 12 * u, u, p.edge, clip);
                    let t = Rect::new(r.x + 14 * u, r.y + 14 * u, 36 * u, 36 * u);
                    c.fill_round(t, 10 * u, mix(p.card, p.accent, 46), clip);
                    c.icon_center(t, *icon, 18, u, p.accent_ink, clip);
                    let tx = t.right() + 12 * u;
                    c.label(tx, r.y + 14 * u, Face::Strong, u, p.ink, title, clip);
                    paragraph(c, tx, r.y + 16 * u + label_height(Face::Strong, u), r.right() - tx - 12 * u, Face::Small, u, p.dim, text, clip);
                }
            }
            Page::Account => {
                let y = l.rows.last().map_or(area.y, |(_, r)| r.bottom()) + 14 * u;
                let keeps = if self.facts.keeps {
                    "Passwords and recovery keys are stored only as salted hashes. The disk itself is not encrypted, so whoever holds it can still read your files."
                } else {
                    "This Nova runs without a disk of its own, so a password made here lasts only until you restart."
                };
                self.draw_note(c, if self.facts.keeps { Icon::Shield } else { Icon::TriangleAlert }, Rect::new(area.x, y, area.w, 0), keeps, clip);
            }
            Page::Ready => {
                let rh = 46 * u;
                let list = self.summary();
                let r = Rect::new(area.x, area.y - self.scroll, area.w, rh * list.len() as i32);
                c.fill_round(r, 12 * u, p.card, clip);
                c.ring(r, 12 * u, u, p.edge, clip);
                for (i, (icon, title, value)) in list.iter().enumerate() {
                    let line = Rect::new(r.x, r.y + i as i32 * rh, r.w, rh);
                    if i > 0 {
                        c.fill_clipped(Rect::new(line.x + 14 * u, line.y, line.w - 28 * u, u), p.edge, clip);
                    }
                    let s = icon_side(18, u);
                    c.icon(line.x + 16 * u, line.y + (rh - s) / 2, *icon, 18, u, p.accent_ink, clip);
                    c.label_left(Rect::new(line.x + 30 * u + s, line.y, 130 * u, rh), Face::Strong, u, p.ink, title, clip);
                    c.label_left(Rect::new(line.x + 170 * u + s, line.y, line.w - 190 * u - s, rh), Face::Body, u, p.dim, value, clip);
                }
            }
        }

        let foot = Rect::new(b.x, b.bottom(), b.w, h - b.bottom());
        c.fill(foot, p.panel);
        c.fill(Rect::new(foot.x, foot.y, foot.w, u), p.edge);
        for i in l.scrolled..l.widgets.len() {
            draw(c, i, foot);
        }
        if self.side(w, h).w == 0 {
            self.draw_dots(c, foot);
        }
        if l.total_h > area.bottom() && l.total_h > area.y {
            let (view, full) = (area.h, l.total_h - area.y);
            let bar = (view as i64 * view as i64 / full as i64) as i32;
            let y = area.y + (self.scroll as i64 * (view - bar) as i64 / (full - view).max(1) as i64) as i32;
            c.fill_round(Rect::new(w - 8 * u, y, 4 * u, bar - 4 * u), 2 * u, p.edge, b);
        }
    }

    fn draw_dots(&self, c: &mut Canvas, foot: Rect) {
        let (u, p) = (self.u, &self.p);
        let n = PAGES.len() as i32;
        let x0 = foot.x + foot.w / 2 - n * 7 * u;
        for i in 0..n {
            c.fill_round(Rect::new(x0 + i * 14 * u, foot.y + 6 * u, 8 * u, 4 * u), 2 * u, if i as usize <= self.step { p.accent } else { p.edge }, foot);
        }
    }

    /// The panel with the emblem and the steps: always dark, in the colours of the chosen accent.
    fn draw_side(&self, c: &mut Canvas, w: i32, h: i32) {
        let r = self.side(w, h);
        if r.w == 0 {
            return;
        }
        let u = self.u;
        let accent = ACCENTS[self.s.accent.min(ACCENTS.len() - 1)].dark;
        let (night, white) = (rgb(0x0A, 0x0C, 0x1E), rgb(255, 255, 255));
        let mut hero = Canvas::new(r.w as usize, r.h as usize, 0);
        hero.sky(mix(night, accent, 40), night);
        hero.glow(r.w * 3 / 4, h / 8, r.w, accent, 95);
        hero.glow(0, h, r.w, mix(accent, rgb(0x60, 0x40, 0xFF), 150), 90);
        hero.star(40 * u, 46 * u, 15 * u, accent);
        c.blit(&hero, hero.bounds(), 0, 0, r);
        c.label_left(Rect::new(64 * u, 26 * u, r.w - 70 * u, 40 * u), Face::Title, u, white, "Nova", r);
        let mut y = 108 * u;
        for (i, (_, name, icon)) in PAGES.iter().enumerate() {
            let d = 30 * u;
            let circle = Rect::new(26 * u, y, d, d);
            let (now, past) = (i == self.step, i < self.step);
            if i + 1 < PAGES.len() {
                // The line to the next step fills in as you go.
                c.fill_clipped(Rect::new(circle.x + d / 2 - u, y + d + 3 * u, 2 * u, 14 * u), if past { accent } else { mix(night, white, 40) }, r);
            }
            c.fill_round(circle, d / 2, if now || past { accent } else { mix(night, white, 34) }, r);
            c.icon_center(circle, if past { Icon::Check } else { *icon }, 14, u, if now || past { night } else { mix(night, white, 170) }, r);
            let face = if now { Face::Strong } else { Face::Body };
            c.label_left(Rect::new(circle.right() + 12 * u, y, r.w - circle.right() - 14 * u, d), face, u, if now { white } else { mix(night, white, if past { 190 } else { 150 }) }, name, r);
            y += d + 20 * u;
        }
        let f = Rect::new(26 * u, h - 44 * u, r.w - 40 * u, label_height(Face::Small, u));
        c.label_left(f, Face::Small, u, mix(night, white, 150), &alloc::format!("Step {} of {}", self.step + 1, PAGES.len()), r);
    }

    fn draw_welcome(&self, c: &mut Canvas, b: Rect) {
        let (u, p) = (self.u, &self.p);
        // Soft light in the accent colour behind the words, kept inside the page.
        let mut sky = c.copy_rect(b);
        sky.glow(b.w * 85 / 100, b.h * 12 / 100, b.w * 55 / 100, p.accent, if p.dark { 46 } else { 60 });
        sky.glow(b.w / 10, b.h, b.w / 2, mix(p.accent, rgb(0x7A, 0x5C, 0xFF), 170), if p.dark { 40 } else { 36 });
        c.blit(&sky, sky.bounds(), b.x, b.y, b);
        let (x, w) = (b.x + 48 * u, b.w - 96 * u);
        let block = label_height(Face::Big, u) + 260 * u;
        let mut y = b.y + ((b.h - block) / 2).max(16 * u);
        let badge = Rect::new(x, y, 54 * u, 54 * u);
        c.fill_round_gradient(badge, 16 * u, mix(p.accent, rgb(255, 255, 255), 50), mix(p.accent, rgb(0x40, 0x30, 0xC0), 110), b);
        c.icon_center(badge, Icon::Sparkles, 32, u, rgb(255, 255, 255), b);
        y = badge.bottom() + 20 * u;
        c.label(x, y, Face::Big, u, p.ink, "Let\u{2019}s get you started", b);
        y += label_height(Face::Big, u) + 8 * u;
        y = paragraph(c, x, y, w.min(560 * u), Face::Body, u, p.dim, "A few short pages to make Nova yours. Skip whatever you like: everything here is also in Settings.", b);
        y += 18 * u;
        for (icon, text) in [(Icon::Palette, "Choose how your desktop looks and moves"), (Icon::ShieldCheck, "Protect it with a password and a recovery key"), (Icon::Rocket, "Learn the shortcuts that save time")] {
            let t = Rect::new(x, y, 30 * u, 30 * u);
            c.fill_round(t, 9 * u, mix(p.panel, p.accent, 46), b);
            c.icon_center(t, icon, 18, u, p.accent_ink, b);
            c.label_left(Rect::new(t.right() + 12 * u, y, w - 42 * u, 30 * u), Face::Body, u, p.ink, text, b);
            y += 40 * u;
        }
        if !self.facts.keeps {
            c.icon(x + 6 * u, y + 5 * u, Icon::TriangleAlert, 18, u, p.warn, b);
            c.label_left(Rect::new(x + 42 * u, y, w - 42 * u, 30 * u), Face::Small, u, p.warn, "Running without a Nova disk: choices last until you restart.", b);
        }
    }

    fn draw_check(&self, c: &mut Canvas, r: Rect, on: bool, clip: Rect) {
        let (u, p) = (self.u, &self.p);
        let d = 22 * u;
        let k = Rect::new(r.right() - d - 14 * u, r.y + (r.h - d) / 2, d, d);
        if on {
            c.fill_round(k, d / 2, p.accent, clip);
            c.icon_center(k, Icon::Check, 14, u, p.on_accent, clip);
        } else {
            c.ring(k, d / 2, 2 * u, p.edge, clip);
        }
    }

    fn draw_browser(&self, c: &mut Canvas, x: &Widget<SetupAct>, clip: Rect) {
        let (u, p, r) = (self.u, &self.p, x.rect);
        let later = x.act == SetupAct::Set(SetAct::Pick(Key::Browser, 0));
        let vexa = x.label == VEXA;
        let there = self.facts.installed(&x.label);
        let t = Rect::new(r.x + 16 * u, r.y + (r.h - 46 * u) / 2, 46 * u, 46 * u);
        let (top, bottom, icon) = if later {
            (p.button_active, p.button, Icon::Clock)
        } else if vexa {
            (rgb(0x9A, 0x7B, 0xFF), rgb(0x5A, 0x3C, 0xD6), Icon::Compass)
        } else {
            (rgb(0x4C, 0x9B, 0xF5), rgb(0x2B, 0x63, 0xC9), Icon::Globe)
        };
        c.fill_round_gradient(t, 12 * u, top, bottom, clip);
        c.icon_center(t, icon, 22, u, if later { p.ink } else { rgb(255, 255, 255) }, clip);
        let tx = t.right() + 14 * u;
        let y = r.y + (r.h - label_height(Face::Strong, u) - label_height(Face::Small, u) - 2 * u) / 2;
        let mut end = c.label(tx, y, Face::Strong, u, p.ink, &x.label, clip) + 10 * u;
        let mut badge = |c: &mut Canvas, text: &str, color: Color| {
            let bw = label_width(Face::Small, u, text) + 16 * u;
            let b = Rect::new(end, y, bw, label_height(Face::Strong, u));
            c.fill_round(b, b.h / 2, mix(p.card, color, 46), clip);
            c.label_center(b, Face::Small, u, mix(color, p.ink, 50), text, clip);
            end += bw + 6 * u;
        };
        if vexa {
            badge(c, "Recommended", p.accent_ink);
        }
        if !later {
            if there {
                badge(c, "Installed", p.ok);
            } else {
                badge(c, "Not available yet", p.warn);
            }
        }
        let about = if later {
            "Nothing is chosen. The browser icon opens Vexa."
        } else if there && vexa {
            "Part of Nova, ready to use. Private: no tracking, nothing is sent about you."
        } else if there {
            "Found on this computer and ready to use."
        } else {
            "Not found on this computer. Your choice is remembered."
        };
        c.label(tx, y + label_height(Face::Strong, u) + 2 * u, Face::Small, u, p.dim, &nova_gfx::label_fit(Face::Small, u, about, r.right() - tx - 50 * u), clip);
        self.draw_check(c, r, x.kind == Kind::Card(true), clip);
    }

    /// An icon and a paragraph beside it.
    fn draw_note(&self, c: &mut Canvas, icon: Icon, r: Rect, text: &str, clip: Rect) {
        let (u, p) = (self.u, &self.p);
        c.icon(r.x + 2 * u, r.y, icon, 18, u, p.accent_ink, clip);
        paragraph(c, r.x + 32 * u, r.y, r.w - 36 * u, Face::Small, u, p.dim, text, clip);
    }
}

/// A small painting of the desktop with these settings.
pub fn draw_preview(c: &mut Canvas, s: &Settings, p: &Palette, u: i32, r: Rect) {
    let (w, h) = (r.w.max(1), r.h.max(1));
    let mut m = Canvas::new(w as usize, h as usize, 0);
    s.paper().paint(&mut m);
    let all = m.bounds();
    // Icons, as many as were chosen.
    let step = if s.compact { 20 } else { 26 } * u;
    for (i, a) in APPS.iter().enumerate().filter(|(i, _)| s.icons & 1 << i != 0).enumerate().map(|(n, (_, a))| (n as i32, a)) {
        let t = Rect::new(10 * u, 10 * u + i * step, 14 * u, 14 * u);
        if t.bottom() < h - 24 * u {
            m.fill_round_gradient(t, 4 * u, a.tile.0, a.tile.1, all);
        }
    }
    // A window with a selection, a line of text and a button.
    let win = Rect::new(w * 24 / 100, h * 14 / 100, w * 60 / 100, h * 58 / 100);
    let fx = s.effects();
    if fx.shadow > 0 {
        m.shadow(win.offset(0, 2 * u), 6 * u, fx.shadow * u / 2, 150, all);
    }
    m.fill_round(win, 6 * u, p.border_focus, all);
    m.fill_round(win.inset(u), 5 * u, p.panel, all);
    m.fill_round(Rect::new(win.x + u, win.y + u, win.w - 2 * u, 14 * u), 5 * u, p.title_focus, all);
    m.fill_round(Rect::new(win.right() - 13 * u, win.y + 5 * u, 6 * u, 6 * u), 3 * u, p.danger, all);
    m.fill_round(Rect::new(win.x + 8 * u, win.y + 6 * u, 40 * u, 4 * u), 2 * u, p.dim, all);
    let lh = if s.compact { 13 } else { 17 } * u;
    for i in 0..((win.h - 48 * u) / lh).clamp(0, 6) {
        let line = Rect::new(win.x + 8 * u, win.y + 22 * u + i * lh, win.w - 16 * u, lh - 4 * u);
        if i == 1 {
            m.fill_round(line, 3 * u, p.selected, all);
        }
        m.fill_round(Rect::new(line.x + 6 * u, line.y + (line.h - 4 * u) / 2, line.w * (70 - i * 9) / 100, 4 * u), 2 * u, if i == 1 { p.accent_ink } else { p.edge }, all);
    }
    m.fill_round(Rect::new(win.right() - 52 * u, win.bottom() - 20 * u, 44 * u, 13 * u), 4 * u, p.accent, all);
    // The taskbar.
    let bar = Rect::new(0, h - 18 * u, w, 18 * u);
    m.fill(bar, p.bar);
    m.fill(Rect::new(0, bar.y, w, u), p.bar_line);
    let bw = if s.taskbar_labels { 40 } else { 14 } * u;
    let mut x = if s.taskbar_center { (w - 16 * u - 3 * (bw + 4 * u)) / 2 } else { 6 * u };
    m.star(x + 6 * u, bar.y + 9 * u, 5 * u, p.accent);
    x += 18 * u;
    for i in 0..3 {
        m.fill_round(Rect::new(x, bar.y + 4 * u, bw, 10 * u), 3 * u, if i == 0 { p.button_active } else { p.button }, all);
        x += bw + 4 * u;
    }
    // A sample time, to show the clock style.
    let clock = if s.clock_24h { "17:30" } else { "5:30 PM" };
    let cw = label_width(Face::Small, u, clock);
    m.label_left(Rect::new(w - cw - 8 * u, bar.y, cw + 2 * u, bar.h), Face::Small, u, p.ink, clock, all);
    c.blit_scaled(&m, r, 10 * u, 255, false, r);
    c.ring(r, 10 * u, u, p.edge, r);
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: i32 = 1040;
    const H: i32 = 660;

    fn setup(step: usize) -> Setup {
        Setup::new(Settings::default(), Facts { keeps: true, id: String::from("id"), ..Facts::default() }, Palette::default(), step, 1)
    }

    fn click(s: &mut Setup, label: &str) -> SetupOut {
        let l = s.layout(W, H);
        let (x, y) = l.widgets.iter().find(|w| w.label == label).unwrap_or_else(|| panic!("no {label}")).center();
        s.click(x, y, W, H)
    }

    #[test]
    fn progress_is_remembered_and_forgiving() {
        let p = Progress { step: 3, done: false, later: true };
        assert_eq!(Progress::parse(&p.to_text()), p);
        assert!(!p.pending());
        assert!(Progress::default().pending());
        assert!(!Progress { done: true, ..Progress::default() }.pending());
        assert_eq!(Progress::parse("step = 99\ndone = maybe").step, PAGES.len() - 1);
        assert_eq!(Progress::parse("rubbish"), Progress::default());
    }

    #[test]
    fn every_page_in_order_and_back() {
        let mut s = setup(0);
        assert_eq!(click(&mut s, "Start"), SetupOut::Moved(true));
        assert_eq!(s.page(), Page::Browser);
        for want in [Page::Apps, Page::Personalize, Page::Tips, Page::Account] {
            assert_eq!(click(&mut s, "Next"), SetupOut::Moved(true));
            assert_eq!(s.page(), want);
        }
        assert_eq!(click(&mut s, "Skip for now"), SetupOut::Moved(true), "a password is optional");
        assert_eq!(s.page(), Page::Ready);
        assert_eq!(click(&mut s, "Back"), SetupOut::Moved(false));
        assert_eq!(s.key(KeyIn::Enter, W, H), SetupOut::Moved(true));
        assert_eq!(click(&mut s, "Finish Setup"), SetupOut::Finish);
        assert_eq!(setup(2).key(KeyIn::Escape, W, H), SetupOut::Later);
        assert_eq!(click(&mut setup(3), "Set up later"), SetupOut::Later);
    }

    #[test]
    fn vexa_is_recommended_but_not_claimed() {
        let mut s = setup(1);
        s.s.browser.clear();
        let labels: Vec<String> = s.layout(W, H).widgets.iter().map(|w| w.label.clone()).collect();
        assert_eq!(&labels[..2], ["Vexa", "Decide later"], "nothing else is made up");
        assert_eq!(click(&mut s, "Vexa"), SetupOut::Changed);
        assert_eq!(s.s.browser, "Vexa");
        assert!(s.summary().iter().any(|(_, t, v)| *t == "Browser" && v.contains("once it is installed")));
        s.facts.browsers.push(String::from("Lynx"));
        assert_eq!(click(&mut s, "Lynx"), SetupOut::Changed);
        assert!(s.summary().iter().any(|(_, _, v)| v == "Lynx"));
        assert_eq!(click(&mut s, "Decide later"), SetupOut::Changed);
        assert_eq!(s.s.browser, "");
    }

    #[test]
    fn choices_are_the_settings_themselves() {
        let mut s = setup(2);
        assert_eq!(click(&mut s, "Notes"), SetupOut::Changed);
        assert_eq!(s.s.icons & 1 << 2, 0);
        let l = s.layout(W, H);
        for name in ["Files", "Settings", "Recycle Bin"] {
            assert!(l.widgets.iter().any(|w| w.label == name && !w.enabled), "{name} always stays");
        }
        s.go(3);
        assert_eq!(click(&mut s, "Light"), SetupOut::Changed);
        assert_eq!(click(&mut s, "Ocean"), SetupOut::Changed);
        assert_eq!((s.s.appearance, s.s.wallpaper), (Appearance::Light, 1));
        s.go(5);
        assert_eq!(click(&mut s, "Create password"), SetupOut::Press(Key::Password));
        s.facts.password_set = true;
        let labels: Vec<String> = s.layout(W, H).widgets.iter().map(|w| w.label.clone()).collect();
        assert!(labels.contains(&String::from("Next")) && labels.contains(&String::from("Change password")));
    }

    #[test]
    fn the_keyboard_can_do_everything() {
        let mut s = setup(3);
        let n = s.layout(W, H).scrolled;
        for _ in 0..n {
            s.key(KeyIn::Tab, W, H);
            let (l, c) = (s.layout(W, H), s.content(W, H));
            let r = l.widgets[s.focus.unwrap()].rect;
            assert!(r.y >= c.y - 8 && r.bottom() <= c.bottom() + 8, "{r:?} is in view");
        }
        assert!(s.scroll > 0);
        // What is scrolled away cannot be hit through the title.
        assert_eq!(s.find(&s.layout(W, H), 300, 20, W, H), None);
    }

    #[test]
    fn pages_draw_at_every_size_and_show_live_choices() {
        for (w, h, u) in [(760, 560, 1), (1040, 660, 1), (2080, 1320, 2)] {
            for step in 0..PAGES.len() {
                for dark in [true, false] {
                    let mut s = Setup::new(Settings::default(), Facts::default(), Palette::new(dark, 2), step, u);
                    s.wheel(1, w, h);
                    let l = s.layout(w, h);
                    for x in &l.widgets[l.scrolled..] {
                        assert!(x.rect.x >= 0 && x.rect.right() <= w && x.rect.bottom() <= h);
                    }
                    let mut c = Canvas::new(w as usize, h as usize, 0);
                    s.render(&mut c);
                }
            }
        }
        let shot = |s: &Settings| {
            let mut c = Canvas::new(320, 200, 0);
            let all = c.bounds();
            draw_preview(&mut c, s, &s.palette(12), 1, all);
            c
        };
        let base = shot(&Settings::default());
        for changed in [
            Settings { wallpaper: 4, ..Settings::default() },
            Settings { accent: 3, ..Settings::default() },
            Settings { appearance: Appearance::Light, ..Settings::default() },
            Settings { taskbar_center: true, ..Settings::default() },
            Settings { compact: true, ..Settings::default() },
            Settings { icons: 1, ..Settings::default() },
            Settings { clock_24h: false, ..Settings::default() },
            Settings { perf: Perf::Performance, ..Settings::default() },
        ] {
            assert!(shot(&changed).pixels() != base.pixels(), "the preview shows {changed:?}");
        }
    }
}
