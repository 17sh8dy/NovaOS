//! How Nova looks: one [`Palette`] every part of the desktop draws with, made from the Settings
//! (dark or light, accent colour), the wallpapers, and [`Effects`], what the performance mode allows.

use nova_gfx::{Canvas, Color, mix, rgb};

/// All colours of the interface. Copied into the desktop and every app view, so a change of theme is
/// just a new palette and a redraw.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub dark: bool,
    /// Text: normal, secondary, and hints.
    pub ink: Color,
    pub dim: Color,
    pub faint: Color,
    /// The accent as a fill, text on top of it, and the accent used as text on a panel.
    pub accent: Color,
    pub on_accent: Color,
    pub accent_ink: Color,
    pub danger: Color,
    pub warn: Color,
    pub ok: Color,
    /// Window contents, side bars and headers, raised cards (and lit), sunken fields.
    pub panel: Color,
    pub side: Color,
    pub card: Color,
    pub card_hover: Color,
    pub field: Color,
    pub edge: Color,
    /// Window frames.
    pub border: Color,
    pub border_focus: Color,
    pub title: Color,
    pub title_focus: Color,
    /// The taskbar and its buttons.
    pub bar: Color,
    pub bar_line: Color,
    pub button: Color,
    pub button_hover: Color,
    pub button_active: Color,
    pub menu: Color,
    /// The selected row of a list.
    pub selected: Color,
}

pub struct Accent {
    pub name: &'static str,
    /// On dark backgrounds, and the deeper shade that reads on light ones.
    pub dark: Color,
    pub light: Color,
}

pub const ACCENTS: [Accent; 6] = [
    Accent { name: "Aqua", dark: rgb(0x6E, 0xE7, 0xD8), light: rgb(0x07, 0x72, 0x69) },
    Accent { name: "Blue", dark: rgb(0x7A, 0xB4, 0xFF), light: rgb(0x1F, 0x5F, 0xD6) },
    Accent { name: "Violet", dark: rgb(0xB5, 0x9C, 0xFF), light: rgb(0x6B, 0x45, 0xD8) },
    Accent { name: "Rose", dark: rgb(0xFF, 0x9A, 0xBC), light: rgb(0xC4, 0x2D, 0x63) },
    Accent { name: "Amber", dark: rgb(0xFF, 0xC8, 0x6E), light: rgb(0x9A, 0x5B, 0x00) },
    Accent { name: "Green", dark: rgb(0x8C, 0xE5, 0x9E), light: rgb(0x1D, 0x7F, 0x3E) },
];

impl Palette {
    pub const fn new(dark: bool, accent: usize) -> Self {
        let a = &ACCENTS[if accent < ACCENTS.len() { accent } else { 0 }];
        if dark {
            Self {
                dark,
                ink: rgb(0xEE, 0xF0, 0xFF),
                dim: rgb(0xA3, 0xAA, 0xCF),
                faint: rgb(0x7C, 0x84, 0xB0),
                accent: a.dark,
                on_accent: rgb(0x0B, 0x0D, 0x1C),
                accent_ink: a.dark,
                danger: rgb(0xFF, 0x6B, 0x7A),
                warn: rgb(0xFF, 0xC8, 0x6E),
                ok: rgb(0x7E, 0xE2, 0x9A),
                panel: rgb(0x10, 0x12, 0x26),
                side: rgb(0x0C, 0x0E, 0x1E),
                card: rgb(0x1A, 0x1D, 0x39),
                card_hover: rgb(0x24, 0x28, 0x4D),
                field: rgb(0x09, 0x0B, 0x18),
                edge: rgb(0x2C, 0x31, 0x5A),
                border: rgb(0x2A, 0x2F, 0x58),
                border_focus: rgb(0x4A, 0x55, 0x96),
                title: rgb(0x13, 0x16, 0x2C),
                title_focus: rgb(0x1B, 0x1F, 0x40),
                bar: rgb(0x0E, 0x10, 0x23),
                bar_line: rgb(0x26, 0x2B, 0x52),
                button: rgb(0x1C, 0x20, 0x40),
                button_hover: rgb(0x28, 0x2D, 0x57),
                button_active: rgb(0x33, 0x39, 0x6C),
                menu: rgb(0x16, 0x19, 0x32),
                selected: mix(rgb(0x10, 0x12, 0x26), a.dark, 44),
            }
        } else {
            Self {
                dark,
                ink: rgb(0x1A, 0x1D, 0x33),
                dim: rgb(0x55, 0x5C, 0x80),
                faint: rgb(0x71, 0x78, 0x9C),
                accent: a.light,
                on_accent: rgb(0xFF, 0xFF, 0xFF),
                accent_ink: a.light,
                danger: rgb(0xCC, 0x2B, 0x40),
                warn: rgb(0x9A, 0x5B, 0x00),
                ok: rgb(0x1D, 0x7F, 0x3E),
                panel: rgb(0xF6, 0xF7, 0xFC),
                side: rgb(0xEA, 0xEC, 0xF6),
                card: rgb(0xFF, 0xFF, 0xFF),
                card_hover: rgb(0xEE, 0xF0, 0xFA),
                field: rgb(0xFF, 0xFF, 0xFF),
                edge: rgb(0xCF, 0xD4, 0xE8),
                border: rgb(0xBC, 0xC2, 0xDC),
                border_focus: rgb(0x8E, 0x98, 0xC6),
                title: rgb(0xE9, 0xEB, 0xF5),
                title_focus: rgb(0xFB, 0xFC, 0xFF),
                bar: rgb(0xEE, 0xF0, 0xF9),
                bar_line: rgb(0xC9, 0xCE, 0xE4),
                button: rgb(0xE1, 0xE4, 0xF2),
                button_hover: rgb(0xD5, 0xDA, 0xED),
                button_active: rgb(0xC6, 0xCD, 0xE8),
                menu: rgb(0xFA, 0xFB, 0xFF),
                selected: mix(rgb(0xF6, 0xF7, 0xFC), a.light, 40),
            }
        }
    }
}

impl Default for Palette {
    fn default() -> Self {
        Self::new(true, 0)
    }
}

// ---- Wallpapers ----

pub struct Wallpaper {
    pub name: &'static str,
    pub top: Color,
    pub bottom: Color,
    /// Two soft lights: upper right and lower left.
    pub glow: [Color; 2],
    pub stars: bool,
}

pub const WALLPAPERS: [Wallpaper; 8] = [
    Wallpaper { name: "Night", top: rgb(0x07, 0x09, 0x1C), bottom: rgb(0x1B, 0x10, 0x3A), glow: [rgb(0x4B, 0x3A, 0xB8), rgb(0x14, 0x5C, 0x7A)], stars: true },
    Wallpaper { name: "Ocean", top: rgb(0x03, 0x12, 0x22), bottom: rgb(0x06, 0x3A, 0x4E), glow: [rgb(0x12, 0x7C, 0x96), rgb(0x1A, 0x4C, 0xA0)], stars: true },
    Wallpaper { name: "Forest", top: rgb(0x05, 0x14, 0x10), bottom: rgb(0x14, 0x36, 0x24), glow: [rgb(0x2E, 0x7D, 0x4A), rgb(0x0C, 0x5A, 0x5A)], stars: true },
    Wallpaper { name: "Ember", top: rgb(0x14, 0x07, 0x0C), bottom: rgb(0x46, 0x16, 0x1A), glow: [rgb(0xB0, 0x44, 0x24), rgb(0x7A, 0x1C, 0x50)], stars: true },
    Wallpaper { name: "Aurora", top: rgb(0x06, 0x0B, 0x1E), bottom: rgb(0x0B, 0x24, 0x30), glow: [rgb(0x2C, 0xB0, 0x8E), rgb(0x6A, 0x42, 0xC8)], stars: true },
    Wallpaper { name: "Dusk", top: rgb(0x1C, 0x1A, 0x48), bottom: rgb(0x7A, 0x3C, 0x62), glow: [rgb(0xE8, 0x86, 0x6A), rgb(0x4C, 0x3C, 0xB0)], stars: false },
    Wallpaper { name: "Dawn", top: rgb(0xC9, 0xD8, 0xF4), bottom: rgb(0xF6, 0xE3, 0xDC), glow: [rgb(0xFF, 0xF1, 0xD8), rgb(0xB4, 0xC6, 0xF4)], stars: false },
    Wallpaper { name: "Mist", top: rgb(0xDC, 0xE6, 0xEC), bottom: rgb(0xB4, 0xC8, 0xD2), glow: [rgb(0xFA, 0xFC, 0xFF), rgb(0x8E, 0xB4, 0xC0)], stars: false },
];

impl Wallpaper {
    /// Paints it over the whole of `c`.
    pub fn paint(&self, c: &mut Canvas) {
        let (w, h) = (c.width() as i32, c.height() as i32);
        c.sky(self.top, self.bottom);
        c.glow(w * 80 / 100, h * 22 / 100, w * 46 / 100, self.glow[0], 120);
        c.glow(w * 16 / 100, h * 88 / 100, w * 50 / 100, self.glow[1], 100);
        if self.stars && w > 200 {
            // A sprinkle of faint stars (a fixed pseudo-random pattern).
            let mut seed: u32 = 0x9E37_79B9;
            for _ in 0..(w * h / 9000).max(8) {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let x = (seed % w as u32) as i32;
                let y = ((seed >> 12) % h as u32) as i32;
                c.blend(x, y, rgb(0xEE, 0xF0, 0xFF), 50 + (seed >> 24) % 130);
            }
        }
    }
}

// ---- Effects ----

/// The performance mode (Settings).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Perf {
    #[default]
    Balanced,
    Performance,
    Quality,
}

/// What the desktop may spend time on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Effects {
    /// Windows, menus and pages move and fade; otherwise every change is instant.
    pub motion: bool,
    /// The shortest time between two animation frames.
    pub frame_ms: u64,
    /// How far shadows reach, in UI units (0 = none).
    pub shadow: i32,
    /// The taskbar, menus and cards show a blurred wallpaper through them.
    pub glass: bool,
    /// Scaled windows are interpolated instead of taking the nearest pixel.
    pub smooth_scale: bool,
}

impl Default for Effects {
    /// Still pictures with shadows: what tests and early boot use.
    fn default() -> Self {
        Self { motion: false, frame_ms: 20, shadow: 14, glass: false, smooth_scale: false }
    }
}

impl Effects {
    pub fn new(perf: Perf, reduce_motion: bool) -> Self {
        match perf {
            Perf::Balanced => Self { motion: !reduce_motion, frame_ms: 20, shadow: 14, glass: true, smooth_scale: false },
            Perf::Performance => Self { motion: false, frame_ms: 20, shadow: 0, glass: false, smooth_scale: false },
            Perf::Quality => Self { motion: !reduce_motion, frame_ms: 10, shadow: 24, glass: true, smooth_scale: true },
        }
    }
}

/// Progress of an animation as 0..=255, fast at first and settling gently (cubic ease-out).
pub fn ease(elapsed_ms: u64, duration_ms: u64) -> u32 {
    if elapsed_ms >= duration_ms {
        return 255;
    }
    let left = 256 - (elapsed_ms * 256 / duration_ms) as u32;
    255 - (left * left / 256 * left / 256).min(255)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// WCAG relative luminance, times 10000.
    fn luminance(c: Color) -> f64 {
        let ch = |s: u32| {
            let v = (c >> s & 0xFF) as f64 / 255.0;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * ch(16) + 0.7152 * ch(8) + 0.0722 * ch(0)
    }

    fn contrast(a: Color, b: Color) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_is_readable_in_every_theme() {
        for dark in [true, false] {
            for (i, a) in ACCENTS.iter().enumerate() {
                let p = Palette::new(dark, i);
                for (what, fg, bg) in [
                    ("ink on panel", p.ink, p.panel),
                    ("ink on card", p.ink, p.card),
                    ("dim on panel", p.dim, p.panel),
                    ("dim on card", p.dim, p.card),
                    ("ink on the selection", p.ink, p.selected),
                    ("accent text on panel", p.accent_ink, p.panel),
                    ("accent text on card", p.accent_ink, p.card),
                    ("text on the accent", p.on_accent, p.accent),
                    ("danger on card", p.danger, p.card),
                ] {
                    assert!(contrast(fg, bg) >= 4.5, "{what}, {} {}: {:.2}", a.name, if dark { "dark" } else { "light" }, contrast(fg, bg));
                }
                assert!(contrast(p.faint, p.panel) >= 3.5, "hints");
            }
        }
    }

    #[test]
    fn modes_differ_in_what_they_do() {
        let (b, p, q) = (Effects::new(Perf::Balanced, false), Effects::new(Perf::Performance, false), Effects::new(Perf::Quality, false));
        assert!(b.motion && !p.motion && q.motion);
        assert!(p.shadow == 0 && b.shadow > 0 && q.shadow > b.shadow);
        assert!(!p.glass && q.smooth_scale && !b.smooth_scale && q.frame_ms < b.frame_ms);
        for perf in [Perf::Balanced, Perf::Performance, Perf::Quality] {
            assert!(!Effects::new(perf, true).motion, "reduced motion wins in every mode");
        }
    }

    #[test]
    fn easing_runs_from_nothing_to_done() {
        assert_eq!((ease(0, 200), ease(200, 200), ease(900, 200)), (0, 255, 255));
        let v: std::vec::Vec<u32> = (0..=20).map(|i| ease(i * 10, 200)).collect();
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "{v:?}");
        assert!(v[10] > 200, "most of the way at half time");
    }

    #[test]
    fn wallpapers_paint() {
        for w in &WALLPAPERS {
            let mut c = Canvas::new(320, 200, 0);
            w.paint(&mut c);
            let first = c.get(0, 0).unwrap();
            assert!(c.pixels().iter().any(|&p| p != first), "{}", w.name);
        }
    }
}
