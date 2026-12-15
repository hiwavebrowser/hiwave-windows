"""Layout-dump comparison with #1498's bound: numbers within 8 f32 ulps (relative) are equal; any
structural, string or bool difference, or a number further apart, is a real difference. Frames are never
compared here: frame bytes must stay byte-identical (callers check that).

    close(path_a, path_b) -> (equal_within_bound, numeric_fields_that_differ, max_ulps, first_reason_or_None)
"""
import json
import struct

MAX_ULPS = 8


def f32bits(v):
    """Ordered integer for the f32 nearest v (monotonic across zero), so |a - b| is the ulp distance."""
    u = struct.unpack("<I", struct.pack("<f", float(v)))[0]
    return u if u < 0x80000000 else -(u - 0x80000000)


def ulps(a, b):
    return abs(f32bits(a) - f32bits(b))


def isnum(v):
    return isinstance(v, (int, float)) and not isinstance(v, bool)


def close_values(a, b):
    st = {"n": 0, "max": 0, "why": None}

    def walk(x, y, p):
        if st["why"]:
            return
        if isnum(x) and isnum(y):
            if x != y:
                d = ulps(x, y)
                st["n"] += 1
                st["max"] = max(st["max"], d)
                if d > MAX_ULPS:
                    st["why"] = "number %s: %r vs %r (%d f32 ulps > %d)" % (p, x, y, d, MAX_ULPS)
            return
        if type(x) is not type(y):
            st["why"] = "type %s: %r vs %r" % (p, str(x)[:60], str(y)[:60])
            return
        if isinstance(x, dict):
            if set(x) != set(y):
                st["why"] = "keys %s: %s" % (p, sorted(set(x) ^ set(y))[:5])
                return
            for k in x:
                walk(x[k], y[k], p + "/" + k)
        elif isinstance(x, list):
            if len(x) != len(y):
                st["why"] = "len %s: %d vs %d" % (p, len(x), len(y))
                return
            for i, (u, v) in enumerate(zip(x, y)):
                walk(u, v, "%s[%d]" % (p, i))
        elif x != y:
            st["why"] = "value %s: %r vs %r" % (p, str(x)[:60], str(y)[:60])

    walk(a, b, "")
    return st["why"] is None, st["n"], st["max"], st["why"]


def close(pa, pb):
    with open(pa, encoding="utf-8") as fa, open(pb, encoding="utf-8") as fb:
        return close_values(json.load(fa), json.load(fb))
