"""Regenerate quench.ico from the Quench brand SVG (requires Pillow)."""
from io import BytesIO
from pathlib import Path
import re
import struct
import xml.etree.ElementTree as ET

from PIL import Image, ImageDraw

HERE = Path(__file__).resolve().parent
svg = ET.parse(HERE.parent / "linux" / "quench.svg").getroot()
rect, star, center = [element.attrib for element in svg]
assert svg.attrib["viewBox"] == "0 0 128 128"
assert re.fullmatch(r"M\d+ \d+( L\d+ \d+)+ Z", star["d"])

SIZE = 1024
SCALE = SIZE / 128
canvas = Image.new("RGBA", (SIZE, SIZE))
ink = ImageDraw.Draw(canvas)


def px(value):
    return round(float(value) * SCALE)


x, y, w, h, r, stroke = (px(rect[key]) for key in ("x", "y", "width", "height", "rx", "stroke-width"))
half = stroke // 2
ink.rounded_rectangle(
    (x - half, y - half, x + w + half, y + h + half),
    radius=r + half,
    fill=rect["stroke"],
)
ink.rounded_rectangle(
    (x + half, y + half, x + w - half, y + h - half),
    radius=r - half,
    fill=rect["fill"],
)
ink.polygon(
    [(px(a), px(b)) for a, b in re.findall(r"[ML](\d+) (\d+)", star["d"])],
    fill=star["fill"],
)
cx, cy, radius = (px(center[key]) for key in ("cx", "cy", "r"))
ink.ellipse((cx - radius, cy - radius, cx + radius, cy + radius), fill=center["fill"])

def image_data(icon, size):
    if size == 256:
        # Windows expects a PNG for the highest-resolution Explorer view.
        out = BytesIO()
        icon.save(out, format="PNG", optimize=True)
        return out.getvalue()
    # A 32-bit icon DIB stores bottom-up BGRA pixels followed by a padded one-bit
    # AND mask. Including the mask is required by Win32 icon extraction.
    flipped = icon.transpose(Image.Transpose.FLIP_TOP_BOTTOM)
    pixels = flipped.tobytes("raw", "BGRA")
    mask_stride = ((size + 31) // 32) * 4
    mask = bytearray(size * mask_stride)
    for y in range(size):
        for x in range(size):
            if pixels[4 * (y * size + x) + 3] == 0:
                mask[y * mask_stride + x // 8] |= 0x80 >> (x % 8)
    header = struct.pack("<IiiHHIIiiII", 40, size, size * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    return header + pixels + mask


sizes = (16, 20, 24, 32, 40, 48, 64, 128, 256)
images = [image_data(canvas.resize((n, n), Image.Resampling.LANCZOS), n) for n in sizes]
directory = [struct.pack("<HHH", 0, 1, len(images))]
offset = 6 + 16 * len(images)
for n, image in zip(sizes, images):
    directory.append(struct.pack("<BBBBHHII", n % 256, n % 256, 0, 0, 1, 32, len(image), offset))
    offset += len(image)
(HERE / "quench.ico").write_bytes(b"".join(directory + images))
