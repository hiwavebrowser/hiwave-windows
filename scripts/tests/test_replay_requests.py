"""scripts/gate/replay_requests.py: request diffs between replay arms are judged against base-vs-base variance.

Runs in the batch gate's scripts stage (scripts/tests/test_*.py).
"""
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts" / "gate"))
import replay_requests as rr  # noqa: E402

HAR = {"log": {"entries": [
    {"request": {"method": "POST", "url": "https://k.example.test/collect"}, "response": {"status": 200, "content": {"text": ""}}},
    {"request": {"method": "POST", "url": "https://k.example.test/collect"}, "response": {"status": 204, "content": {"text": ""}}},
    {"request": {"method": "GET", "url": "https://example.test/"}, "response": {"status": 200, "content": {"text": "x"}}},
    {"request": {"method": "GET", "url": "https://example.test/a.js"}, "response": {"status": 200, "content": {"text": "y"}}},
    {"request": {"method": "GET", "url": "https://t.example.test/c.gif"}, "response": {"status": 302, "content": {"text": ""}}},
]}}


def req(url, method="GET", referer="https://example.test/", **extra):
    h = {"Referer": referer, "Sec-Fetch-Site": "same-origin", "Sec-Fetch-Mode": "no-cors", "Sec-Fetch-Dest": "script"}
    h.update({k.replace("_", "-"): v for k, v in extra.items()})
    return {"method": method, "url": url, "headers": {k: v for k, v in h.items() if v is not None}}


PAGE = [req("https://example.test/", referer=None), req("https://example.test/a.js")]


def beacon(ts):
    return req("https://log.example.test/beacon?ts=%d&id=%s" % (1797636507270 + ts, "a1b2c3d4e5f60718293a" + str(ts)), method="POST")


class Rows(unittest.TestCase):
    def test_status_comes_from_the_recording_and_unrecorded_requests_are_misses(self):
        rows = rr.rows_for_arm(PAGE + [req("https://t.example.test/c.gif"), beacon(1)], HAR)
        self.assertEqual([r[2] for r in rows], [200, 200, 302, "MISS"])

    def test_a_beacon_value_the_base_runs_varied_on_is_dropped(self):
        vol = rr.volatile_params([[beacon(1)], [beacon(2)]])
        a = rr.rows_for_arm([beacon(1)], HAR, vol)
        b = rr.rows_for_arm([beacon(3)], HAR, vol)
        self.assertEqual(a, b)
        self.assertEqual(a[0][1], "MISS-KEY https://log.example.test/beacon?id&ts")

    def test_stable_values_are_kept_exactly_so_different_targets_never_merge(self):
        # one value per parameter in the base runs: nothing is volatile, so a different value is a different request
        for base_q, head_q in (("op=delete&id=1234567", "op=delete&id=7654321"),
                               ("uuid=3f2b9c1e-7d4a-4e1b-9c2d-1a2b3c4d5e6f", "uuid=0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d"),
                               ("file=chapter10.html", "file=chapter11.html"),
                               ("sku=AB12CD34", "sku=ZZ99YY88"),
                               ("url=https://good.example.test/next", "url=https://evil.example.test/next"),
                               ("color=deadbeefcafe", "color=feedfacebead"),
                               ("at=12:30", "at=18:45")):
            base = [req("https://api.example.test/v1?" + base_q)]
            vol = rr.volatile_params([base, base])
            a = rr.rows_for_arm(base, HAR, vol)
            b = rr.rows_for_arm([req("https://api.example.test/v1?" + head_q)], HAR, vol)
            self.assertNotEqual(a[0][1], b[0][1], (base_q, head_q))
            ok, lines = rr.judge({"base1": a, "base2": a, "head1": b})
            self.assertFalse(ok, (base_q, lines))

    def beyond(self, base, head):
        vol = rr.volatile_params([base, base])
        arms = {"base1": rr.rows_for_arm(base, HAR, vol), "base2": rr.rows_for_arm(base, HAR, vol),
                "head1": rr.rows_for_arm(head, HAR, vol)}
        return rr.judge(arms)

    def test_several_stable_values_in_every_base_run_are_not_volatile(self):
        # both base runs fetch id=1 and id=2: the same values each run, so a head id=999 is a new request
        base = [req("https://api.example.test/item?id=1"), req("https://api.example.test/item?id=2")]
        ok, lines = self.beyond(base, [req("https://api.example.test/item?id=1"), req("https://api.example.test/item?id=999")])
        self.assertFalse(ok, lines)

    def test_a_delete_of_another_id_than_the_base_runs_deleted_is_beyond(self):
        base = [req("https://api.example.test/v1?op=delete&id=1", method="POST"),
                req("https://api.example.test/v1?op=delete&id=2", method="POST")]
        head = [req("https://api.example.test/v1?op=delete&id=1", method="POST"),
                req("https://api.example.test/v1?op=delete&id=3", method="POST")]
        ok, lines = self.beyond(base, head)
        self.assertFalse(ok, lines)

    def test_a_repeated_name_in_one_request_is_not_volatile(self):
        ok, lines = self.beyond([req("https://api.example.test/item?id=1&id=2")], [req("https://api.example.test/item?id=1&id=3")])
        self.assertFalse(ok, lines)

    def test_a_parameter_volatile_for_one_sub_request_stays_kept_for_another(self):
        """R2 6420158257 should-fix: one endpoint multiplexed on op=. id varies between base runs for op=list only,
        so a delete of another id must stay visible."""
        def log(list_id, delete_id):
            return [req("https://api.example.test/v1?op=list&id=%d" % list_id, method="POST"),
                    req("https://api.example.test/v1?op=delete&id=%d" % delete_id, method="POST")]
        bases = [log(5, 1), log(6, 1)]
        vol = rr.volatile_params(bases)
        arms = {"base1": rr.rows_for_arm(bases[0], HAR, vol), "base2": rr.rows_for_arm(bases[1], HAR, vol),
                "head1": rr.rows_for_arm(log(7, 2), HAR, vol)}
        ok, lines = rr.judge(arms)
        self.assertFalse(ok, lines)
        # the list call's id is still dropped: a head that only changes it is within
        arms["head1"] = rr.rows_for_arm(log(7, 1), HAR, vol)
        ok, lines = rr.judge(arms)
        self.assertTrue(ok, lines)

    def test_a_beacon_clock_stays_volatile_beside_its_stable_parameters(self):
        def b(ts, ev):
            return req("https://log.example.test/b?ev=%s&ts=%d" % (ev, ts), method="POST")
        vol = rr.volatile_params([[b(1, "load"), b(2, "click")], [b(3, "load"), b(4, "click")]])
        a = rr.rows_for_arm([b(9, "load")], HAR, vol)
        self.assertEqual(a[0][1], "MISS-KEY https://log.example.test/b?ev=load&ts")

    def test_base_runs_calling_different_ops_keep_op_and_the_delete_id(self):
        """R2 6421231009 should-fix 1 (probe P2): run 1 calls op=list&id=1 and op=delete&id=5, run 2 only op=list&id=2.
        op's value sets overlap ({list, delete} vs {list}), so op is not volatile; a head deleting id=9 is BEYOND."""
        u = "https://api.example.test/v1?op=%s&id=%d"
        bases = [[req(u % ("list", 1), method="POST"), req(u % ("delete", 5), method="POST")],
                 [req(u % ("list", 2), method="POST")]]
        vol = rr.volatile_params(bases)
        self.assertNotIn(("POST", "https://api.example.test/v1", "op"), vol)
        arms = {"base1": rr.rows_for_arm(bases[0], HAR, vol), "base2": rr.rows_for_arm(bases[1], HAR, vol),
                "head1": rr.rows_for_arm([req(u % ("list", 3), method="POST"), req(u % ("delete", 9), method="POST")], HAR, vol)}
        ok, lines = rr.judge(arms)
        self.assertFalse(ok, lines)

    def test_multiplexer_probes_from_review_6421945448(self):
        """R2 6421945448 probes (POST to one endpoint multiplexed on op=, with ids and clocks):
        P7: with three base runs, op sets {list, delete}, {list}, {delete} share values pairwise, so op stays kept
        (a key is unstable only when every pair of runs' sets is disjoint) and a changed delete id is BEYOND.
        P4-within: only the list id and the clocks moved; ts's context is built from the parameters kept for that
        request (repeated until nothing changes), so it is WITHIN, as at #2071."""
        u = "https://api.example.test/v1?"
        def r(q):
            return req(u + q, method="POST")
        def verdict(bases, head):
            vol = rr.volatile_params(bases)
            arms = {"base%d" % (i + 1): rr.rows_for_arm(b, HAR, vol) for i, b in enumerate(bases)}
            arms["head1"] = rr.rows_for_arm(head, HAR, vol)
            return "WITHIN" if rr.judge(arms)[0] else "BEYOND"
        two = [[r("op=list&id=1"), r("op=delete&id=5")], [r("op=list&id=2")]]
        same = [[r("op=list&id=1"), r("op=delete&id=5")], [r("op=list&id=2"), r("op=delete&id=5")]]
        clocks = [[r("op=list&id=1&ts=10"), r("op=delete&id=5&ts=11")], [r("op=list&id=2&ts=20"), r("op=delete&id=5&ts=21")]]
        three = [[r("op=list&id=1"), r("op=delete&id=5")], [r("op=list&id=2")], [r("op=delete&id=5")]]
        cases = [
            ("P2", two, [r("op=list&id=3"), r("op=delete&id=9")], "BEYOND"),
            ("P2-same-delete", two, [r("op=list&id=3"), r("op=delete&id=5")], "WITHIN"),
            ("P3", same, [r("op=list&id=3"), r("op=delete&id=9")], "BEYOND"),
            ("P3-only-list-moves", same, [r("op=list&id=3"), r("op=delete&id=5")], "WITHIN"),
            ("P4", clocks, [r("op=list&id=3&ts=30"), r("op=delete&id=9&ts=31")], "BEYOND"),
            ("P4-within", clocks, [r("op=list&id=3&ts=30"), r("op=delete&id=5&ts=31")], "WITHIN"),
            ("P7", three, [r("op=list&id=3"), r("op=delete&id=9")], "BEYOND"),
            ("P8-clock-3-runs", [[r("ev=a&ts=1")], [r("ev=a&ts=2")], [r("ev=a&ts=3")]], [r("ev=a&ts=4")], "WITHIN"),
        ]
        got = {name: verdict(b, h) for name, b, h, _ in cases}
        self.assertEqual(got, {name: want for name, _, _, want in cases})

    def test_with_one_base_run_nothing_is_volatile(self):
        self.assertEqual(len(rr.volatile_params([[beacon(1), beacon(2)]])), 0)

    def test_a_beacon_clock_that_differs_between_base_runs_with_several_fires_is_dropped(self):
        vol = rr.volatile_params([[beacon(1), beacon(2)], [beacon(3), beacon(4)]])
        self.assertIn(("POST", "https://log.example.test/beacon", "ts"), vol)

    def test_unrecorded_keys_take_the_servers_url_normalisation(self):
        a = rr.rows_for_arm([req("https://API.example.test:443/v1?op=list")], HAR)
        b = rr.rows_for_arm([req("https://api.example.test/v1?op=list")], HAR)
        self.assertEqual(a[0][1], b[0][1])

    def test_unrecorded_endpoints_that_differ_by_query_stay_apart(self):
        a = rr.rows_for_arm([req("https://api.example.test/v1?op=list")], HAR)
        b = rr.rows_for_arm([req("https://api.example.test/v1?op=delete&id=1")], HAR)
        self.assertNotEqual(a[0][1], b[0][1])

    def test_the_status_lookup_takes_the_raw_url(self):
        r = req("https://example.test/a.js")
        r["url"], r["raw_url"] = "https://example.test/normalised-away", "https://example.test/a.js"
        self.assertEqual(rr.rows_for_arm([r], HAR)[0][2], 200)

    def test_a_referer_change_makes_a_different_row(self):
        a = rr.rows_for_arm([req("https://example.test/a.js")], HAR)
        b = rr.rows_for_arm([req("https://example.test/a.js", referer="https://other.test/")], HAR)
        self.assertNotEqual(a, b)


class Judge(unittest.TestCase):
    def arms(self, **logs):
        vol = rr.volatile_params([v for k, v in logs.items() if k.startswith("base")])
        return {k: rr.rows_for_arm(v, HAR, vol) for k, v in logs.items()}

    def test_same_requests_in_another_order_pass(self):
        ok, lines = rr.judge(self.arms(base1=PAGE, base2=PAGE[::-1], head1=PAGE))
        self.assertTrue(ok, lines)

    def test_more_repeats_of_a_beacon_the_base_runs_also_vary_on_pass(self):
        ok, lines = rr.judge(self.arms(base1=PAGE + [beacon(1)] * 3, base2=PAGE + [beacon(2)], head1=PAGE + [beacon(3)] * 2))
        self.assertTrue(ok, lines)

    def test_a_request_no_base_run_made_is_beyond_base_variance(self):
        ok, lines = rr.judge(self.arms(base1=PAGE, base2=PAGE, head1=PAGE + [req("https://t.example.test/c.gif")]))
        self.assertFalse(ok)
        self.assertIn("BEYOND base variance", "\n".join(lines))

    def test_an_extra_repeat_served_the_recordings_next_entry_is_within(self):
        collect = req("https://k.example.test/collect", method="POST")
        ok, lines = rr.judge(self.arms(base1=PAGE + [collect], base2=PAGE + [collect], head1=PAGE + [collect, collect]))
        self.assertTrue(ok, lines)

    def test_a_different_status_on_the_same_repeat_is_beyond(self):
        arms = self.arms(base1=PAGE, base2=PAGE, head1=PAGE)
        arms["head1"] = [r[:2] + (404,) + r[3:] if r[1] == "https://example.test/a.js" else r for r in arms["head1"]]
        ok, lines = rr.judge(arms)
        self.assertFalse(ok, lines)

    def test_a_redirect_loop_is_beyond(self):
        hop = req("https://t.example.test/c.gif")
        ok, lines = rr.judge(self.arms(base1=PAGE + [hop], base2=PAGE + [hop], head1=PAGE + [hop] * 20))
        self.assertFalse(ok, lines)
        self.assertIn("repeated 20 times", "\n".join(lines))

    def test_fifty_fetches_of_a_script_the_base_fetched_once_is_beyond(self):
        ok, lines = rr.judge(self.arms(base1=PAGE, base2=PAGE, head1=PAGE + [req("https://example.test/a.js")] * 49))
        self.assertFalse(ok, lines)

    def test_a_changed_compared_header_is_beyond(self):
        for change in ({"Sec_Fetch_Mode": "cors"}, {"Sec_Fetch_Dest": "empty"}, {"Content_Type": "text/plain"},
                       {"Range": "bytes=0-1023"}):
            head = [PAGE[0], req("https://example.test/a.js", **change)]
            ok, lines = rr.judge(self.arms(base1=PAGE, base2=PAGE, head1=head))
            self.assertFalse(ok, (change, lines))

    def test_a_request_every_base_run_made_that_the_head_did_not_is_beyond(self):
        ok, lines = rr.judge(self.arms(base1=PAGE, base2=PAGE, head1=PAGE[:1]))
        self.assertFalse(ok)

    def test_base_runs_differing_from_each_other_never_fail_the_verdict(self):
        ok, lines = rr.judge(self.arms(base1=PAGE, base2=PAGE + [beacon(1)]))
        self.assertTrue(ok, lines)


class Cli(unittest.TestCase):
    def test_exit_status_and_verdict_line(self):
        import gzip
        with tempfile.TemporaryDirectory() as t:
            store, run = Path(t) / "store", Path(t) / "store" / "runs" / "batch9"
            (store / "har" / "site" / "batch9").mkdir(parents=True)
            with gzip.open(store / "har" / "site" / "batch9" / "rustkit.har.gz", "wt") as f:
                json.dump(HAR, f)
            for arm, log in (("base1", PAGE), ("base2", PAGE), ("head1", PAGE + [req("https://t.example.test/c.gif")])):
                d = run / "replay" / "site" / arm
                d.mkdir(parents=True)
                (d / "requests.jsonl").write_text("".join(json.dumps(r) + "\n" for r in log), encoding="utf-8")
            p = subprocess.run([sys.executable, str(ROOT / "scripts/gate/replay_requests.py"), "--store", str(store),
                                "--run-dir", str(run), "site"], capture_output=True, text=True, timeout=60, encoding="utf-8")
            self.assertEqual(p.returncode, 1, p.stdout + p.stderr)
            self.assertIn("REQUESTS BEYOND BASE VARIANCE", p.stdout)


if __name__ == "__main__":
    unittest.main()
