//! Pictures of the user's own: the desktop background, the small versions Settings shows, and previews in
//! Files. Decoding a photo takes a moment, so it always happens in a thread of its own.

use crate::bootfiles::PICTURES;
use crate::files::VFS;
use crate::kmutex::KMutex;
use crate::log::SpinLock;
use crate::{gui, kprintln, sched};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use nova_desktop::settings::{Picture, SMALL};
use nova_fs::NodeKind;
use nova_gfx::Canvas;
use nova_image::Image;

/// The largest file read as a picture.
const MAX_FILE: u64 = 64 << 20;

/// One picture at a time: several large ones at once could need more memory than there is.
static WORK: KMutex<()> = KMutex::new(());

/// The background on screen or being loaded ("" = the wallpaper).
static SHOWN: SpinLock<String> = SpinLock::new(String::new());

struct Small {
    path: String,
    size: u64,
    /// `None`: not made yet, or not possible.
    pic: Option<Arc<Canvas>>,
}

static SMALLS: SpinLock<Vec<Small>> = SpinLock::new(Vec::new());

/// Reads and decodes a picture file.
fn load(path: &str) -> Result<Image, String> {
    let data = {
        let mut vfs = VFS.lock();
        if vfs.stat(path).map_err(|e| alloc::format!("{e}"))?.size > MAX_FILE {
            return Err(String::from("the file is larger than 64 MiB"));
        }
        vfs.read_file(path).map_err(|e| alloc::format!("{e}"))?
    };
    nova_image::decode(&data, 0x10_1428).map_err(String::from)
}

fn canvas(i: Image) -> Canvas {
    Canvas::from_pixels(i.w, i.px)
}

/// Shows `path` as the background (or the wallpaper, if it is empty), unless it is there already.
/// `failed` runs in the picture's thread with the reason if it cannot be shown.
pub fn background(path: &str, failed: fn(&str, &str)) {
    let same = SHOWN.with(|s| core::mem::replace(s, String::from(path)) == path);
    if same {
        return;
    }
    if path.is_empty() {
        gui::with(|g| g.desk.set_picture(None));
        kprintln!("background: the wallpaper");
        return;
    }
    let path = String::from(path);
    let started = sched::spawn("background", move || {
        let _one = WORK.lock();
        let wanted = || SHOWN.with(|s| *s == path);
        if !wanted() {
            return;
        }
        let r = load(&path).map(|i| {
            // Not more pixels than the monitors can show.
            let (w, h) = gui::with(|g| g.desk.monitors().iter().fold((1, 1), |(w, h), m| (w.max(m.w as usize), h.max(m.h as usize)))).unwrap_or((1, 1));
            let (iw, ih) = (i.w, i.h);
            let to = if i.w * h > i.h * w { (i.w * h / i.h, h) } else { (w, i.h * w / i.w) };
            let small = if to.0 < i.w { i.scaled(to.0.max(1), to.1.max(1)) } else { i };
            (canvas(small), iw, ih)
        });
        if !wanted() {
            return;
        }
        match r {
            Ok((c, w, h)) => {
                kprintln!("background: {path} ({w}x{h})");
                gui::with(|g| g.desk.set_picture(Some(c)));
            }
            Err(e) => {
                kprintln!("background: {path}: {e}");
                failed(&path, &e);
            }
        }
    });
    if started.is_none() {
        kprintln!("background: no thread for it");
    }
}

/// The pictures there are, with the small versions made so far. With `make`, the missing ones are made in the
/// background, and `ready` runs after each.
pub fn list(make: bool, ready: fn()) -> Vec<Picture> {
    let mut found = Vec::new();
    {
        let mut vfs = VFS.lock();
        for e in vfs.readdir(PICTURES).unwrap_or_default() {
            if e.kind == NodeKind::File && nova_image::is_picture(&e.name) {
                let path = alloc::format!("{PICTURES}/{}", e.name);
                let size = vfs.stat(&path).map_or(0, |s| s.size);
                found.push((path, size));
            }
        }
    }
    let mut missing = Vec::new();
    let out = SMALLS.with(|all| {
        all.retain(|s| found.iter().any(|(p, n)| *p == s.path && *n == s.size));
        found
            .into_iter()
            .map(|(path, size)| {
                let small = match all.iter().find(|s| s.path == path) {
                    Some(s) => s.pic.clone(),
                    None => {
                        if make {
                            all.push(Small { path: path.clone(), size, pic: None });
                            missing.push(path.clone());
                        }
                        None
                    }
                };
                Picture { path, small }
            })
            .collect()
    });
    if !missing.is_empty() {
        sched::spawn("small pictures", move || {
            for path in missing {
                let _one = WORK.lock();
                match load(&path) {
                    Ok(i) => {
                        let pic = Arc::new(canvas(i.cover(SMALL.0, SMALL.1)));
                        SMALLS.with(|all| {
                            if let Some(s) = all.iter_mut().find(|s| s.path == path) {
                                s.pic = Some(pic);
                            }
                        });
                        ready();
                    }
                    Err(e) => kprintln!("pictures: {path}: {e}"),
                }
            }
        });
    }
    out
}

/// Makes the preview of a picture for Files, which shows it as soon as it is ready.
pub fn preview(path: &str) {
    let path = String::from(path);
    sched::spawn("preview", move || {
        let _one = WORK.lock();
        let name = path.rsplit('/').next().unwrap_or("");
        let pic = load(&path).map(|i| {
            let (w, h) = i.fit(700, 700);
            canvas(i.scaled(w, h))
        });
        kprintln!("files: picture {path} {}", if pic.is_ok() { "shown" } else { "cannot be shown" });
        gui::with(move |g| {
            g.files.set_picture(name, pic);
            g.render_files();
        });
    });
}
