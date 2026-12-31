"""Builds the desktop's artwork: crates/gfx/ui_font.bin (proportional text) and crates/gfx/icons.bin.

* ui_font.bin: anti-aliased glyphs of Inter (SIL Open Font License) in the sizes and weights the desktop uses.
* icons.bin:   one-colour icon masks drawn from Lucide's vector icons (ISC licence).

Both licences are in crates/gfx/NOTICE-FONT.txt. The two .bin files are committed, so building Nova needs
neither Python, the font nor the icons. The sources are the ones the Tauri app in this repository already
uses, so run `pnpm install` in the repository root first, then:

    python tools/make_ui_art.py [--preview DIR]

It also writes crates/gfx/src/icon_names.rs (the `Icon` enum), so the enum and the file cannot drift apart.
"""
import json
import math
import pathlib
import re
import struct
import sys

from PIL import Image, ImageDraw, ImageFont

ROOT = pathlib.Path(__file__).resolve().parent.parent
MODULES = ROOT.parent / "node_modules"
INTER = MODULES / "@fontsource-variable" / "inter" / "files" / "inter-latin-wght-normal.woff2"
LUCIDE = MODULES / "lucide-react" / "dist" / "esm" / "icons"
GFX = ROOT / "crates" / "gfx"

# (pixel size, weight, characters) of each face at UI unit 1; every face is also made at twice the size.
ASCII = [chr(c) for c in range(0x20, 0x7F)]
# Only what fontsource's latin subset really has (checked below).
EXTRA = [chr(c) for c in range(0xA0, 0x100) if c != 0xAD] + list("\u0131\u0152\u0153\u2013\u2014\u2018\u2019\u201a\u201c\u201d\u201e\u2022\u2026\u2039\u203a\u20ac\u2122\u2191\u2193\u2212")
MONO = "C:/Windows/Fonts/DejaVuSansMono.ttf"  # the same one tools/make_font.py uses
FACES = [
    ("Small", 14, 450, ASCII + EXTRA),
    ("Body", 16, 450, ASCII + EXTRA),
    ("Strong", 16, 620, ASCII + EXTRA),
    ("Title", 22, 640, ASCII + EXTRA),
    ("Big", 34, 680, ASCII + EXTRA),
    ("Clock", 84, 300, list(" 0123456789:APMups")),
    ("Mono", 14, None, ASCII + EXTRA),
]
GAMMA = 0.88  # < 1 makes thin strokes a little heavier

ICON_SIZES = (14, 18, 22, 32)
ICONS = (
    "terminal folder notebook-pen calculator settings cpu trash-2 lock rotate-ccw globe search bell bell-off network x "
    "minus square copy chevron-left chevron-right chevron-down chevron-up check eye eye-off key-round shield shield-check "
    "user sun moon sun-moon palette image mouse-pointer keyboard hard-drive file-text file folder-open info triangle-alert "
    "sparkles gauge layout-grid accessibility clock arrow-left arrow-right arrow-up power panel-bottom pencil refresh-cw "
    "circle-check undo-2 app-window monitor zap plus rocket circle-user compass house star"
).split()


def build_font(preview):
    out = bytearray()
    faces = [(n, px * k, w, chars) for (n, px, w, chars) in FACES for k in (1, 2)]
    out += struct.pack("<H", len(faces))
    head_at = len(out)
    out += b"\0" * (12 * len(faces))
    for i, (name, px, weight, chars) in enumerate(faces):
        font = ImageFont.truetype(str(INTER) if weight else MONO, px)
        if weight:
            font.set_variation_by_axes([weight])
        ascent, descent = font.getmetrics()
        table = bytearray()
        blob = bytearray()
        table_at = len(out)
        for ch in chars:
            box = font.getbbox(ch, anchor="ls")
            adv = round(font.getlength(ch) * 64)
            pad = 2
            w, h = box[2] - box[0] + 2 * pad, box[3] - box[1] + 2 * pad
            im = Image.new("L", (max(w, 1), max(h, 1)), 0)
            ImageDraw.Draw(im).text((pad - box[0], pad - box[1]), ch, font=font, fill=255, anchor="ls")
            tight = im.getbbox()
            if tight is None:
                table += struct.pack("<IhhhHHI", ord(ch), adv, 0, 0, 0, 0, 0)
                continue
            im = im.crop(tight)
            left, top = box[0] - pad + tight[0], ascent + box[1] - pad + tight[1]
            data = bytes(min(255, round(255 * (v / 255) ** GAMMA)) for v in im.tobytes())
            table += struct.pack("<IhhhHHI", ord(ch), adv, left, top, im.width, im.height, len(blob))
            blob += data
        out += table
        struct.pack_into("<HHHHI", out, head_at + 12 * i, px, ascent, ascent + descent, len(chars), table_at)
        out += blob
        print(f"{name:7} {px:3}px  ascent {ascent}, line {ascent + descent}, {len(blob)} bytes")
    (GFX / "ui_font.bin").write_bytes(out)
    print("ui_font.bin", len(out), "bytes")


# ---- Icons: a small SVG path flattener, enough for Lucide -----------------------------------------------------


def arc_points(x1, y1, rx, ry, phi, large, sweep, x2, y2):
    """An SVG elliptical arc as points (SVG 1.1 appendix F.6)."""
    if rx == 0 or ry == 0 or (x1, y1) == (x2, y2):
        return [(x2, y2)]
    rx, ry, phi = abs(rx), abs(ry), math.radians(phi)
    c, s = math.cos(phi), math.sin(phi)
    dx, dy = (x1 - x2) / 2, (y1 - y2) / 2
    xp, yp = c * dx + s * dy, -s * dx + c * dy
    lam = xp * xp / (rx * rx) + yp * yp / (ry * ry)
    if lam > 1:
        rx, ry = rx * math.sqrt(lam), ry * math.sqrt(lam)
    num = rx * rx * ry * ry - rx * rx * yp * yp - ry * ry * xp * xp
    den = rx * rx * yp * yp + ry * ry * xp * xp
    k = math.sqrt(max(0, num / den)) * (-1 if large == sweep else 1)
    cxp, cyp = k * rx * yp / ry, -k * ry * xp / rx
    cx, cy = c * cxp - s * cyp + (x1 + x2) / 2, s * cxp + c * cyp + (y1 + y2) / 2
    a1 = math.atan2((yp - cyp) / ry, (xp - cxp) / rx)
    a2 = math.atan2((-yp - cyp) / ry, (-xp - cxp) / rx)
    d = a2 - a1
    if sweep and d < 0:
        d += 2 * math.pi
    if not sweep and d > 0:
        d -= 2 * math.pi
    n = max(4, int(abs(d) * 12))
    pts = []
    for i in range(1, n + 1):
        a = a1 + d * i / n
        px, py = rx * math.cos(a), ry * math.sin(a)
        pts.append((c * px - s * py + cx, s * px + c * py + cy))
    return pts


def tokens(d):
    """Numbers and commands of a path; arc flags may be glued to what follows."""
    pos, cmd, count = 0, None, 0
    num = re.compile(r"[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?")
    while pos < len(d):
        ch = d[pos]
        if ch in " ,\n\t":
            pos += 1
        elif ch.isalpha():
            cmd, count = ch, 0
            yield ch
            pos += 1
        else:
            if cmd in "aA" and count % 7 in (3, 4):
                yield float(ch)
                pos += 1
            else:
                m = num.match(d, pos)
                yield float(m.group())
                pos = m.end()
            count += 1


def path_lines(d):
    toks = list(tokens(d))
    lines, cur = [], []
    x = y = sx = sy = 0.0
    last_ctrl, last_cmd = None, ""
    i, cmd = 0, None

    def take(n):
        nonlocal i
        v = toks[i : i + n]
        i += n
        return v

    while i < len(toks):
        if isinstance(toks[i], str):
            cmd = toks[i]
            i += 1
        rel, up = cmd.islower(), cmd.upper()
        ox, oy = (x, y) if rel else (0.0, 0.0)
        if up == "M":
            a, b = take(2)
            x, y = ox + a, oy + b
            if len(cur) > 1:
                lines.append(cur)
            cur, sx, sy = [(x, y)], x, y
            cmd = "l" if rel else "L"
        elif up == "Z":
            cur.append((sx, sy))
            lines.append(cur)
            x, y = sx, sy
            cur = [(x, y)]
        elif up == "L":
            a, b = take(2)
            x, y = ox + a, oy + b
            cur.append((x, y))
        elif up == "H":
            x = ox + take(1)[0]
            cur.append((x, y))
        elif up == "V":
            y = oy + take(1)[0]
            cur.append((x, y))
        elif up in "CS":
            if up == "C":
                a, b, c, e = take(4)
                p1 = (ox + a, oy + b)
                p2 = (ox + c, oy + e)
            else:
                c, e = take(2)
                p1 = (2 * x - last_ctrl[0], 2 * y - last_ctrl[1]) if last_cmd in "CS" and last_ctrl else (x, y)
                p2 = (ox + c, oy + e)
            a, b = take(2)
            ex, ey = ox + a, oy + b
            for k in range(1, 17):
                t = k / 16
                m = 1 - t
                cur.append(tuple(m**3 * p + 3 * m * m * t * q + 3 * m * t * t * r + t**3 * e2 for p, q, r, e2 in zip((x, y), p1, p2, (ex, ey))))
            x, y, last_ctrl = ex, ey, p2
        elif up in "QT":
            if up == "Q":
                a, b = take(2)
                p1 = (ox + a, oy + b)
            else:
                p1 = (2 * x - last_ctrl[0], 2 * y - last_ctrl[1]) if last_cmd in "QT" and last_ctrl else (x, y)
            a, b = take(2)
            ex, ey = ox + a, oy + b
            for k in range(1, 17):
                t = k / 16
                m = 1 - t
                cur.append(tuple(m * m * p + 2 * m * t * q + t * t * e2 for p, q, e2 in zip((x, y), p1, (ex, ey))))
            x, y, last_ctrl = ex, ey, p1
        elif up == "A":
            rx, ry, phi, large, sweep, a, b = take(7)
            ex, ey = ox + a, oy + b
            cur += arc_points(x, y, rx, ry, phi, bool(large), bool(sweep), ex, ey)
            x, y = ex, ey
        else:
            raise SystemExit(f"path command {cmd} is not supported")
        last_cmd = up
    if len(cur) > 1:
        lines.append(cur)
    return lines


def icon_lines(name):
    text = (LUCIDE / f"{name}.mjs").read_text(encoding="utf-8")
    renamed = re.search(r"export \{ default \} from '\./([\w-]+)\.mjs'", text)
    if renamed:
        return icon_lines(renamed.group(1))
    at = text.index("node: [") + 6
    end, depth = at, 0
    for end in range(at, len(text)):
        depth += {"[": 1, "]": -1}.get(text[end], 0)
        if depth == 0:
            break
    body = text[at : end + 1]
    node = json.loads(re.sub(r"([{,]\s*)([A-Za-z][\w-]*):", r'\1"\2":', body))
    lines = []
    for kind, a in node:
        f = lambda k, default=0.0: float(a.get(k, default))
        if kind == "path":
            lines += path_lines(a["d"])
        elif kind in ("circle", "ellipse"):
            rx, ry = (f("r"), f("r")) if kind == "circle" else (f("rx"), f("ry"))
            lines.append([(f("cx") + rx * math.cos(t * math.pi / 32), f("cy") + ry * math.sin(t * math.pi / 32)) for t in range(65)])
        elif kind == "rect":
            x, y, w, h = f("x"), f("y"), f("width"), f("height")
            r = float(a.get("rx", a.get("ry", 0)))
            lines += path_lines(f"M{x + r} {y}H{x + w - r}A{r} {r} 0 0 1 {x + w} {y + r}V{y + h - r}A{r} {r} 0 0 1 {x + w - r} {y + h}H{x + r}A{r} {r} 0 0 1 {x} {y + h - r}V{y + r}A{r} {r} 0 0 1 {x + r} {y}Z")
        elif kind == "line":
            lines.append([(f("x1"), f("y1")), (f("x2"), f("y2"))])
        elif kind in ("polyline", "polygon"):
            v = [float(n) for n in re.split(r"[ ,]+", a["points"].strip())]
            pts = list(zip(v[::2], v[1::2]))
            lines.append(pts + pts[:1] if kind == "polygon" else pts)
        else:
            raise SystemExit(f"{name}: <{kind}> is not supported")
    return lines


def draw_icon(lines, size):
    ss = 8
    k = size * ss / 24
    im = Image.new("L", (size * ss, size * ss), 0)
    d = ImageDraw.Draw(im)
    half = k  # the stroke is 2 units wide with round caps and joins
    for line in lines:
        pts = [(x * k, y * k) for x, y in line]
        for (x0, y0), (x1, y1) in zip(pts, pts[1:]):
            n = math.hypot(x1 - x0, y1 - y0)
            if n > 0:
                nx, ny = (y1 - y0) / n * half, (x0 - x1) / n * half
                d.polygon([(x0 + nx, y0 + ny), (x1 + nx, y1 + ny), (x1 - nx, y1 - ny), (x0 - nx, y0 - ny)], fill=255)
        for x, y in pts:
            d.ellipse([x - half, y - half, x + half, y + half], fill=255)
    return im.resize((size, size), Image.BOX)


def build_icons(preview):
    out = bytearray()
    sizes = [s * k for s in ICON_SIZES for k in (1, 2)]
    sheet = Image.new("L", (len(ICONS) * 36, 80), 0)
    for i, name in enumerate(ICONS):
        lines = icon_lines(name)
        for s in sizes:
            im = draw_icon(lines, s)
            out += im.tobytes()
            if s == 32:
                sheet.paste(im, (i * 36 + 2, 2))
            if s == 18:
                sheet.paste(im, (i * 36 + 2, 44))
    (GFX / "icons.bin").write_bytes(out)
    camel = ["".join(p.capitalize() for p in n.split("-")) for n in ICONS]
    rs = "// Made by tools/make_ui_art.py together with icons.bin; do not edit by hand.\n\n"
    rs += "/// The icons in `icons.bin`, in file order (named after the Lucide icons they are drawn from).\n"
    rs += "#[derive(Clone, Copy, Debug, PartialEq, Eq)]\n#[repr(u8)]\npub enum Icon {\n"
    rs += "".join(f"    {c},\n" for c in camel) + "}\n\n"
    rs += f"pub const ICON_COUNT: usize = {len(camel)};\n"
    rs += "/// Icon sizes at UI unit 1; each is followed in the file by the same icon at twice the size.\n"
    rs += f"pub const ICON_SIZES: [i32; {len(ICON_SIZES)}] = {list(ICON_SIZES)};\n"
    (GFX / "src" / "icon_names.rs").write_text(rs, encoding="utf-8", newline="\n")
    print("icons.bin", len(out), "bytes,", len(ICONS), "icons")
    if preview:
        rows = 5
        per = math.ceil(len(ICONS) / rows)
        big = Image.new("L", (per * 36, rows * 80), 0)
        for r in range(rows):
            big.paste(sheet.crop((r * per * 36, 0, (r + 1) * per * 36, 80)), (0, r * 80))
        big.save(pathlib.Path(preview) / "icons.png")


if __name__ == "__main__":
    preview = sys.argv[sys.argv.index("--preview") + 1] if "--preview" in sys.argv else None
    build_font(preview)
    build_icons(preview)
