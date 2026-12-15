# Patch: `parseInt` of a long digit string is rounded once (`parseint-precision`)

**Why.** `from_js_str_radix` (`src/builtins/number/globals.rs`) parsed a string that does not fit
its exact u64 path (more than 16 digits, or a radix above 16) by accumulating
`result * radix + digit` in f64, rounding at every step. Step 14 of `parseInt` requires the exact
value for radixes 2, 4, 8, 10, 16 and 32 (beyond 20 significant digits radix 10 may zero the rest).
`parseInt("18446462598732840000")` was 18446462598732839000 (Chrome 148: 18446462598732840000),
and JetStream's OfflineAssembler, which parses its constants back with `Number.parseInt`, failed
its own output check in the page (stress run of batch 151's parity-capture, `--skip WSL`).

**What.** Marked `HIWAVE PATCH (parseint-precision)`; only strings past the u64 path change:
- radix 10: the standard library's correctly rounded decimal parse of the digits;
- radixes 2, 4, 8, 16, 32: the leading 120 bits exactly, a sticky bit for the rest, one rounding
  (`u128 as f64` rounds to nearest, ties to even) and an exact power-of-two scale;
- other radixes (approximation allowed): V8's own approximation (32-bit parts, then
  `result * multiplier + part` in f64), so a long base-36 string reads as Chrome reads it.
  Chrome for Testing 148 itself is that approximation, not exact: `parseInt('16zl2p4ri3kv4vdmo', 36)`
  is 9.503632606791925e+24 there (exact rounding: ...927e+24; a newer V8 in Node 25 rounds
  exactly). Pinned with seven other long base-3/7/36 strings.

**Pin.** `crates/rustkit-js/tests/parse_int_precision.rs`: 10 groups of cases from Chrome for
Testing 148.0.7778.216 (`tools/parity_oracle/parseint_cases.json`): OfflineAssembler's constant,
values past 2^53, more than 20 digits, halfway ties, overflow to Infinity, long hex/binary/octal/
base-32 strings with ties, base 3/20/36, and short values that must not change.
