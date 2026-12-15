#!/usr/bin/env python3
"""HiWave reports one network identity, the profile in docs/NETWORK_IDENTITY.md.

- No source file claims Safari any more (the old `Version/17.4 Safari/605.1.15`
  identity): the product, its tools and the board all moved to the profile.
- The real-site board's access probe sends the profile's UA, built from the
  same constants as crates/rustkit-common/src/identity.rs.
- The doc names the frozen Chrome major and HiWave version the code uses.
"""
import re
import subprocess
import sys
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
IDENTITY_RS = REPO / "crates" / "rustkit-common" / "src" / "identity.rs"
DOC = REPO / "docs" / "NETWORK_IDENTITY.md"

# Safari's own identity tokens. `Safari/537.36` is part of the Chromium
# compatibility string and is not a Safari claim; WebKit 605 and `Version/x`
# before `Safari/605` are.
SAFARI_CLAIM = re.compile(r"AppleWebKit/605\.1\.15|Version/1\d\.\d+ Safari/605")


def tracked_sources():
    out = subprocess.run(["git", "ls-files", "crates", "scripts", "tools"], cwd=REPO,
                         capture_output=True, text=True, check=True, encoding="utf-8").stdout.split()
    for rel in out:
        if "node_modules" in rel or "/fixtures/" in rel or rel.startswith("tools/parity_oracle/vendor"):
            continue
        if rel.endswith((".rs", ".py", ".js", ".mjs", ".sh")) and rel != "scripts/tests/test_network_identity.py":
            yield rel


def rust_const(name):
    m = re.search(r"pub const %s: [^=]+= ([^;]+);" % name, IDENTITY_RS.read_text(encoding="utf-8"))
    if not m:
        raise AssertionError("%s not found in %s" % (name, IDENTITY_RS))
    return m.group(1).strip().strip('"')


class NetworkIdentity(unittest.TestCase):
    def test_no_source_claims_safari(self):
        hits = []
        for rel in tracked_sources():
            try:
                text = (REPO / rel).read_text(errors="replace", encoding="utf-8")
            except OSError:
                continue
            for i, line in enumerate(text.splitlines(), 1):
                if SAFARI_CLAIM.search(line):
                    hits.append("%s:%d" % (rel, i))
        self.assertEqual(hits, [], "Safari identity still claimed at: %s" % ", ".join(hits))

    def test_the_board_probe_sends_the_profile(self):
        sys.path.insert(0, str(REPO / "scripts"))
        import realsite_board  # noqa: E402
        major, version = rust_const("CHROME_COMPAT_MAJOR"), rust_const("HIWAVE_VERSION")
        ua = realsite_board.PRODUCT_UA
        self.assertIn(" AppleWebKit/537.36 (KHTML, like Gecko) Chrome/%s.0.0.0 Safari/537.36 " % major, ua)
        self.assertTrue(ua.endswith(" HiWave/%s" % version), ua)

    def test_the_doc_freezes_the_values_the_code_uses(self):
        doc = DOC.read_text(encoding="utf-8")
        self.assertIn("Chrome/%s.0.0.0" % rust_const("CHROME_COMPAT_MAJOR"), doc)
        self.assertIn("HiWave/%s" % rust_const("HIWAVE_VERSION"), doc)


if __name__ == "__main__":
    sys.exit(unittest.main())
