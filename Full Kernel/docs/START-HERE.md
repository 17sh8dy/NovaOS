# START HERE (for a new session with no memory)

Nova Full Kernel = a real x86_64 OS: own UEFI bootloader (**NovaBoot**) + Rust kernel, **zero third-party
crates**. Separate from the Tauri desktop-app in the repo root (`src-tauri/`, never claim kernel powers for
that one). Read `README.md`, `docs/ROADMAP.md`, `docs/BOOT-PROTOCOL.md` and `docs/REAL-HARDWARE.md` for
detail; this page is the orientation + current state.

Machine-specific details (the signing machine's address, drive letters, which PC) are NOT in git (public
repo). They are in `LOCAL-NOTES.md` next to this folder's `README.md` (git-ignored). Read it too.

## 2026-12-29 (night): version 0.2.5 (tested in QEMU; the first stick did not start on the ASUS)

* **Monitors: the ASUS's second one (LG) is still dark.** The first 0.2.5 stick asked the firmware's display driver by itself to
  connect every output, and with `\NOVA\ALLSCREENS.TXT` also stopped and restarted it. **On the ASUS (Radeon) both monitors stayed
  black and the PC restarted** before Nova came up (2026-12-29). Most likely the restart of the driver; not proven. That restart
  is gone, and NovaBoot now changes nothing by itself. With `ALLSCREENS.TXT` on the stick it asks for 6 seconds, and only the M
  key tries to connect every output; if that hangs or loses the picture the PC restarts, and the next start is a normal one.
  The `screens` command and the System window show what the firmware said: **ask the user for a photo of it** before trying more.
  Without a graphics driver of our own nothing else can light it, and it cannot happen after login.
  Boot protocol v3, so NovaBoot must be signed again.
* **Protected:** Files, Recycle Bin, Settings, System and Terminal cannot be deleted, and neither can Nova's own folders, by
  Files, the shell or programs. Notes, Calculator and Vexa can; Settings > Apps brings them back.
* **Vexa** is the first browser: `crates/web` (HTML, CSS, layout; host-tested), `crates/desktop/src/vexa.rs` (window),
  `kernel/src/vexa.rs` (fetching). Tabs, bookmarks, search (DuckDuckGo's page without scripts), forms, PNG/JPEG/BMP pictures.
  **No JavaScript, cookies, history, POST or password fields**, so no signing in and no web apps. TLS limits: see 2026-12-10.
* **Backgrounds:** drop a picture from Files on the desktop, or Settings > Personalize, or `background FILE`. Pictures get
  onto Nova through `\NOVA\Pictures` on the stick.
* **Shell:** variables, pipes, redirection, conditions, loops, aliases and your own commands (scripts in `/commands`, or
  `\NOVA\Commands` on the stick). `help` lists everything; `/docs` explains it.
* **Network:** finished TCP connections were never freed, so after eight nothing could connect until a restart. Fixed.
* **Tests:** new `tools/shell_test.py`, `tools/vexa_test.py` (`--internet` adds real sites) and
  `tools/ask_screens_test.py` (needs `build.ps1 -ScreenTest unlit|hang|gone`).

## 2026-12-29: version 0.2.0 (confirmed on the ASUS, except the second monitor)

* **Several monitors** (up to 4; `docs/ROADMAP.md`, "Several monitors"). Icons, taskbar, launcher, lock card and setup are on
  the main one only. Settings > Desktop & taskbar chooses the main monitor and the left/right order; the rows appear only
  with more than one monitor. **It needs the new NovaBoot** (boot protocol v2), signed again (next point); with the old
  signed one the kernel starts as before, on one monitor. **On the ASUS the
  second monitor stayed dark** (both hang on the same Radeon card): Nova has no graphics driver and can only use what the
  firmware has switched on. The boot screen says `Screen 2: ...` if there is a second one.
* **The Terminal is closed at the start.** The shell runs in the background; the window opens with a clear screen and only the
  prompt, also when it is reopened after being closed (unless a program is still running in it). The USB lines it used
  to show are in the `usb` command. The emulator tests open it with `open_terminal` (boot_test.py) or `Nova.terminal`.
* **Passwords:** 3 characters or more (was 8). Everything under 8 is called weak.
* **Selection box and resize outline:** only the strips that changed are redrawn, and waiting mouse movements become one
  (`MouseQueue` in `crates/ps2`). A 1500 x 900 box takes 0.05 ms per move instead of 1.5 ms (`--example bench`, on the host).
* **Signing moved to the main Windows PC** with a new key in its TPM (`tools/secureboot/make-key.ps1`, `make-stick.ps1`,
  `qemu_test.py`; `docs/REAL-HARDWARE.md`). The Linux signing machine does not start any more, so its key is out of reach.
  0.2.0 is signed and passes the shim test in QEMU, and enrolling the new key through MokManager was rehearsed there. Confirmed on
  the ASUS: the new key is enrolled and the stick starts with Secure Boot on.
* **Tests:** new `python tools/monitors_test.py` (two graphics cards in QEMU, about 25 s).

## 2026-12-28: first-run setup, accounts, one design for everything

All emulator tests pass. The user tried the `-NoDisks -Safe 30` stick on the ASUS on 2026-12-29: "everything went great".

* **First-run setup** (`crates/desktop/src/setup.rs`, `kernel/src/desktop.rs`): seven pages over the desktop on a new
  installation. The page and "done" live in `/system/setup`, every choice goes straight into `/system/settings`, so a
  power cut loses nothing. "Set up later" (or Esc) leaves a notification; Settings > About and the `setup` command
  open it again. **On a RAM root (`-NoDisks`) it comes up at every start**: build a stick with `-SkipSetup` to avoid that.
* **Accounts** (`crates/auth/src/account.rs`, `kernel/src/auth.rs`, `kernel/src/entropy.rs`): password, 24-character
  recovery key (only its salted hash is kept), NovaOS ID (a random UUID; it opens nothing). Details and limits in
  `docs/ROADMAP.md`, "Accounts and first-run setup". Shell: `account`, `setup`, `passwd`, `lock`.
* **Guarded files:** `/system/password`, `/system/recovery`, `/system/account` (and their `~` copies) are refused to the
  shell, programs and Files (`Vfs::guard`). This is not a permission system and the disk is not encrypted.
* **Look:** `crates/desktop/src/theme.rs` (dark/light/auto, six accents), `ui.rs` (shared widgets), `motion.rs`
  (animations), `overlay.rs` (launcher with search, right-click menus, notifications, quick settings). Text is Inter,
  icons are Lucide, both drawn ahead of time by `tools/make_ui_art.py` into `crates/gfx/*.bin`; licences in
  `crates/gfx/NOTICE-FONT.txt`. The Terminal, Notes and previews keep the fixed-width font.
* **Click once to open** (Settings > Desktop & taskbar, also under Accessibility and in setup; `one_click` in
  `/system/settings`, off by default): one click opens desktop icons and folders in Files. The second half of a
  habitual double-click is ignored; title bars still take a double-click to maximise.
* **Scheduler self-test:** it could stop the boot with "dead threads' stacks are not being reused" when the PC was busy,
  because it assumed two waves of threads overlap equally. It now limits both waves together (without reuse: 128 stacks,
  limit 64 plus a few). No scheduling code changed.
* **Performance modes** (Settings > Performance): Balanced (default), Performance (no animations, shadows or blur),
  Quality (wider shadows, more frames). Measure with `cargo run --release -p nova-desktop --example bench -- performance`;
  draw every screen to files with `--example shots -- DIR`.
* **Other browsers** than Vexa (0.2.5): found when a file `/system/browsers/NAME` holds the path of a program that exists.
* **Tests:** `python tools/first_run_test.py` (five boots of one disk, about 80 s). The other emulator tests put setup
  off with Esc first. Set `NOVA_BUILD` to a folder with its own copy of `esp` to run several at the same time.

## 2026-12-16: the network works on the ASUS (Realtek), https confirmed on real hardware

* `selftest` on the ASUS: router ping, DNS, ping 1.1.1.1, `http://example.com` and `https://example.com` (TLS 1.3 with
  the certificate checked against the built-in roots) all passed, 5 of 5. Same again after `nicreset` + `dhcp`.
* The fix that worked: the Realtek card is **reset and started again with empty rings just before DHCP** (`net.rs`,
  `Rtl8168::reinit`). Before that the card received only 16 frames (one lap of the ring) at boot, mostly with empty
  data, and then stalled. Also kept from the diagnosis runs: card memory below 4 GiB, PCIe Relaxed Ordering off next
  to No Snoop, the 64-bit C+ bit off, the receive descriptor's second word cleared when it is handed back, a re-read
  of frames that look empty (counters in `ip`). **The exact root cause is not proven**; the restart is what changed
  the result. `ip` shows the ring state and zero-frame counters if it ever comes back.
* New shell commands: `selftest` (each network step with PASS/FAIL), `nicreset` (restart the card; then `dhcp`).
* Terminal scrollback: mouse wheel over the Terminal, Shift+PageUp/PageDown (2000 rows, new output snaps back).
* USB: a device that fails its first descriptor/address request is retried up to 3 times with a port reset. On the
  ASUS port 14 (a Razer mouse) now works on attempt 2. Still failing: the second controller's port 2 ("the controller
  did not answer a command" after two retries) and its port 8 ("could not read the configuration").
* Dell `qemu-test.sh` (Secure Boot in QEMU) passed 4 of 4 with this kernel. Not yet done: scrollback in the README.

## 2026-12-10 (later): https (TLS 1.3 and certificate checking)

* `crates/crypto` (SHA-2, HKDF, X25519, ChaCha20-Poly1305, RSA and ECDSA verification), `crates/tls` (TLS 1.3 client,
  X.509 chain and host-name checks, Mozilla's roots in `roots.bin`, rebuilt by `tools/make_roots.py`). Shell: `https ADDRESS`.
* Tested: published vectors; `python tools/test_tls.py` (OpenSSL servers: good certificates connect, expired, wrong
  name, untrusted, self-signed etc. are refused); `cargo run -p nova-tls --example get -- HOST` against real sites;
  in QEMU `https example.com` and `https github.com`. **Written by one author and reviewed by nobody else.**
* Limits: TLS 1.3 only, only ChaCha20-Poly1305 with X25519 (a server without them is refused), **no revocation
  checking**, the certificate dates use the PC's clock (local time on a Windows PC), needs RDRAND, answers up to 2 MiB.
* A QEMU test can add its own authority with `NOVA_TEST_ROOT` (build.ps1 clears it for `-NoDisks` / `-Safe`).

## 2026-12-10: TCP and a plain-HTTP client (QEMU only)

* `crates/net/src/tcp.rs` (client connections: handshake, close, retransmission, windows, out-of-order data) and
  `http.rs` (GET; Content-Length, chunked or until close; 1 MiB cap). New shell command: `http ADDRESS`, which prints
  the status, size, SHA-256 and the first 20 lines. `boot_test.py --net` now fetches from a server it runs on the host.
* `https` came later the same day (above); confirmed on the ASUS on 2026-12-16 (top of this page).
* QEMU's user network on this PC does not answer a connection to a closed port, so `http` times out there (15 s).
* The user's plan for updates is GitHub Releases; **not to be built yet**.

## 2026-11-24 (later): first Realtek run on the ASUS, and the fix attempt

* **First run (commit 31d24a1):** RTL8168H/8111H found (06:00.0, MAC f0:2f:74:..), **link up 1000 Mb/s full duplex**,
  0 receive errors, 8 frames received, but **no DHCP lease** (so ping/dns had nothing to use). Sending was the suspect.
* **Fix attempt (next stick):** TxConfig gets the automatic-FIFO bit (Linux sets it on RTL8168E-VL and newer), and on
  RTL8168G+ the receive gate is opened, the FIFO thresholds set and the packet filter reset (what Linux's `r8169`
  does). `ip` now also shows `card: N frames queued, M sent by the card ...`, the card's status bits (TOK = it sent
  something, TER = a send error), and the last 4 frames in and out. A photo of `ip` tells where it stops.
* **Second run (commit 811eba8):** 23 queued / 23 sent by the card (TOK), 16 received (ROK), 0 errors, but every
  received frame read as **all zeros** (`type 0x0000`) and still no DHCP lease. Diagnosis: the card's DMA uses PCIe
  "No Snoop" (bypasses the CPU caches), so the CPU read stale zeros and the card likely sent stale bytes. Fix (next
  stick): `pci::disable_no_snoop` clears Device Control bit 11 (runtime only), and the driver CLFLUSHes buffers and
  descriptors around every transfer. Also seen that boot: `usb: port 14: Evaluate Context failed` (the Razer mouse;
  worked on earlier boots): intermittent, not investigated yet.

## 2026-12-16: modern look, smooth font, Recycle Bin (QEMU + ASUS for the look)

* Rounded windows/shadows/gradient title bars, rounded icon highlight, 12/24-hour Clock row in Settings
  (`clock = 24h|12h` in `/system/settings`), anti-aliased DejaVu Sans Mono for the desktop and Terminal
  (`crates/gfx/smooth_font.bin`, made by `tools/make_font.py`, licence in `crates/gfx/NOTICE-FONT.txt`;
  the boot log and crash screen keep the old 5x7 font). Seen working on the ASUS.
* Files: `<` `>` `Up` buttons plus Alt+Left/Alt+Right (visit history), Delete moves to the **Recycle Bin**
  (`/trash`, `crates/fs/src/trash.rs`, index file `.index` remembers where items came from), R / Restore puts them back,
  Empty bin deletes for good. The Recycle Bin desktop icon opens Files on `/trash`. The shell's `rm` still deletes
  for good. The CPU count left the taskbar (it is in the System window).
* Not yet tried on the ASUS: the Files buttons and the Recycle Bin.

## 2026-11-24: Realtek RTL8168/8111 driver (written, NOT yet tried on the ASUS)

* `crates/realtek` + `kernel/src/rtl8168.rs` (see `docs/ROADMAP.md`, "Realtek RTL8168/8111 driver"). QEMU cannot
  emulate the chip, so the only real test is the ASUS: needs an Ethernet cable plugged into the board's port. Look
  for the `rtl8168:` and `net:` lines in the boot log, then `ip` and `ping 1.1.1.1` / `dns example.com` in the Terminal.
* Wallpaper subtitle now says Stage 14.

## 2026-11-18 (later): networking started + desktop icons/marquee (QEMU only)

* **Networking:** `crates/net` (pure stack: ARP, IPv4, ICMP, UDP, DHCP, DNS), virtio-net driver, shell commands
  `ip`, `ping`, `dns`, `dhcp`. Works in QEMU (`tools\run.ps1 -Net`, `boot_test.py --net`). **The ASUS has a Realtek
  card**: its driver came later (2026-11-24, above). Next: TCP, HTTP, Vexa.
* **Desktop icons + marquee selection + double-click** (see `docs/ROADMAP.md`, "Desktop icons and marquee selection").
  The Terminal now opens right of the icon column (x = 160u).
* Committed and pushed (full-kernel).

## 2026-11-18: USB mouse fix: CONFIRMED WORKING ON THE ASUS

* Photo of the diagnostic stick: both xHCI controllers start, the keyboard (Apex) works, the Razer Viper V3 Pro
  mouse did not move the pointer. Its HID report descriptor showed why: buttons, **2 vendor bytes**, wheel,
  then **16-bit X and Y**: not the 3-byte boot layout Nova assumed. Fix: `crates/usb/src/report.rs` parses the
  mouse's report descriptor (host-tested with the Razer's real bytes) and `kernel/src/xhci.rs` decodes with it
  (report protocol when the layout is understood, boot layout as fallback). The `usb` shell command shows
  per-endpoint counters and the last raw report. **Confirmed by the user on the ASUS (Secure Boot ON):
  keyboard and mouse both work, and Terminal, Settings, Notes and Calculator were all used.** Also fixed: the scheduler stack-reuse self-test flaked on
  many-CPU machines (a dead thread's stack returns to the pool a moment after `join` returns).
* Still open: `port 2: could not read the device descriptor` on the second xHCI (0b:00.3); USB hubs.

## 2026-11-17 (later): stage 12, apps + window sizing (QEMU only)

* Stages 11 (`8168f86`) and 12 (`c8406c7`) are committed and **pushed** to `full-kernel`. Stage 12: Calculator, Notes, Settings, maximise/resize,
  idle auto-lock, `/system` folder. Details: `docs/ROADMAP.md` "Stage 12 notes". The roadmap now has the
  plan for **Vexa on Nova** (needs networking first; Vexa itself is Chromium and can't run here).
* **USB on the ASUS is still not fixed:** the diagnostic build that shows the `xhci:`/`usb:` lines in the
  Terminal is on the stick. The user boots it and photographs the Terminal; fix `kernel/src/xhci.rs` from that.

## 2026-11-17: stage 11, login password + desktop polish (QEMU only)

* New: a password lock screen (at boot when a password is set, launcher Lock, Ctrl+Alt+L, `lock`, `passwd`),
  `crates/auth` (SHA-256/PBKDF2), hover highlights, Alt+Tab, launcher Restart. Details: `docs/ROADMAP.md`
  "Stage 11 notes". No password set = the desktop opens as before (all older tests unchanged).
* **For a locked USB stick:** `tools\build.ps1 -NoDisks -Safe 30 -Password` (asks for the password; only a
  salted hash goes into KERNEL.ELF). **But the USB keyboard does not work on the ASUS yet** (below): a locked
  stick there could not be unlocked. Fix USB input first, or only use `-Password` with a PS/2 keyboard.
* Seen once in QEMU: `scheduler self-test FAILED: dead threads' stacks are not being reused` (panic at boot);
  the rerun passed. Pre-existing and intermittent, not investigated yet.

## Where we left off (2026-11-16, later): FIRST REAL BOOT WORKED

* **Nova booted on the ASUS PC with Secure Boot ON (shim + MOK, pefix.py fix worked).** The desktop loads, but
  the keyboard and mouse do nothing. Next: find out what the on-screen boot log says about `xhci:` / `usb:`
  lines (controller started? ports? "hubs not supported"? "not a keyboard or mouse"?), then fix the USB path
  in `kernel/src/xhci.rs`. Ask the user for a photo of the log/`usb` shell output.
* Photo taken: desktop + `nsh` prompt, "32 CPU(s)", pointer parked at its start position (no mouse report ever
  arrived). The xhci/usb log lines were not visible: `shell::terminal()` cleared the console. Fixed: it now
  replays the `xhci*`/`usb*` log lines above the greeting (diagnostic; built `-NoDisks -Safe 30`, builds OK, not
  yet tried in QEMU or on the stick). Devices: Razer Viper V3 Pro (cable; dongle mode also possible) and a
  SteelSeries Apex Pro TKL Wireless, both composite HID with no hub, both in rear ports.
* **Next:** the new build is signed and on stick E: (5 files hash-verified, qemu-test.sh 4/4 pass). User boots it,
  and photographs the Terminal window as soon as it appears (lists the xhci/usb lines).

## Earlier today (2026-11-16)

* **First real boot (ASUS and the Dell, same result): shim showed "Verification failed: (0x3) Unsupported"
  before MokManager.** Cause, reproduced in QEMU on the Dell (`tools/secureboot/qemu-test.sh`, serial log says
  "Section 2 is inside image headers. Malformed section header."): NovaBoot's `.data` had flags
  "initialised data" but no bytes in the file; shim's strict PE loader refuses that (firmware loaders accept it).
  Fix: `tools/pefix.py` marks such a section BSS; `build.ps1`/`build.sh` run it after copying BOOTX64.EFI
  (before signing). With the fix, qemu-test.sh passes all 4 checks (Nova reaches READY with Secure Boot ON).
* The stick (drive E:) was rewritten with the fixed NovaBoot (only `EFI\BOOT\grubx64.efi` changed; all 5 files
  hash-verified against the Dell-built `build/secureboot-esp`). **Next: the user retries F8 -> stick ->
  MokManager enrolment on the ASUS PC and reports what each screen shows.** (Since committed and pushed.)
* Note: qemu-test.sh checks 1 and 3 used to pass spuriously (the old error also contained "Verification
  failed"); they now fail with Security Violation, as intended. Dell now has qemu/ovmf/virt-firmware installed.
* If Windows asked for the BitLocker recovery key after the MOK enrolment, that contradicts the PCR 7
  reasoning in `docs/REAL-HARDWARE.md`: record it there. The recovery screen has no time limit.
* Update this section after each real-hardware attempt (what happened, what to try next).

## State (2026-11-17)

* Stages 1-12 done (boot, CPU tables, memory, interrupts/SMP, user space, AHCI/NVMe, NovaFS, xHCI USB,
  desktop + user-space shell `nsh`, login password, Calculator/Notes/Settings, window resizing, `/system`).
  Everything is tested in QEMU by `tools\test.ps1` (about 25 minutes).
* **Safety net** (`tools\build.ps1 -Safe 30`, `crates/safety`, `kernel/src/safety.rs`): a crash, a boot that
  never prints READY, or a frozen desktop shows the crash screen with a countdown, then resets the PC. A
  PS/2 key press stops the countdown. Off by default. Details in `docs/REAL-HARDWARE.md`.
* **Real hardware:** Nova boots on the ASUS PC with Secure Boot ON (shim + MOK) to its desktop, and USB
  keyboard and mouse work there (confirmed 2026-11-18). The locked-stick warning (`-Password`) no longer applies.

## Build and test (Windows, PowerShell)

* `tools\build.ps1` builds into `build\esp`. Switches: `-NoDisks` (SATA/NVMe drivers never start; use for
  real hardware), `-Safe 30` or `-Safe '30,90,45'` (QUOTE it: unquoted `3,8,6` becomes an array), `-Fault KIND`
  (deliberate fault for tests), `-X2Apic`, `-ApPage 70`, `-SkipSetup` (no first-run setup by itself).
* `tools\run.ps1` runs it in a QEMU window. `tools\test.ps1` = the whole suite (about 25 minutes).
* **Always finish by running `tools\build.ps1` with no switches** so `build\esp` is a normal kernel again.
* QEMU: use WHPX (`tools/qemu.py` already does). TCG crashes on this PC. If the user has a QEMU window
  open, do NOT kill it (it locks `build\esp`); ask them to close it.

## First real boot (what is planned)

1. Build `tools\build.ps1 -NoDisks -Safe 30` (add `-SkipSetup` unless first-run setup is what you want to see).
2. `tools\secureboot\make-stick.ps1` signs NovaBoot with the key in this PC's TPM and fills `build\secureboot-esp`; then
   `python tools\secureboot\qemu_test.py`. Only needed when NovaBoot changed; otherwise copy just `NOVA\KERNEL.ELF`.
3. Copy `build\secureboot-esp` to a FAT USB stick (copy, don't format an unknown stick without asking).
4. Boot it from the firmware's one-time boot menu (F8 on ASUS). First time: shim opens MokManager ->
   Enroll key from disk -> `nova-mok.der` -> Continue -> Yes -> Reboot. Then boot the stick again.
5. Keyboard and mouse must be in rear motherboard USB ports (no USB hub support yet).

## Rules (the user's, and hard-won)

* **Secure Boot stays ON on the main PC.** Never suggest turning it off or changing firmware settings.
  The main PC's C: drive is BitLocker-encrypted (TPM, PCR 7+11). The recovery key exists as a printout the
  user verified against the live key. Never ask for or print the 48 digits.
* Nova never writes to a disk unless the user types `format N erase`; real-hardware builds use `-NoDisks`.
  NovaBoot never writes firmware variables or boot entries. (Shim's MOK enrolment does write shim's own
  MokList variable; tell the user.)
* Confirm before: writing/formatting any USB drive (look at it first), pushing, deploying.
* Push only branch `full-kernel` (kernel commits). Never merge it into `main` or push `main`.
* The main PC has an unresolved CPU Machine Check reset problem (see the user's memory notes); a sudden
  reset during a test may be that, not Nova.

## Traps

* Bash/Python heredocs mangle backslashes in Windows paths (`\b` becomes a backspace). Write patch
  scripts to a file with the Write tool, or use the Edit tool.
* `tools/boot_test.py --expect` used to pass spuriously when the kernel reached READY first; fixed
  2026-11-15. QEMU runs with `-no-reboot`, so a guest reset makes QEMU exit (`--expect-exit` checks it).
* A boot occasionally takes ~65 s before READY in QEMU (host hiccup, not investigated).
* Files named `con.rs`, `aux`, `nul`, `prn`, `com1` can't be added by Git for Windows.
* Git warns about LF/CRLF; scripted edits should keep each file's existing line endings.

## Next ideas

Fix the remaining USB ports (second controller, port 2 and 8); Vexa: JavaScript, cookies, more ciphers (roadmap); Notes selection + clipboard;
USB hubs; USB storage; MSI; window resize; signals/redirection; FADT-based reset
(the safety net uses port 0xCF9, then the keyboard controller, then a triple fault; only QEMU-tested).
