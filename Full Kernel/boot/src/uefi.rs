//! Hand-written UEFI definitions: only the tables, protocols and fields
//! NovaBoot uses. Layouts follow the UEFI 2.10 specification. Function
//! pointers NovaBoot never calls are typed as `usize` placeholders so the
//! struct offsets stay correct.

#![allow(dead_code)]

use core::ffi::c_void;

pub type Handle = *mut c_void;
pub type Status = usize;
pub type Event = *mut c_void;

pub const SUCCESS: Status = 0;
const ERROR_BIT: usize = 1 << (usize::BITS - 1);
pub const LOAD_ERROR: Status = ERROR_BIT | 1;
pub const INVALID_PARAMETER: Status = ERROR_BIT | 2;
pub const UNSUPPORTED: Status = ERROR_BIT | 3;
pub const BUFFER_TOO_SMALL: Status = ERROR_BIT | 5;
pub const DEVICE_ERROR: Status = ERROR_BIT | 7;
pub const OUT_OF_RESOURCES: Status = ERROR_BIT | 9;
pub const VOLUME_CORRUPTED: Status = ERROR_BIT | 10;
pub const NOT_FOUND: Status = ERROR_BIT | 14;
pub const ABORTED: Status = ERROR_BIT | 21;

pub fn is_error(status: Status) -> bool {
    status & ERROR_BIT != 0
}

pub fn status_name(status: Status) -> &'static str {
    match status {
        SUCCESS => "SUCCESS",
        LOAD_ERROR => "LOAD_ERROR",
        INVALID_PARAMETER => "INVALID_PARAMETER",
        UNSUPPORTED => "UNSUPPORTED",
        BUFFER_TOO_SMALL => "BUFFER_TOO_SMALL",
        DEVICE_ERROR => "DEVICE_ERROR",
        OUT_OF_RESOURCES => "OUT_OF_RESOURCES",
        VOLUME_CORRUPTED => "VOLUME_CORRUPTED",
        NOT_FOUND => "NOT_FOUND",
        ABORTED => "ABORTED",
        _ => "error",
    }
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Guid {
    pub a: u32,
    pub b: u16,
    pub c: u16,
    pub d: [u8; 8],
}

pub const LOADED_IMAGE_GUID: Guid =
    Guid { a: 0x5B1B_31A1, b: 0x9562, c: 0x11D2, d: [0x8E, 0x3F, 0x00, 0xA0, 0xC9, 0x69, 0x72, 0x3B] };
/// EFI_GLOBAL_VARIABLE: the vendor of standard variables like "SecureBoot".
pub const GLOBAL_VARIABLE_GUID: Guid =
    Guid { a: 0x8BE4_DF61, b: 0x93CA, c: 0x11D2, d: [0xAA, 0x0D, 0x00, 0xE0, 0x98, 0x03, 0x2B, 0x8C] };

/// The start of EFI_RUNTIME_SERVICES, up to GetVariable (all NovaBoot uses:
/// it only ever *reads* variables).
#[repr(C)]
pub struct RuntimeServices {
    pub hdr: TableHeader,
    pub get_time: usize,
    pub set_time: usize,
    pub get_wakeup_time: usize,
    pub set_wakeup_time: usize,
    pub set_virtual_address_map: usize,
    pub convert_pointer: usize,
    pub get_variable: unsafe extern "efiapi" fn(*const u16, *const Guid, *mut u32, *mut usize, *mut c_void) -> Status,
}

pub const SIMPLE_FILE_SYSTEM_GUID: Guid =
    Guid { a: 0x964E_5B22, b: 0x6459, c: 0x11D2, d: [0x8E, 0x39, 0x00, 0xA0, 0xC9, 0x69, 0x72, 0x3B] };
pub const GRAPHICS_OUTPUT_GUID: Guid =
    Guid { a: 0x9042_A9DE, b: 0x23DC, c: 0x4A38, d: [0x96, 0xFB, 0x7A, 0xDE, 0xD0, 0x80, 0x51, 0x6A] };
pub const ACPI_20_TABLE_GUID: Guid =
    Guid { a: 0x8868_E871, b: 0xE4F1, c: 0x11D3, d: [0xBC, 0x22, 0x00, 0x80, 0xC7, 0x3C, 0x88, 0x81] };
pub const ACPI_10_TABLE_GUID: Guid =
    Guid { a: 0xEB9D_2D30, b: 0x2D88, c: 0x11D3, d: [0x9A, 0x16, 0x00, 0x90, 0x27, 0x3F, 0xC1, 0x4D] };

#[repr(C)]
pub struct TableHeader {
    pub signature: u64,
    pub revision: u32,
    pub header_size: u32,
    pub crc32: u32,
    pub reserved: u32,
}

#[repr(C)]
pub struct SystemTable {
    pub hdr: TableHeader,
    pub firmware_vendor: *const u16,
    pub firmware_revision: u32,
    pub console_in_handle: Handle,
    pub con_in: *mut SimpleTextInput,
    pub console_out_handle: Handle,
    pub con_out: *mut SimpleTextOutput,
    pub standard_error_handle: Handle,
    pub std_err: *mut SimpleTextOutput,
    pub runtime_services: *mut c_void,
    pub boot_services: *mut BootServices,
    pub number_of_table_entries: usize,
    pub configuration_table: *const ConfigurationTable,
}

#[repr(C)]
pub struct ConfigurationTable {
    pub vendor_guid: Guid,
    pub vendor_table: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct InputKey {
    pub scan_code: u16,
    pub unicode_char: u16,
}

#[repr(C)]
pub struct SimpleTextInput {
    pub reset: unsafe extern "efiapi" fn(*mut SimpleTextInput, bool) -> Status,
    /// An error status if no key is waiting.
    pub read_key_stroke: unsafe extern "efiapi" fn(*mut SimpleTextInput, *mut InputKey) -> Status,
    pub wait_for_key: Event,
}

#[repr(C)]
pub struct SimpleTextOutput {
    pub reset: unsafe extern "efiapi" fn(*mut SimpleTextOutput, bool) -> Status,
    pub output_string: unsafe extern "efiapi" fn(*mut SimpleTextOutput, *const u16) -> Status,
    pub test_string: usize,
    pub query_mode: usize,
    pub set_mode: usize,
    pub set_attribute: unsafe extern "efiapi" fn(*mut SimpleTextOutput, usize) -> Status,
    pub clear_screen: unsafe extern "efiapi" fn(*mut SimpleTextOutput) -> Status,
    pub set_cursor_position: usize,
    pub enable_cursor: usize,
    pub mode: *mut c_void,
}

pub const ALLOCATE_ANY_PAGES: u32 = 0;
/// `locate_handle_buffer`: every handle that has the given protocol.
pub const BY_PROTOCOL: u32 = 2;
pub const LOADER_DATA: u32 = 2;
/// Memory the kernel keeps (it only takes over `LOADER_DATA`): for files handed to it.
pub const KEPT_DATA: u32 = 9;

#[repr(C)]
pub struct BootServices {
    pub hdr: TableHeader,
    pub raise_tpl: usize,
    pub restore_tpl: usize,
    pub allocate_pages: unsafe extern "efiapi" fn(u32, u32, usize, *mut u64) -> Status,
    pub free_pages: unsafe extern "efiapi" fn(u64, usize) -> Status,
    pub get_memory_map:
        unsafe extern "efiapi" fn(*mut usize, *mut u8, *mut usize, *mut usize, *mut u32) -> Status,
    pub allocate_pool: unsafe extern "efiapi" fn(u32, usize, *mut *mut u8) -> Status,
    pub free_pool: unsafe extern "efiapi" fn(*mut u8) -> Status,
    pub create_event: usize,
    pub set_timer: usize,
    pub wait_for_event: usize,
    pub signal_event: usize,
    pub close_event: usize,
    pub check_event: usize,
    pub install_protocol_interface: usize,
    pub reinstall_protocol_interface: usize,
    pub uninstall_protocol_interface: usize,
    pub handle_protocol: unsafe extern "efiapi" fn(Handle, *const Guid, *mut *mut c_void) -> Status,
    pub reserved: usize,
    pub register_protocol_notify: usize,
    pub locate_handle: usize,
    pub locate_device_path: usize,
    pub install_configuration_table: usize,
    pub load_image: usize,
    pub start_image: usize,
    pub exit: usize,
    pub unload_image: usize,
    pub exit_boot_services: unsafe extern "efiapi" fn(Handle, usize) -> Status,
    pub get_next_monotonic_count: usize,
    pub stall: unsafe extern "efiapi" fn(usize) -> Status,
    pub set_watchdog_timer: unsafe extern "efiapi" fn(usize, u64, usize, *const u16) -> Status,
    /// (controller, driver handles or null, remaining path or null, recursive)
    pub connect_controller: unsafe extern "efiapi" fn(Handle, *mut Handle, *mut c_void, bool) -> Status,
    /// (controller, driver or null, child or null)
    pub disconnect_controller: unsafe extern "efiapi" fn(Handle, Handle, Handle) -> Status,
    pub open_protocol: usize,
    pub close_protocol: usize,
    pub open_protocol_information: usize,
    pub protocols_per_handle: usize,
    pub locate_handle_buffer:
        unsafe extern "efiapi" fn(u32, *const Guid, *mut c_void, *mut usize, *mut *mut Handle) -> Status,
    pub locate_protocol: unsafe extern "efiapi" fn(*const Guid, *mut c_void, *mut *mut c_void) -> Status,
    // The table continues, but NovaBoot reads nothing past this point.
}

/// One entry of the UEFI memory map. Entries are `descriptor_size` bytes
/// apart, which may be larger than this struct, so never index an array of
/// these directly.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct MemoryDescriptor {
    pub ty: u32,
    pub physical_start: u64,
    pub virtual_start: u64,
    pub number_of_pages: u64,
    pub attribute: u64,
}

#[repr(C)]
pub struct LoadedImage {
    pub revision: u32,
    pub parent_handle: Handle,
    pub system_table: *mut SystemTable,
    pub device_handle: Handle,
    pub file_path: *mut c_void,
    pub reserved: *mut c_void,
    pub load_options_size: u32,
    pub load_options: *mut c_void,
    pub image_base: *mut c_void,
    pub image_size: u64,
    pub image_code_type: u32,
    pub image_data_type: u32,
    pub unload: usize,
}

#[repr(C)]
pub struct SimpleFileSystem {
    pub revision: u64,
    pub open_volume: unsafe extern "efiapi" fn(*mut SimpleFileSystem, *mut *mut File) -> Status,
}

pub const FILE_MODE_READ: u64 = 1;

#[repr(C)]
pub struct File {
    pub revision: u64,
    pub open: unsafe extern "efiapi" fn(*mut File, *mut *mut File, *const u16, u64, u64) -> Status,
    pub close: unsafe extern "efiapi" fn(*mut File) -> Status,
    pub delete: usize,
    pub read: unsafe extern "efiapi" fn(*mut File, *mut usize, *mut u8) -> Status,
    pub write: usize,
    pub get_position: unsafe extern "efiapi" fn(*mut File, *mut u64) -> Status,
    pub set_position: unsafe extern "efiapi" fn(*mut File, u64) -> Status,
    pub get_info: usize,
    pub set_info: usize,
    pub flush: usize,
}

#[repr(C)]
pub struct GraphicsOutput {
    pub query_mode: unsafe extern "efiapi" fn(*mut GraphicsOutput, u32, *mut usize, *mut *mut GraphicsModeInfo) -> Status,
    pub set_mode: unsafe extern "efiapi" fn(*mut GraphicsOutput, u32) -> Status,
    pub blt: usize,
    pub mode: *mut GraphicsOutputMode,
}

pub const DEVICE_PATH_GUID: Guid =
    Guid { a: 0x0957_6E91, b: 0x6D3F, c: 0x11D2, d: [0x8E, 0x39, 0x00, 0xA0, 0xC9, 0x69, 0x72, 0x3B] };
pub const PCI_IO_GUID: Guid =
    Guid { a: 0x4CF5_B200, b: 0x68B8, c: 0x4CA5, d: [0x9E, 0xEC, 0xB2, 0x3E, 0x3F, 0x50, 0x02, 0x9A] };
/// What a connected monitor says about itself, whether or not it is in use.
pub const EDID_DISCOVERED_GUID: Guid =
    Guid { a: 0x1C0C_34F6, b: 0xD380, c: 0x41FA, d: [0xA0, 0x49, 0x8A, 0xD0, 0x6C, 0x1A, 0x66, 0xAA] };

/// The start of EFI_PCI_IO_PROTOCOL, up to `Pci.Read` (NovaBoot only reads configuration space).
#[repr(C)]
pub struct PciIo {
    pub poll_mem: usize,
    pub poll_io: usize,
    pub mem: [usize; 2],
    pub io: [usize; 2],
    /// (this, width, offset, count, buffer); width 2 = 32 bits.
    pub config_read: unsafe extern "efiapi" fn(*mut PciIo, u32, u32, usize, *mut c_void) -> Status,
}

#[repr(C)]
pub struct Edid {
    pub size: u32,
    pub data: *const u8,
}

/// What reading a directory returns, followed by the name (UTF-16, zero-terminated).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct FileInfo {
    pub size: u64,
    pub file_size: u64,
    pub physical_size: u64,
    pub times: [[u8; 16]; 3],
    pub attribute: u64,
}

pub const FILE_DIRECTORY: u64 = 0x10;

#[repr(C)]
pub struct GraphicsOutputMode {
    pub max_mode: u32,
    pub mode: u32,
    pub info: *mut GraphicsModeInfo,
    pub size_of_info: usize,
    pub frame_buffer_base: u64,
    pub frame_buffer_size: usize,
}

pub const PIXEL_RGB: u32 = 0;
pub const PIXEL_BGR: u32 = 1;
pub const PIXEL_BITMASK: u32 = 2;
pub const PIXEL_BLT_ONLY: u32 = 3;

#[repr(C)]
pub struct GraphicsModeInfo {
    pub version: u32,
    pub horizontal_resolution: u32,
    pub vertical_resolution: u32,
    pub pixel_format: u32,
    pub red_mask: u32,
    pub green_mask: u32,
    pub blue_mask: u32,
    pub reserved_mask: u32,
    pub pixels_per_scan_line: u32,
}
