"""Search engine logs for a pattern, and refuse to call a search clean when the log could not show a hit (BLIND).

    gate.py logsearch PATTERN FILE... [--fail-on-hit]

Batch 230's #1928 forced-end check grepped capture logs for "Script stopped at the ..." and found 0 lines:
those captures ran without engine tracing, so 0 was the only possible answer. A log with no engine line at all
(no `INFO rustkit_engine...`, no `WARN rustkit_...`) cannot show the absence of anything, so each such file is
reported as BLIND and the command exits 3, whatever the pattern found elsewhere.

Per file: `<hits> hits / <engine lines> engine lines  <file>`, then a total. Exit codes: 3 when any file is BLIND
(or missing), 1 with --fail-on-hit when any file has a hit, else 0.
"""
from __future__ import annotations

import re
import sys
from pathlib import Path

ANSI = re.compile(r"\x1b\[[0-9;]*m")
# A tracing-subscriber fmt line from one of our crates: "<time>  INFO rustkit_engine::presenter: ...".
ENGINE_LINE = re.compile(r"^\S+\s+(?:TRACE|DEBUG|INFO|WARN|ERROR)\s+(?:rustkit_|hiwave_|parity_capture)\w*")
BLIND = 3


def search(text: str, pattern: str) -> dict:
    """Hits of `pattern` (a regex) and the count of engine log lines in `text`; `blind` when there are none."""
    pat = re.compile(pattern)
    lines = ANSI.sub("", text).splitlines()
    engine = sum(1 for l in lines if ENGINE_LINE.match(l))
    hits = sum(1 for l in lines if pat.search(l))
    return {"hits": hits, "engine_lines": engine, "lines": len(lines), "blind": engine == 0}


def run(pattern: str, files: list, fail_on_hit: bool = False, out=print) -> int:
    blind = hit = 0
    total = 0
    for f in files:
        try:
            r = search(Path(f).read_text(errors="replace", encoding="utf-8"), pattern)
        except OSError as e:
            out("BLIND %s: cannot read (%s)" % (f, e.strerror or e))
            blind += 1
            continue
        total += r["hits"]
        if r["blind"]:
            blind += 1
            out("BLIND %s: no engine log lines in %d lines; a search here cannot see a hit "
                "(run the capture with RUST_LOG naming the engine, e.g. warn,rustkit_engine=info)" % (f, r["lines"]))
        else:
            hit += r["hits"] > 0
            out("%d hits / %d engine lines  %s" % (r["hits"], r["engine_lines"], f))
    out("logsearch: %d hits in %d files; %s" % (total, len(files),
                                                "BLIND: %d of %d files have no engine log" % (blind, len(files)) if blind
                                                else "every file has engine log lines"))
    if blind:
        return BLIND
    return 1 if fail_on_hit and hit else 0


if __name__ == "__main__":
    import argparse
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("pattern")
    ap.add_argument("files", nargs="+")
    ap.add_argument("--fail-on-hit", action="store_true")
    a = ap.parse_args()
    sys.exit(run(a.pattern, a.files, a.fail_on_hit))
