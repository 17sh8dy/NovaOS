//! What opens above the windows: the launcher (with search), right-click menus, the panel behind the
//! clock (quick settings and notifications), and the notifications that pop up beside it.

use crate::catalog;
use crate::motion::{FADE_MS, Riser};
use crate::settings::{Appearance, Cat, Key, SetAct};
use crate::ui::{self, KeyIn, Kind, Widget};
use crate::{Desktop, Event, Hit, State};
use alloc::string::String;
use alloc::vec::Vec;
use nova_gfx::{Face, Icon, Rect, icon_side, label_height, label_width};

/// Something a menu entry, a notification or a panel button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cmd {
    Open(u32),
    Restore(u32),
    Minimize(u32),
    Maximize(u32),
    Close(u32),
    ShowDesktop,
    /// A page of Settings.
    Settings(Cat),
    /// Change a setting directly.
    Set(SetAct),
    Lock,
    /// First-run setup, where it was left.
    Setup,
    ClearNotices,
    /// Forget notification number n.
    Dismiss(usize),
    /// An app's own menu entry.
    App(u32),
    /// Delete an app from the desktop and the launcher (its id).
    Remove(u32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub icon: Icon,
    pub label: String,
    pub cmd: Cmd,
    pub enabled: bool,
}

impl Item {
    pub fn new(icon: Icon, label: &str, cmd: Cmd) -> Self {
        Self { icon, label: String::from(label), cmd, enabled: true }
    }

    pub fn when(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }
}

pub(crate) struct Popup {
    pub rect: Rect,
    pub items: Vec<Item>,
    pub sel: Option<usize>,
}

/// How a notification is marked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Info,
    Good,
    Warning,
}

/// Something that really happened, told once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub icon: Icon,
    pub tone: Tone,
    pub title: String,
    pub text: String,
    /// What a click on it does.
    pub cmd: Option<Cmd>,
    /// The clock when it came (filled in by the desktop).
    pub time: String,
}

impl Notice {
    pub fn new(icon: Icon, tone: Tone, title: &str, text: &str, cmd: Option<Cmd>) -> Self {
        Self { icon, tone, title: String::from(title), text: String::from(text), cmd, time: String::new() }
    }
}

const KEEP: usize = 20;
/// How many the panel lists at once.
const LISTED: usize = 4;
const TOAST_MS: u64 = 6000;

impl Desktop {
    // ---- The launcher ----

    /// Entries that are actions (lock, restart) sit in the launcher's bottom row.
    fn is_action(id: u32) -> bool {
        id >= catalog::LOCK
    }

    fn matches(&self, i: usize) -> bool {
        self.query.is_empty() || self.menu[i].0.to_ascii_lowercase().contains(&self.query.to_ascii_lowercase())
    }

    /// The app entries shown now (all, or those that match the search).
    pub(crate) fn menu_apps(&self) -> Vec<usize> {
        (0..self.menu.len()).filter(|&i| !Self::is_action(self.menu[i].1) && self.matches(i)).collect()
    }

    fn menu_actions(&self) -> Vec<usize> {
        (0..self.menu.len()).filter(|&i| Self::is_action(self.menu[i].1)).collect()
    }

    pub fn menu_rect(&self) -> Rect {
        let u = self.m.u;
        // As tall as all entries need, so it does not jump while searching.
        let apps = self.menu.iter().filter(|(_, id)| !Self::is_action(*id)).count() as i32;
        let h = 66 * u + (apps + 3) / 4 * 92 * u + 58 * u;
        let w = 408 * u;
        let l = self.launcher();
        let x = if self.look.taskbar_center { self.main_rect().x + (self.main_rect().w - w) / 2 } else { l.x + 4 * u };
        Rect::new(x, self.taskbar().y - h - 10 * u, w, h)
    }

    pub(crate) fn menu_search(&self) -> Rect {
        let (r, u) = (self.menu_rect(), self.m.u);
        Rect::new(r.x + 14 * u, r.y + 14 * u, r.w - 28 * u, 38 * u)
    }

    /// Screen rectangle of launcher entry `i` (empty while a search hides it).
    pub fn menu_item(&self, i: usize) -> Rect {
        let (r, u) = (self.menu_rect(), self.m.u);
        if let Some(n) = self.menu_apps().iter().position(|&k| k == i) {
            let (n, w) = (n as i32, (r.w - 28 * u) / 4);
            return Rect::new(r.x + 14 * u + n % 4 * w, r.y + 62 * u + n / 4 * 92 * u, w - 4 * u, 88 * u);
        }
        if let Some(n) = self.menu_actions().iter().position(|&k| k == i) {
            let w = 104 * u;
            return Rect::new(r.right() - 14 * u - (n as i32 + 1) * (w + 6 * u) + 6 * u, r.bottom() - 46 * u, w, 34 * u);
        }
        Rect::default()
    }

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

    fn overlay_area(&self, r: Rect) -> Rect {
        let a = r.union(&self.shadow(r));
        Rect::new(a.x, a.y, a.w, a.h + 14 * self.m.u)
    }

    pub(crate) fn set_menu_open(&mut self, open: bool) {
        if self.menu_open != open {
            let area = self.overlay_area(self.menu_rect());
            self.add_damage(area);
            self.cross(area, FADE_MS);
            self.menu_open = open;
            self.query.clear();
            self.menu_sel = None;
            if open {
                self.close_popup();
                self.set_panel(false);
                self.rise(Riser::Menu, area);
            }
            self.damage_taskbar();
        }
    }

    /// The Windows key: opens or closes the launcher.
    pub fn toggle_menu(&mut self) -> Event {
        let open = !self.menu_open;
        self.set_menu_open(open);
        if open { Event::MenuOpened } else { Event::MenuClosed }
    }

    // ---- Right-click menus ----

    pub(crate) fn popup_item(&self, i: usize) -> Rect {
        let u = self.m.u;
        self.popup.as_ref().map_or(Rect::default(), |p| Rect::new(p.rect.x + 5 * u, p.rect.y + 5 * u + i as i32 * 34 * u, p.rect.w - 10 * u, 34 * u))
    }

    /// Opens a menu with its corner at (x, y), moved so that it fits on that monitor.
    pub fn open_popup(&mut self, items: Vec<Item>, x: i32, y: i32) {
        self.close_popup();
        if items.is_empty() {
            return;
        }
        let u = self.m.u;
        let w = items.iter().map(|i| label_width(Face::Body, u, &i.label)).max().unwrap_or(0) + icon_side(18, u) + 52 * u;
        let h = items.len() as i32 * 34 * u + 10 * u;
        let on = self.monitor_at(x);
        let rect = Rect::new(x.min(on.right() - w - 4 * u).max(on.x), if y + h > on.bottom() - 4 * u { (y - h).max(on.y) } else { y }, w, h);
        let area = self.overlay_area(rect);
        self.cross(area, FADE_MS);
        self.popup = Some(Popup { rect, items, sel: None });
        self.add_damage(area);
        let (px, py) = self.pointer;
        self.set_hover(self.hit(px, py));
    }

    pub fn popup_items(&self) -> Option<Vec<(String, Rect)>> {
        self.popup.as_ref().map(|p| p.items.iter().enumerate().map(|(i, it)| (it.label.clone(), self.popup_item(i))).collect())
    }

    pub(crate) fn close_popup(&mut self) -> bool {
        let Some(p) = self.popup.take() else { return false };
        let area = self.overlay_area(p.rect);
        self.cross(area, FADE_MS);
        self.add_damage(area);
        true
    }

    /// What a right-click on `hit` offers (nothing where an app has its own menu).
    pub(crate) fn context(&self, hit: Hit) -> Vec<Item> {
        let window = |id: u32| {
            let Some(w) = self.window(id) else { return Vec::new() };
            let min = w.state == State::Minimized;
            alloc::vec![
                Item::new(Icon::AppWindow, "Restore", Cmd::Restore(id)).when(min || w.restore.is_some()),
                Item::new(Icon::Minus, "Minimize", Cmd::Minimize(id)).when(!min),
                Item::new(Icon::Square, "Maximize", Cmd::Maximize(id)).when(w.resizable && w.restore.is_none()),
                Item::new(Icon::X, "Close", Cmd::Close(id)),
            ]
        };
        match hit {
            Hit::Desktop => alloc::vec![
                Item::new(Icon::Palette, "Personalize", Cmd::Settings(Cat::Personal)),
                Item::new(Icon::LayoutGrid, "Apps", Cmd::Settings(Cat::Apps)),
                Item::new(Icon::Folder, "Open Files", Cmd::Open(catalog::FILES)),
                Item::new(Icon::Terminal, "Open Terminal", Cmd::Open(catalog::TERMINAL)),
                Item::new(Icon::Lock, "Lock", Cmd::Lock),
            ],
            Hit::Icon(id) => {
                // What Nova needs has the entry too, greyed out: that says it on the spot.
                alloc::vec![Item::new(Icon::ArrowRight, "Open", Cmd::Open(id)), Item::new(Icon::Trash2, "Delete", Cmd::Remove(id)).when(catalog::removable(id).is_some())]
            }
            Hit::TaskButton(id) | Hit::Title(id) => window(id),
            Hit::Taskbar | Hit::Launcher | Hit::Tray => alloc::vec![
                Item::new(Icon::Monitor, "Show desktop", Cmd::ShowDesktop),
                Item::new(Icon::PanelBottom, "Taskbar settings", Cmd::Settings(Cat::Desktop)),
                Item::new(Icon::Cpu, "System", Cmd::Open(catalog::SYSTEM)),
            ],
            _ => Vec::new(),
        }
    }

    /// Carries out what the desktop can do itself; the rest goes to the kernel as [`Event::Command`].
    pub(crate) fn run_cmd(&mut self, cmd: Cmd) -> Vec<Event> {
        match cmd {
            Cmd::Restore(id) if self.is_maximized(id) && self.state(id) == Some(State::Open) => {
                self.toggle_maximize(id);
                alloc::vec![Event::Resized(id)]
            }
            Cmd::Restore(id) => {
                self.show(id);
                alloc::vec![Event::Restored(id)]
            }
            Cmd::Minimize(id) => {
                self.minimize(id);
                alloc::vec![Event::Minimized(id)]
            }
            Cmd::Maximize(id) => {
                if self.toggle_maximize(id) { alloc::vec![Event::Resized(id)] } else { Vec::new() }
            }
            Cmd::Close(id) => {
                self.close(id);
                alloc::vec![Event::Closed(id)]
            }
            Cmd::ShowDesktop => {
                let open: Vec<u32> = self.stacking().into_iter().filter(|&id| self.state(id) == Some(State::Open)).collect();
                open.into_iter()
                    .map(|id| {
                        self.minimize(id);
                        Event::Minimized(id)
                    })
                    .collect()
            }
            Cmd::ClearNotices => {
                let r = self.panel_area();
                self.cross(r, FADE_MS);
                self.notices.clear();
                self.add_damage(r);
                Vec::new()
            }
            Cmd::Dismiss(i) => {
                if i < self.notices.len() {
                    let r = self.panel_area();
                    self.cross(r, FADE_MS);
                    self.notices.remove(i);
                    self.add_damage(r);
                }
                Vec::new()
            }
            other => alloc::vec![Event::Command(other)],
        }
    }

    // ---- Notifications ----

    /// Adds a notification: listed in the panel, and shown for a while unless that is turned off
    /// (or the screen is locked, or setup is open).
    pub fn notify(&mut self, mut n: Notice) {
        n.time = self.clock.clone();
        // The same thing again replaces the old one instead of piling up.
        self.notices.retain(|o| o.title != n.title);
        self.notices.insert(0, n);
        self.notices.truncate(KEEP);
        self.damage_taskbar();
        if self.panel_open {
            self.add_damage(self.panel_area());
            return;
        }
        self.unread = true;
        if self.look.notify && self.lock.is_none() && self.setup.is_none() {
            self.show_toast();
        }
    }

    pub fn notices(&self) -> &[Notice] {
        &self.notices
    }

    /// Forgets the notification with this title (what it said is no longer true).
    pub fn withdraw(&mut self, title: &str) {
        let n = self.notices.len();
        if self.notices.first().is_some_and(|x| x.title == title) {
            self.hide_toast();
        }
        self.notices.retain(|x| x.title != title);
        if self.notices.len() != n {
            self.unread &= !self.notices.is_empty();
            self.damage_taskbar();
            self.add_damage(self.panel_area());
        }
    }

    pub fn toast_rect(&self) -> Rect {
        let u = self.m.u;
        Rect::new(self.taskbar().right() - 352 * u, self.taskbar().y - 90 * u, 340 * u, 78 * u)
    }

    fn show_toast(&mut self) {
        let area = self.overlay_area(self.toast_rect());
        self.cross(area, FADE_MS);
        self.rise(Riser::Toast, area);
        self.toast_until = Some(self.now_ms + TOAST_MS);
        self.add_damage(area);
    }

    pub(crate) fn hide_toast(&mut self) {
        if self.toast_until.take().is_some() {
            let area = self.overlay_area(self.toast_rect());
            self.cross(area, FADE_MS);
            self.add_damage(area);
        }
    }

    pub(crate) fn expire_toast(&mut self, now: u64) {
        // It stays while the pointer is on it.
        if self.toast_until.is_some_and(|t| now >= t) && self.hover != Hit::Toast {
            self.hide_toast();
        }
    }

    // ---- The panel ----

    pub fn panel_is_open(&self) -> bool {
        self.panel_open
    }

    pub fn panel_rect(&self) -> Rect {
        let u = self.m.u;
        let (w, h) = (360 * u, 496 * u);
        Rect::new(self.taskbar().right() - w - 10 * u, (self.taskbar().y - h - 10 * u).max(0), w, h)
    }

    pub(crate) fn panel_area(&self) -> Rect {
        self.overlay_area(self.panel_rect())
    }

    pub(crate) fn set_panel(&mut self, open: bool) {
        if self.panel_open != open {
            let area = self.panel_area();
            self.hide_toast();
            self.cross(area, FADE_MS);
            self.panel_open = open;
            self.unread = false;
            if open {
                self.set_menu_open(false);
                self.close_popup();
                self.rise(Riser::Panel, area);
            }
            self.add_damage(area);
            self.damage_taskbar();
        }
    }

    /// Height of one listed notification.
    fn notice_h(&self) -> i32 {
        68 * self.m.u
    }

    pub(crate) fn notice_rect(&self, i: usize) -> Rect {
        let (r, u) = (self.panel_rect(), self.m.u);
        Rect::new(r.x + 14 * u, r.y + 188 * u + i as i32 * (self.notice_h() + 6 * u), r.w - 28 * u, self.notice_h())
    }

    pub(crate) fn listed(&self) -> usize {
        let room = ((self.panel_rect().bottom() - 8 * self.m.u - self.notice_rect(0).y) / (self.notice_h() + 6 * self.m.u)).max(0) as usize;
        self.notices.len().min(room).min(LISTED)
    }

    /// The panel's buttons.
    pub fn panel_widgets(&self) -> Vec<Widget<Cmd>> {
        let (r, u) = (self.panel_rect(), self.m.u);
        let s = &self.look;
        let mut v = Vec::new();
        let (gap, h) = (8 * u, 40 * u);
        let w = (r.w - 28 * u - 2 * gap) / 3;
        let light = s.appearance == Appearance::Light;
        let quick = [
            (if light { Icon::Sun } else { Icon::Moon }, if light { "Light" } else { "Dark" }, light, Cmd::Set(SetAct::Pick(Key::Appearance, if light { 0 } else { 1 }))),
            (if s.notify { Icon::Bell } else { Icon::BellOff }, if s.notify { "Alerts" } else { "Quiet" }, s.notify, Cmd::Set(SetAct::Flip(Key::Notify))),
            (Icon::Zap, "Motion", !s.reduce_motion, Cmd::Set(SetAct::Flip(Key::Motion))),
        ];
        for (i, (icon, label, on, cmd)) in quick.into_iter().enumerate() {
            v.push(Widget::new(Rect::new(r.x + 14 * u + i as i32 * (w + gap), r.y + 74 * u, w, h), Kind::Segment(on), label, cmd).icon(icon));
        }
        let small = 34 * u;
        v.push(Widget::new(Rect::new(r.right() - 14 * u - small, r.y + 18 * u, small, small), Kind::Quiet, "", Cmd::Settings(Cat::Personal)).icon(Icon::Settings));
        v.push(Widget::new(Rect::new(r.right() - 18 * u - 2 * small, r.y + 18 * u, small, small), Kind::Quiet, "", Cmd::Lock).icon(Icon::Lock));
        if !self.notices.is_empty() {
            let cw = ui::button_w(u, "Clear all", false);
            v.push(Widget::new(Rect::new(r.right() - 10 * u - cw, r.y + 146 * u, cw, small), Kind::Quiet, "Clear all", Cmd::ClearNotices));
        }
        for i in 0..self.listed() {
            let n = self.notice_rect(i);
            v.push(Widget::new(Rect::new(n.right() - 28 * u, n.y + 4 * u, 24 * u, 24 * u), Kind::Quiet, "", Cmd::Dismiss(i)).icon(Icon::X));
        }
        v
    }

    // ---- Clicks and keys ----

    /// A press while the launcher, a menu, the panel or a notification is involved. `None`: not for them.
    pub(crate) fn overlay_press(&mut self, hit: Hit) -> Option<Vec<Event>> {
        match hit {
            Hit::PopupItem(i) => {
                let it = self.popup.as_ref().and_then(|p| p.items.get(i)).filter(|i| i.enabled).map(|i| i.cmd)?;
                self.close_popup();
                Some(self.run_cmd(it))
            }
            Hit::Popup | Hit::Menu | Hit::Panel => Some(Vec::new()),
            Hit::PanelItem(i) => {
                let cmd = self.panel_widgets().get(i)?.act;
                // Quick settings leave it open, so more than one can be changed.
                if matches!(cmd, Cmd::Lock | Cmd::Settings(_)) {
                    self.set_panel(false);
                }
                Some(self.run_cmd(cmd))
            }
            Hit::Notice(i) => {
                let cmd = self.notices.get(i)?.cmd;
                if cmd.is_some() {
                    self.set_panel(false);
                }
                Some(cmd.map_or(Vec::new(), |c| self.run_cmd(c)))
            }
            Hit::Toast => {
                let cmd = self.notices.first().and_then(|n| n.cmd);
                self.hide_toast();
                self.unread = false;
                self.damage_taskbar();
                Some(cmd.map_or(Vec::new(), |c| self.run_cmd(c)))
            }
            Hit::Tray => {
                let open = !self.panel_open;
                self.set_panel(open);
                Some(alloc::vec![Event::Panel(open)])
            }
            _ => None,
        }
    }

    /// Is something open that takes the keyboard?
    pub fn overlay_open(&self) -> bool {
        self.menu_open || self.popup.is_some() || self.panel_open
    }

    /// A key while [`Desktop::overlay_open`].
    pub fn overlay_key(&mut self, k: KeyIn) -> Vec<Event> {
        if self.popup.is_some() {
            return self.popup_key(k);
        }
        if self.panel_open {
            if k == KeyIn::Escape {
                self.set_panel(false);
                return alloc::vec![Event::Panel(false)];
            }
            return Vec::new();
        }
        let apps = self.menu_apps();
        let at = self.menu_sel.and_then(|s| apps.iter().position(|&i| i == s));
        let last = apps.len().saturating_sub(1);
        let to = match k {
            KeyIn::Escape if !self.query.is_empty() => {
                self.query.clear();
                None
            }
            KeyIn::Escape => {
                self.set_menu_open(false);
                return alloc::vec![Event::MenuClosed];
            }
            KeyIn::Enter => {
                let Some(id) = at.map(|n| self.menu[apps[n]].1) else { return Vec::new() };
                self.set_menu_open(false);
                return alloc::vec![Event::MenuChose(id)];
            }
            KeyIn::Right | KeyIn::Tab => Some(at.map_or(0, |n| (n + 1).min(last))),
            KeyIn::Left | KeyIn::BackTab => Some(at.map_or(0, |n| n.saturating_sub(1))),
            KeyIn::Down => Some(at.map_or(0, |n| if n + 4 <= last { n + 4 } else { n })),
            KeyIn::Up => Some(at.map_or(0, |n| if n >= 4 { n - 4 } else { n })),
            KeyIn::Backspace => {
                self.query.pop();
                Some(0).filter(|_| !self.query.is_empty())
            }
            KeyIn::Char(c) if !c.is_control() && self.query.chars().count() < 24 => {
                self.query.push(c);
                Some(0)
            }
            _ => return Vec::new(),
        };
        // The entries shown may just have changed; the first match is ready for Enter.
        self.menu_sel = to.and_then(|n| self.menu_apps().get(n).copied());
        self.add_damage(self.menu_rect());
        Vec::new()
    }

    fn popup_key(&mut self, k: KeyIn) -> Vec<Event> {
        let Some(p) = &mut self.popup else { return Vec::new() };
        let n = p.items.len();
        match k {
            KeyIn::Down | KeyIn::Up | KeyIn::Tab | KeyIn::BackTab => {
                let back = matches!(k, KeyIn::Up | KeyIn::BackTab);
                let mut i = p.sel.unwrap_or(if back { 0 } else { n - 1 });
                for _ in 0..n {
                    i = if back { (i + n - 1) % n } else { (i + 1) % n };
                    if p.items[i].enabled {
                        p.sel = Some(i);
                        break;
                    }
                }
                let r = p.rect;
                self.add_damage(r);
                Vec::new()
            }
            KeyIn::Enter => {
                let cmd = p.sel.map(|i| p.items[i].cmd);
                self.close_popup();
                cmd.map_or(Vec::new(), |c| self.run_cmd(c))
            }
            KeyIn::Escape => {
                self.close_popup();
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    pub(crate) fn overlay_hit(&self, x: i32, y: i32) -> Option<Hit> {
        if let Some(p) = &self.popup
            && p.rect.contains(x, y)
        {
            return Some((0..p.items.len()).find(|&i| p.items[i].enabled && self.popup_item(i).contains(x, y)).map_or(Hit::Popup, Hit::PopupItem));
        }
        if self.menu_open && self.menu_rect().contains(x, y) {
            return Some((0..self.menu.len()).find(|&i| self.menu_item(i).contains(x, y)).map_or(Hit::Menu, Hit::MenuItem));
        }
        if self.panel_open && self.panel_rect().contains(x, y) {
            if let Some(i) = ui::at(&self.panel_widgets(), x, y) {
                return Some(Hit::PanelItem(i));
            }
            return Some((0..self.listed()).find(|&i| self.notice_rect(i).contains(x, y)).map_or(Hit::Panel, Hit::Notice));
        }
        if self.toast_until.is_some() && self.toast_rect().contains(x, y) {
            return Some(Hit::Toast);
        }
        None
    }

    /// Text height helper for the drawing side.
    pub(crate) fn text_h(&self, f: Face) -> i32 {
        label_height(f, self.m.u)
    }
}
