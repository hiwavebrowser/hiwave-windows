"""gate.py logsearch: a log search over a log with no engine lines is BLIND, never a clean 0.

Batch 230's #1928 forced-end grep found 0 "Script stopped at the" lines in captures that had no engine
tracing at all. Run by CI's script-guards job (python3 and pytest) and the gate's pscripts stage.
"""

import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "gate"))
import gate  # noqa: E402
import logsearch  # noqa: E402

ENGINE = ("\x1b[2m2026-12-16T01:59:09.871302Z\x1b[0m \x1b[32m INFO\x1b[0m \x1b[2mrustkit_engine\x1b[0m"
          "\x1b[2m:\x1b[0m Initializing RustKit Engine\n")
STOP = "2026-12-16T01:59:10.000000Z  WARN rustkit_engine::script: Script stopped at the live stop\n"
PAT = "Script stopped at the"


def files(*texts):
    d = Path(tempfile.mkdtemp())
    out = []
    for i, t in enumerate(texts):
        p = d / ("%d.stderr" % i)
        p.write_text(t, encoding="utf-8")
        out.append(str(p))
    return out


def test_no_engine_lines_is_blind():
    r = logsearch.search("some app output\nanother line\n", PAT)
    assert r["blind"] and r["hits"] == 0
    lines = []
    assert logsearch.run(PAT, files("plain\n"), out=lines.append) == logsearch.BLIND
    assert lines[0].startswith("BLIND ") and "BLIND: 1 of 1" in lines[-1]


def test_engine_lines_make_a_zero_real():
    r = logsearch.search(ENGINE, PAT)
    assert not r["blind"] and r["engine_lines"] == 1 and r["hits"] == 0
    assert logsearch.run(PAT, files(ENGINE), out=lambda *_: None) == 0


def test_hits_counted_and_fail_on_hit():
    f = files(ENGINE + STOP)
    assert logsearch.search(ENGINE + STOP, PAT)["hits"] == 1
    assert logsearch.run(PAT, f, out=lambda *_: None) == 0
    assert logsearch.run(PAT, f, fail_on_hit=True, out=lambda *_: None) == 1


def test_one_blind_file_makes_the_whole_search_blind():
    assert logsearch.run(PAT, files(ENGINE + STOP, "nothing\n"), fail_on_hit=True, out=lambda *_: None) == logsearch.BLIND


def test_missing_file_is_blind():
    assert logsearch.run(PAT, ["/nonexistent/x.stderr"], out=lambda *_: None) == logsearch.BLIND


def test_gate_cli_routes_logsearch():
    assert gate.main(["logsearch", PAT] + files("plain\n")) == logsearch.BLIND
    assert gate.main(["logsearch", PAT] + files(ENGINE)) == 0


if __name__ == "__main__":
    failed = 0
    for name, fn in sorted(globals().items()):
        if name.startswith("test_") and callable(fn):
            try:
                fn()
                print("ok", name)
            except Exception as e:  # noqa: BLE001
                failed += 1
                print("FAIL", name, repr(e))
    sys.exit(1 if failed else 0)
