//! PCI: finding the devices on the bus, using the classic port-I/O
//! configuration mechanism (ports 0xCF8/0xCFC), which every x86 PC supports
//! for the standard 256-byte configuration header.

use alloc::vec::Vec;
use nova_x86::{inl, outl};

const CONFIG_ADDRESS: u16 = 0xCF8;
const CONFIG_DATA: u16 = 0xCFC;

#[derive(Clone, Copy, Debug)]
pub struct PciDevice {
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub vendor: u16,
    pub device_id: u16,
    pub class: u8,
    pub subclass: u8,
    pub prog_if: u8,
}

impl PciDevice {
    pub fn address(&self) -> alloc::string::String {
        alloc::format!("{:02x}:{:02x}.{}", self.bus, self.device, self.function)
    }

    /// A human name for the device class, where we know it.
    pub fn class_name(&self) -> &'static str {
        match (self.class, self.subclass, self.prog_if) {
            (0x01, 0x06, 0x01) => "SATA controller (AHCI)",
            (0x01, 0x08, 0x02) => "NVM Express controller",
            (0x01, 0x01, _) => "IDE controller",
            (0x01, _, _) => "storage controller",
            (0x02, _, _) => "network controller",
            (0x03, _, _) => "display controller",
            (0x06, 0x00, _) => "host bridge",
            (0x06, 0x01, _) => "ISA bridge",
            (0x06, _, _) => "bridge",
            (0x0C, 0x03, 0x30) => "USB controller (xHCI)",
            (0x0C, 0x03, _) => "USB controller",
            (0x0C, 0x05, _) => "SMBus controller",
            _ => "device",
        }
    }
}

fn config_address(bus: u8, device: u8, function: u8, offset: u8) -> u32 {
    0x8000_0000 | (bus as u32) << 16 | (device as u32) << 11 | (function as u32) << 8 | (offset as u32 & 0xFC)
}

pub fn read32(bus: u8, device: u8, function: u8, offset: u8) -> u32 {
    // SAFETY: the kernel owns the PCI configuration ports.
    unsafe {
        outl(CONFIG_ADDRESS, config_address(bus, device, function, offset));
        inl(CONFIG_DATA)
    }
}

pub fn write32(bus: u8, device: u8, function: u8, offset: u8, value: u32) {
    // SAFETY: as above.
    unsafe {
        outl(CONFIG_ADDRESS, config_address(bus, device, function, offset));
        outl(CONFIG_DATA, value);
    }
}

/// Finds every PCI function on buses 0..=255.
pub fn enumerate() -> Vec<PciDevice> {
    let mut found = Vec::new();
    for bus in 0..=255u8 {
        for device in 0..32u8 {
            let id = read32(bus, device, 0, 0);
            if id & 0xFFFF == 0xFFFF {
                continue;
            }
            let multi = read32(bus, device, 0, 0x0C) >> 16 & 0x80 != 0;
            for function in 0..if multi { 8 } else { 1 } {
                let id = read32(bus, device, function, 0);
                if id & 0xFFFF == 0xFFFF {
                    continue;
                }
                let class = read32(bus, device, function, 0x08);
                found.push(PciDevice {
                    bus,
                    device,
                    function,
                    vendor: id as u16,
                    device_id: (id >> 16) as u16,
                    class: (class >> 24) as u8,
                    subclass: (class >> 16) as u8,
                    prog_if: (class >> 8) as u8,
                });
            }
        }
    }
    found
}

/// The memory-mapped base address of BAR `index` (0..=5), if it is a memory BAR.
pub fn bar_memory(d: &PciDevice, index: u8) -> Option<u64> {
    let off = 0x10 + index * 4;
    let lo = read32(d.bus, d.device, d.function, off);
    if lo & 1 != 0 {
        return None; // an I/O-port BAR
    }
    let mut base = (lo & !0xF) as u64;
    if (lo >> 1) & 3 == 2 {
        base |= (read32(d.bus, d.device, d.function, off + 4) as u64) << 32; // 64-bit BAR
    }
    (base != 0).then_some(base)
}

/// The configuration-space offset of capability `id` (0x10 = PCI Express), if the device has it.
pub fn find_capability(d: &PciDevice, id: u8) -> Option<u8> {
    if read32(d.bus, d.device, d.function, 0x04) >> 16 & 0x10 == 0 {
        return None; // no capability list
    }
    let mut ptr = (read32(d.bus, d.device, d.function, 0x34) & 0xFC) as u8;
    for _ in 0..48 {
        if ptr < 0x40 {
            return None;
        }
        let v = read32(d.bus, d.device, d.function, ptr);
        if v as u8 == id {
            return Some(ptr);
        }
        ptr = (v >> 8) as u8 & 0xFC;
    }
    None
}

/// PCI Express: stops the device marking its DMA "No Snoop" (which skips the CPU caches, so the CPU
/// and the device would see different data). Returns the Device Control value before, if changed.
/// A runtime setting: a reset or power cycle restores the firmware's value.
pub fn disable_no_snoop(d: &PciDevice) -> Option<u16> {
    // Bit 11 No Snoop, bit 4 Relaxed Ordering (which lets a status write overtake the data it describes).
    const NO_SNOOP: u32 = (1 << 11) | (1 << 4);
    let cap = find_capability(d, 0x10)?;
    let v = read32(d.bus, d.device, d.function, cap + 8);
    if v & NO_SNOOP == 0 {
        return None;
    }
    // Only Device Control (low half); Device Status bits are write-1-to-clear, so write zeros there.
    write32(d.bus, d.device, d.function, cap + 8, v & 0xFFFF & !NO_SNOOP);
    Some(v as u16)
}

/// Turns on memory-space decoding and bus mastering (DMA) for a device.
pub fn enable_dma(d: &PciDevice) {
    let cmd = read32(d.bus, d.device, d.function, 0x04);
    write32(d.bus, d.device, d.function, 0x04, (cmd | 0x6) & 0xFFFF); // memory space + bus master
}

/// Stops the device raising legacy (INTx) interrupts; drivers that poll use this.
pub fn disable_intx(d: &PciDevice) {
    let cmd = read32(d.bus, d.device, d.function, 0x04);
    write32(d.bus, d.device, d.function, 0x04, (cmd | 1 << 10) & 0xFFFF);
}

/// Base and size of memory BAR `index` (sized the standard way: decoding off,
/// write all ones, read back the mask, restore).
pub fn bar_memory_size(d: &PciDevice, index: u8) -> Option<(u64, u64)> {
    let base = bar_memory(d, index)?;
    let off = 0x10 + index * 4;
    let lo = read32(d.bus, d.device, d.function, off);
    let wide = (lo >> 1) & 3 == 2;
    let hi = if wide { read32(d.bus, d.device, d.function, off + 4) } else { 0 };
    let cmd = read32(d.bus, d.device, d.function, 0x04);
    write32(d.bus, d.device, d.function, 0x04, cmd & 0xFFFF & !0x2); // memory decoding off
    write32(d.bus, d.device, d.function, off, !0);
    let mut mask = (read32(d.bus, d.device, d.function, off) & !0xF) as u64;
    write32(d.bus, d.device, d.function, off, lo);
    if wide {
        write32(d.bus, d.device, d.function, off + 4, !0);
        mask |= (read32(d.bus, d.device, d.function, off + 4) as u64) << 32;
        write32(d.bus, d.device, d.function, off + 4, hi);
    } else {
        mask |= 0xFFFF_FFFF_0000_0000;
    }
    write32(d.bus, d.device, d.function, 0x04, cmd & 0xFFFF);
    let size = (!mask).wrapping_add(1);
    (size != 0).then_some((base, size))
}
