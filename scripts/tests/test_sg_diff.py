"""sg-diff reports a disagreement between two engines.

A fake pair of engines is the check CI runs: one program, two different
results, one JSON difference. The live test is lane-only. CI does not build
the shell, so it skips unless sg-shell and Node are both on the machine, and
then it only checks that both shells ran a fixed program.

    python scripts/tests/test_sg_diff.py
"""

import io
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from contextlib import redirect_stdout
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
TOOL = REPO / "tools" / "sg-diff"
sys.path.insert(0, str(TOOL))

import sg_diff  # noqa: E402

LEFT_TEXT = "left-value\n# ok\n"
RIGHT_TEXT = "right-value\n# ok\n"
PROGRAM = {"source": "known", "name": "case", "js": "1+1"}


def engine_that_prints(text: str, directory: Path) -> list[str]:
    path = directory / "engine.py"
    path.write_text(
        "import pathlib, sys\n"
        "pathlib.Path(sys.argv[1]).read_text(encoding='utf-8')\n"
        f"sys.stdout.buffer.write({text!r}.encode('utf-8'))\n",
        encoding="utf-8",
    )
    return [sys.executable, str(path)]


def engine_file(directory: Path, body: str) -> list[str]:
    path = directory / "engine.py"
    path.write_text(body, encoding="utf-8")
    return [sys.executable, str(path)]


def sg_shell() -> Path | None:
    name = "sg-shell.exe" if os.name == "nt" else "sg-shell"
    roots = []
    if os.environ.get("CARGO_TARGET_DIR"):
        roots.append(Path(os.environ["CARGO_TARGET_DIR"]))
    roots.append(REPO / "target")
    for root in roots:
        path = root / "debug" / name
        if path.is_file():
            return path
    return None


class Corpus(unittest.TestCase):
    def test_keeps_js_programs_and_counts_the_rest(self):
        import corpus

        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "nums_cases.json").write_text(
                json.dumps(
                    {
                        "cases": [
                            {"name": "add", "js": "1+1"},
                            {"name": "paint", "script": "not a program"},
                        ]
                    }
                ),
                encoding="utf-8",
            )
            (root / "notes.json").write_text('{"cases":[{"name":"nope","js":"1"}]}', encoding="utf-8")
            programs, skipped = corpus.load_corpus(root)
        self.assertEqual(skipped, 1)
        self.assertEqual(programs, [{"source": "nums_cases.json", "name": "add", "js": "1+1"}])

    def test_generator_writes_only_the_given_file(self):
        import corpus

        committed = REPO / "tools" / "parity_oracle" / "eval_order_cases.json"
        before = committed.read_bytes()
        with tempfile.TemporaryDirectory() as tmp:
            dest = Path(tmp) / "out.json"
            programs = corpus.generate_eval_order(3, dest)
        self.assertEqual(committed.read_bytes(), before)
        self.assertEqual([p["name"] for p in programs], ["fuzz-000", "fuzz-001", "fuzz-002"])
        self.assertTrue(all(p["js"] and p["source"] == "gen_eval_order_cases.py" for p in programs))

    def test_real_corpus_has_programs_and_skips(self):
        import corpus

        programs, skipped = corpus.load_corpus(REPO / "tools" / "parity_oracle")
        self.assertGreater(len(programs), 0)
        self.assertGreater(skipped, 0)
        self.assertTrue(any(p["source"] == "eval_order_cases.json" for p in programs))

    def test_load_test262_language_skips_fixtures(self):
        import corpus

        with tempfile.TemporaryDirectory() as tmp:
            suite = Path(tmp)
            lang = suite / "test" / "language" / "expressions"
            lang.mkdir(parents=True)
            (lang / "add.js").write_text("1 + 1;\n", encoding="utf-8")
            (lang / "helper_FIXTURE.js").write_text("var x = 1;\n", encoding="utf-8")
            other = suite / "test" / "built-ins" / "Array"
            other.mkdir(parents=True)
            (other / "push.js").write_text("[].push(1);\n", encoding="utf-8")
            programs = corpus.load_test262_language(suite)
        self.assertEqual(len(programs), 1)
        self.assertEqual(programs[0]["source"], "test262/language")
        self.assertEqual(programs[0]["name"], "test/language/expressions/add.js")
        self.assertEqual(programs[0]["js"], "1 + 1;\n")

    def test_load_jetstream_loads_js_workloads_and_skips_non_js(self):
        import corpus

        with tempfile.TemporaryDirectory() as tmp:
            js_dir = Path(tmp) / "jetstream"
            (js_dir / "nested").mkdir(parents=True)
            (js_dir / "raytrace.js").write_text("class Benchmark { runIteration() {} }\n", encoding="utf-8")
            (js_dir / "nested" / "splay.js").write_text("function splay() {}\n", encoding="utf-8")
            (js_dir / "README.md").write_text("ignore me\n", encoding="utf-8")
            programs = corpus.load_jetstream(js_dir)
        self.assertEqual([p["name"] for p in programs], ["nested/splay.js", "raytrace.js"])
        self.assertTrue(all(p["source"] == "jetstream" for p in programs))


class Report(unittest.TestCase):
    def test_known_disagreement_is_one_json_difference(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "L").mkdir()
            (root / "R").mkdir()
            left = engine_that_prints(LEFT_TEXT, root / "L")
            right = engine_that_prints(RIGHT_TEXT, root / "R")
            rows, summary = sg_diff.compare_programs([PROGRAM], left, right, timeout=5)
        self.assertEqual(
            summary,
            {"compared": 1, "differences": 1, "engine_errors": 0, "both_errors": 0},
        )
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["name"], "case")
        self.assertEqual(rows[0]["left"], LEFT_TEXT)
        self.assertEqual(rows[0]["right"], RIGHT_TEXT)
        self.assertEqual(json.loads(json.dumps(rows[0]))["source"], "known")

    def test_agreement_prints_nothing_but_the_summary(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "E").mkdir()
            (root / "one_cases.json").write_text(
                json.dumps({"cases": [{"name": "n", "js": "1"}]}), encoding="utf-8"
            )
            cmd = engine_that_prints("same\n# ok\n", root / "E")
            script = TOOL / "sg_diff.py"
            proc = subprocess.run(
                [sys.executable, str(script), "--left", *cmd, "--right", *cmd,
                 "--corpus", str(root), "--timeout", "5"],
                capture_output=True, text=True, encoding="utf-8",
            )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        body = json.loads(proc.stdout)
        self.assertGreaterEqual(body.pop("elapsed_s"), 0)
        self.assertEqual(
            body,
            {"compared": 1, "differences": 0, "engine_errors": 0, "both_errors": 0, "skipped": 0},
        )

    def test_engine_failure_is_a_difference(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "E").mkdir()
            good = engine_that_prints("ok\n# ok\n", root / "E")
            bad = [sys.executable, "-c", "import sys; sys.exit(3)"]
            rows, summary = sg_diff.compare_programs(
                [{"source": "known", "name": "boom", "js": "1"}],
                bad,
                good,
                timeout=5,
            )
        self.assertEqual(summary["engine_errors"], 1)
        self.assertEqual(summary["both_errors"], 0)
        self.assertEqual(summary["differences"], 1)
        self.assertEqual(rows[0]["left_error"], "exit 3")
        self.assertEqual(rows[0]["right"], "ok\n# ok\n")

    def test_same_engine_error_is_not_a_difference(self):
        bad = [sys.executable, "-c", "import sys; sys.exit(3)"]
        rows, summary = sg_diff.compare_programs([PROGRAM], bad, bad, timeout=5)
        self.assertEqual(rows, [])
        self.assertEqual(summary["differences"], 0)
        self.assertEqual(summary["both_errors"], 1)
        self.assertEqual(summary["engine_errors"], 0)

    def test_over_cap_stops_the_engine(self):
        old = getattr(sg_diff, "OUTPUT_CAP", 1_000_000)
        sg_diff.OUTPUT_CAP = 64
        try:
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                (root / "L").mkdir()
                (root / "R").mkdir()
                huge = engine_file(
                    root / "L",
                    "import sys, time\n"
                    "sys.stdout.buffer.write(b'x' * 200)\n"
                    "sys.stdout.buffer.flush()\n"
                    "time.sleep(30)\n",
                )
                other = engine_that_prints("ok\n# ok\n", root / "R")
                started = time.monotonic()
                rows, summary = sg_diff.compare_programs([PROGRAM], huge, other, timeout=3)
                elapsed = time.monotonic() - started
        finally:
            sg_diff.OUTPUT_CAP = old
        self.assertLess(elapsed, 2.5, rows)
        self.assertEqual(rows[0]["left_error"], "output too large")
        self.assertEqual(summary["engine_errors"], 1)
        self.assertEqual(summary["differences"], 1)

    def test_reported_stdout_is_clipped(self):
        old = getattr(sg_diff, "REPORT_CAP", 4096)
        sg_diff.REPORT_CAP = 16
        try:
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                (root / "L").mkdir()
                (root / "R").mkdir()
                left = engine_that_prints("a" * 100 + "\n# ok\n", root / "L")
                right = engine_that_prints("b" * 100 + "\n# ok\n", root / "R")
                rows, _summary = sg_diff.compare_programs([PROGRAM], left, right, timeout=5)
        finally:
            sg_diff.REPORT_CAP = old
        self.assertEqual(rows[0]["left"], "a" * 16 + "…(106 bytes)")
        self.assertEqual(rows[0]["right"], "b" * 16 + "…(106 bytes)")

    def test_out_saves_programs_and_drops_the_rest(self):
        old_files = getattr(sg_diff, "SAVE_FILES", 200)
        old_bytes = getattr(sg_diff, "SAVE_BYTES", 64 * 1024)
        sg_diff.SAVE_FILES = 1
        sg_diff.SAVE_BYTES = 4
        try:
            with tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp) / "corpus"
                out = Path(tmp) / "out"
                root.mkdir()
                (root / "E").mkdir()
                (root / "few_cases.json").write_text(
                    json.dumps(
                        {
                            "cases": [
                                {"name": "a", "js": "1"},
                                {"name": "b", "js": "12345"},
                                {"name": "c", "js": "2"},
                            ]
                        }
                    ),
                    encoding="utf-8",
                )
                (root / "F").mkdir()
                left = engine_that_prints("L\n# ok\n", root / "E")
                right = engine_that_prints("R\n# ok\n", root / "F")
                buf = io.StringIO()
                with redirect_stdout(buf):
                    rc = sg_diff.main(
                        ["--left", *left, "--right", *right, "--corpus", str(root),
                         "--out", str(out), "--timeout", "5"]
                    )
                saved = sorted(out.iterdir()) if out.is_dir() else []
                text = buf.getvalue()
                self.assertEqual(rc, 1, text)
                body = json.loads(text.strip().splitlines()[-1])
                self.assertEqual(body["saved"], 1)
                self.assertEqual(body["dropped"], 2)
                self.assertEqual([p.name for p in saved], ["few_cases.json-a.js"])
                self.assertEqual(saved[0].read_text(encoding="utf-8"), "1")
        finally:
            sg_diff.SAVE_FILES = old_files
            sg_diff.SAVE_BYTES = old_bytes

    def test_both_empty_output_is_not_agreement(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "E").mkdir()
            (root / "one_cases.json").write_text(
                json.dumps({"cases": [{"name": "n", "js": "1"}]}), encoding="utf-8"
            )
            cmd = engine_that_prints("", root / "E")
            proc = subprocess.run(
                [sys.executable, str(TOOL / "sg_diff.py"), "--left", *cmd, "--right", *cmd,
                 "--corpus", str(root), "--timeout", "5"],
                capture_output=True, text=True, encoding="utf-8",
            )
        self.assertNotEqual(proc.returncode, 0, proc.stdout)
        body = json.loads(proc.stdout.strip().splitlines()[-1])
        self.assertEqual(body["compared"], 1)
        self.assertEqual(body["differences"], 0)
        self.assertGreater(body["both_errors"], 0)

    def test_both_crash_is_not_agreement(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "one_cases.json").write_text(
                json.dumps({"cases": [{"name": "n", "js": "1"}]}), encoding="utf-8"
            )
            cmd = engine_file(root, "import sys\nsys.exit(1)\n")
            proc = subprocess.run(
                [sys.executable, str(TOOL / "sg_diff.py"), "--left", *cmd, "--right", *cmd,
                 "--corpus", str(root), "--timeout", "5"],
                capture_output=True, text=True, encoding="utf-8",
            )
        self.assertNotEqual(proc.returncode, 0, proc.stdout)
        body = json.loads(proc.stdout.strip().splitlines()[-1])
        self.assertEqual(body["compared"], 1)
        self.assertEqual(body["differences"], 0)
        self.assertGreater(body["both_errors"], 0)

    def test_both_timeout_is_not_agreement(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "one_cases.json").write_text(
                json.dumps({"cases": [{"name": "n", "js": "1"}]}), encoding="utf-8"
            )
            cmd = engine_file(root, "import time\ntime.sleep(5)\n")
            proc = subprocess.run(
                [sys.executable, str(TOOL / "sg_diff.py"), "--left", *cmd, "--right", *cmd,
                 "--corpus", str(root), "--timeout", "1"],
                capture_output=True, text=True, encoding="utf-8",
            )
        self.assertNotEqual(proc.returncode, 0, proc.stdout)
        body = json.loads(proc.stdout.strip().splitlines()[-1])
        self.assertEqual(body["compared"], 1)
        self.assertEqual(body["differences"], 0)
        self.assertGreater(body["both_errors"], 0)

    def test_zero_programs_compared_is_an_error(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "E").mkdir()
            cmd = engine_that_prints("same\n# ok\n", root / "E")
            proc = subprocess.run(
                [sys.executable, str(TOOL / "sg_diff.py"), "--left", *cmd, "--right", *cmd,
                 "--corpus", str(root), "--timeout", "5"],
                capture_output=True, text=True, encoding="utf-8",
            )
        self.assertNotEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        if proc.stdout.strip():
            body = json.loads(proc.stdout.strip().splitlines()[-1])
            self.assertEqual(body["compared"], 0)

    def test_generate_temp_is_removed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / "corpus"
            root.mkdir()
            (root / "E").mkdir()
            (root / "one_cases.json").write_text(
                json.dumps({"cases": [{"name": "n", "js": "1"}]}), encoding="utf-8"
            )
            gen = Path(tmp) / "generated"
            gen.mkdir()
            real = sg_diff.tempfile.mkdtemp
            sg_diff.tempfile.mkdtemp = lambda *args, **kwargs: str(gen)
            cmd = engine_that_prints("same\n# ok\n", root / "E")
            try:
                with redirect_stdout(io.StringIO()):
                    rc = sg_diff.main(
                        ["--left", *cmd, "--right", *cmd, "--corpus", str(root),
                         "--generate", "1", "--timeout", "5"]
                    )
            finally:
                sg_diff.tempfile.mkdtemp = real
            self.assertIn(rc, (0, 1))
            self.assertFalse(gen.exists(), "generate directory leaked")


class Live(unittest.TestCase):
    def test_shells_run_a_fixed_program(self):
        shell = sg_shell()
        node = shutil.which("node")
        script = REPO / "tools" / "sg" / "node_shell.js"
        if shell is None or node is None or not script.is_file():
            self.skipTest("lane-only: sg-shell and node are both required")
        rows, summary = sg_diff.compare_programs(
            [{"source": "fixed", "name": "add", "js": "1+1"}],
            [str(shell)],
            [node, str(script)],
            timeout=60,
        )
        self.assertEqual(summary["engine_errors"], 0, rows)
        self.assertEqual(summary["both_errors"], 0, rows)
        self.assertEqual(summary["differences"], 0, rows)


if __name__ == "__main__":
    unittest.main()
