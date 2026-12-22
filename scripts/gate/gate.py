#!/usr/bin/env python3
"""The batch gate (GATE-TOOL): one config file per batch, everything carried from the fixed store.

    gate.py stages     <config>                  the stages this batch runs (its tier: light or full)
    gate.py preflight  <config> [--offline]      every input, the checkout, the PR heads, the dry-run merge,
                                                 a deps/*.o + stale incremental prune, the disk floor.
                                                 --offline skips the GitHub API checks (labels, reviews), not the
                                                 heads: pull/N/head must still be the batch file's head (or, for
                                                 a member with `gated_head = true`, a later head it leads to)
    gate.py run        <config> [--offline] [--from STAGE] [--dry] [--lanes]
                                                 preflight, then the stages in order; stops on the first red.
                                                 Rerunning resumes after the last green stage of this run dir.
                                                 --lanes: the crate suites, the capture stages and test262 side
                                                 by side (lanes.py); off by default
    gate.py alarm      <run dir>                 block until a line needs a person (RED, STOP, HELD, INVALID,
                                                 NOTE-JUDGE, GATE DONE); run it in the background, re-arm after
    gate.py timing     <run dir>                 where the time went: per stage wall, run, load / lock / HID waits
    gate.py known      <run dir> | --diff A B    publish the run's known failures (per OS) / diff two lists
    gate.py replay     <config> <site> [--member PR]
                                                 settle an A/B mover offline (rule 12): capture the site's HAR once
                                                 into the store, replay base x2 and head x2 (and a member's bin)
    gate.py logsearch  PATTERN FILE... [--fail-on-hit]
                                                 count a pattern in engine logs; a file with no engine log line
                                                 at all is BLIND (exit 3): it cannot show a hit (logsearch.py)
    gate.py bank       <config>                  after a green run: store this batch's candidate bin, WPT
                                                 last-run, test262 runner and board work as batch<N> baselines,
                                                 and the run's rulings file beside them

Rulings (rulings.py, docs/GATES.md): <store>/rulings/batch<N>.toml, keyed to the config digest, read on every stage.

<config> is a path, or a batch number (the store's batches/batch<N>.toml). Config format: config.py.
Store layout: store.py. Stages and their tiers: stages.py.
"""
from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import alarm  # noqa: E402
import config  # noqa: E402
import known  # noqa: E402
import lanes  # noqa: E402
import logsearch  # noqa: E402
import runner  # noqa: E402
import stages  # noqa: E402
from store import Store, os_name  # noqa: E402


def open_batch(arg: str, store: Store):
    p = Path(arg)
    if not p.exists() and arg.isdigit():
        p = store.config(int(arg))
    return config.load(p)


def make_ctx(args, store):
    b = open_batch(args.config, store)
    ctx = runner.Ctx(b, store, Path(args.run_dir) if getattr(args, "run_dir", None) else store.run_dir(b.number), dry=getattr(args, "dry", False))
    ctx.offline = getattr(args, "offline", False)
    return ctx


def cmd_stages(args, store):
    b = open_batch(args.config, store)
    print("batch %d tier %s (%s)" % (b.number, b.tier, ", ".join("#%d %s" % (m.pr, m.tier) for m in b.members)))
    for name, tier, _ in stages.stages(b):
        print("  %-12s %-6s %s" % (name, tier, (lanes.lane_of(name) or "") if getattr(args, "lanes", False) else ""))
    return 0


def cmd_preflight(args, store):
    ctx = make_ctx(args, store)
    ctx.log("PREFLIGHT batch %d tier %s config %s run dir %s" % (ctx.batch.number, ctx.batch.tier, ctx.batch.digest, ctx.dir))
    probs = stages.preflight(ctx)
    for p in probs:
        ctx.note("PREFLIGHT: " + p)
        print("PREFLIGHT:", p)
    ctx.log("PREFLIGHT %s" % ("OK" if not probs else "STOP (%d problems)" % len(probs)))
    print("preflight", "OK" if not probs else "STOP")
    return 0 if not probs else 1


def make_step(st: dict, b, config_arg: str):
    """The gate's one-stage step over the run state `st`: `step(ctx, name, fn) -> bool`."""
    def step(c, name, fn) -> bool:
        """One stage on Ctx `c` (the run's, or a lane's copy of it): True = green or already done."""
        if name in st["done"]:
            c.log("skip %s (done in this run dir)" % name)
            return True
        if name != "merge" and runner.disk_free_gb(c.wt) < b.disk_floor_gb:
            if not c.lane:  # never under a lane: another lane's cargo may be writing the target dir
                runner.prune_target(c.target, 3 * 3600, c.note)
            if runner.disk_free_gb(c.wt) < b.disk_floor_gb:
                c.log("STOP disk: %d GB free < %d before %s%s" % (runner.disk_free_gb(c.wt), b.disk_floor_gb, name, "" if c.lane else " (after a prune)"))
                c.save(st)
                return False
        ok = c.timed(name, fn)
        if not ok and c.cut:
            c.log("lane stopped at %s (another lane went red); %s is not done" % (name, name))
            return False
        if not ok:
            c.log("RED %s; GATE STOP (resume: gate.py run %s %s)" % (name, config_arg, "--lanes" if c.lane else "--from " + name))
            c.save(st)
            return False
        c.mark_done(st, name)
        c.log("DONE %s" % name)
        return True
    return step


def cmd_run(args, store):
    ctx = make_ctx(args, store)
    b = ctx.batch
    ctx.log("GATE START batch %d tier %s config %s" % (b.number, b.tier, b.digest))
    # resuming at a stage after merge (--from X, or a plain rerun with merge done): HEAD is the candidate
    ctx.resume_after_merge = args.from_stage != "merge" and "merge" in ctx.state().get("done", [])
    probs = stages.preflight(ctx)
    if probs:
        for p in probs:
            ctx.note("PREFLIGHT: " + p)
        ctx.log("STOP preflight: %d problems" % len(probs))
        return 1
    st = ctx.state()
    st["config"] = b.digest
    todo = stages.stages(b)
    if ctx.dry:  # preflight only, then the plan: merges and stages touch the checkout, so a dry run runs none
        ctx.log("DRY: would run %s" % " ".join(n for n, _, _ in todo if n not in st["done"]))
        if args.lanes:
            ctx.log("DRY lanes: %s" % lanes.plan_text(lanes.split([s for s in todo if s[0] not in st["done"]])[1]))
        return 0
    names = [n for n, _, _ in todo]
    if args.from_stage:
        if args.from_stage not in names:
            print("no stage %s (have %s)" % (args.from_stage, names))
            return 2
        todo = todo[names.index(args.from_stage):]
        st["done"] = [d for d in st["done"] if d not in names[names.index(args.from_stage):]]
    step = make_step(st, b, args.config)
    before, side, after = lanes.split(todo) if args.lanes else (todo, {}, [])
    for name, tier, fn in before:
        if not step(ctx, name, fn):
            return 1
    if side and not lanes.run(ctx, side, st, step):
        ctx.save(st)
        return 1
    for name, tier, fn in after:
        if not step(ctx, name, fn):
            return 1
    head = subprocess.run(["git", "-C", str(ctx.wt), "rev-parse", "HEAD", "HEAD^{tree}"], capture_output=True, text=True, encoding="utf-8").stdout.split()
    data = known.collect(ctx.dir, os_name(), b.number, head[0] if head else "", head[1] if len(head) > 1 else "")
    for p in known.publish(data, ctx.dir, store):
        ctx.note("known failures -> %s" % p)
    (ctx.dir / "summary.json").write_text(json.dumps({"batch": b.number, "tier": b.tier, "candidate": data["candidate"], "tree": data["tree"],
                                                      "stages": st["done"]}, indent=1), encoding="utf-8")
    ctx.log("GATE DONE batch %d candidate %s tree %s%s" % (b.number, data["candidate"][:8], data["tree"][:8],
                                                         stages.accepted_summary(b, ctx.dir)))
    return 0


def cmd_alarm(args, store):
    for line in alarm.watch(Path(args.run_dir)):
        print(line)
    return 0


def cmd_timing(args, store):
    print(runner.timing_summary(Path(args.run_dir)))
    return 0


def cmd_known(args, store):
    if args.diff:
        a, b = (json.loads(Path(p).read_text(encoding="utf-8")) for p in args.diff)
        lines = known.diff(a, b)
        print("\n".join(lines) or "no difference")
        return 1 if lines else 0
    run = Path(args.run_dir)
    s = json.loads((run / "summary.json").read_text(encoding="utf-8")) if (run / "summary.json").exists() else {}
    data = known.collect(run, os_name(), int(s.get("batch", 0)), s.get("candidate", ""), s.get("tree", ""))
    for p in known.publish(data, run, store):
        print(p)
    return 0


def cmd_replay(args, store):
    """Rule 12: settle an A/B mover on offline replay. One live HAR capture with the base arm into the
    store (site-specific, never in git), then base x2 and head x2 (and a member's bin x2) through the
    replay server. Identical frames = a live variant, not a mover."""
    ctx = make_ctx(args, store)
    b, site = ctx.batch, args.site
    url = [s["url"] for s in json.loads((ctx.wt / "websuite/realsite-top20.json").read_text(encoding="utf-8"))["sites"] if s["id"] == site][0]
    base = store.bank(b.previous) / "parity-capture"
    head = ctx.dir / "bins/parity-capture"
    hdir = store.har(site) / ("batch%d" % b.number)
    hdir.mkdir(parents=True, exist_ok=True)
    har = hdir / "rustkit.har.gz"
    if not har.exists():
        ctx.wait_lock("replay-" + site)
        ctx.wait_load("replay-" + site)
        raw = hdir / "raw.har"
        subprocess.run([str(base), "--url", url, "--width", "1280", "--height", "800", "--timeout-ms", "30000", "--dump-har", str(raw)],
                       capture_output=True, text=True, timeout=180, encoding="utf-8")
        sys.path.insert(0, str(ctx.wt / "scripts"))
        import realsite_har
        st = realsite_har.archive_inputs(hdir, "rustkit", raw, 50 * 1024 * 1024)
        ctx.note("replay %s: HAR archived in the store: %s" % (site, {k: st.get(k) for k in ("har_gz_bytes", "entries", "error")}))
    arms = [("base", base), ("head", head)]
    if args.member:
        arms.append(("pc-after%d" % args.member, ctx.dir / "bins" / ("pc-after%d" % args.member)))
    frames, cuts = {}, {}
    for arm, binary in arms:
        for k in (1, 2):
            out = ctx.dir / "replay" / site / ("%s%d" % (arm, k))
            subprocess.run([sys.executable, "scripts/realsite_har.py", "replay", "--har", str(har), "--capture-bin", str(binary),
                            "--out", str(out), "--server", str(store.replay_server)], cwd=str(ctx.wt), capture_output=True, text=True, encoding="utf-8")
            f = out / "rustkit.ppm"
            frames[(arm, k)] = stages.sha1(f)[:12] if f.exists() else "MISSING"
            cuts[(arm, k)] = stages.capture_settle.dir_cut_reason(out)
            ctx.note("replay %s %s%d: frame %s%s" % (site, arm, k, frames[(arm, k)],
                                                    " (NOT COMPARABLE: %s)" % cuts[(arm, k)] if cuts[(arm, k)] else ""))
    same, line = stages.replay_verdict(site, frames, cuts)
    ctx.log(line)
    print("identical" if same else json.dumps({"%s%d" % k: v for k, v in frames.items()}))
    return 0 if same else 1


def cmd_bank(args, store):
    ctx = make_ctx(args, store)
    b = ctx.batch
    st = ctx.state()
    want = [n for n, _, _ in stages.stages(b)]
    if [n for n in want if n not in st.get("done", [])]:
        print("not every stage is green in %s: %s" % (ctx.dir, [n for n in want if n not in st.get("done", [])]))
        return 1
    import rulings
    rp = rulings.path_for(store.root, ctx.dir, b.number)
    try:
        ruled = rulings.load(rp, b.digest)
    except rulings.RulingsError as e:
        print("not banked: %s" % e)
        return 1
    dst = store.bank(b.number)
    dst.mkdir(parents=True, exist_ok=True)
    if ruled:   # the ruled movers are now in this bank's baselines: keep the reasons beside them
        shutil.copy2(rp, dst / "rulings.toml")
        ctx.note("bank: %d ruling(s) from %s kept as rulings.toml" % (len(ruled), rp))
    for src, name in ((ctx.dir / "bins/parity-capture", "parity-capture"), (ctx.dir / "wpt.json", "wpt.json"),
                      (ctx.dir / "bins/test262-runner", "test262-runner")):
        if src.exists():
            shutil.copy2(src, dst / name)
    if (ctx.dir / "board-work").is_dir():
        shutil.rmtree(dst / "board-work", ignore_errors=True)
        subprocess.run(["cp", "-cR", str(ctx.dir / "board-work"), str(dst / "board-work")], check=False)
        if not (dst / "board-work").exists():
            shutil.copytree(ctx.dir / "board-work", dst / "board-work")
    # A light batch makes no WPT / test262 / board outputs: carry the previous bank's forward (clones), and say so,
    # so the next full batch compares against the last full one.
    prev = store.bank(b.previous)
    for name in ("wpt.json", "test262-runner", "board-work"):
        if not (dst / name).exists() and (prev / name).exists():
            subprocess.run(["cp", "-cR", str(prev / name), str(dst / name)], check=False)
            if not (dst / name).exists():
                (shutil.copytree if (prev / name).is_dir() else shutil.copy2)(prev / name, dst / name)
            (dst / (name + ".from")).write_text("batch%d\n" % b.previous, encoding="utf-8")
            ctx.note("bank: %s carried from batch%d (this batch did not produce it)" % (name, b.previous))
    ctx.log("BANKED batch %d -> %s: %s" % (b.number, dst, sorted(p.name for p in dst.iterdir())))
    return 0


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("--store", help="the store root (default HIWAVE_GATE_STORE or ~/Library/Application Support/hiwave/gate-store)")
    sub = ap.add_subparsers(dest="cmd", required=True)
    for name in ("stages", "preflight", "run", "replay", "bank"):
        p = sub.add_parser(name)
        p.add_argument("config")
        p.add_argument("--run-dir")
        p.add_argument("--offline", action="store_true", help="skip the GitHub API checks (live head, labels, reviews); the merge stage still fetches pull/N/head and needs it to be the batch file's head")
        if name == "run":
            p.add_argument("--from", dest="from_stage")
            p.add_argument("--dry", action="store_true", help="preflight and the stage plan; run no stage")
        if name in ("run", "stages"):
            p.add_argument("--lanes", action="store_true", help="run the crate suites, the capture stages and test262 side by side (lanes.py)")
        if name == "replay":
            p.add_argument("site")
            p.add_argument("--member", type=int)
    for name in ("alarm", "timing"):
        sub.add_parser(name).add_argument("run_dir")
    ls = sub.add_parser("logsearch")
    ls.add_argument("pattern")
    ls.add_argument("files", nargs="+")
    ls.add_argument("--fail-on-hit", action="store_true")
    k = sub.add_parser("known")
    k.add_argument("run_dir", nargs="?")
    k.add_argument("--diff", nargs=2, metavar=("A", "B"))
    args = ap.parse_args(argv)
    if args.cmd == "logsearch":
        return logsearch.run(args.pattern, args.files, args.fail_on_hit)
    store = Store(Path(args.store) if args.store else None)
    return {"stages": cmd_stages, "preflight": cmd_preflight, "run": cmd_run, "alarm": cmd_alarm, "timing": cmd_timing,
            "known": cmd_known, "replay": cmd_replay, "bank": cmd_bank}[args.cmd](args, store)


if __name__ == "__main__":
    sys.exit(main())
