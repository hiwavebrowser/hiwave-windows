#!/usr/bin/env python3
"""SCRUB-NAMES (coordinator 2026-12-17): no person's name, home folder or personal account in repo text.

The owner is "the owner" in repo text (rules, decisions, hand tests), never by name; paths are `~/...` or found at
run time, never a home folder with an account name in it; a test's reviewer login is a made-up one. Two public
credits are the owner's own call and are listed below (ALLOWED). Third-party copyright notices (THIRD_PARTY_NOTICES.md,
vendored code) name their authors as their licences require and are not read here.

Pure Python standard library plus git (script-guards CI lane).
Run: python3 scripts/tests/test_no_personal_names.py
"""
import os
import re
import subprocess
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
# The patterns are built from parts so this file does not name anyone either.
FIRST, LAST, HANDLE, LOGIN = "Pe" + "te", "Cope" + "land", "pe" + "tec" + "4244", "pe" + "tec"
PATTERN = re.compile(r"\b%s\b|%s|%s|\b%s\b" % (FIRST, LAST, HANDLE, LOGIN), re.I)
# A home folder under any account (macOS, Linux, Windows; also the `/-home-<x>-` and `/-Users-<x>-` forms of a path
# folded into one folder name), whoever's it is. These stand-ins name no one.
STAND_INS = {"shared", "example", "someone", "me", "user", "runner"}
HOME_PATH = re.compile(r"(?:/home/|/Users/|[A-Za-z]:[\\/]+Users[\\/]+)([A-Za-z0-9._-]+)|/-(?:home|Users)-([A-Za-z0-9._]+)-")
# (file, the line's text): credits that stay until the owner decides otherwise.
ALLOWED = {
    ("MISSION.md", "> — %s %s, founder" % (FIRST, LAST)),
    ("crates/hiwave-app/src/ui/about.html", '<div class="member-name">%s %s</div>' % (FIRST, LAST)),
}
# MDN's loop samples name five cats, one of them this one: allowed in those samples only.
CATS_DIR = "websuite/js-ladder/01-mdn/"
CATS_LINE = "const cats = ['Bill', 'Jeff', '%s', 'Biggles', 'Jasmin'];" % FIRST
# This file too: its rule tests hold made-up home folders, and it builds every real name from parts.
SKIP_PREFIXES = ("third_party/", "THIRD_PARTY_NOTICES.md", "tools/parity_oracle/node_modules/",
                 "scripts/tests/test_no_personal_names.py")


def flagged(name, line):
    """Whether `line` of file `name` names a person or a home folder under a real account."""
    if (name, line.strip()) in ALLOWED or (name.startswith(CATS_DIR) and line.strip() == CATS_LINE):
        return False
    homes = [a or b for a, b in HOME_PATH.findall(line) if (a or b).lower() not in STAND_INS]
    return bool(PATTERN.search(line) or homes)


def findings(root=ROOT):
    files = subprocess.run(["git", "-C", str(root), "ls-files", "-z"], capture_output=True, check=True).stdout
    out = []
    for name in files.decode().split("\0"):
        if not name or name.startswith(SKIP_PREFIXES):
            continue
        try:
            text = (Path(root) / name).read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError):
            continue  # binary or unreadable: not text
        for n, line in enumerate(text.splitlines(), 1):
            if flagged(name, line):
                out.append("%s:%d: %s" % (name, n, line.strip()[:120]))
    return out


class NoPersonalNames(unittest.TestCase):
    def test_repo_text_names_no_person_home_folder_or_personal_account(self):
        found = findings(Path(os.environ.get("NAMES_ROOT", ROOT)))  # NAMES_ROOT: read another checkout
        self.assertEqual(found, [], "\n" + "\n".join(found[:40]) + ("\n... %d in all" % len(found) if len(found) > 40 else ""))


class Rules(unittest.TestCase):
    def test_a_home_folder_under_any_account_is_flagged(self):
        for line in ("cd /home/anyone/repos", "T=/Users/a.b/x", r"C:\Users\anyone\x", "C:/Users/anyone/x",
                     "/tmp/claude-1000/-home-anyone-repos/x", "/private/tmp/-Users-anyone-Repos/x"):
            self.assertTrue(flagged("f.txt", line), line)

    def test_stand_ins_and_lookalikes_are_not(self):
        for line in ("/Users/example/x", "/home/someone/x", r"C:\Users\example\x", "/Users/Shared/hiwave-ci",
                     "/home/runner/work", "var(--home-grid-gutter)", '"/nonexistent-home-for-this-guard"', "~/repos"):
            self.assertFalse(flagged("f.txt", line), line)

    def test_the_cats_line_is_allowed_only_in_the_mdn_samples(self):
        self.assertFalse(flagged(CATS_DIR + "loops.js", CATS_LINE))
        self.assertTrue(flagged("tools/other.js", CATS_LINE))


if __name__ == "__main__":
    unittest.main()
