"""ACCEPT-ENCODING 4a: scripts/har_bytes.py sums transferred (response.bodySize) and decoded
(response.content.size) bytes per site from board runs, leaving entries with no transferred size out of both.
Run by CI's script-guards job (python3 and pytest) and the gate's pscripts stage.
"""
import gzip
import json
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import har_bytes  # noqa: E402


def write(run: Path, site: str, entries):
    (run / site).mkdir(parents=True)
    har = {"log": {"entries": [{"response": {"bodySize": b, "content": {"size": s}}} for b, s in entries]}}
    with gzip.open(run / site / "rustkit.har.gz", "wt") as f:
        json.dump(har, f)


def test_sums_and_unknowns():
    with tempfile.TemporaryDirectory() as d:
        run = Path(d)
        write(run, "bing", [(100, 400), (50, 50), (-1, 9000)])
        got = har_bytes.run_bytes(run)
        assert got == {"bing": {"transferred": 150, "decoded": 450, "entries": 3, "unknown": 1}}
        assert "bing" in har_bytes.table(got)


def test_before_after_change_and_total():
    with tempfile.TemporaryDirectory() as d:
        before, after = Path(d) / "a", Path(d) / "b"
        write(before, "bing", [(2048, 8192)])
        write(after, "bing", [(1024, 8192)])
        write(after, "x", [(1, 1)])
        text = har_bytes.table(har_bytes.run_bytes(before), har_bytes.run_bytes(after))
        assert "-50%" in text and "only in after" in text and text.splitlines()[-1].startswith("total")


def test_empty_run_is_a_usage_error():
    with tempfile.TemporaryDirectory() as d:
        assert har_bytes.main([d]) == 2


if __name__ == "__main__":
    for name, fn in list(globals().items()):
        if name.startswith("test_"):
            fn()
    print("ok")
