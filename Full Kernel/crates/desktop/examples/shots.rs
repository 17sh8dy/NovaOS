//! Pictures of the real screens, drawn on this PC: `cargo run --release -p nova-desktop --example shots DIR`
//! writes one PPM file per screen. For looking at a design without booting; the kernel draws the same pixels.
use nova_desktop::apps::{Entry, FilesView, render_info};
use nova_desktop::calc::Calculator;
use nova_desktop::catalog::{self, APPS};
use nova_desktop::lock::{LockKey, Mode};
use nova_desktop::notes::Notes;
use nova_desktop::overlay::{Notice, Tone};
use nova_desktop::settings::{Appearance, Cat, Facts, Settings, SettingsView};
use nova_desktop::setup::{PAGES, Setup};
use nova_desktop::theme::Perf;
use nova_desktop::ui::KeyIn;
use nova_desktop::{Desktop, PANEL};
use nova_gfx::{Canvas, Icon};

fn save(d: &Desktop, dir: &str, name: &str) {
    let mut c = Canvas::new(d.width() as usize, d.height() as usize, 0);
    d.compose(&mut c, d.screen());
    let mut out = format!("P6 {} {} 255\n", c.width(), c.height()).into_bytes();
    out.extend(c.pixels().iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]));
    std::fs::write(format!("{dir}/{name}.ppm"), out).expect("write the picture");
}

fn facts() -> Facts {
    Facts {
        id: "3f1c2b7e-5a90-4c1d-8e42-0123456789ab".into(),
        keeps: true,
        stored: "On the Nova disk, /system/settings".into(),
        about: vec![("Nova".into(), "Full Kernel".into()), ("CPUs".into(), "8 online".into()), ("Memory".into(), "16384 MiB".into())],
        ..Facts::default()
    }
}

fn desk(w: usize, h: usize, s: &Settings) -> Desktop {
    let mut d = Desktop::new(w, h, "Full Kernel");
    d.set_menu(APPS.iter().map(|a| (a.name.into(), a.id)).chain([("Lock".into(), catalog::LOCK), ("Restart".into(), catalog::RESTART)]).collect());
    d.set_icons(APPS.iter().enumerate().filter(|(i, _)| s.icons & 1 << i != 0).map(|(_, a)| (a.id, a.name.into())).collect());
    d.set_clock("17:30");
    d.set_date("Monday 28 December 2026");
    d.set_network(Some(true));
    d.apply_look(&Settings { reduce_motion: true, ..s.clone() }, 12);
    d.pointer_moved(w as i32 * 3 / 5, h as i32 * 4 / 5);
    d
}

fn main() {
    nova_gfx::set_smooth(true);
    let dir = std::env::args().nth(1).unwrap_or_else(|| ".".into());
    let dark = Settings::default();
    let light = Settings { appearance: Appearance::Light, wallpaper: 6, accent: 1, ..Settings::default() };
    for (tag, s) in [("dark", &dark), ("light", &light)] {
        let (w, h) = (1280, 800);
        let mut d = desk(w, h, s);
        save(&d, &dir, &format!("{tag}-desktop"));
        let u = d.m.u;
        let mut files = FilesView::new(2 * u, u);
        files.p = d.p;
        files.set_listing("/documents", Ok(["letters", "photos"].iter().map(|n| Entry { name: n.to_string(), dir: true, size: 0, kept: false }).chain(["notes.txt", "plan.txt"].iter().map(|n| Entry { name: n.to_string(), dir: false, size: 1234, kept: false })).collect()));
        files.key(nova_desktop::apps::Nav::End, 400);
        files.set_preview("plan.txt", Ok(b"Things to do\n- try the new setup\n- write a note\n".to_vec()));
        d.add_window(catalog::FILES, "Files", (700, 400), (420, 60), d.p.panel);
        d.set_resizable(catalog::FILES, true);
        files.render(d.content_mut(catalog::FILES).unwrap());
        d.add_window(catalog::TERMINAL, "Terminal", (560, 300), (140, 330), PANEL);
        d.set_resizable(catalog::TERMINAL, true);
        save(&d, &dir, &format!("{tag}-windows"));
        d.toggle_menu();
        d.overlay_key(KeyIn::Right);
        save(&d, &dir, &format!("{tag}-launcher"));
        d.toggle_menu();
        d.notify(Notice::new(Icon::Sparkles, Tone::Info, "Finish setting up Nova", "Continue where you left off, whenever you like.", None));
        save(&d, &dir, &format!("{tag}-toast"));
        d.notify(Notice::new(Icon::TriangleAlert, Tone::Warning, "Nothing is kept", "There is no Nova disk, so files and settings last until you restart.", None));
        let t = d.tray();
        d.pointer_moved(t.x + 5, t.y + 5);
        d.press();
        d.release();
        save(&d, &dir, &format!("{tag}-panel"));
        d.press();
        d.release();
        d.pointer_moved(1180, 250);
        d.press_right();
        save(&d, &dir, &format!("{tag}-popup"));

        let mut d = desk(w, h, s);
        d.add_window(catalog::CALC, "Calculator", (560, 460), (30, 60), d.p.panel);
        let mut calc = Calculator::new(2 * u, u);
        calc.p = d.p;
        for k in "12.5*4=".chars() {
            if let Some(k) = Calculator::key_for(KeyIn::Char(k)) {
                calc.press(k);
            }
        }
        calc.render(d.content_mut(catalog::CALC).unwrap());
        d.add_window(catalog::NOTES, "Untitled - Notes", (620, 300), (620, 60), d.p.panel);
        let mut notes = Notes::new(2 * u, u);
        notes.p = d.p;
        for ch in "Shopping\n- bread\n- tea".chars() {
            notes.key(if ch == '\n' { KeyIn::Enter } else { KeyIn::Char(ch) }, 620, 300);
        }
        notes.render(d.content_mut(catalog::NOTES).unwrap());
        d.add_window(catalog::SYSTEM, "System", (560, 260), (660, 440), d.p.panel);
        let p = d.p;
        render_info(d.content_mut(catalog::SYSTEM).unwrap(), &p, u, &[("".into(), "Nova OS".into()), ("Uptime".into(), "0h 12m".into()), ("CPUs".into(), "8 online".into())]);
        save(&d, &dir, &format!("{tag}-apps"));

        for (i, cat) in [Cat::Personal, Cat::Account, Cat::Performance, Cat::Apps].into_iter().enumerate() {
            let mut d = desk(w, h, s);
            d.add_window(catalog::SETTINGS, "Settings", (900, 600), (190, 60), d.p.panel);
            let mut v = SettingsView::new(s.clone(), u);
            v.p = d.p;
            v.facts = facts();
            v.open(cat);
            v.render(d.content_mut(catalog::SETTINGS).unwrap());
            save(&d, &dir, &format!("{tag}-settings{i}"));
        }
        for step in 0..PAGES.len() {
            let mut d = desk(w, h, s);
            d.show_setup(Setup::new(s.clone(), facts(), d.p, step, u));
            save(&d, &dir, &format!("{tag}-setup{step}"));
        }
        let mut d = desk(w, h, s);
        d.can_recover = true;
        d.show_lock(Mode::Unlock);
        for c in "secret".chars() {
            d.lock_key(LockKey::Char(c));
        }
        save(&d, &dir, &format!("{tag}-login"));
        let mut d = desk(w, h, s);
        d.show_lock(Mode::Create);
        for c in "blue kettle 7".chars() {
            d.lock_key(LockKey::Char(c));
        }
        save(&d, &dir, &format!("{tag}-create"));
        d.lock_offer_key("ABCD-EFGH-JKMN-PQRS-TVWX-YZ01".into());
        save(&d, &dir, &format!("{tag}-key"));
    }
    let hd = Settings { perf: Perf::Quality, wallpaper: 4, accent: 2, ..Settings::default() };
    let mut d = desk(2560, 1600, &hd);
    d.show_setup(Setup::new(hd.clone(), facts(), d.p, 3, 2));
    save(&d, &dir, "hd-setup3");
    let mut d = desk(800, 600, &dark);
    d.show_setup(Setup::new(dark.clone(), facts(), d.p, 3, 1));
    save(&d, &dir, "small-setup3");
}
