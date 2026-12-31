//! The small programs for text and files. They run as `box NAME ...`, one process each.

use crate::eval::Entry;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// What a tool needs from the system.
pub trait Io {
    /// All of standard input.
    fn input(&mut self) -> Vec<u8>;
    fn out(&mut self, data: &[u8]);
    /// Text for the Terminal, even in a pipeline.
    fn error(&mut self, text: &str);
    fn file(&mut self, path: &str) -> Result<Vec<u8>, String>;
    fn save(&mut self, path: &str, data: &[u8], append: bool) -> Result<(), String>;
    fn list(&mut self, path: &str) -> Result<Vec<Entry>, String>;
    /// (size, is a folder)
    fn stat(&mut self, path: &str) -> Result<(u64, bool), String>;
}

/// Every tool with how it is used.
pub const TOOLS: [(&str, &str); 27] = [
    ("ls", "[DIR...]          what is in a folder"),
    ("cat", "[FILE...]         print files (or its input)"),
    ("grep", "[-i -v -n -c] TEXT [FILE...]   the lines that contain TEXT"),
    ("wc", "[FILE...]         count lines, words and bytes"),
    ("head", "[-N] [FILE...]    the first N lines (10)"),
    ("tail", "[-N] [FILE...]    the last N lines (10)"),
    ("sort", "[-r -n -u] [FILE...]   in order: backwards, by number, without repeats"),
    ("uniq", "[-c] [FILE...]    leave out repeated lines, or count them"),
    ("nl", "[FILE...]         number the lines"),
    ("rev", "[FILE...]         every line backwards"),
    ("tac", "[FILE...]         the last line first"),
    ("cut", "N[,M...] [FILE...]   only these words of every line"),
    ("replace", "OLD NEW [FILE...]    put NEW where OLD is"),
    ("upper", "[FILE...]         in capitals"),
    ("lower", "[FILE...]         in small letters"),
    ("tee", "[-a] FILE         save the input to FILE and pass it on"),
    ("find", "[DIR] [TEXT]      files anywhere below DIR with TEXT in their name"),
    ("tree", "[DIR]             folders and files as a tree"),
    ("du", "[DIR...]          how much space folders take"),
    ("same", "FILE FILE         are two files the same?"),
    ("hex", "[FILE...]         the bytes as numbers and letters"),
    ("sha256", "[FILE...]         a fingerprint of the content"),
    ("seq", "[FROM] TO         count"),
    ("calc", "ARITHMETIC        calc '2 * (3 + 4)', also % ^ sqrt()"),
    ("table", "[FILE...]         line up the words in columns"),
    ("lines", "FROM TO [FILE...]    only these lines"),
    ("join", "[TEXT] [FILE...]     all lines in one, with TEXT between"),
];

pub const NAMES: [&str; 27] = {
    let mut n = [""; 27];
    let mut i = 0;
    while i < 27 {
        n[i] = TOOLS[i].0;
        i += 1;
    }
    n
};

pub fn about(name: &str) -> Option<&'static str> {
    TOOLS.iter().find(|t| t.0 == name).map(|t| t.1)
}

/// Can one's own command be called this?
pub fn is_command_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 40 && !s.starts_with('-') && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

/// Is a file of this name meant to be run by the shell?
pub fn looks_like_script(path: &str) -> bool {
    [".nsh", ".sh", ".txt"].iter().any(|e| path.ends_with(e)) || path.starts_with("/commands/")
}

const FOLDERS: usize = 32;

struct Args {
    flags: Vec<char>,
    /// `-N`
    number: Option<usize>,
    rest: Vec<String>,
}

/// Splits `-abc`, `-12` and `-n 12` from the rest.
fn options(args: &[String], known: &str) -> Result<Args, String> {
    let mut a = Args { flags: Vec::new(), number: None, rest: Vec::new() };
    let mut it = args.iter();
    while let Some(w) = it.next() {
        let Some(o) = w.strip_prefix('-').filter(|o| !o.is_empty() && a.rest.is_empty()) else {
            a.rest.push(w.clone());
            continue;
        };
        if known.contains('#') && o.bytes().all(|b| b.is_ascii_digit()) {
            a.number = o.parse().ok();
        } else if known.contains('#') && o == "n" {
            a.number = Some(it.next().and_then(|n| n.parse().ok()).ok_or("-n needs a number")?);
        } else if o.chars().all(|c| c != '#' && known.contains(c)) {
            a.flags.extend(o.chars());
        } else {
            return Err(alloc::format!("there is no option -{o}"));
        }
    }
    Ok(a)
}

impl Args {
    fn has(&self, c: char) -> bool {
        self.flags.contains(&c)
    }
}

/// The content of the files, one after the other, or of the input if there are none.
fn read_all(files: &[String], io: &mut dyn Io) -> Result<Vec<u8>, String> {
    if files.is_empty() {
        return Ok(io.input());
    }
    let mut all = Vec::new();
    for f in files {
        all.extend(io.file(f).map_err(|e| alloc::format!("{f}: {e}"))?);
        if !all.is_empty() && all.last() != Some(&b'\n') && files.len() > 1 {
            all.push(b'\n');
        }
    }
    Ok(all)
}

fn text(files: &[String], io: &mut dyn Io) -> Result<String, String> {
    read_all(files, io).map(|d| String::from_utf8_lossy(&d).replace('\r', ""))
}

fn say(io: &mut dyn Io, line: &str) {
    let mut s = String::with_capacity(line.len() + 1);
    s.push_str(line);
    s.push('\n');
    io.out(s.as_bytes());
}

/// Many lines in one go.
fn say_all<S: AsRef<str>>(io: &mut dyn Io, lines: impl Iterator<Item = S>) {
    let mut s = String::new();
    for l in lines {
        s.push_str(l.as_ref());
        s.push('\n');
        if s.len() > 8000 {
            io.out(s.as_bytes());
            s.clear();
        }
    }
    io.out(s.as_bytes());
}

fn join(dir: &str, name: &str) -> String {
    alloc::format!("{}{}{name}", dir, if dir.ends_with('/') { "" } else { "/" })
}

fn sorted(io: &mut dyn Io, dir: &str) -> Result<Vec<Entry>, String> {
    let mut v = io.list(dir)?;
    v.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.cmp(&b.name)));
    Ok(v)
}

fn count(data: &[u8]) -> (usize, usize, usize) {
    let words = data.split(u8::is_ascii_whitespace).filter(|w| !w.is_empty()).count();
    (data.iter().filter(|b| **b == b'\n').count(), words, data.len())
}

/// The number at the start of a line, for sorting: (sign and whole part, digits after the point).
fn number_of(line: &str) -> (i128, String) {
    let t = line.trim_start();
    let (neg, t) = t.strip_prefix('-').map_or((false, t), |r| (true, r));
    let whole: String = t.chars().take_while(char::is_ascii_digit).take(30).collect();
    let frac: String = t[whole.len()..].strip_prefix('.').map_or(String::new(), |f| f.chars().take_while(char::is_ascii_digit).collect());
    let n: i128 = whole.parse().unwrap_or(0);
    (if neg { -n } else { n }, if neg { String::new() } else { frac })
}

fn find(io: &mut dyn Io, dir: &str, what: &str, depth: usize, found: &mut usize) -> Result<(), String> {
    for e in sorted(io, dir)? {
        let path = join(dir, &e.name);
        if e.name.to_lowercase().contains(what) {
            *found += 1;
            say(io, &alloc::format!("{path}{}", if e.dir { "/" } else { "" }));
        }
        if e.dir && depth < FOLDERS {
            find(io, &path, what, depth + 1, found)?;
        }
    }
    Ok(())
}

fn tree(io: &mut dyn Io, dir: &str, lead: &str, depth: usize, n: &mut (usize, usize)) -> Result<(), String> {
    let list = sorted(io, dir)?;
    let last = list.len();
    for (i, e) in list.into_iter().enumerate() {
        let (branch, next) = if i + 1 == last { ("`- ", "   ") } else { ("|- ", "|  ") };
        say(io, &alloc::format!("{lead}{branch}{}{}", e.name, if e.dir { "/" } else { "" }));
        if e.dir {
            n.0 += 1;
            if depth < FOLDERS {
                tree(io, &join(dir, &e.name), &alloc::format!("{lead}{next}"), depth + 1, n)?;
            }
        } else {
            n.1 += 1;
        }
    }
    Ok(())
}

fn size_of(io: &mut dyn Io, dir: &str, depth: usize) -> Result<u64, String> {
    let mut n = 0;
    for e in io.list(dir)? {
        n += if !e.dir {
            e.size
        } else if depth < FOLDERS {
            size_of(io, &join(dir, &e.name), depth + 1)?
        } else {
            0
        };
    }
    Ok(n)
}

/// 1234567 as `1.1 MiB`.
pub fn human(n: u64) -> String {
    let (mut v, mut unit) = (n * 10, 0);
    while v >= 10240 && unit < 3 {
        v /= 1024;
        unit += 1;
    }
    if unit == 0 { alloc::format!("{n} bytes") } else { alloc::format!("{}.{} {}", v / 10, v % 10, ["", "KiB", "MiB", "GiB"][unit]) }
}

/// Runs a tool; its exit code.
pub fn run(name: &str, args: &[String], io: &mut dyn Io) -> i64 {
    match tool(name, args, io) {
        Ok(code) => code,
        Err(e) if e.is_empty() => {
            io.error(&alloc::format!("usage: {name} {}\n", about(name).unwrap_or("")));
            2
        }
        Err(e) => {
            io.error(&alloc::format!("{name}: {e}\n"));
            1
        }
    }
}

/// `Err("")` = show how it is used.
fn tool(name: &str, args: &[String], io: &mut dyn Io) -> Result<i64, String> {
    let usage = || Err(String::new());
    match name {
        "ls" => {
            let mut a = options(args, "la")?.rest;
            if a.is_empty() {
                a.push(String::from("."));
            }
            let many = a.len() > 1;
            for path in a {
                let (size, dir) = io.stat(&path).map_err(|e| alloc::format!("{path}: {e}"))?;
                if !dir {
                    say(io, &alloc::format!("  {size:>6}  {path}"));
                    continue;
                }
                if many {
                    say(io, &alloc::format!("{path}:"));
                }
                let list = io.list(&path).map_err(|e| alloc::format!("{path}: {e}"))?;
                say_all(io, list.iter().map(|e| if e.dir { alloc::format!("  <dir>  {}/", e.name) } else { alloc::format!("  {:>6}  {}", e.size, e.name) }));
            }
        }
        "cat" => {
            if args.is_empty() {
                let d = io.input();
                io.out(&d);
            }
            let mut status = 0;
            for f in args {
                match io.file(f) {
                    Ok(d) => io.out(&d),
                    Err(e) => {
                        io.error(&alloc::format!("cat: {f}: {e}\n"));
                        status = 1;
                    }
                }
            }
            return Ok(status);
        }
        "grep" => {
            let a = options(args, "ivnc")?;
            let Some((what, files)) = a.rest.split_first().filter(|w| !w.0.is_empty()) else { return usage() };
            let fold = |s: &str| if a.has('i') { s.to_lowercase() } else { String::from(s) };
            let what = fold(what);
            let mut found = 0;
            // (With several files every line says where it is from.)
            let groups: Vec<&[String]> = if files.len() > 1 { files.chunks(1).collect() } else { alloc::vec![files] };
            for g in groups {
                let t = text(g, io)?;
                let hits: Vec<(usize, &str)> = t.lines().enumerate().filter(|(_, l)| fold(l).contains(&what) != a.has('v')).collect();
                found += hits.len();
                let from = if files.len() > 1 { alloc::format!("{}: ", g[0]) } else { String::new() };
                if a.has('c') {
                    say(io, &alloc::format!("{from}{}", hits.len()));
                } else {
                    say_all(io, hits.iter().map(|(i, l)| if a.has('n') { alloc::format!("{from}{}: {l}", i + 1) } else { alloc::format!("{from}{l}") }));
                }
            }
            return Ok((found == 0) as i64);
        }
        "wc" => {
            if args.is_empty() {
                let (l, w, b) = count(&io.input());
                say(io, &alloc::format!("{l} lines, {w} words, {b} bytes"));
            }
            for f in args {
                let (l, w, b) = count(&io.file(f).map_err(|e| alloc::format!("{f}: {e}"))?);
                say(io, &alloc::format!("{f}: {l} lines, {w} words, {b} bytes"));
            }
        }
        "head" | "tail" => {
            let a = options(args, "#")?;
            let (n, t) = (a.number.unwrap_or(10), text(&a.rest, io)?);
            if name == "head" {
                say_all(io, t.lines().take(n));
            } else {
                let all: Vec<&str> = t.lines().collect();
                say_all(io, all[all.len().saturating_sub(n)..].iter());
            }
        }
        "lines" => {
            let [from, to, files @ ..] = args else { return usage() };
            let (Ok(from), Ok(to)) = (from.parse::<usize>(), to.parse::<usize>()) else { return usage() };
            let t = text(files, io)?;
            say_all(io, t.lines().take(to).skip(from.max(1) - 1));
        }
        "sort" => {
            let a = options(args, "rnu")?;
            let t = text(&a.rest, io)?;
            let mut l: Vec<&str> = t.lines().collect();
            if a.has('n') {
                l.sort_by_cached_key(|l| number_of(l));
            } else {
                l.sort_unstable();
            }
            if a.has('u') {
                l.dedup();
            }
            if a.has('r') {
                l.reverse();
            }
            say_all(io, l.iter());
        }
        "uniq" => {
            let a = options(args, "c")?;
            let t = text(&a.rest, io)?;
            let mut l: Vec<(usize, &str)> = Vec::new();
            for line in t.lines() {
                match l.last_mut() {
                    Some((n, last)) if *last == line => *n += 1,
                    _ => l.push((1, line)),
                }
            }
            say_all(io, l.iter().map(|(n, l)| if a.has('c') { alloc::format!("{n:>6}  {l}") } else { String::from(*l) }));
        }
        "nl" => {
            let t = text(args, io)?;
            say_all(io, t.lines().enumerate().map(|(i, l)| alloc::format!("{:>5}  {l}", i + 1)));
        }
        "rev" => {
            let t = text(args, io)?;
            say_all(io, t.lines().map(|l| l.chars().rev().collect::<String>()));
        }
        "tac" => {
            let t = text(args, io)?;
            say_all(io, t.lines().rev());
        }
        "upper" | "lower" => {
            let t = text(args, io)?;
            let t = if name == "upper" { t.to_uppercase() } else { t.to_lowercase() };
            io.out(t.as_bytes());
        }
        "join" => {
            let (with, files) = args.split_first().map_or((" ", args), |(w, f)| (w.as_str(), f));
            let t = text(files, io)?;
            let l: Vec<&str> = t.lines().collect();
            say(io, &l.join(with));
        }
        "cut" => {
            let Some((which, files)) = args.split_first() else { return usage() };
            let Ok(which) = which.split(',').map(str::parse::<usize>).collect::<Result<Vec<_>, _>>() else { return usage() };
            let t = text(files, io)?;
            say_all(io, t.lines().map(|l| {
                let w: Vec<&str> = l.split_whitespace().collect();
                which.iter().filter_map(|i| w.get(i.wrapping_sub(1)).copied()).collect::<Vec<_>>().join(" ")
            }));
        }
        "table" => {
            let t = text(args, io)?;
            let rows: Vec<Vec<&str>> = t.lines().map(|l| l.split_whitespace().collect()).collect();
            let mut width: Vec<usize> = Vec::new();
            for r in &rows {
                width.resize(width.len().max(r.len()), 0);
                for (w, c) in width.iter_mut().zip(r) {
                    *w = (*w).max(c.chars().count());
                }
            }
            say_all(io, rows.iter().map(|r| {
                let s: String = r.iter().zip(&width).map(|(c, w)| alloc::format!("{c:<w$}  ")).collect();
                String::from(s.trim_end())
            }));
        }
        "replace" => {
            let [old, new, files @ ..] = args else { return usage() };
            if old.is_empty() {
                return usage();
            }
            let t = text(files, io)?.replace(old.as_str(), new);
            io.out(t.as_bytes());
        }
        "tee" => {
            let a = options(args, "a")?;
            let [file] = a.rest.as_slice() else { return usage() };
            let d = io.input();
            io.save(file, &d, a.has('a')).map_err(|e| alloc::format!("{file}: {e}"))?;
            io.out(&d);
        }
        "find" => {
            let (dir, what) = match args {
                [] => (".", ""),
                [one] if io.stat(one).is_ok_and(|s| s.1) => (one.as_str(), ""),
                [one] => (".", one.as_str()),
                [dir, what] => (dir.as_str(), what.as_str()),
                _ => return usage(),
            };
            let mut n = 0;
            find(io, dir, &what.to_lowercase(), 0, &mut n).map_err(|e| alloc::format!("{dir}: {e}"))?;
            return Ok((n == 0) as i64);
        }
        "tree" => {
            let dir = args.first().map_or(".", |a| a.as_str());
            let mut n = (0, 0);
            say(io, dir);
            tree(io, dir, "", 0, &mut n).map_err(|e| alloc::format!("{dir}: {e}"))?;
            say(io, &alloc::format!("{} folders, {} files", n.0, n.1));
        }
        "du" => {
            let here = [String::from(".")];
            for d in if args.is_empty() { &here } else { args } {
                let (size, dir) = io.stat(d).map_err(|e| alloc::format!("{d}: {e}"))?;
                let n = if dir { size_of(io, d, 0).map_err(|e| alloc::format!("{d}: {e}"))? } else { size };
                say(io, &alloc::format!("  {:>10}  {d}", human(n)));
            }
        }
        "same" => {
            let [a, b] = args else { return usage() };
            let (x, y) = (io.file(a).map_err(|e| alloc::format!("{a}: {e}"))?, io.file(b).map_err(|e| alloc::format!("{b}: {e}"))?);
            if x == y {
                say(io, "the same");
                return Ok(0);
            }
            let at = x.iter().zip(&y).position(|(a, b)| a != b).unwrap_or(x.len().min(y.len()));
            let line = x[..at].iter().filter(|b| **b == b'\n').count() + 1;
            say(io, &alloc::format!("different from byte {} on (line {line})", at + 1));
            return Ok(1);
        }
        "hex" => {
            let d = read_all(args, io)?;
            say_all(io, d.chunks(16).enumerate().map(|(i, c)| {
                let hex: String = c.iter().map(|b| alloc::format!("{b:02x} ")).collect();
                let show: String = c.iter().map(|b| if b.is_ascii_graphic() || *b == b' ' { *b as char } else { '.' }).collect();
                alloc::format!("{:08x}  {hex:<48} {show}", i * 16)
            }));
        }
        "sha256" => {
            let print = |d: &[u8]| nova_crypto::hash::sha256(d).iter().map(|b| alloc::format!("{b:02x}")).collect::<String>();
            if args.is_empty() {
                let d = io.input();
                say(io, &print(&d));
            }
            for f in args {
                let d = io.file(f).map_err(|e| alloc::format!("{f}: {e}"))?;
                say(io, &alloc::format!("{}  {f}", print(&d)));
            }
        }
        "seq" => {
            let n: Vec<i64> = args.iter().map(|a| a.parse()).collect::<Result<_, _>>().map_err(|_| "whole numbers only".to_string())?;
            let (from, to) = match n.as_slice() {
                [to] => (1, *to),
                [from, to] => (*from, *to),
                _ => return usage(),
            };
            if from.abs_diff(to) > 1_000_000 {
                return Err(String::from("that is more than a million lines"));
            }
            if from <= to {
                say_all(io, (from..=to).map(|i| i.to_string()));
            } else {
                say_all(io, (to..=from).rev().map(|i| i.to_string()));
            }
        }
        "calc" => {
            if args.is_empty() {
                return usage();
            }
            let r = crate::calc::evaluate(&args.join(" "))?;
            say(io, &r);
        }
        _ => return Err(String::from("there is no such tool")),
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;

    #[derive(Default)]
    struct Mem {
        input: Vec<u8>,
        out: Vec<u8>,
        errors: String,
        files: BTreeMap<String, Vec<u8>>,
    }

    impl Io for Mem {
        fn input(&mut self) -> Vec<u8> {
            core::mem::take(&mut self.input)
        }
        fn out(&mut self, data: &[u8]) {
            self.out.extend_from_slice(data);
        }
        fn error(&mut self, text: &str) {
            self.errors.push_str(text);
        }
        fn file(&mut self, path: &str) -> Result<Vec<u8>, String> {
            self.files.get(path).cloned().ok_or(String::from("no such file or directory"))
        }
        fn save(&mut self, path: &str, data: &[u8], append: bool) -> Result<(), String> {
            let f = self.files.entry(String::from(path)).or_default();
            if !append {
                f.clear();
            }
            f.extend_from_slice(data);
            Ok(())
        }
        fn list(&mut self, path: &str) -> Result<Vec<Entry>, String> {
            let base = join(path, "");
            let mut v: Vec<Entry> = Vec::new();
            for (f, d) in &self.files {
                let Some(rest) = f.strip_prefix(&base) else { continue };
                let (name, dir) = rest.split_once('/').map_or((rest, false), |(n, _)| (n, true));
                if v.iter().all(|e| e.name != name) {
                    v.push(Entry { name: String::from(name), dir, size: if dir { 0 } else { d.len() as u64 } });
                }
            }
            if v.is_empty() { Err(String::from("not a directory")) } else { Ok(v) }
        }
        fn stat(&mut self, path: &str) -> Result<(u64, bool), String> {
            match self.files.get(path) {
                Some(f) => Ok((f.len() as u64, false)),
                None => self.list(path).map(|_| (0, true)).map_err(|_| String::from("no such file or directory")),
            }
        }
    }

    fn go(line: &str, input: &str) -> (String, i64) {
        let mut m = Mem { input: input.as_bytes().to_vec(), ..Mem::default() };
        for (n, t) in [("/d/b", "2\n10\n1\n"), ("/d/a", "x y\n"), ("/d/sub/Deep.txt", "hello"), ("/e", "x y\nz\n")] {
            m.files.insert(String::from(n), t.as_bytes().to_vec());
        }
        let words = crate::split(line);
        let code = run(&words[0], &words[1..], &mut m);
        (alloc::format!("{}{}", String::from_utf8(m.out).unwrap(), m.errors), code)
    }

    #[test]
    fn every_tool_does_what_it_says() {
        const T: &str = "pear 3\napple 12\napple 12\nfig 1\n";
        for (line, input, want, code) in [
            ("cat", "abc", "abc", 0),
            ("cat /d/a /none", "", "x y\ncat: /none: no such file or directory\n", 1),
            ("grep apple", T, "apple 12\napple 12\n", 0),
            ("grep -vn apple", T, "1: pear 3\n4: fig 1\n", 0),
            ("grep -ic APPLE", T, "2\n", 0),
            ("grep 'x y' /d/a /e", "", "/d/a: x y\n/e: x y\n", 0),
            ("grep zzz", T, "", 1),
            ("grep", T, "usage: grep [-i -v -n -c] TEXT [FILE...]   the lines that contain TEXT\n", 2),
            ("grep -z a", T, "grep: there is no option -z\n", 1),
            ("wc", T, "4 lines, 8 words, 31 bytes\n", 0),
            ("wc /d/a", "", "/d/a: 1 lines, 2 words, 4 bytes\n", 0),
            ("head -1", T, "pear 3\n", 0),
            ("head -n 1", T, "pear 3\n", 0),
            ("tail -2", T, "apple 12\nfig 1\n", 0),
            ("lines 2 3", "a\nb\nc\nd\n", "b\nc\n", 0),
            ("sort -u", T, "apple 12\nfig 1\npear 3\n", 0),
            ("sort -rn /d/b", "", "10\n2\n1\n", 0),
            ("sort -n", "1.5\n-3\n1.25\n1\n", "-3\n1\n1.25\n1.5\n", 0),
            ("uniq -c", T, "     1  pear 3\n     2  apple 12\n     1  fig 1\n", 0),
            ("nl", "a\nb", "    1  a\n    2  b\n", 0),
            ("rev", "abc\n", "cba\n", 0),
            ("tac", "a\nb\n", "b\na\n", 0),
            ("cut 2,1", T, "3 pear\n12 apple\n12 apple\n1 fig\n", 0),
            ("cut 0", "a", "\n", 0),
            ("replace apple 'a pie'", "apple!\n", "a pie!\n", 0),
            ("upper", "aé\n", "AÉ\n", 0),
            ("tee /new", "abc", "abc", 0),
            ("join ', '", "a\nb\n", "a, b\n", 0),
            ("table", "a bbb c\ndddd e f\n", "a     bbb  c\ndddd  e    f\n", 0),
            ("find /d deep", "", "/d/sub/Deep.txt\n", 0),
            ("find /d", "", "/d/sub/\n/d/sub/Deep.txt\n/d/a\n/d/b\n", 0),
            ("tree /d", "", "/d\n|- sub/\n|  `- Deep.txt\n|- a\n`- b\n1 folders, 3 files\n", 0),
            ("du /d /e", "", "    16 bytes  /d\n     6 bytes  /e\n", 0),
            ("same /d/a /e", "", "different from byte 5 on (line 2)\n", 1),
            ("same /e /e", "", "the same\n", 0),
            ("hex", "Hi\n", "00000000  48 69 0a                                         Hi.\n", 0),
            ("sha256", "abc", "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\n", 0),
            ("seq 3", "", "1\n2\n3\n", 0),
            ("seq 2 0", "", "2\n1\n0\n", 0),
            ("seq x", "", "seq: whole numbers only\n", 1),
            ("calc 2 '*' 21", "", "42\n", 0),
            ("calc 1 / 0", "", "calc: cannot divide by zero\n", 1),
            ("ls /e", "", "       6  /e\n", 0),
            ("ls /d", "", "       4  a\n       7  b\n  <dir>  sub/\n", 0),
            ("ls /none", "", "ls: /none: no such file or directory\n", 1),
        ] {
            assert_eq!(go(line, input), (String::from(want), code), "{line}");
        }
        assert_eq!((human(1023), human(1536), human(5 << 30)), (String::from("1023 bytes"), String::from("1.5 KiB"), String::from("5.0 GiB")));
    }

    #[test]
    fn names() {
        for n in NAMES {
            assert!(is_command_name(n) && about(n).is_some());
        }
        assert!(!is_command_name("../x") && !is_command_name("") && !is_command_name("a b"));
    }
}
