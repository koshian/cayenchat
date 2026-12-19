#!/usr/bin/env python3
"""Regenerate platform icons of CayenChat and Cayenslate from their artwork.

Requires Pillow and `rsvg-convert` (librsvg: Debian/Ubuntu `librsvg2-bin`,
Homebrew `librsvg`).
"""

import io
import subprocess
from pathlib import Path

from PIL import Image


root = Path(__file__).resolve().parents[1]


def render(name, size):
    png = subprocess.run(
        ["rsvg-convert", f"--width={size}", f"--height={size}", root / f"assets/icons/{name}.svg"],
        check=True,
        capture_output=True,
    ).stdout
    return Image.open(io.BytesIO(png)).convert("RGBA")


def save_platform_icons(name, icns, ico):
    source = render(name, 1024)
    source.save(root / icns, format="ICNS")
    source.save(
        root / ico,
        format="ICO",
        sizes=[(size, size) for size in (16, 24, 32, 48, 64, 128, 256)],
    )


save_platform_icons(
    "cayenchat",
    "crates/ui/resources/macos/CayenChat.icns",
    "crates/ui/resources/windows/cayenchat.ico",
)
save_platform_icons(
    "cayenslate",
    "crates/cayenslate-gui/resources/macos/Cayenslate.icns",
    "crates/cayenslate-gui/resources/windows/cayenslate.ico",
)
# The X11 window icon, which the program sets itself. Small enough for an X
# request without BIG-REQUESTS.
render("cayenslate", 128).save(root / "crates/cayenslate-gui/resources/linux/cayenslate.png")
