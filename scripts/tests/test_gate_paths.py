#!/usr/bin/env python3
"""scripts/gate/paths.toml + paths.py: a PR's changed paths decide which checks run (docs/GATES.md, Path-to-stage map).

Pure Python standard library only (script-guards CI lane).
Run: python3 scripts/tests/test_gate_paths.py
"""
import sys
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / "scripts" / "gate"))
import paths  # noqa: E402
import stages  # noqa: E402


def pkg(name, deps=(), tests=(), kinds=("lib",)):
    return {"id": name + " 0.1", "name": name, "dependencies": [{"name": d, "path": "/x/" + d} for d in deps],
            "targets": [{"name": name, "kind": list(kinds)}] + [{"name": t, "kind": ["test"]} for t in tests]}


META = {"workspace_members": ["%s 0.1" % n for n in ("rustkit-layout", "rustkit-engine", "hiwave-app", "parity-capture", "rustkit-viewhost")],
        "packages": [pkg("rustkit-layout", tests=("flex_it",)),
                     pkg("rustkit-engine", deps=("rustkit-layout",), tests=("macos_live_click", "smoke_it")),
                     pkg("parity-capture", deps=("rustkit-engine",), kinds=("bin",)),
                     pkg("hiwave-app", deps=("rustkit-engine",), kinds=("bin",)),
                     pkg("rustkit-viewhost", tests=("macos_key_events",))]}


def plan(*files, metadata=None):
    return paths.plan(list(files), REPO, metadata=metadata)


ENGINE_AREA = ("crates/rustkit-layout/src/flex.rs", "crates/rustkit-css/src/values.rs", "crates/rustkit-html/src/tokenizer.rs",
               "crates/rustkit-dom/src/node.rs", "crates/rustkit-engine/src/lib.rs", "crates/rustkit-engine/src/restyle.rs",
               "crates/rustkit-engine/src/selector_match.rs", "crates/rustkit-cssparser/src/lib.rs")


class PathMap(unittest.TestCase):
    def test_the_map_loads_and_names_only_known_stages(self):
        paths.load()

    def test_docs_and_scripts_are_ci_only(self):
        for f in ("docs/GATES.md", "crates/rustkit-layout/README.md", "scripts/gate/gate.py", ".github/workflows/parity.yml",
                  "third_party/boa_engine/patches/arrow-this.md"):
            p = plan(f)
            self.assertEqual((p["stages"], p["smoke"], p["suites"]), (["ci"], [], []), f)

    def test_engine_layout_html_dom_css_restyle_and_selector_sources_reach_board_campaign_and_wpt(self):
        for f in ENGINE_AREA:
            p = plan(f)
            self.assertTrue({"board", "campaign", "wpt"} <= set(p["tip_gate"]), f)
            self.assertNotIn("(no rule", str(p["why"][f]), f)

    def test_the_generic_crate_rule_is_only_a_fallback(self):
        self.assertEqual(paths.stages_of("crates/rustkit-layout/src/flex.rs", paths.load())[1],
                         ["rendering: engine, layout, style, dom, html, text, paint"])
        self.assertEqual(set(plan("crates/rustkit-a11y/src/lib.rs")["stages"]), set(paths.ALL))

    def test_the_app_rule_is_stages_rw_full_paths_itself(self):
        m = paths.load()
        app = next(r for r in m["rule"] if r.get("match_from"))
        self.assertEqual(app["_prefixes"], stages.RW_FULL_PATHS)
        for f in stages.RW_FULL_PATHS:
            f = f + "x.rs" if f.endswith("/") else f
            self.assertIn("realwindow", plan(f)["smoke"], f)

    def test_a_trench_only_pr_runs_only_the_trench_crates_suite(self):
        self.assertEqual(plan("trench/z/PLAN-z.md")["stages"], ["ci"])
        self.assertEqual(plan("trench/latency/data/run.json")["stages"], ["ci"])
        p = plan("trench/devtools/tools/css_census/src/main.rs", "trench/z/PLAN-z.md")
        self.assertEqual((p["stages"], p["touched"], p["workspace"]), (["ci", "suites"], ["css-census"], False))

    def test_fixtures_are_not_ci_only(self):
        p = plan("fixtures/anim_gate/fade.html")
        self.assertIn("suites", p["smoke"])
        self.assertTrue({"board", "campaign", "wpt"} <= set(p["tip_gate"]))

    def test_manifests_lockfile_and_unmapped_paths_take_every_stage_and_the_whole_workspace(self):
        for f in ("Cargo.lock", "Cargo.toml", "crates/rustkit-http/Cargo.toml", "some/new/place.txt", "rust-toolchain.toml"):
            p = plan(f, metadata=META)
            self.assertEqual(set(p["stages"]) - {"ci"}, set(paths.ALL), f)
            self.assertTrue(p["workspace"], f)
            self.assertEqual({s["crate"] for s in p["suites"]}, {q["name"] for q in META["packages"]}, f)

    def test_suites_run_the_touched_crate_and_its_workspace_reverse_dependencies(self):
        p = plan("crates/rustkit-layout/src/flex.rs", metadata=META)
        self.assertEqual([s["crate"] for s in p["suites"]], ["hiwave-app", "parity-capture", "rustkit-engine", "rustkit-layout"])

    def test_suites_take_no_test_name_filter_and_include_integration_tests(self):
        p = plan("crates/rustkit-engine/src/flex_gap.rs", metadata=META)
        eng = next(s for s in p["suites"] if s["crate"] == "rustkit-engine")
        self.assertEqual(eng["args"], "test -p rustkit-engine --features headless --lib --test smoke_it")
        self.assertEqual(eng["window_args"], "test -p rustkit-engine --features headless --test macos_live_click")
        app = next(s for s in p["suites"] if s["crate"] == "hiwave-app")
        self.assertEqual(app["args"], "test -p hiwave-app --features rustkit --bins")

    def test_the_js_engine_adds_test262_and_the_js_suites(self):
        self.assertEqual(plan("crates/rustkit-js/src/lib.rs")["tip_gate"], ["js_suites", "test262"])

    def test_the_vendored_js_engine_runs_its_users_suites(self):
        p = plan("third_party/boa_engine/src/builtins/promise/mod.rs")
        self.assertEqual(p["touched"], ["rustkit-bindings", "rustkit-js"])
        self.assertTrue({"test262", "js_suites", "board"} <= set(p["tip_gate"]))

    def test_http_adds_the_replay_pair(self):
        self.assertIn("rs_pair_replay", plan("crates/rustkit-http/src/client.rs")["tip_gate"])


class SmokeHelpers(unittest.TestCase):
    def setUp(self):
        import tempfile
        import smoke
        self.smoke = smoke
        self.tmp = Path(tempfile.mkdtemp(prefix="smoke_"))
        self.posts = []
        self.real_post = smoke.post
        smoke.post = lambda sha, state, desc, enabled: self.posts.append((state, desc))

    def tearDown(self):
        import shutil
        self.smoke.post = self.real_post
        shutil.rmtree(self.tmp, ignore_errors=True)

    def test_a_timed_run_holds_the_window_only_while_its_pid_lives(self):
        import os
        share = self.tmp
        self.assertFalse(self.smoke.timed_holds(share))
        (share / "gate.busy").write_text("periodic-mm since 06:00 pid %d" % os.getpid(), encoding="utf-8")
        self.assertTrue(self.smoke.timed_holds(share))
        self.assertFalse(self.smoke.timed_holds(share, me=os.getpid()))
        (share / "gate.busy").write_text("periodic-mm since 06:00 pid 999999", encoding="utf-8")
        self.assertFalse(self.smoke.timed_holds(share))

    def test_the_window_runs_startup_then_the_smoke_set(self):
        self.assertIn("h16_click_nav", self.smoke.rw_smoke_checks())
        self.assertEqual(self.smoke.STARTUP_CHECK, "a2_chrome_boots")

    def test_tests_run_counts_every_test_result_line(self):
        log = self.tmp / "t.log"
        log.write_text("test result: ok. 3 passed; 0 failed; 1 ignored\ntest result: FAILED. 2 passed; 1 failed;\n", encoding="utf-8")
        self.assertEqual(self.smoke.tests_run(log), 6)
        log.write_text("test result: ok. 0 passed; 0 failed; 0 ignored\n", encoding="utf-8")
        self.assertEqual(self.smoke.tests_run(log), 0)

    def test_the_smokes_own_shard_gets_the_local_share(self):
        names = ["m%d::t%d" % (i // 10, i) for i in range(100)]   # ten modules of ten
        parts = self.smoke.partition(names, 3, 0.2)
        self.assertEqual([len(p) for p in parts], [20, 40, 40])
        self.assertEqual(sorted(n for p in parts for n in p), sorted(names))

    def run_window_with(self, assertions):
        import json
        a, out = self.window_args(checks=("a2_chrome_boots", "i0a_layout", "h3"))
        driver = Path(a.wt) / "tools/real_window/driver.py"
        driver.write_text("import json, sys\nout = sys.argv[sys.argv.index('--out') + 1]\nimport os\nos.makedirs(out)\n"
                          "json.dump(%r, open(os.path.join(out, 'result.json'), 'w'))\nsys.exit(1)\n" % (
                              {"tally": {}, "assertions": assertions},), encoding="utf-8")
        share, queue = self.tmp / "share", self.tmp / "q"
        share.mkdir()
        self.fake_machine(share, queue)
        return self.smoke.guarded(self.smoke.window, a)

    def test_a_timing_threshold_fail_is_report_only_in_the_smoke(self):
        ok = lambda c: {"check": c, "name": "%s works" % c, "status": "PASS"}
        done = {"check": "i0a_layout", "name": "resize: the page is laid out at the new size", "status": "PASS"}
        late = {"check": "i0a_layout", "name": "resize: the page is laid out at the new size within 200 ms",
                "status": "FAIL", "detail": "727 ms after the request", "kind": "timing"}
        self.assertEqual(self.run_window_with([ok("a2_chrome_boots"), done, late, ok("h3")]), 0)
        self.assertEqual(self.posts[-1][0], "success")
        self.assertIn("timing report-only: i0a_layout", self.posts[-1][1])

    def test_a_window_thread_hold_is_report_only_in_the_smoke(self):
        hold = {"check": "i0a_layout", "name": "the load and six layouts: the window thread was never held 200 ms or more",
                "status": "FAIL", "detail": "holds (ms): [480]", "kind": "timing"}
        ok = lambda c: {"check": c, "name": "%s works" % c, "status": "PASS"}
        self.assertEqual(self.run_window_with([ok("a2_chrome_boots"), hold, ok("h3")]), 0)
        self.assertIn("timing report-only: i0a_layout", self.posts[-1][1])

    def test_a_window_thread_hang_fails_the_smoke(self):
        ok = lambda c: {"check": c, "name": "%s works" % c, "status": "PASS"}
        hang = {"check": "i0a_layout", "name": "the load and six layouts: the window thread never hung (held 2000 ms or more, or still held)",
                "status": "FAIL", "detail": "holds (ms): [2400]", "kind": None}
        hold = dict(hang, name="the load and six layouts: the window thread was never held 200 ms or more", kind="timing")
        self.assertEqual(self.run_window_with([ok("a2_chrome_boots"), hang, hold, ok("h3")]), 1)
        self.assertIn("real window FAIL i0a_layout", self.posts[-1][1])

    def test_a_non_timing_smoke_fail_still_fails_beside_a_timing_one(self):
        late = {"check": "i0a_layout", "name": "resize: a resize is answered within 200 ms", "status": "FAIL", "kind": "timing"}
        hover = {"check": "h3", "name": "hover restyles the link", "status": "FAIL"}
        self.assertEqual(self.run_window_with([{"check": "a2_chrome_boots", "name": "boots", "status": "PASS"}, late, hover]), 1)
        self.assertEqual(self.posts[-1][0], "failure")
        self.assertIn("real window FAIL h3", self.posts[-1][1])

    def test_an_action_that_never_happened_fails_even_with_ms_in_its_name(self):
        for never in ({"check": "i0a_close", "name": "closing the tab (Cmd+W) is answered", "status": "FAIL",
                       "detail": "no log line in 3 s"},
                      {"check": "i0a_layout", "name": "resize: a resize is answered within 200 ms", "status": "FAIL",
                       "detail": "ack none in 2 s"}):   # an older driver's combined row: no kind, so it gates
            self.posts.clear()
            got = self.run_window_with([{"check": "a2_chrome_boots", "name": "boots", "status": "PASS"}, never])
            self.assertEqual((got, self.posts[-1][0]), (1, "failure"), never)
            self.assertNotIn("report-only", self.posts[-1][1])
            import shutil
            shutil.rmtree(self.tmp / "out")
            shutil.rmtree(self.tmp / "wt")
            shutil.rmtree(self.tmp / "share")

    def test_a_shard_that_ran_the_wrong_count_fails(self):
        import argparse
        out, q = self.tmp / "out", self.tmp / "q"
        (out / "logs").mkdir(parents=True)
        (q / "lanes").mkdir(parents=True)
        (q / "done").mkdir()
        import os
        os.environ["GATE_QUEUE_DIR"] = str(q)
        self.addCleanup(lambda: os.environ.pop("GATE_QUEUE_DIR", None))
        names = ["m::a", "m::b", "m::c"]
        (out / "x-s0.sh").write_text("#!/bin/bash\necho 'test result: ok. 2 passed; 0 failed; 0 ignored'\n", encoding="utf-8")
        h = {"crate": "c", "bad": [], "jobs": [("x-s0", names)], "others": [], "pkg_dir": self.tmp, "queued_at": 0}
        n, bad = self.smoke.finish_sharded(h, self.tmp, out, dict(os.environ), self.smoke.time.time())
        self.assertEqual(n, 2)
        self.assertEqual(bad, ["x-s0 ran 2 of 3 tests"])

    def test_no_lane_shard_is_ever_empty(self):
        names = ["big::%d" % i for i in range(30)] + ["small::a"]   # two module groups, three shards
        parts = self.smoke.partition(names, 3, 0.5)
        self.assertTrue(all(parts[1:]), parts)
        self.assertEqual(sorted(n for p in parts for n in p), sorted(names))

    def test_shards_split_by_module_cover_every_test_once(self):
        names = ["a::x", "a::y", "a::z", "b::x", "b::y", "c::x", "console", "d::console"]
        parts = self.smoke.partition(names, 3, 1 / 3)
        self.assertEqual(sorted(n for p in parts for n in p), sorted(names))   # every test exactly once
        self.assertEqual(sorted(len(p) for p in parts), [2, 3, 3])
        self.assertIn(["a::x", "a::y", "a::z"], parts)   # a module stays together

    def test_shard_scripts_carry_the_cargo_config_env(self):
        self.assertIn("export RUST_MIN_STACK=8388608", self.smoke.cargo_env(REPO))

    def test_a_harnessless_target_counts_as_one_test(self):
        log = self.tmp / "w.log"
        log.write_text("     Running tests/macos_a.rs (x)\n     Running tests/b.rs (y)\ntest result: ok. 2 passed; 0 failed; 0 ignored\n", encoding="utf-8")
        self.assertEqual(self.smoke.tests_run(log), 3)

    def test_a_command_past_its_limit_is_a_deadline(self):
        real = self.smoke.wallclock
        self.smoke.wallclock = lambda t, argv: argv
        try:
            with self.assertRaises(self.smoke.Deadline):
                self.smoke.run(["sleep", "30"], self.tmp / "s.log", self.tmp, {}, 1)
        finally:
            self.smoke.wallclock = real

    def test_any_exception_posts_failure_never_leaves_pending(self):
        import argparse
        a = argparse.Namespace(cmd="lane", post=False)

        def boom(a):
            a.posted_sha = "abc"
            raise RuntimeError("cargo metadata rc 101")
        self.assertEqual(self.smoke.guarded(boom, a), 2)
        self.assertEqual(self.posts[-1][0], "failure")

    def window_args(self, checks=("a2_chrome_boots",)):
        import argparse
        import json
        out, wt = self.tmp / "out", self.tmp / "wt"
        (out / "logs").mkdir(parents=True)
        (wt / "tools/real_window").mkdir(parents=True)
        (wt / "tools/real_window/driver.py").write_text("import sys\n", encoding="utf-8")   # writes no result.json
        (out / "smoke.json").write_text(json.dumps({"pr": 1, "sha": "abc", "run_id": "r1", "start": 0, "window": list(checks),
                                                    "target": str(self.tmp / "t"), "plan": {"tip_gate": []}}), encoding="utf-8")
        return argparse.Namespace(cmd="window", out=str(out), wt=str(wt), post=False), out

    def fake_machine(self, share, queue):
        import os
        import sys
        import types
        lock = self.tmp / "rw.lock"
        store = types.SimpleNamespace(lock=lock, load_max=99, hwdrive_pre=self.tmp / "pre")
        (self.tmp / "pre").write_text('#!/bin/sh\necho \'{"display_asleep": false, "screen_locked": false}\'\n', encoding="utf-8")
        os.chmod(self.tmp / "pre", 0o755)
        sys.modules["store"] = types.SimpleNamespace(Store=lambda: store)
        sys.modules["runner"] = types.SimpleNamespace(hid_idle_s=lambda: 999, load1=lambda: 0.0)
        os.environ.update(GATE_BUSY_DIR=str(share), GATE_QUEUE_DIR=str(queue))
        self.addCleanup(lambda: [sys.modules.pop(m, None) for m in ("store", "runner")])
        self.addCleanup(lambda: [os.environ.pop(k, None) for k in ("GATE_BUSY_DIR", "GATE_QUEUE_DIR")])

    def test_an_older_result_json_is_not_judged_as_this_runs(self):
        import json
        a, out = self.window_args()
        old = out / "rw-r1"
        old.mkdir()
        (old / "result.json").write_text(json.dumps({"tally": {"PASS": 1}, "assertions": [{"check": "a2_chrome_boots", "status": "PASS"}]}), encoding="utf-8")
        share, queue = self.tmp / "share", self.tmp / "q"
        share.mkdir()
        self.fake_machine(share, queue)
        self.assertEqual(self.smoke.guarded(self.smoke.window, a), 1)
        self.assertEqual(self.posts[-1][0], "failure")
        self.assertIn("no result.json", self.posts[-1][1])
        self.assertEqual(sorted(p.name for p in share.iterdir()), [])   # gate.busy / gate.handed released

    def test_the_window_waits_for_running_lane_jobs_holding_gate_smoke_then_gives_up(self):
        import os
        a, out = self.window_args()
        share, queue = self.tmp / "share", self.tmp / "q"
        share.mkdir()
        (queue / "lanes/running").mkdir(parents=True)
        (queue / "lanes/running/crate-suite.pid").write_text("1 %d" % os.getpid(), encoding="utf-8")   # a live lane job
        self.fake_machine(share, queue)
        seen = []
        real_sleep = self.smoke.time.sleep
        self.smoke.time.sleep = lambda s: (seen.append(sorted(p.name for p in share.iterdir())), real_sleep(0.6))
        old = self.smoke.WINDOW_WAIT_S
        self.smoke.WINDOW_WAIT_S = 1
        try:
            self.assertEqual(self.smoke.guarded(self.smoke.window, a), 2)
        finally:
            self.smoke.time.sleep, self.smoke.WINDOW_WAIT_S = real_sleep, old
        self.assertEqual(self.posts[-1][0], "failure")
        self.assertIn("lane jobs running: crate-suite", self.posts[-1][1])
        self.assertEqual(seen[0], ["gate.smoke"])   # its own marker while it waits: never gate.busy / gate.handed
        self.assertEqual(list(share.iterdir()), [])

    def stopped_with_shards(self, shards):
        import argparse
        import os
        q = self.tmp / "q"
        (q / "lanes/running").mkdir(parents=True)
        os.environ["GATE_QUEUE_DIR"] = str(q)
        self.addCleanup(lambda: os.environ.pop("GATE_QUEUE_DIR", None))
        self.smoke.SHARDS.clear()
        self.smoke.SHARDS.update(shards)

        def stopped(a):
            a.posted_sha = "abc"
            raise SystemExit("SIGTERM")
        return q / "lanes", lambda: self.smoke.guarded(stopped, argparse.Namespace(cmd="lane", post=False))

    def test_a_stopped_smoke_takes_its_queued_shards_off_the_lane_queue(self):
        lanes, stop = self.stopped_with_shards({"smoke7-abc-eng-s1": "/t/eng", "smoke7-abc-eng-s2": "/t/eng"})
        for n in ("smoke7-abc-eng-s1", "smoke7-abc-eng-s2", "someone-elses-job"):
            (lanes / (n + ".cmd")).write_text("exit 0\n", encoding="utf-8")
        self.assertEqual(stop(), 2)
        self.assertEqual(sorted(p.name for p in lanes.glob("*.cmd")), ["someone-elses-job.cmd"])
        self.assertEqual(self.posts[-1][0], "failure")

    def test_a_stopped_smoke_kills_its_running_shards_by_recorded_pid_only(self):
        import subprocess
        lanes, stop = self.stopped_with_shards({n: "/t/eng" for n in ("smoke7-abc-eng-s1", "smoke7-abc-eng-s2", "smoke7-abc-eng-s3")})
        run = lanes / "running"
        procs = {}
        for n in ("smoke7-abc-eng-s1", "other-job", "xsmoke7-abc-eng-s3"):   # the shard, another job, one whose name ends with s3
            (run / (n + ".cmd")).write_text("sleep 30\n", encoding="utf-8")
            procs[n] = subprocess.Popen(["bash", str(run / (n + ".cmd"))])
            (run / (n + ".pid")).write_text("1 %d" % procs[n].pid, encoding="utf-8")
        procs["reused"] = subprocess.Popen(["sleep", "30"])   # s2's recorded pid now belongs to another process
        (run / "smoke7-abc-eng-s2.cmd").write_text("sleep 30\n", encoding="utf-8")
        (run / "smoke7-abc-eng-s2.pid").write_text("2 %d" % procs["reused"].pid, encoding="utf-8")
        (run / "smoke7-abc-eng-s3.cmd").write_text("sleep 30\n", encoding="utf-8")   # s3's pid now runs a job whose name ends with its own
        (run / "smoke7-abc-eng-s3.pid").write_text("3 %d" % procs["xsmoke7-abc-eng-s3"].pid, encoding="utf-8")
        self.addCleanup(lambda: [p.kill() for p in procs.values()])
        self.assertEqual(stop(), 2)
        self.assertEqual(procs["smoke7-abc-eng-s1"].wait(timeout=5), -15)
        for n in ("other-job", "xsmoke7-abc-eng-s3", "reused"):   # still alive a second later
            with self.assertRaises(subprocess.TimeoutExpired, msg=n):
                procs[n].wait(timeout=1 if n == "other-job" else 0.1)

    def test_a_second_sigterm_does_not_cut_the_stop_short(self):
        import os
        import signal
        lanes, stop = self.stopped_with_shards({"smoke7-abc-eng-s1": "/t/eng", "smoke7-abc-eng-s2": "/t/eng"})
        for n in ("smoke7-abc-eng-s1", "smoke7-abc-eng-s2"):
            (lanes / (n + ".cmd")).write_text("exit 0\n", encoding="utf-8")
        real = self.smoke.say
        self.smoke.say = lambda m: (os.kill(os.getpid(), signal.SIGTERM), real(m))   # a SIGTERM at every step
        old = signal.signal(signal.SIGTERM, lambda *_: (_ for _ in ()).throw(SystemExit("SIGTERM")))
        try:
            self.assertEqual(stop(), 2)
        finally:
            self.smoke.say = real
            signal.signal(signal.SIGTERM, old)
        self.assertEqual(list(lanes.glob("*.cmd")), [])
        self.assertEqual(self.posts[-1][0], "failure")

    def test_two_smokes_of_one_head_name_their_shards_apart(self):
        out = self.tmp / "smoke7-abcdef12"
        a, b = (self.smoke.shard_name(out, r, "rustkit-engine", 1) for r in ("1111aaaa2222", "3333bbbb4444"))
        self.assertNotEqual(a, b)
        self.assertEqual(a, "smoke7-abcdef12-1111aaaa-rustkit-engine-s1")

    def test_a_shard_whose_checkout_is_gone_or_moved_fails_fast(self):
        import subprocess
        wt, exe = self.tmp / "wt", self.tmp / "bin"
        wt.mkdir()
        exe.write_text("#!/bin/bash\necho ran\n", encoding="utf-8")
        exe.chmod(0o755)
        g = lambda *a: subprocess.run(["git", "-C", str(wt), *a], capture_output=True, text=True, check=True, encoding="utf-8").stdout.strip()
        g("init", "-q")
        g("-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "--allow-empty", "-m", "a")
        sha = g("rev-parse", "HEAD")
        script = self.tmp / "s.sh"

        def shard(sha_, exe_):
            script.write_text(self.smoke.shard_preflight("x-s1", wt, sha_, str(exe_)) + "exec %s\n" % exe_, encoding="utf-8")
            return subprocess.run(["bash", str(script)], capture_output=True, text=True, encoding="utf-8")
        self.assertEqual((shard(sha, exe).returncode, shard(sha, exe).stdout), (0, "ran\n"))
        moved = shard("0" * 40, exe)
        self.assertEqual(moved.returncode, 4)
        self.assertIn("smoke shard x-s1: checkout %s is missing or no longer at 00000000; not run" % wt, moved.stdout)
        self.assertEqual(shard(sha, self.tmp / "nobin").returncode, 4)
        import shutil
        shutil.rmtree(wt)
        gone = shard(sha, exe)
        self.assertEqual(gone.returncode, 4)
        self.assertIn("is missing or no longer at", gone.stdout)


class TipReportWorkflow(unittest.TestCase):
    def test_a_develop_tip_report_is_never_cancelled_by_a_newer_tip(self):
        text = (REPO / ".github/workflows/parity.yml").read_text(encoding="utf-8")
        conc = text[text.index("\nconcurrency:"):text.index("\nenv:")]
        self.assertIn("'develop-tip'", conc)   # one group: GitHub keeps only the newest pending tip
        self.assertIn("cancel-in-progress: ${{ github.event_name == 'pull_request' }}", conc)


if __name__ == "__main__":
    unittest.main()
