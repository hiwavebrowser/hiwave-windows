"""Preflight review checks (rule 10, rule 8): a member must not be a draft, and must carry an R1 CLEAR and an
R2 PASS on its current head, or on an older head of its branch when every commit after that head is a merge of
develop. Each has a per-member override in the batch config (`allow_draft = true`, `allow_no_r1 = true`,
`allow_no_r2 = true`).

R2 (GATE-R2-FROM-REVIEWS) is read from the reviews, never from the r2-pass/r2-fail labels, which a bot flips
and which are display only. An R2 verdict is a review or PR comment whose first line opens "R2 PASS" or
"R2 FAIL" ("R2 FAIL (head <sha>)", "**R2 PASS** (re-review at <sha>; previous FAIL <id>)", "Delta R2: PASS @
<sha>"). A review's head is its commit. A comment counts only anchored, as an R1 comment: its head is the sha
after the last "@" on its first line, and with no "@" it is not a verdict ("R2 FAIL addressed. New head <sha>"). The automation's "R2-STAMP: PASS @ <sha>" is not an R2 verdict, and neither is an APPROVED
review. The latest R2 on the head or an accepted older head decides, as for R1.

Who counts (R2 on #1978): only reviews and comments whose authorAssociation is OWNER, MEMBER or COLLABORATOR,
and never an account whose login ends in "[bot]", for R1 and R2 alike (`counted`). The repository is public: a
comment from any other account is not a verdict. The PR's author is not excluded (the reviewer account also
authors PRs).

Only the verdict may open the line: "R2 PASS", "Delta R2 PASS", "R1 CLEAR", or a seat's name before it
("Prometheus R1: CLEAR", "Atlas delta R1: CLEAR"). Any other first word makes it a note, not a verdict: "Needs R2
PASS @ <sha>", "No R2 PASS on <sha> yet", "Without R2 FAIL".

A carry comment counts for the sha after the last "@" on its first line, the new head: "R2 PASS (<id> at <old>)
and R1 CLEAR (<id> at <old>) carried forward (Atlas) @ <new>" is an R2 PASS and, by "R1 CLEAR ... carried
forward", an R1 CLEAR at <new>. At an exact-time tie the failing verdict wins.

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
# Only a seat's name may come before the verdict (R2 on #1978): a free first word read "Needs R2 PASS @ <sha>" and
# "No R2 PASS on <sha> yet" as PASS.
SEAT = r"(?:(?:Prometheus|Atlas|Talos|Pollux|Athena|Argos|Castor|Iris|Codex|Hermes)\s+)?"
VERDICT = re.compile(r"^" + SEAT + r"(?:[Dd]elta\s+)?R1(?![-\w])(?:\s*\([^()\n]{0,60}\))?(?:\s+Review)?\s*[:\u2014-]?\s*(CLEAR|HOLD|BLOCK|BLOCKED|FAIL|REJECT|CHANGES)\b")
# A REVIEW (not a PR comment) may open with the verdict alone, at a sha: "CLEAR WITH NITS @ bb9c5e16c",
# "delta CLEAR @ ddeee938e" (Prometheus's GitHub reviews). Without the "@ <sha>" it is not a verdict.
BARE_VERDICT = re.compile(r"^(?:[Dd]elta\s+)?(CLEAR|HOLD|BLOCK|BLOCKED|FAIL|REJECT)\b[^\n@]{0,20}@\s*`?[0-9a-f]{7,40}\b")
# Prometheus's R1 form since 12-09: the verdict alone on line 1 ("CLEAR WITH NITS", "HOLD", "CLEAR") and
# "R1 for head <sha>." on line 3. The line must be the verdict and nothing else, and the head line must
# come within the first five lines and give at least 9 hex characters.
BARE_LINE = re.compile(r"^(?:[Dd]elta\s+)?(CLEAR|HOLD|BLOCK|BLOCKED|FAIL|REJECT)(?:\s+WITH\s+NITS)?\.?$")
FOR_HEAD = re.compile(r"^(?:[Dd]elta\s+)?R1 for head\s+`?([0-9a-f]{9,40})\b")
# GATE-R2-FROM-REVIEWS: "R2" stands alone (not "R2-STAMP", not the label "r2-pass") and the verdict comes straight
# after it, its punctuation or one parenthetical, upper case.
R2_VERDICT = re.compile(r"^" + SEAT + r"(?:[Dd]elta\s+)?R2(?![-\w])(?:\s*\([^()\n]{0,60}\))?\s*[:\u2014-]?\s*(PASS|FAIL)\b")
AT_SHA = re.compile(r"(?:@|headRefOid:)\s*`?([0-9a-f]{7,40})\b")
# A carry comment's R1 (Atlas's form): "R2 PASS (...) and R1 CLEAR (...) carried forward (Atlas) @ <new head>".
CARRY_R1 = re.compile(r"\bR1 (CLEAR|HOLD|BLOCK|BLOCKED|FAIL|REJECT)\b[^\n]*\bcarried forward\b")
COUNTED = ("OWNER", "MEMBER", "COLLABORATOR")


def counted(item: dict) -> bool:
    """A review or comment by an account with write access (OWNER, MEMBER, COLLABORATOR), not a bot (R2 on #1978).
    The PR's author is not excluded."""
    login = ((item.get("author") or {}).get("login") or "")
    return item.get("authorAssociation") in COUNTED and not login.endswith("[bot]")


def last_at(line: str):
    """The sha after the last "@" (or headRefOid:) on the line, else None: a carry names the new head last."""
    found = AT_SHA.findall(line)
    return found[-1] if found else None


def first_line(body: str) -> str:
    line = (body or "").strip().splitlines()[0] if (body or "").strip() else ""
    return re.sub(r"^[#*\s>]+", "", line).replace("*", "").strip()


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
    for r in filter(counted, pr.get("reviews") or []):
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
    for c in filter(counted, pr.get("comments") or []):
        # A comment is a verdict only in the anchored form: the verdict and "@ <sha>" on its first line
        # (GATE-R1-PARSER-FALSE-VERDICT); the sha after the last "@" is the head it speaks for.
        fh = for_head(c.get("body"))
        if fh:
            out.append((c.get("createdAt") or "", fh[0], fh[1]))
            continue
        line = first_line(c.get("body"))
        at = last_at(line)
        m = VERDICT.match(line) or (CARRY_R1.search(line) if R2_VERDICT.match(line) else None)
        if m and at:
            out.append((c.get("createdAt") or "", m.group(1), at))
    return sorted(out)


def r2_verdicts(pr: dict) -> list[tuple[str, str, str | None]]:
    """[(time, PASS|FAIL, sha or None)] from a `gh pr view --json reviews,comments` document (GATE-R2-FROM-REVIEWS)."""
    out = []
    for r in filter(counted, pr.get("reviews") or []):
        m = R2_VERDICT.match(first_line(r.get("body")))
        if m:
            out.append((r.get("submittedAt") or "", m.group(1), (r.get("commit") or {}).get("oid")))
    for c in filter(counted, pr.get("comments") or []):
        line = first_line(c.get("body"))
        # Anchored only, as R1 comments: "R2 FAIL addressed. New head <sha>" is the author's note, not a FAIL.
        m, sha = R2_VERDICT.match(line), last_at(line)
        if m and sha:
            out.append((c.get("createdAt") or "", m.group(1), sha))
    return sorted(out)


def r1_ok(pr: dict, head: str, is_ancestor, develop_merge=None, after=None) -> tuple[bool, str]:
    """(ok, why). `is_ancestor(sha, head)`: sha is head or an ancestor of it. An older head counts only when
    every commit after it (`after(sha, head)`) is a merge of develop (`develop_merge(commit)`)."""
    return _latest_ok("R1", "CLEAR", verdicts(pr), head, is_ancestor, develop_merge, after)


def r2_ok(pr: dict, head: str, is_ancestor, develop_merge=None, after=None) -> tuple[bool, str]:
    """(ok, why): the latest R2 on the head, or on an older head as r1_ok accepts one, is a PASS."""
    return _latest_ok("R2", "PASS", r2_verdicts(pr), head, is_ancestor, develop_merge, after)


def _latest_ok(kind, good, found, head, is_ancestor, develop_merge, after) -> tuple[bool, str]:
    # Latest by time; at an exact-time tie the failing verdict sorts last and wins (R2 on #1978).
    found = sorted(found, key=lambda f: (f[0], f[1] != good))
    on = []
    for t, v, s in found:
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
        return False, "no %s verdict on %s or an older head of it" % (kind, head[:8])
    t, v, s, note = on[-1]
    return (v == good), "latest %s %s @ %s (%s)%s" % (kind, v, s[:8], t, note)


def commits_after(wt, sha: str, head: str) -> list[str]:
    """The PR's own commits after `sha`: first parents only, so the develop commits a develop merge brings in
    are not counted as unreviewed PR commits (GATE-R2-FIRST-PARENT, #1980 in batch 240)."""
    r = subprocess.run(["git", "-C", str(wt), "rev-list", "--first-parent", "%s..%s" % (sha, head)], capture_output=True, text=True, encoding="utf-8")
    return r.stdout.split()


def is_develop_merge(wt, commit: str) -> bool:
    """A plain merge of develop, which carries an older head's review: every non-first parent is on
    origin/develop (an octopus with a side branch is not), and the merge's tree is exactly git's own merge of
    its parents (`merge-tree --write-tree`, clean), so a hand-resolved conflict or code added in the merge
    commit needs review (#1991 R2). Merges of more than two parents are never carried."""
    def run(*a):
        return subprocess.run(["git", "-C", str(wt)] + list(a), capture_output=True, text=True, encoding="utf-8")
    parents = run("rev-list", "--parents", "-n", "1", commit).stdout.split()[1:]
    if len(parents) != 2:
        return False
    if any(run("merge-base", "--is-ancestor", p, "origin/develop").returncode != 0 for p in parents[1:]):
        return False
    m = run("merge-tree", "--write-tree", parents[0], parents[1])
    if m.returncode != 0:  # conflicts (1) or an error: the merge's resolution was by hand
        return False
    return m.stdout.split("\n", 1)[0].strip() == run("rev-parse", commit + "^{tree}").stdout.strip()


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
    probs += r2_problems(member, doc, is_ancestor, develop_merge, after)
    return probs


def r2_problems(member, doc: dict, is_ancestor, develop_merge=None, after=None) -> list[str]:
    if getattr(member, "allow_no_r2", False):
        return []
    ok, why = r2_ok(doc, member.head, is_ancestor, develop_merge, after)
    return [] if ok else ["#%d has no R2 PASS on its head: %s (labels are display only; `allow_no_r2 = true` overrides)"
                          % (member.pr, why)]
