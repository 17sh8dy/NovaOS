//! Vexa's side of the kernel: fetching pages, their style sheets and pictures, in a thread of their own, and
//! handing them to the window (`crates/desktop/src/vexa.rs`).

use crate::files::{self, VFS};
use crate::kmutex::KMutex;
use crate::log::SpinLock;
use crate::{gui, kprintln, net, sched};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use nova_desktop::vexa::{Parts, VexaReq};
use nova_image::Image;
use nova_net::http;
use nova_web::css::Css;
use nova_web::html::{self, Doc, Sheet, quote};
use nova_web::url;

/// Kept with Nova's own files, so nothing deletes it by accident.
const BOOKMARKS: &str = "/system/vexa/bookmarks";
const AGENT: &str = concat!("Mozilla/5.0 (NovaOS; x86_64) Vexa/", env!("CARGO_PKG_VERSION"));
const ACCEPT: &str = "text/html,application/xhtml+xml,text/plain,text/css,image/png,image/jpeg,image/bmp;q=0.9,*/*;q=0.1";
/// The most an answer may unpack to.
const MAX_UNPACKED: usize = 8 << 20;
const MAX_REDIRECTS: usize = 10;
const MAX_SHEETS: usize = 10;
/// Style sheets are waited for this long; the page is shown without the rest.
const SHEETS_MS: u64 = 9_000;
const MAX_IMAGES: usize = 60;
/// Pictures of a page may have this many pixels, each and all together.
const MAX_PIXELS: usize = 12_000_000;
const ALL_PIXELS: usize = 24_000_000;
/// How often a page is drawn anew while its pictures arrive.
const REDRAW_MS: u64 = 1_200;

/// Decoding and laying out one at a time: each may need a lot of memory for a moment.
static WORK: KMutex<()> = KMutex::new(());

/// Style sheets and small pictures of the last pages: the next page of a site mostly uses the same ones.
struct Kept {
    url: String,
    data: Arc<Vec<u8>>,
}
static KEPT: SpinLock<Vec<Kept>> = SpinLock::new(Vec::new());
const KEEP: usize = 6 << 20;

fn now_ms() -> u64 {
    crate::interrupts::ticks() * 1000 / crate::interrupts::TICK_HZ as u64
}

fn wanted(tab: u32, serial: u32) -> bool {
    gui::with(|g| g.vexa.wants(tab, serial)) == Some(true)
}

fn say(tab: u32, serial: u32, note: &str) {
    gui::with(|g| {
        if g.vexa.progress(tab, serial, note) {
            g.render_vexa();
        }
    });
}

struct Answer {
    /// Where it came from in the end.
    url: String,
    status: u16,
    kind: String,
    charset: Option<String>,
    data: Vec<u8>,
}

/// Fetches an address, following redirects.
fn get(address: &str) -> Result<Answer, String> {
    let mut at = String::from(url::page(address));
    // The place on the page that a redirect names.
    let mut place = String::new();
    for _ in 0..=MAX_REDIRECTS {
        let u = http::parse_url(&at)?;
        let r = net::send(&u, &http::build_request(&u, AGENT, ACCEPT, "gzip"))?;
        if (300..400).contains(&r.status)
            && let Some(to) = r.header("location").and_then(|l| url::join(&at, l))
        {
            if let Some(f) = url::fragment(&to) {
                place = alloc::format!("#{f}");
            }
            at = String::from(url::page(&to));
            continue;
        }
        let kind = r.header("content-type").unwrap_or("text/html").to_ascii_lowercase();
        let charset = kind.split("charset=").nth(1).map(|c| String::from(c.split(';').next().unwrap_or("").trim().trim_matches('"')));
        let packed = r.header("content-encoding").map(|e| e.trim().to_ascii_lowercase());
        let data = match packed.as_deref() {
            None | Some("" | "identity") => r.body,
            Some("gzip" | "x-gzip") => nova_image::inflate::gzip(&r.body, MAX_UNPACKED).map_err(|_| String::from("the answer was packed wrongly or is too large"))?,
            Some(e) => return Err(alloc::format!("the site packed its answer with {}, which Vexa cannot open", quote(e))),
        };
        return Ok(Answer { url: at + &place, status: r.status, kind: String::from(kind.split(';').next().unwrap_or("").trim()), charset, data });
    }
    Err(String::from("the site sends Vexa from one address to the next without end"))
}

/// A style sheet or picture, from the last pages if it is there.
fn get_kept(address: &str) -> Result<Arc<Vec<u8>>, String> {
    if let Some(d) = url::data(address) {
        return Ok(Arc::new(d));
    }
    if let Some(d) = KEPT.with(|k| k.iter().find(|k| k.url == address).map(|k| k.data.clone())) {
        return Ok(d);
    }
    let a = get(address)?;
    if a.status != 200 {
        return Err(alloc::format!("HTTP {}", a.status));
    }
    let data = Arc::new(a.data);
    if data.len() < KEEP / 4 {
        let old: Vec<Kept> = KEPT.with(|k| {
            k.push(Kept { url: String::from(address), data: data.clone() });
            let mut sum = 0;
            let first = k.iter().rposition(|k| {
                sum += k.data.len();
                sum > KEEP
            });
            k.drain(..first.map_or(0, |i| i + 1)).collect()
        });
        drop(old); // outside the lock
    }
    Ok(data)
}

/// Does what the window asked for.
pub fn request(req: Option<VexaReq>) {
    match req {
        Some(VexaReq::Load { tab, serial, url }) => {
            kprintln!("vexa: opening {url}");
            if sched::spawn("vexa", move || load(tab, serial, url)).is_none() {
                gui::with(|g| {
                    g.vexa.failed(tab, serial, "Nova has too many things to do at once. Try again.");
                    g.render_vexa();
                });
            }
        }
        Some(VexaReq::Again { tab, serial }) => {
            sched::spawn("vexa layout", move || {
                let _one = WORK.lock();
                redraw(tab, serial, None);
            });
        }
        Some(VexaReq::Bookmarks(text)) => {
            let r = {
                let mut vfs = VFS.lock();
                let _ = vfs.mkdir("/system/vexa");
                vfs.write_file(BOOKMARKS, text.as_bytes())
            };
            let _ = files::sync();
            match r {
                Ok(()) => kprintln!("vexa: {} bookmarks stored", text.lines().count()),
                Err(e) => kprintln!("vexa: bookmarks not stored: {e}"),
            }
        }
        None => {}
    }
}

/// Reads the stored bookmarks, if there are any.
pub fn read_bookmarks() {
    let text = VFS.lock().read_file(BOOKMARKS).ok();
    if let Some(t) = text {
        gui::with(|g| g.vexa.set_bookmarks(&String::from_utf8_lossy(&t)));
    }
}

/// Lays the page of a tab out again, with these pictures if there are new ones.
fn redraw(tab: u32, serial: u32, pics: Option<&Vec<Option<Arc<Image>>>>) {
    let Some((mut parts, (w, u))) = gui::with(|g| g.vexa.parts(tab, serial).map(|p| (p, g.vexa.page_width()))).flatten() else { return };
    if let Some(p) = pics {
        parts.pics.clone_from(p);
    }
    let drawn = parts.draw(w, u);
    gui::with(|g| {
        if g.vexa.more(tab, serial, pics.cloned(), drawn) {
            g.render_vexa();
        }
    });
}

/// What the page says when a site answers with something that is not a page.
fn other_kind(kind: &str, len: usize) -> String {
    let what = alloc::format!("This is not a page but a file ({}, {} KiB), and Vexa for Nova cannot save files yet.", quote(kind), len.div_ceil(1024));
    alloc::format!("<title>File</title><h2>Nothing to show</h2><p>{what}</p>")
}

fn load(tab: u32, serial: u32, address: String) {
    let start = now_ms();
    let mut at = address;
    let mut hops = 0;
    let (doc, answer) = loop {
        let r = get(&at);
        if !wanted(tab, serial) {
            return;
        }
        let mut a = match r {
            Ok(a) => a,
            Err(e) => {
                kprintln!("vexa: {at}: {e}");
                gui::with(|g| {
                    if g.vexa.failed(tab, serial, &reason(&e)) {
                        g.render_vexa();
                    }
                });
                log_page();
                return;
            }
        };
        let is_image = a.kind.starts_with("image/");
        let page = if is_image {
            if nova_image::size(&a.data).is_some() {
                KEPT.with(|k| k.push(Kept { url: a.url.clone(), data: Arc::new(core::mem::take(&mut a.data)) }));
                alloc::format!("<title>Picture</title><style>body{{background:#1b1b22;text-align:center}}</style><img src=\"{}\" alt=\"The picture is on its way\">", quote(&a.url))
            } else {
                other_kind(&a.kind, a.data.len())
            }
        } else if a.kind.contains("html") {
            html::text(&a.data, a.charset.as_deref())
        } else if a.kind.starts_with("text/") || a.kind.contains("json") || a.kind.contains("xml") || a.kind.contains("javascript") {
            alloc::format!("<pre>{}</pre>", quote(&html::text(&a.data, a.charset.as_deref())))
        } else {
            other_kind(&a.kind, a.data.len())
        };
        let doc = {
            let _one = WORK.lock();
            Doc::parse(&page, &a.url)
        };
        // Some pages only say where to go.
        if let Some(to) = doc.refresh.clone().filter(|to| hops < 3 && url::page(to) != url::page(&a.url)) {
            hops += 1;
            at = to;
            continue;
        }
        break (doc, a);
    };

    let mut sheets: Vec<Arc<Vec<u8>>> = Vec::new();
    let total = doc.sheets.iter().filter(|s| matches!(s, Sheet::At(_))).count().min(MAX_SHEETS);
    let (mut done, begin) = (0, now_ms());
    for s in &doc.sheets {
        match s {
            Sheet::Here(t) => sheets.push(Arc::new(t.clone().into_bytes())),
            Sheet::At(u) if done < total && now_ms() - begin < SHEETS_MS => {
                done += 1;
                say(tab, serial, &alloc::format!("Getting the looks of {} ({done} of {total})...", url::host(&answer.url)));
                match get_kept(u) {
                    Ok(d) => sheets.push(d),
                    Err(e) => kprintln!("vexa: style sheet {u}: {e}"),
                }
                if !wanted(tab, serial) {
                    return;
                }
            }
            Sheet::At(_) => {}
        }
    }
    let (parts, nodes) = {
        let _one = WORK.lock();
        let texts: Vec<String> = sheets.iter().map(|s| String::from_utf8_lossy(s).into_owned()).collect();
        drop(sheets);
        let nodes = doc.nodes.len();
        let parts = Parts::new(doc, Css::new(texts.iter().map(String::as_str)));
        let (w, u) = gui::with(|g| g.vexa.page_width()).unwrap_or((800, 1));
        let drawn = parts.draw(w, u);
        let shown = gui::with(|g| {
            let ok = g.vexa.show(tab, serial, &answer.url, parts.clone(), drawn);
            if ok {
                g.render_vexa();
            }
            ok
        });
        if shown != Some(true) {
            return;
        }
        (parts, nodes)
    };
    kprintln!("vexa: {} shown after {} ms (HTTP {}, {} nodes)", answer.url, now_ms() - start, answer.status, nodes);
    log_page();
    pictures(tab, serial, parts);
}

/// Fetches the pictures of a page that is on screen already.
fn pictures(tab: u32, serial: u32, parts: Parts) {
    let doc = parts.doc.clone();
    let mut pics = parts.pics;
    let (mut last, mut new, mut got, mut pixels) = (now_ms(), false, 0, 0);
    let mut seen: Vec<(usize, &str)> = Vec::new();
    for (i, img) in doc.images.iter().enumerate() {
        if !wanted(tab, serial) {
            return;
        }
        if seen.len() >= MAX_IMAGES || pixels > ALL_PIXELS {
            break;
        }
        let small = |a: &str| doc.attr(img.node, a).is_some_and(|v| matches!(v.trim(), "0" | "1" | "2"));
        // Formats Vexa cannot show are not worth the wait, nor are the one-pixel pictures that count visitors.
        let path = url::page(&img.src).split('?').next().unwrap_or("").to_ascii_lowercase();
        if img.src.is_empty() || small("width") || small("height") || [".svg", ".gif", ".webp", ".avif", ".ico"].iter().any(|e| path.ends_with(e)) {
            continue;
        }
        if let Some((j, _)) = seen.iter().find(|s| s.1 == img.src) {
            pics[i] = pics[*j].clone();
            continue;
        }
        seen.push((i, &img.src));
        let r = get_kept(&img.src).and_then(|d| {
            let _one = WORK.lock();
            let (w, h) = nova_image::size(&d).ok_or_else(|| String::from("not a PNG, JPEG or BMP picture"))?;
            if w.saturating_mul(h) > MAX_PIXELS {
                return Err(String::from("too large"));
            }
            let i = nova_image::decode(&d, 0xFF_FFFF).map_err(String::from)?;
            // Nothing is shown wider than the window.
            let (fw, fh) = i.fit(1600, 1600);
            Ok(if (fw, fh) == (i.w, i.h) { i } else { i.scaled(fw, fh) })
        });
        match r {
            Ok(p) => {
                pixels += p.w * p.h;
                pics[i] = Some(Arc::new(p));
                (new, got) = (true, got + 1);
            }
            Err(e) => kprintln!("vexa: picture {}: {e}", if img.src.starts_with("data:") { "in the page" } else { &img.src }),
        }
        if new && now_ms() - last > REDRAW_MS {
            let _one = WORK.lock();
            redraw(tab, serial, Some(&pics));
            (last, new) = (now_ms(), false);
        }
    }
    if new {
        let _one = WORK.lock();
        redraw(tab, serial, Some(&pics));
    }
    if got > 0 {
        kprintln!("vexa: {got} pictures shown");
        log_page(); // they moved things
    }
}

/// An error in words that help.
fn reason(e: &str) -> String {
    let more = if e.contains("cannot resolve") {
        " Is the address right, and is the network cable plugged in? (Nova has no Wi-Fi yet.)"
    } else if e.contains("certificate") {
        " Vexa does not open pages whose sender cannot be confirmed."
    } else if e.contains("no network card") {
        " Nova found no network card it can use in this PC."
    } else {
        ""
    };
    alloc::format!("{}{}.{more}", e.chars().next().map_or(String::new(), |c| c.to_uppercase().collect()), e.get(1..).unwrap_or(""))
}

/// Logs what is on the page (for the tests).
fn log_page() {
    crate::desktop::log_controls(gui::BROWSER);
}
