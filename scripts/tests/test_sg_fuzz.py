"""sg-fuzz builds the same programs from a seed, and keeps only fast stable ones.

    python scripts/tests/test_sg_fuzz.py
"""

import json
import shutil
import sys
import tempfile
import time
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "sg-fuzz"))

import sg_fuzz  # noqa: E402


class Generate(unittest.TestCase):
    def test_same_seed_builds_the_same_programs(self):
        first = sg_fuzz.generate(7, 6)
        second = sg_fuzz.generate(7, 6)
        self.assertEqual(first, second)
        self.assertNotEqual(first, sg_fuzz.generate(8, 6))
        self.assertEqual(len(first), 6)

    def test_program_is_a_printed_expression(self):
        src = sg_fuzz.generate(1, 1)[0]
        self.assertIn("function", src)
        self.assertIn("for (let i = 0; i <", src)
        self.assertIn("try {", src)
        self.assertNotIn("print(", src)
        wrapped = sg_fuzz.shell_program(src)
        self.assertTrue(wrapped.startswith("print((\n"))
        self.assertTrue(wrapped.endswith("\n))\n"))
        bounds = []
        for line in src.splitlines():
            if "for (let i = 0; i <" in line:
                bounds.append(int(line.split("<", 1)[1].split(";", 1)[0].strip()))
        self.assertTrue(bounds)
        self.assertTrue(all(0 <= n <= 3 for n in bounds))

    def test_programs_include_switch(self):
        for src in sg_fuzz.generate(1, 4):
            self.assertIn("switch (", src)

    def test_programs_include_labelled_break_and_continue(self):
        for src in sg_fuzz.generate(1, 4):
            self.assertIn("outer:", src)
            self.assertIn("continue outer", src)
            self.assertIn("break outer", src)

    def test_programs_include_destructuring(self):
        for src in sg_fuzz.generate(1, 4):
            self.assertIn("let [", src)
            self.assertIn("let {", src)

    def test_programs_include_spread(self):
        for src in sg_fuzz.generate(1, 4):
            self.assertIn("...", src)

    def test_programs_include_template_literals(self):
        for src in sg_fuzz.generate(1, 4):
            self.assertIn("`", src)

    def test_programs_include_getters_and_setters(self):
        for src in sg_fuzz.generate(1, 4):
            self.assertIn("get ", src)
            self.assertIn("set ", src)

    def test_programs_include_classes(self):
        for src in sg_fuzz.generate(1, 4):
            self.assertIn("class ", src)

    def test_programs_include_generators(self):
        for src in sg_fuzz.generate(1, 4):
            self.assertIn("function*", src)

    def test_programs_include_number_formatting(self):
        for src in sg_fuzz.generate(1, 4):
            self.assertIn(".toFixed(", src)
            self.assertIn(".toPrecision(", src)
            self.assertIn(".toString(", src)

    def test_programs_include_json_stringify(self):
        for src in sg_fuzz.generate(1, 4):
            self.assertIn("JSON.stringify(", src)

    def test_programs_include_surrogate_strings(self):
        for src in sg_fuzz.generate(1, 4):
            self.assertIn("\\uD83D", src)
            self.assertIn("\\uDE00", src)

    def test_programs_include_array_sort(self):
        for src in sg_fuzz.generate(1, 4):
            self.assertIn(".sort(", src)

    def test_programs_include_fixed_date_timestamps(self):
        for src in sg_fuzz.generate(1, 4):
            self.assertIn("new Date(", src)
            self.assertIn(".toISOString()", src)
            self.assertNotIn("Date.now(", src)
            self.assertNotIn("toLocale", src)

    def _edge_share(self, programs, marker):
        hits = sum(1 for src in programs if marker in src)
        return hits, hits / len(programs)

    def test_number_edges_appear_in_about_one_fifth_of_programs(self):
        programs = sg_fuzz.generate(1, 100)
        for marker in (
            "toFixed(101)",
            "toPrecision(0)",
            "1e21",
            "(-0).toString()",
            "Object.is(-0, 0)",
            "5e-324",
            "(NaN).toFixed(2)",
            "9007199254740992",
            "(1.005).toFixed(2)",
            "(1 / 0)",
            "(-1 / 0)",
            "toFixed(0)",
            "toFixed(100)",
            "toPrecision(1)",
            "toPrecision(100)",
            ".toString(36)",
        ):
            hits, share = self._edge_share(programs, marker)
            self.assertGreater(hits, 0, marker)
            self.assertLess(hits, len(programs), marker)
            self.assertGreaterEqual(share, 0.10, marker)
            self.assertLessEqual(share, 0.35, marker)

    def test_json_and_surrogate_edges_appear_in_about_one_fifth_of_programs(self):
        programs = sg_fuzz.generate(1, 100)
        for marker in ("JSON.stringify(lone)", "JSON.stringify(surr)"):
            hits, share = self._edge_share(programs, marker)
            self.assertGreater(hits, 0, marker)
            self.assertLess(hits, len(programs), marker)
            self.assertGreaterEqual(share, 0.10, marker)
            self.assertLessEqual(share, 0.35, marker)

    def test_inconsistent_sort_compares_length_and_multiset(self):
        programs = sg_fuzz.generate(1, 100)
        marker = "mixed.sort(function () { return 1; })"
        hits, share = self._edge_share(programs, marker)
        self.assertGreater(hits, 0)
        self.assertLess(hits, len(programs))
        self.assertGreaterEqual(share, 0.10)
        self.assertLessEqual(share, 0.35)
        for src in programs:
            if marker in src:
                self.assertIn("mixed.length", src)
                self.assertIn("mixed.slice().sort(", src)
                self.assertNotIn("mixed[0] + mixed[1] + mixed[2] + mixed[3]", src)

    def test_date_edges_appear_in_about_one_fifth_of_programs(self):
        programs = sg_fuzz.generate(1, 100)
        for marker in ("8.64e15", "-8.64e15", "8.64e15 + 1", "-8.64e15 - 1"):
            hits, share = self._edge_share(programs, marker)
            self.assertGreater(hits, 0, marker)
            self.assertLess(hits, len(programs), marker)
            self.assertGreaterEqual(share, 0.10, marker)
            self.assertLessEqual(share, 0.35, marker)

    def test_programs_are_larger_than_one_block(self):
        programs = sg_fuzz.generate(1, 6)
        for src in programs:
            self.assertGreaterEqual(len(src.splitlines()), 60)
            self.assertGreaterEqual(src.count("function"), 4)
            self.assertGreaterEqual(src.count("for (let i = 0; i <"), 2)


class Filter(unittest.TestCase):
    def test_drops_slow_and_nondeterministic_programs(self):
        flips = {"n": 0}

        def run(src, timeout):
            self.assertEqual(timeout, 1.0)
            if src == "slow":
                return None, 1.2
            if src == "edge":
                return "same", 1.0
            if src == "flip":
                flips["n"] += 1
                return ("one" if flips["n"] == 1 else "two"), 0.01
            return "same", 0.01

        kept = sg_fuzz.select(["ok", "slow", "edge", "flip"], run, 1.0)
        self.assertEqual(kept, ["ok"])

    def test_stats_count_drops_by_reason_and_size(self):
        flips = {"n": 0}

        def run(src, timeout):
            self.assertEqual(timeout, 1.0)
            if src == "slow":
                return None, 1.2
            if src == "bad":
                return None, 0.01
            if src == "flip":
                flips["n"] += 1
                return ("one" if flips["n"] == 1 else "two"), 0.01
            return "same", 0.01

        report = sg_fuzz.stats(["aa", "slow", "bad", "flip", "bbbb"], run, 1.0)
        self.assertEqual(report["kept"], 2)
        self.assertEqual(report["dropped"], {"slow": 1, "error": 1, "unstable": 1})
        self.assertEqual(report["size"], {"min": 2, "median": 3, "max": 4})

    def test_one_second_shell_filter_drops_a_program_that_does_not_finish(self):
        if shutil.which("node") is None or not sg_fuzz.NODE_SHELL.is_file():
            self.skipTest("node shell is not available")

        def run(src, timeout):
            self.assertEqual(timeout, 1.0)
            return sg_fuzz.run_shell(src, timeout, ["node", str(sg_fuzz.NODE_SHELL)])

        fast = "(() => 1)()"
        slow = "(() => { while (true) {} return 0; })()"
        started = time.monotonic()
        kept = sg_fuzz.select([fast, slow], run, 1.0)
        self.assertEqual(kept, [fast])
        self.assertLess(time.monotonic() - started, 8.0)

    def test_corpus_file_is_replayable_cases(self):
        programs = sg_fuzz.generate(3, 2)
        with tempfile.TemporaryDirectory() as tmp:
            dest = Path(tmp) / "sample_cases.json"
            sg_fuzz.write_corpus(dest, programs)
            data = json.loads(dest.read_text(encoding="utf-8"))
        self.assertEqual(
            [case["name"] for case in data["cases"]],
            ["fuzz-000", "fuzz-001"],
        )
        self.assertEqual([case["js"] for case in data["cases"]], programs)


class Minimize(unittest.TestCase):
    def test_shrinks_to_the_lines_that_still_differ(self):
        src = "\n".join(["keep-left", "noise", "keep-right", "more", "tail"])

        def differs(text):
            lines = text.splitlines()
            return "keep-left" in lines and "keep-right" in lines

        out = sg_fuzz.minimize(src, differs)
        self.assertEqual(out.splitlines(), ["keep-left", "keep-right"])
        self.assertTrue(differs(out))
        for i, _line in enumerate(out.splitlines()):
            smaller = "\n".join(out.splitlines()[:i] + out.splitlines()[i + 1 :])
            self.assertFalse(differs(smaller))

    def test_agreement_is_not_shrunk(self):
        src = "a\nb\nc"
        self.assertEqual(sg_fuzz.minimize(src, lambda text: False), src)

    def test_repro_over_10kb_is_not_kept(self):
        src = "k" * (10 * 1024 + 1)
        self.assertIsNone(sg_fuzz.repro_text(src, lambda text: text == src))
        small = sg_fuzz.repro_text("keep-left\nnoise", lambda text: "keep-left" in text.splitlines())
        self.assertEqual(small, "keep-left")


if __name__ == "__main__":
    unittest.main()
