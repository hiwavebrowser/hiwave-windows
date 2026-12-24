"""sg-diff nightly writes a triage table and fails on new differences.

    python scripts/tests/test_sg_nightly.py
"""

import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SCRIPT = REPO / "tools" / "sg-diff" / "nightly.sh"


def bash() -> str:
    git_bash = Path(r"C:\Program Files\Git\bin\bash.exe")
    if git_bash.is_file():
        return str(git_bash)
    found = shutil.which("bash")
    if found:
        return found
    raise unittest.SkipTest("bash is required to run nightly.sh")


def bash_path(path: Path | str) -> str:
    text = Path(path).resolve().as_posix()
    if len(text) >= 2 and text[1] == ":":
        return "/" + text[0].lower() + text[2:]
    return text


def engine_that_prints(text: str, directory: Path) -> list[str]:
    path = directory / "engine.py"
    path.write_text(
        "import pathlib, sys\n"
        "pathlib.Path(sys.argv[1]).read_text(encoding='utf-8')\n"
        f"sys.stdout.buffer.write({text!r}.encode('utf-8'))\n",
        encoding="utf-8",
    )
    return [sys.executable, str(path)]


def write_corpus(directory: Path, cases: list[dict]) -> None:
    directory.mkdir(parents=True, exist_ok=True)
    (directory / "nightly_cases.json").write_text(
        json.dumps({"cases": cases}), encoding="utf-8"
    )


def run_nightly(args: list[str]) -> subprocess.CompletedProcess:
    return subprocess.run(
        [bash(), bash_path(SCRIPT), *args],
        cwd=REPO,
        capture_output=True,
        text=True,
        encoding="utf-8",
    )


class Nightly(unittest.TestCase):
    def test_script_exists(self):
        self.assertTrue(SCRIPT.is_file(), "tools/sg-diff/nightly.sh is missing")

    def test_writes_triage_table_to_a_dated_folder_outside_the_repo(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            corpus = root / "corpus"
            out = root / "out"
            left_dir = root / "L"
            right_dir = root / "R"
            left_dir.mkdir()
            right_dir.mkdir()
            write_corpus(corpus, [{"name": "case", "js": "1+1"}])
            left = engine_that_prints("left\n# ok\n", left_dir)
            right = engine_that_prints("right\n# ok\n", right_dir)
            proc = run_nightly(
                [
                    "--out-root",
                    str(out),
                    "--corpus",
                    str(corpus),
                    "--date",
                    "2026-12-18",
                    "--skip-build",
                    "--left",
                    *left,
                    "--right",
                    *right,
                ]
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            dated = out / "2026-12-18"
            self.assertTrue(dated.is_dir())
            table = json.loads((dated / "triage.json").read_text(encoding="utf-8"))
            self.assertEqual(table["table"][0]["kind"], "output")
            self.assertEqual(table["table"][0]["count"], 1)
            self.assertFalse(str(dated.resolve()).startswith(str(REPO.resolve())))

    def test_same_differences_as_the_last_table_exit_zero(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            corpus = root / "corpus"
            out = root / "out"
            left_dir = root / "L"
            right_dir = root / "R"
            left_dir.mkdir()
            right_dir.mkdir()
            write_corpus(corpus, [{"name": "case", "js": "1+1"}])
            left = engine_that_prints("left\n# ok\n", left_dir)
            right = engine_that_prints("right\n# ok\n", right_dir)
            args = [
                "--out-root",
                str(out),
                "--corpus",
                str(corpus),
                "--skip-build",
                "--left",
                *left,
                "--right",
                *right,
            ]
            first = run_nightly([*args, "--date", "2026-12-17"])
            self.assertEqual(first.returncode, 0, first.stderr)
            second = run_nightly([*args, "--date", "2026-12-18"])
            self.assertEqual(second.returncode, 0, second.stderr)

    def test_new_difference_against_the_last_table_exits_nonzero(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            corpus = root / "corpus"
            out = root / "out"
            left_dir = root / "L"
            right_dir = root / "R"
            left_dir.mkdir()
            right_dir.mkdir()
            write_corpus(corpus, [{"name": "old", "js": "1"}])
            left = engine_that_prints("left\n# ok\n", left_dir)
            right = engine_that_prints("right\n# ok\n", right_dir)
            first = run_nightly(
                [
                    "--out-root",
                    str(out),
                    "--corpus",
                    str(corpus),
                    "--date",
                    "2026-12-17",
                    "--skip-build",
                    "--left",
                    *left,
                    "--right",
                    *right,
                ]
            )
            self.assertEqual(first.returncode, 0, first.stderr)
            write_corpus(
                corpus,
                [{"name": "old", "js": "1"}, {"name": "new", "js": "2"}],
            )
            second = run_nightly(
                [
                    "--out-root",
                    str(out),
                    "--corpus",
                    str(corpus),
                    "--date",
                    "2026-12-18",
                    "--skip-build",
                    "--left",
                    *left,
                    "--right",
                    *right,
                ]
            )
            self.assertNotEqual(second.returncode, 0)
            self.assertIn("new", second.stdout + second.stderr)

    def test_new_difference_keeps_failing_until_accepted(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            corpus = root / "corpus"
            out = root / "out"
            left_dir = root / "L"
            right_dir = root / "R"
            left_dir.mkdir()
            right_dir.mkdir()
            write_corpus(corpus, [{"name": "old", "js": "1"}])
            left = engine_that_prints("left\n# ok\n", left_dir)
            right = engine_that_prints("right\n# ok\n", right_dir)
            base = ["--out-root", str(out), "--corpus", str(corpus), "--skip-build", "--left", *left, "--right", *right]
            self.assertEqual(run_nightly([*base, "--date", "2026-12-17"]).returncode, 0)
            write_corpus(corpus, [{"name": "old", "js": "1"}, {"name": "new", "js": "2"}])
            self.assertEqual(run_nightly([*base, "--date", "2026-12-18"]).returncode, 1)
            # Without --accept, a rerun / next night MUST still fail.
            self.assertEqual(run_nightly([*base, "--date", "2026-12-19"]).returncode, 1)
            # Explicit --accept updates last.json so the following night passes.
            self.assertEqual(run_nightly([*base, "--date", "2026-12-19", "--accept"]).returncode, 0)
            self.assertEqual(run_nightly([*base, "--date", "2026-12-20"]).returncode, 0)

    def test_default_left_honors_cargo_target_dir(self):
        sys.path.insert(0, str(REPO / "tools" / "sg-diff"))
        import nightly  # noqa: E402

        old = os.environ.get("CARGO_TARGET_DIR")
        os.environ["CARGO_TARGET_DIR"] = str(Path("/custom/target"))
        try:
            left = nightly.default_left()
        finally:
            if old is None:
                os.environ.pop("CARGO_TARGET_DIR", None)
            else:
                os.environ["CARGO_TARGET_DIR"] = old
        expected = "sg-shell.exe" if os.name == "nt" else "sg-shell"
        self.assertEqual(Path(left[0]), Path("/custom/target") / "debug" / expected)

    def test_retention_keeps_only_last_n_dated_folders(self):
        sys.path.insert(0, str(REPO / "tools" / "sg-diff"))
        import nightly  # noqa: E402

        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            for day in ("2026-12-01", "2026-12-02", "2026-12-03", "2026-12-04"):
                (out / day).mkdir()
            (out / "notes").mkdir()
            removed = nightly.prune_dated_dirs(out, keep=2)
            self.assertEqual([p.name for p in removed], ["2026-12-01", "2026-12-02"])
            self.assertTrue((out / "2026-12-03").is_dir())
            self.assertTrue((out / "2026-12-04").is_dir())
            self.assertTrue((out / "notes").is_dir())

    def test_gate_busy_blocks_build(self):
        sys.path.insert(0, str(REPO / "tools" / "sg-diff"))
        import nightly  # noqa: E402

        with tempfile.TemporaryDirectory() as tmp:
            gate = Path(tmp)
            self.assertIsNone(nightly.check_gate_idle(gate))
            (gate / "gate.busy").write_text("1", encoding="utf-8")
            self.assertIsNotNone(nightly.check_gate_idle(gate))
            (gate / "gate.busy").unlink()
            (gate / "gate.handed").write_text("1", encoding="utf-8")
            self.assertIsNotNone(nightly.check_gate_idle(gate))

    def test_default_gate_dir_reads_gate_busy_sh(self):
        sys.path.insert(0, str(REPO / "tools" / "sg-diff"))
        import nightly  # noqa: E402

        old = os.environ.pop("GATE_BUSY_DIR", None)
        try:
            self.assertEqual(nightly.default_gate_dir().as_posix(), "/Users/Shared/hiwave-ci")
            os.environ["GATE_BUSY_DIR"] = "/custom/busy"
            self.assertEqual(nightly.default_gate_dir().as_posix(), "/custom/busy")
        finally:
            if old is None:
                os.environ.pop("GATE_BUSY_DIR", None)
            else:
                os.environ["GATE_BUSY_DIR"] = old


if __name__ == "__main__":
    unittest.main()
