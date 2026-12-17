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
    args = parser.parse_args()
    session = os.path.abspath(args.session)
    command = os.path.join(HERE, "gui_session.py")

    def run(*parts):
        invocation = [sys.executable, command, "--session", session, *parts]
        result = subprocess.run(invocation, capture_output=True, text=True)
        if result.returncode:
            raise RuntimeError(
                f"{invocation!r} exited with {result.returncode}\n"
                f"stdout:\n{result.stdout}\nstderr:\n{result.stderr}"
            )
        return result.stdout.strip()

    run("start", "--app", args.app, "--window-size", "1000x700", "--screen", "1400x1000",
        "--wm", "openbox", "--server", "127.0.0.1:9")
    try:
        state = gui_session.load(session)
        display = gui_session.display_for(state)
        chat = next(line for line in run("windows").splitlines() if "CayenChat" in line)
        chat_id, _geometry, _title = chat.split("\t")
        # Put the owner off the screen center so About's placement is observable.
        display.xdo("windowmove", chat_id, "80", "70")
        time.sleep(0.5)
        chat = next(line for line in run("windows").splitlines() if "CayenChat" in line)
        _chat_id, chat_geometry, _title = chat.split("\t")
        cx, cy, chat_width, chat_height = map(
            int, re.fullmatch(r"(-?\d+),(-?\d+) (\d+)x(\d+)", chat_geometry).groups()
        )
        # Open Help → About CayenChat.
        display.xdo("mousemove", str(cx + 293), str(cy - 6))
        display.xdo("click", "1")
        time.sleep(0.2)
        display.xdo("mousemove", str(cx + 348), str(cy + 31))
        display.xdo("click", "1")
        time.sleep(0.5)
        about = next(
            line for line in run("windows").splitlines()
            if "CayenChatについて" in line
        )
        window_id, geometry, _title = about.split("\t")
        x, y, width, height = map(int, re.fullmatch(r"(-?\d+),(-?\d+) (\d+)x(\d+)", geometry).groups())
        assert (width, height) == (420, 480), geometry
        assert abs(x + width / 2 - (cx + chat_width / 2)) <= 60, (chat_geometry, geometry)
        assert abs(y + height / 2 - (cy + chat_height / 2)) <= 60, (chat_geometry, geometry)

        display.xdo("windowsize", window_id, "360", "280")
        display.xdo("windowmove", window_id, "400", "300")
        time.sleep(0.5)
        resized = next(
            line for line in run("windows").splitlines()
            if "CayenChatについて" in line
        )
        _window_id, geometry, _title = resized.split("\t")
        x, y, width, height = map(int, re.fullmatch(r"(-?\d+),(-?\d+) (\d+)x(\d+)", geometry).groups())
        assert (width, height) == (360, 280), geometry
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
