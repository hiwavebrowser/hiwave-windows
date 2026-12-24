"""CSS custom-property oracle: WPT css/css-variables and css/css-properties-values-api on pinned Chrome and the engine.

The page list is `trench/css-variables/pages.txt` (every testharness page of the two directories at the WPT pin in
`trench/wpt/MANIFEST.json`, a6f29b0be). `trench/css-variables/chrome148.jsonl` is what Chrome for Testing
148.0.7778.216 gives on them (run 2026-12-15, 100 pages, 1621 subtests). The engine arm needs parity-capture, so run
it where the GPU is (Aftermath), once on develop and once on the branch.

  # 1. the WPT root (sparse, no full tree):
  scripts/css_variables_oracle.py fetch  --root <dir>
  # 2. Chrome (only to refresh the committed file; needs PARITY_CHROME_PATH = Chrome 148.0.7778.216):
  scripts/css_variables_oracle.py chrome --root <dir> --output trench/css-variables/chrome148.jsonl
  # 3. the engine, per arm (cargo build --profile parity -p parity-capture first):
  scripts/css_variables_oracle.py engine --root <dir> --host target/parity/parity-capture --output develop.jsonl
  # 4. the table: subtests Chrome passes that the arm does not, per page
  scripts/css_variables_oracle.py compare develop.jsonl branch.jsonl
"""
import argparse
import json
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
PAGES = REPO / "trench/css-variables/pages.txt"
CHROME = REPO / "trench/css-variables/chrome148.jsonl"
WPT = "https://github.com/web-platform-tests/wpt"
DIRS = ["css/css-variables/", "css/css-properties-values-api/", "resources/", "common/", "fonts/"]


def pin():
    return json.loads((REPO / "trench/wpt/MANIFEST.json").read_text(encoding="utf-8"))["wpt_pin"]


def pages():
    return [p.strip() for p in PAGES.read_text(encoding="utf-8").splitlines() if p.strip()]


def fetch(root):
    root.mkdir(parents=True, exist_ok=True)
    run = lambda *a: subprocess.run(["git", "-C", str(root), *a], check=True)
    if not (root / ".git").exists():
        run("init", "-q")
        run("remote", "add", "origin", WPT)
    run("config", "core.sparseCheckout", "true")
    (root / ".git/info/sparse-checkout").write_text("\n".join(DIRS) + "\n", encoding="utf-8")
    run("fetch", "-q", "--depth", "1", "--filter=blob:none", "origin", pin())
    run("checkout", "-q", "FETCH_HEAD")


def read(path):
    rows = {}
    for line in Path(path).read_text(encoding="utf-8").splitlines():
        row = json.loads(line)
        rows[row["test"]] = row
    return rows


def passes(row):
    return {s["name"] for s in row["subtests"] if s["status"] == "PASS"}


def compare(arms):
    chrome = read(CHROME)
    print(f"{'page':70} chrome " + " ".join(f"{Path(a).stem:>10}" for a in arms))
    tot = [0] * (len(arms) + 1)
    rows = [read(a) for a in arms]
    for page, c in sorted(chrome.items()):
        want = passes(c)
        got = [len(want & passes(r[page])) if page in r else 0 for r in rows]
        tot[0] += len(want)
        for i, g in enumerate(got):
            tot[i + 1] += g
        if any(g != len(want) for g in got):
            print(f"{page:70} {len(want):6} " + " ".join(f"{g:10}" for g in got))
    print(f"{'subtests Chrome passes, and the arm matches':70} {tot[0]:6} " + " ".join(f"{t:10}" for t in tot[1:]))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("mode", choices=["fetch", "chrome", "engine", "compare"])
    ap.add_argument("rest", nargs="*")
    ap.add_argument("--root", type=Path)
    ap.add_argument("--host", type=Path)
    ap.add_argument("--output", type=Path)
    ap.add_argument("--timeout", type=int, default=20)
    args, extra = ap.parse_known_args()
    if args.mode == "compare":
        compare(args.rest + extra)
        return
    if args.mode == "fetch":
        fetch(args.root)
        return
    common = ["--root", str(args.root), "--output", str(args.output), "--timeout", str(args.timeout)]
    if args.mode == "chrome":
        cmd = [sys.executable, str(HERE / "wpt_chrome.py"), *common, *pages()]
    else:
        cmd = [sys.executable, str(HERE / "wpt_testharness.py"), *common, "--host", str(args.host), *pages()]
    sys.exit(subprocess.run(cmd, check=False).returncode)


if __name__ == "__main__":
    main()
