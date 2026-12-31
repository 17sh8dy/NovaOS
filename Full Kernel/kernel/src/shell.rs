//! The Terminal's plumbing and the kernel's system commands.
//!
//! Since stage 10b the shell people type into is `nsh`, a *user program*
//! (`user/src/bin/nsh.rs`): [`terminal`] starts it (and starts it again if it
//! exits). It reads command lines through [`read_command_line`] (the line
//! editor, with history) and asks for the system commands below (`disks`,
//! `format`, `mem`, `ps`, ...) with the `ctl` system call, which lands in
//! [`execute`]. If `nsh` cannot be started, [`run`] is the old shell loop
//! running in the kernel, so the machine stays usable.
//!
//! It sleeps (`sched::park`) while there is nothing to read; the keyboard
//! interrupt wakes it. Every console line is also mirrored to the serial log
//! as `con: ...`, which is how the automated tests see what the screen shows.

use crate::gui::{self, COLOR_ACCENT, COLOR_DIM, COLOR_ERROR, COLOR_TEXT};
use crate::files::{self, VFS};
use crate::kmutex::KMutex;
use crate::log::SpinLock;
use crate::{cpu, heap, interrupts, pmm, process, programs, ps2, sched};
use alloc::string::String;
use core::sync::atomic::{AtomicBool, Ordering};
use nova_console::{Edit, EditKey, LineEditor};
use nova_fs::NodeKind;
use nova_kbd::{Action, Input, Key};

const PROMPT: &str = "nova> ";

/// The working directory relative paths are resolved against.
static CWD: SpinLock<String> = SpinLock::new(String::new());

/// The current directory: the calling process's, or (for the kernel shell)
/// its own. New processes inherit it.
pub fn cwd() -> String {
    if let Some(p) = sched::current_process() {
        return p.cwd();
    }
    let c = CWD.with(|c| c.clone());
    if c.is_empty() { String::from("/") } else { c }
}

fn set_cwd(dir: String) {
    match sched::current_process() {
        Some(p) => p.set_cwd(&dir),
        None => CWD.with(|c| *c = dir),
    }
}

fn abs(arg: &str) -> String {
    files::absolute(&cwd(), arg)
}

fn fs_err(what: &str, e: nova_fs::FsError) {
    errln(&alloc::format!("{what}: {e}"));
}

const MAX_CAT: usize = 64 * 1024;

/// Prints text on the console and mirrors it to the serial log.
pub fn out(text: &str, color: u8) {
    gui::console_write(text, color);
    for line in text.lines() {
        crate::kprintln!("con: {line}");
    }
}

/// A status line from the kernel (a process starting, ending, or being killed).
pub fn announce(text: &str, error: bool) {
    out(text, if error { COLOR_ERROR } else { COLOR_DIM });
    gui::console_write("\n", COLOR_TEXT);
}

fn outln(text: &str) {
    // A command whose output goes into a file or another program prints nothing here.
    let kept = with_running(|r| {
        r.text.as_mut().is_some_and(|t| {
            t.push_str(text);
            t.push('\n');
            true
        })
    });
    if kept == Some(true) {
        return;
    }
    out(text, COLOR_TEXT);
    gui::console_write("\n", COLOR_TEXT);
}

fn errln(text: &str) {
    with_running(|r| r.status = 1);
    out(text, COLOR_ERROR);
    gui::console_write("\n", COLOR_TEXT);
}

/// The end of a command that asked another part of the kernel.
fn report(r: Result<String, String>) {
    match r {
        Ok(t) if t.is_empty() => {}
        Ok(t) => outln(&t),
        Err(e) => errln(&e),
    }
}

/// Maps typed input onto the line editor's keys. `None` = not for the editor.
fn edit_key(input: Input) -> Option<EditKey> {
    Some(match input.action {
        Action::Char(c) if input.ctrl => match c {
            'c' => EditKey::Cancel,
            'u' => EditKey::KillLine,
            'w' => EditKey::KillWord,
            'a' => EditKey::Home,
            'e' => EditKey::End,
            _ => return None,
        },
        Action::Char(c) => EditKey::Char(c),
        Action::Key(Key::Enter) => EditKey::Enter,
        Action::Key(Key::Backspace) => EditKey::Backspace,
        Action::Key(Key::Delete) => EditKey::Delete,
        Action::Key(Key::Left) => EditKey::Left,
        Action::Key(Key::Right) => EditKey::Right,
        Action::Key(Key::Home) => EditKey::Home,
        Action::Key(Key::End) => EditKey::End,
        Action::Key(Key::Up) => EditKey::Up,
        Action::Key(Key::Down) => EditKey::Down,
        Action::Key(_) => return None,
    })
}

/// Repaints the line being edited: from the prompt's end to the end of the row. Of a line that is longer, the
/// part around the cursor is shown.
fn redraw_line(start: (usize, usize), text: &str, cursor: usize, max: usize) {
    let skip = cursor.saturating_sub(max);
    let (text, cursor): (String, usize) = (text.chars().skip(skip).take(max).collect(), cursor - skip);
    gui::with_console(|g| {
        g.set_cursor(start.0, start.1);
        g.write_str(&text);
        g.clear_to_end_of_row();
        g.set_cursor(start.0 + cursor.min(max), start.1);
    });
}

/// Reads one line for a user program (the `read` system call): the same
/// line editor, no prompt (the program prints its own). The calling thread
/// becomes the one the keyboard wakes.
pub fn read_line_for_user() -> Option<String> {
    let mut editor = LineEditor::new();
    let line = read_line(&mut editor, None);
    crate::kprintln!("con: (input) {}", line.as_deref().unwrap_or("^C"));
    line
}

/// The command-line editor; its history lasts as long as the machine runs.
static COMMAND_EDITOR: KMutex<Option<LineEditor>> = KMutex::new(None);

/// Reads a command line after `prompt`, with editing and history (the
/// `readline` system call, used by the shell). None = Ctrl+C.
pub fn read_command_line(prompt: &str) -> Option<String> {
    let mut ed = COMMAND_EDITOR.lock();
    let editor = ed.get_or_insert_with(LineEditor::new);
    read_line(editor, Some(prompt))
}

/// Is the shell waiting for a command (no program is running in the foreground)?
static AT_PROMPT: AtomicBool = AtomicBool::new(false);

/// The Terminal is about to be opened: start with a clear screen, unless a program is still running in it.
pub fn fresh_screen() {
    if AT_PROMPT.load(Ordering::SeqCst) {
        // Ctrl+U: forget a half-typed line. Ctrl+L: clear the screen.
        for c in ['u', 'l'] {
            ps2::type_to_shell(Input { action: Action::Char(c), shift: false, ctrl: true, alt: false });
        }
    }
}

/// Reads one line, editing in place. Returns None on Ctrl+C.
fn read_line(editor: &mut LineEditor, prompt: Option<&str>) -> Option<String> {
    AT_PROMPT.store(prompt.is_some(), Ordering::SeqCst);
    let line = edit_line(editor, prompt);
    AT_PROMPT.store(false, Ordering::SeqCst);
    line
}

fn edit_line(editor: &mut LineEditor, prompt: Option<&str>) -> Option<String> {
    ps2::set_key_waiter(sched::current_id());
    if let Some(p) = prompt {
        gui::console_write(p, COLOR_ACCENT);
    }
    let mut start = gui::with_console(|g| g.cursor()).unwrap_or((0, 0));
    let cols = gui::console_size().map_or(80, |s| s.0);
    let max = cols.saturating_sub(start.0 + 1);
    loop {
        while let Some(input) = ps2::pop_key() {
            if prompt.is_some() && matches!(input.action, Action::Key(Key::Tab)) && editor.cursor() == editor.text().chars().count() {
                let (more, choices) = complete(&editor.text());
                for c in more.chars() {
                    editor.handle(EditKey::Char(c));
                }
                if more.is_empty() && choices.len() > 1 {
                    // Nothing to add: show what it could be, and the line again below.
                    out(&alloc::format!("\n{}\n", choices.join("  ")), COLOR_DIM);
                    gui::console_write(prompt.unwrap_or(""), COLOR_ACCENT);
                    start = gui::with_console(|g| g.cursor()).unwrap_or((0, 0));
                }
                redraw_line(start, &editor.text(), editor.cursor(), max);
                continue;
            }
            let Some(key) = edit_key(input) else {
                if input.ctrl && matches!(input.action, Action::Char('l')) {
                    gui::with_console(|g| g.clear());
                    if let Some(p) = prompt {
                        gui::console_write(p, COLOR_ACCENT);
                    }
                    start = gui::with_console(|g| g.cursor()).unwrap_or((0, 0));
                    redraw_line(start, &editor.text(), editor.cursor(), max);
                }
                continue;
            };
            if matches!(key, EditKey::Char(_)) && editor.text().chars().count() >= MAX_LINE {
                continue;
            }
            match editor.handle(key) {
                Edit::Changed => redraw_line(start, &editor.text(), editor.cursor(), max),
                Edit::Submitted(line) => {
                    // Leave the finished line on screen (the editor is already empty again).
                    redraw_line(start, &line, line.chars().count(), max);
                    gui::console_write("\n", COLOR_TEXT);
                    if let Some(p) = prompt {
                        crate::kprintln!("con: {p}{line}");
                    }
                    return Some(line);
                }
                Edit::Cancelled => {
                    out("^C\n", COLOR_DIM);
                    return None;
                }
                Edit::Nothing => {}
            }
        }
        sched::park();
    }
}

/// The longest line that can be typed.
const MAX_LINE: usize = 1000;

/// What Tab adds to the line, and what the last word could become.
fn complete(line: &str) -> (String, alloc::vec::Vec<String>) {
    let at = line.char_indices().rev().find(|(i, c)| matches!(c, ' ' | '|' | ';' | '&' | '<' | '>') && !line[..*i].ends_with('\\')).map_or(0, |(i, _)| i + 1);
    let (before, word) = (line[..at].trim_end(), line[at..].replace("\\ ", " "));
    let mut found: alloc::vec::Vec<(String, bool)> = alloc::vec::Vec::new();
    let is_command = (before.is_empty() || before.ends_with(['|', ';', '&'])) && !word.contains('/');
    let start = if is_command {
        let names = commands().map(|(n, _)| n).chain(nova_sh::eval::BUILTINS).chain(nova_sh::tools::NAMES).chain(programs::list().map(|(n, _)| n).filter(|n| *n != "box"));
        found.extend(names.map(|n| (String::from(n), false)));
        found.extend(VFS.lock().readdir(crate::bootfiles::COMMANDS).unwrap_or_default().into_iter().map(|e| (String::from(e.name.split('.').next().unwrap_or("")), false)));
        word.as_str()
    } else {
        let (dir, start) = word.rsplit_once('/').map_or((".", word.as_str()), |(d, s)| (if d.is_empty() { "/" } else { d }, s));
        found.extend(VFS.lock().readdir(&abs(dir)).unwrap_or_default().into_iter().map(|e| (e.name, e.kind == NodeKind::Dir)));
        start
    };
    found.retain(|(n, _)| n.starts_with(start) && (!start.is_empty() || !n.starts_with('.')));
    found.sort();
    found.dedup();
    let Some((name, dir)) = found.first().cloned() else { return (String::new(), alloc::vec::Vec::new()) };
    // What all of them have in common.
    let same = found.iter().fold(name.chars().count(), |n, (f, _)| name.chars().zip(f.chars()).take(n).take_while(|(a, b)| a == b).count());
    let mut more = name.chars().take(same).collect::<String>().split_off(start.len()).replace(' ', "\\ ");
    if found.len() == 1 {
        more.push(if dir { '/' } else { ' ' });
    }
    (more, found.into_iter().map(|(n, d)| if d { n + "/" } else { n }).collect())
}

fn mib(bytes: u64) -> u64 {
    bytes >> 20
}

/// The system's own commands, one to a line: name, what it takes, two blanks, what it does.
const HELP: &str = "\
Files (paths may be relative; quote names with blanks):
  write FILE TEXT      put TEXT into a file
  touch FILE...        make empty files
  mkdir DIR...         make folders
  cp SRC... DST        copy files or folders
  mv SRC... DST        move or rename them
  del PATH...          move them to the Recycle Bin
  rm [-r] PATH...      delete at once (-r: folders with what is in them)
  trash [empty]        what is in the Recycle Bin; empty deletes it for good
  stat PATH            size and kind
  edit NAME|FILE       open a file, or a command of your own, in Notes
Desktop:
  open THING           an app, a folder, a file, a picture or a web address
  close APP            close a window; apps lists them
  apps                 the apps
  background FILE|none     your own picture behind everything
  setting [NAME [VALUE]]   every setting, one, or change it: setting accent Violet
  notify TEXT          a message in the corner
  screens              the monitors, and what the firmware said about them
  lock                 lock the screen (asks for a password first if none is set)
  passwd               set or change the password (on the lock-screen card)
  account              your NovaOS ID, and whether a password and recovery key are set
  setup                first-run setup again (also in Settings, About)
System:
  sysinfo              this computer at a glance
  date                 date and time
  uptime               time since the start
  mem                  memory: physical frames and the kernel heap
  cpus                 the CPUs
  threads              scheduler statistics
  ps                   running programs
  progs                the built-in programs
  sleep MS             wait
  history              what you typed before
  clear                clear the screen
  version              the version
  usb                  USB keyboards, mice and more
  disks                the disks found (SATA, NVMe)
  mounts               mounted file systems and their space
  format DISK erase    create a NovaFS on a disk (DESTROYS the disk)
  install              copy the built-in programs to /bin on the disk
  fscheck              check the disk's file system
  sync                 write everything to the disk
  reboot               restart the machine
  halt                 stop everything
  panic                crash the kernel on purpose (shows the panic screen)
Network:
  ip                   the network card and address
  dhcp                 ask for an address again
  ping HOST            is it there?
  dns NAME             look a name up
  http ADDRESS         fetch a page as text
  https ADDRESS        the same, encrypted, certificate checked
  nicreset             restart the network card (Realtek), then run dhcp
  selftest             check the network step by step
Keys: Tab completes, Up/Down browse history, Left/Right/Home/End/Delete edit,
      Ctrl+U kill line, Ctrl+W kill word, Ctrl+C cancel, Ctrl+L clear.";

/// (name, line of [`HELP`]) of every system command.
fn commands() -> impl Iterator<Item = (&'static str, &'static str)> {
    HELP.lines().filter(|l| l.starts_with("  ") && !l.starts_with("   ")).filter_map(|l| Some((l.split_whitespace().next()?, l.trim())))
}

/// A command being run: which thread runs it, whether something went wrong, and what it printed if that is
/// not to be shown.
struct Running {
    thread: usize,
    status: i64,
    text: Option<String>,
}

static RUNNING: SpinLock<alloc::vec::Vec<Running>> = SpinLock::new(alloc::vec::Vec::new());

/// What this thread's command has to do with `f`.
fn with_running<R>(f: impl FnOnce(&mut Running) -> R) -> Option<R> {
    let me = sched::current_id();
    RUNNING.with(|r| r.iter_mut().rev().find(|r| r.thread == me).map(f))
}

/// Runs a system command: 0, 1 if it failed, 127 if there is none of that name.
pub fn execute(line: &str) -> i64 {
    run_command(line, None).0
}

/// The same, but what it prints comes back instead of being shown (errors are still shown).
pub fn execute_quietly(line: &str) -> (i64, String) {
    run_command(line, Some(String::new()))
}

fn run_command(line: &str, text: Option<String>) -> (i64, String) {
    let thread = sched::current_id();
    RUNNING.with(|r| r.push(Running { thread, status: 0, text }));
    command(line);
    let done = RUNNING.with(|r| r.iter().rposition(|r| r.thread == thread).map(|i| r.swap_remove(i)));
    done.map_or((1, String::new()), |r| (r.status, r.text.unwrap_or_default()))
}

/// "1 file", "2 files".
fn plural(n: usize, what: &str) -> String {
    alloc::format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// Runs `f` on every path; shows what goes wrong.
fn each(args: &[String], usage: &str, mut f: impl FnMut(&str) -> Result<(), String>) {
    if args.is_empty() {
        errln(usage);
    }
    for a in args {
        if let Err(e) = f(&abs(a)) {
            errln(&alloc::format!("{a}: {e}"));
        }
    }
}

fn plain(r: nova_fs::Result<()>) -> Result<(), String> {
    r.map_err(|e| alloc::format!("{e}"))
}

fn command(line: &str) {
    let mut parts = line.trim().splitn(2, ' ');
    let cmd = parts.next().unwrap_or("");
    let rest = parts.next().unwrap_or("").trim();
    let args = nova_sh::split(rest);
    let first = args.first().map_or("", |a| a.as_str());
    match cmd {
        "" => {}
        "help" | "?" if first.is_empty() => outln(HELP),
        "help" | "?" => match commands().find(|(n, _)| *n == first) {
            Some((_, l)) => outln(l),
            None => errln(&alloc::format!("no help about '{first}' (try 'help')")),
        },
        "clear" | "cls" => {
            gui::with_console(|g| g.clear());
        }
        "echo" => outln(rest),
        "uptime" => {
            let ticks = interrupts::ticks();
            let hz = interrupts::TICK_HZ as u64;
            outln(&alloc::format!("up {}.{:02} s ({} ticks)", ticks / hz, ticks % hz, ticks));
        }
        "mem" => match pmm::stats() {
            Some(s) => {
                let (heap_total, heap_free) = heap::stats();
                outln(&alloc::format!(
                    "physical: {} MiB free of {} MiB tracked ({} frames free)",
                    mib(s.free_bytes()),
                    mib(s.tracked_frames as u64 * 4096),
                    s.free_frames
                ));
                outln(&alloc::format!("heap:     {} KiB mapped, {} KiB free", heap_total / 1024, heap_free / 1024));
            }
            None => errln("memory manager not ready"),
        },
        "cpus" => {
            outln(&alloc::format!("{} CPU(s) online", cpu::online_count()));
            for id in 0..cpu::MAX_CPUS {
                if let Some(c) = cpu::cpu(id).filter(|c| c.online.load(core::sync::atomic::Ordering::SeqCst)) {
                    outln(&alloc::format!("  cpu {id}: APIC id {}", c.apic_id.load(core::sync::atomic::Ordering::SeqCst)));
                }
            }
            outln(&alloc::format!("this shell runs on cpu {}", cpu::this_cpu().id));
        }
        "threads" => {
            let s = sched::stats();
            outln(&alloc::format!(
                "{} threads, {} context switches, {} stacks ({} pooled)",
                s.threads,
                s.switches,
                s.stacks_created,
                s.stacks_pooled
            ));
        }
        "sleep" => match rest.parse::<u64>() {
            Ok(ms) if ms <= 60_000 => {
                sched::sleep_ms(ms);
                outln(&alloc::format!("slept {ms} ms"));
            }
            _ => errln("usage: sleep MILLISECONDS (at most 60000)"),
        },
        "progs" => {
            for (name, size) in programs::list() {
                outln(&alloc::format!("  {name:<10} {size} bytes"));
            }
        }
        "run" => {
            let (spec, args) = rest.split_once(' ').map_or((rest, ""), |(a, b)| (a, b.trim()));
            match process::spawn(spec, args) {
                Ok((_, handle)) => handle.join_sleeping(),
                Err(e) => errln(&e),
            }
        }
        // `spawn a b c` starts several programs at once, in the background.
        "spawn" => {
            for name in rest.split_whitespace() {
                match process::spawn(name, "") {
                    Ok((pid, _)) => outln(&alloc::format!("[process {pid} ({name}) started in the background]")),
                    Err(e) => errln(&e),
                }
            }
        }
        "ps" => {
            let list = process::list();
            if list.is_empty() {
                outln("no user processes running");
            }
            for (pid, name) in list {
                outln(&alloc::format!("  pid {pid:<4} {name}"));
            }
        }
        "pwd" => outln(&cwd()),
        "cd" => {
            let target = abs(if first.is_empty() { "/" } else { first });
            match VFS.lock().stat(&target) {
                Ok(s) if s.kind == NodeKind::Dir => {
                    let norm = nova_fs::path::components(&target).map(|c| nova_fs::path::join(&c)).unwrap_or(target);
                    set_cwd(norm);
                }
                Ok(_) => fs_err(rest, nova_fs::FsError::NotDir),
                Err(e) => fs_err(rest, e),
            }
        }
        "ls" => {
            let path = abs(if first.is_empty() { "." } else { first });
            let mut vfs = VFS.lock();
            match vfs.readdir(&path) {
                Ok(entries) => {
                    for e in entries {
                        if e.kind == NodeKind::Dir {
                            outln(&alloc::format!("  {:>9}  {}/", "<dir>", e.name));
                        } else {
                            let size = vfs.stat(&alloc::format!("{}/{}", path.trim_end_matches('/'), e.name)).map_or(0, |s| s.size);
                            outln(&alloc::format!("  {size:>9}  {}", e.name));
                        }
                    }
                }
                Err(nova_fs::FsError::NotDir) => outln(&path),
                Err(e) => fs_err(rest, e),
            }
        }
        "cat" => match VFS.lock().read_file(&abs(first)) {
            Ok(data) => {
                let shown = &data[..data.len().min(MAX_CAT)];
                outln(String::from_utf8_lossy(shown).trim_end_matches('\n'));
                if data.len() > MAX_CAT {
                    outln("... (truncated)");
                }
            }
            Err(e) => fs_err(rest, e),
        },
        "write" => match rest.split_once(' ') {
            Some((path, text)) => {
                let mut data = text.as_bytes().to_vec();
                data.push(b'\n');
                match VFS.lock().write_file(&abs(path), &data) {
                    Ok(()) => outln(&alloc::format!("wrote {} bytes to {path}", data.len())),
                    Err(e) => fs_err(path, e),
                }
            }
            None => errln("usage: write FILE TEXT"),
        },
        "mkdir" => each(&args, "usage: mkdir DIR...", |p| plain(VFS.lock().mkdir(p))),
        "touch" => each(&args, "usage: touch FILE...", |p| {
            let mut vfs = VFS.lock();
            if vfs.stat(p).is_ok() { Ok(()) } else { plain(vfs.write_file(p, b"")) }
        }),
        "rm" => {
            let whole = first == "-r";
            each(&args[whole as usize..], "usage: rm [-r] PATH...", |p| {
                let mut vfs = VFS.lock();
                if whole && !vfs.holds_guarded(p) { nova_fs::trash::remove_tree(&mut vfs, p) } else { plain(vfs.remove(p)) }
            });
            crate::desktop::files_changed();
        }
        "del" => {
            each(&args, "usage: del PATH...", |p| nova_fs::trash::trash(&mut VFS.lock(), p).map(|_| ()));
            crate::desktop::files_changed();
        }
        "trash" if first == "empty" => {
            match nova_fs::trash::empty(&mut VFS.lock()) {
                Ok(n) => outln(&alloc::format!("deleted {} for good", plural(n, "item"))),
                Err(e) => errln(&alloc::format!("trash: {e}")),
            }
            crate::desktop::files_changed();
        }
        "trash" => {
            let list = nova_fs::trash::list(&mut VFS.lock());
            if list.is_empty() {
                outln("the Recycle Bin is empty");
            }
            for i in list {
                outln(&alloc::format!("  {:<20} from {}", i.name, i.origin));
            }
        }
        "stat" => match VFS.lock().stat(&abs(first)) {
            Ok(s) => outln(&alloc::format!("{first}: {} bytes ({})", s.size, if s.kind == NodeKind::Dir { "directory" } else { "file" })),
            Err(e) => fs_err(first, e),
        },
        "cp" | "mv" => match args.split_last() {
            Some((dst, src)) if !src.is_empty() => {
                let to = abs(dst);
                for a in src {
                    let mut vfs = VFS.lock();
                    let from = abs(a);
                    let size = vfs.stat(&from).ok().filter(|s| s.kind == NodeKind::File).map(|s| s.size);
                    let several = src.len() > 1 && !vfs.stat(&to).is_ok_and(|s| s.kind == NodeKind::Dir);
                    let r = if several {
                        Err(alloc::format!("{dst} is not a folder"))
                    } else if cmd == "cp" {
                        nova_fs::trash::copy(&mut vfs, &from, &to)
                    } else {
                        nova_fs::trash::rename(&mut vfs, &from, &to)
                    };
                    match (r, size) {
                        (Ok(_), Some(n)) if cmd == "cp" => outln(&alloc::format!("copied {n} bytes")),
                        (Ok(p), _) => outln(&alloc::format!("{} is now {p}", if cmd == "cp" { "the copy" } else { a })),
                        (Err(e), _) => errln(&alloc::format!("{a}: {e}")),
                    }
                }
                crate::desktop::files_changed();
            }
            _ => errln(&alloc::format!("usage: {cmd} SRC... DST")),
        },
        "mounts" | "df" => {
            for m in VFS.lock().mounts() {
                match m.stats {
                    Some(s) => outln(&alloc::format!(
                        "  {:<8} {:<7} {} KiB free of {} KiB",
                        m.path,
                        m.fs_name,
                        s.free_bytes / 1024,
                        s.total_bytes / 1024
                    )),
                    None => outln(&alloc::format!("  {:<8} {}", m.path, m.fs_name)),
                }
            }
        }
        "disks" => {
            let list = files::disks();
            if list.is_empty() {
                outln("no disks found");
            }
            for (i, model, bytes, bus) in list {
                let root = if files::root_disk() == Some(i) { "  (holds /)" } else { "" };
                outln(&alloc::format!("  disk {i}: {model}, {} MiB, {bus}{root}", bytes >> 20));
            }
        }
        "format" => {
            let mut it = rest.split_whitespace();
            match (it.next().and_then(|d| d.parse::<usize>().ok()), it.next()) {
                (Some(disk), Some("erase")) => {
                    let me = sched::current_process().map(|p| p.pid);
                    if process::list().iter().any(|(pid, _)| Some(*pid) != me) {
                        errln("stop the running processes first");
                    } else {
                        match files::format_disk(disk) {
                            Ok(()) => outln(&alloc::format!("formatted disk {disk} with NovaFS; it is now mounted at /")),
                            Err(e) => fs_err("format", e),
                        }
                    }
                }
                _ => errln("usage: format DISK erase   (see 'disks'; this DESTROYS everything on that disk)"),
            }
        }
        "install" => {
            let mut vfs = VFS.lock();
            let _ = vfs.mkdir("/bin");
            let mut n = 0;
            for (name, _) in programs::list() {
                let image = programs::find(name).unwrap_or(&[]);
                match vfs.write_file(&alloc::format!("/bin/{name}"), image) {
                    Ok(()) => n += 1,
                    Err(e) => fs_err(name, e),
                }
            }
            outln(&alloc::format!("installed {n} programs in /bin"));
        }
        "sync" => match files::sync() {
            Ok(()) => outln("synced"),
            Err(e) => fs_err("sync", e),
        },
        "fscheck" => match files::root_disk() {
            None => errln("the root file system is not on a disk"),
            Some(disk) => {
                let _ = files::sync();
                match files::fsck_disk(disk) {
                    Ok(problems) if problems.is_empty() => outln("file system is clean"),
                    Ok(problems) => {
                        errln(&alloc::format!("{} problem(s) found:", problems.len()));
                        for p in problems.iter().take(20) {
                            errln(&alloc::format!("  {p}"));
                        }
                    }
                    Err(e) => fs_err("fscheck", e),
                }
            }
        },
        "version" => outln(&alloc::format!("Nova kernel {} (x86_64, {} CPUs)", env!("CARGO_PKG_VERSION"), cpu::online_count())),
        "panic" => panic!("the 'panic' shell command was run"),
        "ip" | "net" | "ifconfig" | "nicreset" | "selftest" | "dhcp" | "dns" | "nslookup" | "ping" | "http" | "https" => {
            crate::net::command(cmd, rest, &mut |t, err| if err { errln(t) } else { outln(t) });
        }
        "usb" => {
            let lines = crate::xhci::describe();
            if lines.is_empty() {
                outln("no USB controller found");
            }
            for l in lines {
                outln(&l);
            }
        }
        "open" | "edit" | "close" | "background" | "setting" if first.is_empty() && cmd != "setting" => errln(&alloc::format!("usage: {}", commands().find(|(n, _)| *n == cmd).map_or(cmd, |(_, l)| l))),
        "open" => report(crate::desktop::open_thing(first, &abs(first))),
        "edit" => {
            // One's own command by its name, or any file.
            let own = alloc::format!("{}/{first}", crate::bootfiles::COMMANDS);
            let here = abs(first);
            let is_command = nova_sh::tools::is_command_name(first) && VFS.lock().stat(&here).is_err();
            let path = if is_command { own } else { here };
            let missing = VFS.lock().stat(&path).is_err();
            let made = if missing { plain(VFS.lock().write_file(&path, b"")) } else { Ok(()) };
            report(made.and_then(|()| crate::desktop::edit_file(&path)));
        }
        "close" => report(crate::desktop::close_thing(first)),
        "apps" => {
            for a in crate::desktop::app_names() {
                outln(&alloc::format!("  {a}"));
            }
        }
        "background" => {
            let path = if first == "none" { String::new() } else { abs(first) };
            if !path.is_empty() && let Err(e) = VFS.lock().stat(&path) {
                fs_err(first, e);
            } else if !path.is_empty() && !nova_image::is_picture(&path) {
                errln(&alloc::format!("{first}: not a PNG, JPEG or BMP picture"));
            } else {
                crate::desktop::set_background(&path);
            }
        }
        "setting" => match rest.split_once(' ') {
            Some((k, v)) => report(crate::desktop::change_setting(k, nova_sh::split(v).join(" ").as_str()).map(|()| String::new())),
            None => {
                let text = crate::system::settings().to_text();
                let mut any = false;
                for l in text.lines().filter(|l| l.contains(" = ") && !l.starts_with('#') && (rest.is_empty() || l.split_once(" = ").is_some_and(|(k, _)| k == rest))) {
                    any = true;
                    outln(l);
                }
                if !any {
                    errln(&alloc::format!("there is no setting called '{rest}' (setting alone lists them)"));
                }
            }
        },
        "notify" if rest.is_empty() => errln("usage: notify TEXT"),
        "notify" => crate::desktop::notify_from_shell(rest),
        "screens" => {
            for l in crate::desktop::screens() {
                outln(&l);
            }
        }
        "sysinfo" => {
            for (a, b) in crate::desktop::system_lines() {
                outln(&if a.is_empty() { b } else { alloc::format!("  {a:<12} {b}") });
            }
        }
        "date" => outln(&crate::desktop::date_text()),
        "history" => {
            let list: alloc::vec::Vec<String> = COMMAND_EDITOR.lock().as_ref().map_or_else(Default::default, |e| e.history().to_vec());
            for (i, l) in list.iter().enumerate() {
                outln(&alloc::format!("{:>4}  {l}", i + 1));
            }
        }
        "lock" => {
            outln(if crate::auth::is_set() { "locking the screen" } else { "no password yet: choose one on the card" });
            crate::desktop::lock_now();
        }
        "passwd" => {
            outln("type it on the card (the characters are never shown)");
            crate::desktop::password_card();
        }
        "account" => {
            let yes = |b: bool| if b { "set" } else { "not set" };
            outln(&alloc::format!("NovaOS ID     {}", crate::auth::id_text()));
            outln(&alloc::format!("password      {}", yes(crate::auth::is_set())));
            outln(&alloc::format!("recovery key  {}", yes(crate::auth::can_recover())));
        }
        "setup" => crate::desktop::open_setup(),
        "reboot" => {
            files::shutdown();
            outln("restarting...");
            ps2::reset_cpu();
            errln("the keyboard controller did not reset the machine; trying the chipset");
            crate::safety::reset_machine();
        }
        "halt" => {
            files::shutdown();
            outln("halted.");
            crate::smp::halt_other_cpus();
            nova_x86::halt_forever();
        }
        other => {
            errln(&alloc::format!("unknown command '{other}' (try 'help')"));
            with_running(|r| r.status = 127);
        }
    }
}

/// The Terminal's thread: runs the shell (`nsh`, a user program) and starts
/// it again if it ends. Falls back to the kernel's own shell if it can't.
pub fn terminal() {
    let mut restarts = 0;
    loop {
        match process::spawn_with("nsh", "", None, None, true) {
            Ok((proc, handle)) => {
                crate::kprintln!("shell: ready (nsh, a user program, is process {})", proc.pid);
                handle.join_sleeping();
                let code = process::exit_code(&proc);
                restarts += 1;
                if restarts > 20 {
                    announce("[the shell keeps ending; switching to the kernel's built-in shell]", true);
                    break;
                }
                announce(&alloc::format!("[the shell ended (code {code}); starting a new one]"), code != 0);
            }
            Err(e) => {
                crate::kprintln!("shell: could not start nsh ({e}); using the kernel's built-in shell");
                break;
            }
        }
    }
    run();
}

/// The kernel's built-in shell loop (the fallback when `nsh` can't run).
pub fn run() {
    ps2::set_key_waiter(sched::current_id());
    gui::with_console(|g| g.clear());
    out("Nova kernel shell (fallback). Type 'help'.\n", COLOR_DIM);
    crate::kprintln!("shell: ready (the kernel's built-in shell)");
    let mut editor = LineEditor::new();
    loop {
        if let Some(line) = read_line(&mut editor, Some(PROMPT)) {
            execute(&line);
        }
    }
}
