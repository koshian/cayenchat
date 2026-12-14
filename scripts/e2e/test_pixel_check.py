#!/usr/bin/env python3
"""Checks the pure parts of pixel_check.py, without a display:

    python3 -m unittest discover -s scripts/e2e -p 'test_*.py'

Mostly that a wrong expectation fails, so the GUI checks built on it cannot
pass for nothing.
"""
import os, sys, unittest
from unittest.mock import Mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from pixel_check import (  # noqa: E402
    FixtureSession, PixelMismatch, Pixels, Rect, hex_color, parse_color)

A, B = (0x33, 0x66, 0xCC), (0xCC, 0x66, 0x33)


class PixelsTest(unittest.TestCase):
    def picture(self):
        return Pixels.from_rgb([[A, A, B], [A, A, B]])

    def test_parse_color(self):
        self.assertEqual(parse_color("#3366cc"), A)
        self.assertEqual(parse_color(0x3366CC), A)
        self.assertEqual(parse_color(A), A)
        self.assertEqual(hex_color(A), "#3366cc")
        with self.assertRaises(ValueError):
            parse_color("#fff")

    def test_cut_keeps_only_the_rectangle(self):
        cut = self.picture().cut(Rect(1, 0, 2, 2))
        self.assertEqual(cut.colors(), {A: 2, B: 2})
        self.assertEqual(cut.rgb(1, 1), B)

    def test_cut_outside_the_picture_fails(self):
        with self.assertRaises(PixelMismatch):
            self.picture().cut(Rect(2, 0, 2, 1))

    def test_uniform(self):
        self.picture().cut(Rect(0, 0, 2, 2)).expect_uniform("#3366cc")
        with self.assertRaises(PixelMismatch):
            self.picture().expect_uniform("#3366cc")
        with self.assertRaises(PixelMismatch):
            self.picture().cut(Rect(0, 0, 2, 2)).expect_uniform("#3366cd")
        self.picture().cut(Rect(0, 0, 2, 2)).expect_uniform("#3366cd", tolerance=1)

    def test_present_and_absent(self):
        picture = self.picture()
        picture.expect_present(B)
        picture.cut(Rect(0, 0, 2, 2)).expect_absent(B)
        with self.assertRaises(PixelMismatch):
            picture.expect_absent(B)
        with self.assertRaises(PixelMismatch):
            picture.cut(Rect(0, 0, 2, 2)).expect_present(B)

    def test_png_round_trip(self):
        picture = self.picture()
        again = Pixels.from_png(picture.to_png())
        self.assertEqual(again.rows, picture.rows)
        with self.assertRaises(ValueError):
            Pixels.from_png(b"not a png")

    def test_same_as_reference_fails_on_a_changed_pixel(self):
        picture = self.picture()
        picture.expect_same_as(Pixels.from_rgb([[A, A, B], [A, A, B]]))
        changed = Pixels.from_rgb([[A, A, B], [A, (0x33, 0x66, 0xCD), B]])
        with self.assertRaises(PixelMismatch):
            picture.expect_same_as(changed)
        picture.expect_same_as(changed, tolerance=1)
        self.assertEqual(picture.difference(changed), (1, (1, 1)))
        with self.assertRaises(PixelMismatch):
            picture.expect_same_as(picture.cut(Rect(0, 0, 2, 2)))


class ExpectScreenTest(unittest.TestCase):
    def session(self, *colors):
        """A session that is never started, showing `colors` one per capture
        and then the last one for good."""
        session = FixtureSession.__new__(FixtureSession)
        frames = [Pixels.from_rgb([[color]]) for color in colors]
        session.screen = lambda what: frames.pop(0) if len(frames) > 1 else frames[0]
        return session

    def test_waits_past_a_screen_that_is_not_complete(self):
        self.session((0, 0, 0), A).expect_screen(lambda screen: screen.expect_uniform(A))

    def test_a_wrong_expectation_still_fails(self):
        with self.assertRaises(PixelMismatch):
            self.session(A).expect_screen(lambda screen: screen.expect_uniform(B), timeout=0.01)

    def test_screen_waits_past_a_settled_black_frame(self):
        import gui_session
        session = FixtureSession.__new__(FixtureSession)
        session.directory = "unused"
        session.last_shot = None
        class Display:
            def save(self, shot, what):
                return what

        original_load = gui_session.load
        original_display_for = gui_session.display_for
        original_settle = gui_session.settle
        captures = iter([Pixels.from_rgb([[(0, 0, 0)]]), Pixels.from_rgb([[A]])])
        gui_session.load = lambda _: {}
        gui_session.display_for = lambda _: Display()

        def settle(*_args, **_kwargs):
            picture = next(captures)
            return (picture.width, picture.height, picture.rows), True

        gui_session.settle = settle
        try:
            self.assertEqual(session.screen().rgb(0, 0), A)
        finally:
            gui_session.load = original_load
            gui_session.display_for = original_display_for
            gui_session.settle = original_settle


class FixtureSessionCleanupTest(unittest.TestCase):
    def session(self):
        session = FixtureSession.__new__(FixtureSession)
        session.listener = Mock()
        session.scratch = Mock()
        session.run = lambda *_: None
        return session

    def test_cleans_temporary_directory_after_success(self):
        session = self.session()
        session.__exit__(None, None, None)
        session.scratch.cleanup.assert_called_once_with()

    def test_keeps_temporary_directory_for_pixel_mismatch(self):
        session = self.session()
        session.__exit__(PixelMismatch, PixelMismatch("expected color"), None)
        session.scratch.cleanup.assert_not_called()

    def test_cleans_temporary_directory_for_other_failures(self):
        session = self.session()
        session.__exit__(RuntimeError, RuntimeError("other failure"), None)
        session.scratch.cleanup.assert_called_once_with()


if __name__ == "__main__":
    unittest.main()
