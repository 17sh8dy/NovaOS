# Nova OS — Full Kernel

The real-operating-system version of Nova OS: our own bootloader, our own
kernel, running directly on x86_64 hardware (or a virtual machine). It shares
no code with the desktop-environment app in the parent folder; that app is
untouched and keeps running on top of Windows.

Written in Rust with **no third-party crates**, so every byte that boots is ours.

## Status

**Stage 1: bootloader — done.** NovaBoot (a UEFI application) loads the kernel,
builds its page tables, exits the firmware and jumps to it. The kernel validates
what it was handed, reports the machine over serial and draws its boot screen.

```
UEFI firmware ──> NovaBoot (BOOTX64.EFI) ──> Nova kernel (KERNEL.ELF)
                   reads \NOVA\KERNEL.ELF      higher half: 0xFFFFFFFF80000000
                   checks the ELF              reads BootInfo + memory map
                   framebuffer, ACPI RSDP      serial log on COM1
                   page tables (NX)            draws the boot screen
                   ExitBootServices, jump      halts (stage 2 picks up here)
```

**Stage 2: CPU tables + exceptions — done.** The kernel loads its own GDT, TSS and
IDT. A CPU fault now stops with a register dump on the serial log *and* a crash screen
instead of silently resetting the machine; double fault, NMI and machine check run on
their own stacks. See the fault-test builds below.

**Stage 3: physical memory manager — done.** A bitmap frame allocator hands out 4 KiB
frames from the boot memory map (including the firmware's reclaimed scratch memory) and is
checked at every boot by writing and verifying real memory.

**Stage 4: virtual memory + heap — done.** The kernel runs on its own page tables (code is
write-protected, data and heap are no-execute, the bootloader's identity map is gone), has given
back the bootloader's memory, and has a heap (`Box`, `Vec`, `String`). **PS/2 mouse** support came
with it: boot in QEMU and move the mouse; a pointer follows it and a read-out shows its position.
(Keyboard is next, with the console.)

**Stage 5: interrupts + timer — done.** The kernel reads the firmware's ACPI tables, switches
from the legacy PICs to the local APIC and IO-APIC, runs a calibrated 100 Hz timer, takes the
mouse by interrupt, and idles with `hlt` instead of spinning. The pointer read-out shows uptime.

**Stage 7: threads + SMP — done** (ahead of stage 6, the keyboard + console). Kernel threads with
guard-paged stacks, a preemptive scheduler, and all CPUs started (4 in the default QEMU setup, see
`run.ps1 -Cpus`). A crash report says which CPU and thread it happened on.

**Stage 6: keyboard + console — done.** Boot in QEMU and type: a shell (`help`) runs in a kernel
thread on a scrolling text console, with line editing and history.

**Stage 8: user space — done.** Programs run in ring 3 in their own address spaces, talk to the kernel
through system calls, and are killed (not the kernel) when they misbehave. In the shell: `progs`,
`run hello`, `run greet`, `spawn counter counter`, `run crash`, `run evil`. User programs are built by
`tools\build_user.ps1` (called by `build.ps1`) into `kernel\user_bin`, which is git-ignored.

**Stage 9: storage + files — done.** Nova finds its disks over PCI (SATA through AHCI, and **NVMe** SSDs),
has its own file system (NovaFS) with a VFS, and keeps files across reboots. `run.ps1` gives the virtual
machine two blank 64 MiB disks: a SATA disk (`build\disk.img`, disk 1) and an NVMe SSD (`build\nvme.img`,
disk 2). In the shell: `disks`, `format 1 erase` (DESTROYS that disk), `install` (copies the programs to
`/bin`), `write /docs/a.txt hi`, `cat`, `ls`, `mkdir`, `rm`, `fscheck`, `run /bin/hello`. After the next
boot the disk mounts itself. **Never run `format` on a real PC's disk unless you mean to erase it.**

**USB keyboards and mice — done (xHCI).** Nova takes the USB 3 controller over from the firmware and
drives USB keyboards and mice itself, so a machine with no PS/2 port (most laptops) still has a
keyboard and pointer. Plugging and unplugging works while Nova runs. `.\tools\run.ps1 -Usb` plugs a
virtual USB keyboard and mouse in (QEMU then sends your typing to them instead of PS/2); `usb` in the
shell lists what is attached. Not yet: USB hubs, USB sticks, and non-boot-protocol HID devices.

**Stage 10a: the Nova desktop — done.** Nova boots into its own desktop: a wallpaper, windows you can
drag, focus, minimise and close, and a taskbar with the **Nova** launcher, a button per window and a clock.
Three apps: **Terminal** (the shell, unchanged), **Files** (browse the disk with the mouse or the arrow
keys, preview text files) and **System** (CPUs, memory, disks, USB devices, network, uptime). Typing goes to
whichever window has focus.

**Stage 10b: the shell is a user program — done.** The Terminal runs `nsh`, an ordinary Nova program,
not kernel code. It runs programs and waits for them, connects them with pipes (`ls /bin | grep e | wc`),
runs jobs in the background (`hello &`), has `cd`/`pwd`, and hands system commands (`disks`, `format`,
`mem`, `ps`, `install`, ...) to the kernel. `exit` ends it and the Terminal starts a fresh one.

**Stage 11: login password — done.** Set a password (Settings, or `passwd`) and Nova starts at a lock
screen; Lock from the launcher, Ctrl+Alt+L or `lock`. Only a salted PBKDF2-SHA-256 hash is stored
(`/system/password`), checked by Nova's own SHA-256 code; wrong guesses wait longer and longer.
`tools\build.ps1 -Password` bakes the hash into a USB-stick kernel. Also: hover highlights, Alt+Tab, Restart.

**Stage 12: apps and window sizing — done.** **Calculator** (exact decimals: 0.1 + 0.2 = 0.3, history),
**Notes** (text editor: undo/redo, open/save, line numbers; Ctrl+E in Files edits a file) and **Settings**
(lock after idle, time zone, wallpaper, password). Every window can be maximised and resized, the Terminal
included. Nova keeps its own files in **`/system`** (settings, password, boot log) and yours in `/documents`.

**First-run setup, accounts and one design — done (in QEMU).** A new installation starts with "Let's get you started":
seven short pages for browser, desktop icons, look, tips and account. Skip it, or stop anywhere and carry on after a
restart. The account has a password, a recovery key shown once (only a hash is kept) and a NovaOS ID that is only a
name. Dark, light and automatic themes, six accent colours, a searching launcher, right-click menus, notifications,
quick settings, animations with a reduced-motion switch, and three performance modes. There is no web browser yet. The
disk is not encrypted: a password keeps people out of the desktop, not out of the disk.

**Networking — done, including on a real PC.** Nova has its own network stack (Ethernet, ARP, IPv4, ICMP, UDP,
a DHCP client, a DNS client and **TCP**), a plain-HTTP client and **HTTPS with TLS 1.3**, all written from scratch
(the cryptography and the certificate checking too). Drivers: virtio-net for QEMU
(`.\tools\run.ps1 -Net`; `ip`, `ping`, `dns`, `http ADDRESS` work there) and the **Realtek RTL8168/8111**, which
works on the ASUS PC over Ethernet. In the Terminal, `selftest` checks the network end to end (link, DHCP, DNS,
ping, an HTTPS fetch) and `nicreset` restarts the Realtek card. Not yet: Wi-Fi, IPv6.

**Desktop polish — done.** Rounded windows with soft shadows and gradient title bars, app icons with a rounded
selection highlight (select with a rubber band, open with a double-click), and smooth anti-aliased text
(DejaVu Sans Mono, rendered to bitmaps by `tools/make_font.py`; licence in `crates/gfx/NOTICE-FONT.txt`). The
boot log and the crash screen keep the plain 5x7 font so they work even if the desktop does not. Settings has a
**12-hour / 24-hour clock** choice (taskbar and lock screen). The Terminal **scrolls back** (mouse wheel, or
Shift+PageUp / Shift+PageDown).

**Files: history and a Recycle Bin — done.** Files has back / forward / up buttons (and Alt+Left, Alt+Right).
Delete moves a file or folder to the **Recycle Bin** (`/trash`) instead of erasing it; the Recycle Bin icon on the
desktop opens it, R or Restore puts an item back where it came from, and Empty bin deletes for good. (The shell's
`rm` still deletes for good.)

**USB, a little tougher.** A USB device that fails to answer while it is being set up is retried (with a forced
port reset) before Nova gives up on it, which rescued several ports on the ASUS. Still open: some ports on the
second controller.

**Version 0.2.0: several monitors — done in QEMU.** The icons and the taskbar stay on the main monitor; windows and the
pointer move between all of them, and Settings > Desktop & taskbar chooses the main one and their order. Nova has no
graphics driver, so it can only use monitors the PC's firmware has switched on and reports separately. The desktop now
starts with no window open: the Terminal is there, clean, when you open it.

**Version 0.2.5: Vexa, your own backgrounds, a real shell — done in QEMU.** **Vexa**, Nova's first browser, shows web pages
over HTTPS with style sheets, pictures, forms, tabs and bookmarks, on an engine written for Nova. It runs no JavaScript and
keeps no cookies, so signing in and web apps do not work. Any picture can be the background: drop it on the desktop. The
shell has variables, pipes, conditions, loops and your own commands. Files, the Recycle Bin, Settings, System and the
Terminal cannot be deleted; Notes, the Calculator and Vexa can, and come back from Settings. A second
monitor that the firmware leaves dark stays dark: that needs a graphics driver.

Next stages are in [docs/ROADMAP.md](docs/ROADMAP.md).

## Layout

| Path | What |
|---|---|
| `boot/` | **NovaBoot**, the UEFI bootloader (`x86_64-unknown-uefi`) |
| `kernel/` | **The kernel** (`x86_64-unknown-none`), plus `linker.ld` |
| `crates/bootinfo` | The boot protocol: `BootInfo`, memory map, framebuffer ([spec](docs/BOOT-PROTOCOL.md)) |
| `crates/elf` | Bounds-checked ELF64 reader |
| `crates/paging` | x86_64 4-level page-table builders (boot pool + dynamic) |
| `crates/pmm` | Bitmap physical frame allocator |
| `crates/heap` | Kernel heap allocator (free list + coalescing) |
| `crates/acpi` | ACPI table parser (RSDP, XSDT/RSDT, MADT) |
| `crates/apic` | Local APIC / IO-APIC register encodings, timer maths |
| `user/` | The user-space runtime and programs (`user/src/bin`) |
| `crates/fs` | NovaFS (on-disk file system) + fsck, RAM file system, VFS |
| `crates/nvme` | NVMe commands, queue bookkeeping, IDENTIFY parsing |
| `crates/usb` | xHCI rings/TRBs/contexts, USB descriptors, HID boot keyboard + mouse reports |
| `crates/gfx` | Off-screen canvases, rectangles, rounded shapes and shadows, the 5x7 font and the smooth font |
| `crates/desktop` | Window manager + compositor (windows, focus, drag, resize, maximise, taskbar, launcher, damage), lock screen, apps: Files, System, Calculator, Notes, Settings, Vexa |
| `crates/web` | Vexa's engine: addresses, HTML parser, CSS, page layout |
| `crates/sh` | The shell language: variables, pipes, conditions, loops |
| `crates/image` | PNG, JPEG and BMP decoders, gzip |
| `crates/auth` | SHA-256, HMAC, PBKDF2 and the stored password record |
| `crates/net` | The network stack as pure logic: Ethernet, ARP, IPv4, ICMP, UDP, TCP, DHCP, DNS, HTTP, TLS 1.3 |
| `crates/realtek` | Realtek RTL8168/8111 registers, descriptors, chip ids, PHY access |
| `crates/safety` | The safety net's timing rules (crash countdown, boot/desktop watchdogs) |
| `crates/kbd` | Keyboard scancode decoding, US layout, modifiers |
| `crates/console` | Text grid (scrolling, dirty rows) + line editor |
| `crates/ps2` | PS/2 mouse packet decoder + pointer tracking |
| `crates/x86` | Port I/O, serial (16550), MSRs, CPUID, GDT/TSS/IDT data, exception decoding |
| `tools/` | Build, run and test scripts |

## Requirements

* Rust (stable). `rust-toolchain.toml` pulls in the two bare-metal targets automatically.
* QEMU: `winget install SoftwareFreedomConservancy.QEMU` (ships the UEFI firmware we boot with).
* Python 3 (for the run and test scripts; standard library only).
* **Windows Hypervisor Platform** enabled (QEMU runs with `-accel whpx`, see below).

## Use it

```powershell
.\tools\build.ps1     # build -> build\esp  (the boot volume)
.\tools\run.ps1       # build + boot in a QEMU window; the kernel log prints here
.\tools\test.ps1      # everything: unit tests, clippy, build, ~30 headless boots
python tools\boot_test.py --memory 6G   # one headless boot; screenshot -> build\boot_test.png
```

`run.ps1 -Memory 2G` changes guest RAM; `-NoBuild` boots the existing build; `-Usb` adds a USB
keyboard + mouse.

### See a crash screen on purpose

```powershell
.\tools\build.ps1 -Fault pf      # div | ud | gp | pf | df | stack | nmi | panic
.\tools\run.ps1 -NoBuild         # boots, draws the boot screen, then faults
.\tools\build.ps1                # back to the normal kernel
```

### Why WHPX and not plain QEMU emulation

On this PC, QEMU 11.1's software CPU (TCG) crashes with `0xC0000409` as soon as
the guest CPU starts, even with no guest at all
(`qemu-system-x86_64 -display none -nodefaults`). Paused VMs and WHPX both work,
so it is a QEMU/Windows build problem, not Nova. WHPX is also much faster (a
boot takes ~1.3 s). To use TCG on another machine: `$env:NOVA_ACCEL = 'tcg'`.

## Booting a real PC (works on the ASUS, Secure Boot ON)

**Read [docs/REAL-HARDWARE.md](docs/REAL-HARDWARE.md) first**: the safe plan (Secure Boot left on via shim +
MOK, no firmware changes, no disk writes, a `-NoDisks` build, BitLocker recovery key first).
Signing: `tools/secureboot/` (make-key, make-stick and a test, for Windows and for Linux).


The contents of `build\esp` are a complete UEFI boot volume; with Secure Boot ON (the way we do it) the
stick also carries shim and a MOK-signed NovaBoot, built by `tools/secureboot/make-stick.ps1`. Nova has
booted to its desktop on the ASUS PC this way, with USB keyboard and mouse working. What a
real PC needs that QEMU tests:
an NVMe SSD (done), USB keyboard/mouse with no PS/2 port (done, tested in QEMU
with the PS/2 controller switched off), wired Ethernet (done for the Realtek RTL8168/8111). Not yet: keyboards
behind a USB hub (many desktop front panels and docks), Wi-Fi, the GPU beyond the firmware framebuffer. Nova only *reads* a disk at boot (looking for a NovaFS);
it writes to a disk only after `format N erase`.

## Rules

* **No third-party crates** in `boot/` or `kernel/`; this is meant to be ours.
* Logic that can be tested on the host lives in `crates/` with unit tests.
* Every change must keep `tools\test.ps1` green; a UI/boot change is only done
  when it has been seen booting (the boot test takes a screenshot).
