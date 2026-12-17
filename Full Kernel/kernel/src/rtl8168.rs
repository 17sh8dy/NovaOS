//! Realtek RTL8168 / RTL8111 gigabit Ethernet (the ASUS PRIME B550-PLUS has an
//! RTL8111H). Polled, like the virtio-net driver: [`Rtl8168::recv`] and
//! [`Rtl8168::send`] are called from the network thread.
//!
//! What it does: a software reset, two rings of 16 descriptors ("C+ mode"),
//! 2 KiB buffers, receive accepts our address, broadcasts and multicast. It
//! never writes the EEPROM, the MAC address, Wake-on-LAN or any setting that
//! outlives a power cycle. If the link is down after start-up it checks the PHY
//! and, only if the firmware left it powered down, powers it up and restarts
//! auto-negotiation (registers in RAM).
//!
//! **Not testable in QEMU** (it emulates no RTL8168): every step logs what it
//! saw, so a photo of the boot log on the real PC tells what happened.
//! Pure logic (descriptors, chip ids, PHY commands) is host-tested in `crates/realtek`.

use crate::pci::{self, PciDevice};
use crate::{bootdata, interrupts, kprintln, pmm, vm};
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{Ordering, fence};
use nova_realtek::{self as rt, RxStatus};

const RING: usize = 16;
const BUF: usize = 2048;

fn direct() -> u64 {
    bootdata::info().physical_memory_offset
}

/// Writes back and drops the CPU cache lines covering `len` bytes at `virt`, so the card and the CPU
/// see the same bytes even if the card's DMA does not snoop the caches.
fn flush(virt: u64, len: usize) {
    let mut line = virt & !63;
    while line < virt + len as u64 {
        // SAFETY: CLFLUSH only affects caching of memory we own; it never changes its contents.
        unsafe { core::arch::asm!("clflush [{0}]", in(reg) line, options(nostack, preserves_flags)) };
        line += 64;
    }
    // SAFETY: a fence; orders the flushes before what follows.
    unsafe { core::arch::asm!("mfence", options(nostack, preserves_flags)) };
}

pub struct Rtl8168 {
    pub mac: [u8; 6],
    regs: u64,
    xid: u16,
    new_phy: bool,
    /// Descriptor rings (virtual addresses; one page each, 256-byte aligned).
    rx_ring: u64,
    tx_ring: u64,
    rx_bufs: Vec<u64>,
    tx_bufs: Vec<u64>,
    rx_next: usize,
    tx_next: usize,
    tx_clean: usize,
    pub rx_errors: u64,
    /// Frames handed to the card, and frames the card says it has sent (OWN cleared).
    tx_queued: u64,
    tx_done: u64,
    rx_frames: u64,
    rx_phys: u64,
    tx_phys: u64,
    /// Physical addresses (rings, first buffers) and the first bytes of recent frames, for `ip`.
    notes: Vec<String>,
    heads: Vec<[u8; 16]>,
    /// Frames whose bytes read as zeros: how many, how many came right after waiting, how many never did.
    zero_seen: u64,
    zero_late: u64,
    zero_never: u64,
    /// What the descriptor of the first few zero frames said: (length, opts1, opts2, address).
    zero_info: Vec<(usize, u32, u32, u64)>,
}

/// A frame the card can reach with 32-bit addresses (nothing here depends on the card's 64-bit mode).
fn low_frame(skipped: &mut Vec<u64>) -> Option<u64> {
    for _ in 0..4096 {
        let f = pmm::alloc_dma_frame(false)?;
        if f < 1 << 32 {
            return Some(f);
        }
        skipped.push(f);
    }
    None
}

impl Rtl8168 {
    fn r8(&self, off: u64) -> u8 {
        // SAFETY: inside the NIC's mapped register block.
        unsafe { ((self.regs + off) as *const u8).read_volatile() }
    }
    fn r16(&self, off: u64) -> u16 {
        // SAFETY: as above.
        unsafe { ((self.regs + off) as *const u16).read_volatile() }
    }
    fn r32(&self, off: u64) -> u32 {
        // SAFETY: as above.
        unsafe { ((self.regs + off) as *const u32).read_volatile() }
    }
    fn w8(&self, off: u64, v: u8) {
        // SAFETY: as above.
        unsafe { ((self.regs + off) as *mut u8).write_volatile(v) }
    }
    fn w16(&self, off: u64, v: u16) {
        // SAFETY: as above.
        unsafe { ((self.regs + off) as *mut u16).write_volatile(v) }
    }
    fn w32(&self, off: u64, v: u32) {
        // SAFETY: as above.
        unsafe { ((self.regs + off) as *mut u32).write_volatile(v) }
    }

    /// Reads PHY register `reg` (None if the PHY does not answer).
    fn phy_read(&self, reg: u8) -> Option<u16> {
        let port = if self.new_phy { rt::GPHY_OCP } else { rt::PHYAR };
        self.w32(port, rt::phy_read_cmd(self.new_phy, reg));
        let mut value = None;
        interrupts::wait_until(10, || {
            let v = self.r32(port);
            if v & rt::PHY_FLAG != 0 {
                value = Some(v as u16);
                true
            } else {
                false
            }
        });
        value
    }

    fn phy_write(&self, reg: u8, value: u16) -> bool {
        let port = if self.new_phy { rt::GPHY_OCP } else { rt::PHYAR };
        self.w32(port, rt::phy_write_cmd(self.new_phy, reg, value));
        interrupts::wait_until(10, || self.r32(port) & rt::PHY_FLAG == 0)
    }

    /// Writes one of the MAC's internal (ERI) registers.
    fn eri_write(&self, addr: u16, value: u32) -> bool {
        self.w32(rt::ERIDR, value);
        self.w32(rt::ERIAR, rt::eri_write_cmd(addr));
        interrupts::wait_until(10, || self.r32(rt::ERIAR) & rt::ERIAR_FLAG == 0)
    }

    fn eri_read(&self, addr: u16) -> Option<u32> {
        self.w32(rt::ERIAR, rt::eri_read_cmd(addr));
        interrupts::wait_until(10, || self.r32(rt::ERIAR) & rt::ERIAR_FLAG != 0).then(|| self.r32(rt::ERIDR))
    }

    /// RTL8168G and newer: what Linux's `r8169` does on these chips before enabling them:
    /// open the receive gate, set the FIFO thresholds, reset the packet filter.
    fn setup_8168g(&self) {
        let misc = self.r32(rt::MISC);
        if misc & rt::RXDV_GATED_EN != 0 {
            kprintln!("rtl8168: the receive gate was closed (MISC {misc:#010x}): opening it");
        }
        self.w32(rt::MISC, misc & !rt::RXDV_GATED_EN);
        let mut ok = true;
        for (addr, value) in rt::FIFO_8168G {
            ok &= self.eri_write(addr, value);
        }
        match self.eri_read(rt::ERI_PACKET_FILTER) {
            Some(v) => {
                ok &= self.eri_write(rt::ERI_PACKET_FILTER, v & !1);
                ok &= self.eri_write(rt::ERI_PACKET_FILTER, v | 1);
            }
            None => ok = false,
        }
        kprintln!("rtl8168: RTL8168G+ setup (receive gate, FIFO, packet filter): {}", if ok { "done" } else { "some writes got no answer" });
    }

    /// Takes back transmit descriptors the card has finished with.
    fn reclaim(&mut self) {
        while self.tx_clean != self.tx_next {
            let d = self.tx_ring + self.tx_clean as u64 * rt::DESC_BYTES;
            flush(d, rt::DESC_BYTES as usize);
            // SAFETY: descriptor of our transmit ring.
            let opts1 = unsafe { (d as *const u32).read_volatile() };
            if opts1 & rt::OWN != 0 {
                break;
            }
            self.tx_done += 1;
            self.tx_clean = (self.tx_clean + 1) % RING;
        }
    }

    /// Lines for `ip`: what the card has really done, and its status registers.
    pub fn diagnostics(&mut self) -> Vec<String> {
        self.reclaim();
        let status = self.r16(rt::INTR_STATUS);
        let mut bits = String::new();
        rt::intr_text(status, &mut bits);
        // Did the card write frame bytes anywhere in the receive buffers, even somewhere unexpected?
        let (mut nonzero, mut buffers) = (0usize, 0usize);
        for b in &self.rx_bufs {
            flush(direct() + *b, BUF);
            // SAFETY: one of our receive buffers (BUF bytes).
            let s = unsafe { core::slice::from_raw_parts((direct() + *b) as *const u8, BUF) };
            let n = s.iter().filter(|&&x| x != 0).count();
            nonzero += n;
            buffers += (n > 0) as usize;
        }
        let mut lines = self.notes.clone();
        let mut ring = String::from("rx ring opts1:");
        let mut bufs = String::from("rx buffer bytes:");
        for i in 0..RING {
            let d = self.rx_ring + i as u64 * rt::DESC_BYTES;
            flush(d, rt::DESC_BYTES as usize);
            // SAFETY: descriptor `i` of our receive ring.
            let o = unsafe { (d as *const u32).read_volatile() };
            ring.push_str(&alloc::format!(" {i}:{:x}", o >> 16));
            // SAFETY: one of our receive buffers.
            let s = unsafe { core::slice::from_raw_parts((direct() + self.rx_bufs[i]) as *const u8, BUF) };
            bufs.push_str(&alloc::format!(" {i}:{}", s.iter().filter(|&&x| x != 0).count()));
        }
        lines.push(String::from("(rx ring opts1 is the top 16 bits: 8xxx = card owns it)"));
        lines.push(ring);
        lines.push(bufs);
        lines.push(alloc::format!("rx buffers: {nonzero} non-zero bytes in {buffers} of {RING} buffers"));
        lines.push(alloc::format!("zero-header frames: {} seen, {} filled in after waiting, {} stayed zero", self.zero_seen, self.zero_late, self.zero_never));
        for (len, o1, o2, addr) in &self.zero_info {
            lines.push(alloc::format!("zero frame: len {len}, opts1 {o1:#010x}, opts2 {o2:#010x}, addr {addr:#x}"));
        }
        for h in &self.heads {
            lines.push(alloc::format!("first rx frames: {}", h.iter().map(|b| alloc::format!("{b:02x}")).collect::<Vec<_>>().join(" ")));
        }
        lines.extend(alloc::vec![
            alloc::format!(
                "card: {} frames queued, {} sent by the card, {} still waiting; {} received, {} receive errors",
                self.tx_queued,
                self.tx_done,
                self.tx_queued - self.tx_done,
                self.rx_frames,
                self.rx_errors
            ),
            alloc::format!(
                "card: status {status:#06x} ({bits}), cmd {:#04x}, txcfg {:#010x}, rxcfg {:#010x}, misc {:#010x}",
                self.r8(rt::CHIP_CMD),
                self.r32(rt::TX_CONFIG),
                self.r32(rt::RX_CONFIG),
                self.r32(rt::MISC)
            ),
        ]);
        lines
    }

    pub fn link(&self) -> rt::Link {
        rt::link(self.r8(rt::PHY_STATUS))
    }

    pub fn chip(&self) -> &'static str {
        rt::chip_name(self.xid)
    }

    pub fn probe(d: &PciDevice) -> Result<Self, String> {
        // The register block: BAR 2 on the PCIe chips (BAR 0 is I/O ports), BAR 1 on old ones.
        let (base, size) = pci::bar_memory_size(d, 2).or_else(|| pci::bar_memory_size(d, 1)).ok_or("no memory-mapped register BAR")?;
        if size < 256 {
            return Err(alloc::format!("register BAR too small ({size} bytes)"));
        }
        pci::enable_dma(d);
        pci::disable_intx(d);
        // Realtek cards may DMA with "No Snoop", skipping the CPU caches: the CPU then reads stale
        // zeros instead of received frames and the card sends stale bytes. Turn it off (until power-off).
        match pci::disable_no_snoop(d) {
            Some(before) => kprintln!("rtl8168: PCIe No Snoop was on (DevCtl {before:#06x}): turned off"),
            None => kprintln!("rtl8168: PCIe No Snoop already off"),
        }
        let regs = vm::map_mmio(base, 256).map_err(|_| "could not map the registers")?;
        let mut nic = Self {
            mac: [0; 6],
            regs,
            xid: 0,
            new_phy: false,
            rx_ring: 0,
            tx_ring: 0,
            rx_bufs: Vec::new(),
            tx_bufs: Vec::new(),
            rx_next: 0,
            tx_next: 0,
            tx_clean: 0,
            rx_errors: 0,
            tx_queued: 0,
            tx_done: 0,
            rx_frames: 0,
            rx_phys: 0,
            tx_phys: 0,
            notes: Vec::new(),
            heads: Vec::new(),
            zero_seen: 0,
            zero_late: 0,
            zero_never: 0,
            zero_info: Vec::new(),
        };
        let txc = nic.r32(rt::TX_CONFIG);
        if txc == 0xFFFF_FFFF {
            return Err(String::from("the registers read as all ones (device asleep or not decoding)"));
        }
        nic.xid = rt::xid(txc);
        nic.new_phy = rt::is_8168g_or_newer(nic.xid);
        kprintln!("rtl8168: {} {:04x}:{:04x}: {} (version id {:#05x}), registers at {base:#x}", d.address(), d.vendor, d.device_id, nic.chip(), nic.xid);
        if nic.chip().starts_with("RTL8125") {
            return Err(String::from("this is an RTL8125 (2.5G), which needs its own driver"));
        }

        // Quiet: no interrupts (we poll), nothing pending.
        nic.w16(rt::INTR_MASK, 0);
        nic.w16(rt::INTR_STATUS, 0xFFFF);

        // Software reset; the chip clears the bit when done.
        nic.w8(rt::CHIP_CMD, rt::CMD_RESET);
        if !interrupts::wait_until(100, || nic.r8(rt::CHIP_CMD) & rt::CMD_RESET == 0) {
            return Err(String::from("the chip did not come out of reset"));
        }

        for i in 0..6 {
            nic.mac[i] = nic.r8(rt::IDR0 + i as u64);
        }
        if nic.mac == [0; 6] || nic.mac == [0xFF; 6] {
            return Err(String::from("no MAC address in the chip"));
        }

        // Descriptor rings and buffers.
        let mut skipped = Vec::new();
        let (rx_ring, tx_ring) = (low_frame(&mut skipped).ok_or("no memory below 4 GiB")?, low_frame(&mut skipped).ok_or("no memory below 4 GiB")?);
        nic.rx_ring = direct() + rx_ring;
        nic.tx_ring = direct() + tx_ring;
        for bufs in [&mut nic.rx_bufs, &mut nic.tx_bufs] {
            while bufs.len() < RING {
                let f = low_frame(&mut skipped).ok_or("no memory below 4 GiB")?;
                for k in 0..4096 / BUF {
                    bufs.push(f + (k * BUF) as u64);
                }
            }
            bufs.truncate(RING);
        }
        for f in skipped.drain(..) {
            let _ = pmm::free_frame(f);
        }
        nic.notes.push(alloc::format!("dma: rx ring {rx_ring:#x}, tx ring {tx_ring:#x}, rx buf0 {:#x}, tx buf0 {:#x}", nic.rx_bufs[0], nic.tx_bufs[0]));
        nic.rx_phys = rx_ring;
        nic.tx_phys = tx_ring;
        nic.configure();

        nic.bring_up_phy();
        Ok(nic)
    }

    /// Fills both rings with fresh descriptors and programs the chip (the chip must be reset and idle).
    fn configure(&mut self) {
        // Everything the CPU thinks is in the receive buffers is forgotten: the card writes there.
        for i in 0..RING {
            let d = self.rx_ring + i as u64 * rt::DESC_BYTES;
            // SAFETY: descriptor `i` of our receive ring.
            unsafe {
                ((d + 8) as *mut u64).write_volatile(self.rx_bufs[i]);
                ((d + 4) as *mut u32).write_volatile(0);
            }
            fence(Ordering::SeqCst);
            // SAFETY: as above; the ownership bit goes last.
            unsafe { (d as *mut u32).write_volatile(rt::rx_desc(BUF as u32, i == RING - 1)) };
            let t = self.tx_ring + i as u64 * rt::DESC_BYTES;
            // SAFETY: descriptor `i` of our transmit ring: not the NIC's (no OWN).
            unsafe {
                (t as *mut u32).write_volatile(if i == RING - 1 { rt::EOR } else { 0 });
                ((t + 4) as *mut u32).write_volatile(0);
                ((t + 8) as *mut u64).write_volatile(self.tx_bufs[i]);
            }
            // Nothing of the buffers or descriptors may linger in the cache (a dirty line written
            // back later would overwrite what the card put there).
            flush(direct() + self.rx_bufs[i], BUF);
            flush(direct() + self.tx_bufs[i], BUF);
        }
        fence(Ordering::SeqCst);
        flush(self.rx_ring, RING * rt::DESC_BYTES as usize);
        flush(self.tx_ring, RING * rt::DESC_BYTES as usize);

        // Configure (config registers unlocked only for this).
        self.rx_next = 0;
        self.tx_next = 0;
        self.tx_clean = 0;
        self.w8(rt::CFG9346, rt::CFG9346_UNLOCK);
        self.w8(rt::MAX_TX_PACKET, 0x3F);
        self.w16(rt::RX_MAX_SIZE, BUF as u16);
        let before = self.r16(rt::CPLUS_CMD);
        let cplus = before & !(rt::CPLUS_RX_VLAN | rt::CPLUS_RX_CHECKSUM | 1 << 4);
        self.w16(rt::CPLUS_CMD, cplus);
        self.notes.retain(|n| !n.starts_with("C+ command"));
        self.notes.push(alloc::format!("C+ command {before:#06x} -> {:#06x}", self.r16(rt::CPLUS_CMD)));
        self.w32(rt::TX_DESC_HI, (self.tx_phys >> 32) as u32);
        self.w32(rt::TX_DESC_LO, self.tx_phys as u32);
        self.w32(rt::RX_DESC_HI, (self.rx_phys >> 32) as u32);
        self.w32(rt::RX_DESC_LO, self.rx_phys as u32);
        if self.new_phy {
            self.setup_8168g();
        }
        self.w8(rt::CHIP_CMD, rt::CMD_TX_ENABLE | rt::CMD_RX_ENABLE);
        self.w32(rt::RX_CONFIG, rt::rx_config(self.xid));
        self.w32(rt::TX_CONFIG, rt::tx_config(self.xid));
        // All multicast groups (IPv4 needs none yet; this keeps the filter simple).
        self.w32(rt::MAR0, 0xFFFF_FFFF);
        self.w32(rt::MAR0 + 4, 0xFFFF_FFFF);
        self.w8(rt::CFG9346, rt::CFG9346_LOCK);
        let _ = self.r8(rt::CHIP_CMD); // flush posted writes
        self.w16(rt::INTR_STATUS, 0xFFFF); // start the status bits from clean, so `ip` shows what happened since
        kprintln!("rtl8168: txcfg {:#010x}, rxcfg {:#010x}, cmd {:#04x}", self.r32(rt::TX_CONFIG), self.r32(rt::RX_CONFIG), self.r8(rt::CHIP_CMD));
    }

    /// Resets the chip and starts again from empty rings (what `nicreset` runs). Keeps the memory it has.
    pub fn reinit(&mut self) -> Result<(), String> {
        self.w16(rt::INTR_MASK, 0);
        self.w8(rt::CHIP_CMD, rt::CMD_RESET);
        if !interrupts::wait_until(100, || self.r8(rt::CHIP_CMD) & rt::CMD_RESET == 0) {
            return Err(String::from("the chip did not come out of reset"));
        }
        self.tx_queued = 0;
        self.tx_done = 0;
        self.rx_frames = 0;
        self.rx_errors = 0;
        self.zero_seen = 0;
        self.zero_late = 0;
        self.zero_never = 0;
        self.zero_info.clear();
        self.heads.clear();
        self.configure();
        Ok(())
    }

    /// Waits for the link; if it stays down, looks at the PHY and wakes it if it was powered down.
    fn bring_up_phy(&self) {
        let bmcr = self.phy_read(rt::MII_BMCR);
        let bmsr = self.phy_read(rt::MII_BMSR);
        kprintln!(
            "rtl8168: PHY via {}: BMCR {}, BMSR {}",
            if self.new_phy { "OCP" } else { "PHYAR" },
            bmcr.map_or(String::from("no answer"), |v| alloc::format!("{v:#06x}")),
            bmsr.map_or(String::from("no answer"), |v| alloc::format!("{v:#06x}"))
        );
        if let Some(b) = bmcr
            && b & rt::BMCR_POWER_DOWN != 0
        {
            let ok = self.phy_write(rt::MII_BMCR, rt::BMCR_ANENABLE | rt::BMCR_ANRESTART);
            kprintln!("rtl8168: the PHY was powered down: powering it up and restarting auto-negotiation ({})", if ok { "done" } else { "no answer" });
        }
        // Auto-negotiation takes a few seconds; DHCP keeps retrying meanwhile, so don't wait long here.
        interrupts::wait_until(3000, || self.link().up);
        let l = self.link();
        if l.up {
            kprintln!("rtl8168: link up, {} Mb/s, {} duplex", l.mbps, if l.full_duplex { "full" } else { "half" });
        } else {
            kprintln!("rtl8168: no link yet (cable plugged in? the other end on?); PHY_STATUS {:#04x}", self.r8(rt::PHY_STATUS));
        }
    }

    /// The next good received frame, if any (bad ones are dropped and counted).
    pub fn recv(&mut self) -> Option<Vec<u8>> {
        loop {
            let i = self.rx_next;
            let d = self.rx_ring + i as u64 * rt::DESC_BYTES;
            flush(d, rt::DESC_BYTES as usize);
            // SAFETY: descriptor `i` of our receive ring.
            let opts1 = unsafe { (d as *const u32).read_volatile() };
            let frame = match rt::rx_status(opts1) {
                RxStatus::Pending => return None,
                RxStatus::Frame(len) if len <= BUF => {
                    self.rx_frames += 1;
                    // Let the card's last writes land, then read memory, not an old cached copy.
                    for _ in 0..20_000 {
                        core::hint::spin_loop();
                    }
                    flush(direct() + self.rx_bufs[i], len);
                    // SAFETY: the NIC wrote `len` bytes into buffer `i` (ours, BUF bytes long).
                    let mut data = unsafe { core::slice::from_raw_parts((direct() + self.rx_bufs[i]) as *const u8, len) }.to_vec();
                    // A frame whose header reads as zeros: maybe its bytes land after the status does. Look again, a few times.
                    if data.len() >= 14 && data[..14].iter().all(|&b| b == 0) {
                        self.zero_seen += 1;
                        if self.zero_info.len() < 4 {
                            // SAFETY: descriptor `i` of our receive ring.
                            let (o2, lo, hi) = unsafe { (((d + 4) as *const u32).read_volatile(), ((d + 8) as *const u32).read_volatile(), ((d + 12) as *const u32).read_volatile()) };
                            self.zero_info.push((len, opts1, o2, (hi as u64) << 32 | lo as u64));
                        }
                        let mut fixed = false;
                        for attempt in 1..=6u32 {
                            for _ in 0..(20_000 * attempt * attempt) {
                                core::hint::spin_loop();
                            }
                            flush(direct() + self.rx_bufs[i], len);
                            // SAFETY: as above.
                            data = unsafe { core::slice::from_raw_parts((direct() + self.rx_bufs[i]) as *const u8, len) }.to_vec();
                            if data[..14].iter().any(|&b| b != 0) {
                                fixed = true;
                                break;
                            }
                        }
                        if fixed {
                            self.zero_late += 1;
                        } else {
                            self.zero_never += 1;
                        }
                    }
                    // Drop the lines we just pulled in, so the next frame is read fresh too.
                    flush(direct() + self.rx_bufs[i], len);
                    if data.len() >= 14 && data[..14].iter().all(|&b| b == 0) {
                        self.rx_errors += 1;
                        None
                    } else {
                    if self.heads.len() < 4 {
                        let mut head = [0u8; 16];
                        let n = data.len().min(16);
                        head[..n].copy_from_slice(&data[..n]);
                        self.heads.push(head);
                    }
                    Some(data)
                    }
                }
                _ => {
                    self.rx_errors += 1;
                    None
                }
            };
            // Hand the buffer back (flags the card left in the second word are cleared, as Linux does).
            // SAFETY: as above.
            unsafe { ((d + 4) as *mut u32).write_volatile(0) };
            fence(Ordering::SeqCst);
            // SAFETY: as above.
            unsafe { (d as *mut u32).write_volatile(rt::rx_desc(BUF as u32, i == RING - 1)) };
            flush(d, rt::DESC_BYTES as usize);
            self.rx_next = (i + 1) % RING;
            if frame.is_some() {
                return frame;
            }
        }
    }

    /// Queues one frame. False if the ring is full or the frame too big (it is dropped).
    pub fn send(&mut self, frame: &[u8]) -> bool {
        if frame.len() > BUF || frame.is_empty() {
            return false;
        }
        // Reclaim what the NIC has finished sending.
        self.reclaim();
        if (self.tx_next + 1) % RING == self.tx_clean {
            return false;
        }
        let i = self.tx_next;
        // SAFETY: buffer `i` is ours and the NIC is done with it (checked above).
        unsafe { core::ptr::copy_nonoverlapping(frame.as_ptr(), (direct() + self.tx_bufs[i]) as *mut u8, frame.len()) };
        // The frame must be in memory, not only in the cache, before the card reads it.
        flush(direct() + self.tx_bufs[i], frame.len());
        let d = self.tx_ring + i as u64 * rt::DESC_BYTES;
        fence(Ordering::SeqCst);
        // SAFETY: descriptor `i` of our transmit ring; the ownership bit is in this write.
        unsafe { (d as *mut u32).write_volatile(rt::tx_desc(frame.len(), i == RING - 1)) };
        flush(d, rt::DESC_BYTES as usize);
        self.tx_next = (i + 1) % RING;
        self.tx_queued += 1;
        self.w8(rt::TX_POLL, rt::TX_POLL_NPQ);
        true
    }
}
