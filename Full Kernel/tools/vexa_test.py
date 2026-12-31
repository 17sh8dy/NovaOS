"""Vexa, the browser, end to end in QEMU: a small web site on this PC, and pages that try to cause trouble.

  python tools/vexa_test.py                 # after tools/build.ps1
  python tools/vexa_test.py --internet      # real sites too (example.com, a search, Wikipedia); needs a connection

Screenshots go to build/first_vexa_*.png.
"""

import gzip
import http.server
import re
import sys
import threading
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import qemu as q  # noqa: E402
from first_run_test import Failed, Nova, need  # noqa: E402
from shell_test import png  # noqa: E402

SEEN = []

HOME = """<!doctype html><title>Home &amp; garden</title><link rel=stylesheet href=/style.css>
<nav><a href="/two">Second page</a> <a href="/old">Moved page</a></nav><h1>Welcome</h1>
<p class=hidden>THIS MUST NOT SHOW</p><script>document.write("NOR THIS")</script>
<p>Caf\u00e9 text with a <b>bold</b> word and a picture: <img src="/red.png" alt="red"></p>
<table border=1><tr><th>Name<th>Size<tr><td>Kernel<td>3 MB</table>
<form action="/find"><input name=q><input type=checkbox name=deep> <select name=o><option>new<option>old</select> <input type=submit name=go value=Find></form>"""


class Site(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def answer(self, body, kind="text/html; charset=utf-8", status=200, **head):
        body = body.encode() if isinstance(body, str) else body
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        for k, v in head.items():
            self.send_header(k.replace("_", "-"), v)
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        SEEN.append((self.path, dict(self.headers)))
        p = self.path.split("?")[0]
        if p == "/":
            self.answer(gzip.compress(HOME.encode()), Content_Encoding="gzip")
        elif p == "/style.css":
            self.answer(":root{--main:#0a7a3c} body{background:#f2f7ee} h1{color:var(--main)} .hidden{display:none} nav{display:flex;gap:20px}", "text/css")
        elif p == "/red.png":
            self.answer(png(60, 40, lambda x, y: (255, 0, 0)), "image/png")
        elif p == "/two":
            self.answer("<title>Two</title><h1>Second</h1>" + "<p>filler</p>" * 80 + "<h2 id=end>The end</h2><p>last words</p>")
        elif p == "/old":
            self.answer("", status=302, Location="/two#end")
        elif p == "/loop":
            self.answer("", status=302, Location="/loop")
        elif p == "/find":
            self.answer(f"<title>Found</title><p>You asked: {self.path.split('?')[-1].replace('&', '+')}")
        elif p == "/plain":
            self.answer("a <b> c\n  indented", "text/plain")
        elif p == "/file":
            self.answer(b"PK\x03\x04" + bytes(5000), "application/zip")
        elif p == "/deep":
            self.answer("<title>Deep</title>" + "<div><table><tr><td>" * 9000 + "bottom")
        elif p == "/liar.png":
            head = bytearray(png(8, 8, lambda x, y: (1, 2, 3)))
            head[16:24] = (7000).to_bytes(4, "big") * 2
            self.answer(bytes(head), "image/png")
        elif p == "/bad":
            self.answer("<title>Bad</title><img src=/liar.png><img src=/none.png><img src=/plain><p style='width:-9em;margin:99999999px'>still here</p><a href='javascript:1'>x</a>")
        else:
            self.answer("<title>Nothing</title>not here", status=404)


def shown(n, seconds=25):
    """Waits until a page is there, and returns the line that says where its links are."""
    n.wait(r"vexa: \S+ shown after", seconds)
    line = n.wait(r"vexa: at (.*)").group(1)
    return line


def run(internet):
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Site)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    site = f"http://10.0.2.2:{server.server_port}"
    host = site[7:]
    q.ensure_disk(fresh=True)

    def visit(n, path, seconds=25):
        n.chord("ctrl", "l")
        n.type(f"{host}{path}\n")
        n.wait(rf"vexa: opening {re.escape(site)}")
        return shown(n, seconds=seconds)

    with Nova("a small web site", net=True) as n:
        n.wait(r"setup: shown", whole=True)
        n.keys("esc")
        n.wait(r"setup: put off")
        n.wait(r"net: .*10\.0\.2\.15", 30, whole=True)
        icons = re.findall(r"desktop: icons: (.*)", n.log())[-1]
        x, y = n.spot(icons, "Vexa")
        for _ in range(2):
            n.click(x, y)
        n.wait(r"wm: Vexa opened")
        n.wait(r"vexa: at vexa:start: ")
        n.shot("vexa_start")
        line = visit(n, "/")
        need("[Second page]" in line and "<q>" in line, f"links and fields: {line}")
        n.wait(r"vexa: 1 pictures shown")
        line = n.wait(r"vexa: at (.*)").group(1)
        agent = SEEN[0][1].get("User-Agent", "")
        need("Vexa/" in agent and "Cookie" not in SEEN[0][1], f"what Vexa says about itself: {agent}")
        n.shot("vexa_home")
        # A form.
        n.click(*n.spot(line, "<q>"))
        n.type("two words")
        n.click(*n.spot(line, "<deep>"))
        n.click(*n.spot(line, "<o>"))
        n.click(*n.spot(line, "<go>"))
        shown(n)
        need(SEEN[-1][0] == "/find?q=two+words&deep=on&o=old&go=Find", f"the form sent {SEEN[-1][0]}")
        # Back, a link, a redirect to a place in the middle of a page.
        n.click(*n.spot(line, "back"))
        line = shown(n)
        n.click(*n.spot(line, "[Moved page]"))
        shown(n)
        n.shot("vexa_moved")
        need(n.log().rfind("/two#end:") > 0, "the redirect kept its place on the page")
        # Things that are not pages, or not nice.
        visit(n, "/plain")
        visit(n, "/file")
        n.shot("vexa_file")
        visit(n, "/nothing-here")
        visit(n, "/bad")
        n.wait(r"vexa: picture .*/liar\.png: too large")
        visit(n, "/deep", 60)
        n.chord("ctrl", "l")
        n.type(f"{host}/loop\n")
        n.wait(r"vexa: .*without end", 30)
        n.shot("vexa_loop")
        # A bookmark, tabs, the same page in a smaller window.
        line = visit(n, "/two")
        n.click(*n.spot(line, "star"))
        n.wait(r"vexa: 5 bookmarks stored")
        n.chord("ctrl", "t")
        line = n.wait(r"vexa: at vexa:start: (.*)").group(1)
        need("[Two]" in line, f"the bookmark is missing in the new tab: {line}")
        n.shot("vexa_tabs")
        n.click(*n.spot(line, "tab 1"))
        n.wait(r"vexa: at \S+/two: ")
        n.chord("ctrl", "w")
        # From the shell.
        n.keys("meta_l")
        n.wait(r"desktop: menu opened")
        n.type("term\n")
        n.wait(r"wm: Terminal opened")
        n.type(f"open {site}/plain\n")
        shown(n)
        if internet:
            for what, title in [("example.com", "example"), ("nova kernel", "search"), ("en.wikipedia.org/wiki/Kernel_(operating_system)", "wiki"), ("news.ycombinator.com", "news")]:
                n.chord("ctrl", "l")
                n.type(what + "\n")
                print("   ", n.wait(r"vexa: (\S+ shown after.*)", 60).group(1))
                time.sleep(5)
                n.shot(f"vexa_{title}")


def main() -> int:
    started = time.time()
    try:
        run("--internet" in sys.argv)
    except (Failed, RuntimeError) as e:
        print(f"FAIL: {e}")
        return 1
    print(f"PASS in {time.time() - started:.0f} s: Vexa opens pages, forms, pictures and tabs, and survives bad ones")
    return 0


if __name__ == "__main__":
    sys.exit(main())
