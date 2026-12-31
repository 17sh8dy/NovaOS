"""Makes the small test pictures and what they must decode to (raw RGB from Pillow). Needs Pillow; the results are committed."""
import io
import math
import zlib
from pathlib import Path
from PIL import Image

here = Path(__file__).parent
W, H = 61, 43
im = Image.new("RGB", (W, H))
im.putdata([(int(127 + 120 * math.sin(x / 9)), int(127 + 120 * math.cos(y / 7)), (x * 4 + y * 2) % 256) for y in range(H) for x in range(W)])


def save(name, i, **kw):
    b = io.BytesIO()
    i.save(b, **kw)
    (here / name).write_bytes(b.getvalue())
    back = Image.open(io.BytesIO(b.getvalue()))
    want = back.convert("RGBA")
    bg = Image.new("RGBA", want.size, (0x10, 0x20, 0x30, 255))
    bg.alpha_composite(want)
    (here / (name + ".rgb")).write_bytes(zlib.compress(bg.convert("RGB").tobytes(), 9))


save("rgb.png", im, format="PNG")
rgba = im.convert("RGBA")
rgba.putalpha(Image.linear_gradient("L").resize((W, H)))
save("rgba.png", rgba, format="PNG")
save("palette.png", im.quantize(13), format="PNG", bits=4)
save("grey.png", im.convert("L"), format="PNG")
save("bits.png", im.convert("1"), format="PNG")
save("base.jpg", im, format="JPEG", quality=92, subsampling=0)
save("half.jpg", im, format="JPEG", quality=92, subsampling=2)
save("prog.jpg", im, format="JPEG", quality=92, subsampling=2, progressive=True)
save("grey.jpg", im.convert("L"), format="JPEG", quality=92)
save("rst.jpg", im, format="JPEG", quality=92, subsampling=1, restart_marker_blocks=2)
save("rgb.bmp", im, format="BMP")
save("pal.bmp", im.quantize(200), format="BMP")
