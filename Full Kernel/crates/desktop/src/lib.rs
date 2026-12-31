//! The Nova desktop as pure logic: windows with title bars and buttons, stacking order and focus,
//! dragging and resizing, a taskbar with the launcher, window buttons and a tray, desktop icons, a mouse
//! pointer, and *damage tracking*: every change records the screen rectangles it affects, and
//! [`Desktop::render`] redraws exactly those into an off-screen canvas. The kernel copies the finished
//! rectangles to the framebuffer, so nothing flickers and nothing is drawn twice.
//!
//! Applications draw into their window's `content` canvas and report what they changed with
//! [`Desktop::damage_content`]. Mouse presses come back as [`Event`]s (focus changes, menu choices,
//! clicks inside a window with window-local coordinates) for the kernel to act on.
//!
//! This file holds the state, windows and input; `overlay` what opens above the windows, `motion` the
//! animations, `draw` the painting; `lock` and `setup` cover the desktop when they are up.
//!
//! No hardware access: everything is unit-tested on the host, down to the pixels of a composed screen.

#![no_std]

extern crate alloc;

#[cfg(test)]
extern crate std;

use alloc::string::String;
use alloc::vec::Vec;
pub mod apps;
pub mod calc;
pub mod catalog;
mod draw;
pub mod lock;
mod motion;
pub mod notes;
pub mod overlay;
pub mod settings;
pub mod setup;
pub mod theme;
pub mod ui;
pub mod vexa;

use lock::{Lock, LockKey, Mode, Outcome};
use motion::{Motion, SCREEN_MS};
use overlay::{Cmd, Item, Notice, Popup};
use settings::Settings;
use setup::{Setup, SetupOut};
use theme::{Effects, Palette};
use ui::KeyIn;

use nova_gfx::{Canvas, Color, Face, Rect, icon_side, label_width, rgb};

/// Background of the Terminal, which stays dark in every theme (programs choose their colours for it).
pub const PANEL: Color = rgb(0x0A, 0x0C, 0x1E);

/// Sizes, all derived from one UI unit `u` (1 on a 800-pixel-tall screen).
#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    pub u: i32,
    pub border: i32,
    pub title_h: i32,
    pub taskbar_h: i32,
    pub pointer_scale: i32,
    /// Corner radius of windows.
    pub radius: i32,
}

impl Metrics {
    pub fn for_screen(h: usize) -> Self {
        let u = (h as i32 / 800).max(1);
        Self { u, border: u, title_h: 34 * u, taskbar_h: 48 * u, pointer_scale: (h as i32 / 700).clamp(1, 3), radius: 10 * u }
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
pub struct DeskIcon {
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

/// Something picked up in a window, on its way to where it is dropped.
struct Carry {
    label: String,
    from: (i32, i32),
    /// Moved far enough to be a drag.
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
    /// The network, notification and clock area.
    Tray,
    /// The launcher, beside its entries.
    Menu,
    MenuItem(usize),
    /// A right-click menu and its entries.
    Popup,
    PopupItem(usize),
    /// The panel above the tray, its buttons, and a notification listed in it.
    Panel,
    PanelItem(usize),
    Notice(usize),
    /// The notification that popped up.
    Toast,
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
    /// An icon was double-clicked (or clicked, with [`Settings::one_click`]): open its app.
    IconOpened(u32),
    /// The icon selection changed (a click or a finished marquee): the selected icons' ids.
    Selected(Vec<u32>),
    /// A right-click inside a window's content: its app may answer with [`Desktop::open_popup`].
    Context(u32, i32, i32),
    /// What [`Desktop::carry`] picked up was dropped on this.
    Dropped(Hit),
    /// Something the kernel has to do (open an app, change a setting, ...).
    Command(Cmd),
    /// The panel above the tray opened or closed.
    Panel(bool),
    /// A click on the lock screen or the password card.
    Lock(Outcome),
    /// A click in first-run setup.
    Setup(SetupOut),
}

pub struct Desktop {
    /// The size of the picture that holds every monitor.
    w: i32,
    h: i32,
    /// Where each monitor is in that picture, in the order the firmware listed them.
    monitors: Vec<Rect>,
    /// The monitor with the icons, the taskbar and the lock screen.
    main: usize,
    pub m: Metrics,
    /// The settings the desktop is drawn with, and what follows from them.
    look: Settings,
    pub p: Palette,
    fx: Effects,
    wallpaper: Canvas,
    /// The wallpaper out of focus, for panels that let it through (only when the effects ask for it).
    blur: Option<Canvas>,
    /// Bottom to top.
    windows: Vec<Window>,
    focus: Option<u32>,
    drag: Option<(u32, i32, i32)>,
    /// Where the dragged window started (a click that doesn't move it is not a move).
    drag_from: (i32, i32),
    menu: Vec<(String, u32)>,
    menu_open: bool,
    /// What was typed into the launcher, and the entry the keyboard is on.
    query: String,
    menu_sel: Option<usize>,
    popup: Option<Popup>,
    /// Newest first.
    notices: Vec<Notice>,
    unread: bool,
    /// The newest notification is on screen until then (milliseconds).
    toast_until: Option<u64>,
    panel_open: bool,
    pointer: (i32, i32),
    clock: String,
    date: String,
    note: String,
    /// Is the network up? (None: there is no network card.)
    net: Option<bool>,
    damage: Vec<Rect>,
    /// What the pointer is over (buttons light up).
    hover: Hit,
    /// The lock screen / password card, when shown (it covers everything).
    lock: Option<Lock>,
    /// Wrong guesses so far, kept between cards so that reopening one does not reset the wait.
    guard: (u32, u64, u64),
    /// Is there a recovery key to reset a forgotten password with?
    pub can_recover: bool,
    /// First-run setup, when shown (under the password card, over everything else), and its picture.
    setup: Option<Setup>,
    setup_pic: Canvas,
    resizing: Option<Resizing>,
    subtitle: String,
    icons: Vec<DeskIcon>,
    marquee: Option<Marquee>,
    /// The last press was on a desktop icon: the Delete key means it.
    icons_active: bool,
    /// A file being dragged out of a window.
    carry: Option<Carry>,
    /// The user's own background, instead of the drawn wallpaper.
    picture: Option<Canvas>,
    /// Milliseconds, set by the kernel before presses (double-click timing).
    now_ms: u64,
    /// The last click: when, where, and on what.
    last_click: Option<(u64, i32, i32, u32)>,
    motion: Motion,
}

/// Clicks this close in time and space on the same target are a double-click.
pub(crate) const DOUBLE_CLICK_MS: u64 = 450;
pub(crate) const DOUBLE_CLICK_PX: i32 = 6;
/// A press moves this far before a marquee counts as dragged.
const MARQUEE_SLOP: i32 = 3;

impl Desktop {
    /// A desktop for a `w` x `h` screen; `subtitle` goes under the name on the wallpaper.
    /// It starts with the default look and without motion, until [`Desktop::apply_look`].
    pub fn new(w: usize, h: usize, subtitle: &str) -> Self {
        let mut d = Self {
            w: w as i32,
            h: h as i32,
            monitors: alloc::vec![Rect::new(0, 0, w as i32, h as i32)],
            main: 0,
            m: Metrics::for_screen(h),
            look: Settings::default(),
            p: Palette::default(),
            fx: Effects::default(),
            wallpaper: Canvas::new(w, h, 0),
            blur: None,
            windows: Vec::new(),
            focus: None,
            drag: None,
            drag_from: (0, 0),
            menu: Vec::new(),
            menu_open: false,
            query: String::new(),
            menu_sel: None,
            popup: None,
            notices: Vec::new(),
            unread: false,
            toast_until: None,
            panel_open: false,
            pointer: (w as i32 / 2, h as i32 / 2),
            clock: String::new(),
            date: String::new(),
            note: String::new(),
            net: None,
            damage: Vec::new(),
            hover: Hit::Desktop,
            lock: None,
            guard: (0, 0, 0),
            can_recover: false,
            setup: None,
            setup_pic: Canvas::new(1, 1, 0),
            resizing: None,
            subtitle: String::from(subtitle),
            icons: Vec::new(),
            marquee: None,
            icons_active: false,
            carry: None,
            picture: None,
            now_ms: 0,
            last_click: None,
            motion: Motion::default(),
        };
        d.paint_wallpaper();
        d.damage_all();
        d
    }

    /// Draws with these settings from now on (`hour` decides for the automatic theme). Returns true if
    /// anything looks different; app windows must then be redrawn with [`Desktop::p`].
    pub fn apply_look(&mut self, s: &Settings, hour: u8) -> bool {
        let (p, fx) = (s.palette(hour), s.effects());
        let icons_changed = s.icons != self.look.icons || s.compact != self.look.compact;
        if p == self.p && fx == self.fx && *s == self.look {
            return false;
        }
        let rearranged = (s.main_monitor, s.monitors_swapped) != (self.look.main_monitor, self.look.monitors_swapped);
        let repaint = s.wallpaper != self.look.wallpaper || fx.glass != self.fx.glass || rearranged;
        let had_motion = self.fx.motion;
        self.look = s.clone();
        self.p = p;
        self.fx = fx;
        if rearranged {
            self.arrange();
        }
        if had_motion && !fx.motion {
            self.settle();
        }
        if repaint {
            self.paint_wallpaper();
        }
        if icons_changed {
            for i in &mut self.icons {
                i.selected = false;
            }
        }
        for w in self.windows.iter_mut().filter(|w| w.id != catalog::TERMINAL) {
            w.fill = p.panel;
        }
        // Only the settings' own page may cover the change; the whole screen fades to the new look.
        self.cross(self.screen(), SCREEN_MS);
        self.damage_all();
        true
    }

    /// Shows this picture behind everything (`None`: the wallpaper of the settings again).
    pub fn set_picture(&mut self, p: Option<Canvas>) {
        if p.is_none() && self.picture.is_none() {
            return;
        }
        self.picture = p;
        self.cross(self.screen(), SCREEN_MS);
        self.paint_wallpaper();
        self.damage_all();
    }

    pub fn has_picture(&self) -> bool {
        self.picture.is_some()
    }

    pub fn look(&self) -> &Settings {
        &self.look
    }

    pub fn effects(&self) -> Effects {
        self.fx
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

    // ---- Monitors ----

    /// A desktop over several monitors of these sizes (the first is the main one until the settings say
    /// otherwise). They stand side by side in one picture, their top edges in line.
    pub fn with_monitors(sizes: &[(usize, usize)], subtitle: &str) -> Self {
        let w = sizes.iter().map(|s| s.0).sum();
        let h = sizes.iter().map(|s| s.1).max().unwrap_or(0);
        let mut d = Self::new(w, h, subtitle);
        if sizes.len() > 1 {
            d.m = Metrics::for_screen(sizes[0].1);
            d.monitors = sizes.iter().map(|&(w, h)| Rect::new(0, 0, w as i32, h as i32)).collect();
            d.pointer = (0, 0);
            d.arrange();
            d.pointer = d.monitor_center();
            d.paint_wallpaper();
        }
        d
    }

    /// Puts the monitors where the settings want them; each window, and the pointer, stays on its monitor.
    /// Maximised windows get a new size: their apps must redraw.
    fn arrange(&mut self) {
        let n = self.monitors.len();
        let old = self.monitors.clone();
        let old_main = self.main_rect();
        let mut x = 0;
        for k in 0..n {
            let i = if self.look.monitors_swapped { n - 1 - k } else { k };
            self.monitors[i].x = x;
            x += self.monitors[i].w;
        }
        self.main = if self.look.main_monitor < n { self.look.main_monitor } else { 0 };
        let main = self.main_rect();
        for w in &mut self.windows {
            let mid = w.rect.x + w.rect.w / 2;
            let on = old.iter().position(|m| mid >= m.x && mid < m.right());
            // A window that is not open will open on the main monitor.
            let dx = match on {
                Some(i) if w.state == State::Closed && old[i] == old_main => main.x - old_main.x,
                Some(i) => self.monitors[i].x - old[i].x,
                None => 0,
            };
            w.rect.x += dx;
            if let Some(r) = &mut w.restore {
                r.x += dx;
            }
        }
        for i in 0..self.windows.len() {
            let (id, r) = (self.windows[i].id, self.windows[i].rect);
            if self.windows[i].restore.is_some() {
                // The taskbar may have come to (or left) the monitor this one fills.
                let area = self.area_at(r.x + r.w / 2);
                self.apply_rect(id, area);
            } else {
                self.move_window(id, r.x, r.y);
            }
        }
        self.close_popup();
        self.hide_toast();
        self.drag = None;
        self.carry = None;
        self.resizing = None;
        self.marquee = None;
        self.settle();
        let (px, py) = self.pointer;
        if let Some(i) = old.iter().position(|m| m.contains(px, py)) {
            self.pointer.0 += self.monitors[i].x - old[i].x;
        }
    }

    pub fn monitors(&self) -> &[Rect] {
        &self.monitors
    }

    /// The monitor with the icons, the taskbar, the lock screen and setup.
    pub fn main_rect(&self) -> Rect {
        self.monitors[self.main]
    }

    pub fn monitor_center(&self) -> (i32, i32) {
        let r = self.main_rect();
        (r.x + r.w / 2, r.y + r.h / 2)
    }

    /// The monitor at this distance from the left (the nearest one beyond the ends).
    fn monitor_at(&self, x: i32) -> Rect {
        self.monitors.iter().copied().find(|m| x >= m.x && x < m.right()).unwrap_or_else(|| {
            let last = |r: &&Rect| if x < 0 { -r.x } else { r.x };
            self.monitors.iter().max_by_key(last).copied().unwrap_or_default()
        })
    }

    /// The part of the monitor at `x` that windows can fill (the taskbar is only on the main one).
    fn area_at(&self, x: i32) -> Rect {
        let m = self.monitor_at(x);
        if m == self.main_rect() { self.work_area() } else { m }
    }

    /// Where the pointer ends up on its way from `from` to `to`: always on a monitor. Below the edge of a
    /// lower monitor there is nothing, so it stops at the edge.
    pub fn confine(&self, from: (i32, i32), to: (i32, i32)) -> (i32, i32) {
        if self.monitors.iter().any(|m| m.contains(to.0, to.1)) {
            return to;
        }
        let m = self.monitors.iter().copied().find(|m| m.contains(from.0, from.1)).unwrap_or(self.main_rect());
        (to.0.clamp(m.x, m.right() - 1), to.1.clamp(m.y, m.bottom() - 1))
    }

    // ---- Layout ----

    pub fn taskbar(&self) -> Rect {
        let r = self.main_rect();
        Rect::new(r.x, r.bottom() - self.m.taskbar_h, r.w, self.m.taskbar_h)
    }

    /// The space windows have on the main monitor (above the taskbar).
    pub fn work_area(&self) -> Rect {
        let r = self.main_rect();
        Rect::new(r.x, r.y, r.w, r.h - self.m.taskbar_h)
    }

    /// Everything on the left (or in the middle) of the taskbar: the launcher, then the window buttons.
    fn bar_items(&self) -> (Rect, Vec<(u32, Rect)>) {
        let u = self.m.u;
        let bar = self.taskbar();
        let (y, h, gap) = (bar.y + 6 * u, bar.h - 12 * u, 5 * u);
        let mut ids: Vec<u32> = self.windows.iter().filter(|w| w.state != State::Closed).map(|w| w.id).collect();
        ids.sort_unstable();
        let lw = label_width(Face::Strong, u, "Nova") + 46 * u;
        // Names shrink, then disappear, when there are more windows than room.
        let room = self.tray().x - bar.x - lw - 24 * u;
        let n = ids.len().max(1) as i32;
        let mut bw = if self.look.taskbar_labels { (156 * u).min(room / n - gap) } else { 44 * u };
        if bw < 90 * u {
            bw = (44 * u).min(room / n - gap).max(12 * u);
        }
        let total = lw + ids.len() as i32 * (bw + gap);
        let x = if self.look.taskbar_center { (bar.x + (bar.w - total) / 2).min(self.tray().x - total - 8 * u).max(bar.x + 6 * u) } else { bar.x + 6 * u };
        let launcher = Rect::new(x, y, lw, h);
        (launcher, ids.iter().enumerate().map(|(i, &id)| (id, Rect::new(launcher.right() + gap + i as i32 * (bw + gap), y, bw, h))).collect())
    }

    pub fn launcher(&self) -> Rect {
        self.bar_items().0
    }

    /// Taskbar buttons of the windows that are open or minimised (in the order they were created).
    pub fn task_buttons(&self) -> Vec<(u32, Rect)> {
        self.bar_items().1
    }

    fn task_rect(&self, id: u32) -> Option<Rect> {
        self.task_buttons().into_iter().find(|(i, _)| *i == id).map(|(_, r)| r)
    }

    /// The right end of the taskbar: network, notifications, clock.
    pub fn tray(&self) -> Rect {
        let u = self.m.u;
        let bar = self.taskbar();
        let icon = icon_side(18, u) + 10 * u;
        let note = if self.note.is_empty() { 0 } else { label_width(Face::Small, u, &self.note) + 10 * u };
        let w = 20 * u + icon + if self.net.is_some() { icon } else { 0 } + note + label_width(Face::Strong, u, &self.clock);
        Rect::new(bar.right() - w - 6 * u, bar.y + 6 * u, w, bar.h - 12 * u)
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

    fn pointer_scale(&self) -> i32 {
        self.m.pointer_scale * if self.look.large_pointer { 2 } else { 1 }
    }

    fn pointer_rect(&self) -> Rect {
        let s = self.pointer_scale();
        Rect::new(self.pointer.0, self.pointer.1, 11 * s, 17 * s)
    }

    // ---- Desktop icons and the marquee ----

    /// Sets the icons (id, label), laid out top to bottom down the left side.
    pub fn set_icons(&mut self, icons: Vec<(u32, String)>) {
        self.icons = icons.into_iter().map(|(id, label)| DeskIcon { id, label, selected: false }).collect();
        let work = self.work_area();
        self.add_damage(Rect::new(0, 0, self.icon_cell().0 * 3, work.h));
    }

    pub fn icons(&self) -> &[DeskIcon] {
        &self.icons
    }

    /// Width and height of one icon cell.
    fn icon_cell(&self) -> (i32, i32) {
        if self.look.compact { (96 * self.m.u, 80 * self.m.u) } else { (108 * self.m.u, 96 * self.m.u) }
    }

    /// Where icon number `i` is (the whole cell: badge and label).
    pub fn icon_rect(&self, i: usize) -> Rect {
        let u = self.m.u;
        let (cw, ch) = self.icon_cell();
        let rows = (((self.work_area().h - 12 * u) / ch).max(1)) as usize;
        let on = self.main_rect();
        Rect::new(on.x + 12 * u + (i / rows) as i32 * cw, on.y + 12 * u + (i % rows) as i32 * ch, cw - 8 * u, ch - 4 * u)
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
        if m.moved {
            self.damage_outline(old, band, self.m.u);
        } else if moved {
            self.add_damage(old.union(&band));
        }
        if m.moved || moved {
            self.select_icons(|_, r| r.intersects(&band));
        }
    }

    /// The icons the Delete key is about: the selected ones, if an icon was the last thing pressed.
    pub fn icons_to_delete(&self) -> Vec<u32> {
        if self.icons_active { self.selected_icons() } else { Vec::new() }
    }

    // ---- Carrying a file ----

    /// The press that was just reported picked up a file: until the button comes up it follows the pointer.
    pub fn carry(&mut self, label: &str) {
        self.carry = Some(Carry { label: String::from(label), from: self.pointer, moved: false });
    }

    /// The tag beside the pointer that shows what is carried.
    pub(crate) fn carry_rect(&self) -> Option<Rect> {
        let c = self.carry.as_ref().filter(|c| c.moved)?;
        let u = self.m.u;
        let w = (label_width(Face::Small, u, &c.label) + 40 * u).min(240 * u);
        Some(Rect::new(self.pointer.0 + 12 * u, self.pointer.1 + 14 * u, w, 28 * u))
    }

    fn damage_carry(&mut self) {
        if let Some(r) = self.carry_rect() {
            self.add_damage(r.inset(-2 * self.m.u));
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
        self.animate_in(id, State::Closed);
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
        self.drop_anim(id);
        self.damage_window(id);
        let w = &mut self.windows[i];
        w.rect = Rect::new(r.x, r.y, cw + 2 * b, ch + self.m.title_h + 2 * b);
        w.content = Canvas::new(cw as usize, ch as usize, w.fill);
        self.damage_window(id);
    }

    /// Maximises a resizable window on the monitor it is on, or restores it. Returns
    /// true if its size changed (its app must redraw).
    pub fn toggle_maximize(&mut self, id: u32) -> bool {
        let Some(i) = self.index(id) else { return false };
        if !self.windows[i].resizable {
            return false;
        }
        let from = self.windows[i].rect;
        match self.windows[i].restore.take() {
            Some(r) => self.apply_rect(id, r),
            None => {
                self.windows[i].restore = Some(from);
                let area = self.area_at(from.x + from.w / 2);
                self.apply_rect(id, area);
            }
        }
        self.show(id);
        self.animate_size(id, from);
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
        let r = w.rect;
        let work = self.area_at(r.x + r.w / 2);
        let cw = cw.max(mw).min(self.w - r.x - 2 * b);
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
        let was = core::mem::replace(&mut self.windows[i].state, State::Open);
        if was != State::Open {
            self.animate_in(id, was);
        }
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
        if self.windows[i].state == State::Open {
            self.animate_out(id, state == State::Minimized);
        }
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
        let x = x.clamp(keep - r.w, self.w - keep);
        let work = self.area_at(x + r.w / 2);
        let y = y.clamp(0, work.bottom() - self.m.title_h);
        if (x, y) == (r.x, r.y) {
            return;
        }
        self.drop_anim(id);
        self.damage_window(id);
        self.windows[i].rect.x = x;
        self.windows[i].rect.y = y;
        self.damage_window(id);
    }

    // ---- Bits of chrome ----

    /// The clock text on the right of the taskbar.
    pub fn set_clock(&mut self, clock: &str) {
        if self.clock != clock {
            self.clock = String::from(clock);
            self.damage_taskbar();
            self.damage_clocks();
        }
    }

    /// The date under the lock screen's clock and in the panel.
    pub fn set_date(&mut self, date: &str) {
        if self.date != date {
            self.date = String::from(date);
            self.damage_clocks();
        }
    }

    fn damage_clocks(&mut self) {
        if self.lock.is_some() {
            self.add_damage(Lock::clock_rect(&self.m, self.main_rect()));
        }
        if self.panel_open {
            self.add_damage(self.panel_rect());
        }
    }

    /// A short status text left of the clock.
    pub fn set_note(&mut self, note: &str) {
        if self.note != note {
            self.note = String::from(note);
            self.damage_taskbar();
        }
    }

    /// Shows whether the network is up (`None`: no network card, no symbol).
    pub fn set_network(&mut self, up: Option<bool>) {
        if self.net != up {
            self.net = up;
            self.damage_taskbar();
        }
    }

    // ---- Input ----

    pub fn pointer(&self) -> (i32, i32) {
        self.pointer
    }

    /// What is at (x, y).
    pub fn hit(&self, x: i32, y: i32) -> Hit {
        if self.lock.is_some() || self.setup.is_some() {
            return Hit::Desktop;
        }
        if let Some(h) = self.overlay_hit(x, y) {
            return h;
        }
        if self.taskbar().contains(x, y) {
            if self.launcher().contains(x, y) {
                return Hit::Launcher;
            }
            if self.tray().contains(x, y) {
                return Hit::Tray;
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
        self.damage_carry();
        self.pointer = (x, y);
        if let Some(c) = &mut self.carry {
            let far = 2 * DOUBLE_CLICK_PX * self.m.u;
            c.moved |= (x - c.from.0).abs() > far || (y - c.from.1).abs() > far;
        }
        self.damage_carry();
        self.add_damage(self.pointer_rect());
        if self.lock.is_some() || self.setup.is_some() {
            self.hover_card(x, y);
            return;
        }
        if let Some((id, gx, gy)) = self.drag {
            self.move_window(id, x - gx, y - gy);
        }
        if let Some(rs) = self.resizing {
            let b = self.m.border;
            let (mw, mh) = self.min_content();
            let mut r = rs.from;
            let work = self.area_at(r.x + r.w / 2);
            if rs.edges & EDGE_RIGHT != 0 {
                r.w = (rs.from.w + x - rs.start.0).max(mw + 2 * b).min(self.w - r.x);
            }
            if rs.edges & EDGE_BOTTOM != 0 {
                r.h = (rs.from.h + y - rs.start.1).max(mh + self.m.title_h + 2 * b).min(work.bottom() - r.y);
            }
            if r != rs.now {
                // (Its corners are round, so more than the line's width differs there.)
                self.damage_outline(rs.now, r, self.m.radius + 2 * self.m.u);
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
            // A little room above, where a tile pointed at rises to.
            Hit::MenuItem(i) => Some(self.menu_item(i).inset(-2 * self.m.u)),
            Hit::Tray => Some(self.tray()),
            Hit::PopupItem(_) => self.popup.as_ref().map(|p| p.rect),
            Hit::PanelItem(_) | Hit::Notice(_) if self.panel_open => Some(self.panel_rect()),
            Hit::Toast => Some(self.toast_rect()),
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
        self.relight(old);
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
        if self.lock.is_some() || self.setup.is_some() {
            return self.press_card(x, y);
        }
        let hit = self.hit(x, y);
        self.icons_active = matches!(hit, Hit::Icon(_));
        // A press anywhere else closes a right-click menu, and does nothing more.
        if self.popup.is_some() && !matches!(hit, Hit::PopupItem(_) | Hit::Popup) {
            self.close_popup();
            return ev;
        }
        if self.panel_open && !matches!(hit, Hit::Panel | Hit::PanelItem(_) | Hit::Notice(_) | Hit::Tray) {
            self.set_panel(false);
            ev.push(Event::Panel(false));
        }
        if self.menu_open && !matches!(hit, Hit::MenuItem(_) | Hit::Menu | Hit::Launcher) {
            self.set_menu_open(false);
            ev.push(Event::MenuClosed);
        }
        if let Some(more) = self.overlay_press(hit) {
            ev.extend(more);
            return ev;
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
                let e = self.toggle_menu();
                ev.push(e);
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
                // With one click to open, the second half of a double-click out of habit does nothing.
                if self.is_double_click(x, y, id | 0x1000_0000) != self.look.one_click {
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
            _ => {}
        }
        ev
    }

    /// The right button went down at the pointer: opens the menu of what is there.
    pub fn press_right(&mut self) -> Vec<Event> {
        let (x, y) = self.pointer;
        if self.lock.is_some() || self.setup.is_some() {
            return Vec::new();
        }
        self.close_popup();
        let hit = self.hit(x, y);
        let mut ev = Vec::new();
        if self.menu_open {
            self.set_menu_open(false);
            ev.push(Event::MenuClosed);
            return ev;
        }
        if let Hit::Title(id) | Hit::Content(id, ..) | Hit::Frame(id) = hit {
            self.raise(id);
            if self.focus != Some(id) {
                self.set_focus(Some(id));
                ev.push(Event::Focused(id));
            }
        }
        if let Hit::Icon(id) = hit
            && self.select_icons(|ic, _| ic == id)
        {
            ev.push(Event::Selected(self.selected_icons()));
        }
        if let Hit::Content(id, cx, cy) = hit {
            ev.push(Event::Context(id, cx, cy));
        }
        let items: Vec<Item> = self.context(hit);
        self.open_popup(items, x, y);
        ev
    }

    /// The left button came up.
    pub fn release(&mut self) -> Vec<Event> {
        if self.carry.is_some() {
            self.damage_carry();
            let moved = self.carry.take().is_some_and(|c| c.moved);
            let (x, y) = self.pointer;
            return if moved { alloc::vec![Event::Dropped(self.hit(x, y))] } else { Vec::new() };
        }
        if let Some(m) = self.marquee.take() {
            self.add_damage(Self::band(m.anchor, m.now));
            self.icons_active = m.moved;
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
        if self.lock.is_some() || self.setup.is_some() {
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
        self.set_panel(false);
        self.close_popup();
        self.hide_toast();
        self.drag = None;
        self.carry = None;
        self.resizing = None;
        self.marquee = None;
        self.set_hover(Hit::Desktop);
        self.cross(self.screen(), SCREEN_MS);
        self.lock = Some(Lock::new(mode).with_guard(self.can_recover, self.guard));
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
        self.guard = l.guard();
        if out == Outcome::Close {
            self.cross(self.screen(), SCREEN_MS);
            self.lock = None;
            self.damage_all();
        } else {
            self.add_damage(Lock::card(&self.m, self.main_rect()));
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

    /// Shows a new recovery key on the card.
    pub fn lock_offer_key(&mut self, key: String) {
        self.lock_do(|l| {
            l.offer_key(key);
            Outcome::None
        });
    }

    /// The answer to `Outcome::KeepKey`.
    pub fn lock_kept(&mut self, result: Result<&str, &str>) {
        self.lock_do(|l| {
            l.kept(result);
            Outcome::None
        });
    }

    /// Uptime seconds, for the wait after wrong guesses.
    pub fn lock_tick(&mut self, now: u64) {
        self.guard.2 = now;
        let changed = self.lock.as_mut().is_some_and(|l| l.tick(now));
        if changed {
            self.add_damage(Lock::card(&self.m, self.main_rect()));
        }
    }

    // ---- First-run setup ----

    pub fn setup_rect(&self) -> Rect {
        let on = self.main_rect();
        let (w, h) = Setup::size(on.w, on.h, self.m.u);
        Rect::new(on.x + (on.w - w) / 2, on.y + (on.h - h) / 2, w, h)
    }

    pub fn setup_shown(&self) -> bool {
        self.setup.is_some()
    }

    /// Opens setup over the desktop.
    pub fn show_setup(&mut self, s: Setup) {
        self.set_menu_open(false);
        self.set_panel(false);
        self.close_popup();
        self.hide_toast();
        self.drag = None;
        self.carry = None;
        self.resizing = None;
        self.marquee = None;
        self.set_hover(Hit::Desktop);
        self.cross(self.screen(), SCREEN_MS);
        self.setup = Some(s);
        self.paint_setup();
        self.damage_all();
    }

    pub fn close_setup(&mut self) {
        if self.setup.is_some() {
            self.cross(self.screen(), 2 * SCREEN_MS);
            self.setup = None;
            self.setup_pic = Canvas::new(1, 1, 0);
            self.damage_all();
        }
    }

    fn paint_setup(&mut self) {
        let r = self.setup_rect();
        if let Some(s) = &self.setup {
            if (self.setup_pic.width() as i32, self.setup_pic.height() as i32) != (r.w, r.h) {
                self.setup_pic = Canvas::new(r.w as usize, r.h as usize, 0);
            }
            s.render(&mut self.setup_pic);
            self.add_damage(r);
        }
    }

    /// Changes setup from outside (fresh facts, new colours) and redraws it.
    pub fn with_setup<R>(&mut self, f: impl FnOnce(&mut Setup) -> R) -> Option<R> {
        let r = self.setup.as_mut().map(f)?;
        self.paint_setup();
        Some(r)
    }

    fn setup_do(&mut self, f: impl FnOnce(&mut Setup, i32, i32) -> SetupOut) -> SetupOut {
        let r = self.setup_rect();
        let Some(s) = self.setup.as_mut() else { return SetupOut::None };
        let out = f(s, r.w, r.h);
        if out == SetupOut::None {
            return out;
        }
        if let SetupOut::Moved(forward) = out
            && self.fx.motion
        {
            let old = core::mem::replace(&mut self.setup_pic, Canvas::new(1, 1, 0));
            self.motion.slide = Some((old, forward, motion::Run::default()));
        }
        self.paint_setup();
        out
    }

    pub fn setup_key(&mut self, k: KeyIn) -> SetupOut {
        self.setup_do(|s, w, h| s.key(k, w, h))
    }

    pub fn setup_wheel(&mut self, rows: i32) {
        self.setup_do(|s, w, h| if s.wheel(rows, w, h) { SetupOut::Redraw } else { SetupOut::None });
    }

    /// The pointer moved over the lock card or setup.
    fn hover_card(&mut self, x: i32, y: i32) {
        let screen = self.main_rect();
        if let Some(l) = self.lock.as_mut() {
            if l.hover(&self.m, screen, x, y) {
                self.add_damage(Lock::card(&self.m, screen));
            }
            return;
        }
        let r = self.setup_rect();
        if self.setup.as_mut().is_some_and(|s| s.hover(Some((x - r.x, y - r.y)), r.w, r.h)) {
            self.paint_setup();
        }
    }

    /// A press while the lock card or setup is up goes to it and nowhere else.
    fn press_card(&mut self, x: i32, y: i32) -> Vec<Event> {
        if self.lock.is_some() {
            let (m, screen) = (self.m, self.main_rect());
            let out = self.lock_do(|l| l.click(&m, screen, x, y).unwrap_or(Outcome::None));
            return if out == Outcome::None { Vec::new() } else { alloc::vec![Event::Lock(out)] };
        }
        let r = self.setup_rect();
        let out = if r.contains(x, y) { self.setup_do(|s, w, h| s.click(x - r.x, y - r.y, w, h)) } else { SetupOut::None };
        if matches!(out, SetupOut::None | SetupOut::Redraw) { Vec::new() } else { alloc::vec![Event::Setup(out)] }
    }

    // ---- Damage ----

    pub fn add_damage(&mut self, r: Rect) {
        let r = r.intersect(&self.screen());
        if !r.is_empty() {
            self.damage.push(r);
        }
    }

    /// An outline `line` pixels wide went from `old` to `new`: only the strips around what both have
    /// inside look different, so a big outline costs hardly more to move than a small one.
    fn damage_outline(&mut self, old: Rect, new: Rect, line: i32) {
        let all = old.union(&new);
        let same = old.inset(line).intersect(&new.inset(line));
        if same.is_empty() {
            self.add_damage(all);
            return;
        }
        self.add_damage(Rect::new(all.x, all.y, all.w, same.y - all.y));
        self.add_damage(Rect::new(all.x, same.bottom(), all.w, all.bottom() - same.bottom()));
        self.add_damage(Rect::new(all.x, same.y, same.x - all.x, same.h));
        self.add_damage(Rect::new(same.right(), same.y, all.right() - same.right(), same.h));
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

    /// The rectangles to redraw since last time, merged where one box costs little more than both
    /// (and all together when there is a flood of them). Two long strips that only touch at a corner stay
    /// two: their common box would be the whole area between them. Drawing the corner twice is harmless.
    pub fn take_damage(&mut self) -> Vec<Rect> {
        let mut rs = core::mem::take(&mut self.damage);
        let mut merged = true;
        while merged {
            merged = false;
            'outer: for i in 0..rs.len() {
                for j in i + 1..rs.len() {
                    let u = rs[i].union(&rs[j]);
                    if u.area() <= (rs[i].area() + rs[j].area()) * 5 / 4 {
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
}

#[cfg(test)]
mod tests;
