#!/usr/bin/env python3
"""Preflight review checks in the gate tool (scripts/gate/review.py): a draft member, a member with no R1
CLEAR and a member with no R2 PASS on its head (or an ancestor head) are refused, each with a per-member override;
R2 is read from the reviews, never from the r2-pass/r2-fail labels; the real-window HID stop names the window over
the click point.

Pure Python standard library only (script-guards CI lane). Run: python3 scripts/tests/test_gate_review.py
"""
import sys
import unittest
from pathlib import Path

GATE = Path(__file__).resolve().parents[1] / "gate"
sys.path.insert(0, str(GATE))
import config  # noqa: E402
import review  # noqa: E402
import stages  # noqa: E402

HEAD, OLD, OTHER = "a0208361c888652487ea344e94030d789f562166", "1fe52f8a" + "0" * 32, "9" * 40
ANCESTORS = {OLD}
anc = lambda s, h: any(a.startswith(s) for a in ANCESTORS) and h == HEAD


def member(extra=""):
    return config.parse('number = 1\nbase = "%s"\nbase_tree = "%s"\nworktree = "/x"\n[[member]]\npr = 7\nhead = "%s"\n%s'
                        % ("a" * 40, "b" * 40, HEAD, extra)).members[0]


# As `gh pr view --json reviews,comments` gives them: the reviewer account is a COLLABORATOR.
WHO = {"author": {"login": "reviewer-account"}, "authorAssociation": "COLLABORATOR"}


def comment(body, t="2026-12-01T10:00:00Z", who=WHO):
    return {"body": body, "createdAt": t, **who}


def rev(body, sha, t="2026-12-01T10:00:00Z", state="COMMENTED", who=WHO):
    return {"body": body, "commit": {"oid": sha}, "submittedAt": t, "state": state, **who}


class Verdicts(unittest.TestCase):
    def test_the_seats_verdict_lines_are_read(self):
        for line in ("**Prometheus R1: CLEAR WITH NITS** @ `a0208361`", "**Atlas delta R1: CLEAR** @ `a0208361`",
                     "### R1 Review: CLEAR", "**Pollux Delta R1: CLEAR** @ `a0208361` (headRefOid: ...)",
                     "**R1: HOLD** at the current head (Talos)", "R1 (independent Claude review) CLEAR @ 6bb7c4356",
                     "R1 HOLD @ a48217b47"):
            self.assertTrue(review.VERDICT.match(review.first_line(line)), line)
        for line in ("R2-STAMP: PASS @ a0208361", "Thanks, the R1 was right", "**Re: R1 HOLD (dictionary-mode holder).**"):
            self.assertFalse(review.VERDICT.match(review.first_line(line)), line)

    def test_a_review_whose_first_line_is_a_bare_verdict_at_a_sha_is_read(self):
        # Prometheus's GitHub reviews open with the verdict alone ("CLEAR WITH NITS @ bb9c5e16c",
        # "delta CLEAR @ ddeee938e"); batches 173 and 174 needed allow_no_r1 because these were not read.
        for body in ("CLEAR WITH NITS @ a0208361c\n\nR1 on the draft.", "CLEAR @ a0208361\n\nDelta R1 since x.",
                     "delta CLEAR @ `a0208361`", "**HOLD** @ a0208361 - see below"):
            got = review.verdicts({"reviews": [rev(body, HEAD)]})
            self.assertEqual(len(got), 1, body)
        self.assertTrue(review.r1_ok({"reviews": [rev("CLEAR WITH NITS @ a0208361c\n\nbody", HEAD)]}, HEAD, anc)[0])
        self.assertFalse(review.r1_ok({"reviews": [rev("HOLD @ a0208361\n\nbody", HEAD)]}, HEAD, anc)[0])
        # Bare verdicts count only in reviews, and only with "@ <sha>": a PR comment or a sentence does not.
        for doc in ({"comments": [comment("CLEAR @ a0208361")]},
                    {"reviews": [rev("Clear enough to me, but wait for R1", HEAD)]},
                    {"reviews": [rev("CLEAR", HEAD)]}):
            self.assertEqual(review.verdicts(doc), [], doc)

    def test_a_bare_first_line_verdict_with_an_r1_for_head_line_is_read(self):
        # Since 12-09 Prometheus's R1 reviews open with the verdict alone and name the head on line 3 (#1778,
        # #1779, #1788, #1790, #1791; first lines verbatim). Neither form was read, so the HOLDs on #1779 and
        # #1791 were invisible and an older CLEAR could win.
        cases = [
            ("CLEAR WITH NITS\n\nR1 for head e046637581feaac8929b451288c032f130ec4981.\n\n**Red-first", "CLEAR",
             "e046637581feaac8929b451288c032f130ec4981"),
            ("HOLD\n\nR1 for head cb06665a073f3389b9b2030cf293ea090a3bf475.\n\n**Red-first", "HOLD",
             "cb06665a073f3389b9b2030cf293ea090a3bf475"),
            ("CLEAR\n\nDelta R1 for head 1055113e2d7f2f1e969d41b89e030781353c425b. The previous R1 was at b6683c6fe.",
             "CLEAR", "1055113e2d7f2f1e969d41b89e030781353c425b"),
            ("HOLD\n\nR1 for head 38b49efaf1d4d6cec2ca4bdce74a43da66909df9.\n\n**Red-first: confirmed.**", "HOLD",
             "38b49efaf1d4d6cec2ca4bdce74a43da66909df9"),
        ]
        for body, verdict, sha in cases:
            got = review.verdicts({"reviews": [rev(body, sha)]})
            self.assertEqual([(v, s) for _, v, s in got], [(verdict, sha)], body)
        # #1791's shape: a CLEAR on an ancestor head, then the HOLD in the bare form on the current head.
        hold = "HOLD\n\nR1 for head %s.\n\n**Red-first: confirmed.**" % HEAD
        doc = {"comments": [comment("**Atlas R1: CLEAR** @ `1fe52f8a`", "2026-12-01T09:00:00Z")],
               "reviews": [rev(hold, HEAD, "2026-12-01T11:00:00Z")]}
        ok, why = review.r1_ok(doc, HEAD, anc)
        self.assertFalse(ok, why)
        self.assertIn("HOLD", why)
        self.assertTrue(review.r1_ok({"reviews": [rev("CLEAR WITH NITS\n\nR1 for head %s." % HEAD[:9], HEAD)]},
                                     HEAD, anc)[0])
        # The head line is the review's head, a 9-char prefix at least, within the first five lines.
        for body in ("CLEAR\n\nR1 for head a0208361.",                      # 8 chars: too short
                     "CLEAR\n\n\n\n\nR1 for head %s." % HEAD,            # line 6
                     "CLEAR is what I would say\n\nR1 for head %s." % HEAD,  # a sentence, not a verdict line
                     "Looks fine\n\nR1 for head %s." % HEAD):
            self.assertEqual(review.verdicts({"reviews": [rev(body, HEAD)]}), [], body)

    def test_a_label_note_is_not_a_verdict(self):
        # GATE-R1-PARSER-FALSE-VERDICT: the batch agent's note on #1795 (its first version, 12-09) was read as
        # "R1 CLEAR @ d437f2df7": `r1-clear` is a label name, and the case-insensitive pattern took it for R1 + CLEAR.
        note = ("r1-clear removed by the batch agent: the R1 it cited (6255297730) is at 9bf9365bd, and the head has "
                "since moved to d437f2df7 (the post-202 commits). It goes back on once an R1 is CLEAR at the current "
                "head. R2 6259527373 PASS @ d437f2df7 stands.\n\n\U0001f916 Generated with [Claude Code]"
                "(https://claude.com/claude-code)\n\nhttps://claude.ai/code/session_0149Zm8chnQ6RYgDHgu3M4Qt")
        head = "d437f2df7" + "0" * 31
        self.assertEqual(review.verdicts({"comments": [comment(note)]}), [])
        self.assertFalse(review.r1_ok({"comments": [comment(note)]}, head, lambda s, h: h.startswith(s))[0])
        # #1808 R1 nit 1: the verdict word comes straight after "R1" (and punctuation, or "Review:"), so
        # prose between them is not a verdict.
        for line in ("R1 not yet CLEAR @ a0208361", "Delta R1 request (same reviewer as the HOLD) @ a0208361",
                     "R1 is waiting on the CLEAR @ a0208361"):
            self.assertEqual(review.verdicts({"comments": [comment(line)], "reviews": [rev(line, HEAD)]}), [], line)
        for line in ("r1-clear added @ a0208361", "R1-CLEAR @ a0208361", "label r2-pass @ a0208361",
                     "the r1 was clear @ a0208361", "R1: clear @ a0208361"):
            self.assertEqual(review.verdicts({"comments": [comment(line)], "reviews": [rev(line, HEAD)]}), [], line)

    def test_a_comment_verdict_names_its_head_on_its_first_line(self):
        # A PR comment is a verdict only in the anchored form: the verdict and `@ <sha>` on its first line.
        self.assertEqual(review.verdicts({"comments": [comment("**Atlas R1: CLEAR**\n\nnotes @ a0208361")]}), [])
        got = review.verdicts({"comments": [comment("**Atlas R1: CLEAR** @ `a0208361`\n\nsee 1fe52f8a")]})
        self.assertEqual([(v, s) for _, v, s in got], [("CLEAR", "a0208361")])

    def test_an_r1_clear_on_the_head_or_an_ancestor_passes(self):
        self.assertTrue(review.r1_ok({"comments": [comment("**Atlas R1: CLEAR** @ `a0208361`")]}, HEAD, anc)[0])
        self.assertTrue(review.r1_ok({"reviews": [rev("lgtm", HEAD, state="APPROVED")]}, HEAD, anc)[0])

    def test_an_older_head_counts_only_when_every_later_commit_is_a_develop_merge(self):
        doc = {"reviews": [rev("**R1: CLEAR** at the current head (Talos)", OLD)]}
        ok, why = review.r1_ok(doc, HEAD, anc, develop_merge=lambda c: True, after=lambda s, h: ["m1", "m2"])
        self.assertTrue(ok, why)
        ok, why = review.r1_ok(doc, HEAD, anc, develop_merge=lambda c: c != "code", after=lambda s, h: ["m1", "code"])
        self.assertFalse(ok)
        self.assertIn("older head", why)

    def test_block_and_changes_requested_fail(self):
        for d in ({"reviews": [rev("**R1: BLOCK** at the current head", HEAD, "2026-12-01T11:00:00Z")]},
                  {"reviews": [rev("needs work", HEAD, "2026-12-01T11:00:00Z", state="CHANGES_REQUESTED")]}):
            d["comments"] = [comment("**Atlas R1: CLEAR** @ `a0208361`", "2026-12-01T09:00:00Z")]
            self.assertFalse(review.r1_ok(d, HEAD, anc)[0], d)

    def test_no_verdict_a_verdict_on_another_head_or_without_a_sha_fails(self):
        self.assertFalse(review.r1_ok({}, HEAD, anc)[0])
        self.assertFalse(review.r1_ok({"comments": [comment("**Atlas R1: CLEAR** @ `%s`" % OTHER[:8])]}, HEAD, anc)[0])
        self.assertFalse(review.r1_ok({"comments": [comment("**Atlas R1: CLEAR**, looks good")]}, HEAD, anc)[0])

    def test_the_latest_verdict_decides(self):
        doc = {"comments": [comment("**Atlas R1: CLEAR** @ `1fe52f8a`", "2026-12-01T09:00:00Z")],
               "reviews": [rev("**Talos R1: HOLD** at the current head", HEAD, "2026-12-01T11:00:00Z")]}
        ok, why = review.r1_ok(doc, HEAD, anc)
        self.assertFalse(ok)
        self.assertIn("HOLD", why)


class R2(unittest.TestCase):
    """GATE-R2-FROM-REVIEWS: R2 is the latest "R2 PASS"/"R2 FAIL" review or anchored comment on the head; the
    r2-pass/r2-fail labels are display only (a bot flips them hourly)."""

    def test_the_reviewers_r2_lines_are_read(self):
        for line, want in (("R2 FAIL (head %s)" % HEAD, "FAIL"),
                           ("R2 PASS (re-review at %s; previous FAIL 6372521176)" % HEAD, "PASS"),
                           ("**R2 PASS** (delta review at %s; previous PASS 6373588773 at f43138148)" % HEAD, "PASS"),
                           ("Delta R2: PASS @ a0208361", "PASS")):
            self.assertEqual([(v, s) for _, v, s in review.r2_verdicts({"reviews": [rev(line, HEAD)]})], [(want, HEAD)], line)
            # A comment counts only anchored, "@ <sha>" on its first line, as R1 comments (R1 follow-up on #1978).
            anchored = line if "@" in line else line + " @ a0208361"
            got = review.r2_verdicts({"comments": [comment(anchored)]})
            self.assertEqual([v for _, v, _ in got], [want], anchored)
            self.assertTrue(HEAD.startswith(got[0][2]), anchored)

    def test_an_r2_comment_without_an_at_anchor_is_not_a_verdict(self):
        # #1965: the author's note "R2 FAIL addressed. New head <sha> ..." read as a FAIL on the new head.
        for line in ("R2 FAIL addressed. New head a0208361c8, full suites green", "R2 PASS (head %s)" % HEAD):
            self.assertEqual(review.r2_verdicts({"comments": [comment(line)]}), [], line)
        self.assertTrue(review.r2_ok({"comments": [comment("R2 FAIL addressed. New head a0208361c8")],
                                      "reviews": [rev("R2 PASS (head %s)" % HEAD, HEAD)]}, HEAD, anc)[0])

    def test_a_stamp_a_label_note_and_an_r1_are_not_r2_verdicts(self):
        for line in ("<!-- CURSOR_AUTOMATION_ID: x -->\nR2-STAMP: PASS @ a0208361", "R2-STAMP: FAIL @ a0208361",
                     "label r2-pass @ a0208361", "r2 pass @ a0208361", "R2 not yet PASS @ a0208361",
                     "**Prometheus R1: CLEAR** @ `a0208361`", "R2 PASS"):
            doc = {"comments": [comment(line)], "reviews": [rev(line, HEAD)]} if "@" in line else {"comments": [comment(line)]}
            self.assertEqual(review.r2_verdicts(doc), [], line)
        # an APPROVED review is an R1 CLEAR, not an R2 PASS
        self.assertEqual(review.r2_verdicts({"reviews": [rev("lgtm", HEAD, state="APPROVED")]}), [])

    def test_the_latest_r2_on_the_head_decides(self):
        doc = {"reviews": [rev("R2 FAIL (head %s)" % HEAD, HEAD, "2026-12-01T09:00:00Z"),
                           rev("R2 PASS (re-review at %s)" % HEAD, HEAD, "2026-12-01T11:00:00Z")]}
        self.assertTrue(review.r2_ok(doc, HEAD, anc)[0])
        doc["reviews"].append(rev("R2 FAIL (head %s)" % HEAD, HEAD, "2026-12-01T12:00:00Z"))
        ok, why = review.r2_ok(doc, HEAD, anc)
        self.assertFalse(ok)
        self.assertIn("FAIL", why)
        self.assertFalse(review.r2_ok({"reviews": [rev("R2 PASS (head %s)" % OTHER, OTHER)]}, HEAD, anc)[0])
        self.assertFalse(review.r2_ok({}, HEAD, anc)[0])

    def test_an_older_head_counts_only_when_every_later_commit_is_a_develop_merge(self):
        doc = {"reviews": [rev("R2 PASS (head %s)" % OLD, OLD)]}
        self.assertTrue(review.r2_ok(doc, HEAD, anc, develop_merge=lambda c: True, after=lambda s, h: ["m1"])[0])
        self.assertFalse(review.r2_ok(doc, HEAD, anc, develop_merge=lambda c: False, after=lambda s, h: ["code"])[0])

    def test_a_flipped_label_does_not_decide_r2(self):
        # The red case: the bot flipped the label to r2-pass, but the latest R2 review on the head is a FAIL.
        r1 = comment("**Prometheus R1: CLEAR** @ `a0208361`")
        failed = {"isDraft": False, "labels": [{"name": "r2-pass"}], "comments": [r1],
                  "reviews": [rev("R2 FAIL (head %s)" % HEAD, HEAD)]}
        probs = review.check(member(), failed, anc)
        self.assertEqual(len(probs), 1, probs)
        self.assertIn("no R2 PASS", probs[0])
        # ... and the other way round: the label says r2-fail, the latest R2 review on the head passes.
        passed = {"isDraft": False, "labels": [{"name": "r2-fail"}], "comments": [r1],
                  "reviews": [rev("R2 PASS (head %s)" % HEAD, HEAD)]}
        self.assertEqual(review.check(member(), passed, anc), [])
        self.assertEqual(review.check(member("allow_no_r2 = true"), failed, anc), [])


class R2OnFailing1978(unittest.TestCase):
    """R2 FAIL 6378679253 on #1978: who counts, what may open a verdict, ties and carries."""

    def test_an_outside_account_or_a_bot_is_not_a_verdict_for_r1_or_r2(self):
        outside = {"author": {"login": "someone"}, "authorAssociation": "NONE"}
        contributor = {"author": {"login": "someone"}, "authorAssociation": "CONTRIBUTOR"}
        bot = {"author": {"login": "helper[bot]"}, "authorAssociation": "COLLABORATOR"}
        for who in (outside, contributor, bot):
            doc = {"comments": [comment("R2 PASS @ a0208361", who=who), comment("**Atlas R1: CLEAR** @ `a0208361`", who=who)],
                   "reviews": [rev("R2 PASS (head %s)" % HEAD, HEAD, who=who), rev("lgtm", HEAD, state="APPROVED", who=who)]}
            self.assertEqual(review.r2_verdicts(doc), [], who)
            self.assertEqual(review.verdicts(doc), [], who)
        # Owners and members count, as collaborators do; the PR's author is not excluded.
        for assoc in ("OWNER", "MEMBER", "COLLABORATOR"):
            who = {"author": {"login": "reviewer-account"}, "authorAssociation": assoc}
            self.assertTrue(review.r2_ok({"comments": [comment("R2 PASS @ a0208361", who=who)]}, HEAD, anc)[0], assoc)

    def test_a_note_with_a_free_first_word_is_not_a_verdict(self):
        for line in ("Needs R2 PASS @ a0208361", "Awaiting R2 PASS @ a0208361", "No R2 PASS on a0208361 yet",
                     "Without R2 FAIL @ a0208361", "Needs R1 CLEAR @ a0208361", "Awaiting R1: CLEAR @ a0208361"):
            doc = {"comments": [comment(line)], "reviews": [rev(line, HEAD)]}
            self.assertEqual(review.r2_verdicts(doc), [], line)
            self.assertEqual(review.verdicts(doc), [], line)
        for line, want in (("Delta R2 PASS @ a0208361", "PASS"), ("Prometheus R2: FAIL @ a0208361", "FAIL")):
            self.assertEqual([v for _, v, _ in review.r2_verdicts({"comments": [comment(line)]})], [want], line)

    def test_a_failing_verdict_wins_an_exact_time_tie(self):
        t = "2026-12-01T10:00:00Z"
        doc = {"reviews": [rev("R2 FAIL (head %s)" % HEAD, HEAD, t), rev("R2 PASS (head %s)" % HEAD, HEAD, t)]}
        self.assertFalse(review.r2_ok(doc, HEAD, anc)[0])
        doc = {"comments": [comment("**Atlas R1: CLEAR** @ `a0208361`", t), comment("**Talos R1: HOLD** @ `a0208361`", t)]}
        self.assertFalse(review.r1_ok(doc, HEAD, anc)[0])

    def test_a_carry_counts_for_the_sha_after_the_last_at(self):
        carry = ("R2 PASS (6377000001 at 1fe52f8a0) and R1 CLEAR (6377000002 at 1fe52f8a0) carried forward (Atlas) "
                 "@ a0208361c")
        doc = {"comments": [comment(carry)]}
        self.assertEqual([(v, s) for _, v, s in review.r2_verdicts(doc)], [("PASS", "a0208361c")])
        self.assertEqual([(v, s) for _, v, s in review.verdicts(doc)], [("CLEAR", "a0208361c")])
        self.assertTrue(review.r2_ok(doc, HEAD, lambda s, h: h.startswith(s))[0])
        self.assertTrue(review.r1_ok(doc, HEAD, lambda s, h: h.startswith(s))[0])
        self.assertEqual(review.check(member(), {"isDraft": False, **doc}, lambda s, h: h.startswith(s)), [])


class Check(unittest.TestCase):
    def test_a_draft_and_a_member_without_r1_are_refused_unless_overridden(self):
        probs = review.check(member(), {"isDraft": True}, anc)
        self.assertEqual(len(probs), 3)
        self.assertTrue(any("draft" in p for p in probs))
        self.assertTrue(any("no R1 CLEAR" in p for p in probs))
        self.assertTrue(any("no R2 PASS" in p for p in probs))
        self.assertEqual(review.check(member("allow_draft = true\nallow_no_r1 = true\nallow_no_r2 = true"), {"isDraft": True}, anc), [])
        ok_doc = {"isDraft": False, "comments": [comment("**Prometheus R1: CLEAR** @ `a0208361`")],
                  "reviews": [rev("R2 PASS (head %s)" % HEAD, HEAD)]}
        self.assertEqual(review.check(member(), ok_doc, anc), [])


class HidStop(unittest.TestCase):
    def test_a_window_over_the_click_point_is_named(self):
        log = 'PASS x\n  STOP (HID safety): {"at":[1764,457],"error":"another process\'s window is over the point; no event posted","owner":16288,"owner_name":"UserNotificationCenter"}\n'
        r = stages.hid_stop_reason(log)
        self.assertIn("UserNotificationCenter (pid 16288)", r)
        self.assertIn("[1764, 457]", r)
        self.assertNotIn("someone at the machine", r)
        self.assertIn("someone at the machine", stages.hid_stop_reason("  STOP (HID safety): not json\n"))
        self.assertIn("input seen", stages.hid_stop_reason('  STOP (HID safety): {"error":"input seen"}\n'))



class OlderHeadThroughADevelopMerge(unittest.TestCase):
    """#1980 in batch 240: R2 PASS on bd148fedf, then only a merge of develop; the develop commits that merge
    brings in are develop's, not the PR's, so the review still stands for the head (GATE-R2-FIRST-PARENT).
    #1991 R2: the carry holds only for a plain merge of develop: every non-first parent on develop, and the
    merge's tree exactly what git's own merge of its parents gives (no hand resolution, no added code)."""

    def repo(self):
        import subprocess, tempfile
        d = Path(tempfile.mkdtemp())
        def g(*a):
            return subprocess.run(["git", "-C", str(d)] + list(a), capture_output=True, text=True, check=True, encoding="utf-8").stdout.strip()
        g("init", "-q", "-b", "main")
        g("config", "user.email", "t@example.invalid"); g("config", "user.name", "t")
        def commit(name, text, msg):
            (d / name).write_text(text, encoding="utf-8"); g("add", name); g("commit", "-q", "-m", msg); return g("rev-parse", "HEAD")
        commit("f", "base\n", "base")
        g("checkout", "-q", "-b", "dev"); commit("g", "1\n", "d1"); commit("g", "2\n", "d2")
        g("update-ref", "refs/remotes/origin/develop", g("rev-parse", "HEAD"))
        g("checkout", "-q", "main"); g("checkout", "-q", "-b", "pr"); reviewed = commit("f", "pr work\n", "pr work")
        return d, g, commit, reviewed

    def test_only_the_prs_own_commits_after_the_reviewed_head_are_counted(self):
        d, g, commit, reviewed = self.repo()
        g("merge", "-q", "--no-edit", "dev"); head = g("rev-parse", "HEAD")
        after = review.commits_after(d, reviewed, head)
        self.assertEqual(after, [head])
        self.assertTrue(all(review.is_develop_merge(d, c) for c in after))
        commit("f", "more pr work\n", "more pr work")  # a PR commit after the review is still counted
        self.assertEqual(len(review.commits_after(d, reviewed, g("rev-parse", "HEAD"))), 2)

    def test_an_octopus_merge_with_a_side_branch_is_not_a_develop_merge(self):
        d, g, commit, reviewed = self.repo()
        g("checkout", "-q", "-b", "side", "main"); commit("x", "unreviewed\n", "side work")
        g("checkout", "-q", "pr"); g("merge", "-q", "--no-edit", "dev", "side"); head = g("rev-parse", "HEAD")
        self.assertEqual(len(g("rev-list", "--parents", "-n", "1", head).split()), 4)
        self.assertEqual(review.commits_after(d, reviewed, head), [head])
        self.assertFalse(review.is_develop_merge(d, head))

    def test_an_evil_merge_of_develop_is_not_a_develop_merge(self):
        d, g, commit, reviewed = self.repo()
        # Code added inside the merge commit: the tree differs from git's own merge of the parents.
        g("merge", "-q", "--no-commit", "dev"); (d / "h").write_text("added in the merge\n", encoding="utf-8"); g("add", "h")
        g("commit", "-q", "--no-edit"); self.assertFalse(review.is_develop_merge(d, g("rev-parse", "HEAD")))

    def test_a_merge_with_a_hand_resolved_conflict_is_not_a_develop_merge(self):
        d, g, commit, reviewed = self.repo()
        g("checkout", "-q", "dev"); commit("f", "develop's line\n", "d3")
        g("update-ref", "refs/remotes/origin/develop", g("rev-parse", "HEAD")); g("checkout", "-q", "pr")
        import subprocess
        self.assertNotEqual(subprocess.run(["git", "-C", str(d), "merge", "-q", "--no-edit", "dev"], capture_output=True).returncode, 0)
        (d / "f").write_text("resolved by hand\n", encoding="utf-8"); g("add", "f"); g("commit", "-q", "--no-edit")
        self.assertFalse(review.is_develop_merge(d, g("rev-parse", "HEAD")))

if __name__ == "__main__":
    unittest.main()
