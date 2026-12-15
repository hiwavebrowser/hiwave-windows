"""
test_perf_check_history.py: scripts/perf_check.py is history (perf track Step 3c); --update-baseline must not
write a current-looking perf_baseline.json. Runs in CI's script-guards job (plain python3) and the gate's script
guards. Exits non-zero on failure.
"""
import json
import pathlib
import shutil
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parents[2]


def main():
    with tempfile.TemporaryDirectory() as t:
        t = pathlib.Path(t)
        perf = t / "perf"
        perf.mkdir()
        (perf / "chrome.json").write_text(json.dumps({"page_id": "chrome", "render": {"avg_ms": 40.0}}), encoding="utf-8")
        base = t / "perf_baseline.json"
        shutil.copy(ROOT / "perf_baseline.json", base)
        before = base.read_bytes()
        p = subprocess.run([sys.executable, str(ROOT / "scripts" / "perf_check.py"), str(perf), "--baseline", str(base),
                            "--update-baseline"], capture_output=True, text=True, timeout=60, encoding="utf-8")
        assert p.returncode != 0, "--update-baseline was accepted (rc 0)"
        assert "history" in (p.stdout + p.stderr).lower(), "the refusal does not say why: %r" % (p.stdout + p.stderr)
        assert base.read_bytes() == before, "--update-baseline rewrote the baseline"
        # the plain check still runs
        p = subprocess.run([sys.executable, str(ROOT / "scripts" / "perf_check.py"), str(perf), "--baseline", str(base)],
                           capture_output=True, text=True, timeout=60, encoding="utf-8")
        assert p.returncode == 0, p.stdout + p.stderr
    print("ok: perf_check.py --update-baseline refuses; the check still runs")


if __name__ == "__main__":
    main()
