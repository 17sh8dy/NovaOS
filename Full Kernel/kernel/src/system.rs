//! `/system`: the folder where Nova keeps what it needs to run (like the
//! Windows folder on a Windows PC), and `/documents`, where Notes saves.
//!
//! ```text
//! /system/README.txt     what lives here
//! /system/settings       Settings app (plain "key = value" text)
//! /system/setup          how far first-run setup got
//! /system/password       the login password's salted hash (auth.rs, guarded)
//! /system/recovery       the recovery key's salted hash (guarded)
//! /system/account        the NovaOS ID (guarded)
//! /system/browsers/      one file per installed browser: its name, holding the program's path
//! /system/logs/boot.log  the log of the latest boot
//! /documents/            your files (Notes saves here by default)
//! /pictures/             your pictures: any of them can be the background
//! /commands/             your own shell commands, one script per file
//! ```
//!
//! Created at boot when missing, and kept: nobody can delete them (`protect`). On a Nova disk it survives a restart; on the
//! RAM root of a `-NoDisks` build it lasts until restart. Nova only writes to a
//! disk that already holds a NovaFS (one the user formatted for Nova).

use crate::log::SpinLock;
use crate::bootfiles::{self, COMMANDS, PICTURES};
use crate::{files, kprintln};
use alloc::string::String;
use alloc::vec::Vec;
use nova_desktop::settings::Settings;
use nova_desktop::setup::Progress;
use nova_fs::NodeKind;

pub const SETTINGS: &str = "/system/settings";
pub const SETUP: &str = "/system/setup";
pub const BROWSERS: &str = "/system/browsers";
pub const BOOT_LOG: &str = "/system/logs/boot.log";

const README: &str = "\
Nova OS system folder
=====================

Nova keeps the files it needs to run here (like the Windows folder on a PC).

  settings        everything you chose in Settings or first-run setup;
                  plain text, safe to edit, wrong values are ignored
  setup           how far first-run setup got (Settings > About opens it)
  password        the login password as a salted PBKDF2-SHA-256 hash
                  (the password itself is never stored); set or change it
                  in Settings or with the 'passwd' command
  recovery        the recovery key, as the same kind of hash
  account         your NovaOS ID: a name for this account, not a password
  browsers/       a web browser made for Nova puts a file here, named after
                  itself and holding the path of its program

password, recovery and account cannot be opened from the Terminal or by
programs. The disk is not encrypted: whoever holds it can read your files.

  logs/boot.log   everything the kernel printed during the latest boot

None of this can be deleted, nor can the folders below; what you put into
those folders can.

Your own files go in /documents (Notes saves there by default). Pictures in
/pictures can be the background (Settings, Personalization). Files in
/commands are commands of your own for the Terminal (type 'help custom').
";

static CURRENT: SpinLock<Option<Settings>> = SpinLock::new(None);
static PROGRESS: SpinLock<Option<Progress>> = SpinLock::new(None);

/// What must never disappear, whoever asks: Nova's own folder with everything in it, and the folders the
/// apps use (not what people put into them). Again after `format` made a new file system.
pub fn protect(vfs: &mut nova_fs::vfs::Vfs) {
    vfs.keep("/system", true);
    vfs.keep_not_inside(BROWSERS);
    for dir in ["/documents", PICTURES, COMMANDS, nova_fs::trash::DIR, "/bin"] {
        vfs.keep(dir, false);
    }
}

/// Makes sure the folders exist and loads the settings (after the file systems are mounted).
pub fn init() {
    protect(&mut files::VFS.lock());
    make_folders();
    bootfiles::unpack();
    let (loaded, setup) = {
        let mut vfs = files::VFS.lock();
        (vfs.read_file(SETTINGS).ok(), vfs.read_file(SETUP).ok())
    };
    // `tools\build.ps1 -SkipSetup`: for a kernel without a disk, which cannot remember that setup was done.
    let baked = option_env!("NOVA_SKIP_SETUP").is_some_and(|v| v == "1");
    let progress = match setup {
        Some(bytes) => Progress::parse(&String::from_utf8_lossy(&bytes)),
        None => Progress { done: baked, ..Progress::default() },
    };
    PROGRESS.with(|p| *p = Some(progress));
    let s = match loaded {
        Some(bytes) => Settings::parse(&String::from_utf8_lossy(&bytes)),
        None => {
            // A picture called "background" on the stick is the background without asking.
            let picture = files::VFS.lock().readdir(PICTURES).ok().and_then(|l| {
                l.into_iter().map(|e| e.name).find(|n| nova_image::is_picture(n) && n.rsplit_once('.').is_some_and(|(stem, _)| stem.eq_ignore_ascii_case("background")))
            });
            let s = Settings { picture: picture.map_or_else(String::new, |n| alloc::format!("{PICTURES}/{n}")), ..Settings::default() };
            let _ = files::VFS.lock().write_file(SETTINGS, s.to_text().as_bytes());
            s
        }
    };
    kprintln!(
        "system: /system ready; settings: lock after {} min, {}, wallpaper {}",
        s.lock_minutes,
        nova_desktop::settings::offset_text(s.utc_offset_min),
        s.paper().name
    );
    CURRENT.with(|c| *c = Some(s));
}

/// The folders Nova expects, and the text that explains them.
fn make_folders() {
    let mut vfs = files::VFS.lock();
    for dir in ["/system", "/system/logs", BROWSERS, "/documents", PICTURES, COMMANDS] {
        if vfs.stat(dir).is_err() {
            let _ = vfs.mkdir(dir);
        }
    }
    if vfs.read_file("/system/README.txt").ok().as_deref() != Some(README.as_bytes()) {
        let _ = vfs.write_file("/system/README.txt", README.as_bytes());
    }
}

/// Writes settings and setup progress to a file system that was just made.
pub fn carry_over() {
    make_folders();
    let _ = save(settings());
    save_progress(progress());
}

pub fn settings() -> Settings {
    CURRENT.with(|c| c.clone()).unwrap_or_default()
}

pub fn progress() -> Progress {
    PROGRESS.with(|p| *p).unwrap_or_default()
}

/// Remembers how far first-run setup got.
pub fn save_progress(p: Progress) {
    PROGRESS.with(|c| *c = Some(p));
    let r = files::VFS.lock().write_file(SETUP, p.to_text().as_bytes());
    if let Err(e) = r.and_then(|()| files::sync()) {
        kprintln!("setup: could not save {SETUP}: {e}");
    }
}

/// The browsers installed right now: (name, program). Only entries whose program really exists count.
pub fn browsers() -> Vec<(String, String)> {
    let mut vfs = files::VFS.lock();
    let Ok(entries) = vfs.readdir(BROWSERS) else { return Vec::new() };
    let mut found = Vec::new();
    for e in entries.into_iter().filter(|e| e.kind == NodeKind::File && e.name.chars().count() <= 24) {
        let Ok(bytes) = vfs.read_file(&alloc::format!("{BROWSERS}/{}", e.name)) else { continue };
        let path = String::from(String::from_utf8_lossy(&bytes).trim());
        if path.starts_with('/') && vfs.stat(&path).is_ok_and(|s| s.kind == NodeKind::File && s.size > 0) {
            found.push((e.name, path));
        }
    }
    found
}

/// Stores new settings in memory and in `/system/settings`. Returns where they went.
pub fn save(s: Settings) -> Result<&'static str, String> {
    let text = s.to_text();
    CURRENT.with(|c| *c = Some(s));
    let r = files::VFS.lock().write_file(SETTINGS, text.as_bytes());
    match r {
        Ok(()) => {
            let _ = files::sync();
            Ok(stored_where())
        }
        Err(e) => Err(alloc::format!("{e}")),
    }
}

/// Where settings live, in words, for the Settings window.
pub fn stored_where() -> &'static str {
    if files::root_disk().is_some() { "On the Nova disk, in /system/settings" } else { "In memory: gone after a restart" }
}

/// Writes the boot log so far to `/system/logs/boot.log`.
pub fn save_boot_log() {
    let mut text = String::new();
    crate::log::recent(|l| {
        text.push_str(l);
        text.push('\n');
    });
    let r = files::VFS.lock().write_file(BOOT_LOG, text.as_bytes());
    match r {
        Ok(()) => kprintln!("system: boot log saved to {BOOT_LOG} ({} bytes)", text.len()),
        Err(e) => kprintln!("system: could not save {BOOT_LOG}: {e}"),
    }
}
