//! Host timing of the compositor: `cargo run --release -p nova-desktop --example bench`.
use nova_desktop::{Desktop, PANEL};
use nova_gfx::{Canvas, Rect};
use std::time::Instant;

fn time(name: &str, n: u32, mut f: impl FnMut()) {
    f();
    let t = Instant::now();
    for _ in 0..n {
        f();
    }
    println!("{name:<34} {:>8.3} ms", t.elapsed().as_secs_f64() * 1000.0 / n as f64);
}

fn main() {
    nova_gfx::set_smooth(true);
    let (w, h) = (1920usize, 1080usize);
    let mut d = Desktop::new(w, h, "bench");
    d.set_icons(vec![(1, "Terminal".into()), (2, "Files".into()), (3, "System".into())]);
    d.set_menu(vec![("Terminal".into(), 1), ("Files".into(), 2)]);
    for (i, x) in [(1u32, 200), (2, 500), (3, 800)] {
        d.add_window(i, "Window", (900, 600), (x, 60 + 60 * i as i32), PANEL);
    }
    let mut back = Canvas::new(w, h, 0);
    let all = Rect::new(0, 0, w as i32, h as i32);
    d.apply_look(&nova_desktop::settings::Settings { perf: std::env::args().nth(1).map_or(nova_desktop::theme::Perf::Balanced, |a| if a == "performance" { nova_desktop::theme::Perf::Performance } else { nova_desktop::theme::Perf::Quality }), ..Default::default() }, 12);
    for t in [1, 5000, 10000] {
        d.animate(t); // let every animation finish
    }
    time("full screen, 3 windows", 40, || d.compose(&mut back, all));
    time("taskbar only", 400, || d.compose(&mut back, d.taskbar()));
    time("one window with its shadow", 40, || d.compose(&mut back, Rect::new(780, 220, 940, 680)));
    time("pointer-sized patch", 4000, || d.compose(&mut back, Rect::new(900, 400, 24, 36)));
    // A rubber band 1500 x 900 pixels big, its corner moving back and forth.
    d.pointer_moved(5, 1000);
    d.press();
    d.pointer_moved(1500, 60);
    let mut i = 0;
    time("move a big selection box", 200, || {
        i += 1;
        d.pointer_moved(1500 + i % 2 * 8, 60 + i % 2 * 5);
        d.render(&mut back);
    });
    d.release();
    d.show_lock(nova_desktop::lock::Mode::Unlock);
    time("lock screen", 40, || d.compose(&mut back, all));
}
