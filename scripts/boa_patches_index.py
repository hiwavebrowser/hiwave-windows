#!/usr/bin/env python3
"""The index of HiWave's patches to the vendored Boa (PATCHES-SPLIT).

Each patch is described in its own file, third_party/boa_engine/patches/<name>.md, whose first line
is `# Patch: <title>`. third_party/boa_engine/PATCHES.md holds the vendoring note and an index of
those files between two marker lines, written by this script and sorted by file name, so two PRs
that each add a patch insert their lines at different places instead of both appending at the end
(four PATCHES.md collisions in 24 h, 2026-11-29/30; rule 1's idea, for patch notes).

    python3 scripts/boa_patches_index.py           # rewrite the index
    python3 scripts/boa_patches_index.py --check   # exit 1 if the index is stale or a rule is broken

Rules checked: every patch file starts with `# Patch: `; PATCHES.md has no `## Patch` section of its
own (a new patch goes in a new file); the index is exactly what this script would write.
"""
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parents[1]
BOA = ROOT / "third_party" / "boa_engine"
BEGIN = "<!-- patch index: written by scripts/boa_patches_index.py, sorted by file name; do not edit by hand -->"
END = "<!-- end of patch index -->"


def index_lines(boa=BOA):
    lines, problems = [], []
    for path in sorted((boa / "patches").glob("*.md")):
        first = read(path).split("\n", 1)[0]
        if not first.startswith("# Patch: "):
            problems.append("%s: the first line is not '# Patch: <title>'" % path.relative_to(boa))
            continue
        lines.append("- [%s](patches/%s): %s" % (path.stem, path.name, first[len("# Patch: "):]))
    return lines, problems


def render(text, lines):
    """PATCHES.md with the block between the markers replaced by `lines`."""
    head, sep, rest = text.partition(BEGIN)
    if not sep or END not in rest:
        raise SystemExit("PATCHES.md: the index markers are missing")
    _, _, tail = rest.partition(END)
    return head + BEGIN + "\n" + "\n".join(lines) + "\n" + END + tail


def write_index(boa=BOA, lines=None):
    """Rewrite PATCHES.md's index; returns the problems with the patch files."""
    problems = []
    if lines is None:
        lines, problems = index_lines(boa)
    path = boa / "PATCHES.md"
    text = render(read(path), lines)
    # UTF-8 and LF on every platform: the defaults are the locale's (cp1252 and CRLF on Windows).
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(text)
    return problems


def read(path):
    return path.read_text(encoding="utf-8")


def check(boa=BOA):
    """Problems with the index and the patch files; empty when all is well."""
    lines, problems = index_lines(boa)
    text = read(boa / "PATCHES.md")
    if any(l.startswith("## Patch") for l in text.split("\n")):
        problems.append("PATCHES.md has a '## Patch' section: describe a new patch in its own file under patches/")
    if BEGIN not in text or END not in text:
        problems.append("PATCHES.md has no index markers (%s ... %s)" % (BEGIN, END))
    elif render(text, lines) != text:
        problems.append("PATCHES.md's index is stale: run python3 scripts/boa_patches_index.py")
    return problems


def main(argv):
    if "--check" in argv:
        problems = check()
        for p in problems:
            print("boa_patches_index: " + p)
        return 1 if problems else 0
    lines, problems = index_lines()
    for p in problems:
        print("boa_patches_index: " + p)
    write_index(BOA, lines)
    print("boa_patches_index: %d patches indexed" % len(lines))
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
