//! Bits the apps share: the keys they understand, and the widgets (buttons, switches, choices) that
//! Settings, first-run setup and the account card are all built from.
//!
//! A view makes a list of [`Widget`]s for its current state. The same list is drawn, hit-tested, walked
//! with Tab, and logged for the tests, so what is drawn and what can be clicked cannot disagree.

use crate::theme::Palette;
use alloc::string::String;
use alloc::vec::Vec;
use nova_gfx::{Canvas, Color, Face, Icon, Rect, icon_side, label_height, label_width, mix};

/// A key as the apps see it (the kernel maps real keyboard input onto this).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyIn {
    Char(char),
    Enter,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Tab,
    /// Shift + Tab.
    BackTab,
    Escape,
    /// Ctrl + a letter (lower case).
    Ctrl(char),
}

/// What a widget looks like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The one main action of a page, filled with the accent.
    Primary,
    Button,
    /// Text only, until pointed at.
    Quiet,
    /// A step that takes something away.
    Danger,
    /// An on/off switch.
    Switch(bool),
    /// One of a few choices side by side.
    Segment(bool),
    /// A colour to pick.
    Swatch(Color, bool),
    /// A wallpaper to pick (its number).
    Paper(usize, bool),
    /// A picture to pick; the view draws it.
    Picture(bool),
    /// An entry of a side bar.
    Nav(bool),
    /// A large selectable area; the view draws what is inside it.
    Card(bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Widget<A> {
    pub rect: Rect,
    pub kind: Kind,
    pub label: String,
    pub icon: Option<Icon>,
    pub act: A,
    pub enabled: bool,
}

impl<A> Widget<A> {
    pub fn new(rect: Rect, kind: Kind, label: &str, act: A) -> Self {
        Self { rect, kind, label: String::from(label), icon: None, act, enabled: true }
    }

    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }

    pub fn center(&self) -> (i32, i32) {
        (self.rect.x + self.rect.w / 2, self.rect.y + self.rect.h / 2)
    }
}

/// Height of a normal button.
pub fn button_h(u: i32) -> i32 {
    34 * u
}

/// Width of a button with this label (and an icon).
pub fn button_w(u: i32, label: &str, icon: bool) -> i32 {
    label_width(Face::Strong, u, label) + 32 * u + if icon { icon_side(18, u) + 8 * u } else { 0 }
}

/// The enabled widget under a point (the last one drawn wins).
pub fn at<A>(ws: &[Widget<A>], x: i32, y: i32) -> Option<usize> {
    ws.iter().rposition(|w| w.enabled && w.rect.contains(x, y))
}

/// The next enabled widget after `from` in Tab order (wrapping), or before it.
pub fn tab<A>(ws: &[Widget<A>], from: Option<usize>, back: bool) -> Option<usize> {
    let n = ws.len();
    let mut i = from.unwrap_or(if back { 0 } else { n.wrapping_sub(1) });
    for _ in 0..n {
        i = if back { (i + n - 1) % n } else { (i + 1) % n };
        if ws[i].enabled {
            return Some(i);
        }
    }
    None
}

/// Draws a widget. `lit` (0..=255) is how much the pointer lights it up, `focus` puts the keyboard ring on it.
pub fn draw<A>(c: &mut Canvas, w: &Widget<A>, p: &Palette, u: i32, lit: u32, focus: bool, clip: Rect) {
    let r = w.rect;
    if !r.inset(-4 * u).intersects(&clip) {
        return;
    }
    let lit = if w.enabled { lit } else { 0 };
    let rad = 8 * u;
    let text = |c: &mut Canvas, r: Rect, color: Color, face: Face| {
        let (icon_w, gap) = if w.icon.is_some() { (icon_side(18, u), if w.label.is_empty() { 0 } else { 8 * u }) } else { (0, 0) };
        let label = nova_gfx::label_fit(face, u, &w.label, r.w - icon_w - gap);
        let total = icon_w + gap + label_width(face, u, &label);
        let x = r.x + (r.w - total) / 2;
        if let Some(i) = w.icon {
            c.icon(x, r.y + (r.h - icon_w) / 2, i, 18, u, color, clip);
        }
        c.label(x + icon_w + gap, r.y + (r.h - label_height(face, u)) / 2, face, u, color, &label, clip);
    };
    let off = |color: Color, under: Color| if w.enabled { color } else { mix(under, color, 110) };
    match w.kind {
        Kind::Primary => {
            let fill = off(mix(p.accent, p.ink, if p.dark { lit / 5 } else { lit / 8 }), p.card);
            c.fill_round(r, rad, fill, clip);
            text(c, r.inset(6 * u), off(p.on_accent, fill), Face::Strong);
        }
        Kind::Button | Kind::Danger => {
            let ink = if w.kind == Kind::Danger { p.danger } else { p.ink };
            let face = off(mix(p.button, p.button_active, lit), p.panel);
            c.fill_round(r, rad, face, clip);
            text(c, r.inset(6 * u), off(ink, face), Face::Strong);
        }
        Kind::Quiet => {
            c.tint_round(r, rad, p.ink, lit / 12, clip);
            text(c, r.inset(6 * u), off(mix(p.dim, p.ink, lit), p.panel), Face::Strong);
        }
        Kind::Switch(on) => {
            let (tw, th) = (40 * u, 22 * u);
            let t = Rect::new(r.right() - tw, r.y + (r.h - th) / 2, tw, th);
            let track = if on { p.accent } else { mix(p.button_active, p.ink, 30 + lit / 10) };
            c.fill_round(t, th / 2, off(track, p.panel), clip);
            let k = th - 6 * u;
            let x = if on { t.right() - k - 3 * u } else { t.x + 3 * u };
            c.fill_round(Rect::new(x, t.y + 3 * u, k, k), k / 2, if on { p.on_accent } else { p.panel }, clip);
        }
        Kind::Segment(on) => {
            let fill = if on { p.accent } else { mix(p.button, p.button_active, lit) };
            c.fill_round(r, rad, fill, clip);
            text(c, r.inset(4 * u), if on { p.on_accent } else { p.ink }, Face::Strong);
        }
        Kind::Swatch(color, on) => {
            let d = r.w.min(r.h);
            let s = Rect::new(r.x + (r.w - d) / 2, r.y + (r.h - d) / 2, d, d);
            c.fill_round(s.inset(4 * u), d / 2, color, clip);
            if on {
                c.ring(s, d / 2, 2 * u, p.ink, clip);
            } else if lit > 0 {
                c.ring(s, d / 2, 2 * u, mix(p.card, p.dim, lit), clip);
            }
        }
        Kind::Paper(i, on) => {
            let paper = &crate::theme::WALLPAPERS[i.min(crate::theme::WALLPAPERS.len() - 1)];
            let inner = r.inset(3 * u);
            // A small painting of it, then its corners rounded off.
            if inner.w > 0 && inner.h > 0 {
                let mut small = Canvas::new(inner.w as usize, inner.h as usize, 0);
                paper.paint(&mut small);
                c.blit_scaled(&small, inner, 6 * u, 255, false, clip);
            }
            if on || lit > 0 {
                c.ring(r, rad, 2 * u, if on { p.accent } else { mix(p.card, p.dim, lit) }, clip);
            }
        }
        Kind::Picture(on) => {
            if on || lit > 0 {
                c.ring(r, rad, 2 * u, if on { p.accent } else { mix(p.card, p.dim, lit) }, clip);
            }
        }
        Kind::Nav(on) => {
            if on {
                c.fill_round(r, rad, p.selected, clip);
                c.fill_round(Rect::new(r.x, r.y + r.h / 4, 3 * u, r.h / 2), u, p.accent, clip);
            } else {
                c.tint_round(r, rad, p.ink, lit / 14, clip);
            }
            let side = icon_side(18, u);
            let color = if on { p.accent_ink } else { p.dim };
            if let Some(i) = w.icon {
                c.icon(r.x + 12 * u, r.y + (r.h - side) / 2, i, 18, u, color, clip);
            }
            let x = r.x + 12 * u + side + 10 * u;
            c.label_left(Rect::new(x, r.y, r.right() - x - 6 * u, r.h), if on { Face::Strong } else { Face::Body }, u, if on { p.ink } else { mix(p.dim, p.ink, lit) }, &w.label, clip);
        }
        Kind::Card(on) => {
            c.fill_round(r, 12 * u, mix(if on { mix(p.card, p.accent, 26) } else { p.card }, p.card_hover, lit * 2 / 3), clip);
            c.ring(r, 12 * u, if on { 2 * u } else { u }, if on { p.accent } else { p.edge }, clip);
        }
    }
    if focus {
        c.ring(r.inset(-3 * u), rad + 3 * u, 2 * u, p.accent_ink, clip);
    }
}

/// "NAME at (x, y)" for every enabled widget with a label, for the log the tests read.
pub fn describe<A>(ws: &[Widget<A>], (dx, dy): (i32, i32)) -> String {
    let parts: Vec<String> = ws.iter().filter(|w| w.enabled && !w.label.is_empty()).map(|w| alloc::format!("{} at ({}, {})", w.label, w.center().0 + dx, w.center().1 + dy)).collect();
    parts.join(", ")
}

/// A flat button with a centred label (Notes, Calculator).
pub fn button(c: &mut Canvas, r: Rect, label: &str, u: i32, face: Color, ink: Color) {
    let clip = c.bounds();
    c.fill_round(r, 8 * u, face, clip);
    c.label_center(r.inset(2 * u), Face::Strong, u, ink, label, r);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row() -> Vec<Widget<u32>> {
        (0..3).map(|i| Widget::new(Rect::new(10 + 60 * i, 10, 50, 30), Kind::Button, "Go", i as u32).enabled(i != 1)).collect()
    }

    #[test]
    fn hit_and_tab_skip_what_is_disabled() {
        let ws = row();
        assert_eq!(at(&ws, 15, 15), Some(0));
        assert_eq!(at(&ws, 75, 15), None, "disabled");
        assert_eq!(at(&ws, 5, 5), None);
        assert_eq!(tab(&ws, None, false), Some(0));
        assert_eq!(tab(&ws, Some(0), false), Some(2));
        assert_eq!(tab(&ws, Some(2), false), Some(0));
        assert_eq!(tab(&ws, Some(0), true), Some(2));
        assert_eq!(tab::<u32>(&[], None, false), None);
        assert_eq!(describe(&ws, (100, 0)), "Go at (135, 25), Go at (255, 25)");
    }

    #[test]
    fn every_kind_draws_inside_its_neighbourhood() {
        let p = Palette::default();
        let kinds = [Kind::Primary, Kind::Button, Kind::Quiet, Kind::Danger, Kind::Switch(true), Kind::Switch(false), Kind::Segment(true), Kind::Swatch(0xFF0000, true), Kind::Paper(2, true), Kind::Nav(true), Kind::Card(true)];
        for kind in kinds {
            let mut c = Canvas::new(200, 80, 0x010203);
            let w = Widget::new(Rect::new(40, 20, 120, 36), kind, "Label", ()).icon(Icon::Check);
            let all = c.bounds();
            draw(&mut c, &w, &p, 1, 255, true, all);
            assert!(c.pixels().iter().any(|&q| q != 0x010203), "{kind:?} draws something");
            assert_eq!((c.get(10, 10), c.get(190, 70)), (Some(0x010203), Some(0x010203)), "{kind:?} stays put");
        }
    }
}
