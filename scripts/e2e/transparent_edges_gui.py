#!/usr/bin/env python3
"""Pixel check of the edges of a transparent image preview (issue #1303):

    cargo build -p cayenchat-ui --features preview-fixture
    scripts/e2e/transparent_edges_gui.py --app target/debug/cayenchat

An 800x400 PNG holds an opaque white rectangle on transparent black. Its
400x200 thumbnail is drawn at 200x100, and every side of the rectangle falls
inside a screen pixel, which therefore covers one white and one transparent
texel: it must be white at half opacity over the log's background. Filtering
color and alpha separately (the unpatched renderer) gives gray instead.
Only the renderer this runs on is checked.
"""
import argparse, os, struct, sys, tempfile, time, zlib

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from pixel_check import (  # noqa: E402
    FixtureSession, PixelMismatch, Rect, hex_color, parse_color)
from log_colors_gui import BACKGROUND, LOG_PANE  # noqa: E402

WHITE = (255, 255, 255)
TOLERANCE = 3
# The rectangle in the source image: [left, right) x [top, bottom).
LEFT, RIGHT, TOP, BOTTOM = 202, 598, 82, 318
# Its fully white screen pixels, at a quarter of the source size.
CORE = (98, 58)


def write_image(path, width=800, height=400):
    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))
    clear, white = bytes(4), bytes((255, 255, 255, 255))
    empty = b"\0" + clear * width
    filled = b"\0" + clear * LEFT + white * (RIGHT - LEFT) + clear * (width - RIGHT)
    rows = b"".join(filled if TOP <= y < BOTTOM else empty for y in range(height))
    with open(path, "wb") as file:
        file.write(b"\x89PNG\r\n\x1a\n"
                   + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
                   + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def white_box(pane):
    """The bounds of the white pixels, or None while there are none."""
    found = [(x, y) for y in range(pane.height) for x in range(pane.width)
             if pane.rgb(x, y) == WHITE]
    if not found:
        return None
    xs, ys = [x for x, _ in found], [y for _, y in found]
    return Rect(min(xs), min(ys), max(xs) - min(xs) + 1, max(ys) - min(ys) + 1)


def check(app):
    half = tuple(round((255 + c) / 2) for c in parse_color(BACKGROUND))
    settings = {"appearance": {"channel_log_background": BACKGROUND, "alternate_rows": False,
                               "image_previews": True}}
    with tempfile.TemporaryDirectory(prefix="transparent-edges-") as images:
        write_image(os.path.join(images, "edges.png"))
        with FixtureSession(app, settings, lines=["https://images.cayenchat.test/edges.png"],
                            env={"CAYENCHAT_PREVIEW_FIXTURE_DIR": images}) as session:
            deadline = time.monotonic() + 30
            while True:
                pane = session.pane(LOG_PANE, "transparent-edges")
                box = white_box(pane)
                if box or time.monotonic() > deadline:
                    break
                time.sleep(0.5)
            if not box or (box.width, box.height) != CORE:
                raise PixelMismatch(f"no {CORE} white rectangle in the log, found {box}; "
                                    "was the app built with --features preview-fixture?")
            # The corners cover three transparent texels and are left out.
            sides = {"left": Rect(box.x - 1, box.y, 1, box.height),
                     "right": Rect(box.x + box.width, box.y, 1, box.height),
                     "top": Rect(box.x, box.y - 1, box.width, 1),
                     "bottom": Rect(box.x, box.y + box.height, box.width, 1)}
            for side, rect in sides.items():
                pane.cut(rect).expect_uniform(half, tolerance=TOLERANCE,
                                              what=f"{side} edge, want {hex_color(half)}")
                print(f"ok {side} edge")


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--app", required=True)
    args = parser.parse_args()
    try:
        check(args.app)
    except PixelMismatch as error:
        sys.exit(f"FAIL: {error}")
    print("all passed")


if __name__ == "__main__":
    main()
