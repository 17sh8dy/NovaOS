//! Settings: what Nova remembers in `/system/settings`, and the window that changes it.
//!
//! [`Settings`] is the data. A [`Key`] names one thing that can be set; [`row`] describes how it is shown
//! (title, help, [`Control`]) and [`Settings::apply`] changes it. The Settings window and first-run setup
//! both show the same rows, so there is one implementation of every setting.
//!
//! The file is plain `key = value` lines, so it can be read with `cat` and fixed by hand;
//! unknown keys and bad values are ignored (the default is kept).

use crate::catalog::{self, APPS};
use crate::theme::{ACCENTS, Effects, Palette, Perf, WALLPAPERS};
use crate::ui::{self, KeyIn, Kind, Widget};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use nova_gfx::{Canvas, Face, Icon, Rect, icon_side, label_fit, label_height, label_width, label_wrap};

pub const LOCK_CHOICES: [u32; 6] = [0, 1, 5, 10, 30, 60];
/// Time zone limits, minutes.
pub const MIN_OFFSET: i32 = -12 * 60;
pub const MAX_OFFSET: i32 = 14 * 60;
/// Nova's browser: made for this kernel, with the name and look of the Vexa for Windows.
pub const VEXA: &str = "Vexa";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Appearance {
    #[default]
    Dark,
    Light,
    /// Light from 7:00 to 19:00, dark otherwise.
    Auto,
}

/// The most monitors Nova drives (NovaBoot reports no more).
pub const MAX_MONITORS: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// 0 = never.
    pub lock_minutes: u32,
    pub utc_offset_min: i32,
    /// Index into [`WALLPAPERS`].
    pub wallpaper: usize,
    /// The path of a picture of the user's own to show instead; empty = the wallpaper.
    pub picture: String,
    /// True: 13:05. False: 1:05 PM.
    pub clock_24h: bool,
    pub appearance: Appearance,
    /// Index into [`ACCENTS`].
    pub accent: usize,
    pub reduce_motion: bool,
    pub perf: Perf,
    /// Smaller desktop icons and list rows.
    pub compact: bool,
    pub taskbar_center: bool,
    /// Window names on the taskbar, not only icons.
    pub taskbar_labels: bool,
    /// One click opens desktop icons and folders in Files; otherwise it takes two.
    pub one_click: bool,
    pub large_pointer: bool,
    /// Show notifications as they arrive (they are listed in the panel either way).
    pub notify: bool,
    /// Which of [`APPS`] are there, on the desktop and in the launcher (bit = position in the list). Those
    /// that cannot be deleted always are.
    pub icons: u32,
    /// The browser to use, by name; empty = not decided.
    pub browser: String,
    /// The monitor with the icons and the taskbar, counted from 0 as the firmware lists them.
    pub main_monitor: usize,
    /// The monitors stand the other way round: the last one is on the left.
    pub monitors_swapped: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            lock_minutes: 10,
            utc_offset_min: 0,
            wallpaper: 0,
            picture: String::new(),
            clock_24h: true,
            appearance: Appearance::Dark,
            accent: 0,
            reduce_motion: false,
            perf: Perf::Balanced,
            compact: false,
            taskbar_center: false,
            taskbar_labels: true,
            one_click: false,
            large_pointer: false,
            notify: true,
            icons: (1 << APPS.len()) - 1,
            browser: String::from(VEXA),
            main_monitor: 0,
            monitors_swapped: false,
        }
    }
}

/// "UTC+05:30".
pub fn offset_text(min: i32) -> String {
    let sign = if min < 0 { '-' } else { '+' };
    let a = min.unsigned_abs();
    alloc::format!("UTC{sign}{:02}:{:02}", a / 60, a % 60)
}

fn on_off(b: bool) -> &'static str {
    if b { "on" } else { "off" }
}

impl Settings {
    pub fn parse(text: &str) -> Settings {
        let mut s = Settings::default();
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else { continue };
            let v = v.trim();
            let is = |a: &str| v.eq_ignore_ascii_case(a);
            let flag = |old: bool| if is("on") { true } else if is("off") { false } else { old };
            match k.trim() {
                "lock_minutes" => {
                    if let Some(n) = v.parse::<u32>().ok().filter(|n| LOCK_CHOICES.contains(n)) {
                        s.lock_minutes = n;
                    }
                }
                "utc_offset_minutes" => {
                    if let Some(n) = v.parse::<i32>().ok().filter(|n| (MIN_OFFSET..=MAX_OFFSET).contains(n) && n % 30 == 0) {
                        s.utc_offset_min = n;
                    }
                }
                "clock" => match v.to_ascii_lowercase().as_str() {
                    "24h" | "24" => s.clock_24h = true,
                    "12h" | "12" => s.clock_24h = false,
                    _ => {}
                },
                "wallpaper" => {
                    if let Some(i) = WALLPAPERS.iter().position(|t| is(t.name)) {
                        s.wallpaper = i;
                    }
                }
                "picture" => s.picture = v.chars().filter(|c| !c.is_control()).take(300).collect(),
                "appearance" => match v.to_ascii_lowercase().as_str() {
                    "dark" => s.appearance = Appearance::Dark,
                    "light" => s.appearance = Appearance::Light,
                    "auto" => s.appearance = Appearance::Auto,
                    _ => {}
                },
                "accent" => {
                    if let Some(i) = ACCENTS.iter().position(|a| is(a.name)) {
                        s.accent = i;
                    }
                }
                "performance" => match v.to_ascii_lowercase().as_str() {
                    "balanced" => s.perf = Perf::Balanced,
                    "performance" => s.perf = Perf::Performance,
                    "quality" => s.perf = Perf::Quality,
                    _ => {}
                },
                "reduce_motion" => s.reduce_motion = flag(s.reduce_motion),
                "compact" => s.compact = flag(s.compact),
                "taskbar_center" => s.taskbar_center = flag(s.taskbar_center),
                "taskbar_labels" => s.taskbar_labels = flag(s.taskbar_labels),
                "one_click" => s.one_click = flag(s.one_click),
                "large_pointer" => s.large_pointer = flag(s.large_pointer),
                "notifications" => s.notify = flag(s.notify),
                "apps" => {
                    s.icons = APPS.iter().enumerate().filter(|(_, a)| v.split(',').any(|n| n.trim().eq_ignore_ascii_case(a.name))).fold(catalog::always(), |m, (i, _)| m | 1 << i);
                }
                "main_monitor" => {
                    if let Some(n) = v.parse::<usize>().ok().filter(|n| (1..=MAX_MONITORS).contains(n)) {
                        s.main_monitor = n - 1;
                    }
                }
                "monitors_swapped" => s.monitors_swapped = flag(s.monitors_swapped),
                "browser" => s.browser = v.chars().filter(|c| !c.is_control()).take(32).collect(),
                _ => {}
            }
        }
        s
    }

    pub fn to_text(&self) -> String {
        let icons: Vec<&str> = APPS.iter().enumerate().filter(|(i, _)| self.icons & 1 << i != 0).map(|(_, a)| a.name).collect();
        alloc::format!(
            "# Nova settings (written by the Settings app; plain text, safe to edit)\n\
             lock_minutes = {}\nutc_offset_minutes = {}\nclock = {}\nwallpaper = {}\npicture = {}\nappearance = {}\naccent = {}\nperformance = {}\n\
             reduce_motion = {}\ncompact = {}\ntaskbar_center = {}\ntaskbar_labels = {}\none_click = {}\nlarge_pointer = {}\nnotifications = {}\n\
             apps = {}\nbrowser = {}\nmain_monitor = {}\nmonitors_swapped = {}\n",
            self.lock_minutes,
            self.utc_offset_min,
            if self.clock_24h { "24h" } else { "12h" },
            self.paper().name,
            self.picture,
            match self.appearance {
                Appearance::Dark => "dark",
                Appearance::Light => "light",
                Appearance::Auto => "auto",
            },
            ACCENTS[self.accent.min(ACCENTS.len() - 1)].name,
            match self.perf {
                Perf::Balanced => "balanced",
                Perf::Performance => "performance",
                Perf::Quality => "quality",
            },
            on_off(self.reduce_motion),
            on_off(self.compact),
            on_off(self.taskbar_center),
            on_off(self.taskbar_labels),
            on_off(self.one_click),
            on_off(self.large_pointer),
            on_off(self.notify),
            icons.join(", "),
            self.browser,
            self.main_monitor + 1,
            on_off(self.monitors_swapped)
        )
    }

    /// Is this app (by id) there?
    pub fn has_app(&self, id: u32) -> bool {
        APPS.iter().position(|a| a.id == id).is_none_or(|i| self.icons & 1 << i != 0)
    }

    pub fn paper(&self) -> &'static crate::theme::Wallpaper {
        &WALLPAPERS[self.wallpaper.min(WALLPAPERS.len() - 1)]
    }

    /// The colours to use at this hour of the day.
    pub fn palette(&self, hour: u8) -> Palette {
        let dark = match self.appearance {
            Appearance::Dark => true,
            Appearance::Light => false,
            Appearance::Auto => !(7..19).contains(&hour),
        };
        Palette::new(dark, self.accent)
    }

    pub fn effects(&self) -> Effects {
        Effects::new(self.perf, self.reduce_motion)
    }

    pub fn lock_text(&self) -> String {
        match self.lock_minutes {
            0 => String::from("Never"),
            1 => String::from("1 minute"),
            n => alloc::format!("{n} minutes"),
        }
    }

    /// Carries out what a control asks for. Returns true if a setting changed.
    pub fn apply(&mut self, act: SetAct, facts: &Facts) -> bool {
        let before = self.clone();
        match act {
            SetAct::Pick(key, i) => match key {
                Key::Appearance => self.appearance = [Appearance::Dark, Appearance::Light, Appearance::Auto][i.min(2)],
                Key::Accent => self.accent = i.min(ACCENTS.len() - 1),
                Key::Wallpaper => {
                    self.wallpaper = i.min(WALLPAPERS.len() - 1);
                    self.picture.clear();
                }
                Key::Pictures => {
                    if let Some(p) = facts.pictures.get(i) {
                        self.picture = p.path.clone();
                    }
                }
                Key::Perf => self.perf = [Perf::Balanced, Perf::Performance, Perf::Quality][i.min(2)],
                Key::Density => self.compact = i == 1,
                Key::TaskbarPlace => self.taskbar_center = i == 1,
                Key::Clock => self.clock_24h = i == 0,
                Key::Pointer => self.large_pointer = i == 1,
                Key::MainMonitor => self.main_monitor = i,
                Key::MonitorOrder => self.monitors_swapped = i == 1,
                Key::Browser => self.browser = facts.browser_choices().get(i).filter(|_| i > 0).cloned().unwrap_or_default(),
                _ => {}
            },
            SetAct::Step(Key::LockIdle, dir) => {
                let i = LOCK_CHOICES.iter().position(|&n| n == self.lock_minutes).unwrap_or(3) as i32;
                self.lock_minutes = LOCK_CHOICES[(i + dir).clamp(0, LOCK_CHOICES.len() as i32 - 1) as usize];
            }
            SetAct::Step(Key::TimeZone, dir) => self.utc_offset_min = (self.utc_offset_min + 30 * dir).clamp(MIN_OFFSET, MAX_OFFSET),
            SetAct::Flip(key) => match key {
                Key::Motion => self.reduce_motion = !self.reduce_motion,
                Key::TaskbarLabels => self.taskbar_labels = !self.taskbar_labels,
                Key::OneClick => self.one_click = !self.one_click,
                Key::Notify => self.notify = !self.notify,
                Key::AppIcon(i) if APPS.get(i).is_some_and(|a| a.removable) => self.icons ^= 1 << i,
                _ => {}
            },
            _ => {}
        }
        *self != before
    }
}

// ---- Rows: how each setting is shown ----

/// One thing that can be set, pressed or read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Appearance,
    Accent,
    Wallpaper,
    /// The user's own pictures.
    Pictures,
    Density,
    TaskbarPlace,
    TaskbarLabels,
    MainMonitor,
    MonitorOrder,
    OneClick,
    Notify,
    /// Is entry number n of [`APPS`] there?
    AppIcon(usize),
    Browser,
    Perf,
    Motion,
    Pointer,
    Clock,
    TimeZone,
    LockIdle,
    Password,
    RecoveryKey,
    RemovePassword,
    LockNow,
    RunSetup,
    /// Facts, not settings.
    Id,
    Storage,
    Telemetry,
    Encryption,
    About(usize),
}

/// What a control asks for when it is used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetAct {
    Pick(Key, usize),
    Step(Key, i32),
    Flip(Key),
    /// A button the kernel acts on (the password card, setup, ...).
    Press(Key),
    /// Only inside the window: another page, or an empty search.
    Page(Cat),
    ClearSearch,
}

/// A picture the background can be, with a small version of it once there is one.
#[derive(Clone)]
pub struct Picture {
    pub path: String,
    pub small: Option<Arc<Canvas>>,
}

impl Picture {
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or("")
    }
}

/// Size of the small versions, at any UI scale.
pub const SMALL: (usize, usize) = (240, 135);

/// What the kernel knows that the rows show.
#[derive(Clone, Default)]
pub struct Facts {
    pub password_set: bool,
    pub recovery_set: bool,
    /// The NovaOS ID, or why there is none.
    pub id: String,
    /// True if the root folder is on a disk, so settings and the account survive a restart.
    pub keeps: bool,
    /// Where settings are kept, in words.
    pub stored: String,
    /// Browsers found installed right now.
    pub browsers: Vec<String>,
    /// First-run setup was put off and can be finished.
    pub setup_open: bool,
    pub about: Vec<(String, String)>,
    /// The size of each monitor.
    pub monitors: Vec<(i32, i32)>,
    /// What is in `/pictures`.
    pub pictures: Vec<Picture>,
}

impl Facts {
    /// The choices of the browser row: undecided, Vexa (recommended), then every other installed one.
    pub fn browser_choices(&self) -> Vec<String> {
        let mut v = alloc::vec![String::from("Decide later"), String::from(VEXA)];
        v.extend(self.browsers.iter().filter(|b| !b.eq_ignore_ascii_case(VEXA)).cloned());
        v
    }

    pub fn installed(&self, browser: &str) -> bool {
        self.browsers.iter().any(|b| b.eq_ignore_ascii_case(browser))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Control {
    /// A few choices side by side, and which one is on.
    Choice(Vec<String>, usize),
    Switch(bool),
    /// A value with a button on each side.
    Stepper(String),
    Swatches(usize),
    Papers(usize),
    /// Pictures of the user's own: their names, and the one that is on.
    Pictures(Vec<String>, Option<usize>),
    /// A button: label, removes something, available.
    Button(&'static str, bool, bool),
    /// Only text.
    Value(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub key: Key,
    pub title: String,
    pub help: String,
    pub control: Control,
}

/// How `key` is shown for these settings.
pub fn row(key: Key, s: &Settings, f: &Facts) -> Row {
    let words = |w: &[&str]| w.iter().map(|&x| String::from(x)).collect::<Vec<_>>();
    let (title, help, control) = match key {
        Key::Appearance => ("Appearance", "Auto: light by day", Control::Choice(words(&["Dark", "Light", "Auto"]), s.appearance as usize)),
        Key::Accent => ("Accent colour", "Buttons, switches and selections", Control::Swatches(s.accent)),
        Key::Wallpaper => ("Wallpaper", "Drawn by Nova to fit your screen", Control::Papers(if s.picture.is_empty() { s.wallpaper } else { usize::MAX })),
        Key::Pictures => {
            let names: Vec<String> = f.pictures.iter().map(|p| String::from(p.name())).collect();
            let help = if names.is_empty() { "None yet: put PNG or JPEG files into NOVA\\Pictures on the stick" } else { "From /pictures. You can also drag one from Files onto the desktop" };
            ("Your pictures", help, Control::Pictures(names, f.pictures.iter().position(|p| p.path == s.picture)))
        }
        Key::Density => ("Spacing", "How closely desktop icons and lists are packed", Control::Choice(words(&["Comfortable", "Compact"]), s.compact as usize)),
        Key::TaskbarPlace => ("Taskbar position of apps", "Where the launcher and open windows sit", Control::Choice(words(&["Left", "Center"]), s.taskbar_center as usize)),
        Key::TaskbarLabels => ("Window names on the taskbar", "Off shows only icons", Control::Switch(s.taskbar_labels)),
        Key::MainMonitor => {
            let all = f.monitors.iter().enumerate().map(|(i, (w, h))| alloc::format!("{}: {w} x {h}", i + 1)).collect();
            ("Main monitor", "Has the desktop icons and the taskbar", Control::Choice(all, if s.main_monitor < f.monitors.len() { s.main_monitor } else { 0 }))
        }
        Key::MonitorOrder => {
            let order: Vec<String> = (1..=f.monitors.len()).map(|i| alloc::format!("{i}")).collect();
            let back: Vec<String> = order.iter().rev().cloned().collect();
            ("Order from left to right", "Match how the monitors stand on your desk", Control::Choice(alloc::vec![order.join("  "), back.join("  ")], s.monitors_swapped as usize))
        }
        Key::OneClick => ("Click once to open", "Desktop icons and folders. Off: click twice", Control::Switch(s.one_click)),
        Key::Notify => ("Notifications", "Off keeps them in the panel without popping up", Control::Switch(s.notify)),
        Key::AppIcon(i) => {
            let a = &APPS[i.min(APPS.len() - 1)];
            if !a.removable {
                return Row { key, title: String::from(a.name), help: String::from(a.about), control: Control::Value(String::from("Always there")) };
            }
            (a.name, a.about, Control::Switch(s.icons & 1 << i != 0))
        }
        Key::Browser => {
            let choices = f.browser_choices();
            let on = choices.iter().position(|c| c.eq_ignore_ascii_case(&s.browser)).unwrap_or(0);
            let help = if f.installed(&s.browser) || s.browser.is_empty() { "Opened by its icon and the launcher" } else { "It is not installed here. This is remembered" };
            ("Web browser", help, Control::Choice(choices, on))
        }
        Key::Perf => {
            let help = match s.perf {
                Perf::Balanced => "Shadows, blur and animations",
                Perf::Performance => "No animations, shadows or blur",
                Perf::Quality => "Wider shadows, smoother motion",
            };
            ("Performance mode", help, Control::Choice(words(&["Balanced", "Performance", "Quality"]), s.perf as usize))
        }
        Key::Motion => ("Reduce motion", "Windows, menus and pages change without moving", Control::Switch(s.reduce_motion)),
        Key::Pointer => ("Mouse pointer", "A larger pointer is easier to find", Control::Choice(words(&["Normal", "Large"]), s.large_pointer as usize)),
        Key::Clock => ("Clock", "Taskbar and lock screen", Control::Choice(words(&["24-hour", "12-hour"]), !s.clock_24h as usize)),
        Key::TimeZone => ("Time zone", "Added to this PC's clock, which usually keeps UTC", Control::Stepper(offset_text(s.utc_offset_min))),
        Key::LockIdle => ("Lock when idle", if f.password_set { "After this long without mouse or keyboard" } else { "Works once a password is set" }, Control::Stepper(s.lock_text())),
        Key::Password if f.password_set => ("Password", "Asked for at start-up and to unlock", Control::Button("Change password", false, true)),
        Key::Password => ("Password", "Not set: anyone at this PC can open the desktop", Control::Button("Create password", false, true)),
        Key::RecoveryKey => (
            "Recovery key",
            match (f.password_set, f.recovery_set) {
                (false, _) => "Comes with a password",
                (true, true) => "Saved. A new one replaces it",
                (true, false) => "None: a forgotten password could not be reset",
            },
            Control::Button("Make new key", false, f.password_set),
        ),
        Key::RemovePassword => ("Remove password", "The desktop then opens without asking", Control::Button("Remove", true, f.password_set)),
        Key::LockNow => ("Lock now", "Ctrl+Alt+L does this anywhere", Control::Button("Lock", false, f.password_set)),
        Key::RunSetup => ("First-run setup", if f.setup_open { "Put off earlier: continue where you left it" } else { "Go through the welcome pages again" }, Control::Button("Open setup", false, true)),
        Key::Id => ("NovaOS ID", "A name, not a password", Control::Value(f.id.clone())),
        Key::Storage => ("Where this is kept", "", Control::Value(f.stored.clone())),
        Key::Telemetry => ("What Nova sends", "The network is used by the commands you run", Control::Value(String::from("No telemetry"))),
        Key::Encryption => ("Disk encryption", "Someone with the disk itself can read its files", Control::Value(String::from("Not available"))),
        Key::About(i) => {
            let (l, v) = f.about.get(i).cloned().unwrap_or_default();
            return Row { key, title: l, help: String::new(), control: Control::Value(v) };
        }
    };
    Row { key, title: String::from(title), help: String::from(help), control }
}

const PAD: i32 = 16;

/// Width the control needs beside the title (papers go underneath instead).
fn control_w(row: &Row, u: i32) -> i32 {
    match &row.control {
        Control::Choice(c, _) => c.iter().map(|l| label_width(Face::Strong, u, l) + 24 * u).sum::<i32>() + 6 * u * (c.len() as i32 - 1),
        Control::Switch(_) => 44 * u,
        Control::Stepper(_) => 220 * u,
        Control::Swatches(_) => ACCENTS.len() as i32 * 38 * u,
        Control::Papers(_) | Control::Pictures(..) => 0,
        Control::Button(l, ..) => ui::button_w(u, l, false),
        Control::Value(v) => label_width(Face::Body, u, v),
    }
}

/// True if the control goes under the title because there is no room beside it.
fn below(row: &Row, w: i32, u: i32) -> bool {
    matches!(row.control, Control::Papers(_) | Control::Pictures(..)) || control_w(row, u) > (w - 2 * PAD * u) * 62 / 100
}

fn papers_per_line(w: i32, u: i32) -> i32 {
    ((w - 2 * PAD * u) / (118 * u)).clamp(2, 8)
}

pub fn row_height(row: &Row, w: i32, u: i32) -> i32 {
    let text = label_height(Face::Strong, u) + if row.help.is_empty() { 0 } else { label_height(Face::Small, u) + 2 * u };
    let head = (text + 22 * u).max(56 * u);
    let grid = |n: usize| if n == 0 { 0 } else { (n.div_ceil(papers_per_line(w, u) as usize) as i32) * 76 * u + 6 * u };
    match &row.control {
        Control::Papers(_) => head + grid(WALLPAPERS.len()),
        Control::Pictures(names, _) => head + grid(names.len()),
        _ if below(row, w, u) => head + 42 * u,
        _ => head,
    }
}

/// The row's controls inside `r`.
pub fn row_widgets(row: &Row, r: Rect, u: i32) -> Vec<Widget<SetAct>> {
    let h = ui::button_h(u);
    let under = below(row, r.w, u);
    let cw = control_w(row, u);
    let y = if under { r.bottom() - h - 12 * u } else { r.y + (r.h - h) / 2 };
    let mut x = if under { r.x + PAD * u } else { r.right() - PAD * u - cw };
    let key = row.key;
    match &row.control {
        Control::Choice(c, on) => c
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let w = label_width(Face::Strong, u, l) + 24 * u;
                let b = Widget::new(Rect::new(x, y, w, h), Kind::Segment(i == *on), l, SetAct::Pick(key, i));
                x += w + 6 * u;
                b
            })
            .collect(),
        Control::Switch(on) => {
            // The whole row flips the switch.
            let mut w = Widget::new(Rect::new(r.x, r.y, r.w - PAD * u, r.h), Kind::Switch(*on), &row.title, SetAct::Flip(key));
            w.icon = None;
            alloc::vec![w]
        }
        Control::Stepper(_) => alloc::vec![
            Widget::new(Rect::new(x, y, h, h), Kind::Button, "", SetAct::Step(key, -1)).icon(Icon::ChevronLeft),
            Widget::new(Rect::new(x + cw - h, y, h, h), Kind::Button, "", SetAct::Step(key, 1)).icon(Icon::ChevronRight),
        ],
        Control::Swatches(on) => (0..ACCENTS.len())
            .map(|i| Widget::new(Rect::new(x + i as i32 * 38 * u, y, 34 * u, h), Kind::Swatch(ACCENTS[i].dark, i == *on), ACCENTS[i].name, SetAct::Pick(key, i)))
            .collect(),
        Control::Papers(_) | Control::Pictures(..) => {
            let n = if let Control::Pictures(names, _) = &row.control { names.len() } else { WALLPAPERS.len() };
            let per = papers_per_line(r.w, u);
            let gap = 10 * u;
            let w = (r.w - 2 * PAD * u - (per - 1) * gap) / per;
            let top = r.bottom() - (n.div_ceil(per as usize) as i32) * 76 * u - 6 * u;
            (0..n)
                .map(|i| {
                    let (cx, cy) = (i as i32 % per, i as i32 / per);
                    let (kind, label) = match &row.control {
                        Control::Pictures(names, on) => (Kind::Picture(*on == Some(i)), names[i].as_str()),
                        Control::Papers(on) => (Kind::Paper(i, i == *on), WALLPAPERS[i].name),
                        _ => (Kind::Button, ""),
                    };
                    Widget::new(Rect::new(r.x + PAD * u + cx * (w + gap), top + cy * 76 * u, w, 66 * u), kind, label, SetAct::Pick(key, i))
                })
                .collect()
        }
        Control::Button(l, danger, enabled) => alloc::vec![Widget::new(Rect::new(x, y, cw, h), if *danger { Kind::Danger } else { Kind::Button }, l, SetAct::Press(key)).enabled(*enabled)],
        Control::Value(_) => Vec::new(),
    }
}

/// Draws the card of a row and its texts; the caller draws the widgets on top.
pub fn draw_row(c: &mut Canvas, row: &Row, r: Rect, p: &Palette, u: i32, clip: Rect) {
    if !r.intersects(&clip) {
        return;
    }
    c.fill_round(r, 10 * u, p.card, clip);
    c.ring(r, 10 * u, u, p.edge, clip);
    let under = below(row, r.w, u);
    let used = if under { 0 } else { control_w(row, u) + 16 * u };
    let room = r.w - 2 * PAD * u - used;
    let (th, hh) = (label_height(Face::Strong, u), if row.help.is_empty() { 0 } else { label_height(Face::Small, u) + 2 * u });
    let head = if under { (th + hh + 22 * u).max(56 * u) } else { r.h };
    let y = r.y + (head - th - hh) / 2;
    let x = r.x + PAD * u;
    c.label(x, y, Face::Strong, u, p.ink, &label_fit(Face::Strong, u, &row.title, room), clip);
    if hh > 0 {
        c.label(x, y + th + 2 * u, Face::Small, u, p.dim, &label_fit(Face::Small, u, &row.help, room), clip);
    }
    match &row.control {
        Control::Value(v) => {
            let vr = if under { Rect::new(x, r.bottom() - 44 * u, r.w - 2 * PAD * u, 34 * u) } else { Rect::new(r.right() - PAD * u - control_w(row, u), r.y, control_w(row, u) + u, r.h) };
            c.label_left(vr, Face::Body, u, p.dim, v, clip);
        }
        Control::Stepper(v) => {
            let h = ui::button_h(u);
            let cw = control_w(row, u);
            let vx = if under { x } else { r.right() - PAD * u - cw };
            let vy = if under { r.bottom() - h - 12 * u } else { r.y + (r.h - h) / 2 };
            c.label_center(Rect::new(vx + h, vy, cw - 2 * h, h), Face::Strong, u, p.ink, v, clip);
        }
        _ => {}
    }
}

// ---- The window ----

/// The pages of Settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cat {
    Personal,
    Desktop,
    Apps,
    Performance,
    Account,
    Privacy,
    Time,
    Access,
    About,
}

pub const CATS: [(Cat, &str, Icon); 9] = [
    (Cat::Personal, "Personalization", Icon::Palette),
    (Cat::Desktop, "Desktop & taskbar", Icon::PanelBottom),
    (Cat::Apps, "Apps & browser", Icon::LayoutGrid),
    (Cat::Performance, "Performance", Icon::Gauge),
    (Cat::Account, "Account & security", Icon::CircleUser),
    (Cat::Privacy, "Privacy & storage", Icon::Shield),
    (Cat::Time, "Date & time", Icon::Clock),
    (Cat::Access, "Accessibility", Icon::Accessibility),
    (Cat::About, "About", Icon::Info),
];

impl Cat {
    fn keys(self, f: &Facts) -> Vec<Key> {
        let v: &[Key] = match self {
            Cat::Personal => &[Key::Appearance, Key::Accent, Key::Wallpaper, Key::Pictures],
            Cat::Desktop if f.monitors.len() > 1 => &[Key::OneClick, Key::MainMonitor, Key::MonitorOrder, Key::TaskbarPlace, Key::TaskbarLabels, Key::Density, Key::Notify],
            Cat::Desktop => &[Key::OneClick, Key::TaskbarPlace, Key::TaskbarLabels, Key::Density, Key::Notify],
            Cat::Apps => {
                let mut v = alloc::vec![Key::Browser];
                v.extend((0..APPS.len()).map(Key::AppIcon));
                return v;
            }
            Cat::Performance => &[Key::Perf, Key::Motion],
            Cat::Account => &[Key::Id, Key::Password, Key::RecoveryKey, Key::LockNow, Key::RemovePassword],
            Cat::Privacy => &[Key::LockIdle, Key::Telemetry, Key::Storage, Key::Encryption],
            Cat::Time => &[Key::Clock, Key::TimeZone],
            Cat::Access => &[Key::OneClick, Key::Motion, Key::Pointer, Key::Appearance],
            Cat::About => return core::iter::once(Key::RunSetup).chain((0..f.about.len()).map(Key::About)).collect(),
        };
        v.to_vec()
    }

    fn name(self) -> &'static str {
        CATS[self as usize].1
    }
}

/// What a key or click in Settings did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsOut {
    /// Nothing to see.
    None,
    /// Only the window looks different (another page, the search).
    Redraw,
    /// A setting changed: save it and apply it.
    Changed,
    /// A button for the kernel.
    Press(Key),
}

pub struct SettingsView {
    pub s: Settings,
    pub facts: Facts,
    pub p: Palette,
    page: Cat,
    search: String,
    scroll: i32,
    hover: Option<usize>,
    /// The widget with the keyboard ring.
    focus: Option<usize>,
    u: i32,
}

/// Everything on the page: headings, rows and widgets, already placed.
struct Page {
    heading: String,
    rows: Vec<(Row, Rect)>,
    widgets: Vec<Widget<SetAct>>,
    /// How many of the widgets belong to the side bar (they do not scroll).
    fixed: usize,
    total_h: i32,
}

impl SettingsView {
    pub fn new(s: Settings, u: i32) -> Self {
        Self { s, facts: Facts::default(), p: Palette::default(), page: Cat::Personal, search: String::new(), scroll: 0, hover: None, focus: None, u }
    }

    pub fn page(&self) -> Cat {
        self.page
    }

    /// Shows a page from its top.
    pub fn open(&mut self, page: Cat) {
        self.page = page;
        self.search.clear();
        self.scroll = 0;
        self.focus = None;
        self.hover = None;
    }

    fn side_w(&self, w: i32) -> i32 {
        if w < 600 * self.u { 58 * self.u } else { 216 * self.u }
    }

    fn body(&self, w: i32, h: i32) -> Rect {
        let s = self.side_w(w);
        Rect::new(s, 0, w - s, h)
    }

    fn search_box(&self, w: i32) -> Rect {
        let u = self.u;
        Rect::new(10 * u, 12 * u, self.side_w(w) - 20 * u, 34 * u)
    }

    /// The keys to show: this page's, or every row that matches the search.
    fn keys(&self) -> Vec<Key> {
        if self.search.is_empty() {
            return self.page.keys(&self.facts);
        }
        let q = self.search.to_ascii_lowercase();
        let mut out: Vec<Key> = Vec::new();
        for (cat, name, _) in CATS {
            for key in cat.keys(&self.facts) {
                let r = row(key, &self.s, &self.facts);
                let mut text = alloc::format!("{} {} {name}", r.title, r.help);
                if let Control::Choice(c, _) = &r.control {
                    text.push_str(&c.join(" "));
                }
                if text.to_ascii_lowercase().contains(&q) && !out.contains(&key) {
                    out.push(key);
                }
            }
        }
        out
    }

    fn layout(&self, w: i32, h: i32) -> Page {
        let u = self.u;
        let side = self.side_w(w);
        let mut widgets = Vec::new();
        let mut y = self.search_box(w).bottom() + 12 * u;
        // On a low window the entries move closer together instead of falling off the end.
        let nav_h = ((h - y - 8 * u) / CATS.len() as i32).clamp(26 * u, 40 * u);
        for (cat, name, icon) in CATS {
            let on = self.search.is_empty() && cat == self.page;
            widgets.push(Widget::new(Rect::new(8 * u, y, side - 16 * u, nav_h - 4 * u), Kind::Nav(on), name, SetAct::Page(cat)).icon(icon));
            y += nav_h;
        }
        if !self.search.is_empty() {
            let b = self.search_box(w);
            widgets.push(Widget::new(Rect::new(b.right() - 30 * u, b.y + 3 * u, 28 * u, 28 * u), Kind::Quiet, "", SetAct::ClearSearch).icon(Icon::X));
        }
        let fixed = widgets.len();
        let body = self.body(w, h);
        let rw = (body.w - 40 * u).min(760 * u);
        let mut y = 20 * u + label_height(Face::Title, u) + 14 * u - self.scroll;
        let mut rows = Vec::new();
        for key in self.keys() {
            let r = row(key, &self.s, &self.facts);
            let rect = Rect::new(body.x + 20 * u, y, rw, row_height(&r, rw, u));
            widgets.extend(row_widgets(&r, rect, u));
            y = rect.bottom() + 8 * u;
            rows.push((r, rect));
        }
        let heading = if self.search.is_empty() { String::from(self.page.name()) } else { alloc::format!("Results for \u{201c}{}\u{201d}", self.search) };
        Page { heading, rows, widgets, fixed, total_h: y + self.scroll + 12 * u }
    }

    /// The labelled controls in view and where they are in the window, for the log.
    pub fn describe(&self, w: i32, h: i32, at: (i32, i32)) -> String {
        let mut page = self.layout(w, h);
        page.widgets.retain(|x| x.rect.bottom() <= h);
        ui::describe(&page.widgets, at)
    }

    fn act(&mut self, a: SetAct) -> SettingsOut {
        match a {
            SetAct::Page(c) => {
                self.open(c);
                SettingsOut::Redraw
            }
            SetAct::ClearSearch => {
                self.search.clear();
                self.scroll = 0;
                self.focus = None;
                SettingsOut::Redraw
            }
            SetAct::Press(k) => SettingsOut::Press(k),
            a => {
                if self.s.apply(a, &self.facts) {
                    SettingsOut::Changed
                } else {
                    SettingsOut::None
                }
            }
        }
    }

    pub fn click(&mut self, x: i32, y: i32, w: i32, h: i32) -> SettingsOut {
        let page = self.layout(w, h);
        self.focus = None;
        match ui::at(&page.widgets, x, y) {
            Some(i) => self.act(page.widgets[i].act),
            None => SettingsOut::Redraw,
        }
    }

    /// The pointer moved over the window (`None`: it left). Returns true if something lights up differently.
    pub fn hover(&mut self, at: Option<(i32, i32)>, w: i32, h: i32) -> bool {
        let now = at.and_then(|(x, y)| ui::at(&self.layout(w, h).widgets, x, y));
        core::mem::replace(&mut self.hover, now) != now
    }

    /// Scrolls by `rows` steps of the wheel. Returns true if the page moved.
    pub fn wheel(&mut self, rows: i32, w: i32, h: i32) -> bool {
        let max = (self.layout(w, h).total_h - h).max(0);
        let to = (self.scroll + rows * 48 * self.u).clamp(0, max);
        core::mem::replace(&mut self.scroll, to) != to
    }

    /// Scrolls so that the focused widget is in view.
    fn reveal(&mut self, w: i32, h: i32) {
        let page = self.layout(w, h);
        if let Some(r) = self.focus.filter(|&i| i >= page.fixed).and_then(|i| page.widgets.get(i)).map(|x| x.rect) {
            let m = 16 * self.u;
            if r.y < m {
                self.scroll = (self.scroll + r.y - m).max(0);
            } else if r.bottom() > h - m {
                self.scroll += r.bottom() - h + m;
            }
        }
    }

    pub fn key(&mut self, k: KeyIn, w: i32, h: i32) -> SettingsOut {
        let page = self.layout(w, h);
        match k {
            KeyIn::Tab | KeyIn::Down | KeyIn::Right | KeyIn::BackTab | KeyIn::Up | KeyIn::Left => {
                let back = matches!(k, KeyIn::BackTab | KeyIn::Up | KeyIn::Left);
                // The first press goes to the page itself, past the side bar.
                let from = self.focus.or(if back { None } else { page.fixed.checked_sub(1) });
                self.focus = ui::tab(&page.widgets, from, back);
                self.reveal(w, h);
                SettingsOut::Redraw
            }
            KeyIn::Enter | KeyIn::Char(' ') if self.focus.is_some() => match self.focus.and_then(|i| page.widgets.get(i)).filter(|x| x.enabled) {
                Some(x) => {
                    let (act, focus) = (x.act, self.focus);
                    let out = self.act(act);
                    if !matches!(act, SetAct::Page(_) | SetAct::ClearSearch) {
                        self.focus = focus;
                    }
                    out
                }
                None => SettingsOut::None,
            },
            KeyIn::PageDown | KeyIn::PageUp => {
                self.wheel(if k == KeyIn::PageDown { 6 } else { -6 }, w, h);
                SettingsOut::Redraw
            }
            KeyIn::Escape => self.act(SetAct::ClearSearch),
            KeyIn::Backspace => {
                self.search.pop();
                self.scroll = 0;
                self.focus = None;
                SettingsOut::Redraw
            }
            // Typing searches.
            KeyIn::Char(c) if !c.is_control() && self.search.chars().count() < 24 && !(c == ' ' && self.search.is_empty()) => {
                self.search.push(c);
                self.scroll = 0;
                self.focus = None;
                SettingsOut::Redraw
            }
            _ => SettingsOut::None,
        }
    }

    pub fn render(&self, c: &mut Canvas) {
        let (w, h) = (c.width() as i32, c.height() as i32);
        let (u, p) = (self.u, &self.p);
        let all = c.bounds();
        let page = self.layout(w, h);
        c.fill(all, p.panel);
        let side = Rect::new(0, 0, self.side_w(w), h);
        c.fill(side, p.side);
        c.fill(Rect::new(side.right() - u, 0, u, h), p.edge);

        let b = self.search_box(w);
        c.fill_round(b, 8 * u, p.field, all);
        c.ring(b, 8 * u, u, if self.search.is_empty() { p.edge } else { p.accent_ink }, all);
        let is = icon_side(18, u);
        c.icon(b.x + 10 * u, b.y + (b.h - is) / 2, Icon::Search, 18, u, p.faint, b);
        if b.w > 100 * u {
            let t = Rect::new(b.x + 18 * u + is, b.y, b.w - is - 46 * u, b.h);
            if self.search.is_empty() {
                c.label_left(t, Face::Body, u, p.faint, "Type to search", b);
            } else {
                c.label_left(t, Face::Body, u, p.ink, &self.search, b);
                let cx = (t.x + label_width(Face::Body, u, &self.search) + u).min(t.right());
                c.fill_clipped(Rect::new(cx, b.y + 9 * u, u.max(1), b.h - 18 * u), p.accent_ink, b);
            }
        }

        let body = self.body(w, h);
        c.label(body.x + 22 * u, 20 * u - self.scroll, Face::Title, u, p.ink, &page.heading, body);
        for (row, r) in &page.rows {
            draw_row(c, row, *r, p, u, body);
        }
        if page.rows.is_empty() {
            // An empty result says so and what to do about it.
            let mid = Rect::new(body.x, h / 3, body.w, 40 * u);
            c.icon_center(Rect::new(mid.x, mid.y - 40 * u, mid.w, 40 * u), Icon::Search, 32, u, p.faint, body);
            c.label_center(mid, Face::Strong, u, p.ink, "Nothing matches", body);
            c.label_center(mid.offset(0, 24 * u), Face::Small, u, p.dim, "Try another word, or press Esc to go back", body);
        }
        for (i, x) in page.widgets.iter().enumerate() {
            let lit = if self.hover == Some(i) { 255 } else { 0 };
            let clip = if i < page.fixed { side } else { body };
            if let SetAct::Pick(Key::Pictures, n) = x.act
                && x.rect.intersects(&clip)
            {
                let inner = x.rect.inset(3 * u);
                match self.facts.pictures.get(n).and_then(|p| p.small.as_ref()) {
                    Some(small) => c.blit_scaled(small, inner, 6 * u, 255, true, clip),
                    None => {
                        c.fill_round(inner, 6 * u, p.field, clip);
                        c.label_center(inner, Face::Small, u, p.dim, &label_fit(Face::Small, u, &x.label, inner.w - 8 * u), clip);
                    }
                }
            }
            ui::draw(c, x, p, u, lit, self.focus == Some(i), clip);
        }
        if page.total_h > h {
            let bar = (h as i64 * h as i64 / page.total_h as i64) as i32;
            let y = (self.scroll as i64 * (h - bar) as i64 / (page.total_h - h).max(1) as i64) as i32;
            c.fill_round(Rect::new(w - 7 * u, y + 3 * u, 4 * u, bar - 6 * u), 2 * u, p.edge, all);
        }
    }
}

/// Wraps `text` into lines of `face` and draws them; returns the y below the last one.
#[allow(clippy::too_many_arguments)]
pub fn paragraph(c: &mut Canvas, x: i32, y: i32, w: i32, face: Face, u: i32, color: nova_gfx::Color, text: &str, clip: Rect) -> i32 {
    let mut y = y;
    for line in label_wrap(face, u, text, w) {
        c.label(x, y, face, u, color, &line, clip);
        y += label_height(face, u) + 2 * u;
    }
    y
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: i32 = 900;
    const H: i32 = 600;

    #[test]
    fn file_round_trip_and_bad_values() {
        let s = Settings {
            lock_minutes: 5,
            utc_offset_min: 330,
            wallpaper: 2,
            picture: String::from("/pictures/my cat.png"),
            clock_24h: false,
            appearance: Appearance::Auto,
            accent: 3,
            reduce_motion: true,
            perf: Perf::Quality,
            compact: true,
            taskbar_center: true,
            taskbar_labels: false,
            one_click: true,
            large_pointer: true,
            notify: false,
            icons: catalog::always() | 1 << 2,
            browser: String::from("Lynx"),
            main_monitor: 1,
            monitors_swapped: true,
        };
        let text = s.to_text();
        assert!(text.contains("wallpaper = Forest") && text.contains("clock = 12h") && text.contains("apps = Terminal, Files, Notes, Settings, System, Recycle Bin"));
        assert_eq!(Settings::parse(&text), s);
        assert_eq!(Settings::parse(&Settings::default().to_text()), Settings::default());
        assert_eq!(Settings::parse(""), Settings::default());
        let bad = "lock_minutes = 7\nutc_offset_minutes = 9999\nwallpaper = Plaid\nnonsense\n# c = 1\nutc_offset_minutes=-45\naccent = mud\nperformance = warp\nreduce_motion = maybe\nappearance = 3";
        assert_eq!(Settings::parse(bad), Settings::default(), "invalid values keep the defaults");
        assert_eq!(Settings::parse("utc_offset_minutes = -210").utc_offset_min, -210);
        // The file written by earlier versions.
        let old = "lock_minutes = 30\nutc_offset_minutes = 60\nclock = 12h\nwallpaper = Ember\n";
        // (Its list of icons no longer says which apps are there.)
        assert_eq!(Settings::parse("desktop_icons = Terminal\napps = Notes").icons, catalog::always() | 1 << 2, "what is needed is always there");
        assert_eq!(Settings::parse(old), Settings { lock_minutes: 30, utc_offset_min: 60, clock_24h: false, wallpaper: 3, ..Settings::default() });
        assert_eq!((offset_text(330).as_str(), offset_text(-210).as_str(), offset_text(0).as_str()), ("UTC+05:30", "UTC-03:30", "UTC+00:00"));
    }

    #[test]
    fn auto_follows_the_time_of_day() {
        let s = Settings { appearance: Appearance::Auto, ..Settings::default() };
        assert!(s.palette(6).dark && !s.palette(7).dark && !s.palette(18).dark && s.palette(19).dark);
        assert!(Settings::default().palette(12).dark);
    }

    #[test]
    fn controls_change_what_they_say() {
        let f = Facts { browsers: alloc::vec![String::from("Lynx")], ..Facts::default() };
        let mut s = Settings::default();
        assert!(s.apply(SetAct::Pick(Key::Wallpaper, 1), &f) && s.wallpaper == 1);
        assert!(!s.apply(SetAct::Pick(Key::Wallpaper, 1), &f), "the same again changes nothing");
        assert!(s.apply(SetAct::Step(Key::LockIdle, 1), &f) && s.lock_minutes == 30);
        assert!(s.apply(SetAct::Step(Key::LockIdle, 1), &f) && s.lock_minutes == 60);
        assert!(!s.apply(SetAct::Step(Key::LockIdle, 1), &f), "stops at the last choice");
        assert!(s.apply(SetAct::Step(Key::TimeZone, -1), &f) && s.utc_offset_min == -30);
        assert!(s.apply(SetAct::Pick(Key::Clock, 1), &f) && !s.clock_24h);
        assert!(s.apply(SetAct::Flip(Key::Motion), &f) && !s.effects().motion);
        assert!(!s.one_click, "two clicks unless asked for");
        assert!(s.apply(SetAct::Flip(Key::OneClick), &f) && s.one_click);
        assert!(s.apply(SetAct::Flip(Key::AppIcon(2)), &f) && !s.has_app(catalog::NOTES));
        for id in [catalog::FILES, catalog::BIN, catalog::SETTINGS, catalog::TERMINAL, catalog::SYSTEM] {
            let i = APPS.iter().position(|a| a.id == id).unwrap();
            assert!(!s.apply(SetAct::Flip(Key::AppIcon(i)), &f) && s.has_app(id), "{} cannot be deleted", APPS[i].name);
            assert!(matches!(row(Key::AppIcon(i), &s, &f).control, Control::Value(_)));
        }
        // Every row can be shown, and what it shows follows the settings.
        for (cat, ..) in CATS {
            for k in cat.keys(&f) {
                assert!(!row(k, &s, &f).title.is_empty());
            }
        }
        assert_eq!(row(Key::Wallpaper, &s, &f).control, Control::Papers(1));
    }

    #[test]
    fn own_pictures_take_the_place_of_the_wallpaper() {
        let pic = |n: &str| Picture { path: String::from(n), small: Some(Arc::new(Canvas::new(8, 4, 0xABCDEF))) };
        let mut v = SettingsView::new(Settings::default(), 1);
        assert!(row(Key::Pictures, &v.s, &v.facts).help.contains("stick"), "an empty list says how to fill it");
        v.facts.pictures = alloc::vec![pic("/pictures/a.png"), pic("/pictures/b.jpg")];
        v.wheel(100, W, H);
        assert_eq!(click_label(&mut v, "b.jpg"), SettingsOut::Changed);
        assert_eq!(v.s.picture, "/pictures/b.jpg");
        assert_eq!(row(Key::Pictures, &v.s, &v.facts).control, Control::Pictures(alloc::vec![String::from("a.png"), String::from("b.jpg")], Some(1)));
        let mut c = Canvas::new(W as usize, H as usize, 0);
        v.render(&mut c);
        assert!(c.pixels().contains(&0xABCDEF), "its small version is drawn");
        assert_eq!(click_label(&mut v, "Ocean"), SettingsOut::Changed);
        assert!(v.s.picture.is_empty() && v.s.wallpaper == 1);
    }

    #[test]
    fn monitor_rows_appear_only_with_several_monitors() {
        let one = Facts { monitors: alloc::vec![(1920, 1080)], ..Facts::default() };
        assert!(!Cat::Desktop.keys(&one).contains(&Key::MainMonitor));
        let two = Facts { monitors: alloc::vec![(2560, 1440), (1920, 1080)], ..Facts::default() };
        assert!(Cat::Desktop.keys(&two).contains(&Key::MainMonitor));
        let mut s = Settings::default();
        assert!(s.apply(SetAct::Pick(Key::MainMonitor, 1), &two) && s.main_monitor == 1);
        assert!(s.apply(SetAct::Pick(Key::MonitorOrder, 1), &two) && s.monitors_swapped);
        let Control::Choice(names, on) = row(Key::MainMonitor, &s, &two).control else { panic!() };
        assert_eq!((names, on), (alloc::vec![String::from("1: 2560 x 1440"), String::from("2: 1920 x 1080")], 1));
        // The second monitor is unplugged: the first one is shown as the main one.
        assert!(matches!(row(Key::MainMonitor, &s, &one).control, Control::Choice(_, 0)));
        assert_eq!(Settings::parse("main_monitor = 0\nmain_monitor = 9").main_monitor, 0);
    }

    #[test]
    fn browsers_are_never_made_up() {
        let none = Facts::default();
        assert_eq!(none.browser_choices(), ["Decide later", "Vexa"]);
        assert!(!none.installed(VEXA), "recommended is not installed");
        assert!(row(Key::Browser, &Settings::default(), &none).help.contains("not installed"));
        let some = Facts { browsers: alloc::vec![String::from("Lynx"), String::from("vexa")], ..Facts::default() };
        assert_eq!(some.browser_choices(), ["Decide later", "Vexa", "Lynx"]);
        assert!(some.installed("Vexa"));
        let mut s = Settings::default();
        s.apply(SetAct::Pick(Key::Browser, 2), &some);
        assert_eq!(s.browser, "Lynx");
        s.apply(SetAct::Pick(Key::Browser, 0), &some);
        assert_eq!(s.browser, "");
    }

    fn click_label(v: &mut SettingsView, label: &str) -> SettingsOut {
        let page = v.layout(W, H);
        let i = page.widgets.iter().position(|x| x.label == label).unwrap_or_else(|| panic!("no {label}"));
        let (x, y) = page.widgets[i].center();
        v.click(x, y, W, H)
    }

    #[test]
    fn pages_clicks_and_buttons() {
        let mut v = SettingsView::new(Settings::default(), 1);
        assert_eq!(click_label(&mut v, "Ocean"), SettingsOut::Changed);
        assert_eq!(v.s.wallpaper, 1);
        assert_eq!(click_label(&mut v, "Light"), SettingsOut::Changed);
        assert_eq!(click_label(&mut v, "Account & security"), SettingsOut::Redraw);
        assert_eq!(v.page(), Cat::Account);
        assert_eq!(click_label(&mut v, "Create password"), SettingsOut::Press(Key::Password));
        let l = v.layout(W, H);
        assert!(l.widgets.iter().filter(|w| ["Remove", "Lock", "Make new key"].contains(&w.label.as_str())).all(|w| !w.enabled), "useless without a password");
        v.facts.password_set = true;
        assert_eq!(click_label(&mut v, "Remove"), SettingsOut::Press(Key::RemovePassword));
        assert!(v.describe(W, H, (10, 10)).contains("Change password at ("));
    }

    #[test]
    fn typing_searches_every_page() {
        let mut v = SettingsView::new(Settings::default(), 1);
        for c in "motion".chars() {
            assert_eq!(v.key(KeyIn::Char(c), W, H), SettingsOut::Redraw);
        }
        assert_eq!(v.keys(), [Key::Motion], "found once although two pages list it");
        assert_eq!(v.key(KeyIn::Tab, W, H), SettingsOut::Redraw);
        assert_eq!(v.key(KeyIn::Enter, W, H), SettingsOut::Changed);
        assert!(v.s.reduce_motion);
        v.key(KeyIn::Escape, W, H);
        assert_eq!(v.keys(), Cat::Personal.keys(&v.facts));
        for c in "zzz".chars() {
            v.key(KeyIn::Char(c), W, H);
        }
        assert!(v.keys().is_empty());
        let mut c = Canvas::new(W as usize, H as usize, 0);
        v.render(&mut c);
    }

    #[test]
    fn the_keyboard_reaches_every_control_and_scrolls_to_it() {
        let mut v = SettingsView::new(Settings::default(), 1);
        v.open(Cat::Apps);
        let n = v.layout(W, 300).widgets.len();
        for _ in 0..n - v.layout(W, 300).fixed {
            v.key(KeyIn::Tab, W, 300);
            let l = v.layout(W, 300);
            let r = l.widgets[v.focus.unwrap()].rect;
            assert!(r.y >= 0 && r.bottom() <= 300, "{r:?} is in view");
        }
        assert!(v.scroll > 0);
        assert!(v.wheel(-100, W, 300) && v.scroll == 0);
        assert!(!v.wheel(-1, W, 300));
    }

    #[test]
    fn rows_fit_at_every_width() {
        let v = SettingsView::new(Settings::default(), 1);
        for w in [320, 480, 640, 900, 1600] {
            for (cat, ..) in CATS {
                let mut v2 = SettingsView::new(v.s.clone(), 1);
                v2.open(cat);
                let l = v2.layout(w, 2000);
                for (row, r) in &l.rows {
                    for x in row_widgets(row, *r, 1) {
                        assert!(x.rect.y >= r.y && x.rect.bottom() <= r.bottom(), "{} at {w}", row.title);
                        if w >= 640 {
                            assert!(x.rect.x >= r.x && x.rect.right() <= r.right(), "{} at {w}: {:?} in {r:?}", row.title, x.rect);
                        }
                    }
                }
                let mut c = Canvas::new(w as usize, 700, 0);
                v2.render(&mut c);
            }
        }
    }
}
