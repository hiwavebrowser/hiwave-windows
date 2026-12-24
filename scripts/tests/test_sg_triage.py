"""sg-diff triage buckets fake engine disagreements.

    python scripts/tests/test_sg_triage.py
"""

import sys
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "tools" / "sg-diff"))

import triage  # noqa: E402


def row(name, left, right, js="keep\nnoise\n", **errors):
    item = {"name": name, "left": left, "right": right, "js": js}
    item.update(errors)
    return item


class Triage(unittest.TestCase):
    def test_buckets_by_kind_and_first_difference(self):
        rows = [
            row("out-a", "1\n# ok\n", "2\n# ok\n"),
            row("out-b", "1\n# ok\n", "2\n# ok\n"),
            row("out-c", "alpha\n# ok\n", "beta\n# ok\n"),
            row("throw", "1\n# ok\n", "# throw TypeError\n"),
            row("class", "# throw TypeError\n", "# throw RangeError\n"),
            row("time", "", "", left_error="timeout"),
            row("crash", "", "", right_error="exit 3"),
        ]
        buckets = triage.bucket(rows)
        kinds = {(item["kind"], item["key"]): item["count"] for item in buckets}
        self.assertEqual(kinds[("output", "1")], 2)
        self.assertEqual(kinds[("output", "alpha")], 1)
        self.assertEqual(kinds[("throw", "TypeError")], 1)
        self.assertEqual(kinds[("error-class", "TypeError")], 1)
        self.assertEqual(kinds[("timeout", "timeout")], 1)
        self.assertEqual(kinds[("crash", "exit 3")], 1)

    def test_top_table_and_one_minimized_example(self):
        rows = [
            row("small", "1\n# ok\n", "2\n# ok\n", js="keep\nnoise\n"),
            row("other", "alpha\n# ok\n", "beta\n# ok\n", js="other\n"),
        ]

        def differs(src):
            return "keep" in src.splitlines()

        report = triage.report(rows, top=1, differs=differs)
        self.assertEqual(len(report["table"]), 1)
        self.assertEqual(report["table"][0]["kind"], "output")
        self.assertEqual(report["table"][0]["key"], "1")
        self.assertEqual(report["table"][0]["count"], 1)
        example = report["examples"][0]
        self.assertEqual(example["js"].splitlines(), ["keep"])
        self.assertTrue(differs(example["js"]))


if __name__ == "__main__":
    unittest.main()
