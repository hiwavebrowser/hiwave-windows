"""Every `scripts/tests/test_*.py` has a `__main__` runner, because CI runs it as `python3 <file>`.

The `script-guards` job loops over the files and runs each one with `python3 "$t"` (parity.yml). A file
of pytest-style `def test_...` functions with no `if __name__ == "__main__"` block imports, defines its
functions, and exits 0: it passes without running a single test. Two guards were in that state
(test_gate_warn_count.py, and test_panel_edits_gate.py from #1901 until #1913), and the only sign was a
green job. This guard is red on a file that has no runner.

A mention of `__main__` in a string or a comment is not a runner, so the check reads the syntax tree.
"""

import ast
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent


def has_runner(source: str) -> bool:
    """Whether the module has a top-level `if __name__ == "__main__":` block."""
    for node in ast.parse(source).body:
        if not isinstance(node, ast.If):
            continue
        test = node.test
        if (
            isinstance(test, ast.Compare)
            and isinstance(test.left, ast.Name)
            and test.left.id == "__name__"
            and len(test.ops) == 1
            and isinstance(test.ops[0], ast.Eq)
            and len(test.comparators) == 1
            and isinstance(test.comparators[0], ast.Constant)
            and test.comparators[0].value == "__main__"
        ):
            return True
    return False


def guards_without_a_runner(directory: Path) -> list:
    """Names of the `test_*.py` files in `directory` that CI would run without running a test.

    A file that does not parse is listed too: CI would fail it, but the reason belongs in this list.
    """
    missing = []
    for path in sorted(directory.glob("test_*.py")):
        try:
            ok = has_runner(path.read_text(encoding="utf-8"))
        except SyntaxError:
            ok = False
        if not ok:
            missing.append(path.name)
    return missing


def test_every_guard_in_the_repo_has_a_runner():
    missing = guards_without_a_runner(HERE)
    assert not missing, (
        "CI runs these as `python3 <file>` and they would pass without running a test: "
        f"{missing}. End each with the `if __name__ == \"__main__\":` runner the other guards use."
    )


def test_a_file_without_a_runner_is_found():
    with tempfile.TemporaryDirectory() as tmp:
        d = Path(tmp)
        (d / "test_has.py").write_text("def test_a():\n    assert True\n\nif __name__ == '__main__':\n    pass\n", encoding="utf-8")
        (d / "test_lacks.py").write_text("def test_a():\n    assert True\n", encoding="utf-8")
        assert guards_without_a_runner(d) == ["test_lacks.py"]


def test_the_word_main_in_a_string_or_comment_is_not_a_runner():
    with tempfile.TemporaryDirectory() as tmp:
        d = Path(tmp)
        (d / "test_string.py").write_text('"""Run as __main__ please."""\n# if __name__ == "__main__":\ndef test_a():\n    pass\n', encoding="utf-8")
        (d / "test_nested.py").write_text("def f():\n    if __name__ == '__main__':\n        pass\n", encoding="utf-8")
        (d / "test_other_name.py").write_text("if __name__ == 'x':\n    pass\n", encoding="utf-8")
        assert guards_without_a_runner(d) == ["test_nested.py", "test_other_name.py", "test_string.py"]


def test_a_file_that_does_not_parse_is_listed_not_skipped():
    with tempfile.TemporaryDirectory() as tmp:
        d = Path(tmp)
        (d / "test_broken.py").write_text("def test_a(:\n", encoding="utf-8")
        assert guards_without_a_runner(d) == ["test_broken.py"]


if __name__ == "__main__":
    # CI's guard loop runs `python3 <file>`: run every test_* function and
    # fail loudly (see test_worst_first_is_worst.py).
    failed = 0
    for _name, _fn in sorted(globals().items()):
        if _name.startswith("test_") and callable(_fn):
            try:
                _fn()
                print(f"ok {_name}")
            except AssertionError:
                import traceback
                traceback.print_exc()
                print(f"FAIL {_name}")
                failed = 1
    raise SystemExit(failed)
