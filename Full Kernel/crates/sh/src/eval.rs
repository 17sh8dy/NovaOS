//! Running commands. Everything outside the shell itself goes through [`Host`], so all of this is tested on a
//! pretend system.

use crate::parse::{Node, Part, Redirect, Stage, Word, Wrong, is_name, parse};
use crate::{quote, tools};
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Standard input or output that is the Terminal.
pub const CONSOLE: u64 = u64::MAX;
/// Where one's own commands live: a text file each.
pub const COMMANDS: &str = "/commands";

pub const WRITE: u64 = 1;
pub const CREATE: u64 = 2;
pub const TRUNCATE: u64 = 4;

const ENOENT: i64 = -2;
/// Statuses with a meaning.
const NOT_FOUND: i64 = 127;
const STOPPED: i64 = 130;

/// Something in a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub size: u64,
}

/// What the shell needs from the system. Numbers below 0 are errors.
pub trait Host {
    /// Starts `PROGRAM ARGUMENTS`; the number of the process, or -2 if there is no such program.
    fn spawn(&mut self, command: &str, stdin: u64, stdout: u64, background: bool) -> i64;
    fn wait(&mut self, pid: u64) -> i64;
    /// (reading end, writing end)
    fn pipe(&mut self) -> Result<(u64, u64), i64>;
    fn open(&mut self, path: &str, flags: u64) -> i64;
    fn close(&mut self, fd: u64);
    /// Makes the next write to a file go to its end. Nothing for a pipe.
    fn to_end(&mut self, fd: u64);
    fn read(&mut self, fd: u64, buf: &mut [u8]) -> i64;
    fn write(&mut self, fd: u64, data: &[u8]) -> i64;
    /// Runs a command of the system itself: 0, 1 if it failed, 127 if there is none of that name.
    fn system(&mut self, command: &str, out: u64) -> i64;
    fn list(&mut self, path: &str) -> Result<Vec<Entry>, i64>;
    /// (size, is a folder)
    fn stat(&mut self, path: &str) -> Result<(u64, bool), i64>;
    fn remove(&mut self, path: &str) -> i64;
    fn change_dir(&mut self, path: &str) -> i64;
    fn dir(&mut self) -> String;
    /// Was Ctrl+C pressed since the last time this was asked?
    fn interrupted(&mut self) -> bool;
    fn millis(&mut self) -> u64;
    fn error_text(&self, e: i64) -> &'static str;
}

/// Why the commands that follow are skipped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flow {
    Break,
    Continue,
    Return,
    Stop,
    Exit(i64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Kind {
    Builtin,
    /// One's own command: its text.
    Own(String),
    /// `if`, `for`, `while`, `repeat` in a pipeline.
    Block(Node),
    /// Runs as `box NAME ...`.
    Tool,
    /// A program, or a command of the system.
    Other,
}

pub const BUILTINS: [&str; 24] = [
    "cd", "pwd", "echo", "help", "run", "spawn", "exit", "return", "break", "continue", "def", "undef", "commands", "set", "unset", "read", "test", "[", "true", "false", "source", "time", "which", "shift",
];
const KEYWORDS: [&str; 12] = ["if", "then", "elif", "else", "fi", "for", "in", "while", "do", "done", "repeat", "alias"];

/// System commands that take the rest of the line as it is, not word by word.
const RAW: [&str; 6] = ["write", "http", "https", "dns", "ping", "notify"];

/// How deep commands may call commands.
const MAX_DEPTH: usize = 12;

struct Cmd {
    words: Vec<String>,
    kind: Kind,
    stdin: Option<u64>,
    stdout: Option<u64>,
}

pub struct Shell<H: Host> {
    pub host: H,
    vars: BTreeMap<String, String>,
    /// `$0`, `$1`, ...
    args: Vec<String>,
    pub status: i64,
    stdin: u64,
    stdout: u64,
    /// The own commands being run: inside one, its own name means the original again.
    running: Vec<String>,
    depth: usize,
    flow: Option<Flow>,
    /// Inside a condition or a script nobody is told about exit codes.
    quiet: usize,
    temps: u64,
    random: u64,
}

fn last_name(command: &str) -> &str {
    command.rsplit('/').next().unwrap_or(command)
}

/// The first word of a command line without its folder.
fn program_name(words: &[String]) -> &str {
    words.first().map_or("", |w| last_name(w))
}

/// Does the name fit the pattern? (`true` marks characters that stand for themselves.)
fn fits(pattern: &[(char, bool)], name: &[char]) -> bool {
    let (mut p, mut n, mut star) = (0, 0, None);
    while n < name.len() {
        match pattern.get(p) {
            Some(('*', false)) => {
                star = Some((p, n));
                p += 1;
            }
            Some((c, q)) if *c == name[n] || (*c == '?' && !q) => {
                p += 1;
                n += 1;
            }
            _ => match star {
                // Let the last star swallow one more.
                Some((sp, sn)) => {
                    star = Some((sp, sn + 1));
                    p = sp + 1;
                    n = sn + 1;
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|c| *c == ('*', false))
}

impl<H: Host> Shell<H> {
    pub fn new(host: H) -> Self {
        Shell { host, vars: BTreeMap::new(), args: alloc::vec![String::from("nsh")], status: 0, stdin: CONSOLE, stdout: CONSOLE, running: Vec::new(), depth: 0, flow: None, quiet: 0, temps: 0, random: 0 }
    }

    // ---- What people type -------------------------------------------------------------

    /// Runs a line. `Err(Unfinished)`: it goes on with another line. `Ok(Some(code))`: the shell should end.
    pub fn line(&mut self, text: &str) -> Result<Option<i64>, Wrong> {
        let nodes = parse(text)?;
        self.host.interrupted();
        self.run(&nodes);
        Ok(match self.flow.take() {
            Some(Flow::Exit(code)) => Some(code),
            Some(Flow::Stop) => {
                self.say_error("^C");
                None
            }
            _ => None,
        })
    }

    /// Runs the user's `startup` command, if there is one.
    pub fn start(&mut self) {
        if self.own("startup").is_some() {
            let _ = self.line("startup");
        }
    }

    // ---- Output -----------------------------------------------------------------------

    fn say(&mut self, text: &str) {
        let out = self.stdout;
        self.put(out, text);
    }

    fn put(&mut self, out: u64, text: &str) {
        let mut data = String::from(text);
        data.push('\n');
        self.put_bytes(out, data.as_bytes());
    }

    fn put_bytes(&mut self, out: u64, data: &[u8]) {
        let fd = if out == CONSOLE {
            1
        } else {
            self.host.to_end(out);
            out
        };
        let mut data = data;
        while !data.is_empty() {
            let n = self.host.write(fd, &data[..data.len().min(4096)]);
            if n <= 0 {
                return;
            }
            data = &data[(n as usize).min(data.len())..];
        }
    }

    fn say_error(&mut self, text: &str) {
        let line = alloc::format!("{text}\n");
        self.host.write(2, line.as_bytes());
    }

    fn fail(&mut self, text: &str) -> i64 {
        self.say_error(text);
        1
    }

    // ---- Running ----------------------------------------------------------------------

    fn run(&mut self, nodes: &[Node]) {
        for n in nodes {
            if self.flow.is_some() {
                return;
            }
            if self.host.interrupted() {
                self.flow = Some(Flow::Stop);
                self.status = STOPPED;
                return;
            }
            self.node(n);
        }
    }

    /// Runs a condition: does it hold?
    fn holds(&mut self, nodes: &[Node]) -> bool {
        self.quiet += 1;
        self.run(nodes);
        self.quiet -= 1;
        self.status == 0 && self.flow.is_none()
    }

    /// Runs a loop's body once: does the loop go on?
    fn once(&mut self, body: &[Node]) -> bool {
        self.run(body);
        match self.flow {
            Some(Flow::Break) => {
                self.flow = None;
                false
            }
            Some(Flow::Continue) => {
                self.flow = None;
                true
            }
            Some(_) => false,
            None => {
                if self.host.interrupted() {
                    self.flow = Some(Flow::Stop);
                    self.status = STOPPED;
                }
                self.flow.is_none()
            }
        }
    }

    fn node(&mut self, n: &Node) {
        match n {
            Node::Pipe { stages, background } => self.pipeline(stages, *background),
            Node::Both(a, and, b) => {
                self.quiet += 1;
                self.node(a);
                self.quiet -= 1;
                if self.flow.is_none() && (self.status == 0) == *and {
                    self.node(b);
                }
            }
            Node::If(branches, other) => {
                for (cond, body) in branches {
                    if self.holds(cond) {
                        self.status = 0;
                        return self.run(body);
                    }
                    if self.flow.is_some() {
                        return;
                    }
                }
                self.status = 0;
                self.run(other);
            }
            Node::For(name, words, body) => {
                let items = self.expand_all(words);
                self.status = 0;
                for i in items {
                    self.vars.insert(name.clone(), i);
                    if !self.once(body) {
                        break;
                    }
                }
            }
            Node::While(cond, body) => {
                while self.holds(cond) {
                    if !self.once(body) {
                        break;
                    }
                }
                if self.flow.is_none() {
                    self.status = 0;
                }
            }
            Node::Repeat(times, body) => {
                let t = self.expand(times).join(" ");
                let Ok(n) = t.parse::<u64>() else {
                    self.status = self.fail(&alloc::format!("repeat: '{t}' is not a number"));
                    return;
                };
                for _ in 0..n {
                    if !self.once(body) {
                        break;
                    }
                }
            }
        }
    }

    // ---- Words ------------------------------------------------------------------------

    fn value(&mut self, name: &str) -> String {
        match name {
            "?" => self.status.to_string(),
            "#" => (self.args.len() - 1).to_string(),
            "@" | "*" => self.args[1..].join(" "),
            "PWD" => self.host.dir(),
            "RANDOM" => {
                self.random = (self.random ^ self.host.millis().wrapping_mul(0x9E37_79B9_7F4A_7C15)).wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(0x1405_7B7E_F767_814F);
                (self.random >> 48 & 0x7FFF).to_string()
            }
            _ => match name.parse::<usize>() {
                Ok(n) => self.args.get(n).cloned().unwrap_or_default(),
                Err(_) => self.vars.get(name).cloned().unwrap_or_else(|| String::from(if name == "HOME" { "/documents" } else { "" })),
            },
        }
    }

    fn expand_all(&mut self, words: &[Word]) -> Vec<String> {
        let mut out = Vec::new();
        for w in words {
            out.extend(self.expand(w));
        }
        out
    }

    /// A word as it is after `$` and `*`: usually one, but it can become none or many.
    fn expand(&mut self, w: &Word) -> Vec<String> {
        // Characters with "stands for itself".
        let mut fields: Vec<Vec<(char, bool)>> = Vec::new();
        let mut now: Option<Vec<(char, bool)>> = None;
        for part in w {
            let (text, quoted) = match part {
                Part::Text(t, q) => {
                    now.get_or_insert_default().extend(t.chars().map(|c| (c, *q)));
                    continue;
                }
                Part::Var(n, true) if n == "@" => {
                    // "$@": every argument stays one word.
                    let args = self.args[1..].to_vec();
                    // (Without arguments the word is no word at all, unless there is more to it.)
                    if args.is_empty() && now.as_ref().is_some_and(Vec::is_empty) {
                        now = None;
                    }
                    for (i, a) in args.iter().enumerate() {
                        if i > 0 {
                            fields.extend(now.take());
                        }
                        now.get_or_insert_default().extend(a.chars().map(|c| (c, true)));
                    }
                    if w.len() <= 3 && args.is_empty() {
                        return Vec::new();
                    }
                    continue;
                }
                Part::Var(n, q) => (self.value(n), *q),
                Part::Run(nodes, q) => (self.output(nodes), *q),
                Part::Math(m) => {
                    let sum = self.expand(m).join(" ");
                    let sum = self.names_in(&sum);
                    let r = match crate::calc::evaluate(&sum) {
                        Ok(v) => v,
                        Err(e) => {
                            self.say_error(&alloc::format!("$(({sum})): {e}"));
                            String::from("0")
                        }
                    };
                    (r, true)
                }
            };
            if quoted {
                now.get_or_insert_default().extend(text.chars().map(|c| (c, true)));
                continue;
            }
            for c in text.chars() {
                if c.is_whitespace() {
                    fields.extend(now.take());
                } else {
                    now.get_or_insert_default().push((c, false));
                }
            }
        }
        fields.extend(now);
        let mut out = Vec::new();
        for f in fields {
            let plain: String = f.iter().map(|c| c.0).collect();
            if f.iter().any(|c| matches!(c, ('*' | '?', false))) {
                let found = self.glob(&f);
                if !found.is_empty() {
                    out.extend(found);
                    continue;
                }
            }
            out.push(plain);
        }
        out
    }

    /// Arithmetic with the names of variables replaced by what they are (0 if they are nothing).
    fn names_in(&mut self, sum: &str) -> String {
        let (mut out, mut rest) = (String::new(), sum);
        while let Some(at) = rest.find(|c: char| c.is_ascii_alphabetic() || c == '_') {
            out.push_str(&rest[..at]);
            let end = rest[at..].find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).map_or(rest.len(), |n| at + n);
            let name = &rest[at..end];
            rest = &rest[end..];
            if name == "sqrt" {
                out.push_str(name);
            } else {
                let v = self.value(name);
                out.push_str(if v.is_empty() { "0" } else { &v });
            }
        }
        out.push_str(rest);
        out
    }

    /// The files a pattern stands for, in order.
    fn glob(&mut self, pattern: &[(char, bool)]) -> Vec<String> {
        let mut found: Vec<String> = alloc::vec![String::from(if pattern[0].0 == '/' { "/" } else { "" })];
        for piece in pattern.split(|c| c.0 == '/').filter(|p| !p.is_empty()) {
            let wild = piece.iter().any(|c| matches!(c, ('*' | '?', false)));
            let mut next = Vec::new();
            for base in found {
                let join = |n: &str| if base.is_empty() || base.ends_with('/') { alloc::format!("{base}{n}") } else { alloc::format!("{base}/{n}") };
                if !wild {
                    let name: String = piece.iter().map(|c| c.0).collect();
                    let path = join(&name);
                    if matches!(name.as_str(), "." | "..") || self.host.stat(&path).is_ok() {
                        next.push(path);
                    }
                    continue;
                }
                let mut names: Vec<String> = self.host.list(if base.is_empty() { "." } else { &base }).unwrap_or_default().into_iter().map(|e| e.name).collect();
                names.sort();
                for n in names {
                    let hidden = n.starts_with('.') && piece[0].0 != '.';
                    if !hidden && fits(piece, &n.chars().collect::<Vec<_>>()) {
                        next.push(join(&n));
                    }
                }
            }
            found = next;
        }
        found
    }

    /// What the commands print, without the line ends after it.
    fn output(&mut self, nodes: &[Node]) -> String {
        let Some((path, fd)) = self.temp() else { return String::new() };
        let out = core::mem::replace(&mut self.stdout, fd);
        self.quiet += 1;
        self.run(nodes);
        self.quiet -= 1;
        self.stdout = out;
        self.host.close(fd);
        let mut data = Vec::new();
        let fd = self.host.open(&path, 0);
        if fd >= 0 {
            let mut buf = alloc::vec![0u8; 4096];
            loop {
                let n = self.host.read(fd as u64, &mut buf);
                if n <= 0 {
                    break;
                }
                data.extend_from_slice(&buf[..n as usize]);
            }
            self.host.close(fd as u64);
        }
        self.host.remove(&path);
        String::from(String::from_utf8_lossy(&data).trim_end_matches('\n'))
    }

    /// A file for something in between, open for writing.
    fn temp(&mut self) -> Option<(String, u64)> {
        self.temps += 1;
        let path = alloc::format!("/tmp/.nsh-{}-{}", self.host.millis(), self.temps);
        let fd = self.host.open(&path, WRITE | CREATE | TRUNCATE);
        if fd < 0 {
            let why = self.host.error_text(fd);
            self.say_error(&alloc::format!("nsh: /tmp: {why}"));
            return None;
        }
        Some((path, fd as u64))
    }

    // ---- Pipelines --------------------------------------------------------------------

    /// The text of one's own command `name`.
    fn own(&mut self, name: &str) -> Option<String> {
        if !tools::is_command_name(name) || self.running.iter().any(|r| r == name) {
            return None;
        }
        ["", ".nsh", ".txt", ".sh"].iter().find_map(|end| self.text_file(&alloc::format!("{COMMANDS}/{name}{end}")).ok())
    }

    fn text_file(&mut self, path: &str) -> Result<String, i64> {
        if self.host.stat(path)?.1 {
            return Err(-21);
        }
        let fd = self.host.open(path, 0);
        if fd < 0 {
            return Err(fd);
        }
        let (mut data, mut buf) = (Vec::new(), alloc::vec![0u8; 4096]);
        loop {
            let n = self.host.read(fd as u64, &mut buf);
            if n <= 0 || data.len() > 1 << 20 {
                break;
            }
            data.extend_from_slice(&buf[..n as usize]);
        }
        self.host.close(fd as u64);
        // (Notepad may put a mark at the start and \r before every line end.)
        let text = String::from_utf8_lossy(&data);
        Ok(text.trim_start_matches('\u{FEFF}').replace('\r', ""))
    }

    fn kind(&mut self, word: &str) -> Kind {
        if BUILTINS.contains(&word) {
            return Kind::Builtin;
        }
        if let Some(text) = self.own(word) {
            return Kind::Own(text);
        }
        if word.contains('/') && tools::looks_like_script(word) {
            return self.text_file(word).map_or(Kind::Other, Kind::Own);
        }
        if tools::NAMES.contains(&word) { Kind::Tool } else { Kind::Other }
    }

    /// `NAME=value` words before the command.
    fn assignment(&mut self, w: &Word) -> Option<(String, String)> {
        let Some(Part::Text(t, false)) = w.first() else { return None };
        let (name, start) = t.split_once('=')?;
        if !is_name(name) {
            return None;
        }
        // The value is one word, whatever is in it.
        let mut rest: Word = alloc::vec![Part::Text(String::from(start), true)];
        rest.extend(w[1..].iter().cloned().map(|p| match p {
            Part::Text(t, _) => Part::Text(t, true),
            Part::Var(n, _) => Part::Var(if n == "@" { String::from("*") } else { n }, true),
            Part::Run(n, _) => Part::Run(n, true),
            m => m,
        }));
        Some((String::from(name), self.expand(&rest).concat()))
    }

    fn pipeline(&mut self, stages: &[Stage], background: bool) {
        // Only assignments: set them.
        if let [Stage { words, block: None, redirects }] = stages
            && redirects.is_empty()
        {
            let mut set = Vec::new();
            for w in words {
                match self.assignment(w) {
                    Some(a) => set.push(a),
                    None => break,
                }
            }
            if set.len() == words.len() {
                self.vars.extend(set);
                self.status = 0;
                return;
            }
        }
        let mut cmds = Vec::new();
        let mut opened = Vec::new();
        let mut ok = true;
        for s in stages {
            let words = self.expand_all(&s.words);
            let kind = match &s.block {
                Some(b) => Kind::Block((**b).clone()),
                None => self.kind(words.first().map_or("", |w| w.as_str())),
            };
            let mut c = Cmd { words, kind, stdin: None, stdout: None };
            for (how, file) in &s.redirects {
                let path = self.expand(file).join(" ");
                let flags = match how {
                    Redirect::In => 0,
                    Redirect::Out => WRITE | CREATE | TRUNCATE,
                    Redirect::Append => WRITE | CREATE,
                };
                let fd = self.host.open(&path, flags);
                if fd < 0 {
                    let why = self.host.error_text(fd);
                    self.say_error(&alloc::format!("nsh: {path}: {why}"));
                    ok = false;
                    break;
                }
                opened.push(fd as u64);
                *(if *how == Redirect::In { &mut c.stdin } else { &mut c.stdout }) = Some(fd as u64);
            }
            cmds.push(c);
        }
        if ok && !(cmds.len() == 1 && cmds[0].words.is_empty() && cmds[0].kind == Kind::Other) {
            self.commands(&mut cmds, background);
        } else {
            self.status = !ok as i64;
        }
        for fd in opened {
            self.host.close(fd);
        }
    }

    /// Runs connected commands. What the shell itself carries out cannot run beside the others, so what flows
    /// into it is collected in a file first; everything between runs at the same time, over pipes.
    fn commands(&mut self, cmds: &mut [Cmd], background: bool) {
        let single = cmds.len() == 1;
        let mut input: (u64, Option<String>) = (self.stdin, None);
        let mut from = 0;
        while from < cmds.len() {
            let to = (from + 1..cmds.len()).find(|i| matches!(cmds[*i].kind, Kind::Builtin | Kind::Own(_) | Kind::Block(_))).unwrap_or(cmds.len());
            let last = to == cmds.len();
            let temp = if last { None } else { self.temp() };
            if !last && temp.is_none() {
                self.status = 1;
                break;
            }
            let out = temp.as_ref().map_or(self.stdout, |t| t.1);
            self.connected(&mut cmds[from..to], input.0, out, background && last, single);
            Self::done_with(&mut self.host, &mut input);
            if let Some((path, fd)) = temp {
                self.host.close(fd);
                let fd = self.host.open(&path, 0);
                input = (if fd < 0 { CONSOLE } else { fd as u64 }, Some(path));
            }
            from = to;
            if self.flow.is_some() {
                break;
            }
        }
        Self::done_with(&mut self.host, &mut input);
    }

    fn done_with(host: &mut H, input: &mut (u64, Option<String>)) {
        if let Some(path) = input.1.take() {
            if input.0 != CONSOLE {
                host.close(input.0);
            }
            host.remove(&path);
        }
    }

    fn connected(&mut self, cmds: &mut [Cmd], input: u64, output: u64, background: bool, single: bool) {
        /// Carried out by the shell once the others run: which, its input and output, and the pipe end to close.
        struct Job {
            i: usize,
            stdin: u64,
            stdout: u64,
            pipe: Option<u64>,
        }
        let n = cmds.len();
        let mut jobs: Vec<Job> = Vec::new();
        let mut pids: Vec<(usize, u64)> = Vec::new();
        let mut status = 0;
        let mut prev = (input, false);
        for (i, c) in cmds.iter().enumerate() {
            let (out, next) = if i + 1 < n {
                match self.host.pipe() {
                    Ok((r, w)) => (w, (r, true)),
                    Err(e) => {
                        let why = self.host.error_text(e);
                        self.say_error(&alloc::format!("nsh: pipe: {why}"));
                        status = 1;
                        break;
                    }
                }
            } else {
                (output, (CONSOLE, false))
            };
            let pipe = (i + 1 < n).then_some(out);
            let (stdin, stdout) = (c.stdin.unwrap_or(prev.0), c.stdout.unwrap_or(out));
            let mut job = matches!(c.kind, Kind::Builtin | Kind::Own(_) | Kind::Block(_));
            if !job {
                let mut line = String::from(if c.kind == Kind::Tool { "box" } else { "" });
                for w in &c.words {
                    if !line.is_empty() {
                        line.push(' ');
                    }
                    line.push_str(&quote(w));
                }
                if stdout != CONSOLE {
                    self.host.to_end(stdout);
                }
                let pid = self.host.spawn(&line, stdin, stdout, background);
                if pid == ENOENT {
                    job = true;
                } else if pid < 0 {
                    let why = self.host.error_text(pid);
                    self.say_error(&alloc::format!("nsh: {}: {why}", program_name(&c.words)));
                    status = 126;
                } else if background {
                    if single {
                        self.say(&alloc::format!("[process {pid} ({}) started in the background]", program_name(&c.words)));
                    }
                } else {
                    pids.push((i, pid as u64));
                }
            }
            // Our copies of the pipe ends must go, or the readers never see the end.
            if prev.1 {
                self.host.close(prev.0);
            }
            if job {
                jobs.push(Job { i, stdin, stdout, pipe });
            } else if let Some(w) = pipe {
                self.host.close(w);
            }
            prev = next;
        }
        if prev.1 {
            self.host.close(prev.0);
        }
        if background && !single {
            self.say(&alloc::format!("[pipeline of {n} programs started in the background]"));
        }
        for j in jobs {
            let s = self.job(&mut cmds[j.i], j.stdin, j.stdout);
            if let Some(w) = j.pipe {
                self.host.close(w);
            }
            if j.i + 1 == n {
                status = s;
            }
        }
        for (i, pid) in pids {
            let code = self.host.wait(pid);
            if i + 1 == n {
                status = code;
                // (128 and up: the kernel has already said why it was killed.)
                if code > 0 && code < 128 && self.quiet == 0 {
                    self.say_error(&alloc::format!("[{} exited with code {code}]", program_name(&cmds[i].words)));
                }
            }
        }
        self.status = status;
    }

    fn job(&mut self, c: &mut Cmd, stdin: u64, stdout: u64) -> i64 {
        let words = core::mem::take(&mut c.words);
        let before = (self.stdin, self.stdout);
        (self.stdin, self.stdout) = (stdin, stdout);
        let status = match core::mem::replace(&mut c.kind, Kind::Other) {
            Kind::Own(text) => self.script(&words, &text),
            Kind::Builtin => self.builtin(&words),
            Kind::Block(n) => {
                self.node(&n);
                self.status
            }
            _ => self.system(&words),
        };
        (self.stdin, self.stdout) = before;
        status
    }

    fn system(&mut self, words: &[String]) -> i64 {
        let Some(name) = words.first() else { return 0 };
        let line = if RAW.contains(&name.as_str()) { words.join(" ") } else { words.iter().map(|w| quote(w)).collect::<Vec<_>>().join(" ") };
        if self.stdout != CONSOLE {
            let out = self.stdout;
            self.host.to_end(out);
        }
        self.host.system(&line, self.stdout)
    }

    /// Runs one's own command or a script with these words as `$0`, `$1`, ...
    fn script(&mut self, words: &[String], text: &str) -> i64 {
        let name = last_name(&words[0]);
        if self.depth >= MAX_DEPTH {
            return self.fail(&alloc::format!("{name}: commands call each other too deeply"));
        }
        let nodes = match parse(text) {
            Ok(n) => n,
            Err(Wrong::Unfinished(what)) => return self.fail(&alloc::format!("{name}: {what} is missing at the end")),
            Err(Wrong::Text(t)) => return self.fail(&alloc::format!("{name}: {t}")),
        };
        self.depth += 1;
        self.quiet += 1;
        self.running.push(words[0].clone());
        let args = core::mem::replace(&mut self.args, words.to_vec());
        self.status = 0;
        self.run(&nodes);
        self.args = args;
        self.running.pop();
        self.quiet -= 1;
        self.depth -= 1;
        if matches!(self.flow, Some(Flow::Return | Flow::Break | Flow::Continue)) {
            self.flow = None;
        }
        self.status
    }

    // ---- What the shell does itself -----------------------------------------------------

    fn builtin(&mut self, words: &[String]) -> i64 {
        let args = &words[1..];
        let first = args.first().map_or("", |a| a.as_str());
        match words[0].as_str() {
            "true" => 0,
            "false" => 1,
            "echo" => {
                if first == "-n" {
                    let out = self.stdout;
                    self.put_bytes(out, args[1..].join(" ").as_bytes());
                } else {
                    self.say(&args.join(" "));
                }
                0
            }
            "pwd" => {
                let d = self.host.dir();
                self.say(&d);
                0
            }
            "cd" => {
                let dir = if args.is_empty() { String::from("/") } else { args.join(" ") };
                let r = self.host.change_dir(&dir);
                if r < 0 {
                    let why = self.host.error_text(r);
                    return self.fail(&alloc::format!("cd: {dir}: {why}"));
                }
                0
            }
            "exit" => {
                self.flow = Some(Flow::Exit(first.parse().unwrap_or(0)));
                0
            }
            "return" => {
                self.flow = Some(Flow::Return);
                first.parse().unwrap_or(self.status)
            }
            "break" | "continue" => {
                self.flow = Some(if words[0] == "break" { Flow::Break } else { Flow::Continue });
                0
            }
            "shift" => {
                if self.args.len() < 2 {
                    return 1;
                }
                self.args.remove(1);
                0
            }
            "set" => {
                let all: Vec<String> = self.vars.iter().map(|(k, v)| alloc::format!("{k}={}", quote(v))).collect();
                if args.is_empty() {
                    for l in all {
                        self.say(&l);
                    }
                    return 0;
                }
                if !is_name(first) {
                    return self.fail("usage: set NAME VALUE   (or NAME=VALUE); set alone lists them");
                }
                self.vars.insert(String::from(first), args[1..].join(" "));
                0
            }
            "unset" => {
                for a in args {
                    self.vars.remove(a);
                }
                0
            }
            "read" => self.read_line(args),
            "test" => self.test(args),
            "[" => match args.split_last() {
                Some((l, rest)) if l == "]" => self.test(rest),
                _ => {
                    self.say_error("[: the ] at the end is missing");
                    2
                }
            },
            "time" => {
                if args.is_empty() {
                    return self.fail("usage: time COMMAND");
                }
                let from = self.host.millis();
                let status = self.words(args.to_vec());
                let took = self.host.millis().saturating_sub(from);
                self.say_error(&alloc::format!("[{}.{:03} s]", took / 1000, took % 1000));
                status
            }
            "source" => match self.text_file(first) {
                Ok(text) => self.script(args, &text),
                Err(e) => {
                    let why = self.host.error_text(e);
                    self.fail(&alloc::format!("source: {first}: {why}"))
                }
            },
            "run" => self.run_program(args),
            "spawn" => {
                for a in args {
                    self.connected(&mut [Cmd { words: alloc::vec![a.clone()], kind: Kind::Other, stdin: None, stdout: None }], CONSOLE, CONSOLE, true, true);
                }
                self.status
            }
            "which" => self.which(args),
            "def" => self.define(args),
            "undef" => self.undefine(args),
            "commands" => self.commands_list(),
            "help" => self.help(first),
            _ => NOT_FOUND,
        }
    }

    /// Runs a command given as finished words.
    fn words(&mut self, words: Vec<String>) -> i64 {
        let kind = self.kind(&words[0]);
        let (stdin, stdout) = (self.stdin, self.stdout);
        self.connected(&mut [Cmd { words, kind, stdin: None, stdout: None }], stdin, stdout, false, true);
        self.status
    }

    /// `run PROGRAM`: also says how it ended.
    fn run_program(&mut self, args: &[String]) -> i64 {
        if args.is_empty() {
            return self.fail("usage: run PROGRAM [ARGUMENTS]");
        }
        let line = args.iter().map(|w| quote(w)).collect::<Vec<_>>().join(" ");
        let (stdin, stdout) = (self.stdin, self.stdout);
        let line = if tools::NAMES.contains(&args[0].as_str()) { alloc::format!("box {line}") } else { line };
        let pid = self.host.spawn(&line, stdin, stdout, false);
        let name = String::from(program_name(args));
        if pid == ENOENT {
            return self.fail("no such program (try 'progs', or give a path)");
        }
        if pid < 0 {
            let why = self.host.error_text(pid);
            return self.fail(&alloc::format!("nsh: {name}: {why}"));
        }
        let code = self.host.wait(pid as u64);
        self.say(&alloc::format!("[process {pid} ({name}) exited with code {code}]"));
        code
    }

    /// `read NAME...`: a line from the keyboard or the pipe; the last name gets what is left of it.
    fn read_line(&mut self, names: &[String]) -> i64 {
        if names.is_empty() || !names.iter().all(|n| is_name(n)) {
            return self.fail("usage: read NAME...");
        }
        let mut line = Vec::new();
        let mut any = false;
        if self.stdin == CONSOLE {
            let mut buf = alloc::vec![0u8; 1024];
            let n = self.host.read(0, &mut buf);
            any = n > 0;
            line.extend_from_slice(&buf[..n.max(0) as usize]);
        } else {
            let mut b = [0u8];
            while self.host.read(self.stdin, &mut b) == 1 {
                any = true;
                if b[0] == b'\n' {
                    break;
                }
                line.push(b[0]);
            }
        }
        let text = String::from_utf8_lossy(&line).trim_end_matches(['\n', '\r']).to_string();
        let mut rest = text.as_str();
        for (i, n) in names.iter().enumerate() {
            let v = if i + 1 == names.len() {
                rest.trim()
            } else {
                let (a, b) = rest.trim_start().split_once(char::is_whitespace).unwrap_or((rest.trim_start(), ""));
                rest = b;
                a
            };
            self.vars.insert(n.clone(), String::from(v));
        }
        !any as i64
    }

    fn test(&mut self, args: &[String]) -> i64 {
        let a: Vec<&str> = args.iter().map(|a| a.as_str()).collect();
        let number = |s: &str| s.trim().parse::<i64>().ok();
        let yes = match a.as_slice() {
            [] => false,
            ["!", rest @ ..] => {
                let rest: Vec<String> = rest.iter().map(|r| String::from(*r)).collect();
                match self.test(&rest) {
                    0 => false,
                    1 => true,
                    e => return e,
                }
            }
            ["-z", s] => s.is_empty(),
            ["-n", s] => !s.is_empty(),
            ["-e", p] => self.host.stat(p).is_ok(),
            ["-f", p] => self.host.stat(p).is_ok_and(|s| !s.1),
            ["-d", p] => self.host.stat(p).is_ok_and(|s| s.1),
            ["-s", p] => self.host.stat(p).is_ok_and(|s| s.0 > 0),
            [s] => !s.is_empty(),
            [x, "=" | "==", y] => x == y,
            [x, "!=", y] => x != y,
            [x, op @ ("-eq" | "-ne" | "-lt" | "-le" | "-gt" | "-ge"), y] => {
                let (Some(x), Some(y)) = (number(x), number(y)) else {
                    self.say_error(&alloc::format!("test: {op} compares whole numbers"));
                    return 2;
                };
                match *op {
                    "-eq" => x == y,
                    "-ne" => x != y,
                    "-lt" => x < y,
                    "-le" => x <= y,
                    "-gt" => x > y,
                    _ => x >= y,
                }
            }
            _ => {
                self.say_error("usage: test A = B, A != B, A -lt B (-le -gt -ge -eq -ne), -e FILE, -f FILE, -d FOLDER, -z TEXT, -n TEXT, ! ...");
                return 2;
            }
        };
        !yes as i64
    }

    fn which(&mut self, args: &[String]) -> i64 {
        let mut status = 0;
        for a in args {
            let text = match self.kind(a) {
                Kind::Builtin => alloc::format!("{a}: part of the shell"),
                Kind::Own(t) => alloc::format!("{a}: your own command: {}", first_line(&t)),
                Kind::Block(_) | Kind::Tool => alloc::format!("{a}: {}", tools::about(a).unwrap_or("a tool")),
                Kind::Other => match self.host.stat(&alloc::format!("/bin/{a}")) {
                    Ok(_) => alloc::format!("{a}: the program /bin/{a}"),
                    Err(_) => {
                        status = 1;
                        alloc::format!("{a}: not the shell's (maybe one of the system's: see help)")
                    }
                },
            };
            self.say(&text);
        }
        status
    }

    /// `def NAME COMMAND`: remembers a command.
    fn define(&mut self, args: &[String]) -> i64 {
        let Some((name, rest)) = args.split_first() else { return self.commands_list() };
        let text = rest.join(" ");
        let text = text.strip_prefix('=').map_or(text.as_str(), str::trim);
        if text.is_empty() {
            return match self.own(name) {
                Some(t) => {
                    self.say(t.trim_end());
                    0
                }
                None => self.fail("usage: def NAME COMMAND   for example: def pics ls /pictures"),
            };
        }
        if !tools::is_command_name(name) {
            return self.fail(&alloc::format!("def: '{name}' cannot be a name (use letters, digits, - and _)"));
        }
        if BUILTINS.contains(&name.as_str()) || KEYWORDS.contains(&name.as_str()) {
            return self.fail(&alloc::format!("def: {name} belongs to the shell itself"));
        }
        if let Err(Wrong::Text(t)) = parse(text) {
            return self.fail(&alloc::format!("def: {t}"));
        }
        // What is typed after the name goes to the command, unless it says itself where its words belong.
        let simple = !text.contains(['$', '|', ';', '&', '<', '>']);
        let text = if simple { alloc::format!("{text} \"$@\"\n") } else { alloc::format!("{text}\n") };
        let path = alloc::format!("{COMMANDS}/{name}");
        let fd = self.host.open(&path, WRITE | CREATE | TRUNCATE);
        let ok = fd >= 0 && self.host.write(fd as u64, text.as_bytes()) == text.len() as i64;
        if fd >= 0 {
            self.host.close(fd as u64);
        }
        if !ok {
            return self.fail(&alloc::format!("def: {path} cannot be written"));
        }
        self.say(&alloc::format!("{name} is a command now (saved as {path})"));
        0
    }

    fn undefine(&mut self, args: &[String]) -> i64 {
        let mut status = if args.is_empty() { self.fail("usage: undef NAME") } else { 0 };
        for a in args {
            let gone = tools::is_command_name(a) && ["", ".nsh", ".txt", ".sh"].iter().any(|end| self.host.remove(&alloc::format!("{COMMANDS}/{a}{end}")) >= 0);
            if gone {
                self.say(&alloc::format!("{a} is gone"));
            } else {
                status = self.fail(&alloc::format!("undef: there is no command of yours called {a}"));
            }
        }
        status
    }

    fn commands_list(&mut self) -> i64 {
        let mut list = self.host.list(COMMANDS).unwrap_or_default();
        list.retain(|e| !e.dir);
        list.sort_by(|a, b| a.name.cmp(&b.name));
        if list.is_empty() {
            self.say("You have no commands of your own yet. Make one: def pics ls /pictures");
        }
        for e in list {
            let t = self.text_file(&alloc::format!("{COMMANDS}/{}", e.name)).unwrap_or_default();
            let name = e.name.rsplit_once('.').map_or(e.name.as_str(), |(n, _)| n);
            self.say(&alloc::format!("  {name:<12} {}", first_line(&t)));
        }
        0
    }

    fn help(&mut self, what: &str) -> i64 {
        match what {
            "" => {
                for l in HELP.lines() {
                    self.say(l);
                }
                self.system(&[String::from("help")])
            }
            "tools" => {
                for (name, about) in tools::TOOLS {
                    self.say(&alloc::format!("  {name:<9} {about}"));
                }
                0
            }
            "custom" | "commands" | "def" => {
                for l in HELP_CUSTOM.lines() {
                    self.say(l);
                }
                0
            }
            "script" | "scripts" => {
                for l in HELP_SCRIPT.lines() {
                    self.say(l);
                }
                0
            }
            name => match tools::about(name) {
                Some(a) => {
                    self.say(&alloc::format!("{name} {a}"));
                    0
                }
                None => {
                    let words = [String::from("help"), String::from(name)];
                    self.system(&words)
                }
            },
        }
    }
}

/// The first line that says something, not too long.
fn first_line(text: &str) -> String {
    let l = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    if l.chars().count() > 56 { l.chars().take(53).chain("...".chars()).collect() } else { String::from(l) }
}

const HELP: &str = "\
nsh, the Nova shell (a user program). More: help tools, help custom, help scripts
  cd [DIR], pwd, echo TEXT, run PROGRAM [ARGS], spawn P1 P2 ..., exit
  PROGRAM [ARGS]      run a program and wait for it (ls, cat, grep, sort, ...)
  A | B | C           feed one into the next: ls /bin | grep e | wc
  A > FILE, >> FILE   write what A prints to a file, or add to it; < FILE reads
  A && B, A || B, A; B   B if A worked, if it did not, or in any case
  COMMAND &           run it in the background
  *.txt  $NAME  $(A)  $((2 * 3))   files, variables, what A prints, arithmetic
  def NAME COMMAND    make a command of your own; commands lists them
  time A, which NAME, test, read NAME, NAME=VALUE, set, source FILE
  Tab completes names; Up and Down bring back what you typed";

const HELP_CUSTOM: &str = "\
Commands of your own are text files in /commands. Three ways to make one:
  def pics ls /pictures           one line; what you type after pics is added
  def find-in cat $1 | grep $2    $1, $2 ... are the words you type, $@ all of them
  edit pics                       write it in Notes, as many lines as you like
Files put into NOVA\\Commands on the stick are there at every start.
A command called 'startup' runs when the Terminal starts.
  commands   lists them      def pics   shows one      undef pics   deletes one";

const HELP_SCRIPT: &str = "\
  if test -e notes.txt; then cat notes.txt; else echo none; fi
  for f in *.txt; do echo $f; wc $f; done
  while read line; do echo \"> $line\"; done
  repeat 3; do echo hello; sleep 500; done
  n=1; n=$((n + 1)); echo $n         variables and arithmetic
  echo \"$PWD has $(ls | wc)\"         what another command prints
Words: $1 $2 ... $@ (all) $# (how many) $? (0 if the last one worked) $RANDOM
Also: break, continue, return N, shift, # comments. Ctrl+C stops a loop.";

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::VecDeque;

    /// A pretend system: files in memory, programs that run at once when they are waited for.
    #[derive(Default)]
    struct Fake {
        files: BTreeMap<String, Vec<u8>>,
        dirs: Vec<String>,
        cwd: String,
        fds: BTreeMap<u64, Fd>,
        next: u64,
        /// (command, stdin, stdout) of programs started and not run yet.
        started: VecDeque<(u64, String, u64, u64)>,
        codes: BTreeMap<u64, i64>,
        pipes: BTreeMap<u64, Vec<u8>>,
        console: String,
        errors: String,
        keys: VecDeque<String>,
        stop_after: Option<u32>,
    }

    #[derive(Clone)]
    enum Fd {
        File(String, usize),
        In(u64),
        Out(u64),
    }

    impl Fake {
        fn path(&self, p: &str) -> String {
            let full = if p.starts_with('/') { String::from(p) } else { alloc::format!("{}/{p}", self.cwd) };
            let mut parts: Vec<&str> = Vec::new();
            for x in full.split('/') {
                match x {
                    "" | "." => {}
                    ".." => {
                        parts.pop();
                    }
                    x => parts.push(x),
                }
            }
            alloc::format!("/{}", parts.join("/"))
        }

        fn take(&mut self, fd: Option<Fd>) -> Vec<u8> {
            match fd {
                Some(Fd::File(p, at)) => self.files[&p][at..].to_vec(),
                Some(Fd::In(p)) => self.pipes.remove(&p).unwrap_or_default(),
                _ => Vec::new(),
            }
        }

        fn give(&mut self, fd: Option<Fd>, data: &[u8]) {
            match fd {
                Some(Fd::File(p, at)) => {
                    let f = self.files.get_mut(&p).unwrap();
                    f.truncate(at);
                    f.extend_from_slice(data);
                }
                Some(Fd::Out(p)) => self.pipes.entry(p).or_default().extend_from_slice(data),
                _ => self.console.push_str(core::str::from_utf8(data).unwrap()),
            }
        }
    }

    struct Tool<'a>(&'a mut Fake, Option<Vec<u8>>, Vec<u8>);

    impl tools::Io for Tool<'_> {
        fn input(&mut self) -> Vec<u8> {
            self.1.take().unwrap_or_default()
        }
        fn out(&mut self, data: &[u8]) {
            self.2.extend_from_slice(data);
        }
        fn error(&mut self, text: &str) {
            self.0.errors.push_str(text);
        }
        fn file(&mut self, path: &str) -> Result<Vec<u8>, String> {
            let p = self.0.path(path);
            self.0.files.get(&p).cloned().ok_or(String::from("no such file or directory"))
        }
        fn save(&mut self, path: &str, data: &[u8], _: bool) -> Result<(), String> {
            let p = self.0.path(path);
            self.0.files.insert(p, data.to_vec());
            Ok(())
        }
        fn list(&mut self, path: &str) -> Result<Vec<Entry>, String> {
            Host::list(self.0, path).map_err(|_| String::from("not a directory"))
        }
        fn stat(&mut self, path: &str) -> Result<(u64, bool), String> {
            Host::stat(self.0, path).map_err(|_| String::from("no such file or directory"))
        }
    }

    impl Host for Fake {
        fn spawn(&mut self, command: &str, stdin: u64, stdout: u64, _: bool) -> i64 {
            let name = crate::split(command).remove(0);
            if !["box", "cat7", "stdin"].contains(&name.as_str()) {
                return ENOENT;
            }
            self.next += 1;
            // Give the child its own copies, as the kernel does.
            let (i, o) = (1000 + self.next * 2, 1001 + self.next * 2);
            for (to, from) in [(i, stdin), (o, stdout)] {
                if let Some(fd) = self.fds.get(&from).cloned() {
                    self.fds.insert(to, fd);
                }
            }
            self.started.push_back((self.next, String::from(command), i, o));
            self.next as i64
        }
        fn wait(&mut self, pid: u64) -> i64 {
            if let Some((p, command, i, o)) = self.started.iter().position(|s| s.0 == pid).and_then(|at| self.started.remove(at)) {
                let words = crate::split(&command);
                let (stdin, stdout) = (self.fds.remove(&i), self.fds.remove(&o));
                let data = self.take(stdin);
                let (code, out) = match words[0].as_str() {
                    "cat7" => (7, Vec::new()),
                    "stdin" => (0, data),
                    _ => {
                        let mut t = Tool(self, Some(data), Vec::new());
                        let code = tools::run(&words[1], &words[2..], &mut t);
                        (code, t.2)
                    }
                };
                self.give(stdout, &out);
                self.codes.insert(p, code);
            }
            self.codes.remove(&pid).unwrap_or(-10)
        }
        fn pipe(&mut self) -> Result<(u64, u64), i64> {
            self.next += 1;
            let p = self.next;
            self.fds.insert(100_000 + p * 2, Fd::In(p));
            self.fds.insert(100_001 + p * 2, Fd::Out(p));
            Ok((100_000 + p * 2, 100_001 + p * 2))
        }
        fn open(&mut self, path: &str, flags: u64) -> i64 {
            let p = self.path(path);
            if flags & CREATE != 0 && !self.files.contains_key(&p) || flags & TRUNCATE != 0 {
                self.files.insert(p.clone(), Vec::new());
            }
            if !self.files.contains_key(&p) {
                return ENOENT;
            }
            self.next += 1;
            self.fds.insert(200_000 + self.next, Fd::File(p, 0));
            200_000 + self.next as i64
        }
        fn close(&mut self, fd: u64) {
            assert!(self.fds.remove(&fd).is_some(), "closed twice: {fd}");
        }
        fn to_end(&mut self, fd: u64) {
            if let Some(Fd::File(p, at)) = self.fds.get_mut(&fd) {
                *at = self.files[p].len();
            }
        }
        fn read(&mut self, fd: u64, buf: &mut [u8]) -> i64 {
            if fd == 0 {
                let Some(k) = self.keys.pop_front() else { return 0 };
                buf[..k.len()].copy_from_slice(k.as_bytes());
                return k.len() as i64;
            }
            let Some(Fd::File(p, at)) = self.fds.get_mut(&fd) else { panic!("the shell reads files only") };
            let f = &self.files[p][*at..];
            let n = f.len().min(buf.len());
            buf[..n].copy_from_slice(&f[..n]);
            *at += n;
            n as i64
        }
        fn write(&mut self, fd: u64, data: &[u8]) -> i64 {
            match fd {
                1 => self.console.push_str(core::str::from_utf8(data).unwrap()),
                2 => self.errors.push_str(core::str::from_utf8(data).unwrap()),
                _ => {
                    let f = self.fds.get(&fd).cloned();
                    self.give(f, data);
                }
            }
            data.len() as i64
        }
        fn system(&mut self, command: &str, out: u64) -> i64 {
            let words = crate::split(command);
            match words[0].as_str() {
                "mem" | "write" => {
                    let fd = self.fds.get(&out).cloned();
                    self.give(fd, alloc::format!("<{command}>\n").as_bytes());
                    0
                }
                "bad" => 1,
                _ => {
                    self.errors.push_str("unknown command\n");
                    127
                }
            }
        }
        fn list(&mut self, path: &str) -> Result<Vec<Entry>, i64> {
            let p = self.path(path);
            if p != "/" && !self.dirs.contains(&p) {
                return Err(-20);
            }
            let base = if p == "/" { String::from("/") } else { alloc::format!("{p}/") };
            let inside = |f: &String| f.strip_prefix(&base).filter(|r| !r.is_empty() && !r.contains('/')).map(String::from);
            let mut v: Vec<Entry> = self.files.iter().filter_map(|(f, d)| inside(f).map(|name| Entry { name, dir: false, size: d.len() as u64 })).collect();
            v.extend(self.dirs.iter().filter_map(|d| inside(d).map(|name| Entry { name, dir: true, size: 0 })));
            Ok(v)
        }
        fn stat(&mut self, path: &str) -> Result<(u64, bool), i64> {
            let p = self.path(path);
            if p == "/" || self.dirs.contains(&p) {
                return Ok((0, true));
            }
            self.files.get(&p).map(|f| (f.len() as u64, false)).ok_or(ENOENT)
        }
        fn remove(&mut self, path: &str) -> i64 {
            let p = self.path(path);
            if self.files.remove(&p).is_some() { 0 } else { ENOENT }
        }
        fn change_dir(&mut self, path: &str) -> i64 {
            let p = self.path(path);
            if p != "/" && !self.dirs.contains(&p) {
                return ENOENT;
            }
            self.cwd = p;
            0
        }
        fn dir(&mut self) -> String {
            self.cwd.clone()
        }
        fn interrupted(&mut self) -> bool {
            match &mut self.stop_after {
                Some(0) => true,
                Some(n) => {
                    *n -= 1;
                    false
                }
                None => false,
            }
        }
        fn millis(&mut self) -> u64 {
            1234
        }
        fn error_text(&self, _: i64) -> &'static str {
            "no such file or directory"
        }
    }

    fn shell() -> Shell<Fake> {
        let mut f = Fake { cwd: String::from("/docs"), ..Fake::default() };
        for d in ["/docs", "/docs/sub", "/commands", "/tmp", "/bin"] {
            f.dirs.push(String::from(d));
        }
        for (n, t) in [("/docs/a.txt", "one\ntwo\n"), ("/docs/b.txt", "three\n"), ("/docs/my file", "x\n"), ("/docs/sub/c.txt", "c\n")] {
            f.files.insert(String::from(n), t.as_bytes().to_vec());
        }
        Shell::new(f)
    }

    /// Runs lines in a fresh shell; what was printed, and the errors.
    fn go(text: &str) -> (String, String) {
        let mut s = shell();
        s.line(text).unwrap();
        assert!(s.host.fds.is_empty(), "left open after {text}");
        assert!(!s.host.files.keys().any(|k| k.starts_with("/tmp/")), "left in /tmp after {text}");
        (s.host.console, s.host.errors)
    }

    fn out(text: &str) -> String {
        let (o, e) = go(text);
        assert_eq!(e, "", "{text}");
        o
    }

    #[test]
    fn words_become_what_they_mean() {
        assert_eq!(out("echo a  'b  c' \"d $HOME\" \\$x"), "a b  c d /documents $x\n");
        assert_eq!(out("x='1 2'; echo $x \"$x\" ${x}3 '$x'"), "1 2 1 2 1 23 $x\n");
        assert_eq!(out("echo *.txt */c.* \"*.txt\" *.none sub/?.txt"), "a.txt b.txt sub/c.txt *.txt *.none sub/c.txt\n");
        assert_eq!(out("echo $((2 + 3 * 4)) $PWD $# $?"), "14 /docs 0 0\n");
        assert_eq!(out("n=4; n=$((n * 2)); n=$(($n + 1)); echo $n"), "9\n");
        assert_eq!(out("echo \"$(echo in; echo side)\" $(cat a.txt)"), "in\nside one two\n");
        assert_eq!(out("echo; echo ''; echo a$nothing"), "\n\na\n");
    }

    #[test]
    fn pipes_and_files() {
        assert_eq!(out("cat a.txt | sort | head -1"), "one\n");
        assert_eq!(out("cat a.txt b.txt | grep t | wc"), "2 lines, 2 words, 10 bytes\n");
        assert_eq!(out("mem | grep mem"), "<mem>\n");
        assert_eq!(out("echo hello | stdin"), "hello\n");
        assert_eq!(out("echo 1 > n; echo 2 >> n; mem >> n; cat a.txt >> n; cat < n"), "1\n2\n<mem>\none\ntwo\n");
        assert_eq!(out("cat a.txt | while read x; do echo \"-$x\"; done | sort -r | head -1"), "-two\n");
        assert_eq!(out("while read x; do echo $x; done < a.txt; for i in 1 2; do echo $i; done > n; cat n"), "one\ntwo\n1\n2\n");
        assert!(matches!(shell().line("cat a.txt | while read x"), Err(Wrong::Unfinished(_))));
    }

    #[test]
    fn exit_codes_decide() {
        assert_eq!(out("true && echo a || echo b; false && echo c || echo d"), "a\nd\n");
        assert_eq!(out("if grep three a.txt; then echo yes; elif grep three b.txt; then echo no; fi"), "three\nno\n");
        let (o, e) = go("cat7; echo $?; if cat7; then echo x; fi; ls | grep zzz");
        assert_eq!((o.as_str(), e.as_str()), ("7\n", "[cat7 exited with code 7]\n[grep exited with code 1]\n"));
        let (o, e) = go("nonsense a b; echo $?");
        assert_eq!((o.as_str(), e.as_str()), ("127\n", "unknown command\n"));
        assert_eq!(out("test 3 -lt 12 && echo less; [ a = b ] || echo other; test ! -e nope && test -d sub && echo ok"), "less\nother\nok\n");
    }

    #[test]
    fn loops() {
        assert_eq!(out("for f in *.txt; do echo \"file $f\"; done"), "file a.txt\nfile b.txt\n");
        assert_eq!(out("i=0; while test $i -lt 9; do i=$(($i + 1)); if test $i = 2; then continue; fi; if test $i = 4; then break; fi; echo $i; done"), "1\n3\n");
        assert_eq!(out("repeat 3; do echo -n x; done; echo"), "xxx\n");
        // A loop without an end can be stopped.
        let mut s = shell();
        s.host.stop_after = Some(20);
        s.line("while true; do echo x; done; echo after").unwrap();
        assert!(s.host.console.starts_with("x\nx\n") && !s.host.console.contains("after"));
        assert_eq!(s.host.errors, "^C\n");
    }

    #[test]
    fn own_commands() {
        let mut s = shell();
        let mut run = |t: &str| {
            s.host.console.clear();
            s.host.errors.clear();
            let r = s.line(t);
            assert!(r.is_ok(), "{t}: {r:?}");
            alloc::format!("{}{}", s.host.console, s.host.errors)
        };
        assert_eq!(run("def show cat"), "show is a command now (saved as /commands/show)\n");
        assert_eq!(run("show b.txt"), "three\n");
        assert_eq!(run("show 'my file' b.txt | sort"), "three\nx\n");
        run("def find-in cat $1 | grep $2 | head -1");
        assert_eq!(run("find-in a.txt o"), "one\n");
        assert_eq!(run("def find-in"), "cat $1 | grep $2 | head -1\n");
        // A command may dress up the one it is named after.
        run("def cat echo before; cat $1");
        assert_eq!(run("cat b.txt"), "before\nthree\n");
        assert_eq!(run("undef cat"), "cat is gone\n");
        assert_eq!(run("commands"), "  find-in      cat $1 | grep $2 | head -1\n  show         cat \"$@\"\n");
        assert!(run("def cd echo no").contains("belongs to the shell"));
        assert!(run("def a/b echo no").contains("cannot be a name"));
        assert!(run("undef nothing").contains("no command of yours"));
        // Scripts of several lines, from Windows, reading what is piped in; and one that calls itself in a circle.
        s.host.files.insert(String::from("/commands/number.txt"), b"n=0\r\n# count\r\nwhile read line; do\r\n  n=$(($n + 1))\r\n  echo \"$n: $line ($# $1)\"\r\ndone\r\nreturn 5\r\n".to_vec());
        s.host.files.insert(String::from("/commands/ping1"), b"pong1".to_vec());
        s.host.files.insert(String::from("/commands/pong1"), b"ping1".to_vec());
        s.host.console.clear();
        s.host.errors.clear();
        s.line("cat a.txt | number 'x y'; echo $?; ping1").unwrap();
        assert_eq!(s.host.console, "1: one (1 x y)\n2: two (1 x y)\n5\n");
        assert_eq!(s.host.errors, "unknown command\n");
        assert!(s.host.fds.is_empty());
    }

    #[test]
    fn the_rest_of_the_builtins() {
        let mut s = shell();
        s.host.keys.push_back(String::from("Ada Lovelace King\n"));
        s.line("read first rest; echo \"$rest, $first\"; cd sub; pwd; echo *; which cat cd nope; exit 3").map(|c| assert_eq!(c, Some(3))).unwrap();
        assert!(s.host.console.starts_with("Lovelace King, Ada\n/docs/sub\nc.txt\ncat: "), "{}", s.host.console);
        assert!(s.host.console.contains("cd: part of the shell") && s.host.console.contains("nope: not the shell's"));
        assert_eq!(go("cd nowhere").1, "cd: nowhere: no such file or directory\n");
        assert_eq!(go("cat < nowhere").1, "nsh: nowhere: no such file or directory\n");
        assert_eq!(out("run stdin"), "[process 1 (stdin) exited with code 0]\n");
        assert_eq!(out("write f it is"), "<write f it is>\n", "the text goes there as it is");
        // Help for everything the shell has.
        assert!(out("help custom").contains("def pics") && out("help tools").contains("sort") && out("help scripts").contains("for f in"));
    }

    #[test]
    fn stars() {
        let p = |s: &str| s.chars().map(|c| (c, false)).collect::<Vec<_>>();
        let n = |s: &str| s.chars().collect::<Vec<_>>();
        for (pat, name, yes) in [("*", "", true), ("*a*b", "xaxbab", true), ("a?c", "abc", true), ("a?c", "ac", false), ("*.txt", "a.txt.bak", false), ("a*", "b", false)] {
            assert_eq!(fits(&p(pat), &n(name)), yes, "{pat} {name}");
        }
        // Many stars do not take forever.
        assert!(!fits(&p(&"*a".repeat(30)), &n(&"a".repeat(2000)[..29])));
    }
}
