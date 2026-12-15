"""Gate 0 key count: may fall, never rise (batch 179, 12-05)."""
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "gate"))
import stages  # noqa: E402


def test_equal_count_passes():
    assert stages.warn_count_ok(0, 42, 42)


def test_fewer_keys_pass_when_a_member_fixes_a_warning():
    assert stages.warn_count_ok(0, 41, 42)


def test_more_keys_fail():
    assert not stages.warn_count_ok(0, 43, 42)


def test_a_new_key_fails_even_at_a_lower_count():
    assert not stages.warn_count_ok(1, 41, 42)
