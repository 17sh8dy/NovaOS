//! The Recycle Bin: `/trash` holds what Files (and the desktop) "deleted", with a small index that
//! remembers where each item came from so it can be put back.
//!
//! Moving between mounts is a copy, so an item is copied into the bin first and only then removed
//! from where it was; if anything fails half way, the original is still there.

use crate::path::components;
use crate::vfs::Vfs;
use crate::{FsError, NodeKind};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// The bin's folder.
pub const DIR: &str = "/trash";
/// The index file inside it: one `name<TAB>original path` line per item.
pub const INDEX: &str = ".index";
/// Largest single file that goes to the bin (bigger ones are not copied into RAM).
pub const MAX_FILE: u64 = 32 << 20;

fn err(e: FsError) -> String {
    format!("{e}")
}

fn index_path() -> String {
    format!("{DIR}/{INDEX}")
}

fn read_index(v: &mut Vfs) -> Vec<(String, String)> {
    let Ok(data) = v.read_file(&index_path()) else { return Vec::new() };
    String::from_utf8_lossy(&data)
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(n, p)| (String::from(n), String::from(p)))
        .collect()
}

fn write_index(v: &mut Vfs, items: &[(String, String)]) -> Result<(), String> {
    if items.is_empty() {
        return match v.remove(&index_path()) {
            Ok(()) | Err(FsError::NotFound) => Ok(()),
            Err(e) => Err(err(e)),
        };
    }
    let text: String = items.iter().map(|(n, p)| format!("{n}\t{p}\n")).collect();
    v.write_file(&index_path(), text.as_bytes()).map_err(err)
}

fn ensure_dir(v: &mut Vfs, path: &str) -> Result<(), String> {
    match v.mkdir(path) {
        Ok(()) | Err(FsError::Exists) => Ok(()),
        Err(e) => Err(err(e)),
    }
}

/// `mkdir -p`.
fn make_parents(v: &mut Vfs, path: &str) -> Result<(), String> {
    let comps = components(path).map_err(err)?;
    let mut cur = String::new();
    for c in &comps[..comps.len().saturating_sub(1)] {
        cur.push('/');
        cur.push_str(c);
        ensure_dir(v, &cur)?;
    }
    Ok(())
}

fn child(dir: &str, name: &str) -> String {
    if dir == "/" { format!("/{name}") } else { format!("{dir}/{name}") }
}

/// Copies a file or a whole folder; no single file may be larger than `max`.
fn copy_tree(v: &mut Vfs, src: &str, dst: &str, max: u64) -> Result<(), String> {
    let st = v.stat(src).map_err(err)?;
    if st.kind == NodeKind::Dir {
        v.mkdir(dst).map_err(err)?;
        for e in v.readdir(src).map_err(err)? {
            copy_tree(v, &child(src, &e.name), &child(dst, &e.name), max)?;
        }
        Ok(())
    } else {
        if st.size > max {
            return Err(format!("{src} is too big for that ({} MiB)", st.size >> 20));
        }
        let data = v.read_file(src).map_err(err)?;
        v.write_file(dst, &data).map_err(err)
    }
}

/// Where something goes when it is copied to `dst`: into it, if that is a folder. Checks that it can.
fn target(v: &mut Vfs, src: &str, dst: &str) -> Result<(String, String), String> {
    let (from, mut to) = (components(src).map_err(err)?, components(dst).map_err(err)?);
    let Some(name) = from.last() else { return Err(String::from("not the whole file system")) };
    v.stat(src).map_err(err)?;
    if v.stat(dst).is_ok_and(|s| s.kind == NodeKind::Dir) {
        to.push(name.clone());
    }
    if to.starts_with(&from) {
        return Err(String::from("source and target are the same"));
    }
    let (from, to) = (format!("/{}", from.join("/")), format!("/{}", to.join("/")));
    if v.stat(&to).is_ok_and(|s| s.kind == NodeKind::Dir) {
        return Err(format!("{to} already exists"));
    }
    Ok((from, to))
}

/// The largest file [`copy`] and [`rename`] take.
const MAX_COPY: u64 = 128 << 20;

/// Copies a file or a whole folder to `dst` (into it, if that is a folder). Returns where it is.
pub fn copy(v: &mut Vfs, src: &str, dst: &str) -> Result<String, String> {
    let (from, to) = target(v, src, dst)?;
    copy_tree(v, &from, &to, MAX_COPY)?;
    Ok(to)
}

/// Moves (or renames) a file or a whole folder. The original goes only after the copy is complete.
pub fn rename(v: &mut Vfs, src: &str, dst: &str) -> Result<String, String> {
    let (from, to) = target(v, src, dst)?;
    if is_mount_or_holds_one(v, &from) || v.holds_guarded(&from) || v.holds_kept(&from) {
        return Err(String::from("Nova needs this to run, so it cannot be moved"));
    }
    let there = v.stat(&to).is_ok();
    if let Err(e) = copy_tree(v, &from, &to, MAX_COPY) {
        if !there {
            let _ = remove_tree(v, &to);
        }
        return Err(e);
    }
    remove_tree(v, &from)?;
    Ok(to)
}

/// Deletes a file or a whole folder.
pub fn remove_tree(v: &mut Vfs, path: &str) -> Result<(), String> {
    // Checked before anything inside goes. (The bin's own folder is kept, its items are not.)
    if v.holds_kept(path) || v.holds_guarded(path) {
        return Err(String::from("Nova needs this to run, so it cannot be deleted"));
    }
    if v.stat(path).map_err(err)?.kind == NodeKind::Dir {
        for e in v.readdir(path).map_err(err)? {
            remove_tree(v, &child(path, &e.name))?;
        }
    }
    v.remove(path).map_err(err)
}

fn is_mount_or_holds_one(v: &mut Vfs, path: &str) -> bool {
    let prefix = format!("{path}/");
    v.mounts().iter().any(|m| m.path == path || m.path.starts_with(&prefix))
}

/// Something in the bin, and where it was.
pub struct Item {
    pub name: String,
    pub origin: String,
}

pub fn list(v: &mut Vfs) -> Vec<Item> {
    read_index(v).into_iter().map(|(name, origin)| Item { name, origin }).collect()
}

/// Moves `path` into the bin. Returns the name it has there.
pub fn trash(v: &mut Vfs, path: &str) -> Result<String, String> {
    let comps = components(path).map_err(err)?;
    let Some(base) = comps.last().cloned() else { return Err(String::from("the root folder cannot be deleted")) };
    let full = format!("/{}", comps.join("/"));
    if full == DIR || full.starts_with(&format!("{DIR}/")) {
        return Err(String::from("that is already in the bin"));
    }
    if is_mount_or_holds_one(v, &full) {
        return Err(String::from("a mounted drive or folder cannot be deleted"));
    }
    if v.holds_guarded(&full) || v.holds_kept(&full) {
        return Err(String::from("Nova needs this to run, so it cannot be deleted"));
    }
    v.stat(&full).map_err(err)?;
    ensure_dir(v, DIR)?;
    // A free name in the bin: the file's own, or name~2, name~3, ...
    let mut name = base.clone();
    let mut n = 2;
    while v.stat(&child(DIR, &name)).is_ok() {
        let suffix = format!("~{n}");
        let keep = crate::path::MAX_NAME - suffix.len();
        name = format!("{}{suffix}", &base[..base.len().min(keep)]);
        n += 1;
    }
    let dest = child(DIR, &name);
    if let Err(e) = copy_tree(v, &full, &dest, MAX_FILE) {
        let _ = remove_tree(v, &dest);
        return Err(e);
    }
    let mut items = read_index(v);
    items.push((name.clone(), full.clone()));
    write_index(v, &items)?;
    remove_tree(v, &full)?;
    Ok(name)
}

/// Puts the bin's item `name` back. Returns where it went.
pub fn restore(v: &mut Vfs, name: &str) -> Result<String, String> {
    let src = child(DIR, name);
    v.stat(&src).map_err(err)?;
    let mut items = read_index(v);
    let origin = items.iter().find(|(n, _)| n == name).map_or_else(|| format!("/{name}"), |(_, p)| p.clone());
    if v.stat(&origin).is_ok() {
        return Err(format!("{origin} already exists; move or rename it first"));
    }
    make_parents(v, &origin)?;
    if let Err(e) = copy_tree(v, &src, &origin, MAX_COPY) {
        let _ = remove_tree(v, &origin);
        return Err(e);
    }
    remove_tree(v, &src)?;
    items.retain(|(n, _)| n != name);
    write_index(v, &items)?;
    Ok(origin)
}

/// Deletes everything in the bin for good. Returns how many items went.
pub fn empty(v: &mut Vfs) -> Result<usize, String> {
    let Ok(list) = v.readdir(DIR) else { return Ok(0) };
    let mut count = 0;
    for e in list.into_iter().filter(|e| e.name != INDEX) {
        remove_tree(v, &child(DIR, &e.name))?;
        count += 1;
    }
    write_index(v, &[])?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_and_moves() {
        let mut v = vfs_for_moves();
        assert_eq!(copy(&mut v, "/a", "/b"), Ok(String::from("/b")));
        assert_eq!(rename(&mut v, "/b", "/dir"), Ok(String::from("/dir/b")));
        assert!(v.stat("/b").is_err());
        assert_eq!(rename(&mut v, "/dir", "/new"), Ok(String::from("/new")));
        assert_eq!(v.read_file("/new/b").unwrap(), b"text");
        assert_eq!(copy(&mut v, "/new", "/other"), Ok(String::from("/other")));
        for (from, to) in [("/a", "/a"), ("/new", "/new/in"), ("/new", "/new"), ("/nothing", "/x"), ("/", "/x"), ("/a", "/none/x"), ("/kept", "/x")] {
            assert!(rename(&mut v, from, to).is_err(), "{from} {to}");
        }
        assert_eq!(v.read_file("/a").unwrap(), b"text", "the original survives what does not work");
        assert!(v.stat("/new/b").is_ok() && v.stat("/kept").is_ok() && v.stat("/x").is_err());
    }

    fn vfs_for_moves() -> Vfs {
        let mut v = Vfs::new();
        v.mount("/", alloc::boxed::Box::new(crate::tmpfs::TmpFs::new(1 << 20))).unwrap();
        v.write_file("/a", b"text").unwrap();
        for d in ["/dir", "/kept"] {
            v.mkdir(d).unwrap();
        }
        v.keep("/kept", true);
        v
    }
    use crate::RamDisk;
    use crate::novafs::NovaFs;
    use crate::tmpfs::TmpFs;
    use alloc::boxed::Box;

    fn vfs() -> Vfs {
        let mut v = Vfs::new();
        v.mount("/", Box::new(NovaFs::format(RamDisk::new(2048)).unwrap())).unwrap();
        v.mount("/tmp", Box::new(TmpFs::new(1 << 20))).unwrap();
        v
    }

    #[test]
    fn a_file_goes_to_the_bin_and_comes_back() {
        let mut v = vfs();
        v.mkdir("/docs").unwrap();
        v.write_file("/docs/a.txt", b"hello").unwrap();
        assert_eq!(trash(&mut v, "/docs/a.txt").unwrap(), "a.txt");
        assert!(v.stat("/docs/a.txt").is_err());
        assert_eq!(v.read_file("/trash/a.txt").unwrap(), b"hello");
        assert_eq!(restore(&mut v, "a.txt").unwrap(), "/docs/a.txt");
        assert_eq!(v.read_file("/docs/a.txt").unwrap(), b"hello");
        assert!(v.stat("/trash/a.txt").is_err());
        assert!(v.stat("/trash/.index").is_err(), "the index is gone when the bin is empty");
    }

    #[test]
    fn same_names_get_numbered_and_folders_move_whole() {
        let mut v = vfs();
        v.mkdir("/d").unwrap();
        v.mkdir("/d/sub").unwrap();
        v.write_file("/d/sub/f", b"1").unwrap();
        v.write_file("/x", b"first").unwrap();
        trash(&mut v, "/x").unwrap();
        v.write_file("/x", b"second").unwrap();
        assert_eq!(trash(&mut v, "/x").unwrap(), "x~2");
        assert_eq!(trash(&mut v, "/d").unwrap(), "d");
        assert_eq!(v.read_file("/trash/d/sub/f").unwrap(), b"1");
        assert!(v.stat("/d").is_err());
        restore(&mut v, "x~2").unwrap();
        assert_eq!(v.read_file("/x").unwrap(), b"second");
        assert!(restore(&mut v, "x").unwrap_err().contains("already exists"));
        restore(&mut v, "d").unwrap();
        assert_eq!(v.read_file("/d/sub/f").unwrap(), b"1");
    }

    #[test]
    fn restore_recreates_missing_folders_and_other_mounts_work() {
        let mut v = vfs();
        v.mkdir("/a").unwrap();
        v.mkdir("/a/b").unwrap();
        v.write_file("/a/b/c", b"deep").unwrap();
        trash(&mut v, "/a/b/c").unwrap();
        remove_tree(&mut v, "/a").unwrap();
        assert_eq!(restore(&mut v, "c").unwrap(), "/a/b/c");
        assert_eq!(v.read_file("/a/b/c").unwrap(), b"deep");
        v.write_file("/tmp/t", b"ram").unwrap();
        trash(&mut v, "/tmp/t").unwrap();
        restore(&mut v, "t").unwrap();
        assert_eq!(v.read_file("/tmp/t").unwrap(), b"ram");
    }

    #[test]
    fn refusals_and_empty() {
        let mut v = vfs();
        assert!(trash(&mut v, "/").is_err());
        assert!(trash(&mut v, "/tmp").unwrap_err().contains("mounted"));
        assert!(trash(&mut v, "/nope").is_err());
        v.write_file("/f", b"x").unwrap();
        v.write_file("/g", b"y").unwrap();
        trash(&mut v, "/f").unwrap();
        trash(&mut v, "/g").unwrap();
        assert!(trash(&mut v, "/trash/f").unwrap_err().contains("already"));
        assert_eq!(empty(&mut v).unwrap(), 2);
        assert!(v.readdir("/trash").unwrap().is_empty());
        assert_eq!(empty(&mut v).unwrap(), 0);
    }
}
