"""test_boa_patches_index.py: the vendored Boa's patch notes are one file each, with a generated index
(PATCHES-SPLIT, 2026-11-30: four PATCHES.md append collisions in 24 h). Runs in CI's script guards and
the gate's scripts stage (pytest scripts/tests) and on its own (python3 <this file>)."""
import pathlib
import sys
import tempfile
import unittest

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1]))
import boa_patches_index as idx  # noqa: E402


def boa_dir(tmp, patches_md, files):
    boa = pathlib.Path(tmp)
    (boa / "patches").mkdir()
    (boa / "PATCHES.md").write_text(patches_md, encoding="utf-8")
    for name, text in files.items():
        (boa / "patches" / name).write_text(text, encoding="utf-8")
    return boa


HEAD = "# Vendored boa_engine\n\nIntro.\n\n## The patches\n\n%s\n%%s\n%s\n" % (idx.BEGIN, idx.END)


class Index(unittest.TestCase):
    def test_the_repository_index_is_current_and_every_patch_has_its_own_file(self):
        self.assertEqual(idx.check(), [])

    def test_the_index_is_sorted_by_file_name_and_regenerated_exactly(self):
        with tempfile.TemporaryDirectory() as tmp:
            boa = boa_dir(tmp, HEAD % "", {"zeta.md": "# Patch: z\n", "alpha.md": "# Patch: a\n"})
            lines, problems = idx.index_lines(boa)
            self.assertEqual(problems, [])
            self.assertEqual(lines, ["- [alpha](patches/alpha.md): a", "- [zeta](patches/zeta.md): z"])
            self.assertIn("stale", " ".join(idx.check(boa)))       # the empty index is stale
            (boa / "PATCHES.md").write_text(idx.render((boa / "PATCHES.md").read_text(encoding="utf-8"), lines), encoding="utf-8")
            self.assertEqual(idx.check(boa), [])

    def test_a_section_appended_to_patches_md_or_a_file_without_its_title_is_refused(self):
        with tempfile.TemporaryDirectory() as tmp:
            boa = boa_dir(tmp, HEAD % "" + "\n## Patch: appended here\n", {"x.md": "no title\n"})
            problems = " ".join(idx.check(boa))
            self.assertIn("## Patch", problems)
            self.assertIn("x.md", problems)

    def test_the_index_is_written_as_utf8_with_lf_line_ends_on_every_platform(self):
        # Red on Windows before the fix: Path.read_text/write_text used the locale's encoding (cp1252)
        # and CRLF line ends, so PATCHES.md came back with every line changed and a non-ASCII title
        # garbled. The same bytes on macOS and Linux either way.
        title = "a × b — c"
        with tempfile.TemporaryDirectory() as tmp:
            boa = pathlib.Path(tmp)
            (boa / "patches").mkdir()
            (boa / "PATCHES.md").write_bytes((HEAD % "").encode("utf-8"))
            (boa / "patches" / "x.md").write_bytes(("# Patch: " + title + "\n").encode("utf-8"))
            self.assertEqual(idx.write_index(boa), [])
            data = (boa / "PATCHES.md").read_bytes()
            self.assertNotIn(b"\r", data)
            self.assertIn(("- [x](patches/x.md): " + title + "\n").encode("utf-8"), data)
            self.assertEqual(idx.check(boa), [])


if __name__ == "__main__":
    unittest.main()
