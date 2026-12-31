//! From text to commands.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

/// A piece of a word. The flag says whether it was in double quotes (then it stays one piece and `*` is a star).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    Text(String, bool),
    /// `$NAME`, `${NAME}`, `$1`, `$@`, `$#`, `$?`.
    Var(String, bool),
    /// `$(commands)`: what they print.
    Run(Vec<Node>, bool),
    /// `$((arithmetic))`.
    Math(Word),
}

pub type Word = Vec<Part>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Redirect {
    /// `< FILE`
    In,
    /// `> FILE`
    Out,
    /// `>> FILE`
    Append,
}

/// One program of a pipeline.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stage {
    pub words: Vec<Word>,
    /// `if`, `for`, `while` or `repeat` instead of words.
    pub block: Option<Box<Node>>,
    pub redirects: Vec<(Redirect, Word)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    Pipe { stages: Vec<Stage>, background: bool },
    /// `a && b` (true) or `a || b`.
    Both(Box<Node>, bool, Box<Node>),
    /// The conditions with what belongs to each, and `else`.
    If(Vec<(Vec<Node>, Vec<Node>)>, Vec<Node>),
    For(String, Vec<Word>, Vec<Node>),
    While(Vec<Node>, Vec<Node>),
    Repeat(Word, Vec<Node>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Wrong {
    /// The text ends in the middle of something: more lines could complete it.
    Unfinished(&'static str),
    Text(String),
}

fn wrong<T>(s: &str) -> Result<T, Wrong> {
    Err(Wrong::Text(String::from(s)))
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    Word(Word),
    Op(&'static str),
}

/// Words that only belong inside `if`, `for`, `while` and `repeat`.
const INNER: [&str; 6] = ["then", "elif", "else", "fi", "do", "done"];
const OPS: [&str; 9] = ["&&", "||", ">>", "|", "&", ";", "\n", ">", "<"];
/// Blocks inside blocks, and commands inside `$( )`.
const MAX_DEPTH: u32 = 30;

struct Lexer {
    s: Vec<char>,
    at: usize,
    depth: u32,
}

pub fn is_name(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

impl Lexer {
    fn peek(&self) -> Option<char> {
        self.s.get(self.at).copied()
    }

    fn starts(&self, what: &str) -> bool {
        what.chars().enumerate().all(|(i, c)| self.s.get(self.at + i) == Some(&c))
    }

    fn tokens(mut self) -> Result<Vec<Token>, Wrong> {
        let mut out: Vec<Token> = Vec::new();
        'next: loop {
            while self.peek().is_some_and(|c| c == ' ' || c == '\t' || c == '\r') || self.starts("\\\n") {
                self.at += if self.peek() == Some('\\') { 2 } else { 1 };
            }
            let Some(c) = self.peek() else { return Ok(out) };
            if c == '#' {
                while self.peek().is_some_and(|c| c != '\n') {
                    self.at += 1;
                }
                continue;
            }
            for op in OPS {
                if self.starts(op) {
                    self.at += op.len();
                    out.push(Token::Op(op));
                    continue 'next;
                }
            }
            let first = match out.last() {
                None => true,
                Some(Token::Op(o)) => !matches!(*o, ">" | ">>" | "<"),
                Some(Token::Word(w)) => INNER.iter().any(|k| is_plain(w, k)),
            };
            let w = self.word()?;
            // `def NAME ...`: the rest of the line is the command to remember, just as it stands.
            let def = first && is_plain(&w, "def");
            out.push(Token::Word(w));
            if def {
                let line: String = self.s[self.at..].iter().take_while(|c| **c != '\n').collect();
                self.at += line.chars().count();
                let (name, text) = line.trim().split_once([' ', '\t']).unwrap_or((line.trim(), ""));
                for t in [name, text.trim()] {
                    if !t.is_empty() {
                        out.push(Token::Word(alloc::vec![Part::Text(String::from(t), true)]));
                    }
                }
            }
        }
    }

    /// The name after a `$`; `None` if it is just a dollar sign.
    fn variable(&mut self) -> Result<Option<String>, Wrong> {
        let Some(c) = self.peek() else { return Ok(None) };
        if c == '{' {
            let rest: String = self.s[self.at + 1..].iter().take_while(|c| **c != '}').collect();
            self.at += rest.chars().count() + 2;
            if self.at > self.s.len() {
                return Err(Wrong::Unfinished("}"));
            }
            return Ok(Some(rest));
        }
        if matches!(c, '@' | '*' | '#' | '?') || c.is_ascii_digit() {
            self.at += 1;
            return Ok(Some(String::from(c)));
        }
        let name: String = self.s[self.at..].iter().take_while(|c| c.is_ascii_alphanumeric() || **c == '_').collect();
        self.at += name.len();
        Ok(Some(name).filter(|n| !n.is_empty()))
    }

    /// What is after a `$`.
    fn dollar(&mut self, quoted: bool) -> Result<Part, Wrong> {
        if self.peek() != Some('(') {
            return Ok(self.variable()?.map_or(Part::Text(String::from("$"), quoted), |n| Part::Var(n, quoted)));
        }
        // Up to the parenthesis that closes this one.
        let from = self.at + 1;
        let (mut open, mut quote) = (0, None);
        loop {
            let Some(c) = self.peek() else { return Err(Wrong::Unfinished(")")) };
            self.at += 1;
            match (quote, c) {
                (Some(q), _) if q == c => quote = None,
                (Some('"') | None, '\\') => self.at += 1,
                (Some(_), _) => {}
                (None, '\'' | '"') => quote = Some(c),
                (None, '(') => open += 1,
                (None, ')') => open -= 1,
                _ => {}
            }
            if open == 0 {
                break;
            }
        }
        let inside: String = self.s[from..self.at - 1].iter().collect();
        if self.depth >= MAX_DEPTH {
            return wrong("too many commands inside each other");
        }
        if let Some(math) = inside.strip_prefix('(').and_then(|m| m.strip_suffix(')')) {
            let mut l = Lexer { s: math.chars().collect(), at: 0, depth: self.depth + 1 };
            return Ok(Part::Math(l.quoted(None)?));
        }
        Ok(Part::Run(parse_at(&inside, self.depth + 1)?, quoted))
    }

    /// Text in double quotes up to `end`, or (for arithmetic) all there is.
    fn quoted(&mut self, end: Option<char>) -> Result<Word, Wrong> {
        let (mut w, mut text) = (Word::new(), String::new());
        loop {
            let c = match self.peek() {
                None if end.is_none() => break,
                None => return Err(Wrong::Unfinished("\"")),
                Some(c) => c,
            };
            self.at += 1;
            match c {
                _ if Some(c) == end => break,
                '\\' if self.peek().is_some_and(|n| matches!(n, '"' | '\\' | '$' | '`')) => {
                    text.extend(self.peek());
                    self.at += 1;
                }
                '$' => {
                    w.push(Part::Text(core::mem::take(&mut text), true));
                    w.push(self.dollar(true)?);
                }
                _ => text.push(c),
            }
        }
        // (An empty "" is still a word.)
        w.push(Part::Text(text, true));
        Ok(w)
    }

    fn word(&mut self) -> Result<Word, Wrong> {
        let (mut w, mut text) = (Word::new(), String::new());
        while let Some(c) = self.peek() {
            if c.is_whitespace() || matches!(c, ';' | '|' | '&' | '<' | '>') {
                break;
            }
            self.at += 1;
            if !matches!(c, '\'' | '"' | '\\' | '$') {
                text.push(c);
                continue;
            }
            if !text.is_empty() {
                w.push(Part::Text(core::mem::take(&mut text), false));
            }
            match c {
                '\'' => {
                    let inside: String = self.s[self.at..].iter().take_while(|c| **c != '\'').collect();
                    self.at += inside.chars().count() + 1;
                    if self.at > self.s.len() {
                        return Err(Wrong::Unfinished("'"));
                    }
                    w.push(Part::Text(inside, true));
                }
                '"' => w.extend(self.quoted(Some('"'))?),
                '\\' => {
                    let Some(n) = self.peek() else { return Err(Wrong::Unfinished("the next line")) };
                    self.at += 1;
                    w.push(Part::Text(String::from(n), true));
                }
                _ => w.push(self.dollar(false)?),
            }
        }
        if !text.is_empty() {
            w.push(Part::Text(text, false));
        }
        Ok(w)
    }
}

/// Is this word just `text`, written without quotes?
fn is_plain(w: &Word, text: &str) -> bool {
    matches!(w.as_slice(), [Part::Text(t, false)] if t == text)
}

struct Parser {
    t: Vec<Token>,
    at: usize,
    depth: u32,
}

pub fn parse(text: &str) -> Result<Vec<Node>, Wrong> {
    parse_at(text, 0)
}

fn parse_at(text: &str, depth: u32) -> Result<Vec<Node>, Wrong> {
    let t = Lexer { s: text.chars().collect(), at: 0, depth }.tokens()?;
    let mut p = Parser { t, at: 0, depth };
    p.list(&[])
}

impl Parser {
    fn op(&self, op: &str) -> bool {
        matches!(self.t.get(self.at), Some(Token::Op(o)) if *o == op)
    }

    fn key(&self, k: &str) -> bool {
        matches!(self.t.get(self.at), Some(Token::Word(w)) if is_plain(w, k))
    }

    fn eat(&mut self, k: &str) -> bool {
        let yes = self.key(k);
        self.at += yes as usize;
        yes
    }

    fn separators(&mut self) {
        while self.op(";") || self.op("\n") {
            self.at += 1;
        }
    }

    /// Commands up to one of the words in `stop` (which is left there), or to the end if there are none.
    fn list(&mut self, stop: &[&'static str]) -> Result<Vec<Node>, Wrong> {
        let mut out = Vec::new();
        loop {
            self.separators();
            if self.at == self.t.len() {
                return stop.last().map_or(Ok(out), |s| Err(Wrong::Unfinished(s)));
            }
            if stop.iter().any(|s| self.key(s)) {
                return Ok(out);
            }
            let mut left = self.command()?;
            while self.op("&&") || self.op("||") {
                let and = self.op("&&");
                self.at += 1;
                while self.op("\n") {
                    self.at += 1;
                }
                if self.at == self.t.len() {
                    return Err(Wrong::Unfinished("a command"));
                }
                left = Node::Both(Box::new(left), and, Box::new(self.command()?));
            }
            let background = matches!(left, Node::Pipe { background: true, .. });
            if !(background || self.at == self.t.len() || self.op(";") || self.op("\n")) {
                return wrong("; or a new line is missing");
            }
            out.push(left);
        }
    }

    /// `do ... done`.
    fn body(&mut self) -> Result<Vec<Node>, Wrong> {
        self.separators();
        if self.at == self.t.len() {
            return Err(Wrong::Unfinished("do"));
        }
        if !self.eat("do") {
            return wrong("'do' is missing");
        }
        let b = self.list(&["done"])?;
        self.at += 1;
        Ok(b)
    }

    fn command(&mut self) -> Result<Node, Wrong> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return wrong("too many commands inside each other");
        }
        let n = self.pipeline();
        self.depth -= 1;
        n
    }

    fn block(&mut self) -> Result<Option<Node>, Wrong> {
        if self.eat("if") {
            let mut branches = Vec::new();
            loop {
                let cond = self.list(&["then"])?;
                self.at += 1;
                let body = self.list(&["elif", "else", "fi"])?;
                branches.push((cond, body));
                if self.eat("elif") {
                    continue;
                }
                let other = if self.eat("else") { self.list(&["fi"])? } else { Vec::new() };
                self.at += 1;
                return Ok(Some(Node::If(branches, other)));
            }
        }
        if self.eat("while") {
            let cond = self.list(&["do"])?;
            return Ok(Some(Node::While(cond, self.body()?)));
        }
        if self.eat("repeat") {
            let Some(Token::Word(n)) = self.t.get(self.at).cloned() else { return wrong("usage: repeat TIMES; do COMMANDS; done") };
            self.at += 1;
            return Ok(Some(Node::Repeat(n, self.body()?)));
        }
        if self.eat("for") {
            const USAGE: &str = "usage: for NAME in WORDS; do COMMANDS; done";
            let name = match self.t.get(self.at) {
                Some(Token::Word(w)) => match w.as_slice() {
                    [Part::Text(t, false)] if is_name(t) => t.clone(),
                    _ => return wrong(USAGE),
                },
                _ => return wrong(USAGE),
            };
            self.at += 1;
            if !self.eat("in") {
                return wrong(USAGE);
            }
            let mut words = Vec::new();
            while let Some(Token::Word(w)) = self.t.get(self.at) {
                words.push(w.clone());
                self.at += 1;
            }
            return Ok(Some(Node::For(name, words, self.body()?)));
        }
        if let Some(k) = INNER.iter().find(|k| self.key(k)) {
            return wrong(&alloc::format!("'{k}' does not belong here"));
        }
        Ok(None)
    }

    fn pipeline(&mut self) -> Result<Node, Wrong> {
        let mut stages = Vec::new();
        loop {
            let mut s = Stage { block: self.block()?.map(Box::new), ..Stage::default() };
            loop {
                match self.t.get(self.at) {
                    Some(Token::Word(w)) if s.block.is_none() => s.words.push(w.clone()),
                    Some(Token::Op(o @ ("<" | ">" | ">>"))) => {
                        let kind = match *o {
                            "<" => Redirect::In,
                            ">" => Redirect::Out,
                            _ => Redirect::Append,
                        };
                        self.at += 1;
                        let Some(Token::Word(w)) = self.t.get(self.at) else { return wrong(&alloc::format!("a file name is missing after {o}")) };
                        s.redirects.push((kind, w.clone()));
                    }
                    _ => break,
                }
                self.at += 1;
            }
            if s.words.is_empty() && s.block.is_none() {
                return wrong(if self.op("|") || !stages.is_empty() { "empty command in the pipeline" } else { "a command is missing" });
            }
            stages.push(s);
            if !self.op("|") {
                break;
            }
            self.at += 1;
        }
        if let [Stage { block, redirects, .. }] = stages.as_mut_slice()
            && redirects.is_empty()
            && let Some(b) = block.take()
        {
            return Ok(*b);
        }
        let background = self.op("&");
        self.at += background as usize;
        Ok(Node::Pipe { stages, background })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> Word {
        alloc::vec![Part::Text(String::from(s), false)]
    }

    #[test]
    fn plain_commands_and_pipelines() {
        let n = parse("ls /bin | grep e > out; echo hi &").unwrap();
        let Node::Pipe { stages, background: false } = &n[0] else { panic!("{n:?}") };
        assert_eq!(stages[0].words, [text("ls"), text("/bin")]);
        assert_eq!(stages[1].redirects, [(Redirect::Out, text("out"))]);
        assert!(matches!(&n[1], Node::Pipe { background: true, .. }));
        assert_eq!(parse("  # nothing\n\n").unwrap(), []);
    }

    #[test]
    fn unfinished_is_not_wrong() {
        for s in ["echo 'a", "echo \"a", "echo $(ls", "if true", "if true; then echo a", "for x in a b", "for x in a; do echo $x", "while true; do", "repeat 3", "true &&", "echo ${a", "echo a\\"] {
            assert!(matches!(parse(s), Err(Wrong::Unfinished(_))), "{s}: {:?}", parse(s));
        }
        for s in ["| grep a", "ls |", "ls | | wc", "fi", "echo a >", "for 1 in a; do echo; done", "for x of a; do echo; done", "; do", "> file", "if true; then echo; fi echo"] {
            assert!(matches!(parse(s), Err(Wrong::Text(_))), "{s}: {:?}", parse(s));
        }
    }

    #[test]
    fn def_keeps_the_line_as_it_is() {
        let n = parse("def find-it ls $1 | grep \"$2\"; echo x\necho y").unwrap();
        assert_eq!(n.len(), 2);
        let Node::Pipe { stages, .. } = &n[0] else { panic!() };
        assert_eq!(stages[0].words[2], [Part::Text(String::from("ls $1 | grep \"$2\"; echo x"), true)]);
        // ...but it is an ordinary word elsewhere.
        assert_eq!(parse("echo def a; ls").unwrap().len(), 2);
    }

    #[test]
    fn silly_depth_is_refused() {
        for s in ["$(".repeat(3000) + &")".repeat(3000), "if ".repeat(3000), String::from("echo ") + &"$((".repeat(500) + &"))".repeat(500)] {
            assert!(parse(&s).is_err());
        }
    }
}
