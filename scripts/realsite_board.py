#!/usr/bin/env python3
"""Real-site board: live top sites, RustKit vs pinned Chrome.

Scores each site in websuite/realsite-top20.json on three checks (see
trench/BASELINE-realsite.md; the definitions live there, this file only
implements them):

  LOADS        parity-capture --url exits ok within 30s with a frame that is
               not blank (>= 2% of pixels differ from the frame's dominant
               colour).
  READABLE     >= 80% of the distinct words Chrome shows in the first
               viewport appear in RustKit's first-viewport text runs.
  LOOKS RIGHT  first-viewport pixel diff vs Chrome <= 20% (LOOKS_RIGHT_MAX;
               15% until 2026-11-06). If Chrome vs Chrome for the site
               already exceeds that bound in the same run, the
               check is scored "unstable" (0 points, reported separately).

The Chrome oracle runs headless by default. Headed, off-screen (A1) is opt-in
with --oracle-headed (or REALSITE_ORACLE_HEADED=1): it needs the seat idle for
>= 600 s (else it falls back to headless and says why) and holds
~/.claude/realwindow.lock for the run (waits up to --oracle-lock-wait s, then
stops with ORACLE BLOCKED rather than run unlocked). --oracle-headless is
still accepted and always wins. A Chrome capture that landed on Chrome's own error page or a
top-level HTTP >= 400 document is `oracle_blocked`: it is no oracle, so
READABLE and LOOKS RIGHT are oracle failures for that site, the summary names
it, and SCORABLE n/m (A2) leaves it out. /60 itself is unchanged.

Writes trench/realsite/runs/<ts>/<site>.json and summary.json, prints a
one-screen table. Exits 0 even when sites fail; non-zero only when the
instrument itself is broken (no Chrome, no parity-capture, no node) or a
requested headed oracle could not get the real-window lock.

  python3 scripts/realsite_board.py                 # all sites, headless oracle
  python3 scripts/realsite_board.py --site google   # one site (repeatable)
  python3 scripts/realsite_board.py --oracle-headed # headed oracle (idle seat + lock)
"""

import argparse
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import realsite_har  # noqa: E402  (QB-ARCHIVE-INPUT)

REPO = Path(__file__).resolve().parent.parent
DEFAULT_SITES_FILE = REPO / "websuite" / "realsite-top20.json"
HOLDOUT_SITES_FILE = REPO / "websuite" / "realsite-holdout20.json"
SITES_FILE = DEFAULT_SITES_FILE
ORACLE = REPO / "tools" / "parity_oracle" / "realsite.mjs"
if sys.platform.startswith("linux"):
    # Linux: the pinned Chrome for Testing unpacked in the checkout (PARITY_CHROME_PATH wins).
    DEFAULT_CHROME = REPO / ".browsers" / "chrome" / "chrome-linux64" / "chrome"
else:
    DEFAULT_CHROME = (
        Path.home()
        / "Repos/hiwave/hiwave-macos/.browsers/chrome/mac_arm-148.0.7778.216"
        / "chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"
    )
PINNED_CHROME_VERSION = "148.0.7778.216"

LOAD_TIMEOUT_MS = 30000
# NAV-FOLLOW-HOME-SCRIPT-NAV: the RustKit capture follows the page's own script navigations (a JS
# interstitial that submits a form on DOMContentLoaded, `location.replace`, a meta refresh) up to
# this many times, as the app does, so the frame, the text and the archived HAR are the page the
# user lands on, not the interstitial. Only a navigation asked for by the end of the load is
# followed, with no extra wait (parity-capture's --follow-wait-ms stays 0): a page that asks for
# none captures as before, and the load's work counters stay the first document's (each followed
# hop carries its own). The Chrome side needs no flag: page.goto plus CHROME_SETTLE_MS follows any
# number of script navigations natively, with no cap (its final_url records where it landed).
FOLLOW_SCRIPT_NAV = realsite_har.FOLLOW_SCRIPT_NAV
# The board's capture method, in every run's summary.json and site record, so trend and diff tools
# can tell runs before NAV-FOLLOW-HOME-SCRIPT-NAV (no marker) from runs after it.
CAPTURE_METHOD = {"follow_script_navigation": FOLLOW_SCRIPT_NAV, "follow_wait_ms": 0}
BLANK_MIN_FRACTION = 0.02
# A frame under the floor is blank only if it also has under this share of Chrome's own
# non-background fraction for the site: a sparse white page (chatgpt: Chrome 3.29 %) sits near
# the floor in Chrome too (coordinator, 2026-12-07).
BLANK_CHROME_RATIO = 0.5
READABLE_MIN = 0.80
# owner 2026-11-06: "raise the real site board to 20% looks right for now"
# (was 15 % since T1). docs/GATES.md lists every gate.
LOOKS_RIGHT_MAX = 20.0
CHROME_SETTLE_MS = 5000

# Real-window lock (agent-briefs common.md, 11-05/11-06): anything that puts a
# real window on the seat holds it; a headed oracle is such a window.
REALWINDOW_LOCK = Path.home() / ".claude" / "realwindow.lock"
REALWINDOW_LOCK_WAIT_S = 1200
REALWINDOW_LOCK_POLL_S = 5.0
HEADED_MIN_IDLE_S = 600

WORD_RE = re.compile(r"\w+", re.UNICODE)


def words(text):
    return {w.casefold() for w in WORD_RE.findall(text or "")}


# How long a timed-out command gets after SIGTERM before SIGKILL: Playwright's node closes its browsers on SIGTERM.
ORACLE_TERM_GRACE_S = 10


def _ps_table():
    """{pid: (ppid, start time)} for every process, from one ps call, or None (with a stderr line) when ps fails.
    The start time is ps's lstart text: a pid is the same process only while its start time is unchanged."""
    try:
        r = subprocess.run(["ps", "-A", "-o", "pid=,ppid=,lstart="], capture_output=True, text=True, timeout=10, encoding="utf-8")
    except (OSError, subprocess.SubprocessError) as e:
        print("realsite_board: ps failed (%s); a timed-out command's reap reaches only the command itself" % e,
              file=sys.stderr)
        return None
    table = {}
    for line in r.stdout.splitlines():
        parts = line.split(None, 2)
        if len(parts) == 3 and parts[0].isdigit() and parts[1].isdigit():
            table[int(parts[0])] = (int(parts[1]), parts[2].strip())
    if not table:
        print("realsite_board: ps listed no processes (rc %s); a timed-out command's reap reaches only the command"
              " itself" % r.returncode, file=sys.stderr)
        return None
    return table


def _descendants(roots, table):
    """{pid: start time} of every process below the pids in `roots` (children, grandchildren, ...) in `table`.
    Playwright starts Chrome in its own process group, so a process-group kill does not reach it; its pid does."""
    kids = {}
    for pid, (ppid, _) in table.items():
        kids.setdefault(ppid, []).append(pid)
    found, stack = {}, list(roots)
    while stack:
        for c in kids.get(stack.pop(), []):
            if c not in found:
                found[c] = table[c][1]
                stack.append(c)
    return found


def _kill_if_same(procs, sig, table=None):
    """Send `sig` to each {pid: start time} whose pid still has that start time (it is still that process), and
    return the ones signalled. Start times come from ps's lstart, which has 1 s resolution: a pid reused within the
    same second it was recorded would match, which needs the pid space to wrap inside a second."""
    table = _ps_table() if table is None else table
    sent = {}
    if table is None:
        return sent
    for pid, started in procs.items():
        if pid in table and table[pid][1] == started:
            try:
                os.kill(pid, sig)
                sent[pid] = started
            except OSError:
                pass
    return sent


def _reap(p, grace_s=None):
    """Stop a timed-out command and everything it started. subprocess.run's own timeout sends SIGKILL to the command
    alone, which left Chrome running with parent pid 1 (batch 257 RS-PAIR).
      1. Record the command's descendants (pid and start time), then SIGTERM the command: the oracle's node closes
         its browser on SIGTERM. SIGKILL it after the grace period.
      2. Stop (SIGSTOP) every recorded descendant that is still the same process, so none can start another, then
         read the process table again and add the descendants of the recorded ones (a helper started during the
         grace window); repeat until nothing new turns up (R2 6420485748).
      3. SIGKILL every recorded process that still has its recorded start time in the last process table read; a pid
         reused since is left alone. A stopped process cannot exit, so its pid cannot be reused: if ps fails after
         the pause, the last good table still identifies what was paused (R2 6421225218).
    Whatever happens between the pause and the kill (an exception included), every paused process is SIGKILLed on
    the way out, or sent SIGCONT if the kill is refused, so nothing is left stopped.
    Start times are ps's lstart, with 1 s resolution (see _kill_if_same)."""
    paused, done, tree, last = {}, False, {}, None
    try:
        table = last = _ps_table()
        tree = _descendants([p.pid], table) if table else {}
        p.terminate()
        try:
            p.wait(timeout=ORACLE_TERM_GRACE_S if grace_s is None else grace_s)
        except subprocess.TimeoutExpired:
            p.kill()
            p.wait()
        stop = getattr(signal, "SIGSTOP", None)
        for _ in range(20):
            if not tree:
                break
            fresh = _ps_table()
            if fresh is None:
                break
            last = fresh
            if stop is not None:
                paused.update(_kill_if_same(tree, stop, last))
                last = _ps_table() or last
            more = {k: v for k, v in _descendants(list(tree), last).items() if k not in tree}
            if not more:
                break
            tree.update(more)
        # If ps failed from the first re-read on, `last` is still the table the start times were read from, so this
        # identity check always passes: those processes were not paused, and one could have exited in the grace
        # window and its pid been reused (the pid-wrap case again, and only when ps also fails; R2 6421257331).
        if tree and last:
            _kill_if_same(tree, getattr(signal, "SIGKILL", signal.SIGTERM), last)
        done = True
    finally:
        if not done:
            # an interrupt before SIGTERM (at the very first ps call): stop the command itself (R2 6421945448)
            try:
                if p.poll() is None:
                    p.kill()
                    p.wait(timeout=5)
            except Exception:
                pass
            # an interrupt before the first pause: the recorded tree (Chrome) is still running (R2 6421257331)
            if tree and last:
                try:
                    _kill_if_same(tree, getattr(signal, "SIGKILL", signal.SIGTERM), last)
                except Exception:
                    pass
            for pid in paused:
                try:
                    os.kill(pid, getattr(signal, "SIGKILL", signal.SIGTERM))
                except OSError:
                    try:
                        os.kill(pid, getattr(signal, "SIGCONT", signal.SIGTERM))
                    except OSError:
                        pass
        # wait, not communicate: a descendant that inherited the pipes would hold them open until it exits
        for f in (p.stdout, p.stderr):
            if f is not None:
                f.close()


def run_json(cmd, timeout, env=None):
    """Run a command that prints one JSON object on its last stdout line. On timeout the command and every process
    it started are stopped (see _reap)."""
    proc = subprocess.Popen(
        cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=env, cwd=REPO, encoding="utf-8"
    )
    try:
        out, err = proc.communicate(timeout=timeout)
    except subprocess.TimeoutExpired:
        _reap(proc)
        return None, "killed after %ds" % timeout, None
    except BaseException:
        _reap(proc, grace_s=2)
        raise
    p = subprocess.CompletedProcess(cmd, proc.returncode, out, err)
    lines = [l for l in p.stdout.splitlines() if l.strip().startswith("{")]
    if not lines:
        tail = (p.stderr or p.stdout).strip().splitlines()[-3:]
        return None, "exit %d, no JSON: %s" % (p.returncode, " | ".join(tail)), p.returncode
    try:
        return json.loads(lines[-1]), None, p.returncode
    except json.JSONDecodeError as e:
        return None, "bad JSON: %s" % e, p.returncode


def load_ppm(path):
    """P6 PPM -> (width, height, bytes RGB)."""
    data = Path(path).read_bytes()
    fields, idx = [], 0
    while len(fields) < 4:
        while data[idx : idx + 1].isspace():
            idx += 1
        if data[idx : idx + 1] == b"#":
            while data[idx : idx + 1] not in (b"\n", b""):
                idx += 1
            continue
        start = idx
        while not data[idx : idx + 1].isspace():
            idx += 1
        fields.append(data[start:idx])
    idx += 1
    if fields[0] != b"P6":
        raise ValueError("not a P6 PPM")
    w, h = int(fields[1]), int(fields[2])
    return w, h, data[idx : idx + w * h * 3]


def non_background_fraction(ppm_path):
    """Fraction of pixels that differ (any channel > 8) from the dominant colour.

    The dominant colour is the most frequent; on a tie, the smallest packed RGB (numpy's unique
    + argmax). Without numpy (the Linux gate box has none) the same value is computed in Python.
    A .png (Chrome's screenshot) is read with parity_image."""
    if Path(ppm_path).suffix.lower() == ".png":
        import parity_image
        img = parity_image.read_image(Path(ppm_path))
        w, h, rgb = img.width, img.height, img.rgb
    else:
        w, h, rgb = load_ppm(ppm_path)
    try:
        import numpy as np
    except ModuleNotFoundError:
        counts = {}
        for i in range(0, w * h * 3, 3):
            key = rgb[i : i + 3]
            counts[key] = counts.get(key, 0) + 1
        dom = min(counts, key=lambda k: (-counts[k], k))
        off = sum(n for k, n in counts.items()
                  if max(abs(k[0] - dom[0]), abs(k[1] - dom[1]), abs(k[2] - dom[2])) > 8)
        return off / (w * h)
    px = np.frombuffer(rgb, dtype=np.uint8).reshape(h * w, 3)
    packed = (px[:, 0].astype(np.uint32) << 16) | (px[:, 1].astype(np.uint32) << 8) | px[:, 2]
    vals, counts = np.unique(packed, return_counts=True)
    dom = int(vals[counts.argmax()])
    bg = np.array([(dom >> 16) & 255, (dom >> 8) & 255, dom & 255], dtype=np.int16)
    diff = np.abs(px.astype(np.int16) - bg).max(axis=1)
    return float((diff > 8).mean())


def rustkit_viewport_text(display_list_path, width, height):
    """Concatenate display-list text runs that fall inside the first viewport."""
    dl = json.loads(Path(display_list_path).read_text(encoding="utf-8", errors="replace"))
    cmds = dl.get("commands") if isinstance(dl, dict) else dl
    runs = []

    def walk(node):
        if isinstance(node, dict):
            if node.get("op") == "text" and isinstance(node.get("text"), str):
                x = float(node.get("x") or 0)
                y = float(node.get("y") or 0)
                size = float(node.get("font_size") or 16)
                adv = node.get("advances")
                run_w = float(sum(adv)) if isinstance(adv, list) else size * len(node["text"])
                if x < width and x + run_w > 0 and y - size < height and y + size > 0:
                    runs.append(node["text"])
            for v in node.values():
                if isinstance(v, (dict, list)):
                    walk(v)
        elif isinstance(node, list):
            for v in node:
                walk(v)

    walk(cmds if cmds is not None else dl)
    return " ".join(runs)


# HiWave's network identity profile (docs/NETWORK_IDENTITY.md), as
# rustkit_common::identity::user_agent() builds it; scripts/tests/test_network_identity.py
# keeps the two in step.
_UA_PLATFORM = ("X11; Linux x86_64" if sys.platform.startswith("linux")
                else "Windows NT 10.0; Win64; x64" if sys.platform == "win32"
                else "Macintosh; Intel Mac OS X 10_15_7")
PRODUCT_UA = ("Mozilla/5.0 (%s) AppleWebKit/537.36 (KHTML, like Gecko) "
              "Chrome/148.0.0.0 Safari/537.36 HiWave/1.6.0" % _UA_PLATFORM)


def probe_access(url):
    """Top-level document status + bot-manager vendor, as the product UA sees it.

    A separate plain GET (not RustKit's own request), recorded so a block is
    reported as blocked:<vendor> rather than a bare failure
    (PLAN-realsite.md, "Access blocks").
    """
    import urllib.error
    import urllib.request

    req = urllib.request.Request(url, headers={"User-Agent": PRODUCT_UA, "Accept": "*/*"})
    try:
        with urllib.request.urlopen(req, timeout=20) as r:
            status, headers = r.status, r.headers
    except urllib.error.HTTPError as e:
        status, headers = e.code, e.headers
    except Exception as e:  # network trouble is not a block
        return {"status": None, "error": str(e)[:120], "vendor": None, "blocked": False}

    h = {k.lower(): v for k, v in headers.items()}
    cookies = " ".join(v for k, v in headers.items() if k.lower() == "set-cookie")
    vendor = None
    if "x-datadome" in h or "datadome=" in cookies:
        vendor = "datadome"
    elif "x-amzn-waf-action" in h:
        vendor = "aws-waf"
    elif "cf-mitigated" in h or ("cf-ray" in h and status in (403, 429, 503)):
        vendor = "cloudflare"
    elif "bm_s=" in cookies or "_abck=" in cookies or "akamai" in h.get("server", "").lower():
        vendor = "akamai"
    blocked = status in (202, 403, 429, 503) and vendor is not None
    return {"status": status, "vendor": vendor, "blocked": blocked}


def chrome_capture(url, png, text_json, width, height, env, har_path=None):
    res, err, _ = run_json(
        ["node", str(ORACLE), "chrome", url, str(png), str(text_json),
         str(width), str(height), str(CHROME_SETTLE_MS)]
        + ([str(har_path)] if har_path else []),
        timeout=120,
        env=env,
    )
    if res is None:
        return {"status": "error", "error": err}
    return res


def oracle_blocked(c):
    """Why a Chrome capture shows an error page instead of the site, or None.

    A capture that "succeeded" on Chrome's own error page (x, 2026-09-26:
    "Access to x.com was denied", HTTP 403) is not an oracle for the site;
    scoring against it credits or fails RustKit against an error page.
    Ported from atlas/trench-realsite (T19).
    """
    if c.get("status") != "ok":
        return None
    if str(c.get("final_url") or "").startswith("chrome-error://"):
        return "chrome error page (%s)" % (c.get("nav_error") or "no nav error")
    st = c.get("http_status")
    if isinstance(st, int) and st >= 400:
        return "top-level document HTTP %d" % st
    return None


def hid_idle_seconds():
    """Seconds since the last keyboard/mouse input on this seat, or None."""
    try:
        r = subprocess.run(["ioreg", "-c", "IOHIDSystem"], capture_output=True, text=True, timeout=10, encoding="utf-8")
    except (OSError, subprocess.SubprocessError):
        return None
    m = re.search(r'"HIDIdleTime" = (\d+)', r.stdout)
    return int(m.group(1)) / 1e9 if m else None


def _pid_alive(pid):
    """Whether process `pid` is running. os.kill(pid, 0) is the POSIX probe; on
    Windows signal 0 is CTRL_C_EVENT, not a probe, so ask the process handle."""
    if os.name == "nt":
        return _pid_alive_windows(pid)
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def _pid_alive_windows(pid):
    import ctypes
    from ctypes import wintypes

    # SYNCHRONIZE lets the handle be waited on; a process's handle is signalled once it has
    # exited, so a zero-timeout wait is exact (an exit code equal to STILL_ACTIVE, 259, is not).
    SYNCHRONIZE, PROCESS_QUERY_LIMITED_INFORMATION = 0x00100000, 0x1000
    WAIT_TIMEOUT, ERROR_ACCESS_DENIED = 0x102, 5
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.OpenProcess.argtypes = (wintypes.DWORD, wintypes.BOOL, wintypes.DWORD)
    kernel32.OpenProcess.restype = wintypes.HANDLE
    kernel32.WaitForSingleObject.argtypes = (wintypes.HANDLE, wintypes.DWORD)
    kernel32.WaitForSingleObject.restype = wintypes.DWORD
    kernel32.CloseHandle.argtypes = (wintypes.HANDLE,)
    kernel32.CloseHandle.restype = wintypes.BOOL
    handle = kernel32.OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
    if not handle:
        # No such process; a process we may not open exists, as PermissionError does above.
        return ctypes.get_last_error() == ERROR_ACCESS_DENIED
    try:
        return kernel32.WaitForSingleObject(handle, 0) == WAIT_TIMEOUT
    finally:
        kernel32.CloseHandle(handle)


class OracleLockBusy(RuntimeError):
    pass


class RealWindowLock:
    """mkdir lock with a pid file; a lock whose pid is dead is recovered
    (rename-then-mkdir, so two recoverers never both hold it).

    A lock without a pid file (the shell recipe's bare mkdir) is never
    treated as stale: its holder is waited for like any other.
    """

    def __init__(self, path=None, wait_s=REALWINDOW_LOCK_WAIT_S, poll_s=REALWINDOW_LOCK_POLL_S,
                 sleep=time.sleep, clock=time.monotonic):
        self.path = Path(path) if path else REALWINDOW_LOCK
        self.wait_s, self.poll_s, self.sleep, self.clock = wait_s, poll_s, sleep, clock
        self.held = False

    def holder(self):
        try:
            return int((self.path / "pid").read_text(encoding="utf-8").strip())
        except (OSError, ValueError):
            return None

    def _mkdir(self):
        try:
            self.path.mkdir()
        except FileExistsError:
            return False
        (self.path / "pid").write_text(str(os.getpid()), encoding="utf-8")
        self.held = True
        return True

    def _try(self):
        self.path.parent.mkdir(parents=True, exist_ok=True)
        if self._mkdir():
            return True
        pid = self.holder()
        if pid is not None and pid != os.getpid() and not _pid_alive(pid):
            return self._recover(pid)
        return False

    def _recover(self, dead_pid):
        """Take over a lock whose holder `dead_pid` is gone; at most one runner wins.

        The stale directory is renamed to a unique name first. rename() of one
        source succeeds for exactly one caller; a second recoverer gets ENOENT
        and goes back to waiting. Only then is the lock mkdir'd (still the
        arbiter if a fresh runner races in). If what we renamed away turns out
        not to be the dead holder's lock (another runner recovered and re-took
        it between our pid read and our rename), it is put back untouched.
        """
        stale = self.path.with_name("%s.stale-%d-%d-%d" % (
            self.path.name, dead_pid, time.time_ns(), os.getpid()))
        try:
            os.rename(self.path, stale)
        except OSError:  # ENOENT: another recoverer renamed it first
            return False
        try:
            got = int((stale / "pid").read_text(encoding="utf-8").strip())
        except (OSError, ValueError):
            got = None
        if got != dead_pid:
            # Not the dead lock: a live holder's. Restore it unless the path was
            # re-taken meanwhile (then the live holder keeps its directory under
            # the stale name and we leave it alone rather than delete it).
            if not os.path.lexists(self.path):
                try:
                    os.rename(stale, self.path)
                except OSError:
                    pass
            return False
        shutil.rmtree(stale, ignore_errors=True)
        return self._mkdir()

    def acquire(self):
        deadline = self.clock() + self.wait_s
        while True:
            if self._try():
                return True
            if self.clock() >= deadline:
                return False
            self.sleep(self.poll_s)

    def release(self):
        if not self.held:
            return
        self.held = False
        if self.holder() == os.getpid():
            shutil.rmtree(self.path, ignore_errors=True)


class OracleSession:
    """Decides headless vs headed for the Chrome oracle and holds the lock.

    Headless unless headed was asked for. Headed also needs the seat idle
    for HEADED_MIN_IDLE_S (else headless, with the reason logged and in the
    summary) and the real-window lock (else OracleLockBusy: the run stops,
    it never goes headed unlocked). The lock is released on every exit path
    (context exit, SIGTERM/SIGHUP via SystemExit) and as soon as the seat
    becomes active mid-run, after which the rest of the run is headless.
    """

    def __init__(self, want_headed, lock_wait_s=REALWINDOW_LOCK_WAIT_S, idle_fn=hid_idle_seconds,
                 log=print, sleep=time.sleep):
        self.want_headed = bool(want_headed)
        self.lock_wait_s, self.idle_fn, self.log, self.sleep = lock_wait_s, idle_fn, log, sleep
        self.headed = False
        self.headed_any = False
        self.lock = None
        self.reason = "headless (default; --oracle-headed to opt in)"

    def _idle_ok(self):
        idle = self.idle_fn()
        return idle is not None and idle >= HEADED_MIN_IDLE_S, idle

    def __enter__(self):
        if not self.want_headed:
            return self
        ok, idle = self._idle_ok()
        if not ok:
            self.reason = "headless: seat in use (HID idle %s s < %d s)" % (
                "unknown" if idle is None else "%.0f" % idle, HEADED_MIN_IDLE_S)
            self.log("oracle: " + self.reason)
            return self
        self.lock = RealWindowLock(wait_s=self.lock_wait_s, sleep=self.sleep)
        if not self.lock.acquire():
            raise OracleLockBusy(
                "ORACLE BLOCKED: real-window lock %s busy (holder pid %s) after %ds; "
                "headed oracle not run (drop --oracle-headed for a headless run)"
                % (self.lock.path, self.lock.holder() or "unknown", self.lock_wait_s))
        self.headed = self.headed_any = True
        self.reason = "headed: HID idle %.0f s, holding %s" % (idle, self.lock.path)
        self.log("oracle: " + self.reason)
        return self

    def recheck(self, site_id):
        """Before each site: if the seat became active, drop to headless."""
        if not self.headed:
            return
        ok, idle = self._idle_ok()
        if ok:
            return
        self.headed = False
        self.lock.release()
        self.reason = "headless from %s on: seat became active (HID idle %s s)" % (
            site_id, "unknown" if idle is None else "%.0f" % idle)
        self.log("oracle: " + self.reason)

    def apply(self, env):
        """Set the oracle env for the next capture (strips a stray headed request)."""
        env = dict(env)
        for k in ("REALSITE_ORACLE_HEADED", "REALSITE_ORACLE_HEADLESS", "REALSITE_REALWINDOW_LOCK",
                  "REALSITE_LOCK_OWNER"):
            env.pop(k, None)
        if self.headed:
            env["REALSITE_ORACLE_HEADED"] = "1"
            env["REALSITE_REALWINDOW_LOCK"] = str(self.lock.path)
            # The launcher goes headed only if the lock's pid file names this owner.
            env["REALSITE_LOCK_OWNER"] = str(os.getpid())
        else:
            env["REALSITE_ORACLE_HEADLESS"] = "1"
        return env

    def __exit__(self, *exc):
        if self.lock:
            self.lock.release()
        return False


def pixel_diff(a, b, diff_png, env):
    res, err, _ = run_json(
        ["node", str(ORACLE), "diff", str(a), str(b)] + ([str(diff_png)] if diff_png else []),
        timeout=120,
        env=env,
    )
    if res is None:
        return {"error": err}
    return res


def capture_flags(archive, app_budget=False):
    """Every flag score_site passes parity-capture (--dump-har only while archiving,
    --script-budget-ms and --interrupt-scripts only with the app-budget arm)."""
    flags = ["--url", "--width", "--height", "--timeout-ms", "--dump-frame",
             "--dump-display-list", "--dump-scripts", "--follow-script-navigation"]
    return flags + (["--dump-har"] if archive else []) + (["--script-budget-ms", "--interrupt-scripts"] if app_budget else [])


# RS-PAIR-APP-BUDGET-ARM. The board's primary bar is measured at the engine's 5 s script budget on purpose
# (a page that needs more script than that is a slow page). The app gives content views more; a site
# whose capture ran a script over budget is captured again at the app's budget, so a page the user sees
# whole and the board sees cut off (microsoft.com, 2026-12-06) is told apart from one broken for both.
APP_BUDGET_SOURCE = REPO / "crates" / "hiwave-app" / "src" / "webview_rustkit.rs"


def app_budget_ms():
    """The app's content-view script budget, `LIVE_SCRIPT_BUDGET_MS`, read from its source so the arm
    cannot drift from what the app does. A source without it is an instrument failure."""
    m = re.search(r"const LIVE_SCRIPT_BUDGET_MS: u64 = ([0-9_]+);", APP_BUDGET_SOURCE.read_text(encoding="utf-8"))
    if not m:
        raise RuntimeError("LIVE_SCRIPT_BUDGET_MS not found in %s" % APP_BUDGET_SOURCE)
    return int(m.group(1).replace("_", ""))


def ran_over_budget(rk):
    """Whether a capture's result reports a script stopped by the script budget."""
    stats = (rk or {}).get("script_stats") or {}
    return (stats.get("over_budget") or 0) > 0


def capture_flags_missing(capture_bin, flags):
    """The flags in `flags` that `capture_bin --help` does not list: a binary older than this
    board rejects them, and every live capture of a run fails. Checked before any site loads."""
    try:
        r = subprocess.run([str(capture_bin), "--help"], capture_output=True, text=True, timeout=60, encoding="utf-8")
    except (OSError, subprocess.SubprocessError) as e:
        return ["(--help failed: %s)" % e]
    text = r.stdout + r.stderr
    return [f for f in flags if not re.search(r"(^|[\s,\[])" + re.escape(f) + r"([\s=,\]]|$)", text, re.M)]


def oracle_is_blank(chrome_frac):
    """Chrome's own frame is under the same floor: no reference to relax the floor against
    (#1774 R1: a blank frame judged against a blank Chrome frame passed)."""
    return chrome_frac is not None and chrome_frac < BLANK_MIN_FRACTION


def frame_is_blank(frac, chrome_frac=None):
    """Blank: under BLANK_MIN_FRACTION and, when Chrome's own fraction for the site is known and
    clears that floor, under BLANK_CHROME_RATIO of it. docs/GATES.md "Real-site board LOADS"."""
    if frac >= BLANK_MIN_FRACTION:
        return False
    if chrome_frac is None or oracle_is_blank(chrome_frac):
        return True
    return frac < BLANK_CHROME_RATIO * chrome_frac


def oracle_fraction(oracle_png):
    """Chrome's own non-background fraction for the site (None: no usable oracle frame)."""
    if oracle_png is None or not Path(oracle_png).exists():
        return None
    try:
        return non_background_fraction(oracle_png)
    except Exception:  # an unreadable screenshot is no oracle: the plain floor holds
        return None


def rustkit_loads(rk, rk_err, rk_frame, chrome_frac=None):
    """LOADS for one RustKit capture: (pass, why, non-background fraction or None)."""
    if rk is None or rk.get("status") != "ok":
        return False, (rk or {}).get("error") or rk_err, None
    if not rk_frame.exists():
        return False, "no frame written", None
    frac = non_background_fraction(rk_frame)
    if frame_is_blank(frac, chrome_frac):
        why = "blank frame (%.2f%% non-background" % (frac * 100)
        if oracle_is_blank(chrome_frac):
            why = "oracle-blank: %s; Chrome %.2f%% is under the floor too" % (why, chrome_frac * 100)
        elif chrome_frac is not None:
            why += "; Chrome %.2f%%" % (chrome_frac * 100)
        return False, why + ")", frac
    return True, None, frac


def rustkit_readable(loads, rk_dl, cw, chrome, width, height):
    """READABLE for one RustKit capture against Chrome's first-viewport words `cw` (None: no oracle)."""
    readable = {"pass": False}
    if cw is None:
        readable["why"] = "chrome capture failed: %s" % (
            chrome[0].get("oracle_blocked") or chrome[0].get("error"))
        readable["oracle_failed"] = True
        return readable
    rw = set()
    if loads and rk_dl.exists():
        rw = words(rustkit_viewport_text(rk_dl, width, height))
    readable["chrome_words"] = len(cw)
    readable["rustkit_words"] = len(rw)
    if not cw:
        readable["why"] = "chrome shows no text in first viewport (unscored, 0 points)"
        readable["unscored"] = True
    else:
        hit = len(cw & rw) / len(cw)
        readable["ratio"] = round(hit, 4)
        readable["pass"] = hit >= READABLE_MIN
        readable["missing_sample"] = sorted(cw - rw)[:25]
    return readable


def rustkit_looks(loads, rk_frame, diff_png, oracle_png, ok_tags, noise_pct, env):
    """LOOKS RIGHT for one RustKit capture against the oracle's screenshot (None: no oracle);
    `noise_pct` is Chrome's self-diff when both Chrome captures landed."""
    looks = {"pass": False}
    if oracle_png is None:
        looks["why"] = "chrome capture failed"
        looks["oracle_failed"] = True
        return looks
    if len(ok_tags) == 2:
        looks["chrome_self_diff"] = noise_pct
    if loads:
        diff = pixel_diff(oracle_png, rk_frame, diff_png, env)
        looks["diff"] = diff.get("diffPercent")
        if diff.get("instrumentFailure") or diff.get("error"):
            looks["why"] = diff.get("instrumentFailure") or diff.get("error")
    else:
        looks["why"] = "rustkit did not load"
    if noise_pct is not None and noise_pct > LOOKS_RIGHT_MAX:
        looks["unstable"] = True
        looks["why"] = "chrome-vs-chrome %.1f%% > %.0f%% (unstable, 0 points)" % (noise_pct, LOOKS_RIGHT_MAX)
    elif looks.get("diff") is not None and not looks.get("why"):
        looks["pass"] = looks["diff"] <= LOOKS_RIGHT_MAX
    return looks


def score_site(site, capture_bin, outdir, width, height, env, app_budget=None):
    sid, url = site["id"], site["url"]
    d = outdir / sid
    d.mkdir(parents=True, exist_ok=True)
    rec = {"id": sid, "url": url}

    # QB-ARCHIVE-INPUT: what each side received, kept for an offline replay (realsite_har.py).
    archive = realsite_har.archive_enabled()
    chrome_raw, rustkit_raw = d / "chrome.raw.har", d / "rustkit.raw.har"

    # Chrome twice (self-noise), then RustKit once. Capture a (the oracle unless it fails)
    # records its load.
    chrome = []
    for tag in ("a", "b"):
        c = chrome_capture(url, d / f"chrome-{tag}.png", d / f"chrome-{tag}-text.json",
                           width, height, env,
                           har_path=chrome_raw if (archive and tag == "a") else None)
        chrome.append(c)
    rec["chrome"] = chrome
    # The oracle is whichever Chrome capture succeeded (screenshots of heavy
    # pages occasionally time out under swiftshader); self-noise needs both.
    # A capture of Chrome's own error/403 page is no oracle (oracle_blocked).
    for c in chrome:
        why = oracle_blocked(c)
        if why:
            c["oracle_blocked"] = why
    ok_tags = [t for t, c in zip("ab", chrome)
               if c.get("status") == "ok" and not c.get("oracle_blocked")
               and (d / f"chrome-{t}.png").exists()]
    chrome_ok = bool(ok_tags)
    oracle = ok_tags[0] if ok_tags else "a"
    rec["oracle_capture"] = oracle if chrome_ok else None

    rk_frame, rk_dl = d / "rustkit.ppm", d / "rustkit-display-list.json"
    rk_scripts = d / "rustkit-scripts.json"
    started = time.time()
    rk, rk_err, rk_code = run_json(
        # Every flag here is in capture_flags(), which the preflight checks against the binary.
        [str(capture_bin), "--url", url, "--width", str(width), "--height", str(height),
         "--timeout-ms", str(LOAD_TIMEOUT_MS), "--dump-frame", str(rk_frame),
         "--dump-display-list", str(rk_dl), "--dump-scripts", str(rk_scripts),
         "--follow-script-navigation", str(FOLLOW_SCRIPT_NAV)]
        + (["--dump-har", str(rustkit_raw)] if archive else []),
        timeout=LOAD_TIMEOUT_MS // 1000 + 15,
    )
    rec["rustkit"] = rk if rk is not None else {"status": "crash", "error": rk_err,
                                                "exit_code": rk_code}
    rec["rustkit"]["wall_ms"] = int((time.time() - started) * 1000)
    mark_cut(rec)
    rec["capture_method"] = dict(CAPTURE_METHOD)
    if archive:
        cap = realsite_har.cap_bytes()
        rec["inputs"] = {
            "rustkit": realsite_har.archive_inputs(d, "rustkit", rustkit_raw, cap),
            "chrome": realsite_har.archive_inputs(d, "chrome", chrome_raw, cap),
        }

    # LOADS
    chrome_frac = oracle_fraction(d / f"chrome-{oracle}.png") if chrome_ok else None
    if chrome_frac is not None:
        rec["chrome_non_background_fraction"] = round(chrome_frac, 4)
    loads, loads_why, frac = rustkit_loads(rk, rk_err, rk_frame, chrome_frac)
    if frac is not None:
        rec["rustkit"]["non_background_fraction"] = round(frac, 4)
    access = probe_access(url)
    rec["access"] = access
    if not loads and access["blocked"]:
        loads_why = "blocked:%s (HTTP %s) — %s" % (access["vendor"], access["status"], loads_why)
    rec["loads"] = {"pass": loads, "why": loads_why}

    # READABLE
    cw = None
    if chrome_ok:
        cw = words(json.loads((d / f"chrome-{oracle}-text.json").read_text(encoding="utf-8", errors="replace"))["text"])
    rec["readable"] = readable = rustkit_readable(loads, rk_dl, cw, chrome, width, height)

    # LOOKS RIGHT
    noise_pct = None
    if chrome_ok and len(ok_tags) == 2:
        noise_pct = pixel_diff(d / "chrome-a.png", d / "chrome-b.png", None, env).get("diffPercent")
    oracle_png = d / f"chrome-{oracle}.png" if chrome_ok else None
    rec["looks_right"] = looks = rustkit_looks(loads, rk_frame, d / "diff.png", oracle_png, ok_tags, noise_pct, env)

    # The app-budget arm: the same site again at the app's script budget, scored against the same
    # Chrome reference, beside the primary score (which stays the 5 s capture's).
    if app_budget and ran_over_budget(rk):
        ad = d / "app-budget"
        ad.mkdir(parents=True, exist_ok=True)
        a_frame, a_dl = ad / "rustkit.ppm", ad / "rustkit-display-list.json"
        a_started = time.time()
        a_rk, a_err, a_code = run_json(
            [str(capture_bin), "--url", url, "--width", str(width), "--height", str(height),
             "--timeout-ms", str(LOAD_TIMEOUT_MS), "--dump-frame", str(a_frame),
             "--dump-display-list", str(a_dl), "--dump-scripts", str(ad / "rustkit-scripts.json"),
             "--follow-script-navigation", str(FOLLOW_SCRIPT_NAV),
             # The app's budget AND its stop: the app stops a script still running at the budget.
             "--script-budget-ms", str(app_budget), "--interrupt-scripts"],
            timeout=LOAD_TIMEOUT_MS // 1000 + 15,
        )
        arm = {"budget_ms": app_budget}
        arm["rustkit"] = a_rk if a_rk is not None else {"status": "crash", "error": a_err, "exit_code": a_code}
        arm["rustkit"]["wall_ms"] = int((time.time() - a_started) * 1000)
        a_loads, a_why, a_frac = rustkit_loads(a_rk, a_err, a_frame, chrome_frac)
        if a_frac is not None:
            arm["rustkit"]["non_background_fraction"] = round(a_frac, 4)
        arm["loads"] = {"pass": a_loads, "why": a_why}
        arm["readable"] = rustkit_readable(a_loads, a_dl, cw, chrome, width, height)
        arm["looks_right"] = rustkit_looks(a_loads, a_frame, ad / "diff.png", oracle_png, ok_tags, noise_pct, env)
        arm["points"] = int(a_loads) + int(arm["readable"]["pass"]) + int(arm["looks_right"]["pass"])
        # Its own cut: the arm runs at the app's budget, the likeliest capture to reach the memory cap.
        mark_cut(arm)
        rec["app_budget"] = arm

    rec["points"] = int(loads) + int(readable["pass"]) + int(looks["pass"])
    (outdir / f"{sid}.json").write_text(json.dumps(rec, indent=2), encoding="utf-8")
    return rec


def fmt_row(r):
    def mark(c):
        if c.get("unstable"):
            return "unst"
        if c.get("unscored"):
            return "n/a"
        return "PASS" if c["pass"] else "fail"

    rd = r["readable"]
    lk = r["looks_right"]
    ratio = "%5.1f%%" % (rd["ratio"] * 100) if "ratio" in rd else "   -  "
    diff = "%5.1f%%" % lk["diff"] if lk.get("diff") is not None else "   -  "
    noise = "%5.1f%%" % lk["chrome_self_diff"] if lk.get("chrome_self_diff") is not None else "   -  "
    why = r["loads"]["why"] or ""
    arm = "  app-budget %d/3" % r["app_budget"]["points"] if "app_budget" in r else ""
    return "%-10s %-4s %-4s %s %-4s %s (cc %s)  %d/3%s  %s" % (
        r["id"], mark(r["loads"]), mark(rd), ratio, mark(lk), diff, noise, r["points"], arm, why[:60])


def capture_cut(rk):
    """Why parity-capture ended the capture early, or None: `"memory"` when it passed its memory cap
    (`--max-rss-mb`, REPLAY-INTERRUPT-DEFAULT), with `"status": "cut"`."""
    if isinstance(rk, dict) and rk.get("status") == "cut":
        return rk.get("cut") or "unknown"
    return None


def mark_cut(rec):
    """Set `rec["cut"]` (a site record or its app-budget arm) when its RustKit capture was cut."""
    why = capture_cut(rec.get("rustkit"))
    if why:
        rec["cut"] = why


def capture_cuts(rows):
    """{site: why} for the sites whose RustKit capture was cut (`capture_cut`). Not comparable and not
    scorable: named in the summary, left out of the scorable totals, never a loss in RS-PAIR."""
    return {r["id"]: why for r in rows for why in [capture_cut(r.get("rustkit"))] if why}


def settle_cut_short(rows):
    """Sites whose RustKit capture stopped its settle at the real-time budget (parity-capture's
    `settle_stats.cut_short`): how far the page's virtual time got depends on the machine's speed, so
    these captures are not comparable run to run. Named in the summary; scores are unchanged."""
    return [r["id"] for r in rows
            if ((r.get("rustkit") or {}).get("settle_stats") or {}).get("cut_short")]


def summarize(rows, ts, width, height, all_ids, oracle=None):
    caps = [c for r in rows for c in r["chrome"] if "oracle_headless" in c]
    headless = (all(c["oracle_headless"] for c in caps) if caps
                else not (oracle and oracle.headed_any))
    summary = {
        "ts": ts,
        "chrome": PINNED_CHROME_VERSION,
        "capture_method": dict(CAPTURE_METHOD),
        "oracle_headless": headless,
        "oracle_reason": oracle.reason if oracle else "headless (default)",
        "viewport": [width, height],
        "sites": len(rows),
        "points": sum(r["points"] for r in rows),
        "max_points": 3 * len(rows),
        "loads": sum(bool(r["loads"]["pass"]) for r in rows),
        "readable": sum(bool(r["readable"]["pass"]) for r in rows),
        "looks_right": sum(bool(r["looks_right"]["pass"]) for r in rows),
        "looks_right_unstable": [r["id"] for r in rows if r["looks_right"].get("unstable")],
        "readable_unscored": [r["id"] for r in rows if r["readable"].get("unscored")],
        "oracle_failed": [r["id"] for r in rows if r["oracle_capture"] is None],
        # Both Chrome captures landed on an error page (a subset of oracle_failed).
        "oracle_blocked": {r["id"]: " / ".join(dict.fromkeys(c["oracle_blocked"] for c in r["chrome"]))
                           for r in rows
                           if r["oracle_capture"] is None and r["chrome"]
                           and all(c.get("oracle_blocked") for c in r["chrome"])},
        "blocked": {r["id"]: "%s/%s" % (r["access"]["vendor"], r["access"]["status"])
                    for r in rows if r["access"]["blocked"]},
        "per_site": {r["id"]: r["points"] for r in rows},
        "settle_cut_short": settle_cut_short(rows),
        "capture_cut": capture_cuts(rows),
        # The app-budget arm's points per site captured again (RS-PAIR-APP-BUDGET-ARM); not in the totals.
        "app_budget": {r["id"]: r["app_budget"]["points"] for r in rows if "app_budget" in r},
    }
    # n/scorable (A2): points on the sites the board can score at all, i.e.
    # neither RustKit's access probe nor Chrome's oracle was blocked.
    # Reported alongside /60, never instead of it.
    scorable = [r for r in rows if not r["access"]["blocked"]
                and r["id"] not in summary["oracle_blocked"]
                and r["id"] not in summary["capture_cut"]]
    summary["scorable_sites"] = len(scorable)
    summary["scorable_points"] = sum(r["points"] for r in scorable)
    summary["scorable_max"] = 3 * len(scorable)
    summary["full_run"] = {r["id"] for r in rows} == set(all_ids)
    return summary


def install_exit_signals(handler, sigmod=signal):
    """SIGTERM and SIGHUP -> handler, for the signals this platform has (Windows has no SIGHUP)."""
    for name in ("SIGTERM", "SIGHUP"):
        sig = getattr(sigmod, name, None)
        if sig is not None:
            sigmod.signal(sig, handler)


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--site", action="append", help="only these site ids")
    ap.add_argument("--sites-file", help="sites JSON manifest (default websuite/realsite-top20.json)")
    ap.add_argument("--holdout", action="store_true", help="score holdout suite (websuite/realsite-holdout20.json)")
    ap.add_argument("--v2", action="store_true", help="run Scorer v2 diagnostics beside V1 board upon completion")
    ap.add_argument("--capture-bin", default=str(REPO / "target" / "release" / ("parity-capture.exe" if os.name == "nt" else "parity-capture")))
    ap.add_argument("--out", help="run directory (default trench/realsite/runs/<ts>)")
    ap.add_argument("--oracle-headed", action="store_true",
                    help="run the Chrome oracle headed, off-screen (A1; also REALSITE_ORACLE_HEADED=1). "
                         "Needs HID idle >= %d s (else headless, reason logged) and holds "
                         "~/.claude/realwindow.lock for the run" % HEADED_MIN_IDLE_S)
    ap.add_argument("--oracle-headless", action="store_true",
                    help="force the headless oracle (the default; kept for compatibility, wins over "
                         "--oracle-headed / REALSITE_ORACLE_HEADED)")
    ap.add_argument("--oracle-lock-wait", type=int, default=REALWINDOW_LOCK_WAIT_S,
                    help="seconds to wait for a busy real-window lock before ORACLE BLOCKED "
                         "(default %(default)s)")
    ap.add_argument("--app-budget-arm", action="store_true",
                    help="capture a site whose scripts ran over the 5 s budget again at the app's script "
                         "budget (LIVE_SCRIPT_BUDGET_MS) and stop (--interrupt-scripts), scored beside the "
                         "primary score (RS-PAIR)")
    args = ap.parse_args()
    want_headed = ((args.oracle_headed or os.environ.get("REALSITE_ORACLE_HEADED") == "1")
                   and not (args.oracle_headless or os.environ.get("REALSITE_ORACLE_HEADLESS") == "1"))

    manifest_path = Path(args.sites_file) if args.sites_file else (HOLDOUT_SITES_FILE if args.holdout else DEFAULT_SITES_FILE)
    cfg = json.loads(manifest_path.read_text(encoding="utf-8"))
    width, height = cfg["viewport"]["width"], cfg["viewport"]["height"]
    sites = cfg["sites"]
    if args.site:
        sites = [s for s in sites if s["id"] in set(args.site)]
        if not sites:
            sys.exit("no such site ids: %s" % args.site)

    env = dict(os.environ)
    chrome_path = env.get("PARITY_CHROME_PATH") or str(DEFAULT_CHROME)
    problems = []
    app_budget = None
    if args.app_budget_arm:
        try:
            app_budget = app_budget_ms()
        except (OSError, RuntimeError) as e:
            problems.append("app-budget arm: %s" % e)
    if not Path(chrome_path).exists():
        problems.append("pinned Chrome not found: %s" % chrome_path)
    if not Path(args.capture_bin).exists():
        problems.append("parity-capture not built: %s" % args.capture_bin)
    else:
        missing = capture_flags_missing(args.capture_bin, capture_flags(realsite_har.archive_enabled(),
                                                                          app_budget=args.app_budget_arm))
        if missing:
            problems.append("parity-capture at %s does not accept %s (older than this board? build it "
                            "from this tree)" % (args.capture_bin, ", ".join(missing)))
    if not shutil.which("node"):
        problems.append("node not on PATH")
    if problems:
        sys.exit("INSTRUMENT BROKEN: " + "; ".join(problems))
    env["PARITY_CHROME_PATH"] = chrome_path

    ts = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    outdir = Path(args.out) if args.out else REPO / "trench" / "realsite" / "runs" / ts
    outdir.mkdir(parents=True, exist_ok=True)

    def _signal_exit(signum, _frame):
        raise SystemExit(128 + signum)  # unwinds through OracleSession: lock released

    install_exit_signals(_signal_exit)

    rows = []
    try:
        with OracleSession(want_headed, lock_wait_s=args.oracle_lock_wait) as oracle:
            for s in sites:
                oracle.recheck(s["id"])
                r = score_site(s, Path(args.capture_bin), outdir, width, height, oracle.apply(env),
                               app_budget=app_budget)
                print(fmt_row(r), flush=True)
                rows.append(r)
    except OracleLockBusy as e:
        sys.exit(str(e))

    versions = {c.get("browser_version") for r in rows for c in r["chrome"] if c.get("browser_version")}
    if versions and versions != {PINNED_CHROME_VERSION}:
        sys.exit("INSTRUMENT BROKEN: oracle ran Chrome %s, pinned is %s" % (
            sorted(versions), PINNED_CHROME_VERSION))

    summary = summarize(rows, ts, width, height, [s["id"] for s in sites], oracle=oracle)
    (outdir / "summary.json").write_text(json.dumps(summary, indent=2), encoding="utf-8")
    print("-" * 78)
    print("POINTS %d/%d   loads %d  readable %d  looks-right %d   unstable: %s   oracle failed: %s" % (
        summary["points"], summary["max_points"], summary["loads"], summary["readable"],
        summary["looks_right"], ", ".join(summary["looks_right_unstable"]) or "none",
        ", ".join(summary["oracle_failed"]) or "none"))
    print("BLOCKED %s" % (", ".join("%s (%s)" % kv for kv in summary["blocked"].items()) or "none"))
    if summary["app_budget"]:
        print("APP BUDGET (%d ms) %s" % (app_budget, ", ".join(
            "%s %d/3" % kv for kv in summary["app_budget"].items())))
    print("SETTLE CUT SHORT %s" % (", ".join(summary["settle_cut_short"]) or "none")
          + ("   (timing-bound: not comparable run to run)" if summary["settle_cut_short"] else ""))
    print("CAPTURE CUT %s" % (", ".join("%s (%s)" % kv for kv in summary["capture_cut"].items()) or "none")
          + ("   (not comparable, not scorable; 0/3 in the headline total)" if summary["capture_cut"] else ""))
    print("ORACLE BLOCKED %s" % (
        ", ".join("%s (%s)" % kv for kv in summary["oracle_blocked"].items()) or "none"))
    print("SCORABLE %d/%d on %d sites (%s)   oracle: %s" % (
        summary["scorable_points"], summary["scorable_max"], summary["scorable_sites"],
        "full run" if summary["full_run"] else "partial run", summary["oracle_reason"]))
    print("run: %s" % outdir.relative_to(REPO) if outdir.is_relative_to(REPO) else outdir)

    if args.v2:
        try:
            import scorer_v2
            summary_v2 = scorer_v2.score_run_v2(outdir)
            print()
            print(scorer_v2.format_table(summary_v2))
        except Exception as e:
            print(f"Warning: Scorer v2 diagnostics failed: {e}", file=sys.stderr)


if __name__ == "__main__":
    main()
