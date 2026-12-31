//! The built-in apps' views: what the Files and System windows show and how
//! they react to clicks and keys. They only draw into a canvas and *ask* for
//! data ([`Request`]); the kernel reads the file system and hands the answers
//! back, so all of this is testable on the host.

use crate::theme::Palette;
use crate::ui::{self, Kind, Widget};
use crate::{DOUBLE_CLICK_MS, DOUBLE_CLICK_PX};
use alloc::string::String;
use alloc::vec::Vec;
use nova_gfx::{Canvas, Face, Icon, Rect, icon_side, label_fit, label_height, label_width, text_height};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub size: u64,
    /// Nova needs it: it cannot be deleted.
    pub kept: bool,
}

/// Keyboard navigation in a list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    /// Enter: open the selection.
    Open,
    /// Backspace: the parent folder.
    Back,
    /// Alt+Left / Alt+Right: the folder visited before / after this one.
    HistBack,
    HistForward,
    /// Delete: move the selection to the Recycle Bin.
    Delete,
    /// R in the Recycle Bin: put the selection back where it came from.
    Restore,
}

/// The Recycle Bin folder.
pub const TRASH: &str = "/trash";
/// Bookkeeping file inside the bin (where each item came from); the Files list hides it.
pub const TRASH_INDEX: &str = ".index";

/// The header's buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Btn {
    Back,
    Forward,
    Up,
    Delete,
    Restore,
    Empty,
}

/// Data the Files view wants the kernel to fetch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// List this folder, then call [`FilesView::set_listing`].
    List(String),
    /// Move this file or folder to the Recycle Bin.
    Trash(String),
    /// Put this item of the bin back where it came from.
    Restore(String),
    /// Delete everything in the bin for good.
    EmptyTrash,
    /// Read the start of this file, then call [`FilesView::set_preview`].
    Preview(String),
}

pub fn join(dir: &str, name: &str) -> String {
    if dir == "/" { alloc::format!("/{name}") } else { alloc::format!("{dir}/{name}") }
}

pub fn parent(path: &str) -> String {
    match path.trim_end_matches('/').rfind('/') {
        Some(0) | None => String::from("/"),
        Some(i) => String::from(&path[..i]),
    }
}

fn size_text(n: u64) -> String {
    if n < 10 * 1024 {
        alloc::format!("{n} B")
    } else if n < 10 << 20 {
        alloc::format!("{} KiB", n >> 10)
    } else {
        alloc::format!("{} MiB", n >> 20)
    }
}

/// The Files window: a folder listing on the left, a preview of the selected file on the right.
pub struct FilesView {
    pub path: String,
    entries: Vec<Entry>,
    selected: usize,
    scroll: usize,
    error: Option<String>,
    preview_name: String,
    preview: Vec<String>,
    /// The previewed file is a picture: a small version of it.
    picture: Option<Canvas>,
    /// Folders visited before this one (most recent last) and the ones undone by going back.
    back: Vec<String>,
    forward: Vec<String>,
    /// The next listing comes from the back/forward buttons: do not record it as a new step.
    jumping: bool,
    pub p: Palette,
    /// Rows closer together (Settings).
    pub compact: bool,
    /// One click opens a folder (Settings).
    pub one_click: bool,
    /// The kernel's clock in milliseconds, set before clicks.
    pub now_ms: u64,
    /// When and where one click last opened something.
    opened: Option<(u64, i32, i32)>,
    scale: i32,
    u: i32,
}

/// Bytes of a file the preview reads.
pub const PREVIEW_BYTES: usize = 4096;

impl FilesView {
    pub fn new(scale: i32, u: i32) -> Self {
        Self { path: String::from("/"), entries: Vec::new(), selected: 0, scroll: 0, error: None, preview_name: String::new(), preview: Vec::new(), picture: None, back: Vec::new(), forward: Vec::new(), jumping: false, p: Palette::default(), compact: false, one_click: false, now_ms: 0, opened: None, scale, u }
    }

    fn row_h(&self) -> i32 {
        label_height(Face::Body, self.u) + if self.compact { 6 } else { 14 } * self.u
    }

    fn header(&self, w: i32) -> Rect {
        Rect::new(0, 0, w, 46 * self.u)
    }

    fn foot_h(&self) -> i32 {
        30 * self.u
    }

    fn list_area(&self, w: i32, h: i32) -> Rect {
        let top = self.header(w).bottom();
        Rect::new(0, top, w * 3 / 5, h - top - self.foot_h())
    }

    fn preview_area(&self, w: i32, h: i32) -> Rect {
        let l = self.list_area(w, h);
        Rect::new(l.right() + self.u, l.y, w - l.right() - self.u, l.h)
    }

    fn visible_rows(&self, h: i32) -> usize {
        (self.list_area(1, h).h / self.row_h()).max(1) as usize
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn selected(&self) -> Option<&Entry> {
        self.entries.get(self.selected)
    }

    /// The folder's contents (or why it could not be read). Folders first, then files, by name;
    /// `..` on top unless this is `/`.
    pub fn set_listing(&mut self, path: &str, listing: Result<Vec<Entry>, String>) {
        if self.jumping {
            self.jumping = false;
        } else if path != self.path {
            self.back.push(core::mem::take(&mut self.path));
            self.forward.clear();
            if self.back.len() > 100 {
                self.back.remove(0);
            }
        }
        self.path = String::from(path);
        self.selected = 0;
        self.scroll = 0;
        self.clear_preview();
        self.entries.clear();
        if path != "/" {
            self.entries.push(Entry { name: String::from(".."), dir: true, size: 0, kept: true });
        }
        match listing {
            Ok(mut list) => {
                if path == TRASH {
                    list.retain(|e| e.name != TRASH_INDEX);
                }
                list.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.cmp(&b.name)));
                self.entries.extend(list);
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }

    fn clear_preview(&mut self) {
        self.preview.clear();
        self.preview_name.clear();
        self.picture = None;
    }

    /// A small version of the picture file called `name`, if that is still the one being previewed.
    pub fn set_picture(&mut self, name: &str, pic: Result<Canvas, String>) {
        if self.preview_name != name {
            return;
        }
        match pic {
            Ok(c) => self.picture = Some(c),
            Err(e) => self.preview = alloc::vec![e],
        }
    }

    /// The path of the file (not a folder) at (x, y): what a drag that starts there takes along.
    pub fn file_at(&self, x: i32, y: i32, w: i32, h: i32) -> Option<String> {
        let l = self.list_area(w, h);
        if self.in_trash() || !l.contains(x, y) {
            return None;
        }
        let e = self.entries.get(self.scroll + ((y - l.y) / self.row_h()) as usize).filter(|e| !e.dir)?;
        Some(join(&self.path, &e.name))
    }

    /// The first bytes of the selected file (or why they could not be read).
    pub fn set_preview(&mut self, name: &str, data: Result<Vec<u8>, String>) {
        self.preview_name = String::from(name);
        self.picture = None;
        self.preview = match data {
            Ok(bytes) if bytes.contains(&0) => alloc::vec![String::from("(binary file)")],
            Ok(bytes) => String::from_utf8_lossy(&bytes[..bytes.len().min(PREVIEW_BYTES)])
                .lines()
                .take(60)
                .map(|l| l.chars().map(|c| if c == '\t' { ' ' } else if c.is_control() { '?' } else { c }).collect())
                .collect(),
            Err(e) => alloc::vec![alloc::format!("cannot read: {e}")],
        };
        if self.preview.is_empty() {
            self.preview.push(String::from("(empty file)"));
        }
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }

    /// The folder before this one in the visit history.
    fn go_back(&mut self) -> Option<Request> {
        let p = self.back.pop()?;
        self.forward.push(self.path.clone());
        self.jumping = true;
        Some(Request::List(p))
    }

    fn go_forward(&mut self) -> Option<Request> {
        let p = self.forward.pop()?;
        self.back.push(self.path.clone());
        self.jumping = true;
        Some(Request::List(p))
    }

    pub fn in_trash(&self) -> bool {
        self.path == TRASH
    }

    /// The full path of the selected entry, if it can be deleted.
    fn selected_path(&self) -> Option<String> {
        let e = self.entries.get(self.selected).filter(|e| !e.kept)?;
        Some(join(&self.path, &e.name))
    }

    fn delete_selected(&mut self) -> Option<Request> {
        if self.in_trash() {
            return None;
        }
        self.selected_path().map(Request::Trash)
    }

    fn restore_selected(&mut self) -> Option<Request> {
        if !self.in_trash() {
            return None;
        }
        let e = self.entries.get(self.selected).filter(|e| e.name != "..")?;
        Some(Request::Restore(e.name.clone()))
    }

    fn enabled(&self, b: Btn) -> bool {
        match b {
            Btn::Back => self.can_go_back(),
            Btn::Forward => self.can_go_forward(),
            Btn::Up => self.path != "/",
            Btn::Delete => self.selected_path().is_some(),
            Btn::Restore => self.entries.get(self.selected).is_some_and(|e| e.name != ".."),
            Btn::Empty => self.entries.iter().any(|e| e.name != ".."),
        }
    }

    fn buttons(&self, w: i32) -> Vec<Widget<Btn>> {
        let u = self.u;
        let hdr = self.header(w);
        let (y, h) = (hdr.y + 6 * u, hdr.h - 12 * u);
        let mut out = Vec::new();
        let mut x = 8 * u;
        for (b, icon) in [(Btn::Back, Icon::ArrowLeft), (Btn::Forward, Icon::ArrowRight), (Btn::Up, Icon::ArrowUp)] {
            out.push(Widget::new(Rect::new(x, y, h, h), Kind::Quiet, "", b).icon(icon).enabled(self.enabled(b)));
            x += h + 2 * u;
        }
        let mut right = w - 8 * u;
        let set: &[(Btn, &'static str, Icon)] = if self.in_trash() { &[(Btn::Empty, "Empty bin", Icon::Trash2), (Btn::Restore, "Restore", Icon::Undo2)] } else { &[(Btn::Delete, "Delete", Icon::Trash2)] };
        for &(b, label, icon) in set {
            let bw = ui::button_w(u, label, true);
            right -= bw;
            out.push(Widget::new(Rect::new(right, y, bw, h), if b == Btn::Empty { Kind::Danger } else { Kind::Button }, label, b).icon(icon).enabled(self.enabled(b)));
            right -= 6 * u;
        }
        out
    }

    fn press(&mut self, b: Btn) -> Option<Request> {
        match b {
            Btn::Back => self.go_back(),
            Btn::Forward => self.go_forward(),
            Btn::Up if self.path != "/" => Some(Request::List(parent(&self.path))),
            Btn::Up => None,
            Btn::Delete => self.delete_selected(),
            Btn::Restore => self.restore_selected(),
            Btn::Empty => Some(Request::EmptyTrash),
        }
    }

    /// Centre of a header button, for tests and logs: "back", "forward", "up", "delete", "restore", "empty".
    pub fn button_center(&self, name: &str, w: i32) -> Option<(i32, i32)> {
        let want = match name {
            "back" => Btn::Back,
            "forward" => Btn::Forward,
            "up" => Btn::Up,
            "delete" => Btn::Delete,
            "restore" => Btn::Restore,
            _ => Btn::Empty,
        };
        self.buttons(w).into_iter().find(|b| b.act == want).map(|b| b.center())
    }

    fn select(&mut self, i: usize, h: i32) -> Option<Request> {
        if self.entries.is_empty() {
            return None;
        }
        let i = i.min(self.entries.len() - 1);
        self.selected = i;
        let rows = self.visible_rows(h);
        if i < self.scroll {
            self.scroll = i;
        } else if i >= self.scroll + rows {
            self.scroll = i + 1 - rows;
        }
        let e = &self.entries[i];
        if e.dir {
            self.clear_preview();
            None
        } else {
            Some(Request::Preview(join(&self.path, &e.name)))
        }
    }

    fn open(&mut self) -> Option<Request> {
        let e = self.entries.get(self.selected)?;
        if e.name == ".." {
            Some(Request::List(parent(&self.path)))
        } else if e.dir {
            Some(Request::List(join(&self.path, &e.name)))
        } else {
            Some(Request::Preview(join(&self.path, &e.name)))
        }
    }

    /// A click at (x, y) in a `w` x `h` content area: selects a row; clicking
    /// the selected row again opens it. With [`FilesView::one_click`] the first click opens it.
    pub fn click(&mut self, x: i32, y: i32, w: i32, h: i32) -> Option<Request> {
        if self.header(w).contains(x, y) {
            let buttons = self.buttons(w);
            let hit = buttons[ui::at(&buttons, x, y)?].act;
            return self.press(hit);
        }
        let l = self.list_area(w, h);
        if !l.contains(x, y) {
            return None;
        }
        let i = self.scroll + ((y - l.y) / self.row_h()) as usize;
        if i >= self.entries.len() {
            return None;
        }
        if self.one_click {
            // The second half of a double-click out of habit must not open what the new folder shows there.
            if self.opened.take().is_some_and(|(t, ox, oy)| self.now_ms.saturating_sub(t) <= DOUBLE_CLICK_MS && (x - ox).abs() <= DOUBLE_CLICK_PX && (y - oy).abs() <= DOUBLE_CLICK_PX) {
                return None;
            }
            self.opened = Some((self.now_ms, x, y));
            self.select(i, h);
            self.open()
        } else if i == self.selected {
            self.open()
        } else {
            self.select(i, h)
        }
    }

    /// Selects the row under (x, y) without opening it (a right-click).
    pub fn point_at(&mut self, x: i32, y: i32, w: i32, h: i32) -> Option<Request> {
        let l = self.list_area(w, h);
        let i = self.scroll + ((y - l.y) / self.row_h()).max(0) as usize;
        if !l.contains(x, y) || i >= self.entries.len() || i == self.selected { None } else { self.select(i, h) }
    }

    pub fn key(&mut self, nav: Nav, h: i32) -> Option<Request> {
        let page = self.visible_rows(h);
        let last = self.entries.len().saturating_sub(1);
        match nav {
            Nav::Up => self.select(self.selected.saturating_sub(1), h),
            Nav::Down => self.select((self.selected + 1).min(last), h),
            Nav::Home => self.select(0, h),
            Nav::End => self.select(last, h),
            Nav::PageUp => self.select(self.selected.saturating_sub(page), h),
            Nav::PageDown => self.select((self.selected + page).min(last), h),
            Nav::Open => self.open(),
            Nav::Back if self.path != "/" => Some(Request::List(parent(&self.path))),
            Nav::Back => None,
            Nav::HistBack => self.go_back(),
            Nav::HistForward => self.go_forward(),
            Nav::Delete => self.delete_selected(),
            Nav::Restore => self.restore_selected(),
        }
    }

    /// What is listed, from the top.
    pub fn names(&self) -> Vec<String> {
        self.entries.iter().map(|e| e.name.clone()).collect()
    }

    /// Screen position (content coordinates) of the middle of row `i`, if visible.
    pub fn row_center(&self, i: usize, w: i32, h: i32) -> Option<(i32, i32)> {
        let l = self.list_area(w, h);
        let r = i.checked_sub(self.scroll)?;
        (r < self.visible_rows(h)).then(|| (l.x + l.w / 2, l.y + r as i32 * self.row_h() + self.row_h() / 2))
    }

    pub fn render(&self, c: &mut Canvas) {
        let (w, h) = (c.width() as i32, c.height() as i32);
        let (u, s, p) = (self.u, self.scale, &self.p);
        let all = c.bounds();
        c.fill(all, p.panel);
        let hdr = self.header(w);
        c.fill(hdr, p.side);
        let buttons = self.buttons(w);
        for b in &buttons {
            ui::draw(c, b, p, u, 0, false, hdr);
        }
        // The folder, between the two groups of buttons, in a field of its own.
        let left = buttons[2].rect.right() + 8 * u;
        let right = buttons[3..].iter().map(|b| b.rect.x).min().unwrap_or(w) - 8 * u;
        let place = Rect::new(left, hdr.y + 7 * u, (right - left).max(0), hdr.h - 14 * u);
        c.fill_round(place, 8 * u, p.field, hdr);
        c.ring(place, 8 * u, u, p.edge, hdr);
        let (icon, title) = if self.in_trash() { (Icon::Trash2, "Recycle Bin") } else { (Icon::FolderOpen, self.path.as_str()) };
        let is = icon_side(18, u);
        c.icon(place.x + 10 * u, place.y + (place.h - is) / 2, icon, 18, u, p.accent_ink, place);
        c.label_left(Rect::new(place.x + 18 * u + is, place.y, place.w - 26 * u - is, place.h), Face::Body, u, p.ink, title, place);

        let l = self.list_area(w, h);
        let rh = self.row_h();
        if let Some(e) = &self.error {
            c.label_left(Rect::new(l.x + 14 * u, l.bottom() - 30 * u, l.w - 28 * u, 30 * u), Face::Body, u, p.danger, e, l);
        }
        for (row, (i, e)) in self.entries.iter().enumerate().skip(self.scroll).take(self.visible_rows(h)).enumerate() {
            let r = Rect::new(l.x, l.y + row as i32 * rh, l.w, rh);
            let on = i == self.selected;
            if on {
                c.fill(r, p.selected);
                c.fill(Rect::new(r.x, r.y, 3 * u, r.h), p.accent);
            }
            let icon = if e.name == ".." { Icon::Undo2 } else if e.dir { Icon::Folder } else { Icon::FileText };
            c.icon(r.x + 14 * u, r.y + (rh - is) / 2, icon, 18, u, if e.dir { p.accent_ink } else { p.dim }, r);
            let name = if e.name == ".." { "Up one folder" } else { e.name.as_str() };
            let size = if e.dir { String::new() } else { size_text(e.size) };
            let sw = label_width(Face::Small, u, &size);
            let x = r.x + 24 * u + is;
            c.label_left(Rect::new(x, r.y, r.right() - x - sw - 24 * u, rh), Face::Body, u, if e.name == ".." { p.dim } else { p.ink }, name, r);
            c.label_left(Rect::new(r.right() - sw - 14 * u, r.y, sw + u, rh), Face::Small, u, p.dim, &size, r);
        }
        if self.error.is_none() && self.entries.iter().all(|e| e.name == "..") {
            let mid = Rect::new(l.x, l.y + l.h * 2 / 5, l.w, 34 * u);
            c.icon_center(mid, if self.in_trash() { Icon::Trash2 } else { Icon::FolderOpen }, 32, u, p.faint, l);
            c.label_center(mid.offset(0, 38 * u), Face::Strong, u, p.ink, if self.in_trash() { "The Recycle Bin is empty" } else { "This folder is empty" }, l);
        }
        if self.entries.len() > self.visible_rows(h) {
            // A scroll indicator.
            let total = self.entries.len() as i32;
            let bar_h = (l.h * self.visible_rows(h) as i32 / total).max(12 * u);
            let y = l.y + (l.h - bar_h) * self.scroll as i32 / (total - self.visible_rows(h) as i32).max(1);
            c.fill_round(Rect::new(l.right() - 6 * u, y + 2 * u, 4 * u, bar_h - 4 * u), 2 * u, p.edge, l);
        }

        let v = self.preview_area(w, h);
        c.fill(v, p.side);
        c.fill(Rect::new(v.x - u, v.y, u, v.h), p.edge);
        if self.preview_name.is_empty() {
            let mid = Rect::new(v.x, v.y + v.h * 2 / 5, v.w, 34 * u);
            c.icon_center(mid, Icon::Eye, 32, u, p.faint, v);
            c.label_center(mid.offset(0, 38 * u), Face::Small, u, p.dim, "Select a file to preview it", v);
        } else {
            c.label(v.x + 14 * u, v.y + 10 * u, Face::Strong, u, p.ink, &label_fit(Face::Strong, u, &self.preview_name, v.w - 28 * u), v);
            let top = v.y + 18 * u + label_height(Face::Strong, u);
            if let Some(pic) = &self.picture {
                // As large as fits, in its own shape.
                let (rw, rh) = ((v.w - 28 * u).max(1), (v.bottom() - top - 14 * u).max(1));
                let (pw, ph) = (pic.width() as i32, pic.height() as i32);
                let (w, h) = if pw * rh > ph * rw { (rw, (ph * rw / pw).max(1)) } else { ((pw * rh / ph).max(1), rh) };
                c.blit_scaled(pic, Rect::new(v.x + 14 * u, top, w.min(pw * u), h.min(ph * u)), 6 * u, 255, true, v);
            }
            let lh = text_height(s) + 2 * u;
            // Long lines wrap at the pane's width.
            let per_line = ((v.w - 28 * u) / nova_gfx::cell_size(s).0).max(1) as usize;
            let rows = self.preview.iter().flat_map(|line| {
                let chars: Vec<char> = line.chars().collect();
                let n = chars.len().div_ceil(per_line).max(1);
                (0..n).map(move |i| chars[(i * per_line).min(chars.len())..((i + 1) * per_line).min(chars.len())].iter().collect::<String>())
            });
            for (k, row) in rows.enumerate().take(if self.picture.is_some() { 0 } else { usize::MAX }) {
                let y = top + k as i32 * lh;
                if y + lh > v.bottom() {
                    break;
                }
                c.text(v.x + 14 * u, y, s, p.ink, &row, v);
            }
        }

        let foot = Rect::new(0, h - self.foot_h(), w, self.foot_h());
        c.fill(foot, p.side);
        c.fill(Rect::new(0, foot.y, w, u), p.edge);
        let n = self.entries.iter().filter(|e| e.name != "..").count();
        let help = if self.in_trash() { "R restores the selected item" } else { "Enter opens \u{00B7} Ctrl+E edits in Notes \u{00B7} Del moves to the bin" };
        let text = alloc::format!("{n} item{}   {help}", if n == 1 { "" } else { "s" });
        c.label_left(Rect::new(14 * u, foot.y, w - 28 * u, foot.h), Face::Small, u, p.dim, &text, foot);
    }
}

/// A "label: value" page (the System window). Lines without a label are headings; what does not fit is left out.
pub fn render_info(c: &mut Canvas, p: &Palette, u: i32, lines: &[(String, String)]) {
    let all = c.bounds();
    c.fill(all, p.panel);
    let lh = label_height(Face::Body, u) + 7 * u;
    let label_w = lines.iter().map(|(l, _)| label_width(Face::Body, u, l)).max().unwrap_or(0) + 24 * u;
    let mut y = 14 * u;
    for (label, value) in lines {
        if label.is_empty() {
            c.label(18 * u, y, Face::Title, u, p.ink, value, all);
            y += label_height(Face::Title, u) + 8 * u;
            continue;
        }
        c.label(18 * u, y, Face::Body, u, p.dim, label, all);
        c.label(18 * u + label_w, y, Face::Body, u, p.ink, &label_fit(Face::Body, u, value, all.w - label_w - 36 * u), all);
        y += lh;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;

    fn e(name: &str, dir: bool, size: u64) -> Entry {
        Entry { name: String::from(name), dir, size, kept: false }
    }

    const W: i32 = 600;
    const H: i32 = 400;

    fn view() -> FilesView {
        let mut v = FilesView::new(2, 1);
        v.set_listing("/docs", Ok(vec![e("b.txt", false, 5), e("sub", true, 0), e("a.txt", false, 20000)]));
        v
    }

    #[test]
    fn what_nova_needs_has_no_way_to_be_deleted() {
        let mut v = FilesView::new(2, 1);
        v.set_listing("/", Ok(vec![Entry { kept: true, ..e("system", true, 0) }, e("mine", false, 1)]));
        assert_eq!(v.key(Nav::Delete, H), None);
        let (x, y) = v.button_center("delete", W).unwrap();
        assert_eq!(v.click(x, y, W, H), None);
        v.key(Nav::Down, H);
        assert_eq!(v.key(Nav::Delete, H), Some(Request::Trash(String::from("/mine"))));
        let (x, y) = v.row_center(1, W, H).unwrap();
        assert_eq!(v.file_at(x, y, W, H).as_deref(), Some("/mine"));
        let (x, y) = v.row_center(0, W, H).unwrap();
        assert_eq!(v.file_at(x, y, W, H), None, "folders stay where they are");
    }

    #[test]
    fn a_picture_is_previewed_unless_another_file_was_picked_meanwhile() {
        let mut v = view();
        v.set_preview("a.png", Ok(b"loading".to_vec()));
        v.set_picture("b.png", Ok(Canvas::new(4, 4, 0xABCDEF)));
        let shot = |v: &FilesView| {
            let mut c = Canvas::new(W as usize, H as usize, 0);
            v.render(&mut c);
            c.pixels().contains(&0xABCDEF)
        };
        assert!(!shot(&v));
        v.set_picture("a.png", Ok(Canvas::new(40, 40, 0xABCDEF)));
        assert!(shot(&v));
        v.set_preview("a.txt", Ok(b"text".to_vec()));
        assert!(!shot(&v));
    }

    #[test]
    fn back_and_forward_follow_the_visited_folders() {
        let mut v = FilesView::new(2, 1);
        v.set_listing("/", Ok(Vec::new()));
        assert!(!v.can_go_back() && !v.can_go_forward());
        v.set_listing("/docs", Ok(alloc::vec![e("a", true, 0)]));
        v.set_listing("/docs/a", Ok(Vec::new()));
        assert!(v.can_go_back());
        assert_eq!(v.key(Nav::HistBack, 300), Some(Request::List(String::from("/docs"))));
        v.set_listing("/docs", Ok(Vec::new()));
        assert!(v.can_go_forward(), "going back keeps the way forward");
        assert_eq!(v.key(Nav::HistForward, 300), Some(Request::List(String::from("/docs/a"))));
        v.set_listing("/docs/a", Ok(Vec::new()));
        assert!(!v.can_go_forward());
        // Back twice reaches the first folder, then there is nothing more.
        v.key(Nav::HistBack, 300);
        v.set_listing("/docs", Ok(Vec::new()));
        v.key(Nav::HistBack, 300);
        v.set_listing("/", Ok(Vec::new()));
        assert_eq!(v.key(Nav::HistBack, 300), None);
        // A new folder after going back forgets the forward steps.
        v.set_listing("/bin", Ok(Vec::new()));
        assert!(!v.can_go_forward());
        // Refreshing the same folder is not a step.
        let n = v.back.len();
        v.set_listing("/bin", Ok(Vec::new()));
        assert_eq!(v.back.len(), n);
    }

    #[test]
    fn delete_and_restore_make_requests() {
        let mut v = FilesView::new(2, 1);
        v.set_listing("/docs", Ok(alloc::vec![e("a.txt", false, 3)]));
        v.key(Nav::Down, 300);
        assert_eq!(v.key(Nav::Delete, 300), Some(Request::Trash(String::from("/docs/a.txt"))));
        assert_eq!(v.key(Nav::Restore, 300), None, "restore only works in the bin");
        let (x, y) = v.button_center("delete", 600).unwrap();
        assert_eq!(v.click(x, y, 600, 300), Some(Request::Trash(String::from("/docs/a.txt"))));
        v.set_listing(TRASH, Ok(alloc::vec![e("a.txt", false, 3), e(TRASH_INDEX, false, 9)]));
        assert_eq!(v.entries().len(), 2, "the index file is hidden (.. and a.txt)");
        v.key(Nav::Down, 300);
        assert_eq!(v.key(Nav::Delete, 300), None, "nothing is deleted from inside the bin");
        assert_eq!(v.key(Nav::Restore, 300), Some(Request::Restore(String::from("a.txt"))));
        let (x, y) = v.button_center("empty", 600).unwrap();
        assert_eq!(v.click(x, y, 600, 300), Some(Request::EmptyTrash));
        let mut c = Canvas::new(600, 300, 0);
        v.render(&mut c);
    }

    #[test]
    fn paths() {
        assert_eq!(join("/", "bin"), "/bin");
        assert_eq!(join("/bin", "ls"), "/bin/ls");
        assert_eq!(parent("/bin/ls"), "/bin");
        assert_eq!(parent("/bin"), "/");
        assert_eq!(parent("/"), "/");
        assert_eq!(size_text(5), "5 B");
        assert_eq!(size_text(20000), "19 KiB");
        assert_eq!(size_text(50 << 20), "50 MiB");
    }

    #[test]
    fn listing_is_sorted_with_parent_first() {
        let v = view();
        let names: Vec<_> = v.entries().iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["..", "sub", "a.txt", "b.txt"]);
        let mut root = FilesView::new(2, 1);
        root.set_listing("/", Ok(vec![e("bin", true, 0)]));
        assert_eq!(root.entries().len(), 1, "no .. at the root");
        root.set_listing("/x", Err(String::from("no such file or directory")));
        assert_eq!(root.entries().len(), 1);
    }

    #[test]
    fn keyboard_navigation() {
        let mut v = view();
        assert_eq!(v.key(Nav::Down, H), None, "sub is a folder: nothing to preview");
        assert_eq!(v.key(Nav::Down, H), Some(Request::Preview(String::from("/docs/a.txt"))));
        assert_eq!(v.key(Nav::End, H), Some(Request::Preview(String::from("/docs/b.txt"))));
        assert_eq!(v.key(Nav::Down, H), Some(Request::Preview(String::from("/docs/b.txt"))), "stays on the last");
        v.key(Nav::Home, H);
        assert_eq!(v.key(Nav::Open, H), Some(Request::List(String::from("/"))), ".. goes up");
        v.key(Nav::Down, H);
        assert_eq!(v.key(Nav::Open, H), Some(Request::List(String::from("/docs/sub"))));
        assert_eq!(v.key(Nav::Back, H), Some(Request::List(String::from("/"))));
    }

    #[test]
    fn clicking_selects_then_opens() {
        let mut v = view();
        let (x, y) = v.row_center(1, W, H).unwrap();
        assert_eq!(v.click(x, y, W, H), None);
        assert_eq!(v.selected().unwrap().name, "sub");
        assert_eq!(v.click(x, y, W, H), Some(Request::List(String::from("/docs/sub"))));
        let (x, y) = v.row_center(3, W, H).unwrap();
        assert_eq!(v.click(x, y, W, H), Some(Request::Preview(String::from("/docs/b.txt"))));
        assert_eq!(v.click(5, 2, W, H), None, "header");
        let (x, _) = v.row_center(0, W, H).unwrap();
        assert_eq!(v.click(x, H - 60, W, H), None, "below the last row");
    }

    #[test]
    fn one_click_opens_at_once_and_a_double_click_opens_only_once() {
        let mut v = view();
        v.one_click = true;
        v.now_ms = 1000;
        let (x, y) = v.row_center(1, W, H).unwrap();
        assert_eq!(v.click(x, y, W, H), Some(Request::List(String::from("/docs/sub"))));
        v.set_listing("/docs/sub", Ok(vec![e("deeper", true, 0)]));
        v.now_ms = 1200;
        assert_eq!(v.click(x + 1, y, W, H), None, "the second half of a double-click");
        v.now_ms = 1300;
        assert_eq!(v.click(x, y, W, H), Some(Request::List(String::from("/docs/sub/deeper"))), "a third click counts again");
        // Another row straight away is a click of its own; a file shows its preview.
        let mut v = view();
        v.one_click = true;
        v.click(x, y, W, H);
        let (x, y) = v.row_center(3, W, H).unwrap();
        assert_eq!(v.click(x, y, W, H), Some(Request::Preview(String::from("/docs/b.txt"))));
        // A right-click still only selects, so things can be deleted without opening them.
        let (x, y) = v.row_center(1, W, H).unwrap();
        assert_eq!(v.point_at(x, y, W, H), None);
        assert_eq!(v.key(Nav::Delete, H), Some(Request::Trash(String::from("/docs/sub"))));
    }

    #[test]
    fn long_lists_scroll() {
        let mut v = FilesView::new(2, 1);
        v.set_listing("/", Ok((0..100).map(|i| e(&std::format!("f{i:03}"), false, 1)).collect()));
        let rows = v.visible_rows(H);
        assert!(rows < 100);
        assert!(v.row_center(rows, W, H).is_none());
        v.key(Nav::End, H);
        assert_eq!(v.selected().unwrap().name, "f099");
        assert!(v.row_center(99, W, H).is_some(), "the selection is scrolled into view");
        assert!(v.row_center(0, W, H).is_none());
        v.key(Nav::PageUp, H);
        assert_eq!(v.selected().unwrap().name, std::format!("f{:03}", 99 - rows));
    }

    #[test]
    fn previews() {
        let mut v = view();
        v.set_preview("a.txt", Ok(b"line one\n\tline two\x07\n".to_vec()));
        assert_eq!(v.preview, vec!["line one", " line two?"]);
        v.set_preview("x", Ok(vec![0x7F, 0x45, 0x4C, 0x46, 0]));
        assert_eq!(v.preview, vec!["(binary file)"]);
        v.set_preview("e", Ok(Vec::new()));
        assert_eq!(v.preview, vec!["(empty file)"]);
        v.set_preview("e", Err(String::from("I/O error")));
        assert_eq!(v.preview, vec!["cannot read: I/O error"]);
    }

    #[test]
    fn render_draws_the_selection() {
        let mut v = view();
        v.key(Nav::Down, H);
        let mut c = Canvas::new(W as usize, H as usize, 0);
        v.render(&mut c);
        let (_, y) = v.row_center(1, W, H).unwrap();
        assert_eq!(c.get(1, y), Some(v.p.accent), "selection marker on the left edge");
        assert_eq!(c.get(W - 2, H - 2), Some(v.p.side), "footer");
        let mut c2 = Canvas::new(300, 200, 0);
        render_info(&mut c2, &v.p, 1, &[(String::new(), String::from("Nova")), (String::from("CPUs"), String::from("4"))]);
        assert!(c2.pixels().contains(&v.p.ink));
    }
}
