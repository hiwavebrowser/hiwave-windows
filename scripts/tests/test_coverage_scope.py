"""PANEL-COVERAGE: `panel-scroll` is scored by the pixel gate and is not one of the 26.

The 26 non-holdout registry cases are the campaign's finish-line denominator (`N/26`). A page that
exists to put the engine's panel-edit path under the gate must not move it, so it is in the
`coverage` scope: non-gating for the two oracle gates and the finish line, but listed by the swarm
(the PR gate's evidence), found by `get_case_type`, and gated at the micro cap.
"""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

import finish_line_receipt  # noqa: E402
import layout_oracle_gate  # noqa: E402
import paint_oracle_gate  # noqa: E402
import parity_gate  # noqa: E402
import parity_lib  # noqa: E402
import parity_swarm  # noqa: E402

CASE = "panel-scroll"


def test_the_case_is_registered_in_the_coverage_scope():
    case = parity_lib.CASE_REGISTRY["cases"][CASE]
    assert case["scope"] == "coverage"
    assert case.get("expect_panel_edits") is True
    assert [c[0] for c in parity_lib.COVERAGE] == [CASE]


def test_the_finish_line_stays_26_and_does_not_hold_the_case():
    assert CASE not in finish_line_receipt.gating_case_ids()
    assert len(finish_line_receipt.gating_case_ids()) == 26
    assert "coverage" in layout_oracle_gate.NON_GATING_SCOPES
    assert "coverage" in paint_oracle_gate.NON_GATING_SCOPES


def test_the_swarm_lists_it_so_the_pixel_gate_has_evidence_to_score():
    for scope in ("all", "coverage"):
        units = parity_swarm.generate_work_units(scope=scope, iterations=1)
        mine = [u for u in units if u.case_id == CASE]
        assert mine, f"--scope {scope} does not run {CASE}"
        assert {u.case_type for u in mine} == {"coverage"}
    micro = parity_swarm.generate_work_units(scope="micro", iterations=1)
    assert not [u for u in micro if u.case_id == CASE], "--scope micro is the micro cases"
    assert parity_lib.get_case_type(CASE) == "coverage"


def test_the_pixel_gate_holds_it_to_the_micro_cap():
    assert parity_lib.GATE_SCOPE_CAPS["coverage"] == parity_lib.GATE_SCOPE_CAPS["micro"]
    gates = parity_gate.load_case_gates()
    assert CASE in gates and gates[CASE]["threshold"] <= parity_lib.GATE_SCOPE_CAPS["coverage"]


if __name__ == "__main__":
    # CI's guard loop runs `python3 <file>`: run every test_* function and
    # fail loudly (see test_worst_first_is_worst.py).
    failed = 0
    for _name, _fn in sorted(globals().items()):
        if _name.startswith("test_") and callable(_fn):
            try:
                _fn()
                print(f"ok {_name}")
            except AssertionError:
                import traceback
                traceback.print_exc()
                print(f"FAIL {_name}")
                failed = 1
    raise SystemExit(failed)
