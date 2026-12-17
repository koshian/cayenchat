#!/usr/bin/env python3
"""Check that the About Close button remains visible while its body scrolls.

    scripts/e2e/about_layout_gui.py --app "$CARGO_TARGET_DIR/debug/cayenchat"
"""
import argparse, os, re, subprocess, sys, time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import gui_session
from pixel_check import Pixels, Rect


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--app", required=True)
    parser.add_argument("--session", default="target/tmp/about-layout")
    parser.add_argument("--wm", default="openbox", help="window manager command (default: openbox)")
    args = parser.parse_args()
    session = os.path.abspath(args.session)
    command = os.path.join(HERE, "gui_session.py")
    menu_top_offset = 66 if "gnome" in args.wm.lower() else -6
    menu_item_offset = 100 if "gnome" in args.wm.lower() else 31
    gnome_shell = "gnome" in args.wm.lower()

    def run(*parts):
        invocation = [sys.executable, command, "--session", session, *parts]
        result = subprocess.run(invocation, capture_output=True, text=True)
        if result.returncode:
            raise RuntimeError(
                f"{invocation!r} exited with {result.returncode}\n"
                f"stdout:\n{result.stdout}\nstderr:\n{result.stderr}"
            )
        return result.stdout.strip()

    def open_about(display):
        windows = run("windows").splitlines()
        chat_windows = [line for line in windows if "CayenChat" in line and "について" not in line]
        chat = chat_windows[0]
        chat_id, chat_geometry, _title = chat.split("\t")
        cx, cy, chat_width, chat_height = map(
            int, re.fullmatch(r"(-?\d+),(-?\d+) (\d+)x(\d+)", chat_geometry).groups()
        )
        display.xdo("mousemove", str(cx + 293), str(cy + menu_top_offset))
        display.xdo("click", "1")
        time.sleep(0.2)
        display.xdo("mousemove", str(cx + 348), str(cy + menu_item_offset))
        display.xdo("click", "1")
        time.sleep(0.5)
        about_windows = [
            line for line in run("windows").splitlines() if "CayenChatについて" in line
        ]
        about = about_windows[0]
        window_id, geometry, _title = about.split("\t")
        x, y, width, height = map(
            int, re.fullmatch(r"(-?\d+),(-?\d+) (\d+)x(\d+)", geometry).groups()
        )
        expected_sizes = {(420, 480), (448, 548)} if gnome_shell else {(420, 480)}
        assert (width, height) in expected_sizes, geometry
        chat_ids = set()
        for candidate in chat_windows:
            candidate_id, _geometry, _title = candidate.split("\t")
            chat_ids.add(f"0x{int(candidate_id):x}")
        about_clients = []
        transients = []
        for candidate in about_windows:
            candidate_id, _candidate_geometry, _candidate_title = candidate.split("\t")
            transient = display.run(
                "xprop", "-id", candidate_id, "WM_TRANSIENT_FOR", capture_output=True, text=True
            ).stdout.strip()
            transients.append(transient)
            if any(chat_window_id in transient.lower() for chat_window_id in chat_ids):
                about_clients.append(candidate_id)
        assert about_clients, (chat_windows, about_windows, transients)
        client = next(
            line for line in about_windows if line.split("\t", 1)[0] == about_clients[0]
        )
        window_id, geometry, _title = client.split("\t")
        x, y, width, height = map(
            int, re.fullmatch(r"(-?\d+),(-?\d+) (\d+)x(\d+)", geometry).groups()
        )
        owner_geometry = chat_windows[-1].split("\t")[1]
        ox, oy, owner_width, owner_height = map(
            int, re.fullmatch(r"(-?\d+),(-?\d+) (\d+)x(\d+)", owner_geometry).groups()
        )
        assert abs(x + width / 2 - (ox + owner_width / 2)) <= 60, (owner_geometry, geometry)
        assert abs(y + height / 2 - (oy + owner_height / 2)) <= 60, (owner_geometry, geometry)
        print(f"About owner={chat_geometry} bounds={geometry} {transients}")
        return window_id

    start_args = ["start", "--app", args.app, "--screen", "1400x1000",
                  "--wm", args.wm, "--server", "127.0.0.1:9"]
    if not gnome_shell:
        start_args.extend(["--window-size", "1000x700"])
    run(*start_args)
    try:
        state = gui_session.load(session)
        display = gui_session.display_for(state)
        # A fresh Mutter Xvfb display can show the desktop's first-run tour.
        if "gnome" in args.wm.lower():
            time.sleep(2)
        display.xdo("mousemove", "602", "712")
        display.xdo("click", "1")
        time.sleep(0.5)
        # Dismiss the first-run overview when one is present.
        display.xdo("key", "Escape")
        time.sleep(0.5)
        # Check the startup position before moving the owner.
        chat_windows = [
            line for line in run("windows").splitlines()
            if "CayenChat" in line and "について" not in line
        ]
        chat = chat_windows[0]
        chat_id, _geometry, _title = chat.split("\t")
        if gnome_shell:
            # Mutter also lists its frame window; move the actual X11 client.
            chat_id, _geometry, _title = chat_windows[-1].split("\t")
        about_id = open_about(display)
        run("key", "alt+F4", "--no-shot")
        time.sleep(0.5)

        # Move and shrink the owner, then reopen at the same position several
        # times to exercise Mutter's intermittent transient placement.
        display.xdo("windowmove", chat_id, "80", "70")
        display.xdo("windowsize", chat_id, "620", "550")
        time.sleep(0.5)
        for trial in range(5):
            about_id = open_about(display)
            print(f"Moved owner reopen {trial + 1}/5")
            if trial < 4:
                run("key", "alt+F4", "--no-shot")
                time.sleep(0.5)

        display.xdo("windowsize", about_id, "360", "280")
        display.xdo("windowmove", about_id, "400", "300")
        time.sleep(0.5)
        resized = next(
            line for line in run("windows").splitlines()
            if "CayenChatについて" in line
        )
        _window_id, geometry, _title = resized.split("\t")
        x, y, width, height = map(int, re.fullmatch(r"(-?\d+),(-?\d+) (\d+)x(\d+)", geometry).groups())
        minimum_sizes = {(360, 280), (388, 348)} if gnome_shell else {(360, 280)}
        assert (width, height) in minimum_sizes, geometry
        if not gnome_shell:
            # xdotool reports the client origin; the button sits near its bottom right.
            button = Rect(x + 260, y + 198, 90, 46)
            before = Pixels(*display.grab()).cut(button)
            if len(before.colors()) < 2:
                raise AssertionError("the Close button is not visible before scrolling")
            display.xdo("mousemove", str(x + 150), str(y + 100))
            for _ in range(15):
                display.xdo("click", "5")
                time.sleep(0.04)
            time.sleep(0.5)
            after = Pixels(*display.grab()).cut(button)
            after.expect_same_as(before, what="the Close button after scrolling the About body")
            print("About Close button stays visible after scrolling at 360×280")
    finally:
        run("stop")


if __name__ == "__main__":
    main()
