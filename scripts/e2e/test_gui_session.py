#!/usr/bin/env python3
"""Checks that gui_session.py keeps to its session directory and away from
the user's passwords, without starting a display:

    python3 -m unittest discover -s scripts/e2e -p 'test_*.py'
"""
import argparse, json, os, shlex, signal, subprocess, sys, tempfile, time, unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import gui_session  # noqa: E402

SCRIPT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "gui_session.py")


class SessionDirectory(unittest.TestCase):
    def setUp(self):
        self.scratch = tempfile.TemporaryDirectory()
        self.directory = self.scratch.name

    def tearDown(self):
        self.scratch.cleanup()

    def write(self, *parts):
        path = os.path.join(self.directory, *parts)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w") as file:
            file.write("keep")
        return path

    def test_start_refuses_a_directory_it_did_not_make(self):
        notes = self.write("notes.txt")
        result = subprocess.run([sys.executable, SCRIPT, "--session", self.directory, "start",
                                 "--app", sys.executable], capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("not made by gui_session.py", result.stderr)
        self.assertTrue(os.path.exists(notes))
        self.assertEqual(os.listdir(self.directory), ["notes.txt"])

    def test_an_empty_directory_becomes_a_session(self):
        gui_session.prepare_directory(self.directory, keep=False)
        self.assertTrue(os.path.exists(os.path.join(self.directory, gui_session.MARKER)))

    def test_clearing_a_session_removes_only_its_own_entries(self):
        gui_session.prepare_directory(self.directory, keep=False)
        shot = self.write("shots", "01_started.png")
        settings = self.write("home", "config", "CayenChat", "settings.json")
        notes = self.write("notes.txt")
        gui_session.prepare_directory(self.directory, keep=False)
        self.assertFalse(os.path.exists(shot))
        self.assertFalse(os.path.exists(settings))
        self.assertTrue(os.path.exists(notes))

    def test_keep_leaves_the_session_as_it_is(self):
        gui_session.prepare_directory(self.directory, keep=False)
        settings = self.write("home", "config", "CayenChat", "settings.json")
        gui_session.prepare_directory(self.directory, keep=True)
        self.assertTrue(os.path.exists(settings))


class FirstFrame(unittest.TestCase):
    def test_black_frame_is_not_a_drawn_frame(self):
        class Display:
            def __init__(self):
                self.frames = [(1, 1, [b"\0\0\0\xff"]), (1, 1, [b"\x01\0\0\xff"])]

            def xdo(self, *args):
                pass

            def grab(self):
                return self.frames.pop(0)

        state = {"pids": {"app": os.getpid()}}
        args = argparse.Namespace(window_size=None)
        display = Display()
        original_wait = gui_session.wait_for_window
        original_save = gui_session.save
        try:
            gui_session.wait_for_window = lambda *args: "1"
            gui_session.save = lambda *args, **kwargs: None
            gui_session.first_frame(display, state, args)
        finally:
            gui_session.wait_for_window = original_wait
            gui_session.save = original_save
        self.assertEqual(display.frames, [])


class ConcurrentStart(unittest.TestCase):
    """Stand-ins take the place of Xvfb and the app and record their PIDs."""

    def test_one_of_two_starts_wins_and_stop_leaves_nothing_running(self):
        with tempfile.TemporaryDirectory() as scratch:
            pids = os.path.join(scratch, "pids")
            record = f"echo $$ >> {shlex.quote(pids)}\n"

            def stand_in(name, script):
                path = os.path.join(scratch, name)
                with open(path, "w") as file:
                    file.write(script)
                os.chmod(path, 0o755)
                return path

            # The pause before naming a display (`-displayfd`, the last
            # argument pair) keeps both starts in flight together.
            stand_in("Xvfb", f"#!{sys.executable}\nimport os, sys, time\n"
                     f"open({pids!r}, 'a').write(f'{{os.getpid()}}\\n')\n"
                     "time.sleep(1)\nos.write(int(sys.argv[-1]), b'99\\n')\ntime.sleep(60)\n")
            app = stand_in("app", "#!/bin/sh\n" + record + "exec sleep 60\n")
            # There is no screen to wait for, so the first frame is skipped.
            driver = ("import sys; sys.path.insert(0, sys.argv.pop(1)); import gui_session; "
                      "gui_session.first_frame = lambda *args: None; gui_session.main()")
            session = os.path.join(scratch, "session")
            command = [sys.executable, "-c", driver, os.path.dirname(SCRIPT),
                       "--session", session, "start", "--app", app]
            env = dict(os.environ, PATH=scratch + os.pathsep + os.environ["PATH"])

            def recorded():
                try:
                    with open(pids) as file:
                        return [int(line) for line in file.read().split()]
                except FileNotFoundError:
                    return []

            try:
                starts = [subprocess.Popen(command, env=env, stdout=subprocess.DEVNULL,
                                           stderr=subprocess.PIPE, text=True) for _ in range(2)]
                results = [(start.communicate(timeout=60)[1], start.returncode) for start in starts]
                self.assertEqual(sorted(code for _, code in results), [0, 1], results)
                self.assertIn("another `start` is running", "".join(error for error, _ in results))
                deadline = time.time() + 10
                while len(recorded()) < 2 and time.time() < deadline:
                    time.sleep(0.1)
                subprocess.run([sys.executable, SCRIPT, "--session", session, "stop"],
                               check=True, capture_output=True)
                self.assertEqual(len(recorded()), 2, "one Xvfb and one app")
                self.assertEqual([pid for pid in recorded() if gui_session.alive(pid)], [])
            finally:
                for pid in recorded():
                    if gui_session.alive(pid):
                        os.kill(pid, signal.SIGKILL)


class Passwords(unittest.TestCase):
    def test_copied_settings_keep_passwords_in_the_session(self):
        with tempfile.NamedTemporaryFile("w", suffix=".json", delete=False) as file:
            json.dump({"version": 15, "credential_backend": "system",
                       "servers": [{"id": "a", "host": "irc.example", "port": 6697}]}, file)
        try:
            args = argparse.Namespace(settings=file.name)
            settings = json.loads(gui_session.settings_json(args))
        finally:
            os.remove(file.name)
        self.assertEqual(settings["credential_backend"], "local_file")
        self.assertEqual(settings["servers"][0]["host"], "irc.example")

    def test_the_app_cannot_reach_the_desktop_session_bus(self):
        with tempfile.TemporaryDirectory() as directory:
            base = {"DBUS_SESSION_BUS_ADDRESS": "unix:path=/run/user/1000/bus",
                    "XDG_RUNTIME_DIR": "/run/user/1000", "HOME": "/home/user",
                    "WAYLAND_DISPLAY": "wayland-0", "PATH": "/usr/bin"}
            extra = ["DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/1000/bus", "HOME=/home/user"]
            env = gui_session.app_env(base, directory, ":98", extra)
            self.assertNotIn("DBUS_SESSION_BUS_ADDRESS", env)
            self.assertNotIn("WAYLAND_DISPLAY", env)
            for key in ("HOME", "XDG_RUNTIME_DIR", "XDG_CONFIG_HOME", "XDG_DATA_HOME",
                        "XDG_CACHE_HOME", "CAYENCHAT_TEST_DIR"):
                self.assertTrue(env[key].startswith(directory + os.sep), key)
            self.assertEqual(env["PATH"], os.path.join(directory, "bin") + os.pathsep + "/usr/bin")

    def test_opened_links_are_recorded_in_the_session(self):
        with tempfile.TemporaryDirectory() as directory:
            env = gui_session.app_env({"PATH": "/usr/bin"}, directory, ":98")
            urls = ["https://example.org/a_(b)", "https://x.example/it's here"]
            subprocess.run(["xdg-open", urls[0]], env=env, check=True)
            subprocess.run(["gio", "open", urls[1]], env=env, check=True)
            with open(os.path.join(directory, "opened.txt")) as file:
                self.assertEqual(file.read().splitlines(), urls)
            for name in gui_session.OPENERS:
                self.assertTrue(os.access(os.path.join(directory, "bin", name), os.X_OK), name)

    def test_opened_prints_only_new_links(self):
        with tempfile.TemporaryDirectory() as directory:
            with open(os.path.join(directory, "state.json"), "w") as file:
                json.dump({"dir": directory, "pids": {}}, file)
            opened = os.path.join(directory, "opened.txt")

            def run(*extra):
                return subprocess.run([sys.executable, SCRIPT, "--session", directory, "opened", *extra],
                                      capture_output=True, text=True, check=True).stdout

            self.assertEqual(run(), "")
            with open(opened, "w") as file:
                file.write("https://one.example\n")
            self.assertEqual(run(), "https://one.example\n")
            with open(opened, "a") as file:
                file.write("https://two.example\n")
            self.assertEqual(run(), "https://two.example\n")
            self.assertEqual(run("--all"), "https://one.example\nhttps://two.example\n")


if __name__ == "__main__":
    unittest.main()
