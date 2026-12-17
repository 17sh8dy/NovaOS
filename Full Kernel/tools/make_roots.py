"""Turns a PEM bundle of root certificates into crates/tls/roots.bin (each
certificate as a 2-byte big-endian length followed by its DER).

  python -I tools/make_roots.py [bundle.pem]

The default is the Mozilla root list that Git for Windows ships. These are the
authorities Nova trusts for https, so only use a list from a source you trust,
and rebuild it now and then (roots are added and withdrawn)."""

import base64
import pathlib
import re
import sys

source = pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else r"C:\Program Files\Git\mingw64\etc\ssl\certs\ca-bundle.crt")
text = source.read_text(encoding="utf-8", errors="replace")
blocks = re.findall(r"-----BEGIN CERTIFICATE-----(.*?)-----END CERTIFICATE-----", text, re.S)
out = bytearray()
for block in blocks:
    der = base64.b64decode("".join(block.split()))
    out += len(der).to_bytes(2, "big") + der
target = pathlib.Path(__file__).resolve().parent.parent / "crates" / "tls" / "roots.bin"
target.write_bytes(out)
print(f"{len(blocks)} root certificates from {source} -> {target} ({len(out)} bytes)")
