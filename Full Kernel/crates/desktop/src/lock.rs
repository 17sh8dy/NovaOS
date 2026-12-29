//! The account card: the login screen shown at boot (when a password is set) and after "Lock" (launcher,
//! `lock` command, Ctrl+Alt+L), and the same card for creating, changing or removing the password, making
//! a recovery key, and getting back in with one.
//!
//! Pure logic like the rest of the desktop: it never sees a stored password or key. When something has to
//! be checked or stored it hands back an [`Outcome`] and the kernel answers with [`Lock::checked`],
//! [`Lock::saved`], [`Lock::offer_key`] or [`Lock::kept`]. Wrong guesses, of the password or of the recovery
//! key alike, are rate limited: after the third in a row each one costs a growing wait (5 s, 10 s, ... up to
//! 60 s). What was typed is wiped from memory when it is no longer needed.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use nova_auth::account::{KEY_CHARS, KEY_GROUPS, MIN_LEN, Strength, normalize_key, strength, wipe};
use nova_gfx::{Canvas, Face, Icon, Rect, label_height, label_width, mix};

use crate::Metrics;
use crate::theme::Palette;
use crate::ui::{self, Kind, Widget};

/// What the card is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Locked: the right password opens the desktop. Cannot be cancelled.
    Unlock,
    /// No password yet: choose one (typed twice), then save a recovery key.
    Create,
    /// Change it: the current one first, then the new one twice.
    Change,
    /// Replace the recovery key: needs the current password.
    NewKey,
    /// Stop asking for a password: needs the current one.
    Remove,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Current,
    /// Typing the recovery key instead of a forgotten password.
    Recover,
    New,
    Confirm,
    /// The new recovery key is on screen.
    ShowKey,
    /// Typing one group of it, to show that it was written down.
    ProveKey,
    /// Saved (or failed to save); any key closes the card.
    Done,
}

/// A key the card understands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockKey {
    Char(char),
    Backspace,
    Enter,
    Escape,
    Tab,
    BackTab,
}

/// What the kernel has to do after a key or click.
#[derive(Clone, PartialEq, Eq)]
pub enum Outcome {
    None,
    /// Is this the password? Answer with [`Lock::checked`].
    Check(String),
    /// Is this the recovery key? Answer with [`Lock::checked`].
    CheckKey(String),
    /// Store this as the new password. Answer with [`Lock::saved`].
    Set(String),
    /// The password was right: make a recovery key and pass it to [`Lock::offer_key`].
    MakeKey,
    /// The user has this recovery key: store its record. Answer with [`Lock::kept`].
    KeepKey(String),
    /// The password was right: remove it. Answer with [`Lock::saved`].
    Remove,
    /// The card is finished (cancelled, or closed after saving): remove it.
    Close,
}

/// Never prints what was typed.
impl fmt::Debug for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::None => "None",
            Self::Check(_) => "Check(..)",
            Self::CheckKey(_) => "CheckKey(..)",
            Self::Set(_) => "Set(..)",
            Self::MakeKey => "MakeKey",
            Self::KeepKey(_) => "KeepKey(..)",
            Self::Remove => "Remove",
            Self::Close => "Close",
        })
    }
}

/// The card's buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockAct {
    Submit,
    Cancel,
    Reveal,
    Forgot,
    /// Back to the password (from recovery), to the key (from proving it), or to the first field.
    Back,
}

pub const MAX_LEN: usize = 64;
/// Wrong guesses allowed before waiting starts.
const FREE_TRIES: u32 = 3;
/// The group of the recovery key that has to be typed back (counted from 1).
const PROOF_GROUP: usize = 3;

pub struct Lock {
    pub mode: Mode,
    step: Step,
    field: String,
    first: String,
    /// The new recovery key, while it is shown and proved.
    key: String,
    message: String,
    error: bool,
    failures: u32,
    /// No guesses before this second (uptime seconds).
    wait_until: u64,
    now: u64,
    /// A recovery key exists, so a forgotten password can be reset.
    can_recover: bool,
    /// The recovery key was accepted: a new password is being chosen.
    recovering: bool,
    reveal: bool,
    hover: Option<usize>,
    focus: Option<usize>,
}

impl Drop for Lock {
    fn drop(&mut self) {
        for s in [&mut self.field, &mut self.first, &mut self.key] {
            wipe(s);
        }
    }
}

impl Lock {
    pub fn new(mode: Mode) -> Self {
        let step = if mode == Mode::Create { Step::New } else { Step::Current };
        Self {
            mode,
            step,
            // Room for everything up front, so growing never leaves an old copy behind.
            field: String::with_capacity(MAX_LEN * 4),
            first: String::new(),
            key: String::new(),
            message: String::new(),
            error: false,
            failures: 0,
            wait_until: 0,
            now: 0,
            can_recover: false,
            recovering: false,
            reveal: false,
            hover: None,
            focus: None,
        }
    }

    /// Says whether a recovery key exists, and carries over the misses of an earlier card
    /// (locking again must not reset the wait).
    pub fn with_guard(mut self, can_recover: bool, (failures, wait_until, now): (u32, u64, u64)) -> Self {
        (self.can_recover, self.failures, self.wait_until, self.now) = (can_recover, failures, wait_until, now);
        if self.wait_left() > 0 {
            self.too_many();
        }
        self
    }

    /// Misses in a row, the end of the wait, and the time: for [`Lock::with_guard`].
    pub fn guard(&self) -> (u32, u64, u64) {
        (self.failures, self.wait_until, self.now)
    }

    /// Characters in the field (what the dots show).
    pub fn typed(&self) -> usize {
        self.field.chars().count()
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn failures(&self) -> u32 {
        self.failures
    }

    /// Seconds left before another guess is allowed.
    pub fn wait_left(&self) -> u64 {
        self.wait_until.saturating_sub(self.now)
    }

    /// Is the new recovery key on screen?
    pub fn shows_key(&self) -> bool {
        self.step == Step::ShowKey
    }

    fn say(&mut self, text: &str, error: bool) {
        self.message = String::from(text);
        self.error = error;
    }

    fn too_many(&mut self) {
        self.message = alloc::format!("Too many tries. Wait {} s", self.wait_left());
        self.error = true;
    }

    fn go(&mut self, step: Step) {
        self.step = step;
        wipe(&mut self.field);
        self.reveal = false;
        self.focus = None;
        self.hover = None;
        self.say("", false);
    }

    pub fn title(&self) -> &'static str {
        match (self.mode, self.step) {
            (_, Step::Recover) => "Use your recovery key",
            (_, Step::ShowKey) => "Your recovery key",
            (_, Step::ProveKey) => "Did you write it down?",
            (_, Step::Done) if self.error => "That did not work",
            (_, Step::Done) => "All set",
            (Mode::Unlock, Step::Current) => "Welcome back",
            (Mode::Unlock, _) => "Choose a new password",
            (Mode::Create, _) => "Create a password",
            (Mode::Change, _) => "Change password",
            (Mode::NewKey, _) => "Make a new recovery key",
            (Mode::Remove, _) => "Remove password",
        }
    }

    /// The line under the title.
    fn about(&self) -> String {
        String::from(match (self.mode, self.step) {
            (Mode::Unlock, Step::Current) => "Enter your password to open Nova",
            (_, Step::Recover) => "24 letters and digits, as you wrote them down",
            (_, Step::New | Step::Confirm) => "At least 8 characters. Longer is better",
            (_, Step::ShowKey) => "The only way back in if you forget the password. Write it down now: Nova cannot show it again",
            (_, Step::ProveKey) => return alloc::format!("Type group {PROOF_GROUP} of your key, the 4 characters in its third box"),
            (Mode::Remove, _) => "Anyone at this PC can then open the desktop. Your recovery key is removed too",
            (Mode::NewKey, _) => "The old key stops working once you save the new one",
            _ => "Enter your current password first",
        })
    }

    /// The label of the field being typed into.
    pub fn prompt(&self) -> &'static str {
        match (self.mode, self.step) {
            (Mode::Unlock, Step::Current) => "Password",
            (_, Step::Current) => "Current password",
            (_, Step::Recover) => "Recovery key",
            (_, Step::New) => "New password",
            (_, Step::Confirm) => "Type it again",
            (_, Step::ProveKey) => "Group 3",
            (_, Step::ShowKey | Step::Done) => "",
        }
    }

    /// Time passed (uptime seconds). Returns true if what the card shows changed.
    pub fn tick(&mut self, now: u64) -> bool {
        let before = self.wait_left();
        self.now = now;
        let left = self.wait_left();
        if left == before {
            return false;
        }
        if left > 0 {
            self.too_many();
        } else {
            self.say("Try again", false);
        }
        true
    }

    /// The most characters the current field takes.
    fn room(&self) -> usize {
        match self.step {
            // With dashes or spaces between the groups.
            Step::Recover => KEY_CHARS + 2 * KEY_GROUPS,
            Step::ProveKey => 4,
            _ => MAX_LEN,
        }
    }

    pub fn key(&mut self, k: LockKey) -> Outcome {
        match k {
            LockKey::Tab | LockKey::BackTab if self.step != Step::Done => {
                let n = self.widgets(Rect::new(0, 0, 400, 400), 1);
                self.focus = ui::tab(&n, self.focus, k == LockKey::BackTab);
                Outcome::None
            }
            LockKey::Enter | LockKey::Char(' ') if self.focus.is_some() => {
                let act = self.focus.and_then(|i| self.widgets(Rect::new(0, 0, 400, 400), 1).get(i).map(|w| w.act));
                act.map_or(Outcome::None, |a| self.act(a))
            }
            _ if self.step == Step::Done => Outcome::Close,
            LockKey::Char(c) => {
                self.focus = None;
                if !c.is_control() && self.typed() < self.room() && self.step != Step::ShowKey {
                    self.field.push(c);
                }
                Outcome::None
            }
            LockKey::Backspace => {
                self.focus = None;
                self.field.pop();
                Outcome::None
            }
            LockKey::Escape => self.act(match self.step {
                Step::Recover | Step::ProveKey => LockAct::Back,
                _ => LockAct::Cancel,
            }),
            LockKey::Enter => self.act(LockAct::Submit),
            _ => Outcome::None,
        }
    }

    fn act(&mut self, a: LockAct) -> Outcome {
        match a {
            LockAct::Submit => self.enter(),
            LockAct::Reveal => {
                self.reveal = !self.reveal;
                Outcome::None
            }
            LockAct::Forgot => {
                self.go(Step::Recover);
                if self.wait_left() > 0 {
                    self.too_many();
                }
                Outcome::None
            }
            LockAct::Back => {
                let to = match self.step {
                    Step::Recover => Step::Current,
                    Step::ProveKey => Step::ShowKey,
                    _ => {
                        wipe(&mut self.first);
                        Step::New
                    }
                };
                self.go(to);
                Outcome::None
            }
            LockAct::Cancel => match self.step {
                // No key was saved: say what that means instead of closing silently.
                Step::ShowKey | Step::ProveKey => {
                    wipe(&mut self.key);
                    let text = match self.mode {
                        Mode::Create => "Password saved, without a recovery key",
                        _ => "Your earlier recovery key still works",
                    };
                    self.go(Step::Done);
                    self.say(text, false);
                    Outcome::None
                }
                Step::Done => Outcome::Close,
                // Giving up on a new password after recovery leaves the screen locked.
                _ if self.mode == Mode::Unlock => {
                    self.recovering = false;
                    wipe(&mut self.first);
                    self.go(Step::Current);
                    if self.wait_left() > 0 {
                        self.too_many();
                    }
                    Outcome::None
                }
                _ => Outcome::Close,
            },
        }
    }

    fn enter(&mut self) -> Outcome {
        self.focus = None;
        match self.step {
            Step::Current | Step::Recover => {
                if self.wait_left() > 0 {
                    wipe(&mut self.field);
                    self.too_many();
                    return Outcome::None;
                }
                if self.step == Step::Current {
                    return Outcome::Check(self.take_field());
                }
                // A key that cannot be right for its form alone is a typing mistake, not a guess.
                match normalize_key(&self.field) {
                    Some(k) => {
                        wipe(&mut self.field);
                        Outcome::CheckKey(k)
                    }
                    None => {
                        self.say("A recovery key has 6 groups of 4 characters", true);
                        Outcome::None
                    }
                }
            }
            Step::New => {
                if self.field.is_empty() {
                    self.say("Type a password first", true);
                } else if self.typed() < MIN_LEN {
                    self.say("Use at least 8 characters", true);
                } else {
                    let first = self.take_field();
                    self.go(Step::Confirm);
                    self.first = first;
                }
                Outcome::None
            }
            Step::Confirm => {
                if self.field != self.first {
                    wipe(&mut self.first);
                    self.go(Step::New);
                    self.say("They did not match. Start again", true);
                    return Outcome::None;
                }
                wipe(&mut self.first);
                Outcome::Set(self.take_field())
            }
            Step::ShowKey => {
                self.go(Step::ProveKey);
                Outcome::None
            }
            Step::ProveKey => {
                let want = self.key.split('-').nth(PROOF_GROUP - 1).unwrap_or("");
                let typed: String = self.field.chars().map(|c| match c.to_ascii_uppercase() {
                    'O' => '0',
                    'I' | 'L' => '1',
                    c => c,
                }).collect();
                if want.is_empty() || typed != want {
                    wipe(&mut self.field);
                    self.say("That is not group 3. Go back to look again", true);
                    return Outcome::None;
                }
                Outcome::KeepKey(core::mem::take(&mut self.key))
            }
            Step::Done => Outcome::Close,
        }
    }

    /// What was typed, moved out (the field keeps no copy).
    fn take_field(&mut self) -> String {
        let out = core::mem::take(&mut self.field);
        self.field = String::with_capacity(MAX_LEN * 4);
        out
    }

    /// The kernel's answer to [`Outcome::Check`] and [`Outcome::CheckKey`]. Returns what comes next:
    /// `Close` when the screen is unlocked.
    pub fn checked(&mut self, ok: bool) -> Outcome {
        if ok {
            self.failures = 0;
            self.wait_until = 0;
            if self.step == Step::Recover {
                self.recovering = true;
                self.go(Step::New);
                return Outcome::None;
            }
            return match self.mode {
                Mode::Unlock => Outcome::Close,
                Mode::NewKey => Outcome::MakeKey,
                Mode::Remove => Outcome::Remove,
                _ => {
                    self.go(Step::New);
                    Outcome::None
                }
            };
        }
        let what = if self.step == Step::Recover { "That key is not right" } else { "Wrong password" };
        self.failures += 1;
        if self.failures >= FREE_TRIES {
            let wait = (5 * (self.failures - FREE_TRIES + 1) as u64).min(60);
            self.wait_until = self.now + wait;
            self.message = alloc::format!("{what}. Wait {wait} s");
        } else {
            self.message = String::from(what);
        }
        self.error = true;
        Outcome::None
    }

    /// The kernel stored (or failed to store) the new password, or removed it.
    pub fn saved(&mut self, result: Result<&str, &str>) {
        self.go(Step::Done);
        match result {
            Ok(m) => self.say(m, false),
            Err(m) => self.say(m, true),
        }
    }

    /// Shows a new recovery key (after a password was created or reset, or for [`Outcome::MakeKey`]).
    pub fn offer_key(&mut self, key: String) {
        self.go(Step::ShowKey);
        self.key = key;
    }

    /// Does a saved password lead to a recovery key here? (Changing it keeps the key there is.)
    pub fn wants_key(&self) -> bool {
        self.mode == Mode::Create || self.recovering
    }

    /// The kernel stored (or failed to store) the recovery key's record.
    pub fn kept(&mut self, result: Result<&str, &str>) {
        self.saved(result);
    }

    // ---- Mouse ----

    pub fn click(&mut self, m: &Metrics, screen: Rect, x: i32, y: i32) -> Option<Outcome> {
        let ws = self.widgets(Self::card(m, screen), m.u);
        self.focus = None;
        ui::at(&ws, x, y).map(|i| self.act(ws[i].act))
    }

    /// Returns true if a button lights up differently.
    pub fn hover(&mut self, m: &Metrics, screen: Rect, x: i32, y: i32) -> bool {
        let now = ui::at(&self.widgets(Self::card(m, screen), m.u), x, y);
        core::mem::replace(&mut self.hover, now) != now
    }

    // ---- Layout and drawing ----

    /// Height of the clock and date above the card.
    fn clock_h(u: i32) -> i32 {
        label_height(Face::Clock, u) + label_height(Face::Title, u) + 4 * u
    }

    /// The card in the middle of a `screen`.
    pub fn card(m: &Metrics, screen: Rect) -> Rect {
        let u = m.u;
        let (w, h) = (440 * u, 380 * u);
        let clock = Self::clock_h(u);
        let top = (screen.h - clock - 20 * u - h) / 2 + clock + 20 * u;
        Rect::new(screen.x + (screen.w - w) / 2, screen.y + top, w, h)
    }

    /// The big clock above the card.
    pub fn clock_rect(m: &Metrics, screen: Rect) -> Rect {
        let c = Self::card(m, screen);
        let h = Self::clock_h(m.u);
        Rect::new(screen.x, c.y - h - 20 * m.u, screen.w, h)
    }

    /// The active field (and, while choosing a password, the one above or below it).
    fn field_at(c: Rect, u: i32, second: bool) -> Rect {
        Rect::new(c.x + 36 * u, c.y + if second { 226 } else { 162 } * u, c.w - 72 * u, 38 * u)
    }

    fn active_field(&self, c: Rect, u: i32) -> Rect {
        Self::field_at(c, u, self.step == Step::Confirm)
    }

    pub fn widgets(&self, c: Rect, u: i32) -> Vec<Widget<LockAct>> {
        let mut v = Vec::new();
        let (x, w, bh) = (c.x + 36 * u, c.w - 72 * u, 38 * u);
        let y = c.bottom() - bh - 24 * u;
        let two = |quiet: &str, act: LockAct, main: &str| {
            let half = (w - 10 * u) / 2;
            alloc::vec![Widget::new(Rect::new(x, y, half, bh), Kind::Button, quiet, act), Widget::new(Rect::new(x + half + 10 * u, y, half, bh), Kind::Primary, main, LockAct::Submit)]
        };
        if matches!(self.step, Step::Current | Step::New | Step::Confirm) {
            let f = self.active_field(c, u);
            v.push(Widget::new(Rect::new(f.right() - 38 * u, f.y, 38 * u, f.h), Kind::Quiet, "", LockAct::Reveal).icon(if self.reveal { Icon::EyeOff } else { Icon::Eye }));
        }
        match self.step {
            Step::Current if self.mode == Mode::Unlock => {
                v.push(Widget::new(Rect::new(x, y - bh - 8 * u, w, bh), Kind::Primary, "Unlock", LockAct::Submit).icon(Icon::ArrowRight));
                if self.can_recover {
                    v.push(Widget::new(Rect::new(x, y, w, bh), Kind::Quiet, "Forgot password?", LockAct::Forgot));
                }
            }
            Step::Current => v.extend(two("Cancel", LockAct::Cancel, if self.mode == Mode::Remove { "Remove password" } else { "Continue" })),
            Step::Recover => v.extend(two("Back", LockAct::Back, "Check key")),
            Step::New => v.extend(two("Cancel", LockAct::Cancel, "Continue")),
            Step::Confirm => v.extend(two("Back", LockAct::Back, "Save password")),
            Step::ShowKey => v.extend(two(if self.mode == Mode::Create { "No recovery key" } else { "Cancel" }, LockAct::Cancel, "I wrote it down")),
            Step::ProveKey => v.extend(two("Show key again", LockAct::Back, "Confirm")),
            Step::Done => v.push(Widget::new(Rect::new(x, y, w, bh), Kind::Primary, "Done", LockAct::Submit)),
        }
        v
    }

    fn draw_field(&self, c: &mut Canvas, f: Rect, (label, text, active): (&str, &str, bool), p: &Palette, u: i32, clip: Rect) {
        let lh = label_height(Face::Small, u);
        c.label(f.x, f.y - lh - 3 * u, Face::Small, u, p.dim, label, clip);
        c.fill_round(f, 8 * u, p.field, clip);
        let edge = if active && self.error { p.danger } else if active { p.accent_ink } else { p.edge };
        c.ring(f, 8 * u, if active { 2 * u } else { u }, edge, clip);
        let inner = Rect::new(f.x + 12 * u, f.y, f.w - 54 * u, f.h).intersect(&clip);
        let plain = self.reveal && active || matches!(self.step, Step::Recover | Step::ProveKey);
        let end = if plain {
            // Long text shows its end, where the typing happens.
            let mut shown = text;
            while label_width(Face::Body, u, shown) > f.w - 60 * u {
                shown = &shown[shown.chars().next().map_or(0, char::len_utf8)..];
            }
            c.label(f.x + 12 * u, f.y + (f.h - label_height(Face::Body, u)) / 2, Face::Body, u, p.ink, shown, inner)
        } else {
            // One dot per character (never the characters).
            let (d, gap) = (7 * u, 4 * u);
            let n = text.chars().count().min(((f.w - 60 * u) / (d + gap)).max(1) as usize) as i32;
            for i in 0..n {
                c.fill_round(Rect::new(f.x + 12 * u + i * (d + gap), f.y + (f.h - d) / 2, d, d), d / 2, p.ink, inner);
            }
            f.x + 12 * u + n * (d + gap)
        };
        if active {
            c.fill_clipped(Rect::new(end + u, f.y + 10 * u, 2 * u, f.h - 20 * u), p.accent_ink, inner);
        }
    }

    /// Draws the card's contents (and, when locked, the clock) into `back`, clipped to `clip`.
    pub fn draw(&self, back: &mut Canvas, m: &Metrics, screen: Rect, clip: Rect, p: &Palette, (clock, date): (&str, &str)) {
        let u = m.u;
        if self.mode == Mode::Unlock {
            let cr = Self::clock_rect(m, screen);
            if cr.intersects(&clip) {
                // Always light: it stands on the darkened wallpaper.
                let ink = nova_gfx::rgb(0xFF, 0xFF, 0xFF);
                let ch = label_height(Face::Clock, u);
                back.label_center(Rect::new(cr.x, cr.y, cr.w, ch), Face::Clock, u, ink, clock, clip);
                back.label_center(Rect::new(cr.x, cr.y + ch, cr.w, label_height(Face::Title, u)), Face::Title, u, mix(ink, 0, 40), date, clip);
            }
        }

        let c = Self::card(m, screen);
        if !c.intersects(&clip) {
            return;
        }
        let clip = clip.intersect(&c);
        back.fill_round(c, 16 * u, p.menu, clip);
        back.ring(c, 16 * u, u, p.border, clip);

        // The round badge.
        let badge = Rect::new(c.x + c.w / 2 - 24 * u, c.y + 20 * u, 48 * u, 48 * u);
        let (icon, tone) = match self.step {
            Step::Done if self.error => (Icon::TriangleAlert, p.danger),
            Step::Done => (Icon::Check, p.ok),
            Step::Recover | Step::ShowKey | Step::ProveKey => (Icon::KeyRound, p.accent),
            Step::New | Step::Confirm => (Icon::Lock, p.accent),
            Step::Current if self.mode == Mode::Unlock => (Icon::User, p.accent),
            Step::Current => (Icon::Lock, p.accent),
        };
        back.fill_round(badge, 24 * u, mix(p.menu, tone, 50), clip);
        back.icon_center(badge, icon, 22, u, if p.dark { tone } else { mix(tone, p.ink, 40) }, clip);

        let th = label_height(Face::Title, u);
        back.label_center(Rect::new(c.x + 20 * u, badge.bottom() + 6 * u, c.w - 40 * u, th), Face::Title, u, p.ink, self.title(), clip);
        let mut y = badge.bottom() + 6 * u + th + 2 * u;
        let lh = label_height(Face::Small, u);
        if self.step == Step::Done {
            back.label_center(Rect::new(c.x + 30 * u, c.y + 170 * u, c.w - 60 * u, 30 * u), Face::Body, u, if self.error { p.danger } else { p.ink }, &self.message, clip);
        } else {
            for line in nova_gfx::label_wrap(Face::Small, u, &self.about(), c.w - 64 * u) {
                back.label_center(Rect::new(c.x + 20 * u, y, c.w - 40 * u, lh), Face::Small, u, p.dim, &line, clip);
                y += lh;
            }
        }

        match self.step {
            Step::New | Step::Confirm => {
                let (a, b) = (Self::field_at(c, u, false), Self::field_at(c, u, true));
                let on_first = self.step == Step::New;
                self.draw_field(back, a, ("New password", if on_first { &self.field } else { &self.first }, on_first), p, u, clip);
                self.draw_field(back, b, ("Type it again", if on_first { "" } else { &self.field }, !on_first), p, u, clip);
                // The strength meter: four bars and one piece of advice.
                let (s, advice) = strength(if on_first { &self.field } else { &self.first });
                let my = b.bottom() + 10 * u;
                let tone = match s {
                    Strength::TooShort | Strength::Weak => p.danger,
                    Strength::Fair => p.warn,
                    _ => p.ok,
                };
                let bw = 28 * u;
                for i in 0..4 {
                    back.fill_round(Rect::new(a.x + i * (bw + 4 * u), my + lh / 2 - 2 * u, bw, 4 * u), 2 * u, if (i as usize) < s.bars() { tone } else { p.edge }, clip);
                }
                let tx = a.x + 4 * (bw + 4 * u) + 6 * u;
                let (text, color) = if self.error {
                    (self.message.clone(), p.danger)
                } else if self.field.is_empty() && on_first {
                    (String::from("Three random words work well"), p.dim)
                } else {
                    (alloc::format!("{}. {advice}", s.label()), p.dim)
                };
                back.label_left(Rect::new(tx, my, a.right() - tx, lh), Face::Small, u, color, &text, clip);
            }
            Step::Current | Step::Recover | Step::ProveKey => {
                let f = Self::field_at(c, u, false);
                self.draw_field(back, f, (self.prompt(), &self.field, true), p, u, clip);
                let mut color = if self.error { p.danger } else { p.accent_ink };
                let mut text = self.message.as_str();
                if text.is_empty() && self.mode == Mode::Unlock && self.step == Step::Current && !self.can_recover {
                    (text, color) = ("No recovery key was saved for this password", p.faint);
                }
                back.label_center(Rect::new(f.x, f.bottom() + 8 * u, f.w, lh), Face::Small, u, color, text, clip);
            }
            Step::ShowKey => {
                // Six boxes, two rows, numbered so a group can be asked for.
                let (gw, gh, gap) = (112 * u, 50 * u, 10 * u);
                let x0 = c.x + (c.w - 3 * gw - 2 * gap) / 2;
                for (i, g) in self.key.split('-').enumerate() {
                    let i = i as i32;
                    let r = Rect::new(x0 + i % 3 * (gw + gap), c.y + 162 * u + i / 3 * (gh + gap), gw, gh);
                    back.fill_round(r, 8 * u, p.field, clip);
                    back.ring(r, 8 * u, u, p.edge, clip);
                    back.label(r.x + 7 * u, r.y + 3 * u, Face::Small, u, p.faint, &alloc::format!("{}", i + 1), clip);
                    back.label_center(r.offset(4 * u, 0), Face::Title, u, p.accent_ink, g, clip);
                }
            }
            Step::Done => {}
        }
        for (i, w) in self.widgets(c, u).iter().enumerate() {
            ui::draw(back, w, p, u, if self.hover == Some(i) { 255 } else { 0 }, self.focus == Some(i), clip);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "ABCD-EFGH-JKMN-PQRS-TVWX-YZ01";

    fn type_str(l: &mut Lock, s: &str) {
        for c in s.chars() {
            assert_eq!(l.key(LockKey::Char(c)), Outcome::None);
        }
    }

    fn enter(l: &mut Lock, s: &str) -> Outcome {
        type_str(l, s);
        l.key(LockKey::Enter)
    }

    #[test]
    fn unlock_asks_the_kernel_and_never_cancels() {
        let mut l = Lock::new(Mode::Unlock);
        type_str(&mut l, "hunter2");
        assert_eq!(l.typed(), 7);
        assert_eq!(l.key(LockKey::Backspace), Outcome::None);
        assert_eq!(l.typed(), 6);
        assert_eq!(l.key(LockKey::Escape), Outcome::None); // clears, does not close
        assert_eq!(l.typed(), 0);
        assert_eq!(enter(&mut l, "pw"), Outcome::Check(String::from("pw")), "old short passwords still work");
        assert_eq!(l.typed(), 0, "the field is cleared after Enter");
        assert_eq!(l.checked(false), Outcome::None);
        assert_eq!(l.message(), "Wrong password");
        assert_eq!(enter(&mut l, "pw2"), Outcome::Check(String::from("pw2")));
        assert_eq!(l.checked(true), Outcome::Close);
    }

    #[test]
    fn wrong_guesses_are_rate_limited() {
        let mut l = Lock::new(Mode::Unlock);
        l.tick(100);
        for _ in 0..2 {
            assert!(matches!(l.key(LockKey::Enter), Outcome::Check(_)));
            l.checked(false);
            assert_eq!(l.wait_left(), 0);
        }
        assert!(matches!(l.key(LockKey::Enter), Outcome::Check(_)));
        l.checked(false);
        assert_eq!(l.wait_left(), 5);
        // While waiting, Enter does not even ask.
        assert_eq!(enter(&mut l, "x"), Outcome::None);
        assert!(l.message().contains("Wait 5 s"));
        assert!(l.tick(102));
        assert!(l.message().contains("Wait 3 s"));
        assert!(!l.tick(102));
        // A new card (locking again) does not reset the wait.
        let again = Lock::new(Mode::Unlock).with_guard(false, l.guard());
        assert_eq!((again.wait_left(), again.failures()), (3, 3));
        assert!(again.message().contains("Wait 3 s"));
        assert!(l.tick(105));
        assert_eq!(l.wait_left(), 0);
        assert!(matches!(l.key(LockKey::Enter), Outcome::Check(_)));
        l.checked(false);
        assert_eq!(l.wait_left(), 10, "each further miss waits longer");
        for _ in 0..20 {
            l.tick(l.now + 61);
            l.key(LockKey::Enter);
            l.checked(false);
        }
        assert_eq!(l.wait_left(), 60, "capped");
        l.tick(l.now + 60);
        l.key(LockKey::Enter);
        assert_eq!(l.checked(true), Outcome::Close);
        assert_eq!(l.failures(), 0);
    }

    #[test]
    fn create_needs_a_long_enough_password_twice() {
        let mut l = Lock::new(Mode::Create);
        assert_eq!(l.prompt(), "New password");
        assert_eq!(l.key(LockKey::Enter), Outcome::None);
        assert!(l.message().contains("Type a password"));
        assert_eq!(enter(&mut l, "short"), Outcome::None);
        assert!(l.message().contains("at least 8"));
        assert_eq!(l.prompt(), "New password");
        assert_eq!(enter(&mut l, "-enough"), Outcome::None);
        assert_eq!(l.prompt(), "Type it again");
        assert_eq!(enter(&mut l, "short-enoug"), Outcome::None);
        assert_eq!(l.prompt(), "New password");
        assert!(l.message().contains("did not match"));
        enter(&mut l, "long enough");
        assert_eq!(enter(&mut l, "long enough"), Outcome::Set(String::from("long enough")));
        assert!(l.wants_key());
    }

    #[test]
    fn a_new_key_is_shown_once_and_has_to_be_proved() {
        let mut l = Lock::new(Mode::Create);
        enter(&mut l, "long enough");
        enter(&mut l, "long enough");
        l.offer_key(String::from(KEY));
        assert!(l.shows_key());
        assert_eq!(l.key(LockKey::Enter), Outcome::None);
        assert!(!l.shows_key());
        assert_eq!(enter(&mut l, "ABCD"), Outcome::None, "the wrong group");
        assert!(l.message().contains("not group 3"));
        l.key(LockKey::Escape);
        assert!(l.shows_key(), "it can be looked at again before it is saved");
        l.key(LockKey::Enter);
        assert_eq!(enter(&mut l, "jkmn"), Outcome::KeepKey(String::from(KEY)));
        assert!(l.key.is_empty(), "the card keeps no copy");
        l.kept(Ok("Saved"));
        assert_eq!(l.key(LockKey::Char('q')), Outcome::Close);
        // Declining leaves nothing stored and says so.
        let mut l = Lock::new(Mode::Create);
        l.offer_key(String::from(KEY));
        assert_eq!(l.key(LockKey::Escape), Outcome::None);
        assert!(l.message().contains("without a recovery key") && l.key.is_empty());
        assert_eq!(l.key(LockKey::Enter), Outcome::Close);
    }

    #[test]
    fn a_forgotten_password_is_reset_with_the_recovery_key() {
        let (m, screen) = (Metrics::for_screen(800), Rect::new(0, 0, 1280, 800));
        let mut none = Lock::new(Mode::Unlock);
        assert!(none.widgets(Lock::card(&m, screen), 1).iter().all(|w| w.act != LockAct::Forgot), "nothing to recover with");
        none.key(LockKey::Tab);

        let mut l = Lock::new(Mode::Unlock).with_guard(true, (0, 0, 50));
        let ws = l.widgets(Lock::card(&m, screen), 1);
        let (x, y) = ws.iter().find(|w| w.act == LockAct::Forgot).unwrap().center();
        assert_eq!(l.click(&m, screen, x, y), Some(Outcome::None));
        assert_eq!(l.prompt(), "Recovery key");
        assert_eq!(enter(&mut l, "ABCD"), Outcome::None);
        assert_eq!(l.failures(), 0, "half a key is a typing mistake, not a guess");
        for _ in 0..4 {
            l.key(LockKey::Backspace);
        }
        let typed = KEY.to_lowercase();
        for n in 1..=3 {
            assert_eq!(enter(&mut l, &typed), Outcome::CheckKey(String::from(KEY)));
            assert_eq!(l.checked(false), Outcome::None);
            assert_eq!(l.failures(), n);
        }
        assert_eq!(l.wait_left(), 5, "keys are rate limited like passwords");
        // Going back to the password does not get round the wait.
        l.key(LockKey::Escape);
        assert_eq!(enter(&mut l, "guess"), Outcome::None);
        l.act(LockAct::Forgot);
        l.tick(60);
        enter(&mut l, &typed);
        assert_eq!(l.checked(true), Outcome::None, "a right key does not open the desktop by itself");
        assert_eq!(l.prompt(), "New password");
        // Giving up here leaves it locked with the old password.
        l.key(LockKey::Escape);
        assert_eq!((l.prompt(), l.wants_key()), ("Password", false));
        l.act(LockAct::Forgot);
        enter(&mut l, &typed);
        l.checked(true);
        enter(&mut l, "brand new pw");
        assert_eq!(enter(&mut l, "brand new pw"), Outcome::Set(String::from("brand new pw")));
        assert!(l.wants_key(), "the used key is replaced");
    }

    #[test]
    fn change_new_key_and_remove_check_the_current_password_first() {
        let mut l = Lock::new(Mode::Change);
        assert_eq!(l.prompt(), "Current password");
        assert_eq!(enter(&mut l, "old"), Outcome::Check(String::from("old")));
        l.checked(false);
        assert_eq!(l.prompt(), "Current password");
        enter(&mut l, "old");
        l.checked(true);
        assert_eq!((l.prompt(), l.wants_key()), ("New password", false));
        assert_eq!(l.key(LockKey::Escape), Outcome::Close);
        let mut l = Lock::new(Mode::NewKey);
        assert!(matches!(enter(&mut l, "old"), Outcome::Check(_)));
        assert_eq!(l.checked(true), Outcome::MakeKey);
        let mut l = Lock::new(Mode::Remove);
        assert!(matches!(enter(&mut l, "old"), Outcome::Check(_)));
        assert_eq!(l.checked(false), Outcome::None);
        enter(&mut l, "old");
        assert_eq!(l.checked(true), Outcome::Remove);
        l.saved(Ok("Password removed"));
        assert_eq!(l.key(LockKey::Enter), Outcome::Close);
    }

    #[test]
    fn the_field_is_bounded_and_ignores_control_characters() {
        let mut l = Lock::new(Mode::Unlock);
        for _ in 0..MAX_LEN + 10 {
            l.key(LockKey::Char('a'));
        }
        assert_eq!(l.typed(), MAX_LEN);
        let mut l = Lock::new(Mode::Unlock);
        l.key(LockKey::Char('\u{7}'));
        l.key(LockKey::Char('\t'));
        assert_eq!(l.typed(), 0);
    }

    #[test]
    fn secrets_are_drawn_only_when_asked_and_never_printed() {
        assert_eq!(std::format!("{:?} {:?}", Outcome::Check(String::from("hunter2")), Outcome::KeepKey(String::from(KEY))), "Check(..) KeepKey(..)");
        let (m, screen) = (Metrics::for_screen(800), Rect::new(0, 0, 1280, 800));
        let shot = |l: &Lock| {
            let mut c = Canvas::new(1280, 800, 0);
            l.draw(&mut c, &m, screen, screen, &Palette::default(), ("12:34", "Monday"));
            c
        };
        let mut a = Lock::new(Mode::Unlock);
        let mut b = Lock::new(Mode::Unlock);
        type_str(&mut a, "aaaaaa");
        type_str(&mut b, "zzzzzz");
        assert!(shot(&a).pixels() == shot(&b).pixels(), "hidden: only the length shows");
        // The eye button (first in Tab order), by keyboard.
        for l in [&mut a, &mut b] {
            l.key(LockKey::Tab);
            l.key(LockKey::Enter);
        }
        assert!(shot(&a).pixels() != shot(&b).pixels(), "revealed on request");
    }

    #[test]
    fn everything_stays_on_the_card() {
        for h in [600, 768, 1080, 2160] {
            let (m, screen) = (Metrics::for_screen(h as usize), Rect::new(0, 0, h * 16 / 9, h));
            let c = Lock::card(&m, screen);
            assert!(screen.intersect(&c) == c && Lock::clock_rect(&m, screen).y >= 0, "{h}: {c:?}");
            for mode in [Mode::Unlock, Mode::Create, Mode::Change, Mode::NewKey, Mode::Remove] {
                let mut l = Lock::new(mode).with_guard(true, (0, 0, 0));
                for step in [Step::Current, Step::Recover, Step::New, Step::Confirm, Step::ShowKey, Step::ProveKey, Step::Done] {
                    l.step = step;
                    let ws = l.widgets(c, m.u);
                    assert!(!ws.is_empty() && ws.iter().all(|w| c.intersect(&w.rect) == w.rect));
                }
            }
        }
    }
}
