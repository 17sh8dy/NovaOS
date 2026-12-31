//! Painting: the wallpaper and everything on it, composed into the kernel's back buffer one damaged
//! rectangle at a time. Drawing never changes any state, so a screen drawn in pieces is the same screen.

use crate::catalog;
use crate::lock::{Lock, Mode};
use crate::motion::Riser;
use crate::overlay::Tone;
use crate::theme::Palette;
use crate::ui::{self, Kind};
use crate::{Desktop, Hit, PANEL, State, Window};
use alloc::string::String;
use nova_gfx::{Canvas, Color, Face, Icon, Rect, icon_side, label_fit, label_height, label_width, mix, rgb};

const WHITE: Color = rgb(0xFF, 0xFF, 0xFF);
const SHADOW_DROP: i32 = 4;
const SHADOW_STRENGTH: u32 = 140;

const ARROW: [&str; 17] = [
    "X          ",
    "XX         ",
    "X.X        ",
    "X..X       ",
    "X...X      ",
    "X....X     ",
    "X.....X    ",
    "X......X   ",
    "X.......X  ",
    "X........X ",
    "X.....XXXXX",
    "X..X..X    ",
    "X.X X..X   ",
    "XX  X..X   ",
    "X    X..X  ",
    "     X..X  ",
    "      XX   ",
];

impl Desktop {
    pub(crate) fn paint_wallpaper(&mut self) {
        let (on, u) = (self.main_rect(), self.m.u);
        let paper = self.look.paper();
        let wp = &mut self.wallpaper;
        if let Some(pic) = &self.picture {
            // Every monitor is filled; what sticks out on two sides is cut off. Nothing is drawn over it.
            for &m in &self.monitors {
                wp.cover(pic, m);
            }
            self.blur = self.fx.glass.then(|| self.wallpaper.blurred());
            return;
        }
        if self.monitors.len() == 1 {
            paper.paint(wp);
        } else {
            // Every monitor has the whole picture, drawn to its own size.
            for &m in &self.monitors {
                let mut one = Canvas::new(m.w as usize, m.h as usize, 0);
                paper.paint(&mut one);
                wp.blit(&one, one.bounds(), m.x, m.y, m);
            }
        }
        // The emblem sits right of centre, where a freshly opened Terminal leaves the wallpaper visible.
        let (cx, cy) = (on.x + on.w * 84 / 100, on.y + (on.h - self.m.taskbar_h) * 50 / 100);
        let all = on;
        let base = wp.get(cx, cy).unwrap_or(0);
        let ink = if (base >> 8 & 0xFF) > 0x90 { rgb(0x20, 0x28, 0x48) } else { WHITE };
        wp.star(cx, cy - 34 * u, 30 * u, mix(base, ink, 70));
        let line = |y: i32, h: i32| Rect::new(cx - 200 * u, y, 400 * u, h);
        wp.label_center(line(cy, label_height(Face::Title, u)), Face::Title, u, mix(base, ink, 110), "Nova OS", all);
        wp.label_center(line(cy + label_height(Face::Title, u), label_height(Face::Small, u)), Face::Small, u, mix(base, ink, 80), &self.subtitle, all);
        self.blur = self.fx.glass.then(|| self.wallpaper.blurred());
    }

    /// The area a soft shadow can reach around `r` (it is cast a little downwards).
    pub(crate) fn shadow(&self, r: Rect) -> Rect {
        let (spread, drop) = (self.fx.shadow * self.m.u, SHADOW_DROP * self.m.u);
        if spread == 0 {
            return r;
        }
        Rect::new(r.x - spread, r.y - spread + drop, r.w + 2 * spread, r.h + 2 * spread)
    }

    fn cast_shadow(&self, back: &mut Canvas, r: Rect, radius: i32, alpha: u32, clip: Rect) {
        let u = self.m.u;
        if self.fx.shadow > 0 {
            back.shadow(r.offset(0, SHADOW_DROP * u), radius, self.fx.shadow * u, SHADOW_STRENGTH * alpha / 255, clip);
        }
    }

    /// A panel: frosted wallpaper under `color`, or just the colour when that costs too much.
    fn glass(&self, back: &mut Canvas, r: Rect, radius: i32, color: Color, clip: Rect) {
        let Some(blur) = &self.blur else {
            back.fill_round(r, radius, color, clip);
            return;
        };
        let corners = back.save_corners(r, radius);
        let area = r.intersect(&clip);
        back.blit(blur, area, area.x, area.y, area);
        back.tint(r, color, 205, clip);
        back.round_corners(r, &corners);
    }

    /// Redraws `area` of the screen into `back`, pointer included.
    pub fn compose(&self, back: &mut Canvas, area: Rect) {
        self.scene(back, area);
        if self.pointer_rect().intersects(&area) {
            self.draw_pointer(back, area.intersect(&self.screen()));
        }
    }

    /// Everything but the pointer.
    pub(crate) fn scene(&self, back: &mut Canvas, area: Rect) {
        let area = area.intersect(&self.screen());
        if area.is_empty() {
            return;
        }
        let locked = self.lock.as_ref();
        if let Some(l) = locked.filter(|l| l.mode == Mode::Unlock) {
            // Nothing of the desktop shows through the lock screen, only the wallpaper.
            self.backdrop(back, area, 120);
            l.draw(back, &self.m, self.main_rect(), area, &self.p, (&self.clock, &self.date));
        } else {
            if self.setup.is_some() {
                self.backdrop(back, area, 60);
                self.draw_setup(back, area);
            } else {
                self.draw_desktop(back, area);
            }
            if let Some(l) = locked {
                back.tint(area, 0, 120, area);
                self.cast_shadow(back, Lock::card(&self.m, self.main_rect()), 16 * self.m.u, 255, area);
                l.draw(back, &self.m, self.main_rect(), area, &self.p, (&self.clock, &self.date));
            }
        }
        for c in &self.motion.cross {
            if let Some(old) = c.old.as_ref().filter(|_| c.rect.intersects(&area)) {
                back.blit_alpha(old, c.rect.x, c.rect.y, 255 - c.run.k, area);
            }
        }
    }

    fn backdrop(&self, back: &mut Canvas, area: Rect, dark: u32) {
        back.blit(self.blur.as_ref().unwrap_or(&self.wallpaper), area, area.x, area.y, area);
        back.tint(area, 0, dark, area);
    }

    fn draw_setup(&self, back: &mut Canvas, area: Rect) {
        let (r, u) = (self.setup_rect(), self.m.u);
        self.cast_shadow(back, r, 18 * u, 255, area);
        if !r.intersects(&area) {
            return;
        }
        let corners = back.save_corners(r, 18 * u);
        let clip = area.intersect(&r);
        back.blit(&self.setup_pic, self.setup_pic.bounds(), r.x, r.y, clip);
        if let (Some((old, forward, run)), Some(s)) = (&self.motion.slide, &self.setup) {
            // The old page leaves one way while the new one comes in from the other, fading over it.
            let b = s.body(r.w, r.h).offset(r.x, r.y);
            let clip = clip.intersect(&b);
            back.fill_clipped(b, self.p.panel, clip);
            let far = 90 * u;
            let dir = if *forward { 1 } else { -1 };
            let k = run.k as i32;
            let part = Rect::new(b.x - r.x, b.y - r.y, b.w, b.h);
            back.blit(old, part, b.x - dir * far * k / 255, b.y, clip);
            let page = self.setup_pic.copy_rect(part);
            back.blit_alpha(&page, b.x + dir * far * (255 - k) / 255, b.y, run.k, clip);
        }
        back.round_corners(r, &corners);
        back.ring(r, 18 * u, u, self.p.border, area);
    }

    fn draw_desktop(&self, back: &mut Canvas, area: Rect) {
        let u = self.m.u;
        back.blit(&self.wallpaper, area, area.x, area.y, area);
        self.draw_icons(back, area);
        if let Some(r) = self.marquee_rect().filter(|_| self.marquee.is_some_and(|m| m.moved)) {
            back.tint(r, self.p.accent, 34, area);
            back.ring(r, 0, u, self.p.accent, area);
        }
        for w in &self.windows {
            if let Some(a) = self.anim(w.id) {
                let r = a.rect();
                if let Some(snap) = a.snap.as_ref().filter(|_| r.union(&self.shadow(r)).intersects(&area)) {
                    let radius = if w.restore.is_some() && !a.leaving { 0 } else { self.m.radius };
                    self.cast_shadow(back, r, radius, a.alpha(), area);
                    back.blit_scaled(snap, r, radius, a.alpha(), self.fx.smooth_scale, area);
                }
            } else if w.state == State::Open && w.rect.union(&self.shadow(w.rect)).intersects(&area) {
                self.draw_window(back, w, (0, 0), area);
            }
        }
        if let Some(rs) = self.resizing {
            back.ring(rs.now, self.m.radius, 2 * u, self.p.accent, area);
        }
        if self.taskbar().intersects(&area) {
            self.draw_taskbar(back, area);
        }
        if self.toast_until.is_some() {
            self.draw_toast(back, area);
        }
        if self.panel_open {
            self.draw_panel(back, area);
        }
        if self.menu_open {
            self.draw_menu(back, area);
        }
        self.draw_popup(back, area);
        if let (Some(r), Some(c)) = (self.carry_rect(), &self.carry) {
            back.fill_round(r, 8 * u, self.p.card, area);
            back.ring(r, 8 * u, u, self.p.accent, area);
            back.icon_center(Rect::new(r.x + 6 * u, r.y, 20 * u, r.h), Icon::File, 14, u, self.p.accent_ink, area);
            back.label_left(Rect::new(r.x + 30 * u, r.y, r.w - 38 * u, r.h), Face::Small, u, self.p.ink, &c.label, area);
        }
    }

    /// An app's coloured tile.
    fn tile(back: &mut Canvas, r: Rect, id: u32, icon: i32, u: i32, clip: Rect) {
        let Some(a) = catalog::app(id) else { return };
        back.fill_round_gradient(r, r.w * 26 / 100, a.tile.0, a.tile.1, clip);
        // A thin light along the top edge.
        back.fill_round(Rect::new(r.x + r.w / 5, r.y + u, r.w * 3 / 5, u), u, mix(a.tile.0, WHITE, 90), clip);
        back.icon_center(r, a.icon, icon, u, WHITE, clip);
    }

    fn draw_icons(&self, back: &mut Canvas, clip: Rect) {
        let u = self.m.u;
        for (i, icon) in self.icons.iter().enumerate() {
            let cell = self.icon_rect(i);
            if !cell.intersects(&clip) {
                continue;
            }
            if icon.selected {
                back.tint_round(cell, 10 * u, self.p.accent, 60, clip);
                back.ring(cell, 10 * u, u, self.p.accent, clip);
            } else {
                back.tint_round(cell, 10 * u, WHITE, self.lit(Hit::Icon(icon.id)) * 26 / 255, clip);
            }
            let side = if self.look.compact { 38 } else { 48 } * u;
            let th = label_height(Face::Small, u);
            let badge = Rect::new(cell.x + (cell.w - side) / 2, cell.y + (cell.h - side - th - 6 * u) / 2, side, side);
            Self::tile(back, badge, icon.id, if self.look.compact { 18 } else { 22 }, u, clip);
            // The label, with a dark edge so it stands out.
            let line = Rect::new(cell.x + 2 * u, badge.bottom() + 6 * u, cell.w - 4 * u, th);
            let inside = clip.intersect(&cell);
            // On a light wallpaper plain dark letters are clearer.
            let under = self.wallpaper.get(cell.x + cell.w / 2, line.y + th / 2).unwrap_or(0);
            if under >> 8 & 0xFF > 0x90 && !icon.selected {
                back.label_center(line, Face::Small, u, rgb(0x12, 0x16, 0x2C), &icon.label, inside);
                continue;
            }
            for (dx, dy) in [(0, 1), (1, 1), (-1, 1), (0, 2)] {
                back.label_center(line.offset(dx * u, dy * u), Face::Small, u, rgb(0x08, 0x0A, 0x18), &icon.label, inside);
            }
            back.label_center(line, Face::Small, u, WHITE, &icon.label, inside);
        }
    }

    /// A window's picture on its own (for its animation).
    pub(crate) fn window_picture(&self, id: u32) -> Option<Canvas> {
        let w = self.window(id)?;
        let mut c = Canvas::new(w.rect.w.max(1) as usize, w.rect.h.max(1) as usize, self.p.border);
        let all = c.bounds();
        self.draw_window(&mut c, w, (-w.rect.x, -w.rect.y), all);
        Some(c)
    }

    /// Draws a window, moved by `by` from where it is.
    fn draw_window(&self, back: &mut Canvas, w: &Window, by: (i32, i32), clip: Rect) {
        let (u, p) = (self.m.u, &self.p);
        let at = |r: Rect| r.offset(by.0, by.1);
        let focused = self.focus == Some(w.id);
        let frame = at(w.rect);
        // A maximised window fills the screen square; the others have round corners and a soft shadow.
        let radius = if w.restore.is_some() { 0 } else { self.m.radius };
        if radius > 0 && by == (0, 0) {
            self.cast_shadow(back, frame, radius, if focused { 255 } else { 170 }, clip);
        }
        let corners = back.save_corners(frame, radius);
        back.fill_clipped(frame, if focused { p.border_focus } else { p.border }, clip);
        let t = at(self.title_rect(w));
        let base = if focused { p.title_focus } else { p.title };
        // The title bar fades from a lighter top to its base colour.
        let top = mix(base, WHITE, if p.dark { if focused { 20 } else { 9 } } else { 120 });
        for row in 0..t.h {
            back.fill_clipped(Rect::new(t.x, t.y + row, t.w, 1), mix(top, base, (row * 255 / t.h.max(1)) as u32), clip);
        }
        back.fill_clipped(Rect::new(t.x, t.bottom() - u, t.w, u), if focused { mix(base, p.accent, 110) } else { p.border }, clip);

        let ink = if focused { p.ink } else { p.dim };
        let mut x = t.x + 10 * u;
        if let Some(a) = catalog::app(w.id) {
            let s = icon_side(18, u);
            back.icon(x, t.y + (t.h - s) / 2, a.icon, 18, u, if focused { p.accent_ink } else { p.dim }, clip);
            x += s + 8 * u;
        }
        let room = at(self.minimize_rect(w)).x - x - 8 * u;
        back.label_left(Rect::new(x, t.y, room, t.h), Face::Strong, u, ink, &w.title, clip.intersect(&t));

        let maximize = self.maximize_rect(w).map(|r| (r, if w.restore.is_some() { Icon::Copy } else { Icon::Square }, Hit::Maximize(w.id)));
        for (r, icon, hit) in [(self.minimize_rect(w), Icon::Minus, Hit::Minimize(w.id)), (self.close_rect(w), Icon::X, Hit::Close(w.id))].into_iter().chain(maximize) {
            let (r, lit) = (at(r), self.lit(hit));
            let close = icon == Icon::X;
            back.tint_round(r, 4 * u, if close { p.danger } else { p.ink }, if close { lit } else { lit / 7 }, clip);
            let glyph = if close { mix(ink, if p.dark { p.on_accent } else { WHITE }, lit) } else { mix(ink, p.ink, lit) };
            back.icon_center(r, icon, 14, u, glyph, clip.intersect(&r));
        }

        if let Some(c) = self.content_rect(w.id).map(at) {
            back.blit(&w.content, w.content.bounds(), c.x, c.y, clip.intersect(&c));
            if w.resizable && w.restore.is_none() {
                // The resize grip: three dots on a diagonal in the bottom-right corner.
                let dot = if w.id == catalog::TERMINAL { mix(PANEL, WHITE, 70) } else { mix(p.panel, p.dim, 150) };
                for k in 0..3 {
                    for j in 0..=k {
                        let d = Rect::new(c.right() - 3 * u * (j + 1), c.bottom() - 3 * u * (k - j + 1), 2 * u, 2 * u);
                        back.fill_clipped(d, dot, clip.intersect(&c));
                    }
                }
            }
        }
        back.round_corners(frame, &corners);
    }

    fn draw_taskbar(&self, back: &mut Canvas, clip: Rect) {
        let (u, p) = (self.m.u, &self.p);
        let bar = self.taskbar();
        self.glass(back, bar, 0, p.bar, clip);
        back.fill_clipped(Rect::new(bar.x, bar.y, bar.w, u), p.bar_line, clip);
        let face = |on: bool, lit: u32| if on { p.button_active } else { mix(p.button, p.button_hover, lit) };

        let l = self.launcher();
        let bg = face(self.menu_open, self.lit(Hit::Launcher));
        back.fill_round(l, 8 * u, bg, clip);
        let r = 9 * u;
        let (sx, sy) = (l.x + 10 * u + r, l.y + l.h / 2);
        let mut star = Canvas::new((2 * r + 1) as usize, (2 * r + 1) as usize, bg);
        star.star(r, r, r, p.accent_ink);
        back.blit(&star, star.bounds(), sx - r, sy - r, clip.intersect(&l));
        back.label_left(Rect::new(sx + r + 7 * u, l.y, l.right() - sx - r - 7 * u, l.h), Face::Strong, u, p.ink, "Nova", clip.intersect(&l));

        for (id, r) in self.task_buttons() {
            let Some(w) = self.window(id) else { continue };
            let focused = self.focus == Some(id) && w.state == State::Open;
            back.fill_round(r, 8 * u, face(focused, self.lit(Hit::TaskButton(id))), clip);
            // Open windows have a line under them, the focused one a long accent-coloured one.
            if w.state == State::Open {
                let lw = if focused { r.w * 2 / 5 } else { 10 * u };
                back.fill_round(Rect::new(r.x + (r.w - lw) / 2, r.bottom() - 4 * u, lw, 2 * u), u, if focused { p.accent_ink } else { p.faint }, clip);
            }
            let ink = if w.state == State::Minimized { p.dim } else { p.ink };
            let s = icon_side(18, u);
            let inside = clip.intersect(&r);
            let app = catalog::app(id);
            let named = r.w > 60 * u;
            if let Some(a) = app {
                let x = if named { r.x + 10 * u } else { r.x + (r.w - s) / 2 };
                back.icon(x, r.y + (r.h - s) / 2, a.icon, 18, u, if focused { p.accent_ink } else { ink }, inside);
            }
            if named {
                let x = r.x + if app.is_some() { 18 * u + s } else { 10 * u };
                back.label_left(Rect::new(x, r.y, r.right() - x - 8 * u, r.h), Face::Body, u, ink, &w.title, inside);
            }
        }

        // The tray: network, notifications, note and clock.
        let t = self.tray();
        back.tint_round(t, 8 * u, p.ink, if self.panel_open { 26 } else { self.lit(Hit::Tray) / 14 }, clip);
        let mut x = t.x + 10 * u;
        let s = icon_side(18, u);
        let iy = t.y + (t.h - s) / 2;
        if let Some(up) = self.net {
            back.icon(x, iy, Icon::Network, 18, u, if up { p.ink } else { p.faint }, clip);
            x += s + 10 * u;
        }
        back.icon(x, iy, if self.look.notify { Icon::Bell } else { Icon::BellOff }, 18, u, p.ink, clip);
        if self.unread {
            back.fill_round(Rect::new(x + s - 6 * u, iy - u, 8 * u, 8 * u), 4 * u, p.accent_ink, clip);
        }
        x += s + 10 * u;
        if !self.note.is_empty() {
            x = back.label(x, t.y + (t.h - self.text_h(Face::Small)) / 2, Face::Small, u, p.dim, &self.note, clip) + 10 * u;
        }
        back.label_left(Rect::new(x, t.y, t.right() - x, t.h), Face::Strong, u, p.ink, &self.clock, clip);
    }

    /// The raised, rounded sheet of a menu or panel. Returns true if any of it is in `clip`.
    fn sheet(&self, back: &mut Canvas, r: Rect, radius: i32, clip: Rect) -> bool {
        if !r.union(&self.shadow(r)).intersects(&clip) {
            return false;
        }
        self.cast_shadow(back, r, radius, 255, clip);
        self.glass(back, r, radius, self.p.menu, clip);
        back.ring(r, radius, self.m.u, self.p.border, clip);
        true
    }

    fn draw_menu(&self, back: &mut Canvas, clip: Rect) {
        let (u, p) = (self.m.u, &self.p);
        let dy = self.risen(Riser::Menu);
        let r = self.menu_rect().offset(0, dy);
        if !self.sheet(back, r, 14 * u, clip) {
            return;
        }
        let clip = clip.intersect(&r);
        let q = self.menu_search().offset(0, dy);
        back.fill_round(q, 10 * u, p.field, clip);
        back.ring(q, 10 * u, u, if self.query.is_empty() { p.edge } else { p.accent_ink }, clip);
        let s = icon_side(18, u);
        back.icon(q.x + 12 * u, q.y + (q.h - s) / 2, Icon::Search, 18, u, p.faint, clip);
        let t = Rect::new(q.x + 22 * u + s, q.y, q.w - 34 * u - s, q.h);
        if self.query.is_empty() {
            back.label_left(t, Face::Body, u, p.faint, "Type to search apps", clip);
        } else {
            back.label_left(t, Face::Body, u, p.ink, &self.query, clip);
            back.fill_clipped(Rect::new(t.x + label_width(Face::Body, u, &self.query) + u, q.y + 10 * u, 2 * u, q.h - 20 * u), p.accent_ink, clip);
        }
        let apps = self.menu_apps();
        for &i in &apps {
            let (label, id) = &self.menu[i];
            let it = self.menu_item(i).offset(0, dy);
            let lit = self.lit(Hit::MenuItem(i));
            back.tint_round(it, 10 * u, p.ink, lit / 12, clip);
            if self.menu_sel == Some(i) {
                back.tint_round(it, 10 * u, p.accent, 40, clip);
                back.ring(it, 10 * u, 2 * u, p.accent_ink, clip);
            }
            // Pointed at, a tile rises a little.
            let tile = Rect::new(it.x + (it.w - 44 * u) / 2, it.y + 10 * u - 2 * u * lit as i32 / 255, 44 * u, 44 * u);
            Self::tile(back, tile, *id, 22, u, clip);
            back.label_center(Rect::new(it.x + 2 * u, it.y + 60 * u, it.w - 4 * u, 20 * u), Face::Small, u, p.ink, label, clip);
        }
        if apps.is_empty() {
            let mid = Rect::new(r.x, r.y + 92 * u, r.w, 30 * u);
            back.label_center(mid, Face::Strong, u, p.ink, "No app has that name", clip);
            back.label_center(mid.offset(0, 24 * u), Face::Small, u, p.dim, "Press Esc to see them all", clip);
        }
        let foot = r.bottom() - 58 * u;
        back.fill_clipped(Rect::new(r.x + 14 * u, foot, r.w - 28 * u, u), p.edge, clip);
        back.label_left(Rect::new(r.x + 18 * u, foot, 160 * u, 58 * u), Face::Small, u, p.dim, "Full Kernel", clip);
        for (i, (label, id)) in self.menu.iter().enumerate().filter(|(i, _)| !apps.contains(i)) {
            let it = self.menu_item(i).offset(0, dy);
            if !it.is_empty() {
                let icon = catalog::app(*id).map_or(Icon::Power, |a| a.icon);
                ui::draw(back, &ui::Widget::new(it, Kind::Quiet, label, ()).icon(icon), p, u, self.lit(Hit::MenuItem(i)), false, clip);
            }
        }
    }

    fn draw_popup(&self, back: &mut Canvas, clip: Rect) {
        let (u, p) = (self.m.u, &self.p);
        let Some(pop) = &self.popup else { return };
        if !self.sheet(back, pop.rect, 10 * u, clip) {
            return;
        }
        for (i, it) in pop.items.iter().enumerate() {
            let r = self.popup_item(i);
            let sel = pop.sel == Some(i);
            back.tint_round(r, 7 * u, if sel { p.accent } else { p.ink }, if sel { 56 } else { self.lit(Hit::PopupItem(i)) / 10 }, clip);
            let s = icon_side(18, u);
            let away = it.icon == Icon::X || it.icon == Icon::Trash2;
            let ink = if !it.enabled { mix(p.menu, p.dim, 130) } else if away { p.danger } else { p.ink };
            back.icon(r.x + 10 * u, r.y + (r.h - s) / 2, it.icon, 18, u, if it.enabled && !away { p.dim } else { ink }, clip);
            back.label_left(Rect::new(r.x + 20 * u + s, r.y, r.w - 24 * u - s, r.h), Face::Body, u, ink, &it.label, clip);
        }
    }

    fn draw_notice(&self, back: &mut Canvas, i: usize, r: Rect, p: &Palette, clip: Rect) {
        let u = self.m.u;
        let Some(n) = self.notices.get(i) else { return };
        let tone = match n.tone {
            Tone::Info => p.accent_ink,
            Tone::Good => p.ok,
            Tone::Warning => p.warn,
        };
        let b = Rect::new(r.x + 12 * u, r.y + (r.h - 36 * u) / 2, 36 * u, 36 * u);
        back.fill_round(b, 10 * u, mix(p.card, tone, 46), clip);
        back.icon_center(b, n.icon, 18, u, tone, clip);
        let x = b.right() + 12 * u;
        let room = r.right() - x - 34 * u;
        let two = nova_gfx::label_wrap(Face::Small, u, &n.text, room);
        let lines = two.len().min(2) as i32;
        let (sh, th) = (label_height(Face::Strong, u), label_height(Face::Small, u));
        let mut y = r.y + (r.h - sh - lines * th) / 2;
        let end = back.label(x, y, Face::Strong, u, p.ink, &label_fit(Face::Strong, u, &n.title, room - 46 * u), clip);
        back.label(end + 8 * u, y + (sh - th) / 2, Face::Small, u, p.faint, &n.time, clip);
        y += sh;
        for (k, line) in two.iter().take(2).enumerate() {
            let line = if k == 1 && two.len() > 2 { label_fit(Face::Small, u, &alloc::format!("{line} \u{2026}"), room) } else { line.clone() };
            back.label(x, y, Face::Small, u, p.dim, &line, clip);
            y += th;
        }
    }

    fn draw_toast(&self, back: &mut Canvas, clip: Rect) {
        let u = self.m.u;
        let r = self.toast_rect().offset(0, self.risen(Riser::Toast));
        if self.sheet(back, r, 12 * u, clip) {
            back.tint_round(r, 12 * u, self.p.ink, self.lit(Hit::Toast) / 20, clip);
            self.draw_notice(back, 0, r, &self.p, clip);
        }
    }

    fn draw_panel(&self, back: &mut Canvas, clip: Rect) {
        let (u, p) = (self.m.u, &self.p);
        let dy = self.risen(Riser::Panel);
        let r = self.panel_rect().offset(0, dy);
        if !self.sheet(back, r, 14 * u, clip) {
            return;
        }
        let clip = clip.intersect(&r);
        back.label(r.x + 18 * u, r.y + 14 * u, Face::Title, u, p.ink, &self.clock, clip);
        back.label(r.x + 18 * u, r.y + 14 * u + self.text_h(Face::Title), Face::Small, u, p.dim, &self.date, clip);
        back.fill_clipped(Rect::new(r.x + 14 * u, r.y + 130 * u, r.w - 28 * u, u), p.edge, clip);
        back.label_left(Rect::new(r.x + 18 * u, r.y + 146 * u, 200 * u, 34 * u), Face::Strong, u, p.ink, "Notifications", clip);
        for i in 0..self.listed() {
            let n = self.notice_rect(i).offset(0, dy);
            back.fill_round(n, 10 * u, mix(p.card, p.card_hover, self.lit(Hit::Notice(i))), clip);
            back.ring(n, 10 * u, u, p.edge, clip);
            self.draw_notice(back, i, n, p, clip);
        }
        if self.notices.is_empty() {
            let mid = Rect::new(r.x, r.y + 270 * u, r.w, 36 * u);
            back.icon_center(mid, Icon::Bell, 32, u, p.faint, clip);
            back.label_center(mid.offset(0, 40 * u), Face::Strong, u, p.ink, "Nothing new", clip);
            back.label_center(mid.offset(0, 62 * u), Face::Small, u, p.dim, "What Nova has to tell you appears here", clip);
        } else if self.listed() < self.notices.len() {
            let more: String = alloc::format!("and {} older", self.notices.len() - self.listed());
            let y = self.notice_rect(self.listed()).y + dy - 2 * u;
            back.label_center(Rect::new(r.x, y, r.w, 16 * u), Face::Small, u, p.dim, &more, clip);
        }
        for (i, mut w) in self.panel_widgets().into_iter().enumerate() {
            w.rect = w.rect.offset(0, dy);
            ui::draw(back, &w, p, u, self.lit(Hit::PanelItem(i)), false, clip);
        }
    }

    pub(crate) fn draw_pointer(&self, back: &mut Canvas, clip: Rect) {
        let s = self.pointer_scale();
        let (px, py) = self.pointer;
        for (row, line) in ARROW.iter().enumerate() {
            for (col, b) in line.bytes().enumerate() {
                let c = match b {
                    b'X' => rgb(0, 0, 0),
                    b'.' => WHITE,
                    _ => continue,
                };
                back.fill_clipped(Rect::new(px + col as i32 * s, py + row as i32 * s, s, s), c, clip);
            }
        }
    }
}
