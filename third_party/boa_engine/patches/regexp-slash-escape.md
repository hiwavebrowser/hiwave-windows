# Patch: regexp source keeps an identity-escaped slash (`regexp-slash-escape`)

**Why.** `EscapeRegExpPattern` escaped every `/` in `[[OriginalSource]]`. The lexer keeps `\/` in
the pattern body, so `/a\/b/.source` became `a\\/b`. That is a different pattern: an escaped
backslash followed by `/`. Two test262 cases,
`language/literals/regexp/S7.8.5_A1.4_T2.js` and `S7.8.5_A2.4_T2.js`, assert that
`eval("/" + "\\" + ch + "/").source` equals `"\\" + ch`. For `ch` = `/` the assertion throws.

**What.** `escape_pattern` in `src/builtins/regexp/mod.rs` tracks whether the current code point
follows an unescaped backslash. An already escaped `/` stays `\/`. A `/` after an escaped
backslash is still escaped: `new RegExp("\\\\/").source` is `\\\/`. A `/` inside a character
class stays `/` unless the `v` flag is set. A backslash followed by a line terminator becomes
`\n`, `\r`, `\u2028`, or `\u2029`, so the source still parses as a literal. The empty pattern
stays `(?:)`. Marked `HIWAVE PATCH (regexp-slash-escape)`.

**Tests.** `crates/sg-engine/src/tests.rs`:
`regexp_identity_escape_of_slash_keeps_source` (red before the patch) and
`regexp_source_escapes_slash_only_when_needed`.
