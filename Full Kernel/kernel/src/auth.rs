//! The account: the login password, the recovery key and the NovaOS ID.
//!
//! **Password.** Where it comes from, first match wins:
//! 1. `/system/password` on the root file system (set in first-run setup, in Settings or with `passwd`; on a
//!    NovaFS disk it survives a restart, on the RAM root of a `-NoDisks` build it lasts until restart);
//! 2. the build: `tools\build.ps1 -Password` asks for one and bakes only its salted PBKDF2 record into the
//!    kernel (`NOVA_PASSWORD`), so a USB-stick kernel can be locked without any disk;
//! 3. none: the desktop opens without a login.
//!
//! **Recovery key.** 120 random bits, shown once. `/system/recovery` holds only its salted PBKDF2 record. The
//! right key allows choosing a new password; it does not show or restore the old one.
//!
//! **NovaOS ID.** A random UUID in `/system/account`, made once and never changed. It is a name, not a secret:
//! nothing here accepts it instead of the password or the key.
//!
//! What is stored is only ever a record (`crates/auth`), and nothing typed or generated is logged. The three
//! files are guarded (`Vfs::guard`): the shell, programs, Files and Notes get "permission denied". That stops
//! casual reading and replacing, **not** somebody who takes the disk to another PC: there is no encryption.
//!
//! A password file that is there but unreadable keeps the desktop **locked** (only the recovery key opens it):
//! damaging the file must not be a way in. Each file is therefore written twice, copy first, so losing power
//! while saving leaves one good version.

use crate::log::SpinLock;
use crate::{entropy, files, kprintln};
use alloc::string::String;
use nova_auth::account::{KEY_BYTES, NovaId, normalize_key, recovery_key, wipe};
use nova_auth::{DEFAULT_ITERATIONS, Record, SALT_LEN};
use nova_fs::FsError;
use nova_fs::vfs::Vfs;

pub const PATH: &str = "/system/password";
pub const RECOVERY: &str = "/system/recovery";
pub const ACCOUNT: &str = "/system/account";
/// The second copy of each file ends in this.
const COPY: &str = "~";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    Build,
    File,
}

#[derive(Clone)]
enum Login {
    None,
    Set(Record, Source),
    /// There is a password file, but it cannot be read: nothing matches.
    Damaged,
}

struct Account {
    login: Login,
    recovery: Option<Record>,
    id: Option<NovaId>,
}

static STATE: SpinLock<Account> = SpinLock::new(Account { login: Login::None, recovery: None, id: None });

/// Protects the account's files in a file system (again after `format` made a new one).
pub fn guard(vfs: &mut Vfs) {
    for p in [PATH, RECOVERY, ACCOUNT] {
        vfs.guard(p);
        vfs.guard(&alloc::format!("{p}{COPY}"));
    }
}

/// Reads a file or its copy. `Ok(None)`: neither exists. `Err`: something is there, but not usable.
fn load<T>(path: &str, parse: impl Fn(&str) -> Option<T>) -> Result<Option<T>, ()> {
    let mut seen = false;
    let mut vfs = files::VFS.lock();
    for p in [String::from(path), alloc::format!("{path}{COPY}")] {
        match vfs.trusted(|v| v.read_file(&p)) {
            Ok(bytes) => {
                if let Some(v) = core::str::from_utf8(&bytes).ok().and_then(&parse) {
                    return Ok(Some(v));
                }
                seen = true;
            }
            Err(FsError::NotFound) => {}
            Err(_) => seen = true,
        }
    }
    if seen { Err(()) } else { Ok(None) }
}

fn store(path: &str, text: &str) -> Result<(), FsError> {
    let r = files::VFS.lock().trusted(|v| {
        let _ = v.mkdir("/system");
        v.write_file(&alloc::format!("{path}{COPY}"), text.as_bytes())?;
        v.sync_all()?;
        v.write_file(path, text.as_bytes())
    });
    r.and_then(|()| files::sync())
}

fn erase(path: &str) -> Result<(), FsError> {
    let r = files::VFS.lock().trusted(|v| {
        for p in [String::from(path), alloc::format!("{path}{COPY}")] {
            match v.remove(&p) {
                Ok(()) | Err(FsError::NotFound) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    });
    r.and_then(|()| files::sync())
}

fn built_in() -> Option<Record> {
    option_env!("NOVA_PASSWORD").and_then(Record::parse)
}

fn new_record(secret: &str) -> Record {
    Record::new(secret, entropy::bytes::<SALT_LEN>(), DEFAULT_ITERATIONS)
}

/// Loads the account (after the file systems are mounted) and makes the ID if there is none yet.
pub fn init() {
    guard(&mut files::VFS.lock());
    let login = match load(PATH, Record::parse) {
        Ok(Some(r)) => Login::Set(r, Source::File),
        Ok(None) => built_in().map_or(Login::None, |r| Login::Set(r, Source::Build)),
        Err(()) => match built_in() {
            Some(r) => {
                kprintln!("login: {PATH} is damaged; the built-in password applies");
                Login::Set(r, Source::Build)
            }
            None => Login::Damaged,
        },
    };
    let recovery = load(RECOVERY, Record::parse).unwrap_or_else(|()| {
        kprintln!("login: {RECOVERY} is damaged; no recovery key works until a new one is made");
        None
    });
    match &login {
        Login::Set(r, s) => kprintln!("login: a password is set ({}, {} iterations)", if *s == Source::File { PATH } else { "built in" }, r.iterations),
        Login::None => kprintln!("login: no password set (the desktop opens without one)"),
        Login::Damaged => kprintln!("login: {PATH} is damaged; staying locked (a recovery key opens it)"),
    }
    let id = match load(ACCOUNT, |t| t.lines().find_map(|l| l.strip_prefix("id = ")).and_then(NovaId::parse)) {
        Ok(Some(id)) => Some(id),
        Ok(None) => {
            let id = NovaId::from_random(entropy::bytes());
            let r = store(ACCOUNT, &account_text(&id));
            kprintln!("account: new NovaOS ID made{}{}", if entropy::from_cpu() { "" } else { " (no RDRAND on this CPU: from timing)" }, if r.is_err() { ", not saved" } else { "" });
            Some(id)
        }
        Err(()) => {
            // Never replaced by a new one: the ID is supposed to stay the same.
            kprintln!("account: {ACCOUNT} is damaged; the NovaOS ID is unknown");
            None
        }
    };
    STATE.with(|s| *s = Account { login, recovery, id });
}

fn account_text(id: &NovaId) -> String {
    alloc::format!("# This Nova account. The ID never changes; it is a name, not a password.\nid = {id}\n")
}

/// Is a password needed? (True as well when its file is damaged.)
pub fn is_set() -> bool {
    STATE.with(|s| !matches!(s.login, Login::None))
}

/// Can a recovery key open this account?
pub fn can_recover() -> bool {
    STATE.with(|s| s.recovery.is_some())
}

/// The NovaOS ID, in words if it is not known.
pub fn id_text() -> String {
    STATE.with(|s| s.id.as_ref().map(|i| alloc::format!("{i}"))).unwrap_or_else(|| String::from("Unknown (file damaged)"))
}

/// Is this the password? (The work happens outside the lock.) What was typed is wiped.
pub fn verify(mut password: String) -> bool {
    let ok = match STATE.with(|s| s.login.clone()) {
        Login::Set(record, _) => record.verify(&password),
        Login::None => true,
        Login::Damaged => false,
    };
    wipe(&mut password);
    ok
}

/// Is this the recovery key?
pub fn verify_key(mut key: String) -> bool {
    let record = STATE.with(|s| s.recovery.clone());
    let normal = normalize_key(&key);
    wipe(&mut key);
    let Some(mut k) = normal else { return false };
    let ok = record.is_some_and(|r| r.verify(&k));
    wipe(&mut k);
    ok
}

/// Sets a new password and stores its record. Returns what to tell the user.
pub fn set(mut password: String) -> Result<&'static str, String> {
    let record = new_record(&password);
    wipe(&mut password);
    let first = !is_set();
    let written = store(PATH, &(record.to_line() + "\n"));
    if let Err(e) = written {
        // Memory and disk must not disagree: the old state stays.
        kprintln!("login: could not save {PATH}: {e}; nothing was changed");
        return Err(String::from("Could not be saved. Nothing was changed"));
    }
    STATE.with(|s| s.login = Login::Set(record, Source::File));
    if first {
        // A recovery key from before has nothing to do with this password.
        forget_key();
    }
    let lasting = files::root_disk().is_some();
    kprintln!("login: new password saved to {PATH}{}", if lasting { "" } else { " (RAM: until restart)" });
    Ok(if lasting { "Password saved" } else { "Saved until restart (no Nova disk)" })
}

fn forget_key() {
    let had = STATE.with(|s| s.recovery.take().is_some());
    if erase(RECOVERY).is_err() && had {
        kprintln!("login: could not remove {RECOVERY}");
    }
}

/// A fresh recovery key to show the user. It counts only once [`keep_key`] stored its record.
pub fn new_key() -> String {
    let mut raw = entropy::bytes::<KEY_BYTES>();
    let key = recovery_key(&raw);
    raw.fill(0);
    core::hint::black_box(&raw);
    kprintln!("login: a recovery key was made and is being shown{}", if entropy::from_cpu() { "" } else { " (no RDRAND on this CPU: from timing)" });
    key
}

/// The user has the key: store its record (the previous key stops working).
pub fn keep_key(mut key: String) -> Result<&'static str, &'static str> {
    let normal = normalize_key(&key);
    wipe(&mut key);
    let Some(mut k) = normal else { return Err("The key could not be saved") };
    let record = new_record(&k);
    wipe(&mut k);
    match store(RECOVERY, &(record.to_line() + "\n")) {
        Ok(()) => {
            STATE.with(|s| s.recovery = Some(record));
            kprintln!("login: recovery key saved (only its hash, {RECOVERY})");
            Ok("Password and recovery key are set")
        }
        Err(e) => {
            kprintln!("login: could not save {RECOVERY}: {e}");
            Err("The recovery key could not be saved")
        }
    }
}

/// Takes the password (and its recovery key) away. The caller has checked the password.
pub fn remove() -> Result<&'static str, String> {
    if let Err(e) = erase(PATH) {
        kprintln!("login: could not remove {PATH}: {e}");
        return Err(String::from("Could not be removed"));
    }
    forget_key();
    let built = built_in();
    let back = built.is_some();
    STATE.with(|s| s.login = built.map_or(Login::None, |r| Login::Set(r, Source::Build)));
    kprintln!("login: password removed{}", if back { "; the built-in one applies again" } else { "" });
    Ok(if back { "Removed. The built-in password applies" } else { "Password removed" })
}

/// Writes the account to a file system that was just made, so `format` does not lose the password.
pub fn carry_over() {
    let (login, recovery, id) = STATE.with(|s| (s.login.clone(), s.recovery.clone(), s.id.as_ref().map(account_text)));
    let mut ok = true;
    if let Login::Set(r, Source::File) = login {
        ok &= store(PATH, &(r.to_line() + "\n")).is_ok();
    }
    if let Some(r) = recovery {
        ok &= store(RECOVERY, &(r.to_line() + "\n")).is_ok();
    }
    if let Some(text) = id {
        ok &= store(ACCOUNT, &text).is_ok();
    }
    kprintln!("account: {}", if ok { "carried over to the new file system" } else { "could not be written to the new file system" });
}
