//! What NovaBoot read from the boot volume for the kernel: pictures and commands the user dropped into
//! `NOVA\\Pictures` and `NOVA\\Commands` on the stick (they appear in `/pictures` and `/commands`), and its
//! report about the monitors.

use crate::{bootdata, files, kprintln};
use alloc::string::String;
use alloc::vec::Vec;
use nova_bootinfo::{BootFile, MAX_BOOT_FILE, MAX_BOOT_FILES};

pub const PICTURES: &str = "/pictures";
pub const COMMANDS: &str = "/commands";

/// Memory NovaBoot filled and the kernel never reuses.
fn kept(addr: u64, len: u64) -> &'static [u8] {
    if addr == 0 || len == 0 {
        return &[];
    }
    // SAFETY: NovaBoot allocated it as a kind the frame allocator leaves alone, and it is in the direct map.
    unsafe { core::slice::from_raw_parts(bootdata::info().phys_to_virt(addr) as *const u8, len as usize) }
}

/// What NovaBoot found out about display cards and monitors.
pub fn display_report() -> Vec<String> {
    let i = bootdata::info();
    String::from_utf8_lossy(kept(i.report_addr, i.report_len.min(64 << 10))).lines().map(String::from).collect()
}

/// Copies the stick's files into the file system. What is there already under the same name is kept.
pub fn unpack() {
    for l in display_report() {
        kprintln!("display: {l}");
    }
    let i = bootdata::info();
    let table = kept(i.files_addr, i.files_len.min(MAX_BOOT_FILES as u64) * size_of::<BootFile>() as u64);
    // SAFETY: NovaBoot wrote whole entries at a page-aligned address; every bit pattern is a valid one.
    let table = unsafe { core::slice::from_raw_parts(table.as_ptr() as *const BootFile, table.len() / size_of::<BootFile>()) };
    let mut vfs = files::VFS.lock();
    for f in table {
        let dir = match f.kind {
            BootFile::PICTURE => PICTURES,
            BootFile::COMMAND => COMMANDS,
            _ => continue,
        };
        let Some(name) = f.name().filter(|_| f.len <= MAX_BOOT_FILE) else { continue };
        let path = alloc::format!("{dir}/{name}");
        if vfs.stat(&path).is_ok() {
            continue;
        }
        match vfs.write_file(&path, kept(f.addr, f.len)) {
            Ok(()) => kprintln!("files: {path} from the boot volume ({} bytes)", f.len),
            Err(e) => {
                kprintln!("files: {path} from the boot volume: {e}");
                let _ = vfs.remove(&path);
            }
        }
    }
}
