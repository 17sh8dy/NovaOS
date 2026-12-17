"""Checks Nova's TLS client against local OpenSSL servers (through Python's ssl)
with certificates made for the occasion: the good ones must connect, the bad ones
must be refused for the right reason.

  python tools/test_tls.py              # run the checks
  python tools/test_tls.py --testdata   # also refresh crates/tls/testdata (public certificates only)

Needs `openssl` on the PATH (Git for Windows has it). No private key is kept."""

import pathlib
import shutil
import socket
import ssl
import subprocess
import sys
import tempfile
import threading

ROOT = pathlib.Path(__file__).resolve().parent.parent
RSA = ["-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:2048"]
RSA4096 = ["-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:4096"]
P256 = ["-algorithm", "EC", "-pkeyopt", "ec_paramgen_curve:P-256"]
P384 = ["-algorithm", "EC", "-pkeyopt", "ec_paramgen_curve:P-384"]


def openssl(*args):
    subprocess.run(["openssl", *map(str, args)], check=True, capture_output=True)


class Pki:
    def __init__(self, directory: pathlib.Path):
        self.dir = directory

    def make(self, name, key, issuer=None, ext=(), digest="sha256", expired=False, pss=False):
        """A certificate `name`, signed by `issuer` (itself if None)."""
        keyfile, cert = self.dir / f"{name}.key", self.dir / f"{name}.pem"
        openssl("genpkey", *key, "-out", keyfile)
        extfile = self.dir / f"{name}.ext"
        extfile.write_text("".join(f"{line}\n" for line in ext))
        csr = self.dir / f"{name}.csr"
        openssl("req", "-new", "-key", keyfile, "-subj", f"/CN={name}", "-out", csr)
        when = ["-not_before", "20000101000000Z", "-not_after", "20010101000000Z"] if expired else ["-days", "36500"]
        signer = ["-signkey", keyfile] if issuer is None else ["-CA", self.dir / f"{issuer}.pem", "-CAkey", self.dir / f"{issuer}.key"]
        padding = ["-sigopt", "rsa_padding_mode:pss", "-sigopt", "rsa_pss_saltlen:digest"] if pss else []
        openssl("x509", "-req", "-in", csr, *signer, *when, f"-{digest}", *padding, "-extfile", extfile, "-out", cert)
        openssl("x509", "-in", cert, "-outform", "DER", "-out", self.dir / f"{name}.der")

    def chain(self, leaf, *issuers):
        path = self.dir / f"{leaf}.chain.pem"
        path.write_text("".join((self.dir / f"{n}.pem").read_text() for n in (leaf, *issuers)))
        return path


CA = ["basicConstraints=critical,CA:TRUE", "keyUsage=critical,keyCertSign,cRLSign"]


def leaf(names="DNS:localhost,IP:127.0.0.1"):
    return ["basicConstraints=CA:FALSE", "keyUsage=critical,digitalSignature", "extendedKeyUsage=serverAuth", f"subjectAltName={names}"]


def build(pki: Pki):
    pki.make("root", RSA4096, ext=CA, digest="sha384")
    pki.make("root-ec", P384, ext=CA, digest="sha384")
    pki.make("other-root", P256, ext=CA)
    pki.make("inter", RSA, "root", CA + ["basicConstraints=critical,CA:TRUE,pathlen:0"][:0])
    pki.make("inter-ec", P256, "root-ec", CA, digest="sha384")
    pki.make("constrained", P256, "root", CA + ["nameConstraints=critical,permitted;DNS:example.com"])
    pki.make("rsa", RSA, "inter", leaf())
    pki.make("rsa-pss-signed", RSA, "inter", leaf(), digest="sha512", pss=True)
    pki.make("p256", P256, "inter-ec", leaf(), digest="sha256")
    pki.make("p384", P384, "inter-ec", leaf(), digest="sha384")
    pki.make("expired", P256, "inter-ec", leaf(), expired=True)
    pki.make("wrong-name", P256, "inter-ec", leaf("DNS:other.test,DNS:*.localhost"))
    pki.make("untrusted", P256, "other-root", leaf())
    pki.make("selfsigned", P256, None, leaf())
    pki.make("under-leaf", P256, "p256", leaf())
    pki.make("outside-constraint", P256, "constrained", leaf())
    pki.make("sha1", RSA, "inter", leaf(), digest="sha1")


# (certificate, its issuers as sent, name to connect to, expected start of the output)
CASES = [
    ("rsa", ["inter"], "localhost", "OK HTTP/1.1 200"),
    ("rsa-pss-signed", ["inter"], "localhost", "OK HTTP/1.1 200"),
    ("p256", ["inter-ec"], "localhost", "OK HTTP/1.1 200"),
    ("p384", ["inter-ec"], "127.0.0.1", "OK HTTP/1.1 200"),
    ("expired", ["inter-ec"], "localhost", "FAIL the certificate has expired"),
    ("wrong-name", ["inter-ec"], "localhost", "FAIL the certificate is for a different name"),
    ("untrusted", ["other-root"], "localhost", "FAIL the certificate is not signed by an authority"),
    ("selfsigned", [], "localhost", "FAIL the certificate is not signed by an authority"),
    ("p256", [], "localhost", "FAIL the certificate is not signed by an authority"),
    ("under-leaf", ["p256", "inter-ec"], "localhost", "FAIL a certificate in the chain is not allowed"),
    ("outside-constraint", ["constrained"], "localhost", "FAIL the authority may not vouch"),
]


def serve(context, stop):
    listener = socket.create_server(("127.0.0.1", 0))
    listener.settimeout(0.2)

    def one(conn):
        try:
            with context.wrap_socket(conn, server_side=True) as tls:
                tls.settimeout(5)
                tls.recv(4096)
                body = b"x" * 100_000
                tls.sendall(b"HTTP/1.1 200 OK\r\nContent-Length: %d\r\n\r\n%s" % (len(body), body))
                tls.unwrap()
        except (OSError, ValueError):
            pass

    def loop():
        while not stop.is_set():
            try:
                conn, _ = listener.accept()
            except TimeoutError:
                continue
            threading.Thread(target=one, args=(conn,), daemon=True).start()
        listener.close()

    threading.Thread(target=loop, daemon=True).start()
    return listener.getsockname()[1]


def qemu_pki(directory: pathlib.Path):
    """Keys and certificates for boot_test.py's https checks: the guest reaches the
    host as 10.0.2.2. Throwaway, and only under build/ (never in the repository)."""
    directory.mkdir(parents=True, exist_ok=True)
    pki = Pki(directory)
    pki.make("root-ec", P384, ext=CA, digest="sha384")
    pki.make("inter-ec", P256, "root-ec", CA, digest="sha384")
    pki.make("server", P256, "inter-ec", leaf("IP:10.0.2.2"))
    pki.make("selfsigned", P256, None, leaf("IP:10.0.2.2"))
    pki.chain("server", "inter-ec")
    pki.chain("selfsigned")
    print(f"test certificates in {directory}")


def main() -> int:
    if "--pki" in sys.argv:
        qemu_pki(pathlib.Path(sys.argv[sys.argv.index("--pki") + 1]).resolve())
        return 0
    subprocess.run(["cargo", "build", "-q", "--release", "-p", "nova-tls", "--example", "get"], cwd=ROOT, check=True)
    client = next(p for p in (ROOT / "target/release/examples").glob("get*") if p.suffix in ("", ".exe"))
    failures = 0
    with tempfile.TemporaryDirectory() as tmp:
        pki = Pki(pathlib.Path(tmp))
        build(pki)
        roots = {"root": pki.dir / "root.der", "root-ec": pki.dir / "root-ec.der"}
        stop = threading.Event()

        def case(name, chain, host, expect, label=None, setup=None):
            nonlocal failures
            context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            if name != "sha1":
                context.load_cert_chain(pki.chain(name, *chain), pki.dir / f"{name}.key")
            if setup:
                setup(context)
            port = serve(context, stop)
            # Which of our two roots to trust: the one the certificate descends from.
            root = roots["root-ec" if "inter-ec" in chain else "root"]
            out = subprocess.run([client, host, str(port), root], capture_output=True, text=True, timeout=30).stdout.strip()
            ok = out.startswith(expect)
            failures += not ok
            print(f"{'ok  ' if ok else 'FAIL'} {label or name:22} {out}")

        for name, chain, host, expect in CASES:
            case(name, chain, host, expect)

        def old(context):
            context.maximum_version = ssl.TLSVersion.TLSv1_2

        case("p256", ["inter-ec"], "localhost", "FAIL ", "TLS 1.2 only", old)

        def asks(context):
            context.verify_mode = ssl.CERT_OPTIONAL
            context.load_verify_locations(pki.dir / "root.pem")

        case("p256", ["inter-ec"], "localhost", "OK HTTP/1.1 200", "asks for client cert", asks)
        stop.set()

        if "--testdata" in sys.argv:
            target = ROOT / "crates/tls/testdata"
            target.mkdir(exist_ok=True)
            for n in ["root", "root-ec", "inter", "inter-ec", "constrained", "rsa", "rsa-pss-signed", "p256", "p384", "expired", "wrong-name",
                      "untrusted", "other-root", "selfsigned", "under-leaf", "outside-constraint", "sha1"]:
                shutil.copy(pki.dir / f"{n}.der", target / f"{n}.der")
            print(f"wrote {target}")
    print("all TLS checks passed" if not failures else f"{failures} TLS check(s) FAILED")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
