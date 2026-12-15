# Patch: a sticky regex tries one position (`regex-sticky`)

**What.** `RegExpBuiltinExec` (`src/builtins/regexp/mod.rs`) emulated the `y` flag by searching
from `lastIndex` and rejecting a match that started later, so a failing sticky match searched the
rest of the string (and `split`, whose splitter is sticky, was quadratic). It now calls
`find_at_ucs2`/`find_at_utf16`, added to the vendored regress (`third_party/regress/PATCHES.md`),
which make one attempt at `lastIndex`. The start check after it stays. Marked
`HIWAVE PATCH (regex-sticky)`.

The same PR enables regress's start-anchored shortcut under its `utf16` feature
(`regex-anchored`, in the vendored regress): a failing `/^x/` no longer scans the string. That was
the cause of OfflineAssembler's ~430x against V8's interpreter; the per-site literal cache
(`regex-literal-cache`, above) had removed the compile cost but not this.

Pin: `crates/rustkit-js/tests/regex_anchor_sticky.rs`: 200 failing `^` and sticky matches against
a 1M-character string (one-byte and two-byte) within 250 ms (1.0-2.0 s before), `split` of 100k
characters within 1 s (5.7 s before), and 18 cases from Chrome for Testing 148.0.7778.216
(`tools/parity_oracle/regex_anchor_sticky_cases.json`: anchoring with `g`, `m`, alternatives,
lookaround; sticky with `^`, `g`, empty matches, captures, lookbehind, two-byte and astral input,
past the end; `split`; a sticky tokenizer loop).
