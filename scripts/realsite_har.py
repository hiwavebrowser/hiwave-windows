#!/usr/bin/env python3
"""QB-ARCHIVE-INPUT: keep what each real-site board load received, and replay it offline.

The board (scripts/realsite_board.py) records both sides of every site: RustKit's load with
`parity-capture --dump-har` and the Chrome oracle's capture `a` with Playwright's recordHar
(tools/parity_oracle/realsite.mjs). `archive_inputs` turns each raw recording into:

  <side>.har.gz          the HAR, gzipped, with image/video/audio bodies left out (the entry stays,
                         `content._skipped: "media"`; SVG is kept; REALSITE_HAR_KEEP_IMAGES=1 keeps
                         images) and the side's bodies capped (default 50 MB,
                         REALSITE_HAR_CAP_MB): past the cap the largest bodies go first
                         (`_skipped: "cap"`), never the main document's
  <side>-document.html   the main document that side received (after redirects)

Secrets: whatever wrote the HAR (RustKit already leaves them out; Playwright's recordHar does not),
`slim_har` keeps only allow-listed request headers (REQUEST_HEADERS: accept, content-type, range,
referer, user-agent, origin, sec-fetch-*, ...), drops the Cookie(2), Set-Cookie(2), Authorization
and Proxy-Authorization response headers, empties the request and response cookie arrays, and drops request POST bodies (`postData` keeps its mimeType).
Query strings and response bodies are kept whole: replay matches exact URLs and serves the bodies.
Both browser contexts are fresh (no account), but the archive still holds per-visit identifiers the
sites put in URLs and pages, so HARs belong in a non-git folder with short retention, not in git.
The raw, unfiltered recording is removed whatever happens.

and returns what it kept for the site record (`rec["inputs"][side]`). REALSITE_ARCHIVE_INPUTS=0
turns the recording off.

Replay (bisecting a lost point offline, no live load):

  python3 scripts/realsite_har.py replay --har RUN/SITE/rustkit.har.gz \\
      --capture-bin BIN --out DIR [--url URL] [--server tools/replay/server.py]

starts the loopback HAR replay server on the archived HAR (the handtest one,
this checkout's tools/replay/server.py, or REALSITE_REPLAY_SERVER)
and runs BIN with the board's arguments and `--replay-proxy`, writing DIR/rustkit.ppm,
DIR/rustkit-display-list.json, DIR/misses.txt and DIR/replay.json. Run it once per candidate
binary and compare the frames (or `node tools/parity_oracle/realsite.mjs diff` against the
archived chrome.png). Requests the HAR does not hold are answered 404 and listed in misses.txt;
media bodies were not archived, so images replay as misses. The replay starts at the main
document the recorded redirects led to (`--url` overrides it): the capture follows a redirect
itself, straight to its target rather than through the replay proxy. Like the board's capture,
the replay follows the page's own script navigations (--follow-script-navigation
FOLLOW_SCRIPT_NAV) through the proxy, so a home behind a JS interstitial replays the page the
recording landed on.

A replay whose settle was cut short (parity-capture's `settle_stats.cut_short` / `fell_back`) is
captured once more on the pinned page clock (`--deterministic-clock`, BOARD-CUTSHORT); replay.json
keeps the first pass's reason under `settle_retry`, and `not_comparable` when the retry was cut too.
Compare two arms' replays with

  python3 scripts/realsite_har.py compare --base ROOT_A --cand ROOT_B [site ...]

(ROOT/<site>/ as written by replay --out): one line per site, IDENTICAL, DIFFER, MISSING or
NOT COMPARABLE with the reason (a base-side cut), or CAND CUT (the candidate's alone: a possible
slowdown), never a pixel diff for a cut capture. Exit 0 all identical, 1 a diff or a candidate cut,
2 nothing comparable.
"""

import argparse
import base64
import gzip
import json
import os
import re
import subprocess
import sys
import tempfile
import time
from urllib.parse import urljoin
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import capture_settle  # noqa: E402

DEFAULT_CAP_MB = 50
# Script navigations the board's capture and its replay follow (NAV-FOLLOW-HOME-SCRIPT-NAV).
FOLLOW_SCRIPT_NAV = 3
MEDIA_PREFIXES = ("image/", "video/", "audio/")
# Small text that drives layout (viewBox-sized icons): kept like fonts, not dropped as media.
KEPT_MEDIA = ("image/svg+xml",)
# Response headers never archived (replay serves the rest as recorded).
SECRET_HEADERS = frozenset({"cookie", "cookie2", "set-cookie", "set-cookie2", "authorization",
                            "proxy-authorization"})
# Request headers archived: only what replay or a diagnosis needs. Every other request header
# (x-csrf-token, x-api-key, x-amz-security-token, ...) goes, whatever it is called. Replay matches
# on method + URL and does not need request headers at all. Mirrored in rustkit-net har.rs.
REQUEST_HEADERS = frozenset({":method", ":path", ":authority", ":scheme", "host", "accept",
                             "accept-language", "accept-encoding", "content-type", "range",
                             "referer", "user-agent", "origin"})
REQUEST_HEADER_PREFIXES = ("sec-fetch-",)


def request_header_kept(name):
    name = str(name).lower()
    return name in REQUEST_HEADERS or name.startswith(REQUEST_HEADER_PREFIXES)
# This checkout's own replay server; an out-of-tree copy refused request bursts (no request queue).
DEFAULT_SERVER = Path(__file__).resolve().parent.parent / "tools/replay/server.py"


def archive_enabled():
    return os.environ.get("REALSITE_ARCHIVE_INPUTS", "1") != "0"


def keep_images():
    """REALSITE_HAR_KEEP_IMAGES=1: keep image bodies (within the cap); video and audio never."""
    return os.environ.get("REALSITE_HAR_KEEP_IMAGES", "0") == "1"


def cap_bytes():
    try:
        return int(float(os.environ.get("REALSITE_HAR_CAP_MB", DEFAULT_CAP_MB)) * 2**20)
    except ValueError:
        return DEFAULT_CAP_MB * 2**20


def _mime(entry):
    return ((entry.get("response") or {}).get("content") or {}).get("mimeType") or ""


def _body_len(content):
    text = content.get("text")
    if text is None:
        return 0
    return len(text.encode("utf-8")) if content.get("encoding") != "base64" else len(text) * 3 // 4


def is_media(mime, keep_images=False):
    """Whether a body of this type is left out: image, video and audio, except SVG (and images when
    `keep_images`)."""
    mime = mime.lower().split(";")[0].strip()
    if not mime.startswith(MEDIA_PREFIXES) or mime in KEPT_MEDIA:
        return False
    return not (keep_images and mime.startswith("image/"))


def strip_secrets(entry):
    """Keep only allow-listed request headers, drop cookie and authorization response headers,
    empty the cookie arrays and drop the request's POST body."""
    for part in ("request", "response"):
        msg = entry.get(part)
        if not isinstance(msg, dict):
            continue
        if part == "request":
            keep = lambda h: request_header_kept(h.get("name", ""))  # noqa: E731
        else:
            keep = lambda h: str(h.get("name", "")).lower() not in SECRET_HEADERS  # noqa: E731
        msg["headers"] = [h for h in msg.get("headers") or [] if keep(h)]
        msg["cookies"] = []
    req = entry.get("request")
    if isinstance(req, dict) and "postData" in req:
        post = req.pop("postData") or {}
        req["postData"] = {"mimeType": post.get("mimeType", "")}


def _main_document_index(entries):
    for i, e in enumerate(entries):
        resp = e.get("response") or {}
        status = resp.get("status") or 0
        if 200 <= status < 300 and "html" in _mime(e).lower() and \
                (resp.get("content") or {}).get("text") is not None:
            return i
    return None


def slim_har(har, cap_bytes, keep_images=False):
    """Strip secrets, leave media bodies out and cap the rest; returns (har, stats). Every entry
    stays. The main document's body is never capped."""
    entries = (har.get("log") or {}).get("entries") or []
    stats = {"entries": len(entries), "skipped_media": 0, "skipped_cap": 0, "capped": False}
    kept = []
    for e in entries:
        strip_secrets(e)
        content = (e.setdefault("response", {})).setdefault("content", {})
        if "text" in content and is_media(_mime(e), keep_images):
            content.pop("text", None)
            content.pop("encoding", None)
            content["_skipped"] = "media"
            stats["skipped_media"] += 1
        elif "text" in content:
            kept.append(content)
    doc = _main_document_index(entries)
    doc_content = entries[doc]["response"]["content"] if doc is not None else None
    total = sum(_body_len(c) for c in kept)
    for content in sorted(kept, key=_body_len, reverse=True):
        if total <= cap_bytes:
            break
        if content is doc_content:
            continue
        total -= _body_len(content)
        content.pop("text", None)
        content.pop("encoding", None)
        content["_skipped"] = "cap"
        stats["skipped_cap"] += 1
        stats["capped"] = True
    stats["body_bytes"] = total
    return har, stats


def main_document(har):
    """(url, text) of the first 2xx HTML answer (redirect hops are passed over), or None."""
    entries = (har.get("log") or {}).get("entries") or []
    i = _main_document_index(entries)
    if i is None:
        return None
    content = entries[i]["response"]["content"]
    text = content["text"]
    if content.get("encoding") == "base64":
        text = base64.b64decode(text).decode("utf-8", errors="replace")
    return (entries[i].get("request") or {}).get("url"), text


def _top_level_answer(entries):
    """The first request's final answer: the first entry, through its redirects (a 3xx's
    `location` header, or the HAR's `redirectURL`, to the next entry for that URL)."""
    if not entries:
        return None
    at, seen = entries[0], set()
    while id(at) not in seen:
        seen.add(id(at))
        resp = at.get("response") or {}
        if not 300 <= (resp.get("status") or 0) < 400:
            return at
        target = resp.get("redirectURL") or next(
            (h.get("value") for h in resp.get("headers") or [] if (h.get("name") or "").lower() == "location"), None)
        if not target:
            return at
        target = urljoin((at.get("request") or {}).get("url") or "", target)
        after = entries[entries.index(at) + 1:]
        at = next((e for e in after if (e.get("request") or {}).get("url") == target), None)
        if at is None:
            return None
    return None


def _no_document(har, out):
    """The replay result when a HAR has no 2xx HTML answer. When the top-level answer (the first
    request's, through its redirects) is an HTML error page: "blocked" for a 4xx (a refusal such as
    Cloudflare's 403 bot wall), "error" for a 5xx (the site failing), each with the recorded status
    and title. Else "error". Written to OUT/replay.json either way."""
    res = {"status": "error", "error": "no HTML document in the HAR to start from"}
    e = _top_level_answer((har.get("log") or {}).get("entries") or [])
    resp = (e or {}).get("response") or {}
    status = resp.get("status") or 0
    if e is not None and status >= 400 and "html" in _mime(e).lower():
        text = (resp.get("content") or {}).get("text") or ""
        if (resp.get("content") or {}).get("encoding") == "base64":
            text = base64.b64decode(text).decode("utf-8", errors="replace")
        m = re.search(r"<title[^>]*>(.*?)</title>", text, re.I | re.S)
        title = m.group(1).strip() if m else ""
        res = {"status": "blocked" if status < 500 else "error", "recorded_status": status,
               "recorded_title": title, "url": (e.get("request") or {}).get("url"),
               "error": "the site answered the recording with HTTP %d (%s): nothing to replay; "
                        "re-record it" % (status, title or "no title")}
    out.mkdir(parents=True, exist_ok=True)
    (out / "replay.json").write_text(json.dumps(res, indent=1), encoding="utf-8")
    return res


def archive_inputs(site_dir, side, raw_har, cap_bytes, keep_images=None):
    """Slim and gzip `raw_har` into SITE/<side>.har.gz, write SITE/<side>-document.html, remove the
    raw file whatever happens; returns what was kept (or `{"error": ...}`)."""
    site_dir, raw_har = Path(site_dir), Path(raw_har)
    if not raw_har.exists():
        return {"error": "no recording"}
    out = site_dir / ("%s.har.gz" % side)
    try:
        try:
            har = json.loads(raw_har.read_text(encoding="utf-8", errors="replace"))
        except (OSError, json.JSONDecodeError) as e:
            return {"error": "unreadable recording: %s" % str(e)[:120]}
        if keep_images is None:
            keep_images = globals()["keep_images"]()
        har, stats = slim_har(har, cap_bytes, keep_images)
        try:
            with gzip.open(out, "wt", encoding="utf-8", compresslevel=6) as f:
                json.dump(har, f, separators=(",", ":"))
            stats["har"] = out.name
            stats["har_gz_bytes"] = out.stat().st_size
            doc = main_document(har)
            if doc:
                (site_dir / ("%s-document.html" % side)).write_text(doc[1], encoding="utf-8")
                stats["document"] = doc[0]
        except OSError as e:
            out.unlink(missing_ok=True)
            return {"error": "archive not written: %s" % str(e)[:120]}
        return stats
    finally:
        raw_har.unlink(missing_ok=True)


# ---------------------------------------------------------------- replay


def _run_capture(cmd, timeout_ms):
    """parity-capture's JSON for one run of `cmd` ({"status": "timeout"} or "crash" without one)."""
    try:
        p = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout_ms / 1000 + 15, encoding="utf-8")
    except subprocess.TimeoutExpired:
        return {"status": "timeout"}
    return capture_settle.last_json(p.stdout) or {"status": "crash", "stderr": p.stderr[-500:]}


def compare_dirs(base_dir, cand_dir):
    """(verdict, detail) for two replay capture directories (BOARD-CUTSHORT): 'not_comparable' when the
    base side's settle was cut short (with the reason), 'cand_cut' when only the candidate's was (a
    possible slowdown), 'missing' without both frames or when a side's capture did not end ok, else
    'identical' or 'differ' (pixels that differ). The board diff of two arms reads this, never the
    frames alone.

    The candidate's first pass counts: cut on the real clock while the base's first pass was not,
    it is a candidate-only cut even when its pinned retry settled (the A/B's rule, R1 HOLD 1 on
    #1871). A base whose first pass was cut too makes both retries load noise, compared as usual."""
    base_cut, cand_cut = capture_settle.dir_cut_reason(base_dir), capture_settle.dir_cut_reason(cand_dir)
    if not (base_cut or cand_cut):
        cand_first = capture_settle.dir_first_cut(cand_dir)
        if cand_first and not capture_settle.dir_first_cut(base_dir):
            cand_cut = "%s on the real clock (the pinned retry settled)" % cand_first
    verdict, why = capture_settle.pair_verdict(base_cut, cand_cut)
    if verdict != "ok":
        return verdict, why
    gone = []
    for name, d in (("base", base_dir), ("cand", cand_dir)):
        rec = capture_settle.dir_record(d)
        if not (Path(d) / "rustkit.ppm").exists():
            gone.append(name)
        elif rec is not None and rec.get("status") != "ok":
            gone.append("%s %s" % (name, rec.get("status") or "without a status"))
    if gone:
        return "missing", ", ".join(gone)
    a, b = Path(base_dir) / "rustkit.ppm", Path(cand_dir) / "rustkit.ppm"
    pa, pb = a.read_bytes(), b.read_bytes()
    if pa == pb:
        return "identical", ""
    ha, hb = pa.split(b"\n", 3), pb.split(b"\n", 3)
    if len(ha) < 4 or len(hb) < 4 or ha[:3] != hb[:3]:
        return "differ", "frame sizes differ"
    da, db = ha[3], hb[3]
    n = sum(1 for i in range(0, min(len(da), len(db)) - 2, 3) if da[i:i + 3] != db[i:i + 3])
    return "differ", "%d pixels" % n


def server_logs_requests(server) -> bool:
    """Whether this replay server copy takes --request-log (an older copy refuses the flag and every capture fails;
    without it the replay gate finds no request log and judges the site live)."""
    try:
        help_text = subprocess.run([sys.executable, str(server), "--help"], capture_output=True, text=True,
                                   timeout=30, cwd=str(Path(server).parent), encoding="utf-8").stdout
    except (OSError, subprocess.SubprocessError):
        return False
    return "--request-log" in help_text


def replay_site(har_gz, url, capture_bin, out_dir, server=None, width=1280, height=800,
                timeout_ms=30000, extra_args=()):
    """Load `url` with `capture_bin` through the loopback replay server serving `har_gz`."""
    out = Path(out_dir)
    out.mkdir(parents=True, exist_ok=True)
    server = Path(server or os.environ.get("REALSITE_REPLAY_SERVER") or DEFAULT_SERVER)
    if not server.exists():
        return {"status": "error", "error": "no replay server at %s" % server}
    retry = None
    with tempfile.TemporaryDirectory() as td:
        har_path = Path(td) / "site.har"
        opener = gzip.open if str(har_gz).endswith(".gz") else open
        with opener(har_gz, "rt", encoding="utf-8") as src:
            text = src.read()
        har_path.write_text(text, encoding="utf-8")
        # The capture's own redirect hops go straight to their target, not through the replay
        # proxy, so a replay starts at the document the redirects led to.
        if not url:
            doc = main_document(json.loads(text))
            if not doc:
                return _no_document(json.loads(text), out)
            url = doc[0]
        misses = out / "misses.txt"
        requests = out / "requests.jsonl"   # what this build asked for (the replay gate compares two builds')
        misses.unlink(missing_ok=True)
        requests.unlink(missing_ok=True)
        server_log = open(out / "server.log", "w", encoding="utf-8")
        srv = subprocess.Popen(
            [sys.executable, str(server), str(har_path), "--port", "0", "--time-scale", "0",
             "--miss-log", str(misses), *(["--request-log", str(requests)] if server_logs_requests(server) else []),
             "--no-tls"],
            stdout=subprocess.PIPE, stderr=server_log, text=True,
            cwd=str(server.parent), encoding="utf-8"
        )
        try:
            line = srv.stdout.readline().strip()
            m = re.search(r"(http://127\.0\.0\.1:\d+)", line)
            if not m:
                return {"status": "error", "error": "replay server did not start: %r" % line}
            proxy = m.group(1)
            frame, dl = out / "rustkit.ppm", out / "rustkit-display-list.json"
            cmd = [str(capture_bin), "--url", url, "--replay-proxy", proxy, "--width", str(width),
                   "--height", str(height), "--timeout-ms", str(timeout_ms), "--dump-frame", str(frame),
                   "--dump-display-list", str(dl), "--follow-script-navigation", str(FOLLOW_SCRIPT_NAV),
                   *extra_args]
            started = time.time()
            # Each run starts with no frame: a run that crashes must not leave an earlier frame
            # (a previous replay's, or the cut first pass's) to be compared as its own.
            frame.unlink(missing_ok=True)
            dl.unlink(missing_ok=True)
            capture = _run_capture(cmd, timeout_ms)
            # BOARD-CUTSHORT: a settle cut short is timing, not the page; capture once more on the
            # pinned page clock, whose settle budget is the whole timeout.
            first_cut = capture_settle.cut_reason(capture)
            if first_cut and capture_settle.PINNED not in cmd:
                retry = {"first": first_cut, "clock": "pinned"}
                frame.unlink(missing_ok=True)
                dl.unlink(missing_ok=True)
                capture = _run_capture(cmd + [capture_settle.PINNED], timeout_ms)
        finally:
            srv.terminate()
            try:
                srv.wait(5)
            except subprocess.TimeoutExpired:
                srv.kill()
                srv.wait(5)
            srv.stdout.close()
            server_log.close()
    missed = [l for l in misses.read_text(encoding="utf-8").splitlines() if l.strip()] if misses.exists() else []
    res = {"status": capture.get("status", "error"), "proxy": proxy, "misses": len(missed),
           "wall_s": round(time.time() - started, 1), "capture": capture}
    if retry:
        res["settle_retry"] = retry
    cut = capture_settle.cut_reason(capture)
    if cut:
        res["not_comparable"] = cut
    (out / "replay.json").write_text(json.dumps(res, indent=1), encoding="utf-8")
    return res


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = ap.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("replay", help="load a site from its archived HAR through the replay server")
    r.add_argument("--har", required=True, help="RUN/SITE/rustkit.har.gz (or chrome.har.gz)")
    r.add_argument("--url", help="default: the main document the HAR's redirects led to "
                                    "(redirect hops do not go through the replay proxy)")
    r.add_argument("--capture-bin", required=True)
    r.add_argument("--out", required=True)
    r.add_argument("--server", help="tools/replay/server.py (default: REALSITE_REPLAY_SERVER or this checkout's)")
    r.add_argument("--width", type=int, default=1280)
    r.add_argument("--height", type=int, default=800)
    r.add_argument("--timeout-ms", type=int, default=30000)
    c = sub.add_parser("compare", help="board diff of two arms' replay captures, site by site "
                                       "(BOARD-CUTSHORT: a cut settle is NOT COMPARABLE, never a diff)")
    c.add_argument("--base", required=True, help="the base arm's root: <root>/<site>/ from replay --out")
    c.add_argument("--cand", required=True)
    c.add_argument("sites", nargs="*", help="default: every site directory in both roots")
    a = ap.parse_args()
    if a.cmd == "compare":
        return compare_main(Path(a.base), Path(a.cand), a.sites)
    res = replay_site(a.har, a.url, a.capture_bin, a.out, a.server, a.width, a.height, a.timeout_ms)
    print(json.dumps({k: v for k, v in res.items() if k != "capture"}))
    return 0 if res["status"] == "ok" else 1


def compare_main(base, cand, sites):
    """One line per site, then the totals. Exit 0 when every comparable site is identical, 1 when one
    differs or was cut on the candidate side only, 2 when no site could be compared; NOT COMPARABLE and
    MISSING sites are listed, not counted as diffs."""
    # A site in one root only is listed MISSING, not left out (#1871 R1 nit).
    sites = sites or sorted({p.name for root in (base, cand) if root.is_dir() for p in root.iterdir() if p.is_dir()})
    seen = {}
    for s in sites:
        verdict, detail = compare_dirs(base / s, cand / s)
        seen.setdefault(verdict, []).append(s)
        print("%-16s %s%s" % (s, verdict.upper().replace("_", " "), "  (%s)" % detail if detail else ""))
    print("BOARD-DIFF sites=%d identical=%d differ=%s cand_cut=%s not_comparable=%s missing=%s" % (
        len(sites), len(seen.get("identical", [])), seen.get("differ", []), seen.get("cand_cut", []),
        seen.get("not_comparable", []), seen.get("missing", [])))
    compared = sum(len(seen.get(k, [])) for k in ("identical", "differ", "cand_cut"))
    if compared == 0:
        print("BOARD-DIFF nothing could be compared")
        return 2
    return 1 if seen.get("differ") or seen.get("cand_cut") else 0


if __name__ == "__main__":
    sys.exit(main())
