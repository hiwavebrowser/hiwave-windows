# Patch: escaped get and set are class field names (`escaped-get-set-fields`)

**Why.** Spec `FieldDefinition` uses `PropertyName`, and `PropertyName` uses `IdentifierName`, so
`g\u0065t` and `s\u0065t` are valid field names. A line terminator then inserts the semicolon
before the next class element. The earlier `escaped-class-modifiers` patch kept a SyntaxError for
an escaped `get`/`set` before another element name, matching Chrome for Testing 148. Chrome
159.0.8154.108 and test262 accept that ASI. Node v22.20.0 still throws SyntaxError, so Node is
not the oracle here.

**What.** In `ClassElement::parse` (`boa_parser/.../hoistable/class_decl/mod.rs`) the escaped
`get`/`set` early error is gone. Those tokens fall through to the field or method name arm.
Unescaped `get`/`set` still start a getter or setter. `g\u0065t value() {}` on one line stays a
SyntaxError because no `;` separates the two elements. `g\u0065t a() {}` stays a SyntaxError:
the escaped name is not the getter keyword.

**Tests.** `crates/sg-engine/src/tests.rs`:
`escaped_get_and_set_are_class_field_names_across_asi` and
`escaped_get_is_not_the_getter_keyword_and_same_line_method_stays_syntax_error`.
test262 pin `2e58f87d8`: the 40 `escaped-get-field-asi-*` and `escaped-set-field-asi-*` runs
that failed with "keyword must not contain escaped characters".
