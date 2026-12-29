//! Movement: windows that grow, shrink and glide, crossfades for everything that appears or goes away,
//! and buttons that light up softly.
//!
//! The desktop's state always changes at once; an animation is only how the change is *shown*. So input
//! never waits for one, and with motion off ([`crate::theme::Effects`]) nothing here is ever used.
//! Animations run on the clock, not on a frame count: a slow machine shows fewer frames, not a slower
//! movement.

use crate::theme::ease;
use crate::{Desktop, Hit, State};
use alloc::vec::Vec;
use nova_gfx::{Canvas, Rect};

pub const WINDOW_MS: u64 = 190;
pub const FADE_MS: u64 = 150;
pub const SCREEN_MS: u64 = 260;
const LIT_MS: u64 = 110;

/// Where a clock-driven change is: 0 at the start, 255 when done.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Run {
    /// Set on the first frame, so time spent before it (reading a folder) is not skipped.
    start: Option<u64>,
    pub k: u32,
}

impl Run {
    fn step(&mut self, now: u64, ms: u64) -> bool {
        let start = *self.start.get_or_insert(now);
        self.k = ease(now.saturating_sub(start), ms);
        self.k >= 255
    }
}

pub(crate) struct WinAnim {
    pub id: u32,
    /// The window's picture, taken when the first frame is drawn.
    pub snap: Option<Canvas>,
    pub from: Rect,
    pub to: Rect,
    pub leaving: bool,
    /// Fades as well as moves.
    pub fade: bool,
    pub run: Run,
}

impl WinAnim {
    pub fn rect(&self) -> Rect {
        let k = self.run.k as i32;
        let l = |a: i32, b: i32| a + (b - a) * k / 255;
        Rect::new(l(self.from.x, self.to.x), l(self.from.y, self.to.y), l(self.from.w, self.to.w).max(1), l(self.from.h, self.to.h).max(1))
    }

    pub fn alpha(&self) -> u32 {
        match (self.fade, self.leaving) {
            (false, _) => 255,
            (true, false) => self.run.k,
            (true, true) => 255 - self.run.k,
        }
    }
}

/// The old picture of a part of the screen, fading away over the new one.
pub(crate) struct Cross {
    pub rect: Rect,
    pub old: Option<Canvas>,
    pub run: Run,
    ms: u64,
}

/// What rises a little as it fades in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Riser {
    Menu,
    Panel,
    Toast,
}

#[derive(Default)]
pub(crate) struct Motion {
    pub wins: Vec<WinAnim>,
    pub cross: Vec<Cross>,
    pub rise: Option<(Riser, Rect, Run)>,
    /// Setup's page sliding in: from the right (true) or left.
    pub slide: Option<(Canvas, bool, Run)>,
    /// The thing the pointer is on lighting up, and the one it left going dark.
    lit: Run,
    was: Option<(Hit, u32, Run)>,
    last: u64,
}

/// `r` drawn a little smaller, around its centre.
fn shrunk(r: Rect) -> Rect {
    Rect::new(r.x + r.w / 28, r.y + r.h / 28, r.w - r.w / 14, r.h - r.h / 14)
}

impl Desktop {
    /// The part of the screen `r` is about to look different: fade from what is there now.
    pub(crate) fn cross(&mut self, r: Rect, ms: u64) {
        let r = r.intersect(&self.screen());
        if self.fx.motion && !r.is_empty() {
            self.motion.cross.push(Cross { rect: r, old: None, run: Run::default(), ms });
            self.add_damage(r);
        }
    }

    pub(crate) fn rise(&mut self, what: Riser, r: Rect) {
        if self.fx.motion {
            self.motion.rise = Some((what, r, Run::default()));
        }
    }

    /// How far below its place `what` is drawn right now.
    pub(crate) fn risen(&self, what: Riser) -> i32 {
        match &self.motion.rise {
            Some((w, _, run)) if *w == what => (255 - run.k as i32) * 14 * self.m.u / 255,
            _ => 0,
        }
    }

    fn start_window(&mut self, id: u32, from: Rect, to: Rect, leaving: bool, fade: bool) {
        self.motion.wins.retain(|a| a.id != id);
        self.motion.wins.push(WinAnim { id, snap: None, from, to, leaving, fade, run: Run::default() });
    }

    /// Window `id` just appeared (from its taskbar button if it was minimised).
    pub(crate) fn animate_in(&mut self, id: u32, was: State) {
        if !self.fx.motion {
            return;
        }
        let Some(r) = self.window(id).map(|w| w.rect) else { return };
        let from = match was {
            State::Minimized => self.task_rect(id).unwrap_or(shrunk(r)),
            _ => shrunk(r),
        };
        self.start_window(id, from, r, false, true);
    }

    /// Window `id` is about to go (`to` its taskbar button, or just fade).
    pub(crate) fn animate_out(&mut self, id: u32, minimize: bool) {
        if !self.fx.motion {
            return;
        }
        let Some(r) = self.window(id).map(|w| w.rect) else { return };
        let to = if minimize { self.task_rect(id).unwrap_or(shrunk(r)) } else { shrunk(r) };
        self.start_window(id, r, to, true, true);
    }

    /// Window `id` changed from `from` to its present size (maximised, restored).
    pub(crate) fn animate_size(&mut self, id: u32, from: Rect) {
        if let Some(r) = self.window(id).map(|w| w.rect).filter(|_| self.fx.motion) {
            self.start_window(id, from, r, false, false);
        }
    }

    pub(crate) fn drop_anim(&mut self, id: u32) {
        self.motion.wins.retain(|a| a.id != id);
    }

    pub(crate) fn anim(&self, id: u32) -> Option<&WinAnim> {
        self.motion.wins.iter().find(|a| a.id == id && a.snap.is_some())
    }

    /// How brightly `h` is lit by the pointer, 0..=255.
    pub(crate) fn lit(&self, h: Hit) -> u32 {
        if h == self.hover {
            return if self.fx.motion { self.motion.lit.k } else { 255 };
        }
        match &self.motion.was {
            Some((w, from, run)) if *w == h => from * (255 - run.k) / 255,
            _ => 0,
        }
    }

    /// The pointer went from `old` to something else.
    pub(crate) fn relight(&mut self, old: Hit) {
        if self.fx.motion {
            let k = self.motion.lit.k;
            if let Some((h, ..)) = self.motion.was.take()
                && let Some(r) = self.hover_rect(h)
            {
                self.add_damage(r);
            }
            self.motion.was = Some((old, k, Run::default()));
            self.motion.lit = Run::default();
        }
    }

    /// Is anything still moving?
    pub fn animating(&self) -> bool {
        let m = &self.motion;
        self.fx.motion && (!m.wins.is_empty() || !m.cross.is_empty() || m.rise.is_some() || m.slide.is_some() || m.was.is_some())
    }

    /// Moves every animation to `now` (milliseconds) and marks what it touches for redrawing.
    /// Also ends notifications whose time is up. Cheap when nothing moves.
    pub fn animate(&mut self, now: u64) {
        self.now_ms = now;
        self.expire_toast(now);
        if !self.animating() || now.saturating_sub(self.motion.last) < self.fx.frame_ms {
            return;
        }
        self.motion.last = now;
        let mut m = core::mem::take(&mut self.motion);
        let mut dirty: Vec<Rect> = Vec::new();
        m.wins.retain_mut(|a| {
            let before = a.rect();
            let done = a.run.step(now, WINDOW_MS);
            // The window's final place as well: it is drawn there from now on.
            dirty.push(self.shadow(before).union(&before));
            dirty.push(self.shadow(a.rect()).union(&a.rect()));
            if done {
                dirty.push(self.shadow(a.to).union(&a.to));
            }
            !done
        });
        m.cross.retain_mut(|c| {
            dirty.push(c.rect);
            !c.run.step(now, c.ms)
        });
        if let Some((_, r, run)) = &mut m.rise {
            dirty.push(*r);
            if run.step(now, FADE_MS + 40) {
                m.rise = None;
            }
        }
        if let Some((_, _, run)) = &mut m.slide {
            dirty.push(self.setup_rect());
            if run.step(now, SCREEN_MS) {
                m.slide = None;
            }
        }
        m.lit.step(now, LIT_MS);
        dirty.extend(self.hover_rect(self.hover));
        if let Some((h, _, run)) = &mut m.was {
            dirty.extend(self.hover_rect(*h));
            if run.step(now, LIT_MS) {
                m.was = None;
            }
        }
        self.motion = m;
        for r in dirty {
            self.add_damage(r);
        }
    }

    /// Stops everything where it would end.
    pub(crate) fn settle(&mut self) {
        self.motion = Motion::default();
        self.damage_all();
    }

    /// Composes everything that changed into `back` (the picture of the screen, without the pointer) and
    /// returns the changed rectangles. Before the first frame of an animation this takes the pictures it needs.
    pub fn render(&mut self, back: &mut Canvas) -> Vec<Rect> {
        for c in self.motion.cross.iter_mut().filter(|c| c.old.is_none()) {
            c.old = Some(back.copy_rect(c.rect));
        }
        for i in 0..self.motion.wins.len() {
            if self.motion.wins[i].snap.is_none() {
                let snap = self.window_picture(self.motion.wins[i].id);
                self.motion.wins[i].snap = snap;
            }
        }
        let rs = self.take_damage();
        for &r in &rs {
            self.scene(back, r);
        }
        rs
    }

    /// Draws the pointer over a finished picture and returns what was under it, for [`Desktop::lift_pointer`].
    pub fn put_pointer(&self, back: &mut Canvas) -> Canvas {
        let under = back.copy_rect(self.pointer_rect());
        let all = back.bounds();
        self.draw_pointer(back, all);
        under
    }

    /// Puts back what [`Desktop::put_pointer`] covered.
    pub fn lift_pointer(&self, back: &mut Canvas, under: &Canvas) {
        let r = self.pointer_rect().intersect(&back.bounds());
        if !r.is_empty() {
            back.blit(under, under.bounds(), r.x, r.y, r);
        }
    }
}
