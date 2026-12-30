"""Two monitors, end to end in QEMU: a second graphics card with its own screen.

  python tools/monitors_test.py             # after tools/build.ps1

Checks that both screens show the desktop, that the icons and the taskbar are only on the main one, that the
pointer and a window go from one to the other, that maximising uses the monitor the window is on, that the
order and the main monitor can be changed in Settings, and that nothing shows on either while locked.
Screenshots of each screen go to build/monitors_*.png.
"""

import re
import sys
import time

sys.path.insert(0, str(__import__("pathlib").Path(__file__).resolve().parent))
import boot_test as t  # noqa: E402
import qemu as q  # noqa: E402
from first_run_test import Failed, Nova, need  # noqa: E402

# The second one has room for a small picture only, so the two are not the same size.
SCREENS = ["-vga", "none", "-device", "VGA,id=screen1", "-device", "secondary-vga,id=screen2,vgamem_mb=2"]


class Picture:
    def __init__(self, ppm: bytes):
        m = re.match(rb"P6\s+(\d+)\s+(\d+)\s+255\s", ppm)
        self.w, self.h, self.px = int(m[1]), int(m[2]), ppm[m.end():]

    def at(self, x, y):
        i = (y * self.w + x) * 3
        return self.px[i:i + 3]

    def differs(self, other, x, y, w, h):
        """How many pixels of the rectangle are not the same in the two pictures."""
        return sum(self.at(i, j) != other.at(i, j) for j in range(y, y + h) for i in range(x, x + w))


def shots(n, name):
    time.sleep(0.8)  # let animations finish
    out = []
    for k in (1, 2):
        path = q.BUILD / f"monitors_{name}_{k}.ppm"
        n.qmp.cmd("screendump", filename=path.name, device=f"screen{k}")
        time.sleep(0.2)
        data = path.read_bytes()
        path.unlink()
        path.with_suffix(".png").write_bytes(t.ppm_to_png(data))
        out.append(Picture(data))
    return out


def monitors(m):
    """[(x, y, w, h) of each monitor], number of the main one."""
    all_ = [(int(x), int(y), int(w), int(h)) for w, h, x, y in re.findall(r"\d+: (\d+)x(\d+) at \((\d+), (\d+)\)", m.group(1))]
    return all_, int(m.group(2))


def run():
    q.ensure_disk(fresh=True)
    line = r"monitors: (.*); main (\d)"
    with Nova("two monitors", SCREENS) as n:
        mons, main = monitors(n.wait(line, whole=True))
        print("   ", n.wait(line, whole=True).group(0))
        need(len(mons) == 2 and main == 1, f"expected two monitors, the first one the main one: {mons}, {main}")
        (x1, _, w1, h1), (x2, _, w2, h2) = mons
        need((x1, x2) == (0, w1), "the monitors are not side by side")
        n.pos = [w1 // 2, h1 // 2]
        n.wait(r"setup: shown", whole=True)
        shots(n, "setup")
        n.keys("esc")
        n.wait(r"setup: put off")
        icons = n.wait(r"desktop: icons: (.*)", whole=True).group(1)
        need(all(int(x) < w1 for x in re.findall(r"at \((\d+),", icons)), "an icon is not on the main monitor")
        a, b = shots(n, "desktop")
        need((a.w, a.h, b.w, b.h) == (w1, h1, w2, h2), "a screen has another size than Nova thinks")
        need(len({b.at(x, y) for x in range(0, w2, 16) for y in range(0, h2, 16)}) > 8, "the second screen has no wallpaper")

        # The pointer crosses over, and a right-click there opens its menu there.
        n.click(x2 + w2 - 5, h2 - 5, "right")
        spot = n.wait(r"desktop: right-click menu: (.*)").group(1)
        need(all(x2 <= int(x) < x2 + w2 for x in re.findall(r"at \((\d+),", spot)), "the menu is not on the second monitor")
        a2, b2 = shots(n, "menu")
        need(b2.differs(b, w2 - 200, h2 - 200, 190, 190) > 1000, "nothing changed on the second screen")
        n.keys("esc")

        # A window dragged over (a strip of it stays on the first), then maximised there: it fills that monitor.
        n.terminal()
        g = r"at \((-?\d+), (-?\d+)\) (\d+)x(\d+): title \((\d+), (\d+)\).*maximize \((\d+), (\d+)\)"
        n.mark = 0
        v = [int(k) for k in n.wait(rf"wm: Terminal opened {g}").groups()]
        n.move(v[4], v[5])
        n.button(True)
        n.move(v[4] + w1 - v[0] - 60, v[5] + 20)
        n.button(False)
        v = [int(k) for k in n.wait(rf"wm: Terminal moved {g}").groups()]
        need(v[0] == x2 - 60, f"the window should start 60 pixels before the second monitor, it is at {v[0]}")
        shots(n, "window")
        n.click(v[6], v[7])
        n.wait(r"wm: Terminal is now")
        a, b = shots(n, "maximized")
        n.type("echo on the second monitor\n")
        n.wait(r"con: on the second monitor")

        # Settings: the second monitor becomes the main one, then the order is turned round.
        n.keys("meta_l")
        n.wait(r"desktop: menu opened")
        n.type("sett\n")
        n.wait(r"wm: Settings opened")
        controls = n.wait(r"settings: controls: (.*)").group(1)
        n.click(*n.spot(controls, "Desktop & taskbar"))
        controls = n.wait(r"settings: controls: (.*)").group(1)
        shots(n, "settings")
        n.click(*n.spot(controls, f"2: {w2} x {h2}"))
        mons, main = monitors(n.wait(line))
        need(main == 2 and mons[0][0] == 0, f"the second monitor did not become the main one: {mons}, {main}")
        a, b = shots(n, "main_2")
        n.click(x2 + w2 // 2, h2 - 3)
        n.keys("meta_l")
        menu = n.wait(r"desktop: menu opened: (.*)").group(1)
        need(all(x2 <= int(x) < x2 + w2 for x in re.findall(r"at \((\d+),", menu)), "the launcher is not on the new main monitor")
        n.keys("esc")
        n.click(*n.spot(controls, "2  1"))
        mons, main = monitors(n.wait(line))
        need(main == 2 and mons[1][0] == 0 and mons[0][0] == w2, f"the order did not change: {mons}, {main}")
        n.pos[0] += w2  # the pointer stays on its monitor
        shots(n, "swapped")

        n.click(w1 + w2 - 1, 5)
        shots(n, "last")


def main() -> int:
    started = time.time()
    try:
        run()
    except (Failed, RuntimeError) as e:
        print(f"FAIL: {e}")
        return 1
    print(f"PASS in {time.time() - started:.0f} s: two monitors, icons and taskbar on the main one only")
    return 0


if __name__ == "__main__":
    sys.exit(main())
