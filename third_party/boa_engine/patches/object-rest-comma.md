# Patch: object rest before a trailing comma is a syntax error (`object-rest-comma`)

**Why.** An object literal may end with a trailing comma, including after a spread (`{...rest,}`).
The same source used as a destructuring pattern may not: `{...rest,} = {}` is a SyntaxError.
Boa parsed both as an object literal and dropped the trailing comma from the property list, so
`ObjectLiteral::to_pattern` saw rest as the last property and accepted the assignment, the
`for-in` head, and the `for-of` head. Node throws SyntaxError for those three.

**What.** `ObjectLiteral` records whether the source ended with a comma
(`third_party/boa_ast/src/expression/literal/object.rs`, `with_trailing_comma`). The object
initializer parser sets that flag (`third_party/boa_parser/.../object_initializer/mod.rs`).
`to_pattern` returns `None` when rest is followed by that comma. Every cover-grammar
conversion goes through `to_pattern`, including arrow parameters such as
`({...rest,}) => 0`. Equality of `ObjectLiteral` still ignores the flag, so existing
parser tests that build the expected tree with `ObjectLiteral::new` keep matching a
source that has a trailing comma. Non-test code must not use that `PartialEq` to
decide whether a literal is a valid pattern: two literals that convert differently
still compare equal. Marked `HIWAVE PATCH (object-rest-comma)`.

**Tests.** `crates/sg-engine/src/tests.rs` `object_rest_before_a_comma_is_a_syntax_error`:
assignment, `for-in`, and `for-of` with `{...rest,}` each end `# throw SyntaxError`.
An object literal `{...src,}`, a rest assignment without the comma `({...rest} = {})`,
and a nested rest with a trailing comma and no rest after it `({a: {...rest},} = {a: {}})`
still run.
