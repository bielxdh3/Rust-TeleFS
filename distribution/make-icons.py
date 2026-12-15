"""Rasterize distribution/icons/telefs.svg into PNG and ICO files (needs Pillow).

The logo is simple geometry, so it is drawn directly at 8x and downsampled.
Run: python distribution/make-icons.py
"""
import math
from pathlib import Path

from PIL import Image, ImageDraw

DARK = (0x0E, 0x0F, 0x14, 255)
WHITE = (255, 255, 255, 255)
LIGHT_BLUE = (0x2A, 0xAB, 0xEE, 255)
DEEP_BLUE = (0x00, 0x77, 0xCC, 255)
OUT = Path(__file__).resolve().parent / "icons"


def render(side: int) -> Image.Image:
    k = side * 8 / 128
    big = Image.new("RGBA", (side * 8, side * 8), (0, 0, 0, 0))
    d = ImageDraw.Draw(big)
    d.rounded_rectangle([0, 0, 128 * k - 1, 128 * k - 1], radius=28 * k, fill=DARK)
    for angle in (0, 45, 90, 135):
        a = math.radians(angle)
        pts = []
        for x, y in ((56, 16), (72, 16), (72, 112), (56, 112)):
            dx, dy = x - 64, y - 64
            pts.append(((64 + dx * math.cos(a) - dy * math.sin(a)) * k,
                        (64 + dx * math.sin(a) + dy * math.cos(a)) * k))
        d.polygon(pts, fill=WHITE)
    d.ellipse([(64 - 39) * k, (64 - 39) * k, (64 + 39) * k, (64 + 39) * k], fill=WHITE)
    d.ellipse([(64 - 27) * k, (64 - 27) * k, (64 + 27) * k, (64 + 27) * k], fill=DARK)
    plane = [(41, 64), (85, 46), (72, 84), (59, 74), (76, 55), (52, 69)]
    d.polygon([(x * k, y * k) for x, y in plane], fill=LIGHT_BLUE)
    fold = [(52, 69), (76, 55), (59, 74), (55, 81)]
    d.polygon([(x * k, y * k) for x, y in fold], fill=DEEP_BLUE)
    return big.resize((side, side), Image.LANCZOS)


def main() -> None:
    sizes = (16, 24, 32, 48, 64, 128, 256)
    images = {s: render(s) for s in sizes}
    for s in (32, 256):
        images[s].save(OUT / f"telefs-{s}.png")
    images[256].save(OUT / "telefs.ico", sizes=[(s, s) for s in sizes])


if __name__ == "__main__":
    main()
