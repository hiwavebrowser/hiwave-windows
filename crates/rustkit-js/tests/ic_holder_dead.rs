//! IC-HOLDER-WEAK (#1578 R1 nit 1, Prometheus): a prototype entry whose holder shape DIES while the
//! receiver's shape lives must miss and read afresh, in the PIC entry and in the mono fast path. A
//! read site caches `o.x` found on `o`'s prototype `P` (holder = P's shape, `x`'s slot); P changes
//! shape so `x` moves; a collection frees the old shape; P changes shape again right after, so its
//! new shape may land on the freed address; every read must still return the new value.
//!
//! LIMIT, stated plainly: this pins the behaviour (a dead holder's entry never yields a wrong
//! value), but it does not prove the weak check is what keeps it so. With the epoch/weak check
//! disabled (the address compare trusted across collections) the test still passed on a Linux lane machine: the
//! allocator did not hand the freed address to P's next shape in 20 attempts, and that cannot be
//! forced from a test. The check's soundness rests on the invariant written at `Holder::valid` and
//! `mono_holder_alive` (any collection bumps the epoch before it frees anything).
//!
//! Boa's Context directly, so the collection runs between the reads. Runs in
//! `cargo test -p rustkit-js` (CI and the batch).

use boa_engine::{Context, JsValue, Source, js_string};

fn eval(context: &mut Context, src: &str) -> JsValue {
    context.eval(Source::from_bytes(src.as_bytes())).unwrap()
}

#[test]
fn a_prototype_entry_whose_holder_died_misses_and_reads_afresh() {
    // Several attempts at the dangerous case: P's NEW shape landing on the dead holder's address
    // (the allocator reuses a just-freed block of the same size first). Every attempt must read the
    // right value. (An address compare trusted across collections did NOT fail it on a Linux lane machine: see
    // the LIMIT note above.)
    let mut wrong = Vec::new();
    for attempt in 0..20 {
        let mut context = Context::default();
        // Warm the site on the prototype slot: x is P's second property (S1 = {a, x}).
        eval(
            &mut context,
            "var P = { a: 'a', x: 'old' }; var o = Object.create(P); \
             function rd(q) { return q.x; } for (var i = 0; i < 200; i++) rd(o);",
        );
        // S2: `a` goes, x moves to the first slot. S1 is now named only by the cache's weak.
        eval(&mut context, "delete P.a; P.x = 'new'; 1");
        boa_gc::force_collect();
        boa_gc::force_collect();
        // S3, made right after S1 was freed: likely at S1's address, with x NOT in S1's slot.
        let got = eval(
            &mut context,
            "P.c = 'c'; var r = []; for (var k = 0; k < 20; k++) r.push(rd(o)); r.join('|')",
        );
        let want = vec!["new"; 20].join("|");
        if got != JsValue::from(js_string!(want.as_str())) {
            wrong.push(format!("attempt {attempt}: {}", got.display()));
        }
    }
    assert!(
        wrong.is_empty(),
        "reads through a dead holder's entry:\n{}",
        wrong.join("\n")
    );
}
