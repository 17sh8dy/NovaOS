"""The shell, one's own commands, own backgrounds, and what cannot be deleted, end to end in QEMU.

  python tools/shell_test.py                # after tools/build.ps1

It uses its own copy of the boot volume, with a picture and commands in
NOVA\\Pictures and NOVA\\Commands, the way a user puts them on the stick. Screenshots go to build/shell_*.png.
"""

import os
import re
import shutil
import struct
import sys
import tempfile
import time
import zlib
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

SHOTS = Path(os.environ.get("NOVA_BUILD") or Path(__file__).resolve().parent.parent / "build")


def png(w, h, at):
    raw = b"".join(b"\0" + b"".join(bytes(at(x, y)) for x in range(w)) for y in range(h))
    chunk = lambda k, d: struct.pack(">I", len(d)) + k + d + struct.pack(">I", zlib.crc32(k + d))
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")


def prepare() -> Path:
    """A build folder of our own with files dropped into the boot volume."""
    own = Path(tempfile.mkdtemp(prefix="shelltest_", dir=SHOTS))
    shutil.copytree(SHOTS / "firmware", own / "firmware") if (SHOTS / "firmware").is_dir() else None
    shutil.copytree(SHOTS / "esp", own / "esp")
    pictures, commands = own / "esp/NOVA/Pictures", own / "esp/NOVA/Commands"
    pictures.mkdir(exist_ok=True)
    commands.mkdir(exist_ok=True)
    (pictures / "background.png").write_bytes(png(320, 200, lambda x, y: (250, 20, 30) if x < 160 else (20, 40, 250)))
    (pictures / "Green Field.png").write_bytes(png(64, 48, lambda x, y: (10, 200, 40)))
    (pictures / "broken.png").write_bytes(b"\x89PNG\r\n\x1a\nnot a picture")
    (commands / "hello-from-stick.txt").write_bytes(b"\xef\xbb\xbf# made in Notepad\r\nfor n in $@; do\r\n  echo \"hello $n\"\r\ndone\r\n")
    (commands / "startup").write_bytes(b"started=yes\n")
    return own


def run(own):
    import first_run_test as f
    import qemu as q
    from monitors_test import Picture
    need = f.need

    def pixel(n, x, y):
        time.sleep(0.8)
        n.qmp.cmd("screendump", filename="now.ppm")
        time.sleep(0.2)
        p = Picture((own / "now.ppm").read_bytes())
        return tuple(p.at(x, y))

    def shot(n, name):
        n.shot(name)
        shutil.copy(own / f"first_{name}.png", SHOTS / f"shell_{name}.png")

    def say(n, command, *expect):
        """Types a command and waits for these lines, in this order."""
        n.type(command + "\n")
        for e in expect:
            n.wait(rf"con: {e}\n")

    q.ensure_disk(fresh=True)
    with f.Nova("a stick with pictures and commands") as n:
        n.wait(r"files: /pictures/background\.png from the boot volume", whole=True)
        n.wait(r"background: /pictures/background\.png \(320x200\)", whole=True)
        n.wait(r"setup: shown", whole=True)
        n.keys("esc")
        n.wait(r"setup: put off")
        left, right = pixel(n, 200, 600), pixel(n, 1200, 300)
        need(left[0] > 200 and right[2] > 200, f"the picture is not the background: {left} {right}")
        shot(n, "background")
        n.terminal()
        # The language.
        say(n, "echo a  'b  c' | wc", "1 lines, 3 words, 7 bytes")
        say(n, "n=5; echo $((n * 2 + 1)) $started", "11 yes")
        say(n, "hello-from-stick you 'all of us'", "hello you", "hello all", "hello of", "hello us")
        say(n, "seq 5 | sort -r | head -2 > /tmp/top; cat /tmp/top", "5", "4")
        say(n, "mem | grep heap | cut 1", "heap:")
        say(n, "for f in /pictures/*.png; do echo \"<$f>\"; done", "</pictures/Green Field.png>", "</pictures/background.png>", "</pictures/broken.png>")
        say(n, "if test -e /nope; then", r"nova> if test -e /nope; then")
        say(n, "echo yes; else", "  ... echo yes; else")
        say(n, "echo no; fi", "no")
        say(n, "echo \"$(date | wc)\" && cat /nope || echo failed", "1 lines, .*", "cat: /nope: no such file or directory", "failed")
        say(n, "def big sort -rn $1 | head -1", "big is a command now .*")
        say(n, "seq 30 > /tmp/n; big /tmp/n", "30")
        say(n, "calc '2 ^ 10 / 3'", r"341\.333333333")
        # A loop without an end, and Ctrl+C.
        n.type("while true; do sleep 50; done\n")
        time.sleep(1)
        n.chord("ctrl", "c")
        n.wait(r"con: \^C")
        # Tab: a command, then a path with a blank in it.
        n.type("hello-f")
        n.keys("tab")
        n.type("x\n")
        n.wait(r"con: hello x\n")
        n.type("stat /pic")
        n.keys("tab")
        n.type("Gr")
        n.keys("tab", "ret")
        n.wait(r"con: /pictures/Green Field\.png: \d+ bytes")
        # Files.
        say(n, "mkdir /documents/a /documents/b; echo text > '/documents/a/one two'", "nova> .*")
        say(n, "mv /documents/a /documents/b; tree /documents", "/documents", "`- b/", "   `- a/", "      `- one two", "2 folders, 1 files")
        say(n, "del '/documents/b/a/one two'; trash", "  one two +from /documents/b/a/one two")
        say(n, "trash empty; rm -r /documents/b; ls /documents | wc", "deleted 1 item for good", "0 lines.*")
        # What has to stay.
        for path in ["/system", "/documents", "/pictures", "/commands", "/trash", "/bin", "/tmp"]:
            for how in ["rm", "rm -r", "del"]:
                n.type(f"{how} {path}\n")
                n.wait(rf"con: {path}: .*(permission denied|cannot be deleted|invalid argument|already in the bin|mounted|protected by Nova)")
        say(n, "mv /system /documents/x", "/system: Nova needs this to run, so it cannot be moved")
        say(n, "rm -r /system/README.txt; ls /system | grep README | wc", ".*cannot be deleted", "1 lines.*")
        # The desktop from the shell.
        say(n, "screens", r"  1: 1280 x 800, starting at 0, 0 \(main\)", "What the firmware offered at the start:")
        n.type("setting accent violet\n")
        n.wait(r"settings: look Dark, accent \d")
        say(n, "setting accent", "accent = Violet")
        say(n, "setting accent plaid", "'plaid' is not something accent can be.*")
        n.type("background '/pictures/Green Field.png'\n")
        n.wait(r"background: /pictures/Green Field\.png \(64x48\)")
        now = pixel(n, 1200, 300)
        need(now[1] > 150 and now[0] < 60, f"the other picture is not shown: {now}")
        n.type("background /pictures/broken.png\n")
        n.wait(r"background: /pictures/broken\.png: ")
        n.wait(r"background: the wallpaper")
        shot(n, "broken")
        # Settings shows them; one click makes one the background.
        n.type("open settings\n")
        n.wait(r"wm: Settings opened")
        line = n.wait(r"settings: controls: (.*)").group(1)
        n.click(*n.spot(line, "Personalization"))
        n.wait(r"settings: controls: (.*)")
        n.move(800, 500)
        for _ in range(12):
            n.button(True, "wheel-down")
            n.button(False, "wheel-down")
        time.sleep(1)
        shot(n, "pictures")
        n.keys("esc")
        # Dragging a file from Files onto the desktop.
        n.keys("meta_l")
        n.wait(r"desktop: menu opened")
        n.type("term\n")
        n.wait(r"wm: Terminal opened")
        n.type("close settings; open /pictures\n")
        n.wait(r"wm: Files opened")
        shot(n, "files")
        rows = n.wait(r"files: rows: (.*)").group(1)
        n.move(*n.spot(rows, "background.png"))
        n.button(True)
        n.move(1200, 640)
        shot(n, "dragging")
        n.button(False)
        n.wait(r"desktop: /pictures/background\.png dropped")
        n.wait(r"background: /pictures/background\.png")
        # An app that can go, and one that cannot.
        icons = re.findall(r"desktop: icons: (.*)", n.log())[-1]
        n.click(*n.spot(icons, "Files"))
        n.keys("delete")
        n.wait(r"desktop: Files cannot be deleted")
        n.click(*n.spot(icons, "Notes"))
        n.keys("delete")
        n.wait(r"desktop: Notes deleted")
        shot(n, "deleted")
        n.keys("meta_l")
        menu = n.wait(r"desktop: menu opened: (.*)").group(1)
        need("Notes" not in menu and "Files" in menu and "Vexa" in menu, f"the launcher is wrong: {menu}")
        n.keys("esc")


def main() -> int:
    started = time.time()
    own = prepare()
    os.environ["NOVA_BUILD"] = str(own)  # before the other modules are loaded: they look at it
    import first_run_test as f
    try:
        run(own)
    except (f.Failed, RuntimeError) as e:
        print(f"FAIL: {e}")
        return 1
    finally:
        shutil.rmtree(own, ignore_errors=True)
    print(f"PASS in {time.time() - started:.0f} s: shell, own commands, own backgrounds, nothing crucial can be deleted")
    return 0


if __name__ == "__main__":
    sys.exit(main())
