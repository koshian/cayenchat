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

    def open_about(display, centered=True):
        windows = run("windows").splitlines()
        chat_windows = [line for line in windows if "CayenChat" in line and "について" not in line]
        chat_window = chat_windows[-1] if gnome_shell else chat_windows[0]
        chat_id, _chat_geometry, _title = chat_window.split("\t")
        display.xdo("windowfocus", chat_id)
        display.xdo("key", "alt+h")
        time.sleep(0.2)
        display.xdo("key", "Down")
        display.xdo("key", "Return")
        about_windows = []
        deadline = time.monotonic() + 2
        while not about_windows and time.monotonic() < deadline:
            about_windows = [
                line for line in run("windows").splitlines() if "CayenChatについて" in line
            ]
            if not about_windows:
                time.sleep(0.01)
        assert about_windows, "About did not appear"
        about = about_windows[0]
        window_id, geometry, _title = about.split("\t")
        x, y, width, height = map(
            int, re.fullmatch(r"(-?\d+),(-?\d+) (\d+)x(\d+)", geometry).groups()
        )
        expected_sizes = {(420, 480), (448, 548)} if gnome_shell else {(420, 480)}
        assert (width, height) in expected_sizes, geometry
        about_owners = []
        transients = []
        for candidate in about_windows:
            candidate_id, _candidate_geometry, _candidate_title = candidate.split("\t")
            transient = display.run(
                "xprop", "-id", candidate_id, "WM_TRANSIENT_FOR", capture_output=True, text=True
            ).stdout.strip()
            transients.append(transient)
            match = re.search(r"window id # (0x[0-9a-fA-F]+)", transient)
            if match:
                owner_id = int(match.group(1), 16)
                owner = next(
                    (
                        line
                        for line in chat_windows
                        if int(line.split("\t", 1)[0]) == owner_id
                    ),
                    None,
                )
                if owner:
                    about_owners.append((candidate_id, owner))
        assert about_owners, (chat_windows, about_windows, transients)
        client_id, owner = about_owners[0]
        client = next(line for line in about_windows if line.split("\t", 1)[0] == client_id)
        window_id, geometry, _title = client.split("\t")
        x, y, width, height = map(
            int, re.fullmatch(r"(-?\d+),(-?\d+) (\d+)x(\d+)", geometry).groups()
        )
        owner_geometry = owner.split("\t")[1]
        ox, oy, owner_width, owner_height = map(
            int, re.fullmatch(r"(-?\d+),(-?\d+) (\d+)x(\d+)", owner_geometry).groups()
        )
        mapped_geometry = geometry
        time.sleep(0.3)
        settled = next(
            line for line in run("windows").splitlines() if line.startswith(f"{window_id}\t")
        )
        settled_geometry = settled.split("\t")[1]
        mapped = tuple(
            map(
                int,
                re.fullmatch(r"(-?\d+),(-?\d+) (\d+)x(\d+)", mapped_geometry).groups(),
            )
        )
        settled_bounds = tuple(
            map(int, re.fullmatch(r"(-?\d+),(-?\d+) (\d+)x(\d+)", settled_geometry).groups())
        )
        assert abs(mapped[0] - settled_bounds[0]) <= 2 and abs(mapped[1] - settled_bounds[1]) <= 2, (
            mapped_geometry,
            settled_geometry,
        )
        if not centered:
            print(f"About owner={owner_geometry} settled={settled_geometry}")
            return window_id, settled_bounds
        assert abs(settled_bounds[0] + settled_bounds[2] / 2 - (ox + owner_width / 2)) <= 3, (
            owner_geometry,
            settled_geometry,
        )
        assert abs(settled_bounds[1] + settled_bounds[3] / 2 - (oy + owner_height / 2)) <= 3, (
            owner_geometry,
            settled_geometry,
        )
        print(
            f"About owner={owner_geometry} mapped={mapped_geometry} "
            f"settled={settled_geometry} {transients}"
        )
        return window_id, settled_bounds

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
        about_id, _bounds = open_about(display)
        run("key", "alt+F4", "--no-shot")
        time.sleep(0.5)

        # Move and shrink the owner, then reopen at the same position several
        # times to exercise Mutter's intermittent transient placement.
        display.xdo("windowmove", chat_id, "80", "70")
        # Matching About's height exposes frame-gravity offsets directly.
        display.xdo("windowsize", chat_id, "620", "480")
        time.sleep(0.5)
        for trial in range(5):
            about_id, _bounds = open_about(display)
            print(f"Moved owner reopen {trial + 1}/5")
            if trial < 4:
                run("key", "alt+F4", "--no-shot")
                time.sleep(0.5)

        # An owner near the top or bottom edge must not push About off screen:
        # the window manager's placement is kept, not moved again after mapping.
        run("key", "alt+F4", "--no-shot")
        time.sleep(0.5)
        display.xdo("windowsize", chat_id, "620", "290")
        for owner_y in ("20", "640"):
            display.xdo("windowmove", chat_id, "80", owner_y)
            time.sleep(0.5)
            about_edge, edge = open_about(display, centered=False)
            info = display.run("xwininfo", "-id", about_edge, capture_output=True, text=True).stdout
            # xwininfo gives the true client origin and the frame's top offset;
            # xdotool's Y can include window-manager decorations.
            top = int(re.search(r"Absolute upper-left Y:\s+(-?\d+)", info).group(1))
            frame = int(re.search(r"Relative upper-left Y:\s+(-?\d+)", info).group(1))
            assert top - frame >= 0 and top + edge[3] <= 1000, (owner_y, top, frame, edge)
            print(f"About stays on screen with the owner at y={owner_y}: client y={top}")
            run("key", "alt+F4", "--no-shot")
            time.sleep(0.5)
        about_id, _bounds = open_about(display, centered=False)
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
