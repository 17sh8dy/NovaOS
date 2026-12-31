//! The screen: the Nova desktop (`crates/desktop`) drawn into an off-screen
//! canvas and copied to the framebuffer one damaged rectangle at a time.
//!
//! The Terminal window is the shell's console: same API as before, so the
//! shell and user programs did not change. The other apps' data is fetched by
//! `desktop.rs`, outside this module's lock.
//!
//! One lock (`GUI`) guards the framebuffer, the back buffer, the desktop and
//! the console grid, because the shell thread (console text), user processes
//! (their output) and the main thread (mouse, clock, apps) all draw. Every
//! change records damage; [`Gui::flush`] composes and presents just that. The
//! back buffer never holds the pointer: it is drawn on for the copy and taken
//! off again, so animations can reuse what is on screen.

use crate::log::SpinLock;
use crate::screen::Screen;
use alloc::string::String;
use alloc::vec::Vec;
use nova_bootinfo::BootInfo;
use nova_console::Grid;
use nova_desktop::apps::FilesView;
use nova_desktop::calc::Calculator;
use nova_desktop::notes::Notes;
use nova_desktop::catalog::APPS;
use nova_desktop::settings::{Settings, SettingsView};
use nova_desktop::vexa::Vexa;
use nova_desktop::{Desktop, Event, PANEL};
use nova_gfx::{Canvas, Color, Rect, cell_size, rgb};
use nova_ps2::{Change, MouseEvent, Pointer};

/// Colours the console can ask for (indices stored in the grid).
pub const COLOR_TEXT: u8 = 0;
pub const COLOR_ACCENT: u8 = 1;
pub const COLOR_ERROR: u8 = 2;
pub const COLOR_DIM: u8 = 3;

const PALETTE: [Color; 4] = [rgb(0xE8, 0xEC, 0xFF), rgb(0x6E, 0xE7, 0xD8), rgb(0xFF, 0x6B, 0x7A), rgb(0x8C, 0x94, 0xC0)];

pub use nova_desktop::catalog::{BIN, BROWSER, CALC, FILES, LOCK, NOTES, PASSWORD, RESTART, SETTINGS, SYSTEM, TERMINAL};

/// The line under the name on the wallpaper.
pub const SUBTITLE: &str = "Full Kernel";

pub struct Gui {
    /// One per monitor, in the order of `desk.monitors()`.
    screens: Vec<Screen>,
    /// The picture that holds every monitor.
    back: Canvas,
    pub desk: Desktop,
    pointer: Pointer,
    grid: Grid,
    term_scale: i32,
    term_pad: i32,
    blink_on: bool,
    pub files: FilesView,
    pub calc: Calculator,
    pub notes: Notes,
    pub settings: SettingsView,
    pub vexa: Vexa,
    pub boot_lines: Vec<(String, String)>,
}

static GUI: SpinLock<Option<Gui>> = SpinLock::new(None);

impl Gui {
    /// Composes and presents everything that changed.
    pub fn flush(&mut self) {
        let changed = self.desk.render(&mut self.back);
        if !changed.is_empty() {
            let under = self.desk.put_pointer(&mut self.back);
            for (screen, m) in self.screens.iter_mut().zip(self.desk.monitors()) {
                for r in &changed {
                    screen.present(&self.back, *r, (m.x as usize, m.y as usize));
                }
            }
            self.desk.lift_pointer(&mut self.back, &under);
        }
        // Keys reach the shell only when nothing covers or outranks the Terminal: never while the lock
        // screen, the password card, setup or a menu is up.
        crate::ps2::set_terminal_focus(self.terminal_active());
    }

    /// Does typing go to the Terminal?
    pub fn terminal_active(&self) -> bool {
        let d = &self.desk;
        d.focused() == Some(TERMINAL) && d.lock_shown().is_none() && !d.setup_shown() && !d.overlay_open()
    }

    /// Repaints the console rows that changed (and the block cursor) into the Terminal window.
    fn render_console(&mut self) {
        let dirty: Vec<usize> = (0..self.grid.rows()).filter(|&r| self.grid.is_dirty(r)).collect();
        if dirty.is_empty() {
            return;
        }
        let (cw, ch) = cell_size(self.term_scale);
        let (pad, scale) = (self.term_pad, self.term_scale);
        let (cx, cy) = self.grid.cursor();
        let show_cursor = self.blink_on && self.desk.focused() == Some(TERMINAL) && self.grid.view_offset() == 0;
        let cols = self.grid.cols();
        let Some(canvas) = self.desk.content_mut(TERMINAL) else { return };
        for &row in &dirty {
            for col in 0..cols {
                let cell = self.grid.cell(col, row);
                let fg = PALETTE[(cell.color as usize).min(PALETTE.len() - 1)];
                let (x, y) = (pad + col as i32 * cw, pad + row as i32 * ch);
                if show_cursor && (col, row) == (cx, cy) {
                    canvas.cell(x, y, scale, PANEL, fg, cell.ch);
                } else {
                    canvas.cell(x, y, scale, fg, PANEL, cell.ch);
                }
            }
        }
        for row in dirty {
            self.grid.clean(row);
            self.desk.damage_content(TERMINAL, Rect::new(pad, pad + row as i32 * ch, cols as i32 * cw, ch));
        }
    }

    /// Redraws the Files window from its view.
    pub fn render_files(&mut self) {
        let Some(c) = self.desk.content_mut(FILES) else { return };
        self.files.render(c);
        let all = c.bounds();
        self.desk.damage_content(FILES, all);
    }

    pub fn render_calc(&mut self) {
        let Some(c) = self.desk.content_mut(CALC) else { return };
        self.calc.render(c);
        let all = c.bounds();
        self.desk.damage_content(CALC, all);
    }

    pub fn render_notes(&mut self) {
        let title = self.notes.title();
        self.desk.set_title(NOTES, &title);
        let Some(c) = self.desk.content_mut(NOTES) else { return };
        self.notes.render(c);
        let all = c.bounds();
        self.desk.damage_content(NOTES, all);
    }

    pub fn render_settings(&mut self) {
        let Some(c) = self.desk.content_mut(SETTINGS) else { return };
        self.settings.render(c);
        let all = c.bounds();
        self.desk.damage_content(SETTINGS, all);
    }

    pub fn render_vexa(&mut self) {
        let title = self.vexa.title();
        self.desk.set_title(BROWSER, &title);
        let Some(c) = self.desk.content_mut(BROWSER) else { return };
        self.vexa.render(c);
        let all = c.bounds();
        self.desk.damage_content(BROWSER, all);
    }

    /// Draws everything with these settings (`hour` decides for the automatic theme).
    /// Returns true if the colours changed; the System window must then be redrawn by the caller.
    pub fn apply_look(&mut self, s: &Settings, hour: u8) -> bool {
        let before = (self.desk.monitors().to_vec(), self.desk.main_rect());
        if !self.desk.apply_look(s, hour) {
            return false;
        }
        if before != (self.desk.monitors().to_vec(), self.desk.main_rect()) {
            log_monitors(&self.desk);
        }
        // Rearranged monitors may have moved the pointer.
        (self.pointer.x, self.pointer.y) = self.desk.pointer();
        let p = self.desk.p;
        self.files.p = p;
        self.files.compact = s.compact;
        self.files.one_click = s.one_click;
        self.calc.p = p;
        self.notes.p = p;
        self.settings.p = p;
        self.vexa.p = p;
        self.render_files();
        self.render_calc();
        self.render_notes();
        self.render_settings();
        self.render_vexa();
        self.desk.with_setup(|v| {
            v.p = p;
            v.s = s.clone();
        });
        true
    }

    /// The desktop icons and launcher entries: every app that has not been deleted. `browser` is the name of the
    /// browser that opens, if it is not Vexa.
    pub fn set_apps(&mut self, s: &Settings, browser: Option<&str>) {
        let name = |a: &nova_desktop::catalog::App| String::from(browser.filter(|_| a.id == BROWSER).unwrap_or(a.name));
        let icons: Vec<(u32, String)> = APPS.iter().filter(|a| s.has_app(a.id)).map(|a| (a.id, name(a))).collect();
        let mut menu: Vec<(String, u32)> = icons.iter().map(|(id, n)| (n.clone(), *id)).collect();
        menu.push((String::from("Lock"), LOCK));
        menu.push((String::from("Restart"), RESTART));
        if self.desk.icons().iter().map(|i| (i.id, i.label.clone())).ne(icons.iter().cloned()) {
            self.desk.set_icons(icons);
        }
        if self.desk.menu() != menu {
            self.desk.set_menu(menu);
        }
    }

    /// The Terminal window got a new size: the console grid follows it.
    pub fn fit_terminal(&mut self) {
        let (w, h) = self.content_size(TERMINAL);
        let (cw, ch) = cell_size(self.term_scale);
        let cols = ((w - 2 * self.term_pad) / cw).max(10) as usize;
        let rows = ((h - 2 * self.term_pad) / ch).max(3) as usize;
        self.grid.resize(cols, rows);
        self.grid.mark_all_dirty();
        self.render_console();
    }

    /// Redraws the System window with these lines.
    pub fn render_system(&mut self, lines: &[(String, String)]) {
        let (p, u) = (self.desk.p, self.desk.m.u);
        let Some(c) = self.desk.content_mut(SYSTEM) else { return };
        nova_desktop::apps::render_info(c, &p, u, lines);
        let all = c.bounds();
        self.desk.damage_content(SYSTEM, all);
    }

    /// Size of a window's content.
    pub fn content_size(&self, id: u32) -> (i32, i32) {
        self.desk.window(id).map_or((0, 0), |w| (w.content.width() as i32, w.content.height() as i32))
    }

    /// Opens (or brings back) a window.
    pub fn show(&mut self, id: u32) {
        self.desk.show(id);
        self.refresh_cursor();
    }

    /// The terminal's cursor shows only while it has focus: repaint its row.
    pub fn refresh_cursor(&mut self) {
        let (_, cy) = self.grid.cursor();
        self.grid.mark_dirty(cy);
        self.render_console();
    }
}

/// Builds the desktop: the wallpaper and every app's window, all closed until they are opened.
pub fn init(screens: Vec<Screen>, info: &BootInfo, free_mib: u64, _cpus: usize) {
    // The desktop uses the smooth font; its sizes (title bars, the Terminal grid) are worked out from it below.
    nova_gfx::set_smooth(true);
    let sizes: Vec<(usize, usize)> = screens.iter().map(|s| (s.width(), s.height())).collect();
    let mut desk = Desktop::with_monitors(&sizes, SUBTITLE);
    let (w, h) = sizes[0]; // the main monitor, until the settings are read
    let u = desk.m.u;
    let work = desk.work_area();
    let scale = 2 * u;

    // Files and System exist from the start but stay closed until launched.
    let (fw, fh) = ((w as i32 * 53 / 100).max(420) as usize, (work.h * 55 / 100).max(300) as usize);
    desk.add_window(FILES, "Files", (fw, fh), (w as i32 - fw as i32 - 40 * u, 70 * u), PANEL);
    let (sw, sh) = ((w as i32 * 42 / 100).max(380) as usize, (work.h * 62 / 100).max(300) as usize);
    desk.add_window(SYSTEM, "System", (sw, sh), (w as i32 / 2 - sw as i32 / 2 + 60 * u, 60 * u), PANEL);
    desk.close(FILES);
    desk.close(SYSTEM);
    // Notes, Calculator and Settings, closed until launched.
    let (nw, nh) = ((w as i32 * 55 / 100).max(420) as usize, (work.h * 62 / 100).max(300) as usize);
    desk.add_window(NOTES, "Untitled - Notes", (nw, nh), (90 * u, 46 * u), PANEL);
    let (cw0, ch0) = (330 * u as usize, (work.h * 66 / 100).clamp(380, 470 * u) as usize);
    desk.add_window(CALC, "Calculator", (cw0, ch0), (w as i32 - cw0 as i32 - 60 * u, 40 * u), PANEL);
    let (sw2, sh2) = ((900 * u).min(w as i32 - 40 * u) as usize, (work.h * 80 / 100).clamp(380, 640 * u) as usize);
    desk.add_window(SETTINGS, "Settings", (sw2, sh2), (w as i32 / 2 - sw2 as i32 / 2, 30 * u), PANEL);
    // Vexa: most of the screen, pages are wide.
    let (vw, vh) = ((w as i32 * 74 / 100).clamp(480.min(w as i32 - 20), 1500 * u) as usize, (work.h * 86 / 100).max(320) as usize);
    desk.add_window(BROWSER, "Vexa", (vw, vh), (w as i32 - vw as i32 - 30 * u, 24 * u), PANEL);
    for id in [NOTES, CALC, SETTINGS, BROWSER] {
        desk.close(id);
    }

    // The Terminal: about two thirds of the screen.
    let term_scale = (2 * u).min(4);
    let (cw, ch) = cell_size(term_scale);
    let pad = 6 * u;
    let cols = ((w as i32 * 64 / 100) / cw).max(40) as usize;
    let rows = ((work.h * 68 / 100) / ch).max(12) as usize;
    // Right of the desktop icons.
    let (tx, ty) = (130 * u, 28 * u);
    desk.add_window(TERMINAL, "Terminal", (cols * cw as usize + 2 * pad as usize, rows * ch as usize + 2 * pad as usize), (tx, ty), PANEL);
    for id in [TERMINAL, FILES, SYSTEM, NOTES, CALC, SETTINGS, BROWSER] {
        desk.set_resizable(id, true);
    }
    // Its shell runs in the background; the window opens when it is asked for.
    desk.close(TERMINAL);
    let boot_lines = alloc::vec![
        (String::from(if sizes.len() > 1 { "Screens" } else { "Screen" }), sizes.iter().map(|(w, h)| alloc::format!("{w}x{h}")).collect::<Vec<_>>().join(" + ")),
        (String::from("Kernel at"), alloc::format!("{:#x}", info.kernel_virt)),
        (String::from("Free at boot"), alloc::format!("{free_mib} MiB")),
    ];
    let term = desk.content_rect(TERMINAL).unwrap_or_default();
    crate::kprintln!("desktop: {w}x{h}, terminal content at ({}, {}) {}x{} ({cols}x{rows} cells)", term.x, term.y, term.w, term.h);
    if sizes.len() > 1 {
        log_monitors(&desk);
    }
    let mut vexa = Vexa::new(u);
    if let Some(r) = desk.content_rect(BROWSER) {
        vexa.resize(r.w, r.h);
    }
    let mut pointer = Pointer::centered(desk.width() as usize, desk.height() as usize);
    (pointer.x, pointer.y) = desk.monitor_center();
    let back = Canvas::new(desk.width() as usize, desk.height() as usize, 0);
    let mut gui = Gui {
        back,
        pointer,
        grid: Grid::new(cols, rows),
        term_scale,
        term_pad: pad,
        blink_on: true,
        files: FilesView::new(scale, u),
        calc: Calculator::new(scale, u),
        notes: Notes::new(scale, u),
        settings: SettingsView::new(Settings::default(), u),
        vexa,
        boot_lines,
        desk,
        screens,
    };
    gui.set_apps(&Settings::default(), None);
    let (px, py) = (gui.pointer.x, gui.pointer.y);
    gui.desk.pointer_moved(px, py);
    gui.render_console();
    gui.flush();
    GUI.with(|g| *g = Some(gui));
}

/// Says where each monitor is (only when there are several).
pub fn log_monitors(desk: &Desktop) {
    let all: Vec<String> = desk.monitors().iter().enumerate().map(|(i, m)| alloc::format!("{}: {}x{} at ({}, {})", i + 1, m.w, m.h, m.x, m.y)).collect();
    let main = desk.monitors().iter().position(|m| *m == desk.main_rect()).unwrap_or(0) + 1;
    crate::kprintln!("monitors: {}; main {main}", all.join(", "));
}

/// Runs `f` on the GUI, then composes and presents what it changed.
pub fn with<R>(f: impl FnOnce(&mut Gui) -> R) -> Option<R> {
    GUI.with(|g| {
        g.as_mut().map(|g| {
            let r = f(g);
            g.flush();
            r
        })
    })
}

/// Columns and rows of the console, if the GUI is up.
pub fn console_size() -> Option<(usize, usize)> {
    with(|g| (g.grid.cols(), g.grid.rows()))
}

/// Runs `f` on the console grid, then repaints whatever it changed.
pub fn with_console<R>(f: impl FnOnce(&mut Grid) -> R) -> Option<R> {
    with(|g| {
        let r = f(&mut g.grid);
        g.render_console();
        r
    })
}

/// Scrolls the Terminal's history by `rows` (positive = towards older text).
pub fn scroll_terminal(rows: isize) {
    with_console(|grid| {
        grid.scroll_view(rows);
    });
}

/// Writes text to the console in a colour.
pub fn console_write(text: &str, color: u8) {
    with_console(|grid| {
        grid.set_color(color);
        grid.write_str(text);
        grid.set_color(COLOR_TEXT);
    });
}

/// Applies a mouse event: moves the pointer, and presses/releases the left
/// or right button on the desktop. Returns what changed, where the pointer is, and
/// what the desktop did.
pub fn mouse(ev: MouseEvent) -> Option<(Change, i32, i32, Vec<Event>)> {
    with(|g| {
        // Double-click timing.
        let now = crate::interrupts::ticks() * 1000 / crate::interrupts::TICK_HZ as u64;
        g.desk.set_time(now);
        g.files.now_ms = now;
        let from = (g.pointer.x, g.pointer.y);
        let mut change = g.pointer.apply(ev);
        let (x, y) = g.desk.confine(from, (g.pointer.x, g.pointer.y));
        (g.pointer.x, g.pointer.y) = (x, y);
        change.moved = (x, y) != from;
        let mut events = Vec::new();
        if change.moved {
            g.desk.pointer_moved(x, y);
            // Settings lights up what is under the pointer.
            let over = match g.desk.hit(x, y) {
                nova_desktop::Hit::Content(SETTINGS, cx, cy) => Some((cx, cy)),
                _ => None,
            };
            let (w, h) = g.content_size(SETTINGS);
            if g.settings.hover(over, w, h) {
                g.render_settings();
            }
            let over = match g.desk.hit(x, y) {
                nova_desktop::Hit::Content(BROWSER, cx, cy) => Some((cx, cy)),
                _ => None,
            };
            let (w, h) = g.content_size(BROWSER);
            if g.vexa.hover(over, w, h) {
                g.render_vexa();
            }
        }
        if change.pressed.left() {
            events.extend(g.desk.press());
        }
        if change.released.left() {
            events.extend(g.desk.release());
        }
        if change.pressed.right() {
            events.extend(g.desk.press_right());
        }
        if events.iter().any(|e| matches!(e, Event::Focused(_) | Event::Closed(_) | Event::Minimized(_) | Event::Restored(_))) {
            g.refresh_cursor();
        }
        (change, x, y, events)
    })
}

/// The clock at the right of the taskbar.
pub fn set_clock(text: &str) {
    with(|g| g.desk.set_clock(text));
}

/// Moves animations on and takes down notifications whose time is up.
pub fn animate(now_ms: u64) {
    with(|g| g.desk.animate(now_ms));
}

/// Toggles the text cursor's blink phase and repaints its row (nothing to do while typing goes elsewhere).
pub fn blink() {
    with(|g| {
        g.blink_on = !g.blink_on;
        if g.terminal_active() {
            g.refresh_cursor();
        }
    });
}
