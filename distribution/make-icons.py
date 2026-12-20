"""Rasterize distribution/icons/telefs.svg into PNG and ICO files (needs Pillow).

Reads the shapes from the SVG itself: <rect> (with rx and an optional rotate()
transform), <circle> and <path> made of M/L/Z commands, each with a hex fill or
the fill of its parent <g>. Anything else stops with an error, so a change to
the SVG can never be silently skipped. Shapes are drawn at 8x and downsampled.
Run: python distribution/make-icons.py
Check an SVG without writing files: python distribution/make-icons.py --validate FILE
"""
import math
import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path


HERE = Path(__file__).resolve().parent / "icons"
SVG = HERE / "telefs.svg"
NS = "{http://www.w3.org/2000/svg}"


def color(value: str) -> tuple:
    value = value.lstrip("#")
    return tuple(int(value[i:i + 2], 16) for i in (0, 2, 4)) + (255,)


def rotate(points, transform: str):
    if not transform:
        return points
    match = re.fullmatch(r"rotate\(([-\d.]+)\s+([-\d.]+)\s+([-\d.]+)\)", transform.strip())
    if not match:
        sys.exit(f"unsupported transform: {transform}")
    a, cx, cy = (float(v) for v in match.groups())
    s, c = math.sin(math.radians(a)), math.cos(math.radians(a))
    return [(cx + (x - cx) * c - (y - cy) * s, cy + (x - cx) * s + (y - cy) * c) for x, y in points]


ALLOWED = {
    "svg": {"viewBox", "width", "height"},
    "g": {"fill"},
    "rect": {"x", "y", "width", "height", "rx", "fill", "transform"},
    "circle": {"cx", "cy", "r", "fill"},
    "path": {"d", "fill"},
}


def shapes(element, fill=None):
    tag = element.tag.replace(NS, "")
    if tag not in ALLOWED:
        sys.exit(f"unsupported SVG element: {tag}")
    unknown = set(element.attrib) - ALLOWED[tag]
    if unknown:
        sys.exit(f"unsupported attribute on <{tag}>: {', '.join(sorted(unknown))}")
    fill = element.get("fill", fill)
    if tag in ("svg", "g"):
        for child in element:
            yield from shapes(child, fill)
    elif tag == "rect":
        x, y = float(element.get("x", 0)), float(element.get("y", 0))
        w, h = float(element.get("width")), float(element.get("height"))
        rx = float(element.get("rx", 0))
        transform = element.get("transform", "")
        if transform:
            corners = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)]
            yield ("polygon", rotate(corners, transform), fill)
        else:
            yield ("rounded", (x, y, x + w, y + h, rx), fill)
    elif tag == "circle":
        cx, cy, r = (float(element.get(k)) for k in ("cx", "cy", "r"))
        yield ("ellipse", (cx - r, cy - r, cx + r, cy + r), fill)
    elif tag == "path":
        d = element.get("d")
        if not re.fullmatch(r"\s*M[\d\s.LZ-]*Z\s*", d):
            sys.exit(f"unsupported path: {d}")
        numbers = [float(v) for v in re.findall(r"-?[\d.]+", d)]
        yield ("polygon", list(zip(numbers[::2], numbers[1::2])), fill)
    else:
        sys.exit(f"unsupported SVG element: {tag}")


def render(root, side: int):
    from PIL import Image, ImageDraw  # only drawing needs Pillow; --validate does not

    view = [float(v) for v in root.get("viewBox").split()]
    k = side * 8 / view[2]
    big = Image.new("RGBA", (side * 8, side * 8), (0, 0, 0, 0))
    draw = ImageDraw.Draw(big)
    for kind, data, fill in shapes(root):
        rgba = color(fill)
        if kind == "rounded":
            x0, y0, x1, y1, rx = data
            draw.rounded_rectangle([x0 * k, y0 * k, x1 * k - 1, y1 * k - 1], radius=rx * k, fill=rgba)
        elif kind == "ellipse":
            draw.ellipse([v * k for v in data], fill=rgba)
        else:
            draw.polygon([(x * k, y * k) for x, y in data], fill=rgba)
    return big.resize((side, side), Image.LANCZOS)


def main() -> None:
    if len(sys.argv) == 3 and sys.argv[1] == "--validate":
        list(shapes(ET.parse(sys.argv[2]).getroot()))
        return
    root = ET.parse(SVG).getroot()
    sizes = (16, 24, 32, 48, 64, 128, 256)
    images = {s: render(root, s) for s in sizes}
    for s in (32, 256):
        images[s].save(HERE / f"telefs-{s}.png")
    images[256].save(HERE / "telefs.ico", sizes=[(s, s) for s in sizes])


if __name__ == "__main__":
    main()
