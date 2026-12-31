"""First-run setup, the account and what survives a restart, end to end in QEMU.

  python tools/first_run_test.py            # after tools/build.ps1

Five boots of the same virtual disk, driven only through the emulated keyboard and mouse:

  1. a blank disk: setup appears by itself; put it off; format the disk for Nova
  2. a new installation on that disk: look, browser and icons are chosen, then the power is cut on page 5
  3. setup continues on page 5 with every choice kept; a password (first mistyped) and a recovery key are
     set; Finish
  4. the desktop starts locked and setup stays away; wrong and right password; the account files are
     refused; Performance mode; right-click menu; a browser is installed and found
  5. a forgotten password: a wrong recovery key, the right one, a new password; the old one is refused

The recovery key is only ever on the screen, so the test reads it out of the virtual machine's memory. The
same way it checks that neither passwords nor the key are left in memory or on the disk afterwards.
Screenshots go to build/first_*.png.
"""

import re
import subprocess
import sys
import time

sys.path.insert(0, str(__import__("pathlib").Path(__file__).resolve().parent))
import boot_test as t  # noqa: E402
import qemu as q  # noqa: E402

PASSWORD, SECOND = "blue-kettle-7", "green-teapot-9"
KEY = re.compile(rb"(?<![0-9A-Z-])[0-9A-HJKMNP-TV-Z]{4}(?:-[0-9A-HJKMNP-TV-Z]{4}){5}(?![0-9A-Z-])")


class Failed(Exception):
    pass


class Nova:
    """One boot. Leaving the `with` block cuts the power."""

    def __init__(self, what, extra=(), net=False):
        print(f"--- {what}")
        self.serial = q.BUILD / "serial.log"
        self.serial.unlink(missing_ok=True)
        port = t.free_port()
        args = q.base_args(q.find_qemu(), net=net) + ["-display", "none", "-serial", "file:serial.log", "-qmp", f"tcp:127.0.0.1:{port},server=on,wait=off", *extra]
        self.proc = subprocess.Popen(args, cwd=q.BUILD, stdout=subprocess.DEVNULL, stderr=subprocess.STDOUT)
        self.mark = 0
        try:
            self.qmp = t.Qmp(port, self.proc)
            self.wait(r"desktop: ready; launcher at \((\d+), (\d+)\)", 90)
            self.wait(r"shell: ready", 30, whole=True)
        except BaseException:
            self.proc.kill()
            raise
        self.pos = [640, 400]

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.proc.kill()
        self.proc.wait()

    def log(self):
        return t.read_log(self.serial)

    def wait(self, pattern, seconds=15, whole=False):
        """Waits for a new log line (after everything waited for before) and returns the match."""
        end = time.time() + seconds
        while time.time() < end:
            text = self.log()
            if "NOVA KERNEL PANIC" in text or "NOVA KERNEL EXCEPTION" in text:
                raise Failed("the kernel crashed")
            if m := re.compile(pattern).search(text, 0 if whole else self.mark):
                if not whole:
                    self.mark = m.end()
                return m
            time.sleep(0.05)
        raise Failed(f"expected {pattern!r}; the log ends with:\n" + "\n".join(self.log().splitlines()[-12:]))

    def absent(self, pattern, why):
        if re.search(pattern, self.log()):
            raise Failed(why)

    def keys(self, *names):
        for n in names:
            t.press(self.qmp, n)

    def chord(self, *names):
        ev = lambda k, down: {"type": "key", "data": {"down": down, "key": {"type": "qcode", "data": k}}}
        self.qmp.cmd("input-send-event", events=[ev(n, True) for n in names] + [ev(n, False) for n in reversed(names)])
        time.sleep(0.1)

    def type(self, text):
        t.type_text(self.qmp, text)

    def move(self, x, y):
        while self.pos != [x, y]:
            d = [max(-80, min(80, a - b)) for a, b in zip((x, y), self.pos)]
            self.qmp.cmd("input-send-event", events=[{"type": "rel", "data": {"axis": a, "value": v}} for a, v in zip("xy", d)])
            self.pos = [a + b for a, b in zip(self.pos, d)]
            time.sleep(0.03)

    def button(self, down, button="left"):
        self.qmp.cmd("input-send-event", events=[{"type": "btn", "data": {"down": down, "button": button}}])
        time.sleep(0.05)

    def click(self, x, y, button="left"):
        self.move(x, y)
        self.button(True, button)
        self.button(False, button)

    def spot(self, line, name):
        m = re.findall(rf"{re.escape(name)} at \((\d+), (\d+)\)", line)
        if not m:
            raise Failed(f"no {name!r} in: {line}")
        return int(m[-1][0]), int(m[-1][1])

    def shot(self, name):
        time.sleep(0.6)  # let animations finish
        t.screenshot(self.qmp, f"first_{name}")

    def memory(self) -> bytes:
        """All of the guest's RAM."""
        path = q.BUILD / "ram.bin"
        self.qmp.cmd("pmemsave", val=0, size=256 << 20, filename="ram.bin")
        data = path.read_bytes()
        path.unlink()
        return data

    def page(self, n):
        return self.wait(rf"setup: page {n} of 7 \(\w+\): (.*)").group(1)

    def terminal(self):
        """Opens the Terminal, which must not have been open since the start."""
        self.absent(r"wm: Terminal open", "the Terminal was open at the start")
        self.keys("meta_l")
        self.wait(r"desktop: menu opened")
        self.type("term\n")
        self.wait(r"wm: Terminal opened")
        time.sleep(0.4)

    def unlock(self, password):
        self.type(password + "\n")
        self.wait(r"login: unlocked")
        time.sleep(0.4)


def need(ok, why):
    if not ok:
        raise Failed(why)


def run():
    q.ensure_disk(fresh=True)
    with Nova("boot 1: blank disk") as n:
        n.wait(r"setup: shown", whole=True)
        need(n.log().index("setup: shown") < n.log().index("desktop: ready"), "setup came up after the desktop")
        n.shot("welcome")
        n.type("echo leaked")
        n.keys("esc")
        n.wait(r"setup: put off at page 1")
        n.absent("con: .*leaked", "keys typed during setup reached the shell")
        n.shot("put_off")
        first_id = n.wait(r"account: new NovaOS ID made", whole=True)
        n.terminal()
        n.shot("terminal")
        n.type("disks\n")
        disk = n.wait(r"con: +disk (\d+): QEMU HARDDISK, 64 MiB").group(1)
        n.type(f"format {disk} erase\n")
        n.wait(r"con: formatted disk")
        n.type("cat /system/setup\n")
        n.wait(r"con: later = yes")
        # Back to a new installation: no settings, setup not seen.
        n.type("write /system/setup step = 0\nwrite /system/settings new = yes\n")  # (nobody can delete them)
        n.type("account\n")
        first_id = n.wait(r"con: NovaOS ID +([0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12})").group(1)
        n.type("sync\n")
        n.wait(r"con: synced")

    with Nova("boot 2: choices, then a power cut on page 5") as n:
        n.wait(r"setup: page 1 of 7 \(Welcome\): (.*)", whole=True)
        n.mark = 0
        line = n.page(1)
        n.click(*n.spot(line, "Start"))
        line = n.page(2)
        n.shot("browser")
        n.keys("ret")
        line = n.page(3)
        n.click(*n.spot(line, "Calculator"))
        n.wait(r"settings: look")
        n.shot("apps")
        n.keys("ret")
        line = n.page(4)
        n.click(*n.spot(line, "Light"))
        n.wait(r"settings: look Light")
        n.click(*n.spot(line, "Violet"))
        n.wait(r"settings: look Light, accent 2")
        n.shot("personalize")
        n.keys("ret")
        n.page(5)
        n.shot("tips")
        time.sleep(0.5)

    with Nova("boot 3: resume, password, recovery key") as n:
        n.wait(r"setup: page 5 of 7", whole=True)
        n.mark = 0
        n.page(5)
        n.keys("backspace")
        n.page(4)
        n.shot("resumed")
        n.keys("ret")
        n.page(5)
        n.keys("ret")
        line = n.page(6)
        n.shot("account")
        n.click(*n.spot(line, "Create password"))
        n.wait(r"login: password card open \(create\)")
        n.type("ab\n")  # one character less than the minimum
        time.sleep(0.2)
        n.keys(*["backspace"] * 2)
        n.type(PASSWORD + "\n" + "something-else\n")
        time.sleep(0.5)
        n.absent("new password saved", "two different passwords were accepted")
        n.shot("mismatch")
        n.type(PASSWORD + "\n" + PASSWORD + "\n")
        n.wait(r"login: new password saved to /system/password\n")
        n.wait(r"login: a recovery key was made")
        n.shot("recovery_key")
        found = set(KEY.findall(n.memory()))
        need(len(found) == 1, f"expected one recovery key in memory, found {len(found)}")
        key = found.pop().decode()
        n.keys("ret")
        n.type("0000\n")
        time.sleep(0.5)
        n.absent("recovery key saved", "a wrong group was accepted as proof")
        n.type(key.split("-")[2] + "\n")
        n.wait(r"login: recovery key saved")
        n.shot("secured")
        n.keys("spc")
        n.wait(r"login: card closed")
        n.keys("ret")
        n.page(7)
        n.shot("ready")
        n.keys("ret")
        n.wait(r"setup: finished")
        n.shot("desktop")
        n.terminal()
        n.type("sync\n")
        n.wait(r"con: synced")
        ram = n.memory()
        need(PASSWORD.encode() not in ram, "the password is still in memory after it was set")
        need(key.encode() not in ram and key.replace("-", "").encode() not in ram, "the recovery key is still in memory after setup")

    with Nova("boot 4: locked, settings kept, account files refused, menus, browser") as n:
        n.wait(r"login: locked at boot", whole=True)
        n.absent("setup: shown", "setup came back after it was finished")
        n.shot("login")
        n.type("echo leaked\n")
        n.wait(r"login: wrong password \(1 in a row\)")
        n.absent("con: .*leaked", "keys typed on the lock screen reached the shell")
        n.unlock(PASSWORD)
        n.shot("unlocked")
        n.terminal()
        n.type("account\n")
        need(n.wait(r"con: NovaOS ID +(\S+)").group(1) == first_id, "the NovaOS ID changed")
        n.wait(r"con: password +set")
        n.wait(r"con: recovery key +set")
        for command in ["cat /system/password", "cat /system/recovery", "cat /system/account~", "rm /system/password", "write /system/account id = x", "run cat /system/recovery"]:
            n.type(command + "\n")
            n.wait(r"con: .*(permission denied|protected by Nova)")
        n.type("cat /system/settings\n")
        for line in [r"con: appearance = light", r"con: accent = Violet"]:
            n.wait(line, whole=True)
        # Settings: Performance mode and reduced motion.
        n.keys("meta_l")
        menu = n.wait(r"desktop: menu opened: (.*)").group(1)
        need("Demo" not in menu, "a browser that is not installed is in the launcher")
        n.shot("launcher")
        n.type("sett\n")
        n.wait(r"wm: Settings opened")
        line = n.wait(r"settings: controls: (.*)").group(1)
        n.click(*n.spot(line, "Performance"))
        line = n.wait(r"settings: controls: (.*)").group(1)
        n.shot("performance")
        n.click(*n.spot(line, "Performance"))
        n.wait(r"settings: look .*mode Performance, motion off")
        # One click to open: off at first, then one click opens an icon and a folder.
        icons = n.wait(r"desktop: icons: (.*)", whole=True).group(1)
        n.click(*n.spot(icons, "Files"))
        n.wait(r"desktop: selected Files")
        time.sleep(0.6)
        n.absent("desktop: icon Files opened", "one click opened an icon although the setting is off")
        n.click(*n.spot(line, "Desktop & taskbar"))
        line = n.wait(r"settings: controls: (.*)").group(1)
        n.shot("one_click")
        n.click(*n.spot(line, "Click once to open"))
        n.wait(r"settings: look")
        n.click(*n.spot(icons, "Files"))
        n.wait(r"desktop: icon Files opened")
        n.wait(r"wm: Files opened")
        # A right-click on the wallpaper.
        n.click(1230, 700, "right")
        line = n.wait(r"desktop: right-click menu: (.*)").group(1)
        n.shot("context_menu")
        n.click(*n.spot(line, "Open Terminal"))
        n.wait(r"wm: Terminal opened")
        # A browser is offered as soon as one is really installed, and not before.
        n.type("write /system/browsers/Ghost /bin/nothing\ninstall\n")
        n.wait(r"con: installed \d+ programs")
        n.type("write /system/browsers/Demo /bin/hello\n")
        n.wait(r"con: wrote")
        n.keys("meta_l")
        menu = n.wait(r"desktop: menu opened: (.*)").group(1)
        need("Vexa" in menu, "Vexa is the browser as long as no other is chosen")
        n.keys("esc")
        n.type("setting browser Demo\n")
        n.wait(r"settings: look .* browser Demo")
        n.keys("meta_l")
        menu = n.wait(r"desktop: menu opened: (.*)").group(1)
        need("Ghost" not in menu, "a browser whose program does not exist is offered")
        n.click(*n.spot(menu, "Demo"))
        n.wait(r"browser: Demo started")
        n.wait(r"Hello from user space")
        n.type("sync\n")
        n.wait(r"con: synced")

    with Nova("boot 5: the password is forgotten") as n:
        n.wait(r"login: locked at boot", whole=True)
        n.keys("tab", "tab", "tab", "ret")
        n.shot("recover")
        n.type("AAAA-BBBB-CCCC-DDDD-EEEE-FFFF\n")
        n.wait(r"login: wrong recovery key \(1 in a row\)")
        n.type(key.lower().replace("-", " ") + "\n")
        n.wait(r"login: recovery key accepted")
        n.type(SECOND + "\n" + SECOND + "\n")
        n.wait(r"login: new password saved")
        n.wait(r"login: a recovery key was made")
        n.keys("esc")  # keep the old key
        time.sleep(0.4)
        n.shot("reset_done")
        n.keys("spc")
        n.wait(r"login: card closed")
        n.shot("after_reset")
        n.chord("ctrl", "alt", "l")
        n.wait(r"login: screen locked")
        n.type(PASSWORD + "\n")
        n.wait(r"login: wrong password \(1 in a row\)")
        n.unlock(SECOND)
        n.terminal()
        n.type("account\n")
        need(n.wait(r"con: NovaOS ID +(\S+)").group(1) == first_id, "the NovaOS ID changed after recovery")
        n.type("sync\n")
        n.wait(r"con: synced")
        for secret in (PASSWORD, SECOND, key):
            need(secret not in n.log(), "a secret appeared in the log")

    image = q.DISK.read_bytes()
    need(b"nova-pbkdf2-sha256$100000$" in image, "no password record on the disk")
    for secret in (PASSWORD, SECOND, key, key.replace("-", "")):
        need(secret.encode() not in image, "a password or the recovery key is on the disk in plain text")


def main() -> int:
    started = time.time()
    try:
        run()
    except (Failed, RuntimeError, OSError) as e:
        print(f"FAIL: {e}")
        return 1
    print(f"PASS: first-run setup, account and recovery ({time.time() - started:.0f} s)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
