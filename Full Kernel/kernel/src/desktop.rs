//! The desktop's main loop and its apps.
//!
//! The boot thread ends up here: it follows the mouse (moving the pointer,
//! clicking and dragging windows), hands keys typed into the Files window to
//! it, keeps the clock and the System window up to date, and sleeps (`hlt`)
//! between interrupts. Anything that touches the disk (listing a folder,
//! previewing a file) happens here, *outside* the GUI lock, and the result is
//! handed to the view afterwards.
//!
//! Everything the tests need to find on screen is logged: where windows open,
//! their title bars and buttons, menu entries, and what each click did.

use crate::files::VFS;
use crate::gui::{self, BIN, BROWSER, CALC, FILES, LOCK, NOTES, PASSWORD, RESTART, SETTINGS, SYSTEM, TERMINAL};
use crate::{auth, cpu, files, heap, interrupts, kprintln, pictures, pmm, process, ps2, rtc, sched, xhci};
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU8, Ordering};
use nova_desktop::catalog::name;
use nova_desktop::overlay::{Cmd, Item, Notice, Tone};
use nova_desktop::settings::{Cat, Facts, Key as SetKey, SetAct, Settings, SettingsOut};
use nova_desktop::setup::{PAGES, Progress, Setup, SetupOut};
use nova_desktop::{Event, Hit};
use nova_desktop::lock::{LockKey, Mode, Outcome};
use nova_desktop::notes::NotesReq;
use nova_desktop::ui::KeyIn;
use nova_desktop::vexa::VexaReq;
use nova_desktop::apps::{Entry, Nav, PREVIEW_BYTES, Request, TRASH, join};
use nova_fs::NodeKind;
use nova_gfx::{Icon, Rect};
use nova_kbd::{Action, Input, Key};
use nova_ps2::Buttons;

fn center(r: Rect) -> (i32, i32) {
    (r.x + r.w / 2, r.y + r.h / 2)
}

/// Logs where a window's parts are (for the tests, and for anyone reading the log).
fn log_geometry(id: u32, what: &str) {
    let geo = gui::with(|g| {
        let (title, close, min) = g.desk.chrome(id)?;
        let task = g.desk.task_buttons().into_iter().find(|(i, _)| *i == id).map(|(_, r)| center(r)).unwrap_or((0, 0));
        let r = g.desk.window(id)?.rect;
        let max = g.desk.maximize_button(id).map(center).unwrap_or((0, 0));
        Some((r, center(title), center(close), center(min), task, max))
    })
    .flatten();
    if let Some((r, t, c, m, task, max)) = geo {
        kprintln!(
            "wm: {} {what} at ({}, {}) {}x{}: title ({}, {}), close ({}, {}), minimize ({}, {}), taskbar ({}, {}), maximize ({}, {})",
            name(id),
            r.x,
            r.y,
            r.w,
            r.h,
            t.0,
            t.1,
            c.0,
            c.1,
            m.0,
            m.1,
            task.0,
            task.1,
            max.0,
            max.1
        );
    }
}

/// Reads a folder for the Files window.
fn list(path: &str) -> Result<Vec<Entry>, String> {
    let mut vfs = VFS.lock();
    let entries = match vfs.readdir(path) {
        // The bin does not exist until something is put in it.
        Err(nova_fs::FsError::NotFound) if path == TRASH => Vec::new(),
        r => r.map_err(|e| alloc::format!("{e}"))?,
    };
    Ok(entries
        .into_iter()
        .map(|e| {
            let dir = e.kind == NodeKind::Dir;
            let size = if dir { 0 } else { vfs.stat(&join(path, &e.name)).map_or(0, |s| s.size) };
            let full = join(path, &e.name);
            let kept = vfs.holds_kept(&full) || vfs.holds_guarded(&full) || vfs.is_mounted(&full);
            Entry { name: e.name, dir, size, kept }
        })
        .collect())
}

/// Reads the start of a file for the preview.
fn head(path: &str) -> Result<Vec<u8>, String> {
    let mut vfs = VFS.lock();
    let h = vfs.resolve(path).map_err(|e| alloc::format!("{e}"))?;
    let mut buf = alloc::vec![0u8; PREVIEW_BYTES];
    let n = vfs.read_at(&h, 0, &mut buf).map_err(|e| alloc::format!("{e}"))?;
    buf.truncate(n);
    Ok(buf)
}

/// Lists the folder Files is showing again (after a delete or restore). An error is shown in place of the list.
fn refresh_files(error: Option<String>) {
    let path = gui::with(|g| g.files.path.clone()).unwrap_or_else(|| String::from("/"));
    let listing = match error {
        Some(e) => list(&path).and(Err(e)),
        None => list(&path),
    };
    if let Ok(l) = &listing {
        kprintln!("files: {path} ({} entries)", l.len());
    }
    gui::with(|g| {
        g.files.set_listing(&path, listing);
        g.render_files();
    });
}

/// Does what the Files view asked for and shows the answer.
fn fulfil(req: Option<Request>) {
    match req {
        Some(Request::List(path)) => {
            let listing = list(&path);
            match &listing {
                Ok(l) => kprintln!("files: {path} ({} entries)", l.len()),
                Err(e) => kprintln!("files: {path}: {e}"),
            }
            gui::with(|g| {
                g.files.set_listing(&path, listing);
                g.render_files();
            });
            // Where each one is on screen (for the tests).
            let rows = gui::with(|g| {
                let c = g.desk.content_rect(FILES)?;
                let all = g.files.names().into_iter().enumerate().filter_map(|(i, n)| g.files.row_center(i, c.w, c.h).map(|(x, y)| alloc::format!("{n} at ({}, {})", c.x + x, c.y + y)));
                Some(all.collect::<Vec<_>>().join(", "))
            });
            kprintln!("files: rows: {}", rows.flatten().unwrap_or_default());
        }
        Some(Request::Trash(path)) => {
            let r = nova_fs::trash::trash(&mut VFS.lock(), &path);
            match &r {
                Ok(name) => kprintln!("files: moved {path} to the Recycle Bin as {name}"),
                Err(e) => kprintln!("files: cannot delete {path}: {e}"),
            }
            refresh_files(r.err());
        }
        Some(Request::Restore(name)) => {
            let r = nova_fs::trash::restore(&mut VFS.lock(), &name);
            match &r {
                Ok(to) => kprintln!("files: restored {name} to {to}"),
                Err(e) => kprintln!("files: cannot restore {name}: {e}"),
            }
            refresh_files(r.err());
        }
        Some(Request::EmptyTrash) => {
            let r = nova_fs::trash::empty(&mut VFS.lock());
            match &r {
                Ok(n) => kprintln!("files: emptied the Recycle Bin ({n} items)"),
                Err(e) => kprintln!("files: cannot empty the Recycle Bin: {e}"),
            }
            refresh_files(r.err());
        }
        Some(Request::Preview(path)) => {
            let data = head(&path);
            if let Ok(d) = &data {
                kprintln!("files: preview {path} ({} bytes)", d.len());
            }
            let short = String::from(path.rsplit('/').next().unwrap_or(&path));
            let picture = data.is_ok() && nova_image::is_picture(&short);
            gui::with(|g| {
                g.files.set_preview(&short, if picture { Ok(b"One moment...".to_vec()) } else { data });
                g.render_files();
            });
            if picture {
                pictures::preview(&path);
            }
        }
        None => {
            gui::with(|g| g.render_files());
        }
    }
}

fn days_in_month(year: u16, month: u8) -> u8 {
    match month {
        2 if (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The CMOS time (usually UTC) moved by the Settings time zone.
fn local_time(mut t: nova_x86::rtc::DateTime) -> nova_x86::rtc::DateTime {
    let off = crate::system::settings().utc_offset_min;
    let mut mins = t.hour as i32 * 60 + t.minute as i32 + off;
    if mins < 0 {
        mins += 24 * 60;
        if t.day > 1 {
            t.day -= 1;
        } else {
            if t.month > 1 {
                t.month -= 1;
            } else {
                t.month = 12;
                t.year -= 1;
            }
            t.day = days_in_month(t.year, t.month);
        }
    } else if mins >= 24 * 60 {
        mins -= 24 * 60;
        if t.day < days_in_month(t.year, t.month) {
            t.day += 1;
        } else {
            t.day = 1;
            if t.month < 12 {
                t.month += 1;
            } else {
                t.month = 1;
                t.year += 1;
            }
        }
    }
    t.hour = (mins / 60) as u8;
    t.minute = (mins % 60) as u8;
    t
}

fn format_clock(t: &nova_x86::rtc::DateTime) -> String {
    if crate::system::settings().clock_24h {
        return alloc::format!("{:02}:{:02}", t.hour, t.minute);
    }
    let (h12, suffix) = match t.hour {
        0 => (12, "AM"),
        1..=11 => (t.hour, "AM"),
        12 => (12, "PM"),
        h => (h - 12, "PM"),
    };
    alloc::format!("{h12}:{:02} {suffix}", t.minute)
}

/// "Tuesday 17 November 2026" (for the lock screen).
fn format_date(t: &nova_x86::rtc::DateTime) -> String {
    const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    let (m, d) = (t.month.clamp(1, 12) as usize, t.day as usize);
    // Sakamoto's weekday formula (0 = Sunday).
    const T: [usize; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = t.year as usize - usize::from(m < 3);
    let wd = (y + y / 4 - y / 100 + y / 400 + T[m - 1] + d) % 7;
    alloc::format!("{} {} {} {}", DAYS[wd], d, MONTHS[m - 1], t.year)
}

// ---- Login and lock ----

/// Wrong guesses since the screen was last unlocked, to mention afterwards.
static WRONG: AtomicU8 = AtomicU8::new(0);

fn show_lock(mode: Mode) {
    let can = auth::can_recover();
    gui::with(|g| {
        g.desk.can_recover = can;
        g.desk.show_lock(mode);
    });
}

fn locked() -> bool {
    gui::with(|g| g.desk.lock_shown()).flatten() == Some(Mode::Unlock)
}

/// Locks the screen. With no password set yet, asks for one instead.
pub fn lock_now() {
    if auth::is_set() {
        if !locked() {
            show_lock(Mode::Unlock);
            kprintln!("login: screen locked");
        }
    } else if gui::with(|g| g.desk.lock_shown()).flatten().is_none() {
        show_lock(Mode::Create);
        kprintln!("login: no password yet; the card asks for a new one");
    }
}

/// Opens the card that sets (or changes) the password.
pub fn password_card() {
    if locked() {
        return;
    }
    let mode = if auth::is_set() { Mode::Change } else { Mode::Create };
    show_lock(mode);
    kprintln!("login: password card open ({})", if mode == Mode::Change { "change" } else { "create" });
}

fn notify(icon: Icon, tone: Tone, title: &str, text: &str, cmd: Option<Cmd>) {
    kprintln!("notice: {title}");
    gui::with(|g| g.desk.notify(Notice::new(icon, tone, title, text, cmd)));
}

/// The lock screen or a card went away.
fn card_closed() {
    gui::with(|g| g.refresh_cursor());
    facts_changed();
    if auth::is_set() {
        let n = WRONG.swap(0, Ordering::Relaxed);
        if n > 0 {
            let text = alloc::format!("{n} wrong {} before you unlocked this PC.", if n == 1 { "try" } else { "tries" });
            notify(Icon::Shield, Tone::Warning, "Wrong password tried", &text, Some(Cmd::Settings(Cat::Account)));
        }
    }
}

/// Acts on what the lock screen asked for. Hashing happens outside the GUI lock; secrets are never logged.
fn lock_outcome(out: Outcome) {
    match out {
        Outcome::None => {}
        Outcome::Check(_) | Outcome::CheckKey(_) => {
            let (ok, with_key) = match out {
                Outcome::Check(guess) => (auth::verify(guess), false),
                Outcome::CheckKey(key) => (auth::verify_key(key), true),
                _ => return,
            };
            let (next, failures) = gui::with(|g| {
                let next = g.desk.lock_checked(ok);
                (next, g.desk.lock_state().map_or(0, |l| l.failures()))
            })
            .unwrap_or((Outcome::None, 0));
            match (ok, with_key, &next) {
                (true, true, _) => {
                    kprintln!("login: recovery key accepted; choosing a new password");
                    notify(Icon::KeyRound, Tone::Warning, "Recovery key used", "The password was reset with it. If that was not you, change it now.", Some(Cmd::Settings(Cat::Account)));
                }
                (true, false, Outcome::Close) => kprintln!("login: unlocked"),
                (true, false, _) => kprintln!("login: current password accepted"),
                (false, true, _) => kprintln!("login: wrong recovery key ({failures} in a row)"),
                (false, false, _) => kprintln!("login: wrong password ({failures} in a row)"),
            }
            if !ok && locked() {
                WRONG.store(WRONG.load(Ordering::Relaxed).saturating_add(1), Ordering::Relaxed);
            }
            if next == Outcome::Close {
                card_closed();
            } else {
                lock_outcome(next);
            }
        }
        Outcome::Set(new) => {
            let result = auth::set(new);
            let offer = result.is_ok() && gui::with(|g| g.desk.lock_state().is_some_and(|l| l.wants_key())) == Some(true);
            if offer {
                offer_key();
            } else {
                gui::with(|g| g.desk.lock_saved(result.as_ref().map(|m| *m).map_err(|e| e.as_str())));
            }
            facts_changed();
        }
        Outcome::MakeKey => offer_key(),
        Outcome::KeepKey(key) => {
            let result = auth::keep_key(key);
            gui::with(|g| g.desk.lock_kept(result));
            facts_changed();
        }
        Outcome::Remove => {
            let result = auth::remove();
            gui::with(|g| g.desk.lock_saved(result.as_ref().map(|m| *m).map_err(|e| e.as_str())));
            facts_changed();
        }
        Outcome::Close => {
            kprintln!("login: card closed");
            card_closed();
        }
    }
}

fn offer_key() {
    let key = auth::new_key();
    gui::with(|g| g.desk.lock_offer_key(key));
}

/// A key typed while the lock screen or the password card is up.
fn lock_input(input: Input) {
    let k = match input.action {
        Action::Char(c) if !input.ctrl && !input.alt => LockKey::Char(c),
        Action::Key(Key::Enter) => LockKey::Enter,
        Action::Key(Key::Backspace) => LockKey::Backspace,
        Action::Key(Key::Escape) => LockKey::Escape,
        Action::Key(Key::Tab) if input.shift => LockKey::BackTab,
        Action::Key(Key::Tab) => LockKey::Tab,
        _ => return,
    };
    let out = gui::with(|g| g.desk.lock_key(k)).unwrap_or(Outcome::None);
    lock_outcome(out);
}

// ---- First-run setup ----

/// Opens setup on page `step`.
fn show_setup(step: usize) {
    let (s, f) = (crate::system::settings(), facts());
    gui::with(|g| {
        let (p, u) = (g.desk.p, g.desk.m.u);
        g.desk.show_setup(Setup::new(s, f, p, step, u));
    });
    kprintln!("setup: shown");
    log_setup();
}

/// Opens setup where it was left, or from the start if it was finished before.
pub fn open_setup() {
    if locked() {
        return;
    }
    let p = crate::system::progress();
    show_setup(if p.done { 0 } else { p.step });
}

/// Logs the page and where its controls are (for the tests).
fn log_setup() {
    let line = gui::with(|g| {
        let r = g.desk.setup_rect();
        g.desk.with_setup(|v| alloc::format!("setup: page {} of {} ({}): {}", v.step() + 1, PAGES.len(), PAGES[v.step()].1, v.describe(r.w, r.h, (r.x, r.y))))
    })
    .flatten();
    if let Some(l) = line {
        kprintln!("{l}");
    }
}

fn setup_out(out: SetupOut) {
    let step = gui::with(|g| g.desk.with_setup(|v| v.step())).flatten().unwrap_or(0);
    let before = crate::system::progress();
    match out {
        SetupOut::None | SetupOut::Redraw => {}
        SetupOut::Changed => {
            if let Some(s) = gui::with(|g| g.desk.with_setup(|v| v.s.clone())).flatten() {
                change_settings(s);
            }
        }
        SetupOut::Moved(_) => {
            // Where to continue after a restart. Looking through a finished setup again changes nothing.
            if !before.done {
                crate::system::save_progress(Progress { step, ..before });
            }
            log_setup();
        }
        SetupOut::Press(k) => press(k),
        SetupOut::Later => {
            gui::with(|g| g.desk.close_setup());
            if before.done {
                kprintln!("setup: closed");
            } else {
                crate::system::save_progress(Progress { step, done: false, later: true });
                kprintln!("setup: put off at page {}", step + 1);
                notify(Icon::Sparkles, Tone::Info, "Finish setting up Nova", "Continue where you left off: click here, or open Settings, About.", Some(Cmd::Setup));
            }
            setup_closed();
        }
        SetupOut::Finish => {
            crate::system::save_progress(Progress { step: 0, done: true, later: false });
            gui::with(|g| {
                g.desk.close_setup();
                g.desk.withdraw("Finish setting up Nova");
            });
            kprintln!("setup: finished");
            setup_closed();
        }
    }
}

fn setup_closed() {
    facts_changed();
    gui::with(|g| g.refresh_cursor());
}

/// Covers the desktop with what has to come first: the lock screen if there is a password, and first-run
/// setup if this installation has not been through it. Called as soon as the settings are known, before the
/// shell exists, so there is no moment in which the desktop can be used without the password.
pub fn enter() {
    static DONE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    if DONE.swap(true, Ordering::SeqCst) {
        return;
    }
    apply(&crate::system::settings());
    crate::vexa::read_bookmarks();
    if files::root_disk().is_none() {
        notify(Icon::HardDrive, Tone::Warning, "Not kept after restart", "Nova has no disk of its own here, so files and settings live in memory.", Some(Cmd::Settings(Cat::Privacy)));
    }
    if crate::system::progress().pending() {
        show_setup(crate::system::progress().step);
    }
    if auth::is_set() {
        show_lock(Mode::Unlock);
        kprintln!("login: locked at boot; the password opens the desktop");
    }
}

fn restart() -> ! {
    kprintln!("power: restarting");
    files::shutdown();
    ps2::reset_cpu();
    crate::safety::reset_machine()
}

/// The System window's lines (gathered outside the GUI lock).
pub fn system_lines() -> Vec<(String, String)> {
    let mut l: Vec<(String, String)> = Vec::new();
    let mut add = |a: &str, b: String| l.push((String::from(a), b));
    add("", String::from("Nova OS - Full Kernel"));
    add("Version", String::from(env!("CARGO_PKG_VERSION")));
    let secs = interrupts::ticks() / interrupts::TICK_HZ as u64;
    add("Uptime", alloc::format!("{}h {:02}m {:02}s", secs / 3600, secs / 60 % 60, secs % 60));
    if let Some(t) = rtc::now() {
        add("Clock", alloc::format!("{}-{:02}-{:02} {:02}:{:02}:{:02}", t.year, t.month, t.day, t.hour, t.minute, t.second));
    }
    add("CPUs", alloc::format!("{} online", cpu::online_count()));
    if let Some(s) = pmm::stats() {
        add("Memory", alloc::format!("{} MiB free of {} MiB", s.free_frames * 4 / 1024, s.tracked_frames * 4 / 1024));
    }
    let (heap_total, heap_free) = heap::stats();
    add("Kernel heap", alloc::format!("{} KiB, {} KiB free", heap_total / 1024, heap_free / 1024));
    let st = sched::stats();
    add("Threads", alloc::format!("{} ({} context switches)", st.threads, st.switches));
    add("Processes", alloc::format!("{} running", process::list().len()));
    for (i, model, bytes, bus) in files::disks() {
        let root = if files::root_disk() == Some(i) { ", holds /" } else { "" };
        add(&alloc::format!("Disk {i}"), alloc::format!("{model}, {} MiB, {bus}{root}", bytes >> 20));
    }
    add("Network", crate::net::address_text());
    for line in xhci::describe().into_iter().filter(|s| s.starts_with("  port")) {
        add("USB", String::from(line.trim()));
    }
    let boot = gui::with(|g| g.boot_lines.clone()).unwrap_or_default();
    l.extend(boot);
    l.extend(crate::bootfiles::display_report().into_iter().map(|t| (String::from("Display"), String::from(t.trim()))));
    l
}

fn refresh_system() {
    if gui::with(|g| g.desk.state(SYSTEM) == Some(nova_desktop::State::Open)) != Some(true) {
        return;
    }
    let lines = system_lines();
    gui::with(|g| g.render_system(&lines));
}

/// Opens the Terminal; one that was closed starts with a clear screen.
fn show_terminal() {
    if gui::with(|g| g.desk.state(TERMINAL)).flatten() == Some(nova_desktop::State::Closed) {
        crate::shell::fresh_screen();
    }
    gui::with(|g| g.show(TERMINAL));
}

fn open_app(id: u32) {
    if id == BROWSER {
        open_browser();
        return;
    }
    if id == BIN {
        gui::with(|g| g.show(FILES));
        log_geometry(FILES, "opened");
        fulfil(Some(Request::List(String::from(TRASH))));
        log_controls(FILES);
        return;
    }
    if id == TERMINAL {
        show_terminal();
    } else {
        gui::with(|g| g.show(id));
    }
    log_geometry(id, "opened");
    match id {
        FILES => {
            let path = gui::with(|g| g.files.path.clone()).unwrap_or_else(|| String::from("/"));
            fulfil(Some(Request::List(path)));
        }
        SYSTEM => {
            refresh_system();
            kprintln!("system: window shows {} lines", system_lines().len());
        }
        _ => rerender(id),
    }
    log_controls(id);
}

/// The browser that was chosen instead of Vexa, if there is one and it is still installed.
fn browser() -> Option<(String, String)> {
    let chosen = crate::system::settings().browser;
    crate::system::browsers().into_iter().find(|(n, _)| n.eq_ignore_ascii_case(&chosen))
}

/// Opens a web address in Vexa.
pub fn open_address(address: &str) -> Result<String, String> {
    if !crate::system::settings().has_app(BROWSER) {
        return Err(String::from("Vexa was deleted; Settings, Apps brings it back"));
    }
    show_vexa();
    let req = gui::with(|g| {
        let r = g.vexa.go(address);
        g.render_vexa();
        r
    });
    crate::vexa::request(req.flatten());
    Ok(String::new())
}

fn show_vexa() {
    gui::with(|g| {
        g.show(BROWSER);
        g.render_vexa();
    });
    log_geometry(BROWSER, "opened");
}

/// Draws Vexa after a key or click, and does what it asked for.
fn vexa_did(req: Option<VexaReq>) {
    let moved = gui::with(|g| {
        g.render_vexa();
        !g.vexa.loading()
    });
    crate::vexa::request(req);
    if moved == Some(true) {
        log_controls(BROWSER);
    }
}

/// Opens the browser: Vexa, or the program that was chosen instead. Programs have no windows of their own
/// yet: what they print appears in the Terminal.
fn open_browser() {
    let Some((name, path)) = browser() else {
        show_vexa();
        log_controls(BROWSER);
        return;
    };
    show_terminal();
    match process::spawn(&path, "") {
        Ok((pid, _)) => kprintln!("browser: {name} started ({path}, process {pid})"),
        Err(e) => {
            kprintln!("browser: {name} did not start: {e}");
            notify(Icon::Globe, Tone::Warning, "Browser did not start", &e, Some(Cmd::Settings(Cat::Apps)));
        }
    }
}

/// Logs where an app's buttons are on screen (for the tests).
pub fn log_controls(id: u32) {
    let line = gui::with(|g| {
        let c = g.desk.content_rect(id)?;
        let (w, h) = (c.w, c.h);
        let at = |p: (i32, i32)| alloc::format!("({}, {})", c.x + p.0, c.y + p.1);
        match id {
            CALC => {
                let parts: Vec<String> = ["7", "8", "+", "=", "C"].iter().filter_map(|l| g.calc.button_center(l, w, h).map(|p| alloc::format!("{l} at {}", at(p)))).collect();
                Some(alloc::format!("calc: buttons: {}", parts.join(", ")))
            }
            FILES => {
                let parts: Vec<String> = ["back", "forward", "up", "delete", "restore", "empty"].iter().filter_map(|n| g.files.button_center(n, w).map(|p| alloc::format!("{n} at {}", at(p)))).collect();
                Some(alloc::format!("files: buttons: {}", parts.join(", ")))
            }
            BROWSER => Some(alloc::format!("vexa: at {}: {}", g.vexa.address(), g.vexa.describe(w, h, (c.x, c.y)))),
            SETTINGS => Some(alloc::format!("settings: controls: {}", g.settings.describe(w, h, (c.x, c.y)))),
            NOTES => {
                let (sx, sy) = g.notes.tool_center("Save")?;
                Some(alloc::format!("notes: toolbar: Save at {}", at((sx, sy))))
            }
            _ => None,
        }
    })
    .flatten();
    if let Some(l) = line {
        kprintln!("{l}");
    }
}

/// Redraws an app's window (after it opened or got a new size).
fn rerender(id: u32) {
    match id {
        TERMINAL => {
            gui::with(|g| g.fit_terminal());
        }
        FILES => fulfil(None),
        SYSTEM => refresh_system(),
        NOTES => {
            gui::with(|g| g.render_notes());
        }
        CALC => {
            gui::with(|g| g.render_calc());
        }
        SETTINGS => refresh_settings(),
        BROWSER => {
            let again = gui::with(|g| {
                let (w, h) = g.content_size(BROWSER);
                let r = g.vexa.resize(w, h);
                g.render_vexa();
                r
            });
            for r in again.unwrap_or_default() {
                crate::vexa::request(Some(r));
            }
        }
        _ => {}
    }
}

/// What Settings and setup need to know about this PC and the account right now.
fn facts() -> Facts {
    let mut about: Vec<(String, String)> = Vec::new();
    about.push((String::from("Nova"), alloc::format!("Full Kernel {}", env!("CARGO_PKG_VERSION"))));
    about.push((String::from("CPUs"), alloc::format!("{} online", cpu::online_count())));
    if let Some(s) = pmm::stats() {
        about.push((String::from("Memory"), alloc::format!("{} MiB", s.tracked_frames * 4 / 1024)));
    }
    about.push((String::from("Disk"), String::from(if files::root_disk().is_some() { "Nova disk mounted at /" } else { "none (files live in RAM)" })));
    Facts {
        password_set: auth::is_set(),
        recovery_set: auth::can_recover(),
        id: auth::id_text(),
        keeps: files::root_disk().is_some(),
        stored: String::from(crate::system::stored_where()),
        browsers: core::iter::once(String::from(nova_desktop::settings::VEXA)).chain(crate::system::browsers().into_iter().map(|(n, _)| n)).collect(),
        setup_open: crate::system::progress().later,
        about,
        pictures: pictures::list(gui::with(|g| g.desk.state(SETTINGS)).flatten() == Some(nova_desktop::State::Open), facts_changed),
        monitors: gui::with(|g| g.desk.monitors().iter().map(|m| (m.w, m.h)).collect()).unwrap_or_default(),
    }
}

/// Something outside the settings changed (the password, setup, an installed browser): show it everywhere.
fn facts_changed() {
    let (s, f) = (crate::system::settings(), facts());
    let b = browser().map(|(n, _)| n);
    gui::with(|g| {
        g.set_apps(&s, b.as_deref());
        g.desk.with_setup(|v| v.facts = f.clone());
        g.settings.s = s;
        g.settings.facts = f;
        g.render_settings();
    });
}

fn refresh_settings() {
    facts_changed();
}

/// Does what Notes asked for (outside the GUI lock) and hands it the answer.
fn notes_request(req: Option<NotesReq>) {
    match req {
        Some(NotesReq::Save(path, bytes)) => {
            let r = {
                let mut vfs = VFS.lock();
                vfs.write_file(&path, &bytes).map_err(|e| alloc::format!("{e}"))
            };
            if r.is_ok() {
                let _ = files::sync();
            }
            match &r {
                Ok(()) => kprintln!("notes: saved {path} ({} bytes)", bytes.len()),
                Err(e) => kprintln!("notes: could not save {path}: {e}"),
            }
            gui::with(|g| {
                g.notes.saved(&path, r);
                g.render_notes();
            });
        }
        Some(NotesReq::Open(path)) => {
            let data = {
                let mut vfs = VFS.lock();
                match vfs.stat(&path) {
                    Ok(st) if st.size as usize > nova_desktop::notes::MAX_BYTES => Err(String::from("too big for Notes (256 KiB at most)")),
                    Ok(_) => vfs.read_file(&path).map_err(|e| alloc::format!("{e}")),
                    Err(e) => Err(alloc::format!("{e}")),
                }
            };
            match &data {
                Ok(d) => kprintln!("notes: opened {path} ({} bytes)", d.len()),
                Err(e) => kprintln!("notes: could not open {path}: {e}"),
            }
            gui::with(|g| {
                g.notes.loaded(&path, data);
                g.render_notes();
            });
        }
        None => {
            gui::with(|g| g.render_notes());
        }
    }
}

/// The hour of the day, for the automatic theme.
fn hour() -> u8 {
    rtc::now().map(local_time).map_or(12, |t| t.hour)
}

// ---- What the shell's commands do on the desktop ----

/// The apps that are there, as they are called.
pub fn app_names() -> Vec<String> {
    let s = crate::system::settings();
    nova_desktop::catalog::APPS.iter().filter(|a| s.has_app(a.id)).map(|a| String::from(a.name)).collect()
}

fn app_called(what: &str) -> Option<u32> {
    let want = what.to_lowercase();
    let known = |n: &str| n.to_lowercase() == want || n.to_lowercase().replace(' ', "") == want;
    let s = crate::system::settings();
    let id = nova_desktop::catalog::APPS.iter().find(|a| known(a.name)).map(|a| a.id).or(match want.as_str() {
        "calc" => Some(CALC),
        "browser" => Some(BROWSER),
        "bin" | "trash" => Some(BIN),
        _ => None,
    })?;
    s.has_app(id).then_some(id)
}

/// `open THING`: an app by its name, or a file or folder (`path` is what the name means as one).
pub fn open_thing(what: &str, path: &str) -> Result<String, String> {
    if locked() {
        return Err(String::from("the screen is locked"));
    }
    if let Some(id) = app_called(what) {
        open_app(id);
        return Ok(String::new());
    }
    let web = what.starts_with("http://") || what.starts_with("https://") || what.starts_with("www.");
    if web && let Some(to) = nova_web::url::typed(what) {
        return open_address(&to);
    }
    let st = VFS.lock().stat(path).map_err(|e| alloc::format!("{what}: no app of that name, and as a file: {e}"))?;
    if st.kind == NodeKind::Dir {
        gui::with(|g| g.show(FILES));
        log_geometry(FILES, "opened");
        fulfil(Some(Request::List(String::from(path))));
        return Ok(String::new());
    }
    if nova_image::is_picture(path) {
        let (dir, _) = path.rsplit_once('/').unwrap_or(("/", ""));
        gui::with(|g| g.show(FILES));
        log_geometry(FILES, "opened");
        fulfil(Some(Request::List(String::from(if dir.is_empty() { "/" } else { dir }))));
        fulfil(Some(Request::Preview(String::from(path))));
        return Ok(String::new());
    }
    edit_file(path)
}

pub fn close_thing(what: &str) -> Result<String, String> {
    let id = app_called(what).ok_or_else(|| alloc::format!("there is no app called '{what}' (see 'apps')"))?;
    gui::with(|g| g.desk.close(if id == BIN { FILES } else { id }));
    Ok(String::new())
}

/// Opens a text file in Notes.
pub fn edit_file(path: &str) -> Result<String, String> {
    if !crate::system::settings().has_app(NOTES) {
        return Err(String::from("Notes was deleted; Settings, Apps brings it back"));
    }
    gui::with(|g| g.show(NOTES));
    log_geometry(NOTES, "opened");
    let req = gui::with(|g| g.notes.request_open(path)).flatten();
    notes_request(req);
    Ok(String::new())
}

/// Changes one line of the settings file.
pub fn change_setting(key: &str, value: &str) -> Result<(), String> {
    let now = crate::system::settings();
    let text = now.to_text();
    let named = |l: &str| l.split_once('=').is_some_and(|(k, _)| k.trim() == key);
    if !text.lines().any(|l| !l.starts_with('#') && named(l)) {
        return Err(alloc::format!("there is no setting called '{key}' (setting alone lists them)"));
    }
    let lines: Vec<String> = text.lines().map(|l| if named(l) { alloc::format!("{key} = {value}") } else { String::from(l) }).collect();
    let new = Settings::parse(&lines.join("\n"));
    let line = new.to_text().lines().find(|l| named(l)).map(String::from).unwrap_or_default();
    // What was not understood became the default instead.
    if new == now || !line.split_once('=').is_some_and(|(_, v)| v.trim().eq_ignore_ascii_case(value)) {
        return if new == now && line.to_lowercase().ends_with(&value.to_lowercase()) { Ok(()) } else { Err(alloc::format!("'{value}' is not something {key} can be (it is: {})", text.lines().find(|l| named(l)).unwrap_or(""))) };
    }
    change_settings(new);
    facts_changed();
    Ok(())
}

pub fn notify_from_shell(text: &str) {
    notify(Icon::Bell, Tone::Info, "Message", text, None);
}

/// The monitors as Nova uses them, and what the firmware said about them at the start.
pub fn screens() -> Vec<String> {
    let mut l = gui::with(|g| {
        let main = g.desk.main_rect();
        g.desk.monitors().iter().enumerate().map(|(i, m)| alloc::format!("  {}: {} x {}, starting at {}, {}{}", i + 1, m.w, m.h, m.x, m.y, if *m == main { " (main)" } else { "" })).collect::<Vec<_>>()
    })
    .unwrap_or_default();
    l.push(String::from("What the firmware offered at the start:"));
    l.extend(crate::bootfiles::display_report().into_iter().map(|r| alloc::format!("  {r}")));
    l
}

pub fn date_text() -> String {
    match rtc::now().map(local_time) {
        Some(t) => alloc::format!("{}, {:02}:{:02}:{:02}", format_date(&t), t.hour, t.minute, t.second),
        None => String::from("the clock cannot be read"),
    }
}

/// Files were changed by a command: the Files window shows them if it is open.
pub fn files_changed() {
    if gui::with(|g| g.desk.state(FILES)).flatten().is_some_and(|s| s != nova_desktop::State::Closed) {
        refresh_files(None);
    }
}

/// Makes `path` the background, from now on.
pub fn set_background(path: &str) {
    let mut s = crate::system::settings();
    if s.picture != path {
        s.picture = String::from(path);
        change_settings(s);
    }
}

/// A picture could not be the background: say why, and go back to the wallpaper.
fn no_background(path: &str, why: &str) {
    notify(Icon::Image, Tone::Warning, "Background not changed", &alloc::format!("{}: {why}.", path.rsplit('/').next().unwrap_or(path)), Some(Cmd::Settings(Cat::Personal)));
    set_background("");
}

/// Makes the desktop follow these settings.
fn apply(s: &Settings) {
    pictures::background(&s.picture, no_background);
    if let Some(t) = rtc::now().map(local_time) {
        gui::set_clock(&format_clock(&t));
    }
    let h = hour();
    let main = || gui::with(|g| (g.desk.monitors().to_vec(), g.desk.main_rect()));
    let before = main();
    if gui::with(|g| g.apply_look(s, h)) == Some(true) {
        refresh_system();
    }
    if main() != before {
        // Maximised windows got the size of what their monitor has room for now.
        for a in &nova_desktop::catalog::APPS {
            if gui::with(|g| g.desk.is_maximized(a.id)) == Some(true) {
                rerender(a.id);
            }
        }
    }
    facts_changed();
}

/// Settings changed (in Settings, setup, a menu or the panel): save them and follow them.
fn change_settings(s: Settings) {
    let r = crate::system::save(s.clone());
    kprintln!(
        "settings: lock after {} min, {}, {} clock, wallpaper {}{}",
        s.lock_minutes,
        nova_desktop::settings::offset_text(s.utc_offset_min),
        if s.clock_24h { "24-hour" } else { "12-hour" },
        s.paper().name,
        if r.is_err() { " (not saved)" } else { "" }
    );
    kprintln!("settings: look {:?}, accent {}, mode {:?}, motion {}, browser {}", s.appearance, s.accent, s.perf, if s.effects().motion { "on" } else { "off" }, if s.browser.is_empty() { "undecided" } else { &s.browser });
    apply(&s);
    if let Err(e) = r {
        notify(Icon::TriangleAlert, Tone::Warning, "Settings not saved", &e, None);
    }
}

/// A single setting changed from a menu or the panel.
fn set(act: SetAct) {
    let mut s = crate::system::settings();
    if s.apply(act, &facts()) {
        change_settings(s);
    }
}

/// A button of Settings or setup that opens something.
fn press(k: SetKey) {
    match k {
        SetKey::Password => password_card(),
        SetKey::RecoveryKey if auth::is_set() => {
            show_lock(Mode::NewKey);
            kprintln!("login: password card open (new recovery key)");
        }
        SetKey::RemovePassword if auth::is_set() => {
            show_lock(Mode::Remove);
            kprintln!("login: password card open (remove)");
        }
        SetKey::LockNow => lock_now(),
        SetKey::RunSetup => open_setup(),
        _ => {}
    }
}

fn settings_out(out: SettingsOut) {
    match out {
        SettingsOut::Changed => {
            if let Some(s) = gui::with(|g| g.settings.s.clone()) {
                change_settings(s);
            }
        }
        SettingsOut::Press(k) => press(k),
        SettingsOut::Redraw => {
            gui::with(|g| g.render_settings());
            log_controls(SETTINGS);
        }
        SettingsOut::None => {
            gui::with(|g| g.render_settings());
        }
    }
}

/// Files' right-click menu, by number.
const FILE_OPEN: u32 = 1;
const FILE_EDIT: u32 = 2;
const FILE_DELETE: u32 = 3;
const FILE_RESTORE: u32 = 4;
const FILE_EMPTY: u32 = 5;
const FILE_UP: u32 = 6;
const FILE_BACKGROUND: u32 = 7;

/// A right-click at (x, y) in Files: selects what is there and opens its menu.
fn files_menu(x: i32, y: i32) {
    let req = gui::with(|g| {
        let (w, h) = g.content_size(FILES);
        g.files.point_at(x, y, w, h)
    })
    .flatten();
    if req.is_some() {
        fulfil(req);
    }
    let shown = gui::with(|g| {
        g.render_files();
        let e = g.files.selected().filter(|e| e.name != "..").cloned();
        let any = e.is_some();
        let kept = e.as_ref().is_some_and(|e| e.kept);
        let picture = e.as_ref().is_some_and(|e| !e.dir && nova_image::is_picture(&e.name));
        let file = e.is_some_and(|e| !e.dir) && g.desk.look().has_app(NOTES);
        let items = if g.files.in_trash() {
            alloc::vec![
                Item::new(Icon::Undo2, "Restore", Cmd::App(FILE_RESTORE)).when(any),
                Item::new(Icon::Trash2, "Empty the Recycle Bin", Cmd::App(FILE_EMPTY)).when(any),
            ]
        } else {
            alloc::vec![
                Item::new(Icon::FolderOpen, "Open", Cmd::App(FILE_OPEN)).when(any),
                Item::new(Icon::NotebookPen, "Edit in Notes", Cmd::App(FILE_EDIT)).when(file),
                Item::new(Icon::Image, "Set as background", Cmd::App(FILE_BACKGROUND)).when(picture),
                Item::new(Icon::ArrowUp, "Up one folder", Cmd::App(FILE_UP)).when(g.files.path != "/"),
                Item::new(Icon::Trash2, "Delete", Cmd::App(FILE_DELETE)).when(any && !kept),
            ]
        };
        let (px, py) = g.desk.pointer();
        g.desk.open_popup(items, px, py);
        g.desk.popup_items()
    })
    .flatten();
    log_popup(shown);
}

fn log_popup(items: Option<Vec<(String, Rect)>>) {
    let Some(items) = items else { return };
    let s: Vec<String> = items.iter().map(|(l, r)| alloc::format!("{l} at ({}, {})", center(*r).0, center(*r).1)).collect();
    kprintln!("desktop: right-click menu: {}", s.join(", "));
}

fn file_command(n: u32) {
    let nav = match n {
        FILE_OPEN => Nav::Open,
        FILE_DELETE => Nav::Delete,
        FILE_RESTORE => Nav::Restore,
        FILE_UP => Nav::Back,
        FILE_EDIT => return edit_in_notes(),
        FILE_BACKGROUND => {
            if let Some(p) = gui::with(|g| g.files.selected().map(|e| join(&g.files.path, &e.name))).flatten() {
                set_background(&p);
            }
            return;
        }
        FILE_EMPTY => return fulfil(Some(Request::EmptyTrash)),
        _ => return,
    };
    let req = gui::with(|g| {
        let (_, h) = g.content_size(FILES);
        g.files.key(nav, h)
    })
    .flatten();
    fulfil(req);
}

/// Deletes an app from the desktop and the launcher, if it is one that can go.
fn remove_app(id: u32) {
    let label = name(id);
    let Some(i) = nova_desktop::catalog::removable(id) else {
        kprintln!("desktop: {label} cannot be deleted");
        notify(Icon::ShieldCheck, Tone::Info, "That one stays", &alloc::format!("{label} is a part Nova needs, so it cannot be deleted."), None);
        return;
    };
    if crate::system::settings().has_app(id) {
        gui::with(|g| g.desk.close(id));
        set(SetAct::Flip(SetKey::AppIcon(i)));
        kprintln!("desktop: {label} deleted");
        notify(Icon::Trash2, Tone::Info, &alloc::format!("{label} was deleted"), "Changed your mind? Click here: Settings, Apps brings it back.", Some(Cmd::Settings(Cat::Apps)));
    }
}

/// The file being dragged out of Files.
static CARRIED: crate::log::SpinLock<Option<String>> = crate::log::SpinLock::new(None);

/// A file from Files was dropped there.
fn dropped(on: Hit) {
    let Some(path) = CARRIED.with(Option::take) else { return };
    kprintln!("desktop: {path} dropped");
    match on {
        Hit::Icon(BIN) => fulfil(Some(Request::Trash(path))),
        Hit::Desktop | Hit::Icon(_) if nova_image::is_picture(&path) => set_background(&path),
        Hit::Desktop | Hit::Icon(_) => notify(Icon::Image, Tone::Info, "Not a picture", "Drop a PNG, JPEG or BMP file here to make it the background, or any file on the Recycle Bin to delete it.", None),
        _ => {}
    }
}

/// Carries out a menu entry, a notification or a button of the panel.
fn command(cmd: Cmd) {
    match cmd {
        Cmd::Open(id) => open_app(id),
        Cmd::Settings(cat) => {
            gui::with(|g| g.settings.open(cat));
            open_app(SETTINGS);
        }
        Cmd::Set(act) => set(act),
        Cmd::Lock => lock_now(),
        Cmd::Setup => open_setup(),
        Cmd::App(n) => file_command(n),
        Cmd::Remove(id) => remove_app(id),
        // The desktop did the others itself.
        _ => {}
    }
}

/// Keyboard input as the apps see it.
fn key_in(i: Input) -> Option<KeyIn> {
    Some(match i.action {
        Action::Char(c) if i.ctrl => KeyIn::Ctrl(c.to_ascii_lowercase()),
        Action::Char(_) if i.alt => return None,
        Action::Char(c) => KeyIn::Char(c),
        Action::Key(Key::Enter) => KeyIn::Enter,
        Action::Key(Key::Backspace) => KeyIn::Backspace,
        Action::Key(Key::Delete) => KeyIn::Delete,
        Action::Key(Key::Left) => KeyIn::Left,
        Action::Key(Key::Right) => KeyIn::Right,
        Action::Key(Key::Up) => KeyIn::Up,
        Action::Key(Key::Down) => KeyIn::Down,
        Action::Key(Key::Home) => KeyIn::Home,
        Action::Key(Key::End) => KeyIn::End,
        Action::Key(Key::PageUp) => KeyIn::PageUp,
        Action::Key(Key::PageDown) => KeyIn::PageDown,
        Action::Key(Key::Tab) if i.shift => KeyIn::BackTab,
        Action::Key(Key::Tab) => KeyIn::Tab,
        Action::Key(Key::Escape) => KeyIn::Escape,
        _ => return None,
    })
}

/// Files' Ctrl+E: edit the selected file in Notes.
fn edit_in_notes() {
    if !crate::system::settings().has_app(NOTES) {
        return;
    }
    let path = gui::with(|g| g.files.selected().filter(|e| !e.dir).map(|e| join(&g.files.path, &e.name))).flatten();
    let Some(path) = path else { return };
    gui::with(|g| g.show(NOTES));
    log_geometry(NOTES, "opened");
    let req = gui::with(|g| g.notes.request_open(&path)).flatten();
    notes_request(req);
}

fn handle(e: Event) {
    match e {
        Event::Focused(id) => kprintln!("wm: focus {}", name(id)),
        Event::MenuOpened => {
            // A browser may have been installed since.
            facts_changed();
            let items = gui::with(|g| {
                let labels: Vec<String> = g.desk.menu().iter().map(|(l, _)| l.clone()).collect();
                labels.into_iter().enumerate().map(|(i, l)| (l, center(g.desk.menu_item(i)))).collect::<Vec<_>>()
            })
            .unwrap_or_default();
            let s: Vec<String> = items.iter().map(|(n, (x, y))| alloc::format!("{n} at ({x}, {y})")).collect();
            kprintln!("desktop: menu opened: {}", s.join(", "));
        }
        Event::MenuClosed => kprintln!("desktop: menu closed"),
        Event::MenuChose(LOCK) => lock_now(),
        Event::MenuChose(PASSWORD) => password_card(),
        Event::MenuChose(RESTART) => restart(),
        Event::MenuChose(id) => open_app(id),
        Event::Closed(id) | Event::Minimized(id) => {
            let what = if matches!(e, Event::Closed(_)) { "closed" } else { "minimized" };
            let next = gui::with(|g| g.desk.focused()).flatten();
            kprintln!("wm: {} {what}; focus {}", name(id), next.map_or("none", name));
        }
        Event::Restored(id) => kprintln!("wm: {} restored", name(id)),
        Event::DragStarted(_) => {}
        Event::Moved(id, ..) => log_geometry(id, "moved"),
        Event::Resized(id) => {
            rerender(id);
            log_controls(id);
            if let Some(c) = gui::with(|g| g.desk.content_rect(id)).flatten() {
                kprintln!("wm: {} resized: content {}x{}{}", name(id), c.w, c.h, if gui::with(|g| g.desk.is_maximized(id)) == Some(true) { " (maximized)" } else { "" });
            }
            if id == TERMINAL
                && let Some((cols, rows)) = gui::console_size()
            {
                kprintln!("wm: Terminal is now {cols}x{rows} cells");
            }
        }
        Event::IconOpened(id) => {
            kprintln!("desktop: icon {} opened", name(id));
            open_app(id);
        }
        Event::Selected(ids) => {
            let names: Vec<&str> = ids.iter().map(|&i| name(i)).collect();
            kprintln!("desktop: selected {}", if names.is_empty() { String::from("nothing") } else { names.join(", ") });
        }
        Event::Click(CALC, x, y) => {
            let changed = gui::with(|g| {
                let (w, h) = g.content_size(CALC);
                let ch = g.calc.click(x, y, w, h);
                if ch {
                    g.render_calc();
                }
                ch.then(|| g.calc.display())
            })
            .flatten();
            if let Some(d) = changed {
                kprintln!("calc: display {d}");
            }
        }
        Event::Click(NOTES, x, y) => {
            let req = gui::with(|g| {
                let (w, h) = g.content_size(NOTES);
                g.notes.click(x, y, w, h)
            })
            .flatten();
            notes_request(req);
        }
        Event::Click(SETTINGS, x, y) => {
            let out = gui::with(|g| {
                let (w, h) = g.content_size(SETTINGS);
                g.settings.click(x, y, w, h)
            })
            .unwrap_or(SettingsOut::None);
            settings_out(out);
        }
        Event::Click(BROWSER, x, y) => {
            let req = gui::with(|g| {
                let (w, h) = g.content_size(BROWSER);
                g.vexa.click(x, y, w, h)
            })
            .flatten();
            vexa_did(req);
        }
        Event::Click(FILES, x, y) => {
            let (file, req) = gui::with(|g| {
                let (w, h) = g.content_size(FILES);
                (g.files.file_at(x, y, w, h), g.files.click(x, y, w, h))
            })
            .unwrap_or((None, None));
            if let Some(f) = file {
                gui::with(|g| g.desk.carry(f.rsplit('/').next().unwrap_or(&f)));
                CARRIED.with(|c| *c = Some(f));
            }
            fulfil(req);
        }
        Event::Click(..) => {}
        Event::Context(FILES, x, y) => files_menu(x, y),
        Event::Context(..) => {}
        Event::Dropped(on) => dropped(on),
        Event::Command(cmd) => command(cmd),
        Event::Panel(open) => {
            let line = gui::with(|g| nova_desktop::ui::describe(&g.desk.panel_widgets(), (0, 0))).unwrap_or_default();
            kprintln!("desktop: panel {}", if open { alloc::format!("opened: {line}") } else { String::from("closed") });
        }
        Event::Lock(out) => lock_outcome(out),
        Event::Setup(out) => setup_out(out),
    }
}

/// Keys typed while a window other than the Terminal has focus.
fn ui_key(input: Input) {
    // Desktop shortcuts, whatever has the focus.
    if input.ctrl && input.alt && matches!(input.action, Action::Char('l' | 'L')) {
        lock_now();
        return;
    }
    if gui::with(|g| g.desk.lock_shown()).flatten().is_some() {
        lock_input(input);
        return;
    }
    if gui::with(|g| g.desk.setup_shown()) == Some(true) {
        if let Some(k) = key_in(input) {
            let out = gui::with(|g| g.desk.setup_key(k)).unwrap_or(SetupOut::None);
            setup_out(out);
        }
        return;
    }
    if matches!(input.action, Action::Key(Key::Super)) {
        if let Some(e) = gui::with(|g| g.desk.toggle_menu()) {
            handle(e);
        }
        return;
    }
    if gui::with(|g| g.desk.overlay_open()) == Some(true) && !input.alt {
        let events = key_in(input).and_then(|k| gui::with(|g| g.desk.overlay_key(k))).unwrap_or_default();
        for e in events {
            handle(e);
        }
        gui::with(|g| g.refresh_cursor());
        return;
    }
    if input.alt && matches!(input.action, Action::Key(Key::Tab)) {
        if let Some(e) = gui::with(|g| {
            let e = g.desk.cycle();
            g.refresh_cursor();
            e
        })
        .flatten()
        {
            let id = match e {
                Event::Focused(id) | Event::Restored(id) => id,
                _ => 0,
            };
            kprintln!("wm: alt+tab to {}", name(id));
        }
        return;
    }
    let icons = gui::with(|g| g.desk.icons_to_delete()).unwrap_or_default();
    if matches!(input.action, Action::Key(Key::Delete)) && !icons.is_empty() {
        for id in icons {
            remove_app(id);
        }
        return;
    }
    let focused = gui::with(|g| g.desk.focused()).flatten();
    let Some(k) = key_in(input) else { return };
    match focused {
        Some(CALC) => {
            if let Some(ck) = nova_desktop::calc::Calculator::key_for(k) {
                let d = gui::with(|g| {
                    g.calc.press(ck);
                    g.render_calc();
                    g.calc.display()
                });
                if let Some(d) = d {
                    kprintln!("calc: display {d}");
                }
            }
            return;
        }
        Some(BROWSER) => {
            let place = |v: &nova_desktop::vexa::Vexa| (String::from(v.address()), v.scroll(), v.tab_count());
            let (req, moved) = gui::with(|g| {
                let before = place(&g.vexa);
                let r = g.vexa.key(k);
                g.render_vexa();
                (r, before != place(&g.vexa))
            })
            .unwrap_or((None, false));
            crate::vexa::request(req);
            if moved {
                log_controls(BROWSER);
            }
            return;
        }
        Some(NOTES) => {
            let req = gui::with(|g| {
                let (w, h) = g.content_size(NOTES);
                g.notes.key(k, w, h)
            })
            .flatten();
            notes_request(req);
            return;
        }
        Some(SETTINGS) => {
            let out = gui::with(|g| {
                let (w, h) = g.content_size(SETTINGS);
                g.settings.key(k, w, h)
            })
            .unwrap_or(SettingsOut::None);
            settings_out(out);
            return;
        }
        Some(FILES) if k == KeyIn::Ctrl('e') => {
            edit_in_notes();
            return;
        }
        Some(FILES) => {}
        _ => return,
    }
    let nav = match input.action {
        Action::Key(Key::Left) if input.alt => Nav::HistBack,
        Action::Key(Key::Right) if input.alt => Nav::HistForward,
        Action::Key(Key::Delete) => Nav::Delete,
        Action::Char('r') | Action::Char('R') if !input.ctrl && !input.alt => Nav::Restore,
        Action::Key(Key::Up) => Nav::Up,
        Action::Key(Key::Down) => Nav::Down,
        Action::Key(Key::Home) => Nav::Home,
        Action::Key(Key::End) => Nav::End,
        Action::Key(Key::PageUp) => Nav::PageUp,
        Action::Key(Key::PageDown) => Nav::PageDown,
        Action::Key(Key::Enter) => Nav::Open,
        Action::Key(Key::Backspace) => Nav::Back,
        _ => return,
    };
    let req = gui::with(|g| {
        let (_, h) = g.content_size(FILES);
        g.files.key(nav, h)
    })
    .flatten();
    fulfil(req);
}

/// The scroll wheel: pages of setup and Settings, the Terminal's history, the selection in Files.
fn wheel(x: i32, y: i32, amount: i8) {
    let used = gui::with(|g| {
        if g.desk.lock_shown().is_some() {
            return true;
        }
        if g.desk.setup_shown() {
            g.desk.setup_wheel(amount as i32);
            return true;
        }
        if matches!(g.desk.hit(x, y), Hit::Content(BROWSER, ..)) {
            if g.vexa.wheel(amount as i32) {
                g.render_vexa();
            }
            return true;
        }
        if !matches!(g.desk.hit(x, y), Hit::Content(SETTINGS, ..)) {
            return false;
        }
        let (w, h) = g.content_size(SETTINGS);
        if g.settings.wheel(amount as i32, w, h) {
            g.render_settings();
        }
        true
    });
    if used == Some(true) {
        return;
    }
    if gui::with(|g| matches!(g.desk.hit(x, y), nova_desktop::Hit::Content(TERMINAL, ..))) == Some(true) {
        gui::scroll_terminal(amount as isize * -3);
        return;
    }
    let over_files = gui::with(|g| matches!(g.desk.hit(x, y), nova_desktop::Hit::Content(FILES, ..))) == Some(true);
    if !over_files {
        return;
    }
    let nav = if amount > 0 { Nav::Down } else { Nav::Up };
    for _ in 0..amount.unsigned_abs().min(10) {
        let req = gui::with(|g| {
            let (_, h) = g.content_size(FILES);
            g.files.key(nav, h)
        })
        .flatten();
        fulfil(req);
    }
}

/// The boot thread's last job: run the desktop. With interrupts the CPU
/// sleeps (`hlt`) between events; without them it polls.
pub fn run(irq_mode: bool) -> ! {
    let mut moved_once = false;
    let mut last_secs = u64::MAX;
    let mut last_blink = 0;
    let mut wakeups: u64 = 0;
    // Wake-ups are counted from here, so the report compares them with the loop's own run time.
    let loop_start = interrupts::ticks();
    let mut idle_reported = false;
    let mut clock_logged = false;
    let mut last_hour = hour();

    // Where the icons are (centre and size), for the tests.
    let icons = gui::with(|g| {
        (0..g.desk.icons().len())
            .map(|i| {
                let r = g.desk.icon_rect(i);
                alloc::format!("{} at ({}, {}) size {}x{}", name(g.desk.icons()[i].id), r.x + r.w / 2, r.y + r.h / 2, r.w, r.h)
            })
            .collect::<Vec<String>>()
    })
    .unwrap_or_default();
    kprintln!("desktop: icons: {}", icons.join(", "));
    enter();
    crate::system::save_boot_log();
    if let Some(l) = gui::with(|g| center(g.desk.launcher())) {
        kprintln!("desktop: ready; launcher at ({}, {})", l.0, l.1);
    }

    crate::safety::heartbeat();
    crate::faults::desktop_hang_if_requested();
    loop {
        crate::safety::heartbeat();
        if !irq_mode {
            ps2::pump();
        }
        while let Some(ev) = ps2::pop() {
            let Some((change, x, y, events)) = gui::mouse(ev) else { continue };
            if change.is_empty() {
                continue;
            }
            if change.moved && !moved_once {
                moved_once = true;
                kprintln!("mouse: first movement, pointer at ({x}, {y})");
            }
            for (bit, label) in [(Buttons::LEFT, "left"), (Buttons::RIGHT, "right"), (Buttons::MIDDLE, "middle")] {
                if change.pressed.0 & bit != 0 {
                    kprintln!("mouse: {label} button down at ({x}, {y})");
                }
                if change.released.0 & bit != 0 {
                    kprintln!("mouse: {label} button up at ({x}, {y})");
                }
            }
            if change.wheel != 0 {
                kprintln!("mouse: wheel {}", change.wheel);
                wheel(x, y, change.wheel);
            }
            let menu = change.pressed.right() && !events.iter().any(|e| matches!(e, Event::Context(..)));
            for e in events {
                handle(e);
            }
            if menu {
                log_popup(gui::with(|g| g.desk.popup_items()).flatten());
            }
        }
        while let Some(k) = ps2::pop_ui_key() {
            ui_key(k);
        }
        let pages = ps2::take_term_scroll();
        if pages != 0 {
            let rows = gui::console_size().map_or(10, |(_, r)| r.saturating_sub(1).max(1));
            gui::scroll_terminal(pages as isize * rows as isize);
        }

        let ticks = interrupts::ticks();
        let secs = ticks / interrupts::TICK_HZ as u64;
        if secs != last_secs {
            last_secs = secs;
            match rtc::now().map(local_time) {
                Some(t) => {
                    if !clock_logged {
                        clock_logged = true;
                        kprintln!("clock: {}-{:02}-{:02} {:02}:{:02}:{:02} (CMOS RTC)", t.year, t.month, t.day, t.hour, t.minute, t.second);
                    }
                    gui::set_clock(&format_clock(&t));
                    let date = format_date(&t);
                    gui::with(|g| g.desk.set_date(&date));
                }
                None => gui::set_clock(&alloc::format!("up {secs}s")),
            }
            // "Auto" turns light in the morning and dark in the evening.
            let h = hour();
            if h != last_hour {
                last_hour = h;
                apply(&crate::system::settings());
            }
            let net = crate::net::connected();
            gui::with(|g| g.desk.set_network(net));
            refresh_system();
            gui::with(|g| g.desk.lock_tick(secs));
            // Lock after the Settings idle time (only with a password, never twice).
            let mins = crate::system::settings().lock_minutes as u64;
            if mins > 0
                && auth::is_set()
                && ps2::idle_ticks() >= mins * 60 * interrupts::TICK_HZ as u64
                && !locked()
            {
                // This also covers a card left open, such as one showing a recovery key.
                show_lock(Mode::Unlock);
                kprintln!("login: locked after {mins} min without input");
            }
        }
        // The text cursor blinks twice a second.
        if ticks / (interrupts::TICK_HZ as u64 / 2) != last_blink {
            last_blink = ticks / (interrupts::TICK_HZ as u64 / 2);
            gui::blink();
        }
        gui::animate(ticks * 1000 / interrupts::TICK_HZ as u64);
        // Proof that the CPU really sleeps: a busy loop would have spun
        // millions of times by now, an idle one wakes about once per tick.
        let looped = (ticks - loop_start) / interrupts::TICK_HZ as u64;
        if irq_mode && looped >= 3 && !idle_reported {
            idle_reported = true;
            kprintln!(
                "idle: up {looped} s, {wakeups} wakeups from hlt, {} stray + {} spurious interrupts",
                interrupts::stray_count(),
                interrupts::spurious_count()
            );
        }
        if irq_mode {
            wakeups += 1;
            // Sleep until the next interrupt, unless something arrived since we looked.
            nova_x86::cli();
            if ps2::has_events() || ps2::has_ui_keys() {
                nova_x86::sti();
            } else {
                nova_x86::sti_hlt();
            }
        } else {
            core::hint::spin_loop();
        }
    }
}
