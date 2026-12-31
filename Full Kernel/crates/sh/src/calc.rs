//! `calc`: a line of arithmetic, exact to nine decimal places (the Calculator's numbers).

use alloc::string::{String, ToString};
use nova_desktop::calc::Dec;

struct Reader<'a> {
    s: &'a [u8],
    at: usize,
    depth: u32,
}

type Res = Result<Dec, &'static str>;
const BIG: &str = "the number is too large";

/// `2 * (3 + 4)`, `7 / 2`, `7 % 4`, `2 ^ 10`, `sqrt(2)`.
pub fn evaluate(text: &str) -> Result<String, &'static str> {
    let mut r = Reader { s: text.as_bytes(), at: 0, depth: 0 };
    let v = r.sum()?;
    match r.peek() {
        // (Without the commas the Calculator shows between thousands: this may go into the next sum.)
        None => Ok(v.to_string().replace(',', "")),
        Some(_) => Err("that is not arithmetic"),
    }
}

impl Reader<'_> {
    fn peek(&mut self) -> Option<u8> {
        while self.s.get(self.at).is_some_and(u8::is_ascii_whitespace) {
            self.at += 1;
        }
        self.s.get(self.at).copied()
    }

    fn eat(&mut self, c: u8) -> bool {
        let yes = self.peek() == Some(c);
        self.at += yes as usize;
        yes
    }

    fn sum(&mut self) -> Res {
        self.depth += 1;
        if self.depth > 50 {
            return Err("too many parentheses");
        }
        let mut v = self.product()?;
        loop {
            v = if self.eat(b'+') {
                v.plus(self.product()?)
            } else if self.eat(b'-') {
                v.minus(self.product()?)
            } else {
                self.depth -= 1;
                return Ok(v);
            }
            .ok_or(BIG)?;
        }
    }

    fn product(&mut self) -> Res {
        let mut v = self.power()?;
        loop {
            if self.eat(b'*') {
                v = v.times(self.power()?).ok_or(BIG)?;
            } else if self.eat(b'/') {
                let d = self.power()?;
                if d.is_zero() {
                    return Err("cannot divide by zero");
                }
                v = v.over(d).ok_or(BIG)?;
            } else if self.eat(b'%') {
                let d = self.power()?;
                if d.is_zero() {
                    return Err("cannot divide by zero");
                }
                v = v.rest(d);
            } else {
                return Ok(v);
            }
        }
    }

    fn power(&mut self) -> Res {
        let v = self.single()?;
        if !self.eat(b'^') {
            return Ok(v);
        }
        let n: u32 = self.power()?.to_string().parse().map_err(|_| "the power has to be a whole number from 0")?;
        if n > 400 {
            return Err(BIG);
        }
        (0..n).try_fold(Dec::from_int(1), |a, _| a.times(v)).ok_or(BIG)
    }

    fn single(&mut self) -> Res {
        match self.peek().ok_or("something is missing at the end")? {
            b'-' => {
                self.at += 1;
                self.depth += 1;
                if self.depth > 50 {
                    return Err("too many signs");
                }
                let v = self.single()?.negated();
                self.depth -= 1;
                Ok(v)
            }
            b'(' => {
                self.at += 1;
                let v = self.sum()?;
                if self.eat(b')') { Ok(v) } else { Err("a ) is missing") }
            }
            b's' if self.s[self.at..].starts_with(b"sqrt(") => {
                self.at += 5;
                let v = self.sum()?;
                if !self.eat(b')') {
                    return Err("a ) is missing");
                }
                v.sqrt().ok_or("no square root of a negative number")
            }
            b'0'..=b'9' | b'.' => {
                let from = self.at;
                while self.s.get(self.at).is_some_and(|c| c.is_ascii_digit() || *c == b'.') {
                    self.at += 1;
                }
                core::str::from_utf8(&self.s[from..self.at]).ok().and_then(Dec::parse).ok_or("that is not a number")
            }
            _ => Err("that is not arithmetic"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::evaluate;

    #[test]
    fn arithmetic() {
        for (q, a) in [("1 + 2 * 3", "7"), ("(1+2)*3", "9"), ("0.1 + 0.2", "0.3"), ("7 / 2", "3.5"), ("7 % 4", "3"), ("-7 % 4", "-3"), ("2 ^ 10", "1024"), ("2 ^ 3 ^ 2", "512"), ("-(2 - 5)", "3"), ("sqrt(16) + 1", "5"), ("10 - 2 - 3", "5")] {
            assert_eq!(evaluate(q).as_deref(), Ok(a), "{q}");
        }
        for bad in ["", "1 +", "1 / 0", "5 % 0", "(1", "a", "1 2", "10 ^ 40", "sqrt(-1)", "1..2", &"(".repeat(500), &"-".repeat(500)] {
            assert!(evaluate(bad).is_err(), "{bad}");
        }
    }
}
