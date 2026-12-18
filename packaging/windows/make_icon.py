"""Regenerate quench.ico from the Quench brand SVG (requires Pillow)."""
from io import BytesIO
from pathlib import Path
import struct
import xml.etree.ElementTree as ET

from PIL import Image, ImageColor, ImageDraw

HERE = Path(__file__).resolve().parent
svg = ET.parse(HERE.parent / "linux" / "quench.svg").getroot()
defs, rect, ring, tail = svg
assert svg.attrib["viewBox"] == "0 0 128 128"

SIZE = 512
SCALE = SIZE / 128
canvas = Image.new("RGBA", (SIZE, SIZE))


def px(value):
    return round(float(value) * SCALE)


def mask():
    return Image.new("L", canvas.size)


def paint_gradient(shape, source, bounds):
    name = source.removeprefix("url(#").removesuffix(")")
    gradient = next(item for item in defs if item.attrib["id"] == name)
    first, last = gradient
    assert first.attrib["offset"] == "0"
    c0 = ImageColor.getrgb(first.attrib["stop-color"])
    c1 = ImageColor.getrgb(last.attrib["stop-color"])
    stop = float(last.attrib["offset"])
    x0, y0, x1, y1 = bounds
    dx, dy = x1 - x0, y1 - y0
    # SVG objectBoundingBox gradient, diagonal in normalized object coordinates.
    colors = [
        tuple(round(a + (b - a) * i / 255) for a, b in zip(c0, c1))
        for i in range(256)
    ]
    gradient_image = Image.new("RGB", canvas.size)
    gradient_image.putdata([
        colors[round(255 * min(1, max(0, ((x - x0) / dx + (y - y0) / dy) / (2 * stop))))]
        for y in range(SIZE)
        for x in range(SIZE)
    ])
    canvas.paste(gradient_image, (0, 0), shape)


x, y, w, h, r = (px(rect.attrib[key]) for key in ("x", "y", "width", "height", "rx"))
tile = mask()
ImageDraw.Draw(tile).rounded_rectangle((x, y, x + w, y + h), radius=r, fill=255)
paint_gradient(tile, rect.attrib["fill"], (x, y, x + w, y + h))

cx, cy, r, width = (px(ring.attrib[key]) for key in ("cx", "cy", "r", "stroke-width"))
outer = r + width // 2
ImageDraw.Draw(canvas).ellipse(
    (cx - outer, cy - outer, cx + outer, cy + outer),
    outline=ring.attrib["stroke"],
    width=width,
)

x1, y1, x2, y2, width = (
    px(tail.attrib[key]) for key in ("x1", "y1", "x2", "y2", "stroke-width")
)
end_radius = width // 2
stroke = mask()
draw = ImageDraw.Draw(stroke)
draw.line((x1, y1, x2, y2), fill=255, width=width)
for x, y in ((x1, y1), (x2, y2)):
    draw.ellipse((x - end_radius, y - end_radius, x + end_radius, y + end_radius), fill=255)
paint_gradient(stroke, tail.attrib["stroke"], (x1, y1, x2, y2))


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

if __name__ == "__main__":
    import argparse

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--preview", type=Path, help="Optional path for a PNG preview")
    args = parser.parse_args()
    if args.preview is not None:
        canvas.save(args.preview, optimize=True)
