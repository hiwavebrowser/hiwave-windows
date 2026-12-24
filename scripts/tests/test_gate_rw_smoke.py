#!/usr/bin/env python3
"""The real-window SMOKE set in the gate tool (rw_set = "smoke"): one pass of scripts/gate/rw_smoke.txt, handed to
the driver through HIWAVE_RW_CHECKS; a smoke pass is valid with every smoke check present and nothing NOT RUN.

Pure Python standard library only (script-guards CI lane). Run: python3 scripts/tests/test_gate_rw_smoke.py
"""
import os
import sys
import unittest
from pathlib import Path

GATE = Path(__file__).resolve().parents[1] / "gate"
sys.path.insert(0, str(GATE))
sys.path.insert(0, str(GATE.parents[1] / "tools" / "real_window"))
import config  # noqa: E402
import driver  # noqa: E402
import stages  # noqa: E402

SEAT = {"display_asleep": False, "screen_locked": False}


def batch(extra=""):
    return config.parse('number = 1\nbase = "%s"\nbase_tree = "%s"\nworktree = "/x"\n%s\n[[member]]\npr = 1\nhead = "%s"\n'
                        % ("a" * 40, "b" * 40, extra, "c" * 40))


class Smoke(unittest.TestCase):
    def test_a_missing_entry_point_asks_for_full(self):
        # R2 on #2007: a renamed entry point must not silently drop its derived set to smoke.
        src = (GATE.parents[1] / stages.RW_ENGINE_LIB).read_text(encoding="utf-8")
        renamed = src.replace("fn mouse_down_at_point", "fn mouse_down_at_point_v2")
        self.assertEqual(stages.rw_lib_hunks("@@ -1 +1 @@\n-a\n+b\n", renamed),
                         ["entry point missing: mouse_down_at_point"])

    def test_an_edit_in_an_input_callee_or_handler_of_the_real_lib_asks_for_full(self):
        # R2 on #2007: the input logic lives in the entry points' callees and in handlers they never name.
        src = (GATE.parents[1] / stages.RW_ENGINE_LIB).read_text(encoding="utf-8")
        lines = src.splitlines()
        for name in ("mouse_down_with", "handle_text_key", "scroll_at"):
            span = stages.fn_spans(src, (name,))[name]
            hunk = "@@ -%d +%d @@\n-a\n+b\n" % (span[0] + 1, span[0] + 1)
            self.assertIn(name, stages.rw_lib_hunks(hunk, src), name)
        self.assertEqual(stages.rw_lib_hunks("@@ -1 +1 @@\n-a\n+b\n", src), [])   # the file's first line
        self.assertTrue(lines)

    def test_rustkit_http_is_a_gate_suite(self):
        # its lib tests ran only in Develop Compile, which is compile-only since TEST-CADENCE
        self.assertIn(("http", "test -p rustkit-http --lib", 1800), stages.SUITES)

    def test_the_smoke_set_is_known_to_the_driver(self):
        smoke = stages.rw_smoke_checks()
        self.assertGreaterEqual(len(smoke), 8)
        self.assertEqual([c for c in smoke if c not in driver.Driver.CHECKS], [])

    def test_rw_set_parses_and_defaults_to_auto(self):
        self.assertEqual(batch().rw_set, "auto")
        self.assertEqual(batch('rw_set = "smoke"').rw_set, "smoke")
        self.assertEqual(batch('rw_set = "full"').rw_set, "full")
        with self.assertRaises(config.ConfigError):
            batch('rw_set = "some"')

    def test_smoke_validity_wants_every_smoke_check_and_nothing_not_run(self):
        b = batch('rw_set = "smoke"')
        all_ran = {"seat": SEAT, "tally": {"PASS": 80, "FAIL": 1},
                   "assertions": [{"check": c, "status": "PASS"} for c in stages.rw_smoke_checks()]}
        self.assertEqual(stages.rw_invalid(b, all_ran), "")
        short = dict(all_ran, assertions=all_ran["assertions"][1:])
        self.assertIn("smoke checks missing", stages.rw_invalid(b, short))
        self.assertIn("NOT RUN", stages.rw_invalid(b, dict(all_ran, tally={"PASS": 79, "NOT RUN": 1})))
        self.assertIn("display", stages.rw_invalid(b, dict(all_ran, seat={"display_asleep": True})))

    def test_full_validity_still_counts_every_assertion(self):
        b = batch('rw_set = "full"')
        self.assertEqual(stages.rw_invalid(b, {"seat": SEAT, "tally": {"PASS": 572, "FAIL": 1}}), "")
        self.assertIn("!= 573", stages.rw_invalid(b, {"seat": SEAT, "tally": {"PASS": 80}}))

    def test_the_stage_hands_the_smoke_set_to_the_driver_and_runs_one_pass(self):
        calls = []

        class Ctx:
            def __init__(self, b):
                self.batch, self.notes = b, []

            def note(self, m):
                self.notes.append(m)

            def log(self, m, stamp=True):
                self.notes.append(m)
        orig = stages.rw_pass
        stages.rw_pass = lambda ctx, k: calls.append((k, os.environ.get("HIWAVE_RW_CHECKS"))) or "ok"
        try:
            self.assertTrue(stages.stage_realwindow(Ctx(batch('rw_set = "smoke"'))))
            self.assertEqual(calls, [(1, ",".join(stages.rw_smoke_checks()))])
            calls.clear()
            self.assertTrue(stages.stage_realwindow(Ctx(batch('rw_set = "full"'))))
            self.assertEqual(calls, [(1, None), (2, None)])
        finally:
            stages.rw_pass = orig
            os.environ.pop("HIWAVE_RW_CHECKS", None)

    def test_auto_runs_full_only_when_app_or_event_loop_code_changed(self):
        class Ctx:
            def __init__(self, b):
                self.batch, self.notes = b, []

            def note(self, m):
                self.notes.append(m)
        orig = stages.git
        try:
            for diff, want in (("crates/rustkit-css/src/lib.rs\ncrates/rustkit-layout/src/flex.rs", "smoke"),
                               ("crates/rustkit-css/src/lib.rs\ncrates/hiwave-app/src/main.rs", "full"),
                               ("crates/rustkit-engine/src/presenter.rs", "full"),
                               ("crates/rustkit-viewhost/src/input_queue.rs", "full"),
                               ("tools/real_window/driver.py", "full"),
                               ("crates/rustkit-engine/src/select_popup_engine.rs", "full"),
                               ("crates/rustkit-engine/src/tests/select_popup_tests.rs", "full"),
                               ("crates/rustkit-engine/src/engine_input.rs", "full"),
                               ("crates/rustkit-engine/src/engine_forms.rs", "full"),
                               ("crates/rustkit-engine/src/engine_render.rs", "full"),
                               ("crates/rustkit-engine/src/engine_script_flush.rs", "full"),
                               ("crates/rustkit-engine/src/tab_focus.rs", "full"),
                               ("crates/rustkit-engine/src/drag_drop.rs", "full"),
                               ("crates/rustkit-engine/src/window_scroll.rs", "full"),
                               ("crates/rustkit-engine/src/selection.rs", "full"),
                               ("crates/rustkit-engine/src/frame_stages.rs", "full"),
                               ("crates/rustkit-engine/src/wgate.rs", "full"),
                               ("Cargo.lock", "full"),
                               ("crates/rustkit-css/Cargo.toml", "full"),
                               ("", "smoke")):
                stages.git = lambda ctx, *a, check=True, d=diff: d
                ctx = Ctx(batch())
                self.assertEqual(stages.resolve_rw_set(ctx), want, diff)
                self.assertEqual(ctx.batch.rw_set, want)
                self.assertIn("rw_set auto -> " + want, ctx.notes[0])

            # resolve_rw_set end-to-end on RW_ENGINE_LIB: full only when a changed line is inside an input/scroll function
            lib = "crates/rustkit-engine/src/lib.rs"
            src = ("impl Engine {\n"                           # 1
                   "    pub fn layout_now(&mut self) {\n"      # 2
                   "        let x = 1;\n"                      # 3
                   "    }\n"                                   # 4
                   "    pub fn wheel_at(&mut self, x: f32) {\n"  # 5
                   "        if x > 0.0 { self.y(); }\n"        # 6
                   "    }\n"                                   # 7
                   "}\n"                                       # 8
                   + "".join("fn %s() {}\n" % f for f in stages.RW_ENGINE_LIB_FNS if f != "wheel_at"))  # 9.. (all present)
            orig_lib = stages.RW_ENGINE_LIB
            stages.RW_ENGINE_LIB = lib
            try:
                for hunk, want in (("@@ -6 +6 @@\n-a\n+b\n", "full"), ("@@ -3 +3 @@\n-a\n+b\n", "smoke"),
                                   ("@@ -2,0 +3,2 @@\n+a\n+b\n", "smoke"), ("@@ -7,2 +7,0 @@\n-a\n-b\n", "full")):
                    def fake(ctx, *a, check=True, hunk=hunk):
                        return hunk if "-U0" in a else src if a[0] == "show" else lib
                    stages.git = fake
                    self.assertEqual(stages.resolve_rw_set(Ctx(batch())), want, hunk)
            finally:
                stages.RW_ENGINE_LIB = orig_lib

            def boom(ctx, *a, check=True):
                raise RuntimeError("no such revision")
            stages.git = boom
            self.assertEqual(stages.resolve_rw_set(Ctx(batch())), "full")   # an unreadable diff runs the full set
            self.assertEqual(stages.resolve_rw_set(Ctx(batch('rw_set = "smoke"'))), "smoke")   # explicit wins
        finally:
            stages.git = orig


if __name__ == "__main__":
    unittest.main()
