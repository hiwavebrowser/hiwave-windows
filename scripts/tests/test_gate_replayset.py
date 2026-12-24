"""REPLAY-FIRST v2 (scripts/gate/replayset.py and stages.stage_ab's replay pass): one fixed recording set that
both A/B arms replay. No browser, no network: a fake capture stands in for parity-capture.

Run by the script guards (`python3 scripts/tests/test_gate_replayset.py` and `pytest scripts/tests`: CI and the
gate's scripts stage).
"""
import datetime as dt
import gzip
import json
import os
import stat
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts" / "gate"))
sys.path.insert(0, str(ROOT / "scripts"))
sys.path.insert(0, str(ROOT / "tools" / "replay"))
import config  # noqa: E402
import parse  # noqa: E402
import replayset  # noqa: E402
import stages  # noqa: E402

NOW = dt.datetime(2026, 12, 16, 12, 0)
NONE = [set(), set(), set(), set()]   # the four captures' missed URLs (A0, B1, A2, B3)

# The fake models parity-capture's env-dependent behaviour: image bodies only with REALSITE_HAR_KEEP_IMAGES=1
# in its own environment (#1934's R2 lesson: a fake that ignores it proves nothing).
FAKE_CAPTURE = """#!/usr/bin/env python3
import json, os, sys
a = sys.argv[1:]
out = a[a.index("--dump-har") + 1]
img = {"request": {"method": "GET", "url": "https://example.test/a.png", "headers": [{"name": "Cookie", "value": "s=1"}]},
       "response": {"status": 200, "headers": [], "content": {"mimeType": "image/png", "size": 3, "text": "iVBO", "encoding": "base64"}}}
if os.environ.get("REALSITE_HAR_KEEP_IMAGES") != "1":
    img["response"]["content"] = {"mimeType": "image/png", "size": 3}
doc = {"request": {"method": "GET", "url": "https://example.test/", "headers": []},
       "response": {"status": 200, "headers": [], "content": {"mimeType": "text/html", "size": 20, "text": "<html><p>hi</p></html>"}}}
json.dump({"log": {"version": "1.2", "creator": {"name": "fake"}, "entries": [doc, img]}}, open(out, "w"))
"""


def shot(fill: int, w=10, h=10, changed=0):
    """A frame of w x h pixels, `changed` of them a different colour."""
    px = bytearray([fill] * (w * h * 3))
    for i in range(changed):
        px[i * 3] = (fill + 100) % 256
    return stages.RawPixels(w, h, bytes(px))


def row_of(shots):
    rows = parse.ab_rows(stages.ab_line("site", shots, [None] * 4))
    return rows[0] if rows else None


class RequestPaths(unittest.TestCase):
    def test_a_change_to_what_we_request_is_named(self):
        got = replayset.requests_changed(["crates/rustkit-http/src/lib.rs", "crates/rustkit-layout/src/lib.rs",
                                          "crates/rustkit-common/src/identity.rs", "crates/hiwave-shield/src/x.rs",
                                          "crates/rustkit-netx/src/lib.rs", "docs/GATES.md"])
        self.assertEqual(got, ["crates/hiwave-shield/src/x.rs", "crates/rustkit-common/src/identity.rs",
                               "crates/rustkit-http/src/lib.rs"])

    def test_a_layout_change_is_not(self):
        self.assertEqual(replayset.requests_changed(["crates/rustkit-layout/src/flex.rs"]), [])

    def test_fetch_xhr_service_workers_and_workers_are_request_paths(self):
        got = replayset.requests_changed(["crates/rustkit-engine/src/engine_resources.rs",
                                          "crates/rustkit-engine/src/script_net.rs",
                                          "crates/rustkit-sw/src/lib.rs",
                                          "crates/rustkit-worker/src/fetch.rs"])
        self.assertEqual(len(got), 4, got)



class TheSet(unittest.TestCase):
    def setUp(self):
        self.td = tempfile.TemporaryDirectory()
        self.root = Path(self.td.name)

    def tearDown(self):
        self.td.cleanup()

    def make(self, stamp, sites=("a",), manifest=True):
        d = replayset.root(self.root) / stamp
        man = {"created": stamp, "sites": {}}
        for s in sites:
            (d / s).mkdir(parents=True)
            har = d / s / "rustkit.har.gz"
            with gzip.open(har, "wt") as f:
                f.write(json.dumps({"log": {"entries": []}, "site": s}))
            man["sites"][s] = {"sha256": replayset.sha256(har)}
        if manifest:
            (d / "manifest.json").write_text(json.dumps(man), encoding="utf-8")
        return d

    def test_no_set_is_said(self):
        self.assertEqual(replayset.latest(self.root, NOW), (None, "no replay set"))

    def test_the_newest_complete_set_is_used(self):
        self.make("2026-12-15-0200")
        newest = self.make("2026-12-16-0200")
        self.make("2026-12-16-0900", manifest=False)   # still recording: never used
        d, man = replayset.latest(self.root, NOW)
        self.assertEqual(d, newest)

    def test_a_stale_set_is_not_used(self):
        self.make("2026-12-14-2300")
        d, why = replayset.latest(self.root, NOW)
        self.assertIsNone(d)
        self.assertIn("37 h old", why)

    def test_a_har_that_no_longer_matches_its_manifest_is_not_replayed(self):
        d = self.make("2026-12-16-0200", sites=("a", "b"))
        _, man = replayset.latest(self.root, NOW)
        self.assertIsNotNone(replayset.site_har(d, man, "a")[0])
        with gzip.open(d / "b" / "rustkit.har.gz", "wt") as f:
            f.write("changed")
        har, why = replayset.site_har(d, man, "b")
        self.assertIsNone(har)
        self.assertIn("does not match", why)
        self.assertIn("not in replay set", replayset.site_har(d, man, "zz")[1])

    def test_a_recording_keeps_image_bodies_and_drops_secrets(self):
        cap = self.root / "fake-capture"
        cap.write_text(FAKE_CAPTURE, encoding="utf-8")
        cap.chmod(cap.stat().st_mode | stat.S_IEXEC)
        env = dict(os.environ)
        os.environ.pop("REALSITE_HAR_KEEP_IMAGES", None)
        try:
            d = replayset.record(self.root, cap, [{"id": "a", "url": "https://example.test/"}], ROOT / "scripts", NOW)
        finally:
            os.environ.clear()
            os.environ.update(env)
        man = json.loads((d / "manifest.json").read_text(encoding="utf-8"))
        self.assertEqual(man["sites"]["a"]["image_bodies"], 1, man)
        with gzip.open(d / "a" / "rustkit.har.gz", "rt") as f:
            text = f.read()
        self.assertNotIn("s=1", text)
        self.assertEqual(replayset.latest(self.root, NOW)[0], d)


class Verdict(unittest.TestCase):
    """The lead's rule: identical within each arm but apart between them is a mover; an arm that varies with
    itself on the same bytes is engine nondeterminism, a finding and never a pass."""

    def test_each_arm_stable_and_the_arms_apart_is_a_mover(self):
        kind, _ = replayset.verdict("s", row_of([shot(10), shot(200), shot(10), shot(200)]), NONE, False)
        self.assertEqual(kind, "mover")

    def test_an_arm_that_varies_with_itself_is_engine_nondeterminism(self):
        for shots in ([shot(10), shot(10), shot(10, changed=20), shot(10)],      # develop varies
                      [shot(10), shot(200), shot(10), shot(200, changed=20)]):   # candidate varies, arms apart
            kind, note = replayset.verdict("s", row_of(shots), NONE, False)
            self.assertEqual(kind, "nondeterminism", note)
            self.assertIn("not a pass", note)

    def test_all_four_the_same_is_same(self):
        self.assertEqual(replayset.verdict("s", row_of([shot(10)] * 4), NONE, False)[0], "same")

    def test_a_candidate_that_asks_for_new_urls_in_both_runs_is_judged_live(self):
        """#1959 R2: missed-URL sets, not counts. New = missed in both candidate runs and in neither of develop's."""
        a = {"MISS GET https://x.test/a"}
        new = {"MISS GET https://x.test/new"}
        kind, note = replayset.verdict("s", row_of([shot(10)] * 4), [a, a | new, a, new], False)
        self.assertEqual(kind, "requests")
        self.assertIn("1 URL(s)", note)
        self.assertIn("judged live", note)

    def test_a_different_url_with_the_same_count_is_still_a_request_change(self):
        kind, _ = replayset.verdict("s", row_of([shot(10)] * 4),
                                    [{"MISS GET u1"}, {"MISS GET u2"}, {"MISS GET u1"}, {"MISS GET u2"}], False)
        self.assertEqual(kind, "requests")

    def test_one_runs_random_url_or_one_develop_also_missed_is_not(self):
        r = {"MISS GET https://x.test/?r=1"}
        self.assertEqual(replayset.verdict("s", row_of([shot(10)] * 4), [set(), r, set(), set()], False)[0], "same")
        self.assertEqual(replayset.verdict("s", row_of([shot(10)] * 4), [set(), r, r, r], False)[0], "same")

    def test_a_cut_or_failed_capture_is_not_comparable_and_judged_live(self):
        self.assertEqual(replayset.verdict("s", None, NONE, True)[0], "not-comparable")
        self.assertIn("judged live", replayset.verdict("s", None, NONE, True)[1])
        self.assertEqual(replayset.verdict("s", row_of([shot(10), None, shot(10), shot(10)]), NONE, False)[0],
                         "not-comparable")


class Judging(unittest.TestCase):
    V = {"m": ("mover", "MOVER on replay"), "n": ("nondeterminism", "ENGINE NONDETERMINISM"), "s": ("same", "same")}

    def test_a_judged_replay_mover_is_red_unless_movers_are_allowed(self):
        lines = stages.replay_judge_lines(self.V, {}, [], judged=True, movers_allowed=False)
        self.assertTrue(any(l.startswith("RED A/B replay m") for l in lines), lines)
        lines = stages.replay_judge_lines(self.V, {}, [], judged=True, movers_allowed=True)
        self.assertFalse(any(l.startswith("RED") for l in lines), lines)

    def test_report_only_never_reds(self):
        lines = stages.replay_judge_lines(self.V, {}, [], judged=False, movers_allowed=False)
        self.assertFalse(any(l.startswith("RED") for l in lines), lines)
        self.assertTrue(all("(report-only)" in l for l in lines if " m:" in l), lines)

    def test_nondeterminism_is_always_for_the_judge(self):
        for judged in (True, False):
            lines = stages.replay_judge_lines(self.V, {}, [], judged=judged, movers_allowed=True)
            self.assertTrue(any(l.startswith("NOTE-JUDGE A/B replay n:") for l in lines), lines)

    def test_sites_left_to_the_live_ab(self):
        sites = [{"id": x} for x in ("a", "b", "c", "d")]
        verdicts = {"a": ("same", ""), "b": ("requests", ""), "c": ("not-comparable", "")}
        # #1959 R2: not comparable on replay goes to the live A/B too, never a plain NOTE.
        self.assertEqual([s["id"] for s in stages.live_sites(sites, verdicts, {"d": "no replay set"}, [])], ["b", "c", "d"])
        self.assertEqual(len(stages.live_sites(sites, verdicts, {}, ["crates/rustkit-http/src/lib.rs"])), 4)
        lines = stages.replay_judge_lines({}, {"d": "no replay set"}, ["crates/rustkit-http/src/lib.rs"], False, False)
        self.assertIn("every site is judged on today's live A/B", lines[0])
        self.assertTrue(any("A/B d: no replay (no replay set): judged live" in l for l in lines), lines)


class Config(unittest.TestCase):
    def test_ab_input_defaults_to_live_and_is_checked(self):
        self.assertEqual(config.Batch.__dataclass_fields__["ab_input"].default, "live")
        self.assertEqual(config.AB_INPUTS, ("live", "both", "replay"))




class RequestProfile(unittest.TestCase):
    """#1959 R2 (6369870684): measure what each arm requests, not guess from the diff. Every request reaches the
    replay server; it logs method + URL + the compared headers, and a reproducing difference sends the site live.
    These drive the real tools/replay/server.py with the requests each arm's engine would send."""

    PAGE = "https://example.test/"
    IMG = "https://example.test/app.js"

    def arm_log(self, requests):
        """Serve the synthetic HAR, send `requests` [(url, headers)] as HiWave does, return the request log."""
        import threading
        import urllib.error
        import urllib.request
        from urllib.parse import urlparse
        import server as replay_server
        d = Path(tempfile.mkdtemp())
        srv = replay_server.serve(ROOT / "tools/replay/fixtures/synthetic.har", time_scale=0, tls=False,
                                  request_log=d / "requests.jsonl")
        threading.Thread(target=srv.serve_forever, daemon=True).start()
        try:
            for url, headers in requests:
                u = urlparse(url)
                req = urllib.request.Request("http://127.0.0.1:%d%s" % (srv.server_address[1], u.path or "/"),
                                             headers={"X-Original-Url": url, "Host": u.netloc, **headers})
                try:
                    urllib.request.urlopen(req, timeout=5).read()
                except urllib.error.HTTPError:
                    pass
        finally:
            srv.shutdown()
            srv.server_close()
        return d / "requests.jsonl"

    def abab(self, develop, candidate):
        logs = [self.arm_log(develop), self.arm_log(candidate), self.arm_log(develop), self.arm_log(candidate)]
        return [replayset.request_profile(p) for p in logs]

    def develop(self):
        return [(self.PAGE, {"Accept": "text/html", "Sec-Fetch-Dest": "document"}),
                (self.IMG, {"Accept": "image/avif,image/webp,*/*", "Sec-Fetch-Dest": "image"})]

    def test_a_candidate_changing_accept_through_a_const_is_judged_live(self):
        """IMAGE_ACCEPT is a const in rustkit-engine/src/lib.rs: no diff line sets a header, the request does."""
        cand = [self.develop()[0], (self.IMG, {"Accept": "image/png,*/*", "Sec-Fetch-Dest": "image"})]
        kind, note = replayset.verdict("s", row_of([shot(10)] * 4), NONE, False, self.abab(self.develop(), cand))
        self.assertEqual(kind, "requests")
        self.assertIn("accept", note)
        self.assertIn("judged live", note)

    def test_a_candidate_changing_a_header_through_a_builder_is_judged_live(self):
        """`.destination()` on a request builder changes Sec-Fetch-Dest without touching a header line."""
        cand = [self.develop()[0], (self.IMG, {"Accept": "image/avif,image/webp,*/*", "Sec-Fetch-Dest": "empty"})]
        kind, note = replayset.verdict("s", row_of([shot(10)] * 4), NONE, False, self.abab(self.develop(), cand))
        self.assertEqual(kind, "requests")
        self.assertIn("sec-fetch-dest", note)

    def test_a_cache_busted_rsc_request_whose_router_state_differs_between_arms_is_judged_live(self):
        """R2 6370564036: _rsc differs every run, so a raw-URL key never holds the request twice and its headers
        dropped out. The main key is the normalised URL (which blanks _rsc), so the header change still shows."""
        import itertools
        n = itertools.count()
        def arm(tree):
            return [(self.PAGE, {"Accept": "text/html"}),
                    ("https://example.test/app.js?_rsc=%d" % next(n), {"RSC": "1", "Next-Router-State-Tree": tree})]
        logs = [self.arm_log(arm("A")), self.arm_log(arm("B")), self.arm_log(arm("A")), self.arm_log(arm("B"))]
        kind, note = replayset.verdict("s", row_of([shot(10)] * 4), NONE, False,
                                       [replayset.request_profile(p) for p in logs])
        self.assertEqual(kind, "requests")
        self.assertIn("next-router-state-tree", note)
        same = [self.arm_log(arm("A")) for _ in range(4)]
        self.assertEqual(replayset.verdict("s", row_of([shot(10)] * 4), NONE, False,
                                           [replayset.request_profile(p) for p in same])[0], "same")

    def test_a_candidate_that_stops_requesting_a_url_is_judged_live(self):
        kind, _ = replayset.verdict("s", row_of([shot(10)] * 4), NONE, False,
                                    self.abab(self.develop(), self.develop()[:1]))
        self.assertEqual(kind, "requests")

    def test_the_same_requests_and_volatile_headers_are_not(self):
        """A cookie is never logged; another header is compared by name only, so a different value is the same."""
        dev = [(u, {**h, "If-None-Match": "aa"}) for u, h in self.develop()]
        cand = [(u, {**h, "Cookie": "x=2", "If-None-Match": "zz"}) for u, h in self.develop()]
        kind, _ = replayset.verdict("s", row_of([shot(10)] * 4), NONE, False, self.abab(dev, cand))
        self.assertEqual(kind, "same")

    def test_one_candidate_runs_extra_request_is_not(self):
        p = self.abab(self.develop(), self.develop())
        p[1] = p[1] | {("GET", "https://example.test/?r=1", ())}
        self.assertEqual(replayset.verdict("s", row_of([shot(10)] * 4), NONE, False, p)[0], "same")


class RawUrl(unittest.TestCase):
    def test_a_candidate_that_changes_only_the_query_encoding_is_judged_live(self):
        """R2 6370564036: a second set, method + raw URL, through the both-runs rule ("raw URL changed"):
        normalising hid %20 vs + and the order of a repeated key."""
        d = Path(tempfile.mkdtemp())
        def log(name, raw):
            (d / name).write_text(json.dumps({"method": "GET", "url": "https://x.test/s?q=a+b", "raw_url": raw,
                                              "headers": {}}) + "\n", encoding="utf-8")
            return replayset.request_profile(d / name)
        a = log("a", "https://x.test/s?q=a%20b")
        b = log("b", "https://x.test/s?q=a+b")
        kind, note = replayset.verdict("s", row_of([shot(10)] * 4), NONE, False, [a, b, a, b])
        self.assertEqual(kind, "requests")
        self.assertIn("raw URL changed", note)
        self.assertEqual(replayset.verdict("s", row_of([shot(10)] * 4), NONE, False, [a, a, a, a])[0], "same")


class RequestLogMissing(unittest.TestCase):
    def test_a_capture_with_a_frame_but_no_request_log_is_judged_live(self):
        """#1959 R2 should-fix: no log means the requests were not measured; never read that as "same"."""
        p = [set(), None, set(), set()]
        kind, note = replayset.verdict("s", row_of([shot(10)] * 4), NONE, False, p, [True] * 4)
        self.assertEqual(kind, "not-comparable")
        self.assertIn("request log", note)
        self.assertIn("judged live", note)

    def test_the_header_names_and_body_hash_are_part_of_the_profile(self):
        d = Path(tempfile.mkdtemp())
        (d / "a.jsonl").write_text(json.dumps({"method": "POST", "url": "u", "headers": {}, "body_sha256": "1",
                                               "other_headers": ["x-a"]}) + "\n", encoding="utf-8")
        (d / "b.jsonl").write_text(json.dumps({"method": "POST", "url": "u", "headers": {}, "body_sha256": "2",
                                               "other_headers": ["x-a"]}) + "\n", encoding="utf-8")
        (d / "c.jsonl").write_text(json.dumps({"method": "POST", "url": "u", "headers": {}, "body_sha256": "1",
                                               "other_headers": ["x-b"]}) + "\n", encoding="utf-8")
        a, b, c = (replayset.request_profile(d / n) for n in ("a.jsonl", "b.jsonl", "c.jsonl"))
        self.assertNotEqual(a, b)
        self.assertNotEqual(a, c)
        kind, note = replayset.verdict("s", row_of([shot(10)] * 4), NONE, False, [a, b, a, b])
        self.assertEqual(kind, "requests")
        self.assertIn("body", note)


class ReplaySiteRequestLog(unittest.TestCase):
    def test_an_old_replay_server_without_a_request_log_is_not_given_the_flag(self):
        """A server copy from before the request log would refuse the flag and fail every capture; it is left
        off, and the missing log sends the site live (test above)."""
        import realsite_har
        d = Path(tempfile.mkdtemp())
        stub = ("import argparse\np = argparse.ArgumentParser()\np.add_argument('--miss-log')\n%s"
                "p.parse_args()\n")
        # Asked by --help, not by grepping the source: the old copy names the flag only in a comment.
        (d / "old.py").write_text(stub % "# no --request-log here\n", encoding="utf-8")
        (d / "new.py").write_text(stub % "p.add_argument('--request-log')\n", encoding="utf-8")
        self.assertFalse(realsite_har.server_logs_requests(d / "old.py"))
        self.assertTrue(realsite_har.server_logs_requests(d / "new.py"))


class MissCountBackstop(unittest.TestCase):
    def test_new_random_urls_in_every_candidate_run_are_judged_live_by_count(self):
        """#1959 R2 should-fix: a cache-busted URL is new in each run, so no set holds it twice; the count does."""
        misses = [{"MISS GET a"}, {"MISS GET a", "MISS GET r1", "MISS GET r2"}, {"MISS GET a"},
                  {"MISS GET a", "MISS GET r3", "MISS GET r4"}]
        kind, note = replayset.verdict("s", row_of([shot(10)] * 4), misses, False)
        self.assertEqual(kind, "requests")
        self.assertIn("3/3", note)

if __name__ == "__main__":
    unittest.main()
