//! The Nova user-space runtime: system calls, `print!`, a panic handler and
//! the program entry point. Programs are `no_std` binaries that talk to the
//! kernel only through `syscall`.
//!
//! System call ABI: number in `rax`; arguments in `rdi, rsi, rdx, r10, r8, r9`;
//! result in `rax` (negative = error). `rcx` and `r11` are clobbered.

#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::arch::asm;
use core::fmt;
use nova_sh::eval::Entry;

mod heap;
pub mod tool;

pub mod nr {
    pub const EXIT: u64 = 0;
    pub const WRITE: u64 = 1;
    pub const READ: u64 = 2;
    pub const GETPID: u64 = 3;
    pub const YIELD: u64 = 4;
    pub const SLEEP_MS: u64 = 5;
    pub const UPTIME_MS: u64 = 6;
    pub const SBRK: u64 = 7;
    pub const OPEN: u64 = 8;
    pub const CLOSE: u64 = 9;
    pub const SEEK: u64 = 10;
    pub const READDIR: u64 = 11;
    pub const STAT: u64 = 12;
    pub const MKDIR: u64 = 13;
    pub const UNLINK: u64 = 14;
    pub const GETARGS: u64 = 15;
    pub const SPAWN: u64 = 16;
    pub const WAIT: u64 = 17;
    pub const PIPE: u64 = 18;
    pub const CHDIR: u64 = 19;
    pub const GETCWD: u64 = 20;
    pub const READLINE: u64 = 21;
    pub const CTL: u64 = 22;
    pub const CTL_TEXT: u64 = 23;
    pub const INTERRUPTED: u64 = 24;
}

/// `open` flags.
pub const O_WRITE: u64 = 1;
pub const O_CREATE: u64 = 2;
pub const O_TRUNC: u64 = 4;

/// `seek` origins.
pub const SEEK_SET: u64 = 0;
pub const SEEK_CUR: u64 = 1;
pub const SEEK_END: u64 = 2;

/// Error numbers returned (negated) by the kernel.
pub mod errno {
    pub const ENOENT: i64 = 2;
    pub const EINTR: i64 = 4;
    pub const ECHILD: i64 = 10;
    pub const ENOTDIR: i64 = 20;
    pub const EACCES: i64 = 13;
    pub const EEXIST: i64 = 17;
    pub const EISDIR: i64 = 21;
    pub const ENOSPC: i64 = 28;
    pub const ENOTEMPTY: i64 = 39;
    pub const EPIPE: i64 = 32;
    pub const EFAULT: i64 = 14;
    pub const EINVAL: i64 = 22;
    pub const ENOMEM: i64 = 12;
    pub const ENOSYS: i64 = 38;
}

/// Raw system call with up to three arguments.
///
/// # Safety
/// The kernel validates every pointer, but some calls (like `exit`) never return.
#[inline]
pub unsafe fn syscall3(nr: u64, a: u64, b: u64, c: u64) -> i64 {
    let ret: i64;
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") nr as i64 => ret,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    ret
}

/// Raw system call with four arguments (the fourth goes in `r10`).
///
/// # Safety
/// As [`syscall3`].
#[inline]
pub unsafe fn syscall4(nr: u64, a: u64, b: u64, c: u64, d: u64) -> i64 {
    let ret: i64;
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") nr as i64 => ret,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            in("r10") d,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    ret
}

/// Raw system call with five arguments (`r10`, `r8` for the fourth and fifth).
///
/// # Safety
/// As [`syscall3`].
#[inline]
pub unsafe fn syscall5(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64) -> i64 {
    let ret: i64;
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") nr as i64 => ret,
            in("rdi") a,
            in("rsi") b,
            in("rdx") c,
            in("r10") d,
            in("r8") e,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    ret
}

/// Standard input/output given to [`spawn`]: the console.
pub const CONSOLE: u64 = u64::MAX;

/// Starts `command` ("PROGRAM ARGS...") as a child with the given standard
/// input and output descriptors ([`CONSOLE`] for the console). `background`:
/// don't wait for it (the kernel reports how it ends). Returns the pid, or
/// -ENOENT if there is no such program.
pub fn spawn(command: &str, stdin: u64, stdout: u64, background: bool) -> i64 {
    // SAFETY: the kernel checks the pointer and length.
    unsafe { syscall5(nr::SPAWN, command.as_ptr() as u64, command.len() as u64, stdin, stdout, background as u64) }
}

/// Waits for a child started with [`spawn`] to end; returns its exit code.
pub fn wait(pid: u64) -> i64 {
    // SAFETY: one integer argument.
    unsafe { syscall3(nr::WAIT, pid, 0, 0) }
}

/// A new pipe: (read end, write end).
pub fn pipe() -> Result<(u64, u64), i64> {
    let mut rec = [0u64; 2];
    // SAFETY: the kernel checks the pointer.
    let r = unsafe { syscall3(nr::PIPE, rec.as_mut_ptr() as u64, 0, 0) };
    if r < 0 { Err(r) } else { Ok((rec[0], rec[1])) }
}

pub fn chdir(path: &str) -> i64 {
    // SAFETY: the kernel checks the pointer and length.
    unsafe { syscall3(nr::CHDIR, path.as_ptr() as u64, path.len() as u64, 0) }
}

/// The working directory, using `buf` as storage.
pub fn getcwd(buf: &mut [u8]) -> &str {
    // SAFETY: the kernel checks the pointer and length.
    let n = unsafe { syscall3(nr::GETCWD, buf.as_mut_ptr() as u64, buf.len() as u64, 0) };
    core::str::from_utf8(&buf[..n.max(0) as usize]).unwrap_or("/")
}

/// Shows `prompt` and reads an edited command line (with history) from the
/// Terminal. Returns its length, or -EINTR if Ctrl+C cancelled it.
pub fn readline(prompt: &str, buf: &mut [u8]) -> i64 {
    // SAFETY: the kernel checks both buffers.
    unsafe { syscall4(nr::READLINE, prompt.as_ptr() as u64, prompt.len() as u64, buf.as_mut_ptr() as u64, buf.len() as u64) }
}

/// Asks the kernel to run one of its system commands (`disks`, `mem`, `ps`, ...): 0, 1 if it failed, 127 if
/// there is none of that name.
pub fn ctl(command: &str) -> i64 {
    // SAFETY: the kernel checks the pointer and length.
    unsafe { syscall3(nr::CTL, command.as_ptr() as u64, command.len() as u64, 0) }
}

/// Like [`ctl`], but what the command prints is returned instead of shown (64 KiB at most).
pub fn ctl_text(command: &str) -> (i64, String) {
    let mut buf = alloc::vec![0u8; 64 * 1024];
    // SAFETY: the kernel checks both buffers.
    let r = unsafe { syscall4(nr::CTL_TEXT, command.as_ptr() as u64, command.len() as u64, buf.as_mut_ptr() as u64, buf.len() as u64) };
    if r < 0 {
        return (1, String::new());
    }
    // The length, and the status above it.
    buf.truncate(r as usize & 0xFFFF_FFFF);
    (r >> 32, String::from_utf8_lossy(&buf).into_owned())
}

/// Was Ctrl+C pressed in the Terminal since this was last asked? (What was typed before it is forgotten.)
pub fn interrupted() -> bool {
    // SAFETY: no arguments.
    unsafe { syscall3(nr::INTERRUPTED, 0, 0, 0) == 1 }
}

/// What is in a folder.
pub fn list(path: &str) -> Result<Vec<Entry>, i64> {
    let mut buf = alloc::vec![0u8; 64 * 1024];
    let n = readdir(path, &mut buf);
    if n < 0 {
        return Err(n);
    }
    let entry = |l: &str| match l.split_once(' ')? {
        ("d", name) => Some(Entry { name: String::from(name), dir: true, size: 0 }),
        ("f", rest) => rest.rsplit_once(' ').map(|(name, size)| Entry { name: String::from(name), dir: false, size: size.parse().unwrap_or(0) }),
        _ => None,
    };
    Ok(core::str::from_utf8(&buf[..n as usize]).unwrap_or("").lines().filter_map(entry).collect())
}

/// Opens a file; returns a descriptor (>= 3) or -errno.
pub fn open(path: &str, flags: u64) -> i64 {
    // SAFETY: the kernel checks the pointer and length.
    unsafe { syscall3(nr::OPEN, path.as_ptr() as u64, path.len() as u64, flags) }
}

pub fn close(fd: u64) -> i64 {
    // SAFETY: one integer argument.
    unsafe { syscall3(nr::CLOSE, fd, 0, 0) }
}

/// Moves a file's read/write position; returns the new position or -errno.
pub fn seek(fd: u64, offset: i64, whence: u64) -> i64 {
    // SAFETY: integer arguments only.
    unsafe { syscall3(nr::SEEK, fd, offset as u64, whence) }
}

/// Lists a directory as text lines (`d NAME` / `f NAME SIZE`) into `buf`.
pub fn readdir(path: &str, buf: &mut [u8]) -> i64 {
    // SAFETY: the kernel checks both buffers.
    unsafe { syscall4(nr::READDIR, path.as_ptr() as u64, path.len() as u64, buf.as_mut_ptr() as u64, buf.len() as u64) }
}

/// (size in bytes, is a directory) of a path, or -errno.
pub fn stat(path: &str) -> Result<(u64, bool), i64> {
    let mut rec = [0u8; 16];
    // SAFETY: the kernel checks the pointers.
    let r = unsafe { syscall3(nr::STAT, path.as_ptr() as u64, path.len() as u64, rec.as_mut_ptr() as u64) };
    if r < 0 {
        return Err(r);
    }
    Ok((u64::from_le_bytes(rec[..8].try_into().unwrap()), u64::from_le_bytes(rec[8..].try_into().unwrap()) == 1))
}

pub fn mkdir(path: &str) -> i64 {
    // SAFETY: the kernel checks the pointer and length.
    unsafe { syscall3(nr::MKDIR, path.as_ptr() as u64, path.len() as u64, 0) }
}

/// Removes a file or an empty directory.
pub fn unlink(path: &str) -> i64 {
    // SAFETY: the kernel checks the pointer and length.
    unsafe { syscall3(nr::UNLINK, path.as_ptr() as u64, path.len() as u64, 0) }
}

/// Copies the command-line arguments into `buf`; returns how many bytes.
pub fn getargs(buf: &mut [u8]) -> i64 {
    // SAFETY: the kernel checks the pointer and length.
    unsafe { syscall3(nr::GETARGS, buf.as_mut_ptr() as u64, buf.len() as u64, 0) }
}

/// The program's arguments as text (empty if none), using `buf` as storage.
pub fn args(buf: &mut [u8; 256]) -> &str {
    let n = getargs(buf).max(0) as usize;
    core::str::from_utf8(&buf[..n]).unwrap_or("").trim()
}

/// Ends the program.
pub fn exit(code: i64) -> ! {
    // SAFETY: exit takes one integer.
    unsafe { syscall3(nr::EXIT, code as u64, 0, 0) };
    loop {
        core::hint::spin_loop();
    }
}

/// Writes bytes to the console (fd 1 or 2). Returns the count written or -errno.
pub fn write(fd: u64, data: &[u8]) -> i64 {
    // SAFETY: the kernel checks the pointer and length.
    unsafe { syscall3(nr::WRITE, fd, data.as_ptr() as u64, data.len() as u64) }
}

/// Reads one line from the keyboard (fd 0) into `buf`, including the newline.
/// Blocks until Enter is pressed. Returns the count read or -errno.
pub fn read(fd: u64, buf: &mut [u8]) -> i64 {
    // SAFETY: the kernel checks the pointer and length.
    unsafe { syscall3(nr::READ, fd, buf.as_mut_ptr() as u64, buf.len() as u64) }
}

pub fn getpid() -> u64 {
    // SAFETY: no arguments.
    unsafe { syscall3(nr::GETPID, 0, 0, 0) as u64 }
}

pub fn yield_now() {
    // SAFETY: no arguments.
    unsafe { syscall3(nr::YIELD, 0, 0, 0) };
}

pub fn sleep_ms(ms: u64) {
    // SAFETY: one integer argument.
    unsafe { syscall3(nr::SLEEP_MS, ms, 0, 0) };
}

/// Milliseconds since the kernel booted.
pub fn uptime_ms() -> u64 {
    // SAFETY: no arguments.
    unsafe { syscall3(nr::UPTIME_MS, 0, 0, 0) as u64 }
}

/// Grows the program's heap by `bytes` (zero-filled) and returns the old
/// break (the start of the new memory), or a negative errno.
pub fn sbrk(bytes: u64) -> i64 {
    // SAFETY: one integer argument.
    unsafe { syscall3(nr::SBRK, bytes, 0, 0) }
}

/// A formatter that collects a whole `print!` and sends it in one `write`,
/// so concurrent programs' lines don't interleave mid-line.
struct Buffered {
    buf: [u8; 256],
    len: usize,
}

impl Buffered {
    fn flush(&mut self) {
        if self.len > 0 {
            write(1, &self.buf[..self.len]);
            self.len = 0;
        }
    }
}

impl fmt::Write for Buffered {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for &b in s.as_bytes() {
            if self.len == self.buf.len() {
                self.flush();
            }
            self.buf[self.len] = b;
            self.len += 1;
        }
        Ok(())
    }
}

#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    let mut b = Buffered { buf: [0; 256], len: 0 };
    let _ = fmt::write(&mut b, args);
    b.flush();
}

#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => { $crate::_print(format_args!($($arg)*)) };
}

#[macro_export]
macro_rules! println {
    () => { $crate::_print(format_args!("\n")) };
    ($($arg:tt)*) => { $crate::_print(format_args!("{}\n", format_args!($($arg)*))) };
}

/// Defines the program entry point: `entry!(main)` where `fn main() -> i64`
/// returns the exit code.
#[macro_export]
macro_rules! entry {
    ($main:path) => {
        #[unsafe(no_mangle)]
        #[unsafe(link_section = ".text._start")]
        pub extern "C" fn _start() -> ! {
            let code: i64 = $main();
            $crate::exit(code)
        }
    };
}

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    _print(format_args!("panic: {info}\n"));
    exit(101)
}

/// What a system call's error number means, for messages to people.
pub fn error_text(e: i64) -> &'static str {
    match -e {
        errno::ENOENT => "no such file or directory",
        errno::EACCES => "permission denied",
        errno::ENOTDIR => "not a directory",
        errno::EISDIR => "is a directory",
        errno::EEXIST => "already exists",
        errno::ENOTEMPTY => "directory not empty",
        errno::ENOSPC => "no space left",
        errno::EINVAL => "invalid argument",
        errno::ENOMEM => "out of memory",
        errno::EPIPE => "broken pipe",
        _ => "error",
    }
}
