"""EVERYDAY-TASKS: the runner's and SCROLL-FRAMES' tests (tools/everyday_tasks/test_run.py,
test_frames.py), here so the script guards run them: CI's python3 loop and pytest over scripts/tests,
and the gate's scripts stage. Nothing runs tests under tools/ by itself (rule 13).
"""
import pathlib
import sys

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[2] / "tools" / "everyday_tasks"))

from test_frames import *  # noqa: E402,F401,F403
from test_run import *  # noqa: E402,F401,F403

if __name__ == "__main__":
    for name, fn in list(globals().items()):
        if name.startswith("test_") and callable(fn):
            fn()
    print("ok")
