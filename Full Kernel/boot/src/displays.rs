//! What monitors there are, and, only when somebody asks for it at the start, an attempt to light them all.
//!
//! Firmware that wants to start quickly connects its display driver only to the monitor it shows its own
//! logo on. Some drivers can drive the others too: asked to connect *everything* below the display card,
//! they add an output for each. That is firmware code nobody here can test, and when it goes wrong the only
//! picture is gone, so **by itself NovaBoot changes nothing**. With `NOVA\ALLSCREENS.TXT` on the stick it
//! asks first, and only pressing M starts the attempt: after a failed one, the next start is a normal one.
//! (0.2.5 first did this unasked and could also stop and restart the driver: on a real PC with a Radeon card
//! all monitors stayed black until the watchdog reset it. The restart is gone for good.)
//! Nova has no graphics driver of its own, so what is not lit here stays dark.
//!
//! Whatever is found goes into a report for the kernel (the System window, and the `screens` command),
//! because on a real PC nobody can read these lines in time.

use crate::uefi::*;
use crate::{Firmware, PAGE, pages_for, println};
use core::ffi::c_void;
use core::fmt::{self, Write};
use core::ptr;

const REPORT_PAGES: u64 = 2;
/// A firmware display driver that hangs must not leave a dead PC: it resets after this long.
const PATIENCE_SECONDS: usize = 15;
/// How long the question about the monitors waits for its key.
const QUESTION_SECONDS: usize = 6;

struct Report {
    at: u64,
    len: usize,
}

impl Write for Report {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let room = (REPORT_PAGES * PAGE) as usize - self.len;
        // Whole characters only: the kernel reads this as UTF-8.
        if self.at != 0 && s.len() <= room {
            // SAFETY: `room` bytes are left in our own pages.
            unsafe { ptr::copy_nonoverlapping(s.as_ptr(), (self.at as usize + self.len) as *mut u8, s.len()) };
            self.len += s.len();
        }
        Ok(())
    }
}

/// A line on the screen and in the report.
macro_rules! say {
    ($r:expr, $($arg:tt)*) => {{
        println!("Display: {}", format_args!($($arg)*));
        let _ = writeln!($r, $($arg)*);
    }};
}

/// The handles that have a protocol, a page of them at most.
struct Handles {
    list: [Handle; 64],
    n: usize,
}

impl Handles {
    fn with(fw: &Firmware, guid: &Guid) -> Self {
        let mut h = Handles { list: [ptr::null_mut(); 64], n: 0 };
        let (mut count, mut all) = (0usize, ptr::null_mut::<Handle>());
        // SAFETY: valid out-pointers; the buffer is given back below.
        let s = unsafe { (fw.bs().locate_handle_buffer)(BY_PROTOCOL, guid, ptr::null_mut(), &mut count, &mut all) };
        if !is_error(s) && !all.is_null() {
            h.n = count.min(h.list.len());
            // SAFETY: the firmware filled `count` handles.
            unsafe {
                ptr::copy_nonoverlapping(all, h.list.as_mut_ptr(), h.n);
                (fw.bs().free_pool)(all.cast());
            }
        }
        h
    }

    fn iter(&self) -> impl Iterator<Item = Handle> + '_ {
        self.list[..self.n].iter().copied()
    }
}

fn protocol<T>(fw: &Firmware, h: Handle, guid: &Guid) -> Option<*mut T> {
    fw.handle_protocol::<T>(h, guid, "").ok().filter(|p| !p.is_null())
}

/// A monitor's own description of itself.
struct Monitor {
    name: [u8; 13],
    size: (u32, u32),
}

impl Monitor {
    fn read(fw: &Firmware, h: Handle) -> Option<Self> {
        let edid = protocol::<Edid>(fw, h, &EDID_DISCOVERED_GUID)?;
        // SAFETY: a protocol instance of the firmware; the size says how much data there is.
        let d = unsafe {
            let e = &*edid;
            if e.data.is_null() || e.size < 128 {
                return None;
            }
            core::slice::from_raw_parts(e.data, 128)
        };
        let mut m = Monitor { name: [b' '; 13], size: (0, 0) };
        for (i, t) in d[54..126].chunks_exact(18).enumerate() {
            if i == 0 && (t[0], t[1]) != (0, 0) {
                m.size = (t[2] as u32 | (t[4] as u32 & 0xF0) << 4, t[5] as u32 | (t[7] as u32 & 0xF0) << 4);
            }
            if t[..4] == [0, 0, 0, 0xFC] {
                for (to, &c) in m.name.iter_mut().zip(t[5..].iter().take_while(|&&c| c != b'\n')) {
                    *to = if c.is_ascii_graphic() { c } else { b' ' };
                }
            }
        }
        Some(m)
    }

    fn name(&self) -> &str {
        core::str::from_utf8(&self.name).unwrap_or("").trim()
    }
}

/// The size of the picture an output shows now; (0, 0) if it is off.
fn size_of(gop: *mut GraphicsOutput) -> (u32, u32) {
    // SAFETY: a protocol instance of the firmware.
    unsafe { (*gop).mode.as_ref().filter(|m| m.frame_buffer_base != 0).and_then(|m| m.info.as_ref()).map_or((0, 0), |i| (i.horizontal_resolution, i.vertical_resolution)) }
}

/// Gives an output the size it should have (its monitor's own, or what it was before other monitors came
/// along). One that is off gets the largest no bigger than Full HD if that size is not on offer; one that is
/// on is then left alone.
fn set_size(gop: *mut GraphicsOutput, want: (u32, u32)) -> Result<bool, Status> {
    let now = size_of(gop);
    let on = now.0 != 0;
    if on && (now == want || want.0 == 0) {
        return Ok(false);
    }
    // SAFETY: a protocol instance of the firmware.
    let max = unsafe {
        let Some(m) = (*gop).mode.as_ref() else { return Err(UNSUPPORTED) };
        m.max_mode
    };
    let mut best: Option<(u32, u64)> = None;
    for n in 0..max.min(256) {
        let (mut size, mut info) = (0usize, ptr::null_mut::<GraphicsModeInfo>());
        // SAFETY: valid out-pointers. (The few bytes the firmware allocates go away with it.)
        let s = unsafe { ((*gop).query_mode)(gop, n, &mut size, &mut info) };
        // SAFETY: filled in by the firmware on success.
        let Some(i) = (if is_error(s) { None } else { unsafe { info.as_ref() } }) else { continue };
        if i.pixel_format == PIXEL_BLT_ONLY {
            continue;
        }
        let (w, h) = (i.horizontal_resolution, i.vertical_resolution);
        let score = if (w, h) == want {
            u64::MAX
        } else if w <= 1920 && h <= 1200 {
            w as u64 * h as u64
        } else {
            1
        };
        if (!on || score == u64::MAX) && best.is_none_or(|b| score > b.1) {
            best = Some((n, score));
        }
    }
    let Some((n, _)) = best else { return if on { Ok(false) } else { Err(NOT_FOUND) } };
    // SAFETY: a mode number the firmware just described.
    let s = unsafe { ((*gop).set_mode)(gop, n) };
    if is_error(s) { Err(s) } else { Ok(true) }
}

/// Asks whether to try to light every monitor. No answer, or any key but M, means no.
fn asked_for(fw: &Firmware) -> bool {
    // SAFETY: the system table is valid until ExitBootServices.
    let input = unsafe { (*fw.st).con_in };
    if input.is_null() {
        return false;
    }
    let mut key = InputKey::default();
    // SAFETY: the firmware's own console; keys pressed before the question (F8, Enter) do not count.
    while !is_error(unsafe { ((*input).read_key_stroke)(input, &mut key) }) {}
    println!();
    println!("  Press M now to try to switch on ALL monitors (the screen may go black; the PC then");
    println!("  restarts by itself, and the next start is a normal one). Starting normally in {QUESTION_SECONDS} seconds...");
    println!();
    for _ in 0..QUESTION_SECONDS * 20 {
        // SAFETY: as above.
        if !is_error(unsafe { ((*input).read_key_stroke)(input, &mut key) }) {
            return key.unicode_char == b'm' as u16 || key.unicode_char == b'M' as u16;
        }
        // SAFETY: a plain wait.
        unsafe { (fw.bs().stall)(50_000) };
    }
    false
}

/// How many outputs show a picture from memory Nova can draw into.
fn pictures(fw: &Firmware) -> usize {
    let all = Handles::with(fw, &GRAPHICS_OUTPUT_GUID);
    all.iter().filter_map(|h| protocol::<GraphicsOutput>(fw, h, &GRAPHICS_OUTPUT_GUID)).filter(|g| Firmware::framebuffer(*g).is_some_and(|f| f.is_present())).count()
}

/// Writes down what monitors there are, after an attempt to light them all if somebody asked for it.
/// Returns the report's address and length.
pub fn prepare(fw: &Firmware) -> (u64, u64) {
    let mut r = Report { at: fw.alloc_kept(REPORT_PAGES).unwrap_or(0), len: 0 };
    let first = Handles::with(fw, &GRAPHICS_OUTPUT_GUID);
    let before = first.n;
    // Every output's size, because the firmware's console may shrink them all to one that fits a new monitor too.
    let mut sizes = [(0u32, 0u32); 64];
    for (h, size) in first.iter().zip(&mut sizes) {
        *size = protocol::<GraphicsOutput>(fw, h, &GRAPHICS_OUTPUT_GUID).map_or((0, 0), size_of);
    }
    let exists = |name: &str| {
        fw.boot_volume().is_ok_and(|root| {
            let f = fw.open_file(root, name);
            // SAFETY: opened just above, used no more.
            unsafe {
                if let Ok(f) = f {
                    ((*f).close)(f);
                }
                ((*root).close)(root);
            }
            f.is_ok()
        })
    };
    let try_all = exists(crate::ALL_SCREENS) && asked_for(fw);
    let had = pictures(fw);
    if try_all {
        say!(r, "M was pressed: asking the firmware for every monitor");
    }
    let watchdog = |seconds: usize| {
        // SAFETY: no data is passed; codes above 0xFFFF are for programs like this one.
        unsafe { (fw.bs().set_watchdog_timer)(seconds, 0x1_0000, 0, ptr::null()) };
    };
    let mut lit = 0;
    for h in Handles::with(fw, &PCI_IO_GUID).iter() {
        let Some(pci) = protocol::<PciIo>(fw, h, &PCI_IO_GUID) else { continue };
        let mut config = [0u32; 3];
        // SAFETY: reads 3 dwords of configuration space into 3 dwords.
        let s = unsafe { ((*pci).config_read)(pci, 2, 0, 3, config.as_mut_ptr().cast::<c_void>()) };
        if is_error(s) || config[2] >> 24 != 0x03 {
            continue;
        }
        let (vendor, device) = (config[0] & 0xFFFF, config[0] >> 16);
        if !try_all {
            say!(r, "card {vendor:04x}:{device:04x}");
            continue;
        }
        let play = |what: &str| option_env!("NOVA_TEST_SCREENS").is_some_and(|v| v == what);
        if play("unlit") && protocol::<GraphicsOutput>(fw, h, &GRAPHICS_OUTPUT_GUID).is_none() && lit > 0 {
            // TEST: play firmware that left this card alone.
            // SAFETY: a controller handle; all its drivers let go of it.
            let s = unsafe { (fw.bs().disconnect_controller)(h, ptr::null_mut(), ptr::null_mut()) };
            say!(r, "TEST: switched card off: {}, {} outputs left", status_name(s), Handles::with(fw, &GRAPHICS_OUTPUT_GUID).n);
        }
        lit += 1;
        // (In QEMU with WHPX the firmware's clock for this runs about five times too slow.)
        watchdog(if play("hang") { 3 } else { PATIENCE_SECONDS });
        // SAFETY: a controller handle, no particular driver, everything below it.
        let s = unsafe { (fw.bs().connect_controller)(h, ptr::null_mut(), ptr::null_mut(), true) };
        if play("hang") {
            // TEST: a driver that waits for its hardware for ever.
            println!("TEST: hanging");
            loop {
                // SAFETY: a plain wait.
                unsafe { (fw.bs().stall)(1000) };
            }
        }
        if play("gone") {
            // TEST: a driver that takes the picture with it.
            // SAFETY: a controller handle; all its drivers let go of it.
            unsafe { (fw.bs().disconnect_controller)(h, ptr::null_mut(), ptr::null_mut()) };
        }
        watchdog(0);
        say!(r, "card {vendor:04x}:{device:04x}: connecting all outputs: {}", status_name(s));
    }

    let outputs = Handles::with(fw, &GRAPHICS_OUTPUT_GUID);
    say!(r, "outputs: {before} from the firmware, {} now", outputs.n);
    for (i, h) in outputs.iter().enumerate() {
        let Some(gop) = protocol::<GraphicsOutput>(fw, h, &GRAPHICS_OUTPUT_GUID) else { continue };
        let monitor = Monitor::read(fw, h);
        // (The firmware's text console also poses as an output, one that is no device; its modes are everyone's.)
        if try_all && protocol::<c_void>(fw, h, &DEVICE_PATH_GUID).is_some() {
            watchdog(PATIENCE_SECONDS);
            let was = first.iter().position(|f| f == h).map_or((0, 0), |k| sizes[k]);
            let want = if was.0 != 0 { was } else { monitor.as_ref().map_or((0, 0), |m| m.size) };
            let now = size_of(gop);
            match set_size(gop, want) {
                Ok(true) => say!(r, "output {}: size changed from {}x{} (0: off)", i + 1, now.0, now.1),
                Ok(false) => {}
                Err(s) => say!(r, "output {}: its size cannot be set: {}", i + 1, status_name(s)),
            }
            watchdog(0);
        }
        let name = monitor.as_ref().map_or("(no monitor data)", |m| m.name());
        match Firmware::framebuffer(gop) {
            Some(f) => say!(r, "output {}: {}x{} at {:#x}, {name}", i + 1, f.width, f.height, f.addr),
            None => say!(r, "output {}: no picture memory, {name}", i + 1),
        }
    }
    if had > 0 && pictures(fw) == 0 {
        // The attempt took the picture away. Nobody could use this start: begin again.
        println!("Display: no picture is left; restarting");
        watchdog(1);
        loop {
            // SAFETY: a plain wait, for the reset.
            unsafe { (fw.bs().stall)(1_000_000) };
        }
    }
    // Monitors the driver can see but gives no output for.
    for h in Handles::with(fw, &EDID_DISCOVERED_GUID).iter() {
        if let Some(m) = Monitor::read(fw, h).filter(|_| protocol::<GraphicsOutput>(fw, h, &GRAPHICS_OUTPUT_GUID).is_none()) {
            say!(r, "monitor without an output: {} ({}x{})", m.name(), m.size.0, m.size.1);
        }
    }
    debug_assert!(pages_for(r.len as u64) <= REPORT_PAGES);
    (r.at, r.len as u64)
}
