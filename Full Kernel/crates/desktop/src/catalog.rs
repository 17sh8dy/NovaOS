//! The apps Nova really has, in one place: what the desktop icons, the launcher, the taskbar, setup and
//! Settings list all come from here, so none of them can offer something that does not exist.

use nova_gfx::{Color, Icon, rgb};

pub const TERMINAL: u32 = 1;
pub const FILES: u32 = 2;
pub const SYSTEM: u32 = 3;
pub const NOTES: u32 = 4;
pub const CALC: u32 = 5;
pub const SETTINGS: u32 = 6;
/// The Recycle Bin: opens Files on /trash (it has no window of its own).
pub const BIN: u32 = 7;
/// The web browser, listed only while an installed one was found.
pub const BROWSER: u32 = 8;
/// Launcher entries that are actions, not windows.
pub const LOCK: u32 = 100;
pub const PASSWORD: u32 = 101;
pub const RESTART: u32 = 102;

pub struct App {
    pub id: u32,
    pub name: &'static str,
    pub icon: Icon,
    /// The tile behind the icon, top and bottom.
    pub tile: (Color, Color),
    /// One line about what it does.
    pub about: &'static str,
}

/// In the order they are listed.
pub const APPS: [App; 7] = [
    App { id: TERMINAL, name: "Terminal", icon: Icon::Terminal, tile: (rgb(0x3E, 0x46, 0x6E), rgb(0x23, 0x28, 0x46)), about: "Commands and small programs" },
    App { id: FILES, name: "Files", icon: Icon::Folder, tile: (rgb(0x4C, 0x9B, 0xF5), rgb(0x2B, 0x63, 0xC9)), about: "Browse and preview your files" },
    App { id: NOTES, name: "Notes", icon: Icon::NotebookPen, tile: (rgb(0xF2, 0xB2, 0x4B), rgb(0xCB, 0x7C, 0x1C)), about: "Write and save text" },
    App { id: CALC, name: "Calculator", icon: Icon::Calculator, tile: (rgb(0xE2, 0x68, 0x8E), rgb(0xAE, 0x37, 0x67)), about: "Exact sums, with a history" },
    App { id: SETTINGS, name: "Settings", icon: Icon::Settings, tile: (rgb(0x86, 0x8E, 0xB8), rgb(0x55, 0x5C, 0x86)), about: "Look, account and behaviour" },
    App { id: SYSTEM, name: "System", icon: Icon::Cpu, tile: (rgb(0x35, 0xBF, 0xAE), rgb(0x18, 0x84, 0x80)), about: "What this PC is doing" },
    App { id: BIN, name: "Recycle Bin", icon: Icon::Trash2, tile: (rgb(0x62, 0xB9, 0x72), rgb(0x34, 0x82, 0x4A)), about: "Deleted files, to restore" },
];

/// What is drawn for things that are not in [`APPS`].
const OTHERS: [App; 4] = [
    App { id: BROWSER, name: "Browser", icon: Icon::Globe, tile: (rgb(0x8E, 0x74, 0xF2), rgb(0x57, 0x3F, 0xC4)), about: "The web" },
    App { id: LOCK, name: "Lock", icon: Icon::Lock, tile: (rgb(0x55, 0x5C, 0x86), rgb(0x3A, 0x40, 0x66)), about: "Lock the screen" },
    App { id: PASSWORD, name: "Password", icon: Icon::KeyRound, tile: (rgb(0x55, 0x5C, 0x86), rgb(0x3A, 0x40, 0x66)), about: "Set or change the password" },
    App { id: RESTART, name: "Restart", icon: Icon::RotateCcw, tile: (rgb(0x55, 0x5C, 0x86), rgb(0x3A, 0x40, 0x66)), about: "Restart this PC" },
];

pub fn app(id: u32) -> Option<&'static App> {
    APPS.iter().chain(&OTHERS).find(|a| a.id == id)
}

pub fn name(id: u32) -> &'static str {
    app(id).map_or("?", |a| a.name)
}
