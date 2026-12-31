"""Headless boot test: boots Nova in QEMU and checks it reaches the kernel.

  python tools/boot_test.py            # after tools/build.ps1

Passes when the serial log shows the bootloader handing off and the kernel
printing its ready marker. Also saves a screenshot of the framebuffer to
build/boot_test.png and the full serial log to build/serial.log.
"""

import hashlib
import http.server
import json
import pathlib
import re
import socket
import ssl
import struct
import subprocess
import sys
import threading
import time
import zlib

sys.path.insert(0, str(__import__("pathlib").Path(__file__).resolve().parent))
import qemu as q  # noqa: E402

TIMEOUT_S = 120
MUST_SEE = [
    "NovaBoot",                       # bootloader started (firmware console)
    "Exiting UEFI boot services",     # bootloader got to the handoff
    "NovaBoot: firmware exited",      # ExitBootServices succeeded
    "Nova kernel",                    # kernel's first line
    "Secure Boot: ",                  # NovaBoot read the Secure Boot state (read-only)
    "memory map:",                    # kernel read the BootInfo
    "breakpoint self-test passed",    # stage 2: own IDT works
    "sched: self-test passed",        # stage 7: threads, preemption, SMP
    "timer: tick test passed",        # stage 5: APIC timer + interrupts work
    "pmm: self-test passed",          # stage 3: frame allocator works on real memory
    "NOVA KERNEL READY",              # kernel finished
]
FAILURES = ["NOVA KERNEL PANIC", "NovaBoot panic", "cannot start Nova"]
ANSI = re.compile(r"\x1b\[[0-9;?]*[A-Za-z]")


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def read_log(path) -> str:
    try:
        raw = path.read_bytes().decode("utf-8", "replace")
    except FileNotFoundError:
        return ""
    return ANSI.sub("", raw).replace("\r", "")


class Qmp:
    def __init__(self, port: int, proc: subprocess.Popen):
        deadline = time.time() + 15
        while True:
            try:
                self.sock = socket.create_connection(("127.0.0.1", port), timeout=10)
                break
            except OSError:
                if proc.poll() is not None:
                    raise SystemExit(f"FAIL: QEMU exited during startup (code {proc.returncode:#x})")
                if time.time() > deadline:
                    raise
                time.sleep(0.2)
        self.file = self.sock.makefile("rwb")
        self._read()  # greeting
        self.cmd("qmp_capabilities")

    def _read(self):
        while True:
            msg = json.loads(self.file.readline())
            if "event" not in msg:
                return msg

    def cmd(self, name, **args):
        self.file.write(json.dumps({"execute": name, "arguments": args}).encode() + b"\n")
        self.file.flush()
        reply = self._read()
        if "error" in reply:
            raise RuntimeError(f"QMP {name}: {reply['error']}")
        return reply.get("return")


def ppm_to_png(ppm: bytes) -> bytes:
    """Converts a binary PPM (P6) screendump to PNG with only the stdlib."""
    parts = []
    i = 0
    while len(parts) < 4:
        while ppm[i:i + 1].isspace():
            i += 1
        if ppm[i:i + 1] == b"#":
            while ppm[i:i + 1] != b"\n":
                i += 1
            continue
        j = i
        while not ppm[j:j + 1].isspace():
            j += 1
        parts.append(ppm[i:j])
        i = j
    i += 1
    if parts[0] != b"P6":
        raise ValueError("not a P6 PPM")
    w, h = int(parts[1]), int(parts[2])
    pixels = ppm[i:i + w * h * 3]
    rows = b"".join(b"\x00" + pixels[y * w * 3:(y + 1) * w * 3] for y in range(h))

    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))

    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
            + chunk(b"IDAT", zlib.compress(rows, 6)) + chunk(b"IEND", b""))


def skip_setup(qmp, serial) -> str | None:
    """First-run setup covers the desktop of a new installation: put it off with Esc, as a person can.
    (tools/first_run_test.py goes through it properly.) Does nothing if it is not there."""
    end = time.time() + 30
    while "desktop: ready" not in read_log(serial):
        if time.time() > end:
            return "the desktop never said it was ready"
        time.sleep(0.1)
    if "setup: shown" not in read_log(serial):
        return None
    press(qmp, "esc")
    end = time.time() + 10
    while time.time() < end:
        if "setup: put off" in read_log(serial):
            time.sleep(0.6)  # the desktop fades in
            return None
        time.sleep(0.1)
    return "Esc did not put first-run setup off"


def open_terminal(qmp, serial) -> str | None:
    """The desktop starts with no window open: opens the Terminal from the launcher, by keyboard."""
    if re.search(r"wm: Terminal open", read_log(serial)):
        return "the Terminal was already open"

    def wait_for(text):
        end = time.time() + 15
        while time.time() < end:
            if text in read_log(serial):
                return True
            time.sleep(0.1)
        return False

    if not wait_for("shell: ready"):
        return "the shell never started"
    press(qmp, "meta_l")
    if not wait_for("desktop: menu opened"):
        return "the Windows key did not open the launcher"
    type_text(qmp, "term\n")
    if not wait_for("wm: Terminal opened"):
        return "the launcher did not open the Terminal"
    time.sleep(0.4)
    return None


def mouse_test(qmp, serial, start=(640, 400), move=(100, 50)) -> str | None:
    """Drives the guest's PS/2 mouse through QEMU's input layer and checks the
    kernel saw it. Returns None on success or a description of what failed."""

    def wait_for(text, seconds=10):
        end = time.time() + seconds
        while time.time() < end:
            if text in read_log(serial):
                return True
            time.sleep(0.1)
        return False

    x, y = start[0] + move[0], start[1] + move[1]
    qmp.cmd("input-send-event", events=[
        {"type": "rel", "data": {"axis": "x", "value": move[0]}},
        {"type": "rel", "data": {"axis": "y", "value": move[1]}},
    ])
    want = f"mouse: first movement, pointer at ({x}, {y})"
    if not wait_for(want):
        return f"expected {want!r} after moving the mouse"
    for btn in ("left", "right"):
        for down in (True, False):
            qmp.cmd("input-send-event", events=[{"type": "btn", "data": {"down": down, "button": btn}}])
            want = f"mouse: {btn} button {'down' if down else 'up'} at ({x}, {y})"
            if not wait_for(want):
                return f"expected {want!r}"

    # The mouse above arrived by interrupt (the kernel does not poll), and the
    # CPU must be sleeping between interrupts: about one wake-up per 10 ms tick.
    if not wait_for("idle: up", 15):
        return "the kernel never reported its idle statistics"
    m = re.search(r"idle: up (\d+) s, (\d+) wakeups from hlt, (\d+) stray \+ (\d+) spurious", read_log(serial))
    secs, wakeups, stray = int(m.group(1)), int(m.group(2)), int(m.group(3))
    if not (secs * 60 <= wakeups <= secs * 160):
        return f"idle loop woke {wakeups} times in {secs} s (expected ~{secs * 100}): the CPU is not sleeping properly"
    if stray:
        return f"{stray} stray interrupts"
    print(f"Idle: {wakeups} hlt wake-ups in {secs} s (about one per timer tick), no stray interrupts")
    return None


QCODES = {" ": "spc", "\n": "ret", "-": "minus", ".": "dot", "/": "slash", "=": "equal", "\b": "backspace",
          "'": "apostrophe", ";": "semicolon", ",": "comma", "[": "bracket_left", "]": "bracket_right", "\\": "backslash"}


def press(qmp, qcode, shift=False):
    """One key press + release through QEMU's input layer (the guest sees real PS/2 scancodes)."""
    events = []
    if shift:
        events.append({"type": "key", "data": {"down": True, "key": {"type": "qcode", "data": "shift"}}})
    events.append({"type": "key", "data": {"down": True, "key": {"type": "qcode", "data": qcode}}})
    events.append({"type": "key", "data": {"down": False, "key": {"type": "qcode", "data": qcode}}})
    if shift:
        events.append({"type": "key", "data": {"down": False, "key": {"type": "qcode", "data": "shift"}}})
    qmp.cmd("input-send-event", events=events)
    time.sleep(0.04)


SHIFTED = {"|": "backslash", "&": "7", "_": "minus", "!": "1", ":": "semicolon", "*": "8", "+": "equal", "~": "grave_accent",
           '"': "apostrophe", "@": "2", "#": "3", "$": "4", "%": "5", "^": "6", "(": "9", ")": "0", "{": "bracket_left", "}": "bracket_right",
           "<": "comma", ">": "dot", "?": "slash"}


def type_text(qmp, text):
    for ch in text:
        if ch in QCODES:
            press(qmp, QCODES[ch])
        elif ch in SHIFTED:
            press(qmp, SHIFTED[ch], shift=True)
        elif ch.isupper():
            press(qmp, ch.lower(), shift=True)
        else:
            press(qmp, ch)


def shell_test(qmp, serial, cpus) -> str | None:
    """Types into the guest's shell through the emulated keyboard and checks
    what the console printed (every console line is mirrored to the serial log)."""

    def wait_for(pattern, seconds=10):
        end = time.time() + seconds
        while time.time() < end:
            m = re.search(pattern, read_log(serial))
            if m:
                return m
            time.sleep(0.1)
        return None

    if not wait_for(r"shell: ready"):
        return "the shell never started"
    steps = [
        ("echo Hello Nova\n", r"con: Hello Nova"),
        ("echoo\b x\n", r"con: x\n"),                      # backspace edits the line
        ("uptime\n", r"con: up \d+\.\d\d s"),
        ("mem\n", r"con: heap: +\d+ KiB mapped"),
        ("cpus\n", rf"con: {cpus} CPU\(s\) online"),
        ("sleep 100\n", r"con: slept 100 ms"),
        ("nope\n", r"con: unknown command 'nope'"),
    ]
    for keys, expect in steps:
        type_text(qmp, keys)
        if not wait_for(expect):
            return f"after typing {keys!r} expected {expect!r}"
    # History: Up recalls the last command, Enter runs it again.
    before = len(re.findall(r"unknown command 'nope'", read_log(serial)))
    press(qmp, "up")
    press(qmp, "ret")
    end = time.time() + 10
    while time.time() < end and len(re.findall(r"unknown command 'nope'", read_log(serial))) == before:
        time.sleep(0.1)
    if len(re.findall(r"unknown command 'nope'", read_log(serial))) == before:
        return "Up + Enter did not re-run the previous command (history)"
    # Ctrl+C abandons a line.
    type_text(qmp, "abandoned")
    qmp.cmd("input-send-event", events=[
        {"type": "key", "data": {"down": True, "key": {"type": "qcode", "data": "ctrl"}}},
        {"type": "key", "data": {"down": True, "key": {"type": "qcode", "data": "c"}}},
        {"type": "key", "data": {"down": False, "key": {"type": "qcode", "data": "c"}}},
        {"type": "key", "data": {"down": False, "key": {"type": "qcode", "data": "ctrl"}}},
    ])
    time.sleep(0.3)
    type_text(qmp, "echo after cancel\n")
    if not wait_for(r"con: after cancel"):
        return "the shell did not recover after Ctrl+C"
    if "abandoned" in "".join(re.findall(r"con: (?:nova> )?.*", read_log(serial))).replace("^C", ""):
        return "a cancelled line was still run"
    return None


def user_test(qmp, serial) -> str | None:
    """Runs user-space programs from the shell: ring 3, system calls, the
    keyboard from user space, isolation, killing misbehaving processes, and a
    check that finished processes give all their memory back."""

    def wait_for(pattern, seconds=15):
        end = time.time() + seconds
        while time.time() < end:
            m = re.search(pattern, read_log(serial))
            if m:
                return m
            time.sleep(0.1)
        return None

    def run(command, expect, seconds=15):
        type_text(qmp, command + "\n")
        if not wait_for(expect, seconds):
            return f"after {command!r} expected {expect!r}"
        return None

    def free_frames():
        type_text(qmp, "mem\n")
        end = time.time() + 10
        while time.time() < end:
            ms = re.findall(r"\((\d+) frames free\)", read_log(serial))
            if ms and wait_for(r"con: heap:", 1):
                return int(ms[-1])
            time.sleep(0.1)
        return None

    if not wait_for(r"shell: ready"):
        return "the shell never started"
    before = free_frames()

    for command, expect in [
        ("progs", r"con:   hello +\d+ bytes"),
        ("run hello", r"con: Hello from user space! I am process \d+\."),
    ]:
        if (err := run(command, expect)):
            return err
    if not wait_for(r"\[process \d+ \(hello\) exited with code 0\]"):
        return "hello did not report a clean exit"

    # The keyboard, from user space.
    type_text(qmp, "run greet\n")
    if not wait_for(r"con: What is your name\?"):
        return "greet never asked for a name"
    type_text(qmp, "Nova\n")
    if not wait_for(r"con: Hello, Nova!"):
        return "greet did not read the typed name (read system call)"
    if not wait_for(r"\[process \d+ \(greet\) exited with code 0\]"):
        return "greet did not exit cleanly"

    # A crashing program is killed; the kernel and shell carry on.
    if (err := run("run crash", r"killed: #PF page fault at 0x[0-9a-f]+, address 0x0\]")):
        return err
    if (err := run("echo still alive", r"con: still alive")):
        return err

    # Hostile system calls are refused; a privileged instruction kills it.
    type_text(qmp, "run evil\n")
    for expect in [r"write from a kernel address returned -14", r"wrapping range returned -14",
                   r"unmapped address returned -14", r"unknown system call returned -38",
                   r"\(evil\) killed: #GP"]:
        if not wait_for(expect):
            return f"evil: expected {expect!r}"

    # Isolation + preemption: several memtests and counters at once.
    type_text(qmp, "spawn memtest memtest memtest counter counter\n")
    end = time.time() + 30
    while time.time() < end and len(re.findall(r"memtest ok", read_log(serial))) < 3:
        time.sleep(0.2)
    if len(re.findall(r"memtest ok", read_log(serial))) < 3:
        return "the three memtests did not all pass (private memory broken?)"
    if "overwritten by someone else" in read_log(serial):
        return "a process saw another process's memory"
    if not wait_for(r"counter 10[\s\S]*counter 10"):
        return "the two counters did not both finish"
    pids = re.findall(r"con: \[(\d+)\] counter (\d+)", read_log(serial))
    first_done = next((i for i, (p, n) in enumerate(pids) if n == "10"), None)
    if first_done is None or len({p for p, _ in pids[:first_done]}) < 2:
        return "the two counters did not interleave (no multitasking between processes)"
    time.sleep(1.0)  # give them time to be reaped, then ask
    before = len(re.findall(r"con: nova> ps\n", read_log(serial)))
    type_text(qmp, "ps\n")
    if not wait_for(r"con:   pid \d+ +nsh"):
        return "ps did not list the shell (nsh is a user process)"
    time.sleep(0.5)
    after_ps = read_log(serial).split("con: nova> ps\n")[before + 1] if before + 1 < len(read_log(serial).split("con: nova> ps\n")) else ""
    listed = re.findall(r"con:   pid \d+ +(\S+)", after_ps.split("con: nova>")[0])
    if listed != ["nsh"]:
        return f"after they all finished, ps should list only the shell, got {listed}"

    # Memory: ten more processes must not leak frames.
    mid = free_frames()
    for _ in range(10):
        type_text(qmp, "run hello\n")
        time.sleep(0.25)
    time.sleep(1.0)
    after = free_frames()
    if before is None or mid is None or after is None:
        return "could not read the free frame count"
    if mid - after > 40:
        return f"free frames went from {mid} to {after} over ten processes: a leak of ~{(mid - after) // 10} frames per process"
    print(f"Memory: {mid} frames free before ten more processes, {after} after (no leak)")
    return None


DISK_KINDS = {
    # kind: (log line that finds it, model + size + bus as `disks` prints it)
    "sata": (r"ahci: disk (\d+): QEMU HARDDISK \(64 MiB\)", r"QEMU HARDDISK, 64 MiB, SATA"),
    "nvme": (r"nvme: disk (\d+): QEMU NVMe Ctrl \(64 MiB\)", r"QEMU NVMe Ctrl, 64 MiB, NVMe"),
}


def disk_test(qmp, serial, phase, kind="sata") -> str | None:
    """Phase 1 formats the (blank) virtual disk, installs programs and writes files.
    Phase 2 boots again on the SAME disk and checks everything survived.
    `kind` picks the SATA or the NVMe disk."""

    def wait_for(pattern, seconds=20):
        end = time.time() + seconds
        while time.time() < end:
            m = re.search(pattern, read_log(serial))
            if m:
                return m
            time.sleep(0.1)
        return None

    def count(pattern):
        return len(re.findall(pattern, read_log(serial)))

    def run(command, expect, seconds=20):
        before = count(expect)
        type_text(qmp, command + "\n")
        end = time.time() + seconds
        while time.time() < end:
            if count(expect) > before:
                return None
            time.sleep(0.1)
        return f"after {command!r} expected {expect!r}"

    if not wait_for(r"shell: ready"):
        return "the shell never started"
    log = read_log(serial)
    found_re, listed_re = DISK_KINDS[kind]
    found = re.search(found_re, log)
    if not found:
        return f"the {kind.upper()} disk was not found at boot"
    target = found.group(1)

    if phase == 1:
        if "no NovaFS on any disk" not in log:
            return "a fresh disk should not contain a NovaFS"
        type_text(qmp, "disks\n")
        m = wait_for(rf"con: +disk ({target}): {listed_re}")
        if not m:
            return f"the 64 MiB {kind.upper()} disk was not listed as disk {target}"
        idx = m.group(1)
        steps = [
            (f"format {idx} erase", r"con: formatted disk \d+ with NovaFS"),
            ("mounts", r"con: +/ +novafs"),
            ("install", r"con: installed \d+ programs in /bin"),
            ("mkdir /docs", None),
            ("write /docs/note.txt persistent hello world", r"con: wrote \d+ bytes to /docs/note.txt"),
            ("cat /docs/note.txt", r"con: persistent hello world"),
            ("cd /docs", None),
            ("pwd", r"con: /docs"),
            ("ls", r"con: +\d+ +note.txt"),
            ("cd /", None),
            ("run /bin/hello", r"Hello from user space! I am process \d+\."),
            ("run fsdemo", r"con: fsdemo ok: wrote, read, seeked, listed and deleted \d+ bytes"),
            ("run fsbig", r"con: fsbig ok: 5 MiB written, verified byte for byte, deleted"),
            ("run cat /docs/note.txt", r"\(cat\) exited with code 0"),
            ("run ls /bin", r"con: +\d+ +hello"),
            ("fscheck", r"con: file system is clean"),
            ("rm /nonexistent", r"con: /nonexistent: no such file or directory"),
            ("sync", r"con: synced"),
        ]
    else:
        if f"vfs: mounted NovaFS from disk {target} at /" not in log:
            return f"the NovaFS on disk {target} was not mounted at boot"
        steps = [
            ("cat /docs/note.txt", r"con: persistent hello world"),
            ("ls /bin", r"con: +\d+ +hello"),
            ("run /bin/hello", r"Hello from user space! I am process \d+\."),
            ("run ls /docs", r"con: +\d+ +note.txt"),
            ("fscheck", r"con: file system is clean"),
            ("df", r"con: +/ +novafs +\d+ KiB free"),
            ("rm /docs/note.txt", None),
            ("ls /docs", None),
            ("fscheck", r"con: file system is clean"),
            ("sync", r"con: synced"),
        ]
    for command, expect in steps:
        if expect is None:
            type_text(qmp, command + "\n")
            time.sleep(0.4)
            continue
        err = run(command, expect)
        if err:
            return err
    if phase == 2 and count(r"con: +\d+ +note.txt") > 1 and "note.txt" in "".join(re.findall(r"nova> ls /docs\n(?:con: .*\n)*", read_log(serial))[-1:]):
        return "rm did not remove the file"
    return None


def usb_test(qmp, serial, typed: bool, moved: bool) -> str | None:
    """With a USB keyboard and mouse attached: they were found, the keys and
    pointer the other tests used really came through USB, and unplugging and
    plugging the keyboard back in works."""

    def wait_for(pattern, seconds=15):
        end = time.time() + seconds
        while time.time() < end:
            m = re.search(pattern, read_log(serial))
            if m:
                return m
            time.sleep(0.1)
        return None

    def count(pattern):
        return len(re.findall(pattern, read_log(serial)))

    for pattern, what in [
        (r"usb: port \d+: QEMU USB Keyboard \(0627:0001\), [^:]+: keyboard", "the USB keyboard was not set up"),
        (r"usb: port \d+: QEMU USB Mouse \(0627:0001\), [^:]+: mouse", "the USB mouse was not set up"),
        *([(r"usb: first key from QEMU USB Keyboard", "no key arrived through the USB keyboard")] if typed else []),
        *([(r"usb: first report from QEMU USB Mouse", "no movement arrived through the USB mouse")] if moved else []),
    ]:
        if not wait_for(pattern, 5):
            return what
    type_text(qmp, "usb\n")
    if not wait_for(r"con:   port \d+: QEMU USB Keyboard, .*keyboard"):
        return "the 'usb' command did not list the keyboard"

    # Unplug the keyboard, plug it back in, and type through it again.
    attached = r"usb: port \d+: QEMU USB Keyboard \("
    qmp.cmd("device_del", id="usbkbd")
    if not wait_for(r"usb: port \d+: QEMU USB Keyboard unplugged", 10):
        return "unplugging the keyboard was not noticed"
    qmp.cmd("device_add", driver="usb-kbd", bus="xhci.0", id="usbkbd")
    end = time.time() + 10
    while time.time() < end and count(attached) < 2:
        time.sleep(0.1)
    if count(attached) < 2:
        return "the keyboard was not set up again after plugging it back in"
    time.sleep(0.5)
    type_text(qmp, "echo replugged ok\n")
    if not wait_for(r"con: replugged ok"):
        return "typing did not work after plugging the keyboard back in"
    return None


def screenshot(qmp, name):
    """Saves the guest screen to build/<name>.png."""
    ppm = q.BUILD / f"{name}.ppm"
    qmp.cmd("screendump", filename=str(ppm))
    time.sleep(0.3)
    (q.BUILD / f"{name}.png").write_bytes(ppm_to_png(ppm.read_bytes()))
    ppm.unlink(missing_ok=True)


def login_test(qmp, serial, password) -> str | None:
    """A kernel built with a password (build.ps1 -TestPassword) starts locked:
    typing goes to the lock screen, never the shell; wrong passwords are refused,
    the right one unlocks; `lock`, Ctrl+Alt+L and `passwd` (change it) all work."""

    def log():
        return read_log(serial)

    def wait_for(pattern, seconds=15):
        end = time.time() + seconds
        while time.time() < end:
            m = re.search(pattern, log())
            if m:
                return m
            time.sleep(0.1)
        return None

    def count(pattern):
        return len(re.findall(pattern, log()))

    def wait_new(pattern, before, seconds=15):
        end = time.time() + seconds
        while time.time() < end:
            if count(pattern) > before:
                return True
            time.sleep(0.1)
        return False

    def attempt(text, expect):
        before = count(expect)
        type_text(qmp, text + "\n")
        return wait_new(expect, before)

    def ctrl_alt(key):
        down = lambda k: {"type": "key", "data": {"down": True, "key": {"type": "qcode", "data": k}}}
        up = lambda k: {"type": "key", "data": {"down": False, "key": {"type": "qcode", "data": k}}}
        qmp.cmd("input-send-event", events=[down("ctrl"), down("alt"), down(key), up(key), up("alt"), up("ctrl")])
        time.sleep(0.1)

    if not wait_for(r"login: a password is set \(built in"):
        return "the kernel did not find the built-in password"
    if not wait_for(r"login: locked at boot"):
        return "the desktop did not start locked"
    if not wait_for(r"shell: ready"):
        return "the shell never started"
    time.sleep(0.5)
    screenshot(qmp, "login_locked")
    # Typing goes to the lock screen: a command is just a wrong password.
    if not attempt("echo leaked", r"login: wrong password \(1 in a row\)"):
        return "a wrong password was not refused"
    if "con: leaked" in log():
        return "keys typed on the lock screen reached the shell"
    if not attempt("nope", r"login: wrong password \(2 in a row\)"):
        return "the second wrong password was not counted"
    if not attempt(password, r"login: unlocked"):
        return "the right password did not unlock"
    if (err := skip_setup(qmp, serial) or open_terminal(qmp, serial)):
        return err
    type_text(qmp, "echo after login\n")
    if not wait_for(r"con: after login"):
        return "the shell did not get keys after unlocking"
    # The `lock` command, then Ctrl+Alt+L.
    before = count(r"login: screen locked")
    type_text(qmp, "lock\n")
    if not wait_new(r"login: screen locked", before):
        return "'lock' did not lock the screen"
    if not attempt(password, r"login: unlocked"):
        return "could not unlock after 'lock'"
    before = count(r"login: screen locked")
    ctrl_alt("l")
    if not wait_new(r"login: screen locked", before):
        return "Ctrl+Alt+L did not lock the screen"
    if not attempt(password, r"login: unlocked"):
        return "could not unlock after Ctrl+Alt+L"
    # Change the password, then only the new one works.
    type_text(qmp, "passwd\n")
    if not wait_for(r"login: password card open \(change\)"):
        return "'passwd' did not open the change card"
    if not attempt("wrong", r"login: wrong password \(1 in a row\)"):
        return "the change card accepted a wrong current password"
    if not attempt(password, r"login: current password accepted"):
        return "the change card refused the current password"
    new = "Second-pw2"
    type_text(qmp, new + "\n" + new + "\n")
    if not wait_for(r"login: new password saved to /system/password"):
        return "the new password was not saved"
    before = count(r"login: card closed")
    press(qmp, "spc")
    if not wait_new(r"login: card closed", before):
        return "the card did not close after saving"
    before = count(r"login: screen locked")
    type_text(qmp, "lock\n")
    if not wait_new(r"login: screen locked", before):
        return "'lock' did not lock the screen (second time)"
    if not attempt(password, r"login: wrong password \(1 in a row\)"):
        return "the old password still worked after changing it"
    if not attempt(new, r"login: unlocked"):
        return "the new password did not unlock"
    type_text(qmp, "cat /system/password\n")
    if not wait_for(r"con: cat: /system/password: permission denied"):
        return "/system/password can be read from the shell"
    if password in log().replace("--login", "") or new in log():
        return "a password appeared in the log"
    return None


def net_test(qmp, serial, pki=None) -> str | None:
    """Networking through QEMU's user-mode network and a virtio-net card: DHCP gives
    10.0.2.15, the shell's `ip`, `ping` (the gateway answers four times), `dns`
    (any clean answer: the host may be offline), `dhcp` (asking again) and `http`
    (TCP, against a web server this test runs on the host, which the guest
    reaches at 10.0.2.2)."""

    def wait_for(pattern, seconds=20):
        end = time.time() + seconds
        while time.time() < end:
            m = re.search(pattern, read_log(serial))
            if m:
                return m
            time.sleep(0.1)
        return None

    if not wait_for(r"net: virtio-net \S+ up, MAC 52:54:00:12:34:56"):
        return "the virtio-net card was not found/initialised"
    if not wait_for(r"net: DHCP lease: 10\.0\.2\.15/24 router 10\.0\.2\.2 dns 10\.0\.2\.3", 30):
        return "DHCP did not give 10.0.2.15"
    if not wait_for(r"shell: ready"):
        return "the shell never started"
    steps = [
        ("ip\n", r"con: address 10\.0\.2\.15/24 router 10\.0\.2\.2 dns 10\.0\.2\.3", 10, "ip does not show the lease"),
        ("ping 10.0.2.2\n", r"con: 4 of 4 replies", 30, "the gateway did not answer four pings"),
        ("dns localhost\n", r"con: (localhost is \d+\.\d+\.\d+\.\d+|cannot resolve localhost: [^\n]+)", 30, "dns did not finish with an answer or a clean error"),
        ("dns 1.2.3.4\n", r"con: 1\.2\.3\.4 is 1\.2\.3\.4", 10, "a dotted address should resolve to itself"),
        ("ping 10.0.2.99\n", r"con: 10\.0\.2\.99: host unreachable", 30, "an address nobody owns should say unreachable"),
        ("dhcp\n", r"con: got 10\.0\.2\.15/24", 40, "asking DHCP again did not give the address back"),
    ]
    for keys, expect, seconds, why in steps:
        type_text(qmp, keys)
        if not wait_for(expect, seconds):
            return f"after {keys.strip()!r}: {why}"
    for line in re.findall(r"con: reply from [^\n]+", read_log(serial))[:1]:
        print("Net:", line[5:])
    # Informational: a real name through the host's resolver (fails cleanly when the host is offline).
    type_text(qmp, "dns example.com\n")
    m = wait_for(r"con: (example\.com is \d+\.\d+\.\d+\.\d+|cannot resolve example\.com: [^\n]+)", 20)
    print("Net: dns example.com ->", m.group(1) if m else "(no answer)")
    # `selftest` runs router ping, dns, ping, http and https in one go and reports each.
    type_text(qmp, "selftest\n")
    m = wait_for(r"con: selftest: (\d+) of (\d+) passed", 120)
    if not m:
        return "selftest did not finish"
    log = read_log(serial)
    if not re.search(r"con: PASS: ping the router 10\.0\.2\.2", log):
        return "selftest: pinging the router did not pass"
    print(f"Net: selftest -> {m.group(1)} of {m.group(2)} passed (the real-internet steps depend on the host)")
    if (err := http_test(qmp, wait_for)):
        return err
    if pki:
        return https_test(qmp, wait_for, serial, pathlib.Path(pki))
    return None


def https_test(qmp, wait_for, serial, pki) -> str | None:
    """TLS from inside the guest, against servers on the host using certificates
    from `test_tls.py --pki` (the kernel must be built with NOVA_TEST_ROOT set to
    that root). Then, if the host is online, two real sites."""
    big = "".join(f"secure line {i:06d}\n" for i in range(8000)).encode()

    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Type", "text/plain")
            self.send_header("Content-Length", str(len(big)))
            self.end_headers()
            self.wfile.write(big)

    def serve(name):
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(pki / f"{name}.chain.pem", pki / f"{name}.key")
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        server.handle_error = lambda *args: None
        server.socket = context.wrap_socket(server.socket, server_side=True, do_handshake_on_connect=False)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        return server

    good, bad = serve("server"), serve("selfsigned")
    digest = hashlib.sha256(big).hexdigest()
    try:
        for keys, expect, why in [
            (f"https 10.0.2.2:{good.server_address[1]}\n", rf"con: {len(big)} bytes, sha256 {digest}", "the page did not arrive intact over TLS"),
            (f"https 10.0.2.2:{bad.server_address[1]}\n", r"con: https: the certificate is not signed by an authority Nova trusts", "a self-signed certificate was not refused"),
        ]:
            type_text(qmp, keys)
            if not wait_for(expect, 60):
                return f"after {keys.strip()!r}: {why}"
    finally:
        good.shutdown()
        bad.shutdown()
    # Informational: real sites, through the host's connection.
    for site in ["example.com", "github.com"]:
        type_text(qmp, f"https {site}\n")
        started, m, tail = time.time(), None, ""
        while time.time() - started < 60 and not m:
            time.sleep(0.5)
            tail = read_log(serial).split(f"con: nova> https {site}")[-1]
            m = re.search(r"con: (\d+ bytes, sha256|https: [^\n]+)", tail)
        status = re.search(r"con: (HTTP \d+[^\n]*)", tail)
        print(f"Net: https {site} ->", f"{status.group(1) if status else ''} {m.group(1) if m else '(no answer)'}")
    return None


def http_test(qmp, wait_for) -> str | None:
    """Fetches from a local server: a short page, 300 KB (many windows of data, checked
    by its SHA-256), a chunked answer, a 404 and a refused port."""
    big = "".join(f"line {i:06d} of the big file\n" for i in range(11000)).encode()
    pages = {"/hello": b"hello from the host\n", "/big": big}

    class Handler(http.server.BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args):
            pass

        def do_GET(self):
            self.close_connection = True
            if self.path == "/chunked":
                self.send_response(200)
                self.send_header("Transfer-Encoding", "chunked")
                self.end_headers()
                self.wfile.write(b"8\r\nchunked \r\n5\r\nworks\r\n0\r\n\r\n")
                return
            body = pages.get(self.path, b"nothing here\n")
            self.send_response(200 if self.path in pages else 404)
            self.send_header("Content-Type", "text/plain")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    with socket.socket() as unused:
        unused.bind(("127.0.0.1", 0))
        closed_port = unused.getsockname()[1]
    base = f"10.0.2.2:{server.server_address[1]}"
    digest = hashlib.sha256(big).hexdigest()
    steps = [
        (f"http {base}/hello\n", r"con: hello from the host", "the short page did not arrive"),
        (f"http http://{base}/big\n", rf"con: {len(big)} bytes, sha256 {digest}", "the large file did not arrive intact"),
        (f"http {base}/chunked\n", r"con: chunked works", "the chunked answer was not decoded"),
        (f"http {base}/missing\n", r"con: HTTP 404", "a missing page should say 404"),
        (f"http 10.0.2.2:{closed_port}\n", r"con: http: (connection refused|connection reset|timed out)", "a closed port should fail cleanly"),
    ]
    try:
        for keys, expect, why in steps:
            started = time.time()
            type_text(qmp, keys)
            if not wait_for(expect, 45):
                return f"after {keys.strip()!r}: {why}"
            if "/big" in keys:
                print(f"Net: {len(big)} bytes over TCP in {time.time() - started:.1f} s (typing included)")
    finally:
        server.shutdown()
    return None


def apps_test(qmp, serial) -> str | None:
    """Stage 12 through QEMU's mouse and keyboard: Calculator (mouse and keys),
    Notes (type, save, new, open), maximise/restore and corner-resize,
    Settings (wallpaper, saved to /system/settings), the Terminal maximised
    (its grid grows), and the /system folder."""

    def log():
        return read_log(serial)

    def wait_for(pattern, seconds=15):
        end = time.time() + seconds
        while time.time() < end:
            m = re.search(pattern, log())
            if m:
                return m
            time.sleep(0.1)
        return None

    def count(pattern):
        return len(re.findall(pattern, log()))

    def wait_new(pattern, before, seconds=15):
        end = time.time() + seconds
        while time.time() < end:
            ms = re.findall(pattern, log())
            if len(ms) > before:
                return ms[-1]
            time.sleep(0.1)
        return None

    pos = None
    for m in re.finditer(r"mouse: (?:first movement, pointer|left button (?:down|up)|right button (?:down|up)) at \((\d+), (\d+)\)", log()):
        pos = [int(m.group(1)), int(m.group(2))]
    if pos is None:
        m = re.search(r"desktop: (\d+)x(\d+),", log())
        pos = [int(m.group(1)) // 2, int(m.group(2)) // 2]

    def move_to(x, y):
        dx, dy = x - pos[0], y - pos[1]
        while dx or dy:
            sx = max(-80, min(80, dx))
            sy = max(-80, min(80, dy))
            qmp.cmd("input-send-event", events=[
                {"type": "rel", "data": {"axis": "x", "value": sx}},
                {"type": "rel", "data": {"axis": "y", "value": sy}},
            ])
            dx -= sx
            dy -= sy
            time.sleep(0.03)
        pos[0], pos[1] = x, y

    def button(down):
        pat = rf"mouse: left button {'down' if down else 'up'} at \({pos[0]}, {pos[1]}\)"
        before = count(pat)
        qmp.cmd("input-send-event", events=[{"type": "btn", "data": {"down": down, "button": "left"}}])
        if wait_new(pat, before, 5) is None:
            raise AssertionError(f"the kernel did not see the button at {tuple(pos)} (pointer out of step?)")

    def click(x, y):
        move_to(x, y)
        button(True)
        button(False)

    def ctrl(key):
        qmp.cmd("input-send-event", events=[
            {"type": "key", "data": {"down": True, "key": {"type": "qcode", "data": "ctrl"}}},
            {"type": "key", "data": {"down": True, "key": {"type": "qcode", "data": key}}},
            {"type": "key", "data": {"down": False, "key": {"type": "qcode", "data": key}}},
            {"type": "key", "data": {"down": False, "key": {"type": "qcode", "data": "ctrl"}}},
        ])
        time.sleep(0.1)

    def geometry(name, what, before=0):
        pat = (rf"wm: {name} {what} at \((-?\d+), (-?\d+)\) (\d+)x(\d+): title \((\d+), (\d+)\), close \((\d+), (\d+)\), "
               rf"minimize \((\d+), (\d+)\), taskbar \((\d+), (\d+)\), maximize \((\d+), (\d+)\)")
        m = wait_new(pat, before)
        if not m:
            return None
        v = [int(g) for g in m]
        return {"at": (v[0], v[1]), "size": (v[2], v[3]), "title": (v[4], v[5]), "close": (v[6], v[7]), "task": (v[10], v[11]), "max": (v[12], v[13])}

    def launch(name):
        before = count(r"desktop: menu opened")
        click(*launcher)
        if wait_new(r"desktop: menu opened", before, 5) is None:
            raise AssertionError("the launcher menu did not open")
        m = re.findall(rf"desktop: menu opened: .*?{name} at \((\d+), (\d+)\)", log())
        if not m:
            raise AssertionError(f"no {name} in the launcher menu")
        g_before = count(rf"wm: {name} opened")
        click(int(m[-1][0]), int(m[-1][1]))
        g = geometry(name, "opened", g_before)
        if g is None:
            raise AssertionError(f"{name} did not open")
        return g

    def point(pattern):
        m = re.findall(pattern, log())
        return (int(m[-1][0]), int(m[-1][1])) if m else None

    try:
        m = wait_for(r"desktop: ready; launcher at \((\d+), (\d+)\)")
        if not m:
            return "the desktop never said it was ready"
        launcher = (int(m.group(1)), int(m.group(2)))
        if not wait_for(r"shell: ready"):
            return "the shell never started"
        if not wait_for(r"system: /system ready"):
            return "the /system folder was not set up"
        term = geometry("Terminal", "opened")

        # ---- Desktop icons: a rubber band over the first two, then a double-click opens one.
        m = wait_for(r"desktop: icons: (.*)")
        if not m:
            return "the desktop did not log its icons"
        icons = {}
        for name, x, y, w, h in re.findall(r"(\w+) at \((\d+), (\d+)\) size (\d+)x(\d+)", m.group(1)):
            icons[name] = (int(x), int(y), int(w), int(h))
        if len(icons) < 3 or "Terminal" not in icons or "Files" not in icons or "Notes" not in icons:
            return f"unexpected icons: {icons}"
        tx, ty, tw, th = icons["Terminal"]
        fx, fy, fw, fh = icons["Files"]
        sel_before = count(r"desktop: selected Terminal, Files\n")
        move_to(tx - tw // 2 - 4, ty - th // 2 - 4)       # empty wallpaper above-left of the first icon
        button(True)
        move_to(fx + 10, fy + 10)                         # drag down over the second icon
        button(False)
        if wait_new(r"desktop: selected Terminal, Files\n", sel_before, 5) is None:
            return "the rubber band did not select the Terminal and Files icons"
        screenshot(qmp, "apps_marquee")
        # Clicking the wallpaper clears it.
        click(900, 600)
        if not wait_for(r"desktop: selected nothing"):
            return "clicking the wallpaper did not clear the selection"
        # Double-click the Notes icon: it opens.
        nx, ny, nw, nh = icons["Notes"]
        move_to(nx, ny)
        for _ in range(2):
            button(True)
            button(False)
        if not wait_for(r"desktop: icon Notes opened"):
            return "double-clicking the Notes icon did not open it"
        notes0 = geometry("Notes", "opened")
        if notes0 is None:
            return "Notes did not open from its icon"
        # Double-click Notes' title bar: maximised.
        before = count(r"wm: Notes resized: content \d+x\d+ \(maximized\)")
        move_to(*notes0["title"])
        for _ in range(2):
            button(True)
            button(False)
        if not wait_new(r"wm: Notes resized: content \d+x\d+ \(maximized\)", before):
            return "double-clicking the title bar did not maximise Notes"
        before = count(r"wm: Notes resized: content \d+x\d+\n")
        m = re.search(r"desktop: (\d+)x(\d+),", log())
        move_to(int(m.group(1)) // 2, notes0["title"][1] - notes0["at"][1])
        for _ in range(2):
            button(True)
            button(False)
        if not wait_new(r"wm: Notes resized: content \d+x\d+\n", before):
            return "double-clicking the maximised title bar did not restore Notes"
        # Close it again so the rest of the test starts clean.
        click(*notes0["close"])

        # ---- Calculator: mouse, then keyboard.
        launch("Calculator")
        for label in ["7", "+", "8", "="]:
            p = point(rf"calc: buttons: .*?{re.escape(label)} at \((\d+), (\d+)\)")
            if not p:
                return f"no position for calculator button {label!r}"
            click(*p)
        if not wait_for(r"calc: display 15\n"):
            return "7 + 8 = did not show 15"
        type_text(qmp, "12*3\n")
        if not wait_for(r"calc: display 36\n"):
            return "typing 12*3 Enter did not show 36"
        type_text(qmp, "0.1+0.2\n")
        if not wait_for(r"calc: display 0\.3\n"):
            return "0.1 + 0.2 was not exactly 0.3"
        screenshot(qmp, "apps_calculator")

        # Resize the calculator by dragging its bottom-right corner.
        calc = geometry("Calculator", "opened")
        corner = (calc["at"][0] + calc["size"][0] - 2, calc["at"][1] + calc["size"][1] - 2)
        before = count(r"wm: Calculator resized")
        move_to(*corner)
        button(True)
        move_to(corner[0] + 30, corner[1] + 30)
        button(False)
        r = wait_new(r"wm: Calculator resized: content (\d+)x(\d+)", before)
        if not r:
            return "dragging the corner did not resize the Calculator"

        # ---- Notes: type, save (prompt), new, open again.
        notes = launch("Notes")
        type_text(qmp, "Hello from Notes\nsecond line\n")
        ctrl("s")
        time.sleep(0.3)
        press(qmp, "ret")  # accept /documents/untitled.txt
        if not wait_for(r"notes: saved /documents/untitled\.txt \(29 bytes\)"):
            return "Ctrl+S then Enter did not save /documents/untitled.txt"
        ctrl("n")
        ctrl("o")
        time.sleep(0.2)
        type_text(qmp, "untitled.txt\n")
        if not wait_for(r"notes: opened /documents/untitled\.txt \(29 bytes\)"):
            return "Ctrl+O did not open the saved file"
        screenshot(qmp, "apps_notes")

        # Maximise and restore Notes.
        before = count(r"wm: Notes resized: content \d+x\d+ \(maximized\)")
        click(*notes["max"])
        if not wait_new(r"wm: Notes resized: content \d+x\d+ \(maximized\)", before):
            return "the maximise button did not maximise Notes"
        before = count(r"wm: Notes resized: content \d+x\d+\n")
        # The button moved with the window: find it again from the log of the new size.
        m = re.search(r"desktop: (\d+)x(\d+),", log())
        screen_w = int(m.group(1))
        max_btn = (screen_w - (notes["at"][0] + notes["size"][0] - notes["max"][0]), notes["max"][1] - notes["at"][1])
        click(*max_btn)
        if not wait_new(r"wm: Notes resized: content \d+x\d+\n", before):
            return "the maximise button did not restore Notes"

        # ---- Settings: another wallpaper, saved in /system/settings.
        launch("Settings")
        p = point(r"settings: controls: .*?Ocean at \((\d+), (\d+)\)")
        if not p:
            return "Settings did not log where the Ocean wallpaper is"
        click(*p)
        if not wait_for(r"settings: lock after 10 min, UTC\+00:00, 24-hour clock, wallpaper Ocean"):
            return "the wallpaper button did not change the setting"
        screenshot(qmp, "apps_settings")

        # ---- Terminal: back to it, maximise it, the grid grows; /system is there.
        click(*term["task"])
        time.sleep(0.3)
        before = count(r"wm: Terminal is now")
        click(*term["max"])
        m = wait_new(r"wm: Terminal is now (\d+)x(\d+) cells", before)
        if not m:
            return "maximising the Terminal did not resize its grid"
        cols = int(m[0])
        old = re.search(r"\((\d+)x(\d+) cells\)", log())
        if cols <= int(old.group(1)):
            return f"the maximised Terminal is not wider ({cols} columns)"
        type_text(qmp, "cat /system/settings\n")
        if not wait_for(r"con: wallpaper = Ocean"):
            return "/system/settings does not hold the new wallpaper"
        type_text(qmp, "cat /system/README.txt\n")
        if not wait_for(r"con: Nova OS system folder"):
            return "/system/README.txt is missing"
        type_text(qmp, "ls /system/logs\n")
        if not wait_for(r"con: .*boot\.log"):
            return "/system/logs/boot.log is missing"
        screenshot(qmp, "apps_terminal_max")
    except AssertionError as e:
        return str(e)
    return None


def desktop_test(qmp, serial) -> str | None:
    """Uses the desktop like a person would, through QEMU's mouse and keyboard:
    the launcher, the Files window (keyboard browsing, preview), dragging,
    closing, focus moving between windows (and with it the keyboard), the
    System window, minimising and restoring from the taskbar. Every click's
    position is checked against what the kernel says the pointer did."""

    def log():
        return read_log(serial)

    def wait_for(pattern, seconds=15):
        end = time.time() + seconds
        while time.time() < end:
            m = re.search(pattern, log())
            if m:
                return m
            time.sleep(0.1)
        return None

    def count(pattern):
        return len(re.findall(pattern, log()))

    def wait_new(pattern, before, seconds=15):
        end = time.time() + seconds
        while time.time() < end:
            ms = re.findall(pattern, log())
            if len(ms) > before:
                return ms[-1]
            time.sleep(0.1)
        return None

    # Where is the pointer now? The last button event or first movement says.
    pos = None
    for m in re.finditer(r"mouse: (?:first movement, pointer|left button (?:down|up)|right button (?:down|up)) at \((\d+), (\d+)\)", log()):
        pos = [int(m.group(1)), int(m.group(2))]
    if pos is None:
        m = re.search(r"desktop: (\d+)x(\d+),", log())
        pos = [int(m.group(1)) // 2, int(m.group(2)) // 2]

    def move_to(x, y):
        dx, dy = x - pos[0], y - pos[1]
        while dx or dy:
            sx = max(-80, min(80, dx))
            sy = max(-80, min(80, dy))
            qmp.cmd("input-send-event", events=[
                {"type": "rel", "data": {"axis": "x", "value": sx}},
                {"type": "rel", "data": {"axis": "y", "value": sy}},
            ])
            dx -= sx
            dy -= sy
            time.sleep(0.03)
        pos[0], pos[1] = x, y

    def button(down):
        before = count(rf"mouse: left button {'down' if down else 'up'} at \({pos[0]}, {pos[1]}\)")
        qmp.cmd("input-send-event", events=[{"type": "btn", "data": {"down": down, "button": "left"}}])
        if wait_new(rf"mouse: left button {'down' if down else 'up'} at \({pos[0]}, {pos[1]}\)", before, 5) is None:
            raise AssertionError(f"the kernel did not see the button {'press' if down else 'release'} at {tuple(pos)} "
                                 f"(pointer out of step?)")

    def click(x, y):
        move_to(x, y)
        button(True)
        button(False)

    def geometry(name, what):
        m = wait_for(rf"wm: {name} {what} at \((-?\d+), (-?\d+)\) \d+x\d+: title \((\d+), (\d+)\), close \((\d+), (\d+)\), "
                     rf"minimize \((\d+), (\d+)\), taskbar \((\d+), (\d+)\)")
        if not m:
            return None
        v = [int(g) for g in m.groups()]
        return {"at": (v[0], v[1]), "title": (v[2], v[3]), "close": (v[4], v[5]), "min": (v[6], v[7]), "task": (v[8], v[9])}

    def menu_item(name):
        before = count(r"desktop: menu opened")
        click(*launcher)
        if wait_new(r"desktop: menu opened", before, 5) is None:
            return None
        m = re.findall(rf"desktop: menu opened: .*?{name} at \((\d+), (\d+)\)", log())
        return (int(m[-1][0]), int(m[-1][1])) if m else None

    try:
        m = wait_for(r"desktop: ready; launcher at \((\d+), (\d+)\)")
        if not m:
            return "the desktop never said it was ready"
        launcher = (int(m.group(1)), int(m.group(2)))
        if not wait_for(r"shell: ready"):
            return "the shell never started"
        term = geometry("Terminal", "opened")

        # Something to look at in Files (the RAM file system is fine).
        for command, expect in [("install", r"con: installed \d+ programs"), ("mkdir /docs", None),
                                ("write /docs/hello.txt Hello from the Files window", r"con: wrote \d+ bytes")]:
            type_text(qmp, command + "\n")
            if expect and not wait_for(expect):
                return f"terminal: {command!r} did not answer {expect!r}"
            time.sleep(0.3)

        # Open Files from the launcher.
        item = menu_item("Files")
        if not item:
            return "clicking the launcher did not open the menu"
        click(*item)
        files = geometry("Files", "opened")
        if not files:
            return "choosing Files in the menu did not open the Files window"
        if not wait_for(r"files: / \(\d+ entries\)"):
            return "Files did not list /"

        # Keyboard browsing (keys now go to Files, not the shell).
        before = count(r"files: /bin \(")
        press(qmp, "ret")
        if wait_new(r"files: /bin \((\d+) entries\)", before, 5) is None:
            return "Enter on 'bin' did not open /bin"
        press(qmp, "backspace")
        for _ in range(2):  # bin, commands, docs
            press(qmp, "down")
        press(qmp, "ret")
        if not wait_for(r"files: /docs \(1 entries\)"):
            return "Backspace, Down, Enter did not open /docs"
        press(qmp, "down")
        if not wait_for(r"files: preview /docs/hello.txt \(\d+ bytes\)"):
            return "selecting hello.txt did not preview it"
        time.sleep(0.3)
        screenshot(qmp, "desktop_files")
        type_text(qmp, "echo leaked\n")
        time.sleep(1.0)
        if "con: leaked" in log():
            return "typing into the Files window reached the shell"

        # Back / forward buttons, then Delete -> Recycle Bin -> Restore.
        m = re.search(r"files: buttons: back at \((\d+), (\d+)\), forward at \((\d+), (\d+)\), up at \((\d+), (\d+)\), delete at", log())
        if not m:
            return "Files did not log its header buttons"
        back_b, fwd_b, up_b = (int(m[1]), int(m[2])), (int(m[3]), int(m[4])), (int(m[5]), int(m[6]))
        before = count(r"files: / \(")
        click(*back_b)
        if wait_new(r"files: / \(\d+ entries\)", before, 5) is None:
            return "the Back button did not return to the folder visited before"
        before = count(r"files: /docs \(")
        click(*fwd_b)
        if wait_new(r"files: /docs \(\d+ entries\)", before, 5) is None:
            return "the Forward button did not go to /docs again"
        press(qmp, "down")
        if not wait_for(r"files: preview /docs/hello.txt"):
            return "selecting hello.txt after Forward did not preview it"
        press(qmp, "delete")
        if not wait_for(r"files: moved /docs/hello.txt to the Recycle Bin as hello.txt"):
            return "Delete did not move hello.txt to the Recycle Bin"
        if not wait_for(r"files: /docs \(0 entries\)"):
            return "/docs was not listed again after the delete"
        before = count(r"files: / \(")
        click(*up_b)
        if wait_new(r"files: / \(\d+ entries\)", before, 5) is None:
            return "the Up button did not go to /"
        press(qmp, "end")
        press(qmp, "ret")
        if not wait_for(r"files: /trash \(\d+ entries\)"):
            return "the Recycle Bin folder (/trash) did not open"
        press(qmp, "down")
        press(qmp, "r")
        if not wait_for(r"files: restored hello.txt to /docs/hello.txt"):
            return "R did not restore hello.txt from the Recycle Bin"
        screenshot(qmp, "desktop_bin")

        # Drag Files by its title bar.
        tx, ty = files["title"]
        move_to(tx, ty)
        button(True)
        move_to(tx - 200, ty + 60)
        button(False)
        moved = geometry("Files", "moved")
        want = (files["at"][0] - 200, files["at"][1] + 60)
        if not moved or moved["at"] != want:
            return f"dragging the title bar should move Files to {want}, got {moved and moved['at']}"

        # Close it: focus (and the keyboard) fall back to the Terminal.
        click(*moved["close"])
        if not wait_for(r"wm: Files closed; focus Terminal"):
            return "the close button did not close Files (or focus did not return to the Terminal)"
        type_text(qmp, "echo back in the terminal\n")
        if not wait_for(r"con: back in the terminal"):
            return "after Files closed, typing did not reach the shell"

        # System: open; click the Terminal to focus it, then System's taskbar button.
        item = menu_item("System")
        click(*item)
        system = geometry("System", "opened")
        if not system or not wait_for(r"system: window shows \d+ lines"):
            return "the System window did not open"
        click(*term["title"])
        if not wait_for(r"wm: focus Terminal"):
            return "clicking the Terminal's title did not focus it"
        type_text(qmp, "echo focus follows clicks\n")
        if not wait_for(r"con: focus follows clicks"):
            return "after clicking the Terminal, typing did not reach the shell"
        if count(r"wm: Terminal moved") or count(r"wm: Files moved") != 1:
            return "a click on a title bar was reported as a move"
        click(*system["task"])
        if not wait_for(r"wm: focus System"):
            return "System's taskbar button did not bring it to the front"
        click(*system["task"])
        if not wait_for(r"wm: System minimized"):
            return "clicking the focused window's taskbar button did not minimise it"
        click(*system["task"])
        if not wait_for(r"wm: System restored"):
            return "clicking a minimised window's taskbar button did not restore it"
        time.sleep(1.2)  # a clock tick and a System refresh
        screenshot(qmp, "desktop_system")
        # Hand the keyboard back to the shell for whatever test runs next.
        before = count(r"wm: focus Terminal")
        click(*term["title"])
        if wait_new(r"wm: focus Terminal", before, 5) is None:
            return "could not give the Terminal the focus back"
        move_to(pos[0], pos[1] - 120)  # keep the pointer off the taskbar for the last screenshot
    except AssertionError as e:
        return str(e)
    return None


def nsh_test(qmp, serial) -> str | None:
    """The shell is a user program: built-ins, cd affecting the programs it
    starts, pipelines of two and three programs, background jobs, Ctrl+C
    ending a program that reads the keyboard, and exit restarting the shell."""

    def log():
        return read_log(serial)

    def wait_for(pattern, seconds=15):
        end = time.time() + seconds
        while time.time() < end:
            m = re.search(pattern, log())
            if m:
                return m
            time.sleep(0.1)
        return None

    def output_of(command, seconds=15):
        """Types `command`, then an end marker, and returns the console lines in between
        (the shell runs one command at a time, so that is exactly what `command` printed)."""
        output_of.n = getattr(output_of, "n", 0) + 1
        marker = f"con: nova> {command}\n"
        done = f"con: end-{output_of.n}\n"
        before = log().count(marker)
        type_text(qmp, command + "\n")
        type_text(qmp, f"echo end-{output_of.n}\n")
        end = time.time() + seconds
        while time.time() < end:
            text = log()
            parts = text.split(marker)
            if len(parts) > before + 1 and done in parts[before + 1]:
                block = parts[before + 1].split(f"con: nova> echo end-{output_of.n}\n")[0]
                return [l[5:] for l in block.splitlines() if l.startswith("con: ") and not l.startswith("con: (input)")]
            time.sleep(0.1)
        return None

    if not wait_for(r"shell: ready \(nsh, a user program, is process \d+\)"):
        return "the shell (nsh) never started as a user process"

    out = output_of("install")
    if not out or not re.search(r"installed (\d+) programs", " ".join(out)):
        return f"install: {out}"
    programs = int(re.search(r"installed (\d+) programs", " ".join(out)).group(1))

    out = output_of("ls /bin | grep ns")
    if out is None or [l.split()[-1] for l in out] != ["nsh"]:
        return f"'ls /bin | grep ns' should print just nsh, got {out}"
    out = output_of("ls /bin | wc")
    if not out or not out[0].startswith(f"{programs} lines,"):
        return f"'ls /bin | wc' should count {programs} lines, got {out}"
    out = output_of("ls /bin | grep e | wc")
    with_e = sum(1 for n in ["cat", "counter", "crash", "evil", "fsbig", "fsdemo", "greet", "grep", "hello", "ls", "memtest", "nsh", "wc"] if "e" in n)
    if not out or not out[0].startswith(f"{with_e} lines,"):
        return f"'ls /bin | grep e | wc' should count {with_e} lines, got {out}"

    out = output_of("cd /bin")
    out = output_of("pwd")
    if out != ["/bin"]:
        return f"pwd after cd /bin: {out}"
    out = output_of("ls | grep nsh")
    if not out or "nsh" not in out[0]:
        return f"a program started after 'cd /bin' should list /bin, got {out}"
    out = output_of("cd /nope")
    if out != ["cd: /nope: no such file or directory"]:
        return f"cd to a missing folder: {out}"
    output_of("cd /")

    out = output_of("hello &")
    if not out or not re.match(r"\[process \d+ \(hello\) started in the background\]", out[0]):
        return f"a background job: {out}"
    if not wait_for(r"\[process \d+ \(hello\) exited with code 0\]"):
        return "the background job's end was not reported"

    # A program reading the keyboard ends at Ctrl+C (end of input) instead of hanging the Terminal.
    type_text(qmp, "grep x\n")
    time.sleep(0.8)
    qmp.cmd("input-send-event", events=[
        {"type": "key", "data": {"down": True, "key": {"type": "qcode", "data": "ctrl"}}},
        {"type": "key", "data": {"down": True, "key": {"type": "qcode", "data": "c"}}},
        {"type": "key", "data": {"down": False, "key": {"type": "qcode", "data": "c"}}},
        {"type": "key", "data": {"down": False, "key": {"type": "qcode", "data": "ctrl"}}},
    ])
    if not wait_for(r"con: \[grep exited with code 1\]"):
        return "Ctrl+C did not end a program that was reading the keyboard"

    before = len(re.findall(r"shell: ready \(nsh", log()))
    type_text(qmp, "exit\n")
    end = time.time() + 10
    while time.time() < end and len(re.findall(r"shell: ready \(nsh", log())) <= before:
        time.sleep(0.1)
    if len(re.findall(r"shell: ready \(nsh", log())) <= before:
        return "after 'exit' the Terminal did not start a new shell"
    time.sleep(0.5)
    out = output_of("echo still here")
    if out != ["still here"]:
        return f"the restarted shell: {out}"
    out = output_of("ps")
    if not out or not any(re.match(r"  pid \d+ +nsh", l) for l in out):
        return f"ps should list the shell: {out}"
    return None


def main() -> int:
    import argparse
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--memory", default="256M", help="guest RAM, e.g. 256M, 2G, 6G")
    ap.add_argument("--forbid", metavar="TEXT", action="append",
                    help="fail if TEXT appears in the log (repeatable)")
    ap.add_argument("--expect", metavar="TEXT", action="append",
                    help="negative test: pass if ALL the given TEXTs appear in the log instead of a "
                         "full boot (repeatable)")
    ap.add_argument("--cpus", type=int, default=None, help="virtual CPUs (default 4, or NOVA_CPUS)")
    ap.add_argument("--shot", default="boot_test", help="screenshot name (build/<name>.png)")
    ap.add_argument("--disk-phase", type=int, choices=(1, 2), help="storage test: 1 = format + write files, 2 = boot again and check they persist")
    ap.add_argument("--disk-kind", choices=sorted(DISK_KINDS), default="sata", help="which disk the storage test uses")
    ap.add_argument("--no-ps2", action="store_true", help="a machine without a PS/2 controller (like most laptops): USB is the only input")
    ap.add_argument("--nvme-block", type=int, choices=(512, 4096), default=512, help="sector size of the virtual NVMe disk")
    ap.add_argument("--expect-exit", action="store_true", help="after the --expect text appears, QEMU must also exit by itself (the guest reset the machine; QEMU runs with -no-reboot)")
    ap.add_argument("--then-key", action="store_true", help="after the --expect text appears, press a key and require 'restart stopped' in the log and QEMU still running")
    ap.add_argument("--nsh", action="store_true", help="the user-space shell: pipelines, cd, background jobs, Ctrl+C, exit")
    ap.add_argument("--login", metavar="PASSWORD", help="the kernel was built with this test password: lock screen, wrong/right password, lock, Ctrl+Alt+L, passwd")
    ap.add_argument("--https-pki", metavar="DIR", help="with --net: also test https, with the certificates test_tls.py --pki put in DIR (build the kernel with NOVA_TEST_ROOT=DIR/root-ec.der)")
    ap.add_argument("--net", action="store_true", help="attach a virtio network card (user-mode network) and test DHCP, ping and DNS from the shell")
    ap.add_argument("--apps", action="store_true", help="Calculator, Notes, Settings, maximise/resize, the /system folder")
    ap.add_argument("--desktop", action="store_true", help="use the desktop: launcher, Files, dragging, focus, System, taskbar")
    ap.add_argument("--usb", action="store_true", help="attach a USB keyboard + mouse (QEMU input goes to them) and test USB")
    ap.add_argument("--fresh-disk", action="store_true", help="start from a blank virtual disk")
    ap.add_argument("--user", action="store_true", help="after boot, run user-space programs from the shell")
    ap.add_argument("--shell", action="store_true", help="after boot, type commands into the shell through QEMU's keyboard")
    ap.add_argument("--mouse", action="store_true",
                    help="after boot, move the mouse and click through QEMU and check the kernel saw it")
    opts = ap.parse_args()
    qemu = q.find_qemu()
    if opts.fresh_disk:
        q.ensure_disk(fresh=True)
    serial = q.BUILD / "serial.log"
    serial.unlink(missing_ok=True)
    port = free_port()
    args = q.base_args(qemu, opts.memory, opts.cpus, usb=opts.usb, nvme_block=opts.nvme_block, ps2=not opts.no_ps2, net=opts.net) + [
        "-display", "none",
        "-serial", "file:serial.log",
        "-qmp", f"tcp:127.0.0.1:{port},server=on,wait=off",
    ]
    print(f"Booting Nova in QEMU (headless, accel={q.accel()})...")
    proc = subprocess.Popen(args, cwd=q.BUILD, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    started = time.time()
    ok = False
    reason = "timed out"
    try:
        qmp = Qmp(port, proc)
        while time.time() - started < TIMEOUT_S:
            log = read_log(serial)
            if opts.expect and all(e in log for e in opts.expect):
                time.sleep(1.0)
                ok = True
                break
            # A failure string the test itself expects (e.g. a panic that the safety net then
            # resets) is not a failure; keep waiting for the rest of the expected text.
            failed = next((f for f in FAILURES if f in log and not any(f in e for e in (opts.expect or []))), None)
            if failed:
                time.sleep(0.5)  # let the rest of the message arrive
                reason = f"saw failure: {failed!r}"
                break
            if not opts.expect and all(m in log for m in MUST_SEE):
                ok = True
                break
            if proc.poll() is not None:
                reason = f"QEMU exited early with code {proc.returncode}"
                break
            time.sleep(0.25)
        elapsed = time.time() - started

        if ok and opts.expect_exit:
            end = time.time() + 40
            while proc.poll() is None and time.time() < end:
                time.sleep(0.25)
            if proc.poll() is None:
                ok = False
                reason = "the guest never reset the machine (QEMU is still running)"
            else:
                print("The guest reset the machine: QEMU exited by itself")

        if ok and opts.then_key:
            press(qmp, "a")
            end = time.time() + 15
            while "restart stopped by a key press" not in read_log(serial) and time.time() < end:
                time.sleep(0.25)
            if "restart stopped by a key press" not in read_log(serial):
                ok = False
                reason = "a key press did not stop the restart countdown"
            else:
                time.sleep(6)  # longer than the (short) test countdown: it must NOT reset now
                if proc.poll() is not None:
                    ok = False
                    reason = "QEMU exited even though the countdown was stopped"
                else:
                    print("A key press stopped the countdown and the machine stayed up")

        for text in opts.forbid or []:
            if ok and text in read_log(serial):
                ok = False
                reason = f"the log contains {text!r}, which this build must not print"

        if ok and (opts.mouse or opts.shell or opts.nsh or opts.user or opts.desktop or opts.apps or opts.usb or opts.net or opts.disk_phase):
            if (problem := skip_setup(qmp, serial) or open_terminal(qmp, serial)):
                ok = False
                reason = f"setup test: {problem}"

        if ok and opts.mouse and not opts.expect:
            problem = mouse_test(qmp, serial)
            if problem:
                ok = False
                reason = "mouse test: " + problem
            else:
                print("Mouse: moved, left-clicked and right-clicked; the kernel saw all of it")

        if ok and opts.shell and not opts.expect:
            problem = shell_test(qmp, serial, opts.cpus or q.default_cpus())
            if problem:
                ok = False
                reason = "shell test: " + problem
            else:
                print("Shell: typed commands, edited with backspace, used history and Ctrl+C; every reply was correct")

        if ok and opts.disk_phase and not opts.expect:
            problem = disk_test(qmp, serial, opts.disk_phase, opts.disk_kind)
            kind = opts.disk_kind.upper()
            if problem:
                ok = False
                reason = f"{kind} disk test (phase {opts.disk_phase}): " + problem
            elif opts.disk_phase == 1:
                print(f"{kind} disk (phase 1): formatted, installed programs, wrote files, ran from disk, fsck clean")
            else:
                print(f"{kind} disk (phase 2): after a reboot the files, the installed programs and a clean fsck are all still there")

        if ok and opts.usb and not opts.expect:
            problem = usb_test(qmp, serial, typed=opts.shell, moved=opts.mouse)
            if problem:
                ok = False
                reason = "USB test: " + problem
            else:
                print("USB: keyboard and mouse found, typing and pointing came through USB, unplug + replug worked")

        if ok and opts.nsh and not opts.expect:
            problem = nsh_test(qmp, serial)
            if problem:
                ok = False
                reason = "nsh test: " + problem
            else:
                print("nsh: built-ins, cd, pipelines (2 and 3 programs), background jobs, Ctrl+C and exit/restart all worked")

        if ok and opts.login and not opts.expect:
            problem = login_test(qmp, serial, opts.login)
            if problem:
                ok = False
                reason = "login test: " + problem
            else:
                print("Login: started locked, keys never reached the shell, wrong passwords refused, unlock, lock, Ctrl+Alt+L and passwd all worked")

        if ok and opts.net and not opts.expect:
            problem = net_test(qmp, serial, opts.https_pki)
            if problem:
                ok = False
                reason = "net test: " + problem
            else:
                print("Net: virtio-net up, DHCP lease 10.0.2.15, ip/ping/dns/dhcp/http commands all worked")

        if ok and opts.apps and not opts.expect:
            problem = apps_test(qmp, serial)
            if problem:
                ok = False
                reason = "apps test: " + problem
            else:
                print("Apps: Calculator (mouse + keys), Notes (save/new/open), maximise/restore, resize, Settings, Terminal maximised, /system all worked")

        if ok and opts.desktop and not opts.expect:
            problem = desktop_test(qmp, serial)
            if problem:
                ok = False
                reason = "desktop test: " + problem
            else:
                print("Desktop: launcher, Files (browse + preview), drag, close, focus + keyboard routing, System, taskbar minimise/restore all worked")

        if ok and opts.user and not opts.expect:
            problem = user_test(qmp, serial)
            if problem:
                ok = False
                reason = "user-space test: " + problem
            else:
                print("User space: programs ran in ring 3, read the keyboard, were isolated, and bad ones were killed")

        if proc.poll() is None:
            time.sleep(0.5)  # let the last frame land
            ppm = q.BUILD / f"{opts.shot}.ppm"
            try:
                qmp.cmd("screendump", filename=str(ppm))
                time.sleep(0.3)
                (q.BUILD / f"{opts.shot}.png").write_bytes(ppm_to_png(ppm.read_bytes()))
                ppm.unlink()
                print(f"Screenshot: {q.BUILD / (opts.shot + '.png')}")
            except Exception as e:  # screenshot is a bonus, not the verdict
                print(f"(screenshot failed: {e})")
            try:
                qmp.cmd("quit")
            except Exception:
                pass
    finally:
        try:
            proc.wait(timeout=10)
        except subprocess.TimeoutExpired:
            proc.kill()
        out = proc.stdout.read().decode("utf-8", "replace").strip() if proc.stdout else ""
        if out:
            print("QEMU said:", out)

    log = read_log(serial)
    print("----- serial log -----")
    print(log.strip())
    print("----------------------")
    missing = [m for m in MUST_SEE if m not in log]
    if ok and opts.expect:
        print(f"PASS: saw expected {opts.expect!r} in {elapsed:.1f}s")
        return 0
    if ok:
        print(f"PASS: Nova booted to the kernel in {elapsed:.1f}s ({opts.memory} RAM)")
        return 0
    print(f"FAIL: {reason}; missing: {missing}")
    return 1


if __name__ == "__main__":
    sys.exit(main())
