"""Builds crates/gfx/smooth_font.bin: anti-aliased glyphs of DejaVu Sans Mono (Bitstream Vera licence,
see crates/gfx/NOTICE-FONT.txt) for printable ASCII at UI scales 1..4.

Each scale s has a cell of (7*s) x (11*s) pixels; the file holds, for s = 1..4 and for each character
0x20..=0x7E, that cell as one coverage byte per pixel (0 = background, 255 = full ink), row by row.

Run on a PC that has the font:  python tools/make_font.py [path-to-DejaVuSansMono.ttf] [--preview out.png]
The result is committed, so building Nova does not need Python or the font.
"""
import pathlib
import sys

from PIL import Image, ImageDraw, ImageFont

CELL_W, CELL_H = 7, 11
SCALES = (1, 2, 3, 4)
FIRST, LAST = 0x20, 0x7E
GAMMA = 0.85  # < 1 makes thin strokes a little heavier, which suits light text on a dark background


def main():
    argv = sys.argv[1:]
    preview = None
    if "--preview" in argv:
        i = argv.index("--preview")
        preview = argv[i + 1]
        del argv[i : i + 2]
    font_path = argv[0] if argv else "C:/Windows/Fonts/DejaVuSansMono.ttf"
    out = pathlib.Path(__file__).resolve().parent.parent / "crates" / "gfx" / "smooth_font.bin"
    data = bytearray()
    sheet = []
    for s in SCALES:
        size = round(11.2 * s)
        font = ImageFont.truetype(font_path, size)
        w, h = CELL_W * s, CELL_H * s
        baseline = round(8.5 * s)
        adv = font.getlength("M")
        x0 = (w - adv) / 2
        row = Image.new("L", (w * (LAST - FIRST + 1), h), 0)
        for i, code in enumerate(range(FIRST, LAST + 1)):
            img = Image.new("L", (w, h), 0)
            ImageDraw.Draw(img).text((x0, baseline), chr(code), fill=255, font=font, anchor="ls")
            for px in img.tobytes():
                data.append(round(255 * (px / 255) ** GAMMA))
            row.paste(img, (i * w, 0))
        sheet.append(row)
    out.write_bytes(bytes(data))
    print(f"wrote {out} ({len(data)} bytes)")
    if preview:
        dest = preview
        height = sum(r.height for r in sheet)
        big = Image.new("L", (max(r.width for r in sheet), height), 0)
        y = 0
        for r in sheet:
            big.paste(r, (0, y))
            y += r.height
        big.save(dest)


if __name__ == "__main__":
    main()
