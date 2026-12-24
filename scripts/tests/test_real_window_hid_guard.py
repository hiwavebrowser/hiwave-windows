#!/usr/bin/env python3
"""The real-window driver's HID guard knows our own wheel events (tools/real_window/driver.py).

The guard stops a run when the seat went idle more recently than our last event: someone else touched it.
`hw` records "our last event" only for HID_COMMANDS, and `wheel` was not one, so our own wheel gesture
reset the idle clock without being recorded as ours. A burst of three phased wheel gestures (~3 s)
followed by a pointer move then read as a person at the machine and stopped (the #2020 input A/B on
aftermath, twice, "HID idle 1.2 s, our last event 4.1 s ago").

No app, no hwdrive: a fake seat keeps the clock and the time of the last input, and `hw`'s subprocess
answers as hwdrive would, taking the gesture's time.

Pure Python standard library only (script-guards CI lane; the gate's pscripts stage runs it too).
Run: python3 scripts/tests/test_real_window_hid_guard.py
"""
import pathlib
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[2] / "tools" / "real_window"))
import driver  # noqa: E402

PID = 4242
TAKES = {"wheel": 3.0, "move": 0.02}   # seconds hwdrive spends posting the events


class Seat:
    """The machine's clock and HID idle time; every posted event (ours or a person's) resets idle."""

    def __init__(self):
        self.now = 1_800_000_000.0
        self.last_input = self.now - 600.0

    def time(self):
        return self.now

    def touch(self):
        self.last_input = self.now

    def idle(self):
        return self.now - self.last_input

    def run(self, argv, **_kw):
        cmd = argv[1]
        self.now += TAKES.get(cmd, 0.0)
        if cmd in TAKES:
            self.touch()
        return mock.Mock(returncode=0, stdout='{"ok": true}\n', stderr="")


class HidGuard(unittest.TestCase):
    def setUp(self):
        self.seat = Seat()
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        d = object.__new__(driver.Driver)
        d.hwdrive = pathlib.Path("/fake/hwdrive")
        self.d = d
        patches = [
            mock.patch.object(driver.Driver, "LAST_HID", pathlib.Path(tmp.name) / "last_hid"),
            mock.patch.object(driver.Driver, "hid_idle_seconds", staticmethod(self.seat.idle)),
            mock.patch.object(driver.Driver, "frontmost_pid", lambda _self: PID),
            mock.patch.object(driver.time, "time", self.seat.time),
            mock.patch.object(driver.subprocess, "run", self.seat.run),
        ]
        for p in patches:
            p.start()
            self.addCleanup(p.stop)

    def test_our_wheel_gesture_then_a_move_is_not_a_person(self):
        self.d.hw("move", PID, 640, 400)
        self.seat.now += 0.3
        self.d.hw("wheel", PID, 640, 400, -40, 40, 16)
        self.seat.now += 0.5
        self.d.hw("move", PID, 650, 400)   # raised HidUnsafe while wheel was not ours

    def test_a_person_after_our_wheel_still_stops_the_run(self):
        self.d.hw("move", PID, 640, 400)
        self.d.hw("wheel", PID, 640, 400, -40, 40, 16)
        self.seat.now += 3.0
        self.seat.touch()                  # someone moves the mouse, after our last recorded event
        self.seat.now += 0.5
        with self.assertRaises(driver.HidUnsafe):
            self.d.hw("move", PID, 650, 400)

    def test_wheel_is_a_hid_command(self):
        self.assertIn("wheel", driver.Driver.HID_COMMANDS)


if __name__ == "__main__":
    unittest.main()
