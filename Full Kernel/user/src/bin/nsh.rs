//! `nsh`, the Nova shell: an ordinary user program (ring 3, system calls only).
//!
//! The language, the built-in commands and the tools are in `crates/sh`, where they are tested; this file
//! only connects them to the system. It reads command lines from the Terminal (`readline`: the kernel's line
//! editor with history and Tab), starts programs and pipes, and hands anything that is neither its own nor a
//! program to the kernel's system commands (`ctl`): `disks`, `mem`, `open`, `install`, ...

#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use nova_sh::eval::{CONSOLE, Entry, Host, Shell};
use nova_sh::parse::Wrong;

const PROMPT: &str = "nova> ";
const MORE: &str = "  ... ";

struct System;

impl Host for System {
    fn spawn(&mut self, command: &str, stdin: u64, stdout: u64, background: bool) -> i64 {
        nova_user::spawn(command, stdin, stdout, background)
    }
    fn wait(&mut self, pid: u64) -> i64 {
        nova_user::wait(pid)
    }
    fn pipe(&mut self) -> Result<(u64, u64), i64> {
        nova_user::pipe()
    }
    fn open(&mut self, path: &str, flags: u64) -> i64 {
        nova_user::open(path, flags)
    }
    fn close(&mut self, fd: u64) {
        nova_user::close(fd);
    }
    fn to_end(&mut self, fd: u64) {
        nova_user::seek(fd, 0, nova_user::SEEK_END);
    }
    fn read(&mut self, fd: u64, buf: &mut [u8]) -> i64 {
        nova_user::read(fd, buf)
    }
    fn write(&mut self, fd: u64, data: &[u8]) -> i64 {
        nova_user::write(fd, data)
    }
    fn system(&mut self, command: &str, out: u64) -> i64 {
        if out == CONSOLE {
            return nova_user::ctl(command).max(0);
        }
        // What it prints goes to a file or a pipe.
        let (status, text) = nova_user::ctl_text(command);
        let mut data = text.as_bytes();
        while !data.is_empty() {
            let n = nova_user::write(out, &data[..data.len().min(4096)]);
            if n <= 0 {
                break;
            }
            data = &data[n as usize..];
        }
        status
    }
    fn list(&mut self, path: &str) -> Result<Vec<Entry>, i64> {
        nova_user::list(path)
    }
    fn stat(&mut self, path: &str) -> Result<(u64, bool), i64> {
        nova_user::stat(path)
    }
    fn remove(&mut self, path: &str) -> i64 {
        nova_user::unlink(path)
    }
    fn change_dir(&mut self, path: &str) -> i64 {
        nova_user::chdir(path)
    }
    fn dir(&mut self) -> String {
        let mut buf = [0u8; 512];
        String::from(nova_user::getcwd(&mut buf))
    }
    fn interrupted(&mut self) -> bool {
        nova_user::interrupted()
    }
    fn millis(&mut self) -> u64 {
        nova_user::uptime_ms()
    }
    fn error_text(&self, e: i64) -> &'static str {
        nova_user::error_text(e)
    }
}

fn main() -> i64 {
    let mut sh = Shell::new(System);
    sh.start();
    let mut buf = alloc::vec![0u8; 2048];
    // Lines of a command that is not finished yet.
    let mut text = String::new();
    loop {
        let n = nova_user::readline(if text.is_empty() { PROMPT } else { MORE }, &mut buf);
        if n < 0 {
            text.clear(); // Ctrl+C: the command was abandoned
            continue;
        }
        text.push_str(core::str::from_utf8(&buf[..n as usize]).unwrap_or(""));
        match sh.line(&text) {
            Ok(Some(code)) => return code,
            Ok(None) => text.clear(),
            Err(Wrong::Unfinished(_)) => text.push('\n'),
            Err(Wrong::Text(t)) => {
                nova_user::write(2, alloc::format!("nsh: {t}\n").as_bytes());
                text.clear();
            }
        }
    }
}

nova_user::entry!(main);
