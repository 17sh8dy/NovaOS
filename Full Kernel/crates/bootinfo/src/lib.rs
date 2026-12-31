//! The Nova boot protocol.
//!
//! NovaBoot (the UEFI bootloader) fills in a [`BootInfo`] and jumps to the
//! kernel entry point with a pointer to it in `rdi` (System V ABI):
//!
//! ```text
//! extern "sysv64" fn _start(info: &'static BootInfo) -> !
//! ```
//!
//! Rules (see docs/BOOT-PROTOCOL.md for the full text):
//! * Every address *inside* `BootInfo` is a **physical** address. Add
//!   [`BootInfo::physical_memory_offset`] to reach it from the kernel.
//! * The `info` pointer itself is already a virtual (higher-half) address.
//! * Interrupts are disabled. UEFI boot services have been exited.
//! * The GDT and IDT are still the firmware's and live in memory marked
//!   [`MemoryKind::FirmwareReclaimable`]; the kernel must load its own before
//!   reusing that memory.

#![no_std]

#[cfg(test)]
extern crate std;

/// "NOVABOOT" in little-endian ASCII.
pub const MAGIC: u64 = u64::from_le_bytes(*b"NOVABOOT");
/// Bumped whenever the layout of [`BootInfo`] changes.
///
/// * 1: one screen.
/// * 2: `more_screens` at the end. The kernel still starts from a version 1 NovaBoot.
/// * 3: `report_*` and `files_*` at the end. The kernel still starts from version 1 and 2.
pub const VERSION: u32 = 3;
/// How many screens besides the first one NovaBoot reports at most.
pub const MORE_SCREENS: usize = 3;

/// The fixed virtual memory layout NovaBoot sets up.
pub mod layout {
    /// All physical memory is mapped here (higher-half direct map).
    pub const PHYSICAL_MEMORY_OFFSET: u64 = 0xFFFF_8000_0000_0000;
    /// The kernel image must be linked at or above this address.
    pub const KERNEL_BASE: u64 = 0xFFFF_FFFF_8000_0000;
    /// Top of the initial kernel stack (exclusive). The page below the
    /// stack's lowest page is left unmapped as a guard.
    pub const KERNEL_STACK_TOP: u64 = 0xFFFF_FFFF_7000_0000;
    /// Size of the initial kernel stack.
    pub const KERNEL_STACK_PAGES: u64 = 32; // 128 KiB
    /// Most physical memory NovaBoot will direct-map (one PDPT).
    pub const MAX_DIRECT_MAP: u64 = 512 << 30;
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BootInfo {
    pub magic: u64,
    pub version: u32,
    /// `size_of::<BootInfo>()` as the bootloader saw it.
    pub size: u32,

    /// Virtual address where physical address 0 is mapped.
    pub physical_memory_offset: u64,
    /// How many bytes of physical memory are mapped at that offset.
    pub physical_memory_mapped: u64,

    /// Physical address of a `[MemoryRegion; memory_map_len]` array,
    /// sorted by start address, adjacent same-kind regions merged.
    pub memory_map_addr: u64,
    pub memory_map_len: u64,

    pub framebuffer: Framebuffer,

    /// Where the kernel image lives (physical) and where it is mapped.
    pub kernel_phys: u64,
    pub kernel_virt: u64,
    pub kernel_pages: u64,

    /// The initial stack (physical base, page count, virtual top).
    pub stack_phys: u64,
    pub stack_pages: u64,
    pub stack_top: u64,

    /// Physical address of the PML4 that is loaded in CR3.
    pub page_table_root: u64,

    /// Physical address of the ACPI RSDP, or 0 if the firmware had none.
    pub rsdp_addr: u64,

    /// UEFI firmware revision (from the system table).
    pub firmware_revision: u32,
    /// 1 if NX (no-execute) is enabled and used in the page tables.
    pub nx_enabled: u32,

    /// (Version 2.) The framebuffers of further monitors; unused entries are all zero. Unlike
    /// `framebuffer`, these are not necessarily mapped by the bootloader's page tables.
    pub more_screens: [Framebuffer; MORE_SCREENS],

    /// (Version 3.) UTF-8 lines about the display cards and monitors the firmware knows.
    pub report_addr: u64,
    pub report_len: u64,
    /// (Version 3.) Physical address of a `[BootFile; files_len]`: files from the boot volume. They and
    /// the report are in memory the kernel never takes over ([`MemoryKind::AcpiReclaimable`]).
    pub files_addr: u64,
    pub files_len: u64,
}

/// Size of a version 1 [`BootInfo`]: everything before `more_screens`; and of version 2.
const V1_SIZE: usize = core::mem::offset_of!(BootInfo, more_screens);
const V2_SIZE: usize = core::mem::offset_of!(BootInfo, report_addr);

/// The most files NovaBoot hands over, and the most bytes of one.
pub const MAX_BOOT_FILES: usize = 96;
pub const MAX_BOOT_FILE: u64 = 32 << 20;

/// A file NovaBoot read from the boot volume.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct BootFile {
    /// Its name without the folder, UTF-8.
    pub name: [u8; 96],
    pub name_len: u32,
    /// [`BootFile::PICTURE`] or [`BootFile::COMMAND`]: which folder it was in.
    pub kind: u32,
    /// Physical address and size.
    pub addr: u64,
    pub len: u64,
}

impl BootFile {
    /// From `\NOVA\Pictures`.
    pub const PICTURE: u32 = 1;
    /// From `\NOVA\Commands`.
    pub const COMMAND: u32 = 2;

    /// The name, if it is one a file may have.
    pub fn name(&self) -> Option<&str> {
        let n = core::str::from_utf8(self.name.get(..self.name_len as usize)?).ok()?;
        (!n.is_empty() && n != "." && n != ".." && !n.contains(['/', '\\', '\0'])).then_some(n)
    }
}

impl BootInfo {
    /// True if the magic is right and version and size are ones this build understands.
    pub fn is_valid(&self) -> bool {
        let size = match self.version {
            1 => V1_SIZE,
            2 => V2_SIZE,
            VERSION => core::mem::size_of::<BootInfo>(),
            _ => return false,
        };
        self.magic == MAGIC && self.size as usize == size
    }

    /// A copy in which everything this version of NovaBoot did not fill in is zero.
    pub fn complete(&self) -> BootInfo {
        // (An older NovaBoot put its shorter structure at the start of a whole zeroed page.)
        let mut b = *self;
        if self.version < 2 {
            b.more_screens = Default::default();
        }
        if self.version < 3 {
            (b.report_addr, b.report_len, b.files_addr, b.files_len) = (0, 0, 0, 0);
        }
        b
    }

    /// Every usable screen, the first one first. Screens that share memory with an earlier one (a mirror,
    /// or the same output reported twice) are left out.
    pub fn screens(&self) -> impl Iterator<Item = Framebuffer> + '_ {
        let all = move |i: usize| if i == 0 { self.framebuffer } else { self.more_screens[i - 1] };
        (0..=MORE_SCREENS).map(all).enumerate().filter(move |(i, s)| s.is_present() && !(0..*i).any(|k| all(k).is_present() && all(k).overlaps(s))).map(|(_, s)| s)
    }

    /// Converts a physical address from this structure into a pointer.
    pub fn phys_to_virt(&self, phys: u64) -> u64 {
        phys + self.physical_memory_offset
    }

    /// The memory map as a slice.
    ///
    /// # Safety
    /// The `BootInfo` must have come from NovaBoot and the direct map must
    /// still be in place.
    pub unsafe fn memory_map(&self) -> &[MemoryRegion] {
        let ptr = self.phys_to_virt(self.memory_map_addr) as *const MemoryRegion;
        // SAFETY: guaranteed by the caller / boot protocol.
        unsafe { core::slice::from_raw_parts(ptr, self.memory_map_len as usize) }
    }
}

/// A linear 32-bit framebuffer. `addr == 0` means there is none.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Framebuffer {
    pub addr: u64,
    pub size: u64,
    pub width: u32,
    pub height: u32,
    /// Pixels (not bytes) per row.
    pub stride: u32,
    pub bytes_per_pixel: u32,
    pub red_mask: u32,
    pub green_mask: u32,
    pub blue_mask: u32,
    pub _reserved: u32,
}

impl Framebuffer {
    pub fn is_present(&self) -> bool {
        self.addr != 0 && self.width != 0 && self.height != 0 && self.bytes_per_pixel == 4
    }

    /// Bytes from the first pixel to the end of the last row.
    pub fn bytes(&self) -> u64 {
        self.stride as u64 * self.height as u64 * 4
    }

    /// Do the two use some of the same memory (whole 4 KiB pages)?
    pub fn overlaps(&self, o: &Framebuffer) -> bool {
        let pages = |f: &Framebuffer| (f.addr / 4096, (f.addr + f.bytes()).div_ceil(4096));
        let ((a, b), (c, d)) = (pages(self), pages(o));
        a < d && c < b
    }

    /// Packs an 8-bit-per-channel colour into this framebuffer's pixel format.
    pub fn pack(&self, r: u8, g: u8, b: u8) -> u32 {
        channel(r, self.red_mask) | channel(g, self.green_mask) | channel(b, self.blue_mask)
    }
}

fn channel(value: u8, mask: u32) -> u32 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let bits = (mask >> shift).count_ones().min(8);
    ((value as u32) >> (8 - bits)) << shift & mask
}

/// What a range of physical memory is.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryKind {
    /// Free RAM.
    Usable = 1,
    Reserved = 2,
    /// ACPI tables; usable once the kernel has parsed them.
    AcpiReclaimable = 3,
    AcpiNvs = 4,
    /// In use by the handoff: kernel image, kernel stack, page tables,
    /// boot info, and the bootloader itself. Keep until the kernel has
    /// replaced them.
    Loader = 5,
    /// UEFI boot-services code/data, which includes the GDT/IDT still
    /// loaded at handoff. Usable once the kernel has its own GDT and IDT.
    FirmwareReclaimable = 6,
    /// UEFI runtime services. Never reuse.
    FirmwareRuntime = 7,
    Mmio = 8,
    Bad = 9,
}

impl MemoryKind {
    /// Maps a UEFI `EFI_MEMORY_TYPE` to a Nova memory kind.
    pub fn from_uefi(ty: u32) -> Self {
        match ty {
            7 => Self::Usable,                     // ConventionalMemory
            1 | 2 => Self::Loader,                 // LoaderCode / LoaderData
            3 | 4 => Self::FirmwareReclaimable,    // BootServicesCode / Data
            5 | 6 => Self::FirmwareRuntime,        // RuntimeServicesCode / Data
            8 => Self::Bad,                        // UnusableMemory
            9 => Self::AcpiReclaimable,            // ACPIReclaimMemory
            10 => Self::AcpiNvs,                   // ACPIMemoryNVS
            11 | 12 => Self::Mmio,                 // MemoryMappedIO / PortSpace
            _ => Self::Reserved,                   // PalCode, Persistent, OEM, ...
        }
    }

    fn from_raw(raw: u32) -> Self {
        match raw {
            1 => Self::Usable,
            3 => Self::AcpiReclaimable,
            4 => Self::AcpiNvs,
            5 => Self::Loader,
            6 => Self::FirmwareReclaimable,
            7 => Self::FirmwareRuntime,
            8 => Self::Mmio,
            9 => Self::Bad,
            _ => Self::Reserved,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Usable => "usable",
            Self::Reserved => "reserved",
            Self::AcpiReclaimable => "acpi-reclaimable",
            Self::AcpiNvs => "acpi-nvs",
            Self::Loader => "loader",
            Self::FirmwareReclaimable => "firmware-reclaimable",
            Self::FirmwareRuntime => "firmware-runtime",
            Self::Mmio => "mmio",
            Self::Bad => "bad",
        }
    }
}

/// One range of physical memory. `kind` is stored raw so that reading a map
/// written by a different build can never produce an invalid enum.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryRegion {
    pub start: u64,
    pub len: u64,
    kind: u32,
    _pad: u32,
}

impl MemoryRegion {
    pub const fn new(start: u64, len: u64, kind: MemoryKind) -> Self {
        Self { start, len, kind: kind as u32, _pad: 0 }
    }

    pub fn kind(&self) -> MemoryKind {
        MemoryKind::from_raw(self.kind)
    }

    pub fn end(&self) -> u64 {
        self.start.saturating_add(self.len)
    }
}

/// Sorts regions by start address, drops empty ones and merges neighbours
/// of the same kind. Returns the new length; the tail is left untouched.
pub fn normalize(regions: &mut [MemoryRegion]) -> usize {
    // Insertion sort: no allocation, and UEFI maps are nearly sorted already.
    for i in 1..regions.len() {
        let mut j = i;
        while j > 0 && regions[j - 1].start > regions[j].start {
            regions.swap(j - 1, j);
            j -= 1;
        }
    }

    let mut out = 0;
    for i in 0..regions.len() {
        let region = regions[i];
        if region.len == 0 {
            continue;
        }
        if out > 0 {
            let prev = &mut regions[out - 1];
            if prev.kind == region.kind && prev.end() == region.start {
                prev.len += region.len;
                continue;
            }
        }
        regions[out] = region;
        out += 1;
    }
    out
}

/// Total bytes of the given kind.
pub fn total_of(regions: &[MemoryRegion], kind: MemoryKind) -> u64 {
    regions.iter().filter(|r| r.kind() == kind).map(|r| r.len).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;

    #[test]
    fn magic_spells_novaboot() {
        assert_eq!(&MAGIC.to_le_bytes(), b"NOVABOOT");
    }

    #[test]
    fn layout_is_canonical_and_ordered() {
        use layout::*;
        // Higher half, and the kernel/stack windows sit above the direct map.
        const {
            assert!(PHYSICAL_MEMORY_OFFSET >= 0xFFFF_8000_0000_0000);
            assert!(PHYSICAL_MEMORY_OFFSET + MAX_DIRECT_MAP <= KERNEL_STACK_TOP - KERNEL_STACK_PAGES * 4096);
            assert!(KERNEL_STACK_TOP <= KERNEL_BASE);
            assert!(KERNEL_STACK_TOP.is_multiple_of(4096));
        }
    }

    #[test]
    fn uefi_types_map_to_kinds() {
        assert_eq!(MemoryKind::from_uefi(7), MemoryKind::Usable);
        assert_eq!(MemoryKind::from_uefi(2), MemoryKind::Loader);
        assert_eq!(MemoryKind::from_uefi(4), MemoryKind::FirmwareReclaimable);
        assert_eq!(MemoryKind::from_uefi(6), MemoryKind::FirmwareRuntime);
        assert_eq!(MemoryKind::from_uefi(9), MemoryKind::AcpiReclaimable);
        assert_eq!(MemoryKind::from_uefi(0x8000_0001), MemoryKind::Reserved);
    }

    #[test]
    fn kind_round_trips_through_raw() {
        for ty in 0..16 {
            let kind = MemoryKind::from_uefi(ty);
            assert_eq!(MemoryRegion::new(0, 1, kind).kind(), kind);
        }
    }

    #[test]
    fn unknown_raw_kind_reads_as_reserved() {
        let mut r = MemoryRegion::new(0, 4096, MemoryKind::Usable);
        r.kind = 77;
        assert_eq!(r.kind(), MemoryKind::Reserved);
    }

    #[test]
    fn normalize_sorts_merges_and_drops_empty() {
        let u = MemoryKind::Usable;
        let l = MemoryKind::Loader;
        let mut map = vec![
            MemoryRegion::new(0x3000, 0x1000, u),
            MemoryRegion::new(0x0000, 0x1000, u),
            MemoryRegion::new(0x9000, 0x0000, u), // empty
            MemoryRegion::new(0x1000, 0x2000, u), // merges with 0x0000
            MemoryRegion::new(0x4000, 0x1000, l), // different kind: kept apart
            MemoryRegion::new(0x6000, 0x1000, l), // gap: kept apart
        ];
        let n = normalize(&mut map);
        assert_eq!(
            &map[..n],
            &[
                MemoryRegion::new(0x0000, 0x4000, u),
                MemoryRegion::new(0x4000, 0x1000, l),
                MemoryRegion::new(0x6000, 0x1000, l),
            ]
        );
        assert_eq!(total_of(&map[..n], u), 0x4000);
    }

    #[test]
    fn normalize_handles_empty_and_single() {
        let mut none: [MemoryRegion; 0] = [];
        assert_eq!(normalize(&mut none), 0);
        let mut one = [MemoryRegion::new(5, 0, MemoryKind::Usable)];
        assert_eq!(normalize(&mut one), 0);
    }

    #[test]
    fn pack_rgb_and_bgr() {
        let rgb = Framebuffer { red_mask: 0xFF, green_mask: 0xFF00, blue_mask: 0xFF_0000, ..Default::default() };
        assert_eq!(rgb.pack(0x11, 0x22, 0x33), 0x0033_2211);
        let bgr = Framebuffer { red_mask: 0xFF_0000, green_mask: 0xFF00, blue_mask: 0xFF, ..Default::default() };
        assert_eq!(bgr.pack(0x11, 0x22, 0x33), 0x0011_2233);
    }

    #[test]
    fn pack_narrow_masks_keep_high_bits() {
        // 5-6-5 style masks.
        let fb = Framebuffer { red_mask: 0xF800, green_mask: 0x07E0, blue_mask: 0x001F, ..Default::default() };
        assert_eq!(fb.pack(0xFF, 0xFF, 0xFF), 0xFFFF);
        assert_eq!(fb.pack(0x80, 0, 0), 0x8000);
        assert_eq!(fb.pack(0, 0, 0), 0);
    }

    #[test]
    fn framebuffer_presence() {
        let mut fb = Framebuffer { addr: 0x8000_0000, width: 800, height: 600, stride: 800, bytes_per_pixel: 4, ..Default::default() };
        assert!(fb.is_present());
        fb.addr = 0;
        assert!(!fb.is_present());
    }

    #[test]
    fn boot_info_validity() {
        let mut info = BootInfo {
            magic: MAGIC,
            version: VERSION,
            size: core::mem::size_of::<BootInfo>() as u32,
            physical_memory_offset: 0,
            physical_memory_mapped: 0,
            memory_map_addr: 0,
            memory_map_len: 0,
            framebuffer: Framebuffer::default(),
            kernel_phys: 0,
            kernel_virt: 0,
            kernel_pages: 0,
            stack_phys: 0,
            stack_pages: 0,
            stack_top: 0,
            page_table_root: 0,
            rsdp_addr: 0,
            firmware_revision: 0,
            nx_enabled: 0,
            more_screens: Default::default(),
            report_addr: 0,
            report_len: 0,
            files_addr: 7,
            files_len: 1,
        };
        assert!(info.is_valid());
        assert_eq!(info.complete().files_len, 1);
        info.version += 1;
        assert!(!info.is_valid());

        // Version 1 ends before `more_screens`: whatever lies there is not used.
        let screen = |addr| Framebuffer { addr, width: 1920, height: 1080, stride: 1920, bytes_per_pixel: 4, ..Default::default() };
        info.framebuffer = screen(0x8000_0000);
        info.more_screens[0] = screen(0x9000_0000);
        info.version = 1;
        assert!(!info.is_valid(), "the size of version 3 with the number of version 1");
        info.size = 168;
        assert_eq!(V1_SIZE, 168);
        assert!(info.is_valid());
        assert_eq!(info.complete().screens().count(), 1);

        // Version 2: a mirror of the first screen and one that shares its last page do not count.
        info.version = 2;
        assert!(!info.is_valid());
        info.size = V2_SIZE as u32;
        assert_eq!(V2_SIZE, 312);
        assert!(info.is_valid());
        assert_eq!((info.complete().files_addr, info.complete().files_len), (0, 0), "version 2 has no files");
        info.more_screens = [screen(0x8000_0000), screen(0x9000_0000), screen(0x8000_0000 + 1920 * 1080 * 4 - 4)];
        let found: std::vec::Vec<u64> = info.complete().screens().map(|s| s.addr).collect();
        assert_eq!(found, [0x8000_0000, 0x9000_0000]);
    }

    #[test]
    fn boot_file_names() {
        let file = |n: &[u8], len: u32| {
            let mut name = [0; 96];
            name[..n.len()].copy_from_slice(n);
            BootFile { name, name_len: len, kind: BootFile::PICTURE, addr: 0, len: 0 }
        };
        assert_eq!(file(b"my cat.png", 10).name(), Some("my cat.png"));
        for (n, len) in [(&b""[..], 0), (b"..", 2), (b"a/b", 3), (b"a\\b", 3), (b"\xff", 1), (b"x", 97)] {
            assert_eq!(file(n, len).name(), None);
        }
    }
}
