//! The tools of `nova_sh` as programs: their files, input and output through system calls.

use crate::{close, error_text, getargs, list, open, read, seek, stat, write};
use alloc::string::String;
use alloc::vec::Vec;
use nova_sh::eval::Entry;
use nova_sh::tools::Io;

struct System;

fn drain(fd: u64) -> Result<Vec<u8>, i64> {
    let (mut all, mut buf) = (Vec::new(), alloc::vec![0u8; 16 * 1024]);
    loop {
        match read(fd, &mut buf) {
            0 => return Ok(all),
            n if n < 0 => return Err(n),
            n => all.extend_from_slice(&buf[..n as usize]),
        }
    }
}

fn put(fd: u64, mut data: &[u8]) -> i64 {
    while !data.is_empty() {
        let n = write(fd, &data[..data.len().min(4096)]);
        if n <= 0 {
            return n.min(-1);
        }
        data = &data[n as usize..];
    }
    0
}

impl Io for System {
    fn input(&mut self) -> Vec<u8> {
        drain(0).unwrap_or_default()
    }

    fn out(&mut self, data: &[u8]) {
        put(1, data);
    }

    fn error(&mut self, text: &str) {
        write(2, text.as_bytes());
    }

    fn file(&mut self, path: &str) -> Result<Vec<u8>, String> {
        if stat(path).is_ok_and(|s| s.1) {
            return Err(String::from("is a directory"));
        }
        let fd = open(path, 0);
        if fd < 0 {
            return Err(String::from(error_text(fd)));
        }
        let r = drain(fd as u64);
        close(fd as u64);
        r.map_err(|e| String::from(error_text(e)))
    }

    fn save(&mut self, path: &str, data: &[u8], append: bool) -> Result<(), String> {
        let fd = open(path, crate::O_WRITE | crate::O_CREATE | if append { 0 } else { crate::O_TRUNC });
        if fd < 0 {
            return Err(String::from(error_text(fd)));
        }
        seek(fd as u64, 0, crate::SEEK_END);
        let r = put(fd as u64, data);
        close(fd as u64);
        if r < 0 { Err(String::from(error_text(r))) } else { Ok(()) }
    }

    fn list(&mut self, path: &str) -> Result<Vec<Entry>, String> {
        list(path).map_err(|e| String::from(error_text(e)))
    }

    fn stat(&mut self, path: &str) -> Result<(u64, bool), String> {
        stat(path).map_err(|e| String::from(error_text(e)))
    }
}

/// The program's arguments, quotes taken care of.
pub fn arguments() -> Vec<String> {
    let mut buf = alloc::vec![0u8; 16 * 1024];
    let n = getargs(&mut buf).max(0) as usize;
    nova_sh::split(core::str::from_utf8(&buf[..n]).unwrap_or(""))
}

/// Runs a tool with the program's arguments.
pub fn main(name: &str) -> i64 {
    nova_sh::tools::run(name, &arguments(), &mut System)
}

/// `box NAME ARGUMENTS`.
pub fn any() -> i64 {
    let a = arguments();
    match a.split_first() {
        Some((name, rest)) => nova_sh::tools::run(name, rest, &mut System),
        None => {
            write(2, b"usage: box TOOL [ARGUMENTS]   (help tools lists them)\n");
            2
        }
    }
}
