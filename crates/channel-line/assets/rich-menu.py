# /// script
# requires-python = ">=3.11"
# dependencies = ["pillow==12.0.0"]
# ///
"""Draws rich-menu.png. Run it with `uv run crates/channel-line/assets/rich-menu.py`.

The size and the order of the buttons have to match src/rich_menu.rs.

The icons are drawn here. The text uses Noto Sans TC, which is under the SIL
Open Font License 1.1. That license allows any use of images made with the
font; the font itself is only downloaded to a temporary place.
"""

import hashlib
import io
import urllib.request
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

FONT = "https://github.com/notofonts/noto-cjk/raw/Sans2.004/Sans/SubsetOTF/TC/NotoSansTC-Bold.otf"
FONT_SHA256 = "55420b259eb119bf5f2a0aadba10cf9d736c12d64ab93e78546d69ef5f43558b"

WIDTH, HEIGHT = 2400, 600
SCALE = 2  # Drawn larger and scaled down, for smooth edges.
BACKGROUND, LINE = "#f5f6f7", "#cfd3d8"
TEXT, TEAL, RED, BLUE = "#1f2328", "#0b5f6b", "#b3261e", "#2f4b8f"
ICON_Y, TEXT_Y, TEXT_SIZE = 215, 430, 132


def download_font():
    with urllib.request.urlopen(FONT) as response:
        data = response.read()
    found = hashlib.sha256(data).hexdigest()
    if found != FONT_SHA256:
        raise SystemExit(f"unexpected font file: {found}")
    return ImageFont.truetype(io.BytesIO(data), TEXT_SIZE * SCALE)


class Pen:
    """Draws around the middle of an icon, in pixels of the final image."""

    def __init__(self, draw, x, y):
        self.draw, self.x, self.y = draw, x, y

    def at(self, *points):
        return [((self.x + x) * SCALE, (self.y + y) * SCALE) for x, y in points]

    def box(self, left, top, right, bottom, radius, color):
        self.draw.rounded_rectangle(
            self.at((left, top), (right, bottom)), radius * SCALE, fill=color
        )

    def path(self, points, width, color):
        self.draw.line(self.at(*points), fill=color, width=width * SCALE, joint="curve")
        for x, y in points:
            self.disc(x, y, width / 2 - 0.75, color)

    def disc(self, x, y, radius, color):
        self.draw.ellipse(
            self.at((x - radius, y - radius), (x + radius, y + radius)), fill=color
        )


def new_conversation(pen):
    pen.box(-110, -90, 110, 65, 36, TEAL)
    pen.draw.polygon(pen.at((-65, 50), (-65, 110), (0, 50)), fill=TEAL)
    pen.path([(-42, -12), (42, -12)], 20, BACKGROUND)
    pen.path([(0, -54), (0, 30)], 20, BACKGROUND)


def stop(pen):
    pen.disc(0, 0, 105, RED)
    pen.box(-42, -42, 42, 42, 12, BACKGROUND)


def status(pen):
    pen.box(-120, -90, 120, 90, 36, BLUE)
    points = [(-80, 8), (-38, 8), (-12, -46), (20, 48), (44, 8), (80, 8)]
    pen.path(points, 18, BACKGROUND)


BUTTONS = [("新對話", new_conversation), ("停止", stop), ("狀態", status)]

image = Image.new("RGB", (WIDTH * SCALE, HEIGHT * SCALE), BACKGROUND)
draw = ImageDraw.Draw(image)
font = download_font()
cell = WIDTH // len(BUTTONS)
for index, (text, icon) in enumerate(BUTTONS):
    middle = cell * index + cell // 2
    icon(Pen(draw, middle, ICON_Y))
    draw.text((middle * SCALE, TEXT_Y * SCALE), text, TEXT, font, anchor="mm")
    if index:
        x = cell * index * SCALE
        draw.line([(x, 90 * SCALE), (x, (HEIGHT - 90) * SCALE)], LINE, 4 * SCALE)
image = image.resize((WIDTH, HEIGHT), Image.Resampling.LANCZOS)
image = image.quantize(64, dither=Image.Dither.NONE)
image.save(Path(__file__).with_name("rich-menu.png"), optimize=True)
