#!/usr/bin/env python3
"""Pixel check of the edges of transparent and small image previews (#1303):

    cargo build -p cayenchat-ui --features preview-fixture
    scripts/e2e/transparent_edges_gui.py --app target/debug/cayenchat

Reduced, at 1x: an 800x400 PNG holds an opaque white rectangle on transparent
black. Its 400x200 thumbnail is drawn at 200x100, and every side of the
rectangle falls inside a screen pixel, which therefore covers one white and
one transparent texel: it must be white at half opacity over the log's
background. Filtering color and alpha separately (the unpatched renderer)
gives gray instead.

Enlarged, at 2x: an image between two red ones, which are its neighbors in
the sprite atlas, must take no red at its sides. The transparent margin of a
40x40 image stays the log's background, and a 2x40 green image stays green.

Only the renderer this runs on is checked. `--session DIR` keeps the
screenshots for a person looking at a failure.
"""
import argparse, os, struct, sys, tempfile, time, zlib

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from pixel_check import (  # noqa: E402
    FixtureSession, PixelMismatch, Rect, hex_color, parse_color)
from log_colors_gui import BACKGROUND, LOG_PANE  # noqa: E402

WHITE, RED, GREEN = (255, 255, 255), (255, 0, 0), (0, 255, 0)
CLEAR = (0, 0, 0, 0)
TOLERANCE = 3
# The rectangle in the reduced source image: [left, right) x [top, bottom).
LEFT, RIGHT, TOP, BOTTOM = 202, 598, 82, 318
# Its fully white screen pixels, at a quarter of the source size.
CORE = (98, 58)
# The log pane of the 1280x900 window at 2x, without its scroll bar.
LOG_PANE_2X = Rect(0, 56, 770, 382)


def write_image(path, width, height, color):
    """An RGBA PNG whose pixel at (x, y) is `color(x, y)`."""
    def chunk(kind, data):
        body = kind + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))
    rows = b"".join(b"\0" + b"".join(bytes(color(x, y)) for x in range(width))
                    for y in range(height))
    with open(path, "wb") as file:
        file.write(b"\x89PNG\r\n\x1a\n"
                   + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0))
                   + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def color_box(pane, color):
    """The bounds of the pixels of `color`, or None while there are none."""
    found = [(x, y) for y in range(pane.height) for x in range(pane.width)
             if pane.rgb(x, y) == color]
    if not found:
        return None
    xs, ys = [x for x, _ in found], [y for _, y in found]
    return Rect(min(xs), min(ys), max(xs) - min(xs) + 1, max(ys) - min(ys) + 1)


def shown(app, names, images, ready, pane_rect, what, session_dir, window_size="1100x750",
          env=None):
    """The log pane once `ready(pane)` holds, or the last one after 30 s,
    with previews of the `names` in `images` posted in that order."""
    settings = {"appearance": {"channel_log_background": BACKGROUND, "alternate_rows": False,
                               "image_previews": True}}
    with FixtureSession(app, settings, window_size=window_size,
                        lines=[f"https://images.cayenchat.test/{name}.png" for name in names],
                        directory=session_dir and os.path.join(session_dir, what),
                        env={"CAYENCHAT_PREVIEW_FIXTURE_DIR": images, **(env or {})}) as session:
        deadline = time.monotonic() + 30
        while True:
            pane = session.pane(pane_rect, what)
            if ready(pane) or time.monotonic() > deadline:
                return pane
            time.sleep(0.5)


def check_reduced(app, images, session_dir):
    half = tuple(round((255 + c) / 2) for c in parse_color(BACKGROUND))
    write_image(os.path.join(images, "edges.png"), 800, 400,
                lambda x, y: (*WHITE, 255) if LEFT <= x < RIGHT and TOP <= y < BOTTOM else CLEAR)
    pane = shown(app, ["edges"], images, lambda pane: color_box(pane, WHITE), LOG_PANE,
                 "reduced", session_dir)
    box = color_box(pane, WHITE)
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
        print(f"ok reduced {side} edge")


def enlarged(app, images, session_dir, name):
    """The pane with `name` between two red 40x40 previews, all drawn."""
    for red in ("red-above", "red-below"):
        write_image(os.path.join(images, f"{red}.png"), 40, 40, lambda x, y: (*RED, 255))
    return shown(app, ["red-above", name, "red-below"], images,
                 lambda pane: pane.count(RED) >= 2 * 80 * 80 and pane.count(GREEN),
                 LOG_PANE_2X, name, session_dir, window_size="1280x900",
                 env={"GPUI_X11_SCALE_FACTOR": "2"})


def check_margin(app, images, session_dir):
    write_image(os.path.join(images, "margin.png"), 40, 40,
                lambda x, y: (*GREEN, 255) if 8 <= x < 32 and 8 <= y < 32 else CLEAR)
    pane = enlarged(app, images, session_dir, "margin")
    box = color_box(pane, GREEN)
    if not box or (box.width, box.height) != (46, 46):
        raise PixelMismatch(f"no 46x46 green square in the 2x log, found {box}")
    # The 80x80 image starts 17 px before the fully green pixels; its outer
    # 15 px on each side cover transparent texels only.
    x, y = box.x - 17, box.y - 17
    sides = {"left": Rect(x, y, 15, 80), "right": Rect(x + 65, y, 15, 80),
             "top": Rect(x, y, 80, 15), "bottom": Rect(x, y + 65, 80, 15)}
    for side, rect in sides.items():
        pane.cut(rect).expect_uniform(BACKGROUND, what=f"enlarged {side} margin")
        print(f"ok enlarged {side} margin")


def check_thin(app, images, session_dir):
    write_image(os.path.join(images, "thin.png"), 2, 40, lambda x, y: (*GREEN, 255))
    box = color_box(enlarged(app, images, session_dir, "thin"), GREEN)
    if not box or (box.width, box.height) != (4, 80):
        raise PixelMismatch(f"the 2x40 green image is not 4x80 green pixels at 2x, found {box}")
    print("ok enlarged thin image")


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--app", required=True)
    parser.add_argument("--session", help="keep screenshots and app.log under this directory")
    args = parser.parse_args()
    session_dir = args.session and os.path.abspath(args.session)
    failures = []
    with tempfile.TemporaryDirectory(prefix="transparent-edges-") as images:
        for check in (check_reduced, check_margin, check_thin):
            try:
                check(args.app, images, session_dir)
            except PixelMismatch as error:
                failures.append(str(error))
    if failures:
        sys.exit("\n".join(f"FAIL: {failure}" for failure in failures))
    print("all passed")


if __name__ == "__main__":
    main()
