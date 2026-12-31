//! Draws a saved page the way Vexa lays it out, to look at it on a PC:
//! `cargo run -p nova-web --example page -- PAGE.html ADDRESS WIDTH OUT.ppm [STYLES.css...]`
use nova_gfx::{Canvas, Face, Rect, rgb};
use nova_web::css::Css;
use nova_web::html::{Doc, Sheet};
use nova_web::layout::{What, layout};

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let html = nova_web::html::text(&std::fs::read(&a[0]).unwrap(), None);
    let w: i32 = a[2].parse().unwrap();
    let t = std::time::Instant::now();
    let d = Doc::parse(&html, &a[1]);
    let more: Vec<String> = a[4..].iter().map(|f| std::fs::read_to_string(f).unwrap()).collect();
    let here = d.sheets.iter().filter_map(|s| if let Sheet::Here(t) = s { Some(t.as_str()) } else { None });
    let css = Css::new(more.iter().map(String::as_str).chain(here));
    let l = layout(&d, &css, w, 1, &[]);
    println!("{:?}: {} nodes, {} items, {}x{}, {} links, {} images, sheets {:?}, {:?}", d.title, d.nodes.len(), l.items.len(), l.width, l.height, d.links.len(), d.images.len(), d.sheets.iter().filter(|s| matches!(s, Sheet::At(_))).collect::<Vec<_>>(), t.elapsed());
    nova_gfx::set_smooth(true);
    let mut c = Canvas::new(w as usize, l.height.clamp(200, 1500) as usize, l.background);
    let all = c.bounds();
    for i in &l.items {
        match &i.what {
            What::Text { face, color, text, under, .. } => {
                c.label(i.r.x, i.r.y, *face, 1, *color, text, all);
                if *under {
                    c.fill(Rect::new(i.r.x, i.r.bottom() - 2, i.r.w, 1), *color);
                }
            }
            What::Box { fill, edge, .. } => {
                if let Some(f) = fill {
                    c.fill(i.r, *f);
                }
                if let Some(e) = edge.iter().flatten().next() {
                    c.outline(i.r, *e, all);
                }
            }
            What::Image(n) => {
                c.outline(i.r, rgb(0, 160, 0), all);
                c.label(i.r.x + 2, i.r.y + 2, Face::Small, 1, rgb(0, 120, 0), &d.images[*n].alt, i.r);
            }
            What::Field(n) => {
                c.outline(i.r, rgb(0, 0, 200), all);
                c.label(i.r.x + 6, i.r.y + 6, Face::Body, 1, rgb(0, 0, 160), &format!("{}|{}", d.fields[*n].value, d.fields[*n].hint), i.r);
            }
        }
    }
    let mut out = format!("P6\n{} {}\n255\n", c.width(), c.height()).into_bytes();
    out.extend(c.pixels().iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]));
    std::fs::write(&a[3], out).unwrap();
}
