"""After the merge stage of a batch with `linux_seat`: push the candidate as batch/<N> and ask the Linux seat
for its verdict on the exchange, so the Linux stage starts without a relay (config `linux_announce = true`).

    git push origin <candidate>:refs/heads/batch/<N>      never forced: an existing batch/<N> at another sha is
                                                         left alone and reported
    git ls-remote origin refs/heads/batch/<N>            must name the candidate
    null exchange broadcast --to <seat name> --type directive --reply-expected -m "..."

Every failure is a NOTE, never a red: without a verdict the engine stage waits and then falls back to the
full Mac suites, as before.
"""
from __future__ import annotations

import shutil
import subprocess

RUN = subprocess.run  # replaced in tests


def seat_name(seat: str) -> str:
    """`lane-0a1b2c.talos` -> `talos` (the exchange addresses seats by name)."""
    return seat.rsplit(".", 1)[-1]


def message(batch, sha: str, tree: str) -> str:
    members = ", ".join("#%d" % m.pr for m in batch.members)
    return ("%s: batch/%d pushed for Linux: candidate %s, tree %s (%s on develop %s; %s). "
            "Linux stage with POST=1 please; post linux-verdict for tree %s."
            % (seat_name(batch.linux_seat).upper(), batch.number, sha, tree, members, batch.base[:8],
               batch.tier.upper(), tree))


def announce(ctx, sha: str, tree: str) -> bool:
    b = ctx.batch
    if not b.linux_seat or not getattr(b, "linux_announce", False):
        return False
    ref = "refs/heads/batch/%d" % b.number
    wt = str(ctx.wt)
    have = RUN(["git", "-C", wt, "ls-remote", "origin", ref], capture_output=True, text=True).stdout.split()
    if have and have[0] != sha:
        ctx.note("announce: origin %s is %s, not the candidate %s; not pushed (no force), no request" % (ref, have[0][:8], sha[:8]))
        return False
    if not have:
        p = RUN(["git", "-C", wt, "push", "-q", "origin", "%s:%s" % (sha, ref)], capture_output=True, text=True)
        if p.returncode:
            ctx.note("announce: push of %s failed: %s" % (ref, (p.stderr or "").strip()[:200]))
            return False
        have = RUN(["git", "-C", wt, "ls-remote", "origin", ref], capture_output=True, text=True).stdout.split()
        if not have or have[0] != sha:
            ctx.note("announce: after the push origin %s is %s, not %s" % (ref, have[0][:8] if have else "absent", sha[:8]))
            return False
    ctx.note("announce: origin %s = %s" % (ref, sha[:8]))
    if not shutil.which("null"):
        ctx.note("announce: no `null` CLI; Linux request not posted")
        return False
    r = RUN(["null", "exchange", "broadcast", "--to", seat_name(b.linux_seat), "--type", "directive", "--reply-expected",
             "--subject", "batch %d linux-verdict request" % b.number, "-m", message(b, sha, tree)],
            capture_output=True, text=True, timeout=120)
    if r.returncode:
        ctx.note("announce: exchange post failed: %s" % ((r.stderr or r.stdout or "").strip()[:200]))
        return False
    ctx.log("NOTE announce: batch/%d pushed and Linux verdict requested from %s" % (b.number, seat_name(b.linux_seat)))
    return True
