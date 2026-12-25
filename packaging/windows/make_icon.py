"""Regenerate quench.ico from the canonical Quench PNG icon (requires Pillow)."""
from io import BytesIO
from pathlib import Path
import struct

from PIL import Image

HERE = Path(__file__).resolve().parent
SRC = HERE.parent / "quench-icon.png"


def image_data(icon: Image.Image, size: int) -> bytes:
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


def main() -> None:
    import argparse

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, default=SRC, help="Source RGBA PNG icon")
    parser.add_argument("--preview", type=Path, help="Optional path for a PNG preview")
    args = parser.parse_args()

    canvas = Image.open(args.source).convert("RGBA")
    sizes = (16, 20, 24, 32, 40, 48, 64, 128, 256)
    images = [image_data(canvas.resize((n, n), Image.Resampling.LANCZOS), n) for n in sizes]
    directory = [struct.pack("<HHH", 0, 1, len(images))]
    offset = 6 + 16 * len(images)
    for n, image in zip(sizes, images):
        directory.append(
            struct.pack("<BBBBHHII", n % 256, n % 256, 0, 0, 1, 32, len(image), offset)
        )
        offset += len(image)
    (HERE / "quench.ico").write_bytes(b"".join(directory + images))
    if args.preview is not None:
        canvas.save(args.preview, optimize=True)


if __name__ == "__main__":
    main()
