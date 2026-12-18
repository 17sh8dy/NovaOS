//! The Nova desktop as pure logic: windows with title bars and close /
//! minimise buttons, stacking order and focus, dragging, a taskbar with a
//! launcher menu, window buttons and a clock, a mouse pointer, and *damage
//! tracking*: every change records the screen rectangles it affects, and
//! [`Desktop::compose`] redraws exactly such a rectangle into an off-screen
//! canvas (wallpaper, then windows bottom to top, then taskbar, menu and
//! pointer). The kernel copies the finished rectangles to the framebuffer, so
//! nothing flickers and nothing is drawn twice.
//!
//! Applications draw into their window's `content` canvas and report what they
//! changed with [`Desktop::damage_content`]. Mouse presses come back as
//! [`Event`]s (focus changes, menu choices, clicks inside a window with
//! window-local coordinates) for the kernel to act on.
//!
//! No hardware access: everything is unit-tested on the host, down to the
//! pixels of a composed screen.

#![no_std]

extern crate alloc;

#[cfg(test)]
extern crate std;

use alloc::string::String;
use alloc::vec::Vec;
pub mod apps;
pub mod calc;
pub mod lock;
pub mod notes;
pub mod settings;
pub mod ui;

use lock::{Lock, LockKey, Mode, Outcome};

use nova_gfx::{Canvas, Color, Rect, mix, rgb, text_height, text_width};

// ---- Look ---------------------------------------------------------------------

pub const INK: Color = rgb(0xE8, 0xEC, 0xFF);
pub const DIM: Color = rgb(0x8C, 0x94, 0xC0);
pub const ACCENT: Color = rgb(0x6E, 0xE7, 0xD8);
pub const DANGER: Color = rgb(0xFF, 0x6B, 0x7A);
pub const PANEL: Color = rgb(0x0A, 0x0C, 0x1E);
const SKY_TOP: Color = rgb(0x07, 0x09, 0x1C);
const SKY_BOTTOM: Color = rgb(0x1B, 0x10, 0x3A);
const BORDER: Color = rgb(0x2A, 0x31, 0x68);
const BORDER_FOCUS: Color = rgb(0x4A, 0x6A, 0xB0);
const TITLE: Color = rgb(0x12, 0x15, 0x2E);
const TITLE_FOCUS: Color = rgb(0x1C, 0x23, 0x4E);
const BAR: Color = rgb(0x0C, 0x0F, 0x26);
const BAR_LINE: Color = rgb(0x23, 0x29, 0x58);
const BUTTON: Color = rgb(0x16, 0x1B, 0x3C);
const BUTTON_ACTIVE: Color = rgb(0x24, 0x2C, 0x5E);
const BUTTON_HOVER: Color = rgb(0x1D, 0x24, 0x4C);
const MENU: Color = rgb(0x11, 0x14, 0x30);

const ARROW: [&str; 17] = [
    "X          ",
    "XX         ",
    "X.X        ",
    "X..X       ",
    "X...X      ",
    "X....X     ",
    "X.....X    ",
    "X......X   ",
    "X.......X  ",
    "X........X ",
    "X.....XXXXX",
    "X..X..X    ",
    "X.X X..X   ",
    "XX  X..X   ",
    "X    X..X  ",
    "     X..X  ",
    "      XX   ",
];

/// Sizes, all derived from one UI unit `u` (1 on a 800-pixel-tall screen).
#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    pub u: i32,
    /// Font scale for window titles, the taskbar and menus.
    pub text: i32,
    pub border: i32,
    pub title_h: i32,
    pub taskbar_h: i32,
    pub pointer_scale: i32,
    /// Corner radius of windows and the menu.
    pub radius: i32,
}

impl Metrics {
    pub fn for_screen(h: usize) -> Self {
        let u = (h as i32 / 800).max(1);
        let text = 2 * u;
        Self { u, text, border: u, title_h: text_height(text) + 10 * u, taskbar_h: text_height(text) + 18 * u, pointer_scale: (h as i32 / 700).clamp(1, 3), radius: 8 * u }
    }
}

// ---- Windows --------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Open,
    Minimized,
    Closed,
}

pub struct Window {
    pub id: u32,
    pub title: String,
    /// Outer rectangle (frame included), screen coordinates.
    pub rect: Rect,
    pub state: State,
    /// What the application drew.
    pub content: Canvas,
    /// Background of a fresh content canvas (after a resize).
    pub fill: Color,
    /// Can be maximised and resized (the app redraws on `Event::Resized`).
    pub resizable: bool,
    /// Where a maximised window goes back to.
    pub restore: Option<Rect>,
}

/// Which edges a resize drags (bit 0 right, bit 1 bottom).
pub const EDGE_RIGHT: u8 = 1;
pub const EDGE_BOTTOM: u8 = 2;

#[derive(Clone, Copy, Debug)]
struct Resizing {
    id: u32,
    from: Rect,
    start: (i32, i32),
    edges: u8,
    now: Rect,
}

/// A desktop icon: a shortcut to an app.
pub struct Icon {
    pub id: u32,
    pub label: String,
    pub selected: bool,
}

/// A rubber-band selection being dragged over the wallpaper.
#[derive(Clone, Copy, Debug)]
struct Marquee {
    anchor: (i32, i32),
    now: (i32, i32),
    /// Moved far enough to count as a drag (not just a click).
    moved: bool,
}

/// What is under a point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Desktop,
    /// A desktop icon (its app's id).
    Icon(u32),
    Launcher,
    TaskButton(u32),
    Taskbar,
    MenuItem(usize),
    Title(u32),
    Close(u32),
    Minimize(u32),
    Maximize(u32),
    /// A resize edge or the bottom-right corner (`EDGE_*` bits).
    Resize(u32, u8),
    Frame(u32),
    /// Inside a window's content, in content coordinates.
    Content(u32, i32, i32),
}

/// What a press or release did, for the kernel to act on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Focused(u32),
    MenuOpened,
    MenuClosed,
    /// A launcher entry was chosen: its id.
    MenuChose(u32),
    Closed(u32),
    Minimized(u32),
    Restored(u32),
    DragStarted(u32),
    /// The window finished moving; its new top-left.
    Moved(u32, i32, i32),
    /// A click inside a window's content (content coordinates).
    Click(u32, i32, i32),
    /// The window got a new size (maximised, restored or resized): its app must redraw.
    Resized(u32),
    /// An icon was double-clicked: open its app.
    IconOpened(u32),
    /// The icon selection changed (a click or a finished marquee): the selected icons' ids.
    Selected(Vec<u32>),
}

pub struct Desktop {
    w: i32,
    h: i32,
    pub m: Metrics,
    wallpaper: Canvas,
    /// Bottom to top.
    windows: Vec<Window>,
    focus: Option<u32>,
    drag: Option<(u32, i32, i32)>,
    /// Where the dragged window started (a click that doesn't move it is not a move).
    drag_from: (i32, i32),
    menu: Vec<(String, u32)>,
    menu_open: bool,
    pointer: (i32, i32),
    clock: String,
    date: String,
    note: String,
    damage: Vec<Rect>,
    /// What the pointer is over (buttons light up).
    hover: Hit,
    /// The lock screen / password card, when shown (it covers everything).
    lock: Option<Lock>,
    resizing: Option<Resizing>,
    subtitle: String,
    sky: (Color, Color),
    icons: Vec<Icon>,
    marquee: Option<Marquee>,
    /// Milliseconds, set by the kernel before presses (double-click timing).
    now_ms: u64,
    /// The last click: when, where, and on what (see [`Desktop::click_target`]).
    last_click: Option<(u64, i32, i32, u32)>,
}

/// Clicks this close in time and space on the same target are a double-click.
/// How far a shadow reaches, how far it is cast down (in UI units) and how dark it is at the edge (0..=255).
const SHADOW_SPREAD: i32 = 14;
const SHADOW_DROP: i32 = 4;
const SHADOW_STRENGTH: u32 = 150;
const DOUBLE_CLICK_MS: u64 = 450;
const DOUBLE_CLICK_PX: i32 = 6;
/// A press moves this far before a marquee counts as dragged.
const MARQUEE_SLOP: i32 = 3;

impl Desktop {
    /// A desktop for a `w` x `h` screen; `subtitle` goes under the name on the wallpaper.
    pub fn new(w: usize, h: usize, subtitle: &str) -> Self {
        let m = Metrics::for_screen(h);
        let mut d = Self {
            w: w as i32,
            h: h as i32,
            m,
            wallpaper: Canvas::new(w, h, 0),
            windows: Vec::new(),
            focus: None,
            drag: None,
            drag_from: (0, 0),
            menu: Vec::new(),
            menu_open: false,
            pointer: (w as i32 / 2, h as i32 / 2),
            clock: String::new(),
            date: String::new(),
            note: String::new(),
            damage: Vec::new(),
            hover: Hit::Desktop,
            lock: None,
            resizing: None,
            subtitle: String::from(subtitle),
            sky: (SKY_TOP, SKY_BOTTOM),
            icons: Vec::new(),
            marquee: None,
            now_ms: 0,
            last_click: None,
        };
        d.paint_wallpaper();
        d.damage_all();
        d
    }

    /// New wallpaper colours (a Settings theme); repaints everything.
    pub fn set_wallpaper(&mut self, top: Color, bottom: Color) {
        if self.sky != (top, bottom) {
            self.sky = (top, bottom);
            self.paint_wallpaper();
            self.damage_all();
        }
    }

    fn paint_wallpaper(&mut self) {
        let (w, h, u) = (self.w, self.h, self.m.u);
        let (sky_top, sky_bottom) = self.sky;
        let subtitle = self.subtitle.clone();
        let subtitle = subtitle.as_str();
        let wp = &mut self.wallpaper;
        wp.gradient(sky_top, sky_bottom);
        // A sprinkle of faint stars (a fixed pseudo-random pattern).
        let mut seed: u32 = 0x9E37_79B9;
        for _ in 0..(w * h / 9000).max(8) {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let x = (seed % w as u32) as i32;
            let y = ((seed >> 12) % h as u32) as i32;
            let base = wp.get(x, y).unwrap_or(0);
            wp.put(x, y, mix(base, INK, 60 + (seed >> 24) % 120));
        }
        // The emblem sits right of centre, where a freshly opened Terminal
        // (left two thirds) leaves the wallpaper visible.
        let cx = w * 82 / 100;
        let cy = (h - self.m.taskbar_h) * 52 / 100;
        let r = 40 * u;
        let glow = mix(sky_bottom, ACCENT, 70);
        wp.star(cx, cy - 30 * u, r, glow);
        let name = "NOVA OS";
        let s = 4 * u;
        let bounds = wp.bounds();
        wp.text(cx - text_width(name, s) / 2, cy + r - 10 * u, s, mix(sky_bottom, INK, 90), name, bounds);
        let s2 = 2 * u;
        wp.text(cx - text_width(subtitle, s2) / 2, cy + r + text_height(s) + 2 * u, s2, mix(sky_bottom, DIM, 120), subtitle, bounds);
    }

    pub fn width(&self) -> i32 {
        self.w
    }

    pub fn height(&self) -> i32 {
        self.h
    }

    pub fn screen(&self) -> Rect {
        Rect::new(0, 0, self.w, self.h)
    }

    // ---- Layout ----

    pub fn taskbar(&self) -> Rect {
        Rect::new(0, self.h - self.m.taskbar_h, self.w, self.m.taskbar_h)
    }

    /// The space windows live in (above the taskbar).
    pub fn work_area(&self) -> Rect {
        Rect::new(0, 0, self.w, self.h - self.m.taskbar_h)
    }

    pub fn launcher(&self) -> Rect {
        let u = self.m.u;
        let bar = self.taskbar();
        Rect::new(4 * u, bar.y + 4 * u, text_width("Nova", self.m.text) + 40 * u, bar.h - 8 * u)
    }

    /// Taskbar buttons of the windows that are open or minimised (in the order they were created).
    pub fn task_buttons(&self) -> Vec<(u32, Rect)> {
        let u = self.m.u;
        let l = self.launcher();
        let mut ids: Vec<u32> = self.windows.iter().filter(|w| w.state != State::Closed).map(|w| w.id).collect();
        ids.sort_unstable();
        let bw = 150 * u;
        ids.iter().enumerate().map(|(i, &id)| (id, Rect::new(l.right() + 8 * u + i as i32 * (bw + 4 * u), l.y, bw, l.h))).collect()
    }

    fn clock_rect(&self) -> Rect {
        let u = self.m.u;
        let bar = self.taskbar();
        let text = if self.note.is_empty() { self.clock.clone() } else { alloc::format!("{}    {}", self.note, self.clock) };
        let tw = text_width(&text, self.m.text) + 16 * u;
        Rect::new(self.w - tw - 4 * u, bar.y, tw + 4 * u, bar.h)
    }

    fn item_h(&self) -> i32 {
        text_height(self.m.text) + 14 * self.m.u
    }

    pub fn menu_rect(&self) -> Rect {
        let u = self.m.u;
        let n = self.menu.len() as i32;
        let h = n * self.item_h() + 8 * u;
        Rect::new(self.launcher().x, self.taskbar().y - h - 4 * u, 200 * u, h)
    }

    /// Screen rectangle of launcher entry `i`.
    pub fn menu_item(&self, i: usize) -> Rect {
        let r = self.menu_rect();
        let u = self.m.u;
        Rect::new(r.x + 4 * u, r.y + 4 * u + i as i32 * self.item_h(), r.w - 8 * u, self.item_h())
    }

    fn title_rect(&self, w: &Window) -> Rect {
        let b = self.m.border;
        Rect::new(w.rect.x + b, w.rect.y + b, w.rect.w - 2 * b, self.m.title_h)
    }

    fn button_size(&self) -> i32 {
        self.m.title_h - 8 * self.m.u
    }

    fn close_rect(&self, w: &Window) -> Rect {
        let t = self.title_rect(w);
        let s = self.button_size();
        Rect::new(t.right() - s - 4 * self.m.u, t.y + 4 * self.m.u, s, s)
    }

    fn maximize_rect(&self, w: &Window) -> Option<Rect> {
        let c = self.close_rect(w);
        w.resizable.then(|| c.offset(-(c.w + 4 * self.m.u), 0))
    }

    fn minimize_rect(&self, w: &Window) -> Rect {
        let c = self.maximize_rect(w).unwrap_or_else(|| self.close_rect(w));
        c.offset(-(c.w + 4 * self.m.u), 0)
    }

    /// How far inside a resizable window's right and bottom edges a press resizes it.
    fn grip(&self) -> i32 {
        6 * self.m.u
    }

    /// The maximise button of a resizable window (screen coordinates).
    pub fn maximize_button(&self, id: u32) -> Option<Rect> {
        self.find(id).and_then(|w| self.maximize_rect(w))
    }

    /// Smallest content a resize allows.
    fn min_content(&self) -> (i32, i32) {
        (200 * self.m.u, 100 * self.m.u)
    }

    /// A window's title bar, close button and minimise button (screen coordinates).
    pub fn chrome(&self, id: u32) -> Option<(Rect, Rect, Rect)> {
        let w = self.find(id)?;
        Some((self.title_rect(w), self.close_rect(w), self.minimize_rect(w)))
    }

    /// Where a window's content sits on screen.
    pub fn content_rect(&self, id: u32) -> Option<Rect> {
        let w = self.find(id)?;
        let b = self.m.border;
        Some(Rect::new(w.rect.x + b, w.rect.y + b + self.m.title_h, w.content.width() as i32, w.content.height() as i32))
    }

    fn pointer_rect(&self) -> Rect {
        let s = self.m.pointer_scale;
        Rect::new(self.pointer.0, self.pointer.1, 11 * s, 17 * s)
    }

    /// The area a soft shadow can reach around `r` (it is cast a little downwards).
    fn shadow(&self, r: Rect) -> Rect {
        let (spread, drop) = (SHADOW_SPREAD * self.m.u, SHADOW_DROP * self.m.u);
        Rect::new(r.x - spread, r.y - spread + drop, r.w + 2 * spread, r.h + 2 * spread)
    }

    /// Draws the soft shadow of the rounded rectangle `r` (what goes under a window or the menu).
    fn cast_shadow(&self, back: &mut Canvas, r: Rect, radius: i32, clip: Rect) {
        let u = self.m.u;
        back.shadow(r.offset(0, SHADOW_DROP * u), radius, SHADOW_SPREAD * u, SHADOW_STRENGTH, clip);
    }

    // ---- Desktop icons and the marquee ----

    /// Sets the icons (id, label), laid out top to bottom down the left side.
    pub fn set_icons(&mut self, icons: Vec<(u32, String)>) {
        self.icons = icons.into_iter().map(|(id, label)| Icon { id, label, selected: false }).collect();
        let work = self.work_area();
        self.add_damage(Rect::new(0, 0, self.icon_cell().0 * 3, work.h));
    }

    pub fn icons(&self) -> &[Icon] {
        &self.icons
    }

    /// Width and height of one icon cell.
    fn icon_cell(&self) -> (i32, i32) {
        (172 * self.m.u, 84 * self.m.u)
    }

    /// Where icon number `i` is (the whole cell: badge and label).
    pub fn icon_rect(&self, i: usize) -> Rect {
        let u = self.m.u;
        let (cw, ch) = self.icon_cell();
        let rows = (((self.work_area().h - 12 * u) / ch).max(1)) as usize;
        Rect::new(12 * u + (i / rows) as i32 * cw, 12 * u + (i % rows) as i32 * ch, cw - 8 * u, ch - 4 * u)
    }

    /// The ids of the selected icons, in order.
    pub fn selected_icons(&self) -> Vec<u32> {
        self.icons.iter().filter(|i| i.selected).map(|i| i.id).collect()
    }

    /// The kernel's clock in milliseconds (for double-clicks).
    pub fn set_time(&mut self, ms: u64) {
        self.now_ms = ms;
    }

    /// The rubber band being dragged, in screen coordinates.
    pub fn marquee_rect(&self) -> Option<Rect> {
        self.marquee.map(|m| Self::band(m.anchor, m.now))
    }

    fn band(a: (i32, i32), b: (i32, i32)) -> Rect {
        Rect::new(a.0.min(b.0), a.1.min(b.1), (a.0 - b.0).abs() + 1, (a.1 - b.1).abs() + 1)
    }

    fn damage_icon(&mut self, i: usize) {
        let r = self.icon_rect(i);
        self.add_damage(r);
    }

    /// Selects exactly the icons for which `want` is true; returns whether anything changed.
    fn select_icons(&mut self, want: impl Fn(u32, &Rect) -> bool) -> bool {
        let mut changed = false;
        for i in 0..self.icons.len() {
            let on = want(self.icons[i].id, &self.icon_rect(i));
            if self.icons[i].selected != on {
                self.icons[i].selected = on;
                self.damage_icon(i);
                changed = true;
            }
        }
        changed
    }

    /// Is this press the second half of a double-click on the same target?
    fn is_double_click(&mut self, x: i32, y: i32, target: u32) -> bool {
        let double = self
            .last_click
            .is_some_and(|(t, lx, ly, tg)| tg == target && self.now_ms.saturating_sub(t) <= DOUBLE_CLICK_MS && (x - lx).abs() <= DOUBLE_CLICK_PX && (y - ly).abs() <= DOUBLE_CLICK_PX);
        // A double-click is used up: a third click starts over.
        self.last_click = if double { None } else { Some((self.now_ms, x, y, target)) };
        double
    }

    fn marquee_to(&mut self, x: i32, y: i32) {
        let Some(m) = self.marquee else { return };
        let old = Self::band(m.anchor, m.now);
        let moved = m.moved || (x - m.anchor.0).abs() > MARQUEE_SLOP || (y - m.anchor.1).abs() > MARQUEE_SLOP;
        let band = Self::band(m.anchor, (x, y));
        self.marquee = Some(Marquee { now: (x, y), moved, ..m });
        if m.moved || moved {
            self.add_damage(old.union(&band));
            self.select_icons(|_, r| r.intersects(&band));
        }
    }

    // ---- Windows ----

    fn find(&self, id: u32) -> Option<&Window> {
        self.windows.iter().find(|w| w.id == id)
    }

    fn index(&self, id: u32) -> Option<usize> {
        self.windows.iter().position(|w| w.id == id)
    }

    pub fn window(&self, id: u32) -> Option<&Window> {
        self.find(id)
    }

    pub fn state(&self, id: u32) -> Option<State> {
        self.find(id).map(|w| w.state)
    }

    pub fn focused(&self) -> Option<u32> {
        self.focus
    }

    /// Window ids from bottom to top.
    pub fn stacking(&self) -> Vec<u32> {
        self.windows.iter().map(|w| w.id).collect()
    }

    /// Creates a window whose content is `cw` x `ch` pixels, top-left at (`x`, `y`),
    /// opened on top and focused.
    pub fn add_window(&mut self, id: u32, title: &str, (cw, ch): (usize, usize), (x, y): (i32, i32), fill: Color) {
        let b = self.m.border;
        let rect = Rect::new(x, y, cw as i32 + 2 * b, ch as i32 + self.m.title_h + 2 * b);
        self.windows.push(Window {
            id,
            title: String::from(title),
            rect,
            state: State::Open,
            content: Canvas::new(cw, ch, fill),
            fill,
            resizable: false,
            restore: None,
        });
        self.set_focus(Some(id));
        self.damage_window(id);
        self.damage_taskbar();
    }

    /// Lets a window be maximised and resized (it gets a maximise button and resize edges).
    pub fn set_resizable(&mut self, id: u32, on: bool) {
        if let Some(i) = self.index(id) {
            self.windows[i].resizable = on;
            self.damage_window(id);
        }
    }

    /// Gives a window a new outer rectangle and a fresh (blank) content canvas.
    fn apply_rect(&mut self, id: u32, r: Rect) {
        let Some(i) = self.index(id) else { return };
        let b = self.m.border;
        let cw = (r.w - 2 * b).max(1);
        let ch = (r.h - self.m.title_h - 2 * b).max(1);
        self.damage_window(id);
        let w = &mut self.windows[i];
        w.rect = Rect::new(r.x, r.y, cw + 2 * b, ch + self.m.title_h + 2 * b);
        w.content = Canvas::new(cw as usize, ch as usize, w.fill);
        self.damage_window(id);
    }

    /// Maximises a resizable window to the work area, or restores it. Returns
    /// true if its size changed (its app must redraw).
    pub fn toggle_maximize(&mut self, id: u32) -> bool {
        let Some(i) = self.index(id) else { return false };
        if !self.windows[i].resizable {
            return false;
        }
        match self.windows[i].restore.take() {
            Some(r) => self.apply_rect(id, r),
            None => {
                let old = self.windows[i].rect;
                self.windows[i].restore = Some(old);
                let work = self.work_area();
                self.apply_rect(id, work);
            }
        }
        self.show(id);
        true
    }

    pub fn is_maximized(&self, id: u32) -> bool {
        self.find(id).is_some_and(|w| w.restore.is_some())
    }

    /// Resizes a window's content to `cw` x `ch` (clamped to the minimum and the work area).
    pub fn resize_window(&mut self, id: u32, cw: i32, ch: i32) {
        let Some(w) = self.find(id) else { return };
        let b = self.m.border;
        let (mw, mh) = self.min_content();
        let work = self.work_area();
        let r = w.rect;
        let cw = cw.max(mw).min(work.right() - r.x - 2 * b);
        let ch = ch.max(mh).min(work.bottom() - r.y - self.m.title_h - 2 * b);
        self.apply_rect(id, Rect::new(r.x, r.y, cw + 2 * b, ch + self.m.title_h + 2 * b));
        if let Some(i) = self.index(id) {
            self.windows[i].restore = None;
        }
    }

    /// Changes a window's title (title bar and taskbar button).
    pub fn set_title(&mut self, id: u32, title: &str) {
        let Some(i) = self.index(id) else { return };
        if self.windows[i].title != title {
            self.windows[i].title = String::from(title);
            self.damage_window(id);
            self.damage_taskbar();
        }
    }

    /// Mutable access to what a window shows (report changes with `damage_content`).
    pub fn content_mut(&mut self, id: u32) -> Option<&mut Canvas> {
        self.windows.iter_mut().find(|w| w.id == id).map(|w| &mut w.content)
    }

    /// Records that `local` (content coordinates) of window `id` changed.
    pub fn damage_content(&mut self, id: u32, local: Rect) {
        let Some(w) = self.find(id) else { return };
        if w.state != State::Open {
            return;
        }
        let Some(c) = self.content_rect(id) else { return };
        let r = local.offset(c.x, c.y).intersect(&c);
        self.add_damage(r);
    }

    /// Opens (or restores) a window, raises and focuses it.
    pub fn show(&mut self, id: u32) {
        let Some(i) = self.index(id) else { return };
        self.windows[i].state = State::Open;
        self.raise(id);
        self.set_focus(Some(id));
        self.damage_window(id);
        self.damage_taskbar();
    }

    pub fn close(&mut self, id: u32) {
        self.hide(id, State::Closed);
    }

    pub fn minimize(&mut self, id: u32) {
        self.hide(id, State::Minimized);
    }

    fn hide(&mut self, id: u32, state: State) {
        let Some(i) = self.index(id) else { return };
        self.damage_window(id);
        self.windows[i].state = state;
        if self.drag.is_some_and(|d| d.0 == id) {
            self.drag = None;
        }
        if self.focus == Some(id) {
            let next = self.windows.iter().rev().find(|w| w.state == State::Open).map(|w| w.id);
            self.set_focus(next);
        }
        self.damage_taskbar();
    }

    fn raise(&mut self, id: u32) {
        if let Some(i) = self.index(id)
            && i + 1 != self.windows.len()
        {
            let w = self.windows.remove(i);
            self.windows.push(w);
            self.damage_window(id);
        }
    }

    fn set_focus(&mut self, id: Option<u32>) {
        if self.focus == id {
            return;
        }
        if let Some(old) = self.focus {
            self.damage_window(old);
        }
        self.focus = id;
        if let Some(new) = id {
            self.damage_window(new);
        }
        self.damage_taskbar();
    }

    /// Moves a window so its top-left is at (x, y), kept where its title bar can still be grabbed.
    pub fn move_window(&mut self, id: u32, x: i32, y: i32) {
        let Some(i) = self.index(id) else { return };
        let keep = 60 * self.m.u;
        let r = self.windows[i].rect;
        let work = self.work_area();
        let x = x.clamp(keep - r.w, work.right() - keep);
        let y = y.clamp(0, work.bottom() - self.m.title_h);
        if (x, y) == (r.x, r.y) {
            return;
        }
        self.damage_window(id);
        self.windows[i].rect.x = x;
        self.windows[i].rect.y = y;
        self.damage_window(id);
    }

    // ---- Bits of chrome ----

    pub fn set_menu(&mut self, items: Vec<(String, u32)>) {
        self.menu = items;
    }

    /// The launcher's entries: (label, id).
    pub fn menu(&self) -> &[(String, u32)] {
        &self.menu
    }

    pub fn menu_is_open(&self) -> bool {
        self.menu_open
    }

    fn set_menu_open(&mut self, open: bool) {
        if self.menu_open != open {
            self.add_damage(self.menu_rect().union(&self.shadow(self.menu_rect())));
            self.menu_open = open;
            self.damage_taskbar();
        }
    }

    /// The clock text on the right of the taskbar.
    pub fn set_clock(&mut self, clock: &str) {
        if self.clock != clock {
            self.damage_taskbar();
            self.clock = String::from(clock);
            self.damage_taskbar();
            if self.lock.is_some() {
                self.add_damage(Lock::clock_rect(&self.m, self.screen()));
            }
        }
    }

    /// The date under the lock screen's clock.
    pub fn set_date(&mut self, date: &str) {
        if self.date != date {
            self.date = String::from(date);
            if self.lock.is_some() {
                self.add_damage(Lock::clock_rect(&self.m, self.screen()));
            }
        }
    }

    /// A short status text left of the clock.
    pub fn set_note(&mut self, note: &str) {
        if self.note != note {
            self.damage_taskbar();
            self.note = String::from(note);
            self.damage_taskbar();
        }
    }

    // ---- Input ----

    pub fn pointer(&self) -> (i32, i32) {
        self.pointer
    }

    /// What is at (x, y).
    pub fn hit(&self, x: i32, y: i32) -> Hit {
        if self.lock.is_some() {
            return Hit::Desktop;
        }
        if self.menu_open && self.menu_rect().contains(x, y) {
            return (0..self.menu.len()).find(|&i| self.menu_item(i).contains(x, y)).map_or(Hit::Desktop, Hit::MenuItem);
        }
        if self.taskbar().contains(x, y) {
            if self.launcher().contains(x, y) {
                return Hit::Launcher;
            }
            return self.task_buttons().iter().find(|(_, r)| r.contains(x, y)).map_or(Hit::Taskbar, |(id, _)| Hit::TaskButton(*id));
        }
        for w in self.windows.iter().rev().filter(|w| w.state == State::Open) {
            if !w.rect.contains(x, y) {
                continue;
            }
            if self.close_rect(w).contains(x, y) {
                return Hit::Close(w.id);
            }
            if self.minimize_rect(w).contains(x, y) {
                return Hit::Minimize(w.id);
            }
            if self.maximize_rect(w).is_some_and(|r| r.contains(x, y)) {
                return Hit::Maximize(w.id);
            }
            if w.resizable && w.restore.is_none() && y >= self.title_rect(w).bottom() {
                let g = self.grip();
                let edges = if x >= w.rect.right() - g { EDGE_RIGHT } else { 0 } | if y >= w.rect.bottom() - g { EDGE_BOTTOM } else { 0 };
                if edges != 0 {
                    return Hit::Resize(w.id, edges);
                }
            }
            if self.title_rect(w).contains(x, y) {
                return Hit::Title(w.id);
            }
            if let Some(c) = self.content_rect(w.id)
                && c.contains(x, y)
            {
                return Hit::Content(w.id, x - c.x, y - c.y);
            }
            return Hit::Frame(w.id);
        }
        if let Some(i) = (0..self.icons.len()).find(|&i| self.icon_rect(i).contains(x, y)) {
            return Hit::Icon(self.icons[i].id);
        }
        Hit::Desktop
    }

    /// The pointer moved to (x, y). Drags the window being dragged.
    pub fn pointer_moved(&mut self, x: i32, y: i32) {
        if (x, y) == self.pointer {
            return;
        }
        self.add_damage(self.pointer_rect());
        self.pointer = (x, y);
        self.add_damage(self.pointer_rect());
        if let Some((id, gx, gy)) = self.drag {
            self.move_window(id, x - gx, y - gy);
        }
        if let Some(rs) = self.resizing {
            let b = self.m.border;
            let (mw, mh) = self.min_content();
            let work = self.work_area();
            let mut r = rs.from;
            if rs.edges & EDGE_RIGHT != 0 {
                r.w = (rs.from.w + x - rs.start.0).max(mw + 2 * b).min(work.right() - r.x);
            }
            if rs.edges & EDGE_BOTTOM != 0 {
                r.h = (rs.from.h + y - rs.start.1).max(mh + self.m.title_h + 2 * b).min(work.bottom() - r.y);
            }
            if r != rs.now {
                self.add_damage(rs.now);
                self.add_damage(r);
                self.resizing = Some(Resizing { now: r, ..rs });
            }
        }
        self.marquee_to(x, y);
        let hover = if self.drag.is_some() || self.resizing.is_some() || self.marquee.is_some() { Hit::Desktop } else { self.hit(x, y) };
        self.set_hover(hover);
    }

    /// The screen rectangle of a hit that lights up under the pointer.
    fn hover_rect(&self, h: Hit) -> Option<Rect> {
        match h {
            Hit::Launcher => Some(self.launcher()),
            Hit::TaskButton(id) => self.task_buttons().into_iter().find(|(i, _)| *i == id).map(|(_, r)| r),
            Hit::MenuItem(i) => Some(self.menu_item(i)),
            Hit::Close(id) => self.find(id).map(|w| self.close_rect(w)),
            Hit::Maximize(id) => self.find(id).and_then(|w| self.maximize_rect(w)),
            Hit::Icon(id) => self.icons.iter().position(|i| i.id == id).map(|i| self.icon_rect(i)),
            Hit::Minimize(id) => self.find(id).map(|w| self.minimize_rect(w)),
            _ => None,
        }
    }

    fn set_hover(&mut self, h: Hit) {
        if h == self.hover {
            return;
        }
        let old = core::mem::replace(&mut self.hover, h);
        for r in [self.hover_rect(old), self.hover_rect(h)].into_iter().flatten() {
            self.add_damage(r);
        }
    }

    /// What the pointer is over.
    pub fn hovered(&self) -> Hit {
        self.hover
    }

    /// The left button went down at the pointer.
    pub fn press(&mut self) -> Vec<Event> {
        let (x, y) = self.pointer;
        let mut ev = Vec::new();
        if self.lock.is_some() {
            return ev;
        }
        let hit = self.hit(x, y);
        if self.menu_open && !matches!(hit, Hit::MenuItem(_) | Hit::Launcher) {
            self.set_menu_open(false);
            ev.push(Event::MenuClosed);
        }
        let focus = |d: &mut Self, id: u32, ev: &mut Vec<Event>| {
            d.raise(id);
            if d.focus != Some(id) {
                d.set_focus(Some(id));
                ev.push(Event::Focused(id));
            }
        };
        match hit {
            Hit::Launcher => {
                let open = !self.menu_open;
                self.set_menu_open(open);
                ev.push(if open { Event::MenuOpened } else { Event::MenuClosed });
            }
            Hit::MenuItem(i) => {
                self.set_menu_open(false);
                if let Some(&(_, id)) = self.menu.get(i) {
                    ev.push(Event::MenuChose(id));
                }
            }
            Hit::TaskButton(id) => match self.state(id) {
                Some(State::Minimized) => {
                    self.show(id);
                    ev.push(Event::Restored(id));
                }
                Some(State::Open) if self.focus == Some(id) && self.windows.last().map(|w| w.id) == Some(id) => {
                    self.minimize(id);
                    ev.push(Event::Minimized(id));
                }
                Some(State::Open) => focus(self, id, &mut ev),
                _ => {}
            },
            Hit::Close(id) => {
                self.close(id);
                ev.push(Event::Closed(id));
            }
            Hit::Minimize(id) => {
                self.minimize(id);
                ev.push(Event::Minimized(id));
            }
            Hit::Maximize(id) => {
                focus(self, id, &mut ev);
                if self.toggle_maximize(id) {
                    ev.push(Event::Resized(id));
                }
            }
            Hit::Resize(id, edges) => {
                focus(self, id, &mut ev);
                let r = self.find(id).map(|w| w.rect).unwrap_or_default();
                self.resizing = Some(Resizing { id, from: r, start: (x, y), edges, now: r });
            }
            Hit::Title(id) => {
                focus(self, id, &mut ev);
                if self.is_double_click(x, y, id | 0x2000_0000) && self.toggle_maximize(id) {
                    ev.push(Event::Resized(id));
                } else {
                    let r = self.find(id).map(|w| w.rect).unwrap_or_default();
                    self.drag = Some((id, x - r.x, y - r.y));
                    self.drag_from = (r.x, r.y);
                    ev.push(Event::DragStarted(id));
                }
            }
            Hit::Icon(id) => {
                let changed = self.select_icons(|ic, _| ic == id);
                if self.is_double_click(x, y, id | 0x1000_0000) {
                    ev.push(Event::IconOpened(id));
                } else if changed {
                    ev.push(Event::Selected(self.selected_icons()));
                }
            }
            Hit::Desktop => {
                self.last_click = None;
                self.marquee = Some(Marquee { anchor: (x, y), now: (x, y), moved: false });
                if self.select_icons(|_, _| false) {
                    ev.push(Event::Selected(Vec::new()));
                }
            }
            Hit::Frame(id) => focus(self, id, &mut ev),
            Hit::Content(id, cx, cy) => {
                focus(self, id, &mut ev);
                ev.push(Event::Click(id, cx, cy));
            }
            Hit::Taskbar => {}
        }
        ev
    }

    /// The left button came up.
    pub fn release(&mut self) -> Vec<Event> {
        if let Some(m) = self.marquee.take() {
            self.add_damage(Self::band(m.anchor, m.now));
            // Only a real drag reports what it selected (a plain click on the wallpaper already did).
            return if m.moved { alloc::vec![Event::Selected(self.selected_icons())] } else { Vec::new() };
        }
        if let Some(rs) = self.resizing.take() {
            self.add_damage(rs.now);
            if rs.now == rs.from {
                return Vec::new();
            }
            let b = self.m.border;
            self.resize_window(rs.id, rs.now.w - 2 * b, rs.now.h - self.m.title_h - 2 * b);
            return alloc::vec![Event::Resized(rs.id)];
        }
        match self.drag.take() {
            Some((id, ..)) => {
                let r = self.find(id).map(|w| w.rect).unwrap_or_default();
                if (r.x, r.y) == self.drag_from { Vec::new() } else { alloc::vec![Event::Moved(id, r.x, r.y)] }
            }
            None => Vec::new(),
        }
    }

    pub fn dragging(&self) -> Option<u32> {
        self.drag.map(|d| d.0)
    }

    /// Alt+Tab: brings the window that has waited longest (bottom of the
    /// stack, minimised ones included) to the front. Repeating it visits them all.
    pub fn cycle(&mut self) -> Option<Event> {
        if self.lock.is_some() {
            return None;
        }
        let top = self.windows.iter().rev().find(|w| w.state == State::Open).map(|w| w.id);
        let next = self.windows.iter().find(|w| w.state != State::Closed && Some(w.id) != top)?.id;
        let was = self.state(next);
        self.set_menu_open(false);
        self.show(next);
        Some(if was == Some(State::Minimized) { Event::Restored(next) } else { Event::Focused(next) })
    }

    // ---- The lock screen ----

    /// Shows the lock screen (`Mode::Unlock`) or the password card. Closes the
    /// menu and ends any drag; windows stay as they are underneath.
    pub fn show_lock(&mut self, mode: Mode) {
        self.set_menu_open(false);
        self.drag = None;
        self.set_hover(Hit::Desktop);
        self.lock = Some(Lock::new(mode));
        self.damage_all();
    }

    /// Is the lock screen or the password card up? (Keys must then go to it, never to the shell.)
    pub fn lock_shown(&self) -> Option<Mode> {
        self.lock.as_ref().map(|l| l.mode)
    }

    pub fn lock_state(&self) -> Option<&Lock> {
        self.lock.as_ref()
    }

    fn lock_do(&mut self, f: impl FnOnce(&mut Lock) -> Outcome) -> Outcome {
        let Some(l) = self.lock.as_mut() else { return Outcome::None };
        let out = f(l);
        if out == Outcome::Close {
            self.lock = None;
            self.damage_all();
        } else {
            self.add_damage(Lock::card(&self.m, self.screen()));
        }
        out
    }

    /// A key typed while the lock screen is up. `Outcome::Close` means it went away.
    pub fn lock_key(&mut self, k: LockKey) -> Outcome {
        self.lock_do(|l| l.key(k))
    }

    /// The answer to `Outcome::Check`.
    pub fn lock_checked(&mut self, ok: bool) -> Outcome {
        self.lock_do(|l| l.checked(ok))
    }

    /// The answer to `Outcome::Set`.
    pub fn lock_saved(&mut self, result: Result<&str, &str>) {
        self.lock_do(|l| {
            l.saved(result);
            Outcome::None
        });
    }

    /// Uptime seconds, for the wait after wrong guesses.
    pub fn lock_tick(&mut self, now: u64) {
        let changed = self.lock.as_mut().is_some_and(|l| l.tick(now));
        if changed {
            self.add_damage(Lock::card(&self.m, self.screen()));
        }
    }

    // ---- Damage ----

    pub fn add_damage(&mut self, r: Rect) {
        let r = r.intersect(&self.screen());
        if !r.is_empty() {
            self.damage.push(r);
        }
    }

    pub fn damage_all(&mut self) {
        self.add_damage(self.screen());
    }

    fn damage_window(&mut self, id: u32) {
        if let Some(w) = self.find(id) {
            let r = w.rect.union(&self.shadow(w.rect));
            self.add_damage(r);
        }
    }

    fn damage_taskbar(&mut self) {
        self.add_damage(self.taskbar());
    }

    /// The rectangles to redraw since last time, merged so that overlapping
    /// ones (and floods of small ones) don't get drawn twice.
    pub fn take_damage(&mut self) -> Vec<Rect> {
        let mut rs = core::mem::take(&mut self.damage);
        let mut merged = true;
        while merged {
            merged = false;
            'outer: for i in 0..rs.len() {
                for j in i + 1..rs.len() {
                    let u = rs[i].union(&rs[j]);
                    // Merge when they overlap, or when one box costs little more than both.
                    if rs[i].intersects(&rs[j]) || u.area() <= (rs[i].area() + rs[j].area()) * 5 / 4 {
                        rs[i] = u;
                        rs.swap_remove(j);
                        merged = true;
                        break 'outer;
                    }
                }
            }
        }
        if rs.len() > 24 {
            let all = rs.iter().fold(Rect::default(), |a, r| a.union(r));
            return alloc::vec![all];
        }
        rs
    }

    // ---- Drawing ----

    /// Redraws `area` of the screen into `back` (a canvas the size of the screen).
    pub fn compose(&self, back: &mut Canvas, area: Rect) {
        let area = area.intersect(&self.screen());
        if area.is_empty() {
            return;
        }
        back.blit(&self.wallpaper, area, area.x, area.y, area);
        if let Some(l) = &self.lock {
            Self::darken(back, area, area, 120);
            l.draw(back, &self.m, self.screen(), area, &self.clock, &self.date);
            if self.pointer_rect().intersects(&area) {
                self.draw_pointer(back, area);
            }
            return;
        }
        self.draw_icons(back, area);
        if let Some(r) = self.marquee_rect().filter(|_| self.marquee.is_some_and(|m| m.moved)) {
            Self::tint(back, r, area, ACCENT, 34);
            for i in 0..self.m.u {
                back.outline(r.inset(i), ACCENT, area);
            }
        }
        for w in self.windows.iter().filter(|w| w.state == State::Open) {
            if w.rect.union(&self.shadow(w.rect)).intersects(&area) {
                self.draw_window(back, w, area);
            }
        }
        if let Some(rs) = self.resizing {
            let u = self.m.u;
            for i in 0..2 * u {
                back.outline(rs.now.inset(i), ACCENT, area);
            }
        }
        if self.taskbar().intersects(&area) {
            self.draw_taskbar(back, area);
        }
        if self.menu_open && self.menu_rect().union(&self.shadow(self.menu_rect())).intersects(&area) {
            self.draw_menu(back, area);
        }
        if self.pointer_rect().intersects(&area) {
            self.draw_pointer(back, area);
        }
    }

    fn darken(back: &mut Canvas, r: Rect, clip: Rect, amount: u32) {
        let r = r.intersect(&clip);
        for y in r.y..r.bottom() {
            for x in r.x..r.right() {
                if let Some(p) = back.get(x, y) {
                    back.put(x, y, mix(p, 0, amount));
                }
            }
        }
    }

    /// Blends `color` over `r` by `amount`/255.
    fn tint(back: &mut Canvas, r: Rect, clip: Rect, color: Color, amount: u32) {
        let r = r.intersect(&clip);
        for y in r.y..r.bottom() {
            for x in r.x..r.right() {
                if let Some(p) = back.get(x, y) {
                    back.put(x, y, mix(p, color, amount));
                }
            }
        }
    }

    fn draw_icons(&self, back: &mut Canvas, clip: Rect) {
        const BADGES: [Color; 6] = [rgb(0x2B, 0x7A, 0x78), rgb(0x3A, 0x5F, 0xB0), rgb(0x8A, 0x5A, 0xC8), rgb(0xC0, 0x6A, 0x3A), rgb(0x4A, 0x8F, 0x4A), rgb(0x9A, 0x4A, 0x6A)];
        let (u, ts) = (self.m.u, self.m.text);
        for (i, icon) in self.icons.iter().enumerate() {
            let cell = self.icon_rect(i);
            if !cell.intersects(&clip) {
                continue;
            }
            let hover = self.hover == Hit::Icon(icon.id);
            if icon.selected {
                back.tint_round(cell, 8 * u, ACCENT, 46, clip);
                // The outline follows the rounded shape: a slightly larger tint ring, then the tinted inside.
                back.tint_round(cell.inset(u), 7 * u, ACCENT, 28, clip);
            } else if hover {
                back.tint_round(cell, 8 * u, INK, 22, clip);
            }
            // The badge: a coloured square with the app's initial.
            let side = 40 * u;
            let badge = Rect::new(cell.x + (cell.w - side) / 2, cell.y + 5 * u, side, side);
            let color = BADGES[icon.id as usize % BADGES.len()];
            back.fill_round(badge, 10 * u, mix(color, 0, 90), clip);
            back.fill_round(badge.inset(2 * u), 8 * u, color, clip);
            // A soft highlight along the top edge of the badge.
            back.fill_round(Rect::new(badge.x + 6 * u, badge.y + 3 * u, badge.w - 12 * u, 2 * u), u, mix(color, INK, 70), clip);
            let initial: String = icon.label.chars().take(1).collect();
            let big = if nova_gfx::smooth() { 3 * u } else { 4 * u };
            back.text(badge.x + (badge.w - text_width(&initial, big)) / 2, badge.y + (badge.h - text_height(big)) / 2 + u, big, INK, &initial, clip.intersect(&badge));
            // The label, with a dark edge so it reads on any wallpaper.
            let label = nova_gfx::fit(&icon.label, ts, cell.w - 6 * u);
            let lx = cell.x + (cell.w - text_width(&label, ts)) / 2;
            let ly = badge.bottom() + 6 * u;
            back.text(lx + u, ly + u, ts, rgb(0, 0, 0), &label, clip.intersect(&cell));
            back.text(lx, ly, ts, INK, &label, clip.intersect(&cell));
        }
    }

    fn draw_window(&self, back: &mut Canvas, w: &Window, clip: Rect) {
        let u = self.m.u;
        let focused = self.focus == Some(w.id);
        // A maximised window fills the screen square; the others have round corners and a soft shadow.
        let radius = if w.restore.is_some() { 0 } else { self.m.radius };
        if radius > 0 {
            self.cast_shadow(back, w.rect, radius, clip);
        }
        let corners = back.save_corners(w.rect, radius);

        back.fill_clipped(w.rect, if focused { BORDER_FOCUS } else { BORDER }, clip);
        let t = self.title_rect(w);
        // The title bar fades from a lighter top to its base colour.
        let (top, bottom) = if focused { (mix(TITLE_FOCUS, INK, 22), TITLE_FOCUS) } else { (mix(TITLE, INK, 10), TITLE) };
        for row in 0..t.h {
            back.fill_clipped(Rect::new(t.x, t.y + row, t.w, 1), mix(top, bottom, (row * 255 / t.h.max(1)) as u32), clip);
        }
        if focused {
            back.fill_clipped(Rect::new(t.x, t.bottom() - u, t.w, u), mix(TITLE_FOCUS, ACCENT, 90), clip);
        }
        let ts = self.m.text;
        let tx = t.x + 10 * u;
        let ty = t.y + (t.h - text_height(ts)) / 2 + u;
        let room = self.minimize_rect(w).x - tx - 6 * u;
        let title = nova_gfx::fit(&w.title, ts, room);
        back.text(tx, ty, ts, if focused { INK } else { DIM }, &title, clip.intersect(&t));

        // Minimise and close buttons.
        let base = if focused { TITLE_FOCUS } else { TITLE };
        for (r, glyph, color, hit) in [(self.minimize_rect(w), "_", DIM, Hit::Minimize(w.id)), (self.close_rect(w), "x", if focused { DANGER } else { DIM }, Hit::Close(w.id))] {
            let lit = self.hover == hit;
            let (bg, color) = match (lit, glyph) {
                (true, "x") => (DANGER, INK),
                (true, _) => (mix(base, INK, 50), INK),
                _ => (mix(base, INK, 18), color),
            };
            back.fill_round(r, 4 * u, bg, clip);
            if glyph == "_" {
                // Minimise: a bar in the lower middle of the button.
                back.fill_round(Rect::new(r.x + r.w / 4, r.y + r.h * 2 / 3, r.w / 2, 2 * u), u, color, clip.intersect(&r));
            } else {
                let gx = r.x + (r.w - text_width(glyph, ts)) / 2;
                let gy = r.y + (r.h - text_height(ts)) / 2;
                back.text(gx, gy, ts, color, glyph, clip.intersect(&r));
            }
        }

        if let Some(r) = self.maximize_rect(w) {
            let lit = self.hover == Hit::Maximize(w.id);
            back.fill_round(r, 4 * u, mix(base, INK, if lit { 50 } else { 18 }), clip);
            let ink = if lit || focused { INK } else { DIM };
            let s = r.inset(r.w / 4);
            if w.restore.is_some() {
                // Restore glyph: two overlapping squares.
                let a = Rect::new(s.x + 2 * u, s.y, s.w - 2 * u, s.h - 2 * u);
                let b2 = Rect::new(s.x, s.y + 2 * u, s.w - 2 * u, s.h - 2 * u);
                for i in 0..u {
                    back.outline(a.inset(i), ink, clip.intersect(&r));
                }
                back.fill_clipped(b2, mix(base, INK, if lit { 50 } else { 18 }), clip);
                for i in 0..u {
                    back.outline(b2.inset(i), ink, clip.intersect(&r));
                }
            } else {
                for i in 0..u {
                    back.outline(s.inset(i), ink, clip.intersect(&r));
                }
                back.fill_clipped(Rect::new(s.x, s.y, s.w, 2 * u), ink, clip.intersect(&r));
            }
        }

        if let Some(c) = self.content_rect(w.id) {
            back.blit(&w.content, w.content.bounds(), c.x, c.y, clip.intersect(&c));
            if w.resizable && w.restore.is_none() {
                // The resize grip: three dots on a diagonal in the bottom-right corner.
                for k in 0..3 {
                    for j in 0..=k {
                        let gx = c.right() - 3 * u * (j + 1);
                        let gy = c.bottom() - 3 * u * (k - j + 1);
                        back.fill_clipped(Rect::new(gx, gy, 2 * u, 2 * u), mix(PANEL, DIM, 160), clip.intersect(&c));
                    }
                }
            }
        }
        back.round_corners(w.rect, &corners);
    }

    fn draw_taskbar(&self, back: &mut Canvas, clip: Rect) {
        let u = self.m.u;
        let ts = self.m.text;
        let bar = self.taskbar();
        back.fill_clipped(bar, BAR, clip);
        back.fill_clipped(Rect::new(bar.x, bar.y, bar.w, u), BAR_LINE, clip);

        let l = self.launcher();
        let launcher_bg = if self.menu_open { BUTTON_ACTIVE } else if self.hover == Hit::Launcher { BUTTON_HOVER } else { BUTTON };
        back.fill_round(l, 6 * u, launcher_bg, clip);
        let star_r = l.h / 2 - 4 * u;
        let sc = (l.x + 8 * u + star_r, l.y + l.h / 2);
        let mut star = Canvas::new((2 * star_r + 1) as usize, (2 * star_r + 1) as usize, launcher_bg);
        star.star(star_r, star_r, star_r, ACCENT);
        back.blit(&star, star.bounds(), sc.0 - star_r, sc.1 - star_r, clip.intersect(&l));
        let ty = l.y + (l.h - text_height(ts)) / 2 + u;
        back.text(sc.0 + star_r + 8 * u, ty, ts, INK, "Nova", clip.intersect(&l));

        for (id, r) in self.task_buttons() {
            let Some(w) = self.find(id) else { continue };
            let focused = self.focus == Some(id) && w.state == State::Open;
            let bg = if focused {
                BUTTON_ACTIVE
            } else if self.hover == Hit::TaskButton(id) {
                BUTTON_HOVER
            } else {
                BUTTON
            };
            back.fill_round(r, 6 * u, bg, clip);
            if focused {
                back.fill_round(Rect::new(r.x + 6 * u, r.bottom() - 3 * u, r.w - 12 * u, 2 * u), u, ACCENT, clip);
            }
            let color = match w.state {
                State::Minimized => DIM,
                _ => INK,
            };
            let label = nova_gfx::fit(&w.title, ts, r.w - 16 * u);
            back.text(r.x + 8 * u, ty, ts, color, &label, clip.intersect(&r));
        }

        let c = self.clock_rect();
        let note_w = text_width(&self.note, ts);
        let right = c.right() - 10 * u;
        let clock_x = right - text_width(&self.clock, ts);
        back.text(clock_x, ty, ts, INK, &self.clock, clip);
        back.text(clock_x - 24 * u - note_w, ty, ts, DIM, &self.note, clip);
    }

    fn draw_menu(&self, back: &mut Canvas, clip: Rect) {
        let u = self.m.u;
        let r = self.menu_rect();
        let rad = self.m.radius;
        self.cast_shadow(back, r, rad, clip);
        back.fill_round(r, rad, BORDER_FOCUS, clip);
        back.fill_round(r.inset(u), rad - u, MENU, clip);
        let ts = self.m.text;
        for (i, (label, _)) in self.menu.iter().enumerate() {
            let it = self.menu_item(i);
            if self.hover == Hit::MenuItem(i) {
                back.fill_round(it, 5 * u, BUTTON_HOVER, clip);
            }
            if i > 0 && self.hover != Hit::MenuItem(i) && self.hover != Hit::MenuItem(i - 1) {
                back.fill_clipped(Rect::new(it.x + 6 * u, it.y, it.w - 12 * u, u), BAR_LINE, clip);
            }
            back.fill_clipped(Rect::new(it.x + 8 * u, it.y + it.h / 2 - 3 * u, 6 * u, 6 * u), ACCENT, clip);
            back.text(it.x + 22 * u, it.y + (it.h - text_height(ts)) / 2 + u, ts, INK, label, clip.intersect(&it));
        }
    }

    fn draw_pointer(&self, back: &mut Canvas, clip: Rect) {
        let s = self.m.pointer_scale;
        let (px, py) = self.pointer;
        for (row, line) in ARROW.iter().enumerate() {
            for (col, b) in line.bytes().enumerate() {
                let c = match b {
                    b'X' => rgb(0, 0, 0),
                    b'.' => rgb(0xFF, 0xFF, 0xFF),
                    _ => continue,
                };
                back.fill_clipped(Rect::new(px + col as i32 * s, py + row as i32 * s, s, s), c, clip);
            }
        }
    }
}

#[cfg(test)]
mod tests;
