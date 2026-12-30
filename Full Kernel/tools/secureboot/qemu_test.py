#!/usr/bin/env python3
"""Checks a signed stick (build/secureboot-esp) in QEMU on Windows: does shim accept our NovaBoot?

The real, Microsoft-signed shim from the stick runs and makes its real decision. Three boots, at the
same time:

  1. our key not enrolled:                      shim must refuse NovaBoot
  2. our key enrolled (what MokManager does):   Nova must start, all the way to READY
  3. enrolled, NovaBoot changed after signing:  shim must refuse it

What this does NOT check: the firmware's own check of shim. Firmware that enforces Secure Boot needs
SMM, which QEMU has only with KVM (Linux) or its software emulator (crashes on the main PC, see
tools/qemu.py). So the firmware here is the plain one, and the variables that say "Secure Boot is on"
are written into its variable store beforehand; shim reads them and enforces. qemu-test.sh does the
whole chain on Linux. shim itself is never changed by us, so its own signature stays Microsoft's.

usage: qemu_test.py [STICK_FOLDER]
"""
import re
import shutil
import struct
import subprocess
import sys
import time
import uuid
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
import qemu as q  # noqa: E402

WORK = q.ROOT / "build" / "sb-test"
SECONDS = 60

GLOBAL = uuid.UUID("8be4df61-93ca-11d2-aa0d-00e098032b8c")
SHIM = uuid.UUID("605dab50-e046-4300-abb6-3dd810dd8b23")
X509 = uuid.UUID("a5c059a1-94e4-4aa7-87b5-ab155c2bf072")
AUTH_STORE = uuid.UUID("aaf32c78-947b-439a-a180-2e144ec37792")
NV, BS, RT = 1, 2, 4

REFUSED = r"Verification failed|Security Violation|MokManager|Shim UEFI key management"
DONE = REFUSED + r"|NOVA KERNEL READY|NOVA KERNEL PANIC|cannot start Nova"


def variable(name: str, vendor: uuid.UUID, attributes: int, data: bytes) -> bytes:
    """One entry of edk2's authenticated variable store."""
    label = name.encode("utf-16-le") + b"\0\0"
    head = struct.pack("<HBBIQ16xIII", 0x55AA, 0x3F, 0, attributes, 0, 0, len(label), len(data))
    entry = head + vendor.bytes_le + label + data
    return entry + b"\xff" * (-len(entry) % 4)


def variable_store(template: bytes, entries: list[bytes]) -> bytes:
    """The firmware's empty variable file with `entries` in it."""
    store = bytearray(template)
    start = struct.unpack_from("<H", store, 0x30)[0]  # the volume header's length
    if store[start:start + 16] != AUTH_STORE.bytes_le:
        raise SystemExit("the firmware's variable file has an unknown format")
    first = start + 28
    blob = b"".join(entries)
    if set(store[first:first + len(blob)]) != {0xFF}:
        raise SystemExit("the firmware's variable file is not empty")
    store[first:first + len(blob)] = blob
    return bytes(store)


def enrolled(cert: bytes) -> bytes:
    """MokList as MokManager writes it: one X.509 certificate (DER)."""
    body = SHIM.bytes_le + cert
    return variable("MokList", SHIM, NV | BS, X509.bytes_le + struct.pack("<III", 28 + len(body), 0, len(body)) + body)


def tamper(path: Path) -> None:
    """Changes one byte of the program's code."""
    d = bytearray(path.read_bytes())
    pe = struct.unpack_from("<I", d, 0x3C)[0]
    first = pe + 24 + struct.unpack_from("<H", d, pe + 20)[0]
    d[struct.unpack_from("<I", d, first + 20)[0] + 0x100] ^= 0xFF
    path.write_bytes(d)


def start(qemu: Path, name: str, stick: Path, entries: list[bytes], change: bool = False):
    folder = WORK / name
    shutil.copytree(stick, folder / "esp")  # a copy: QEMU's FAT drive is writable
    if change:
        tamper(folder / "esp/EFI/BOOT/grubx64.efi")
    share = qemu.parent / "share"
    shutil.copyfile(share / "edk2-x86_64-code.fd", folder / "code.fd")
    (folder / "vars.fd").write_bytes(variable_store((share / "edk2-i386-vars.fd").read_bytes(), entries))
    process = subprocess.Popen(
        [str(qemu), "-machine", "q35", "-accel", q.accel(), "-m", "512M", "-smp", "2",
         "-drive", "if=pflash,format=raw,unit=0,readonly=on,file=code.fd",
         "-drive", "if=pflash,format=raw,unit=1,file=vars.fd",
         "-drive", "format=raw,file=fat:rw:esp",
         "-nic", "none", "-display", "none", "-serial", "file:serial.log", "-no-reboot"],
        cwd=folder, stdout=subprocess.DEVNULL, stderr=(folder / "qemu.txt").open("wb"))
    return process, folder / "serial.log"


def text(log: Path) -> str:
    return log.read_bytes().decode("latin-1") if log.exists() else ""


def main() -> int:
    stick = Path(sys.argv[1] if len(sys.argv) > 1 else q.ROOT / "build/secureboot-esp").resolve()
    cert = (stick / "nova-mok.der").read_bytes()
    qemu = q.find_qemu()
    if WORK.exists():
        shutil.rmtree(WORK)

    on = [variable("SecureBoot", GLOBAL, NV | BS | RT, b"\1"), variable("SetupMode", GLOBAL, NV | BS | RT, b"\0")]
    boots = {
        "nokey": start(qemu, "nokey", stick, on),
        "key": start(qemu, "key", stick, on + [enrolled(cert)]),
        "tampered": start(qemu, "tampered", stick, on + [enrolled(cert)], change=True),
    }
    try:
        end = time.time() + SECONDS
        while time.time() < end and not all(re.search(DONE, text(log)) for _, log in boots.values()):
            time.sleep(0.5)
        time.sleep(2)  # anything that still follows
    finally:
        for process, _ in boots.values():
            process.kill()
            process.wait()

    good = True

    def check(what: str, name: str, must: str, must_not: str) -> None:
        nonlocal good
        log = text(boots[name][1])
        ok = bool(re.search(must, log)) and not re.search(must_not, log)
        good &= ok
        print(f"{'PASS' if ok else 'FAIL'}: {what}" + ("" if ok else f" (see {boots[name][1]})"))

    started = r"NovaBoot [0-9]"
    check("without our key, shim refuses NovaBoot", "nokey", REFUSED, started)
    check("with our key enrolled, NovaBoot starts and sees Secure Boot on", "key", r"Secure Boot: ON", REFUSED + "|cannot start Nova")
    check("... all the way to the kernel", "key", r"NOVA KERNEL READY", r"NOVA KERNEL PANIC")
    check("a NovaBoot changed after signing is refused", "tampered", REFUSED, started)
    return 0 if good else 1


if __name__ == "__main__":
    sys.exit(main())
