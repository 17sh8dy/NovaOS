//! The Nova shell without the system around it: [`parse`] turns text into commands, [`eval`] runs them through
//! a [`eval::Host`] (system calls in `nsh`, a pretend system in the tests), and [`tools`] are the small
//! programs for text and files (`head`, `sort`, `find`, ...).
//!
//! The language is the everyday part of a Unix shell: quotes, `$NAME`, `$(command)`, `$((1 + 2))`, `*` and `?`,
//! `|`, `>`, `>>`, `<`, `;`, `&&`, `||`, `&`, `if`, `for`, `while`, and `repeat N`. A command of one's own is a
//! text file in `/commands`; `def NAME COMMAND` writes one.

#![no_std]

extern crate alloc;

pub mod calc;
pub mod eval;
pub mod parse;
pub mod tools;

use alloc::string::String;
use alloc::vec::Vec;

/// Puts a word into a command line so that [`split`] gives it back whole.
pub fn quote(word: &str) -> String {
    let plain = !word.is_empty() && !word.contains(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '\\'));
    if plain {
        return String::from(word);
    }
    let mut s = String::from("\"");
    for c in word.chars() {
        if matches!(c, '"' | '\\') {
            s.push('\\');
        }
        s.push(c);
    }
    s.push('"');
    s
}

/// The words of a command line: blanks separate them, except inside quotes.
pub fn split(line: &str) -> Vec<String> {
    let (mut out, mut word, mut open) = (Vec::new(), None::<String>, None);
    let mut it = line.chars();
    while let Some(c) = it.next() {
        match (open, c) {
            (Some(q), _) if c == q => open = None,
            (None, '"' | '\'') => {
                open = Some(c);
                word.get_or_insert_default();
            }
            (None | Some('"'), '\\') => word.get_or_insert_default().extend(it.next()),
            (None, _) if c.is_whitespace() => out.extend(word.take()),
            _ => word.get_or_insert_default().push(c),
        }
    }
    out.extend(word);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_survives_the_trip() {
        for w in ["plain", "", "two words", "it's", "a \"b\" \\ c", "*.txt", "tab\there"] {
            let line = alloc::format!("{} {} x", quote("cmd"), quote(w));
            assert_eq!(split(&line), ["cmd", w, "x"], "{line}");
        }
        assert_eq!(split("  a  'b c'd \"\" "), ["a", "b cd", ""]);
    }
}
