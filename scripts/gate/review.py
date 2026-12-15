"""Preflight review checks (rule 10, rule 8): a member must not be a draft, and must carry an R1 CLEAR on its
current head, or on an older head of its branch when every commit after that head is a merge of develop.
Each has a per-member override in the batch config (`allow_draft = true`, `allow_no_r1 = true`).

An R1 verdict is an APPROVED review (CLEAR) or CHANGES_REQUESTED review (HOLD), or a review or PR comment whose
first line reads like "**Prometheus R1: CLEAR WITH NITS** @ `abc1234`", "**Atlas delta R1: CLEAR**",
"### R1 Review: CLEAR", "**R1: HOLD** ..." or "R1: BLOCK"; a review (not a comment) may also open with the
verdict alone at a sha, "CLEAR WITH NITS @ bb9c5e16c" or "delta CLEAR @ ddeee938e". A review or comment may
also open with the verdict alone on its own line ("CLEAR WITH NITS", "HOLD") when one of its first five lines
reads "R1 for head <sha>" (or "Delta R1 for head <sha>"), a 9-character prefix at least (a shorter one is
ignored, deliberately); that sha is its head.
Any verdict word other than CLEAR fails.
A review's head is its commit. A PR comment counts only in the anchored form, its verdict and `@ <sha>` (or
`headRefOid: <sha>`) on its first line, and that sha is its head. "R1" must stand alone and the verdict word be
upper case: a label name such as `r1-clear` in a note is not a verdict (GATE-R1-PARSER-FALSE-VERDICT). The latest verdict on the head or an accepted older head decides.
"""
from __future__ import annotations

import json
import re
import subprocess

# Case-sensitive (GATE-R1-PARSER-FALSE-VERDICT): "R1" is a token of its own, never part of a label name
# ("r1-clear", "R1-CLEAR"), and the verdict word is upper case, so a note about a label or a sentence that says
# "the r1 was clear" is not a verdict.
# The verdict word comes straight after "R1", its punctuation, "Review:" or one parenthetical ("R1 (independent
# Claude review) CLEAR @ <sha>", 7 PRs of the last 80) (#1808 R1 nit 1): a 40-character
# gap read "R1 not yet CLEAR" as CLEAR and "Delta R1 request (... the HOLD)" as HOLD.
VERDICT = re.compile(r"^(?:[A-Za-z]+\s+)?(?:[Dd]elta\s+)?R1(?![-\w])(?:\s*\([^()\n]{0,60}\))?(?:\s+Review)?\s*[:\u2014-]?\s*(CLEAR|HOLD|BLOCK|BLOCKED|FAIL|REJECT|CHANGES)\b")
# A REVIEW (not a PR comment) may open with the verdict alone, at a sha: "CLEAR WITH NITS @ bb9c5e16c",
# "delta CLEAR @ ddeee938e" (Prometheus's GitHub reviews). Without the "@ <sha>" it is not a verdict.
BARE_VERDICT = re.compile(r"^(?:[Dd]elta\s+)?(CLEAR|HOLD|BLOCK|BLOCKED|FAIL|REJECT)\b[^\n@]{0,20}@\s*`?[0-9a-f]{7,40}\b")
# Prometheus's R1 form since 12-09: the verdict alone on line 1 ("CLEAR WITH NITS", "HOLD", "CLEAR") and
# "R1 for head <sha>." on line 3. The line must be the verdict and nothing else, and the head line must
# come within the first five lines and give at least 9 hex characters.
BARE_LINE = re.compile(r"^(?:[Dd]elta\s+)?(CLEAR|HOLD|BLOCK|BLOCKED|FAIL|REJECT)(?:\s+WITH\s+NITS)?\.?$")
FOR_HEAD = re.compile(r"^(?:[Dd]elta\s+)?R1 for head\s+`?([0-9a-f]{9,40})\b")
AT_SHA = re.compile(r"(?:@|headRefOid:)\s*`?([0-9a-f]{7,40})\b")
ANY_SHA = re.compile(r"\b(?=[0-9a-f]*[a-f])([0-9a-f]{7,40})\b")


def first_line(body: str) -> str:
    line = (body or "").strip().splitlines()[0] if (body or "").strip() else ""
    return re.sub(r"^[#*\s>]+", "", line).replace("*", "").strip()


def comment_sha(body: str) -> str | None:
    m = AT_SHA.search(body or "") or ANY_SHA.search(body or "")
    return m.group(1) if m else None


def for_head(body: str) -> tuple[str, str] | None:
    """(verdict, sha) for a body whose first line is the bare verdict and one of whose first five lines is
    "R1 for head <sha>"; else None."""
    lines = [re.sub(r"^[#*\s>]+", "", l).replace("*", "").strip() for l in (body or "").strip().splitlines()[:5]]
    m = BARE_LINE.match(lines[0]) if lines else None
    head = next((h for h in map(FOR_HEAD.match, lines[1:]) if h), None)
    return (m.group(1), head.group(1)) if m and head else None


def verdicts(pr: dict) -> list[tuple[str, str, str | None]]:
    """[(time, CLEAR|<other>, sha or None)] from a `gh pr view --json reviews,comments` document."""
    out = []
    for r in pr.get("reviews") or []:
        sha = (r.get("commit") or {}).get("oid")
        state = (r.get("state") or "").upper()
        if state in ("APPROVED", "CHANGES_REQUESTED"):
            out.append((r.get("submittedAt") or "", "CLEAR" if state == "APPROVED" else "HOLD", sha))
            continue
        fh = for_head(r.get("body"))
        if fh:
            out.append((r.get("submittedAt") or "", fh[0], fh[1]))
            continue
        line = first_line(r.get("body"))
        m = VERDICT.match(line) or BARE_VERDICT.match(line)
        if m:
            out.append((r.get("submittedAt") or "", m.group(1).upper(), sha))
    for c in pr.get("comments") or []:
        # A comment is a verdict only in the anchored form: the verdict and "@ <sha>" on its first line
        # (GATE-R1-PARSER-FALSE-VERDICT); that sha is the head it speaks for.
        fh = for_head(c.get("body"))
        if fh:
            out.append((c.get("createdAt") or "", fh[0], fh[1]))
            continue
        line = first_line(c.get("body"))
        m, at = VERDICT.match(line), AT_SHA.search(line)
        if m and at:
            out.append((c.get("createdAt") or "", m.group(1), at.group(1)))
    return sorted(out)


def r1_ok(pr: dict, head: str, is_ancestor, develop_merge=None, after=None) -> tuple[bool, str]:
    """(ok, why). `is_ancestor(sha, head)`: sha is head or an ancestor of it. An older head counts only when
    every commit after it (`after(sha, head)`) is a merge of develop (`develop_merge(commit)`)."""
    on = []
    for t, v, s in verdicts(pr):
        if not s:
            continue
        if head.startswith(s):
            on.append((t, v, s, ""))
        elif is_ancestor(s, head):
            extra = after(s, head) if after else []
            if develop_merge and all(develop_merge(c) for c in extra):
                on.append((t, v, s, " (older head; only develop merges since)"))
            else:
                on.append((t, "OLDER-HEAD", s, " (R1 is on an older head; %d commit(s) after it are not develop merges)"
                           % sum(1 for c in extra if not (develop_merge and develop_merge(c)))))
    if not on:
        return False, "no R1 verdict on %s or an older head of it" % head[:8]
    t, v, s, note = on[-1]
    return (v == "CLEAR"), "latest R1 %s @ %s (%s)%s" % (v, s[:8], t, note)


def commits_after(wt, sha: str, head: str) -> list[str]:
    r = subprocess.run(["git", "-C", str(wt), "rev-list", "%s..%s" % (sha, head)], capture_output=True, text=True, encoding="utf-8")
    return r.stdout.split()


def is_develop_merge(wt, commit: str) -> bool:
    """A merge commit one of whose non-first parents is on origin/develop."""
    parents = subprocess.run(["git", "-C", str(wt), "rev-list", "--parents", "-n", "1", commit],
                             capture_output=True, text=True, encoding="utf-8").stdout.split()[1:]
    return len(parents) >= 2 and any(
        subprocess.run(["git", "-C", str(wt), "merge-base", "--is-ancestor", p, "origin/develop"], capture_output=True).returncode == 0
        for p in parents[1:])


def gh_review_doc(n: int) -> dict:
    out = subprocess.run(["gh", "pr", "view", str(n), "-R", "hiwavebrowser/hiwave-macos", "--json", "isDraft,reviews,comments"],
                         capture_output=True, text=True, encoding="utf-8")
    if out.returncode:
        raise RuntimeError("gh pr view %d (reviews): %s" % (n, out.stderr.strip()[:200]))
    return json.loads(out.stdout)


def check(member, doc: dict, is_ancestor, develop_merge=None, after=None) -> list[str]:
    probs = []
    if doc.get("isDraft") and not getattr(member, "allow_draft", False):
        probs.append("#%d is still a draft (rule 10: the author un-drafts it; `allow_draft = true` overrides)" % member.pr)
    if not getattr(member, "allow_no_r1", False):
        ok, why = r1_ok(doc, member.head, is_ancestor, develop_merge, after)
        if not ok:
            probs.append("#%d has no R1 CLEAR on its head: %s (`allow_no_r1 = true` overrides)" % (member.pr, why))
    return probs
