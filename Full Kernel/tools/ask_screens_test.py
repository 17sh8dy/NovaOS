"""NovaBoot's question about lighting every monitor (NOVA\\ALLSCREENS.TXT), with two graphics cards in QEMU.

  tools/build.ps1 -ScreenTest unlit;  python tools/ask_screens_test.py unlit     # the attempt works
  tools/build.ps1 -ScreenTest hang;   python tools/ask_screens_test.py hang      # the driver never comes back
  tools/build.ps1 -ScreenTest gone;   python tools/ask_screens_test.py gone      # the picture is lost

Whatever the driver does: nothing happens without the M key, and a failed attempt ends in a restart after
which Nova starts normally.
"""

import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import boot_test as t  # noqa: E402
import qemu as q  # noqa: E402
from first_run_test import Failed, need  # noqa: E402
from monitors_test import SCREENS  # noqa: E402

QUESTION, READY = "Press M now", "desktop: ready"


def boot(key, seconds=75):
    """Starts Nova, answers the question with `key` (None: not at all). Returns (log, did the PC restart?)."""
    serial = q.BUILD / "serial.log"
    serial.unlink(missing_ok=True)
    port = t.free_port()
    args = q.base_args(q.find_qemu()) + SCREENS + ["-display", "none", "-serial", "file:serial.log", "-qmp", f"tcp:127.0.0.1:{port},server=on,wait=off"]
    proc = subprocess.Popen(args, cwd=q.BUILD, stdout=subprocess.DEVNULL, stderr=subprocess.STDOUT)
    try:
        qmp = t.Qmp(port, proc)
        end, asked = time.time() + seconds, False
        while time.time() < end:
            log = t.read_log(serial)
            if not asked and QUESTION in log:
                asked = True
                time.sleep(0.3)
                if key:
                    t.press(qmp, key)
            if READY in log:
                time.sleep(1)
                return t.read_log(serial), False
            if proc.poll() is not None:  # started with -no-reboot: a restart ends QEMU
                return log, True
            time.sleep(0.05)
        raise Failed("neither the desktop nor a restart; the log ends with:\n" + "\n".join(t.read_log(serial).splitlines()[-12:]))
    finally:
        proc.kill()
        proc.wait()


def run(what):
    q.ensure_disk(fresh=True)
    switch = q.BUILD / "esp" / "NOVA" / "ALLSCREENS.TXT"
    try:
        switch.unlink(missing_ok=True)
        log, restarted = boot(None)
        need(not restarted and QUESTION not in log and "connecting all" not in log, "without the file there must be no question")
        switch.write_text("")
        for key in (None, "x"):
            log, restarted = boot(key)
            need(not restarted and QUESTION in log and "connecting all" not in log, f"key {key}: the monitors must be left alone")
        log, restarted = boot("m")
        if what == "unlit":
            need(not restarted and "connecting all outputs: SUCCESS" in log and "monitors: 1:" in log and " 2: " in log.split("monitors: 1:")[1].splitlines()[0], "the second monitor was not lit")
        else:
            need(restarted, f"{what}: the PC should have restarted")
            need(READY not in log, f"{what}: the desktop came up without a picture")
            log, restarted = boot(None)
            need(not restarted, f"{what}: the start after the failed attempt is not a normal one")
    finally:
        switch.unlink(missing_ok=True)


def main() -> int:
    started, what = time.time(), sys.argv[1] if len(sys.argv) > 1 else "unlit"
    try:
        run(what)
    except (Failed, RuntimeError) as e:
        print(f"FAIL: {e}")
        return 1
    print(f"PASS in {time.time() - started:.0f} s: every monitor only when asked for ({what})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
