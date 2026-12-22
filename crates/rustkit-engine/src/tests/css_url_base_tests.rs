use super::*;

fn abs(css: &str) -> String {
    absolutize_css_urls(css, &Url::parse("https://cdn.example/assets/a.css").unwrap())
}

#[test]
fn relative_urls_resolve_against_the_sheet() {
    assert_eq!(
        abs("@font-face{src:url(font.woff2)}"),
        r#"@font-face{src:url("https://cdn.example/assets/font.woff2")}"#
    );
    assert_eq!(
        abs(r#"a{background:url("../img/x.png")} b{cursor:URL('/c.cur'),auto}"#),
        r#"a{background:url("https://cdn.example/img/x.png")} b{cursor:URL('https://cdn.example/c.cur'),auto}"#
    );
    assert_eq!(
        abs("i{background-image:url( //other.example/y.svg )}"),
        r#"i{background-image:url("https://other.example/y.svg")}"#
    );
}

// WEB-1000 12-04: discord, roblox, miui, newrelic crashed the content
// thread here ("byte index is not a char boundary"): a `u` followed by
// a multi-byte character made the 4-byte `url(` probe slice mid-char.
#[test]
fn a_u_before_multibyte_text_does_not_panic() {
    for css in [
        "a{content:\"x\"}u\u{e9}\u{20ac}",
        "/*\u{fc}*/ b{font-family:u\u{e9}\u{20ac}x}",
        "Ub\u{1F600}",
    ] {
        assert_eq!(abs(css), css, "{css}");
    }
    assert_eq!(
        abs("i{background:url(\u{e9}t\u{e9}.png)} u\u{e9}\u{20ac}"),
        "i{background:url(\"https://cdn.example/assets/%C3%A9t%C3%A9.png\")} u\u{e9}\u{20ac}"
    );
}

// WEB-1000 12-04 (discord): `url("..._Background%20(3)%20(1).png")` closed at its first `)`, was rewritten
// as an unquoted URL, and left stray quotes that swallowed the rules after it in a 2.6 MB sheet.
#[test]
fn a_quoted_url_with_parentheses_is_one_argument() {
    assert_eq!(
        abs(r#"a{background:url("img/bg%20(3)%20(1).png");color:red} b{c:d}"#),
        r#"a{background:url("https://cdn.example/assets/img/bg%20(3)%20(1).png");color:red} b{c:d}"#
    );
    assert_eq!(
        abs("a{background:url( 'x(1).png' )} b{c:d}"),
        r#"a{background:url('https://cdn.example/assets/x(1).png')} b{c:d}"#
    );
    // An unquoted URL still ends at the first `)`.
    assert_eq!(abs("a{background:url(x.png) no-repeat}"), r#"a{background:url("https://cdn.example/assets/x.png") no-repeat}"#);
}

#[test]
fn absolute_data_fragment_comments_and_strings_are_left_alone() {
    for css in [
        "a{background:url(https://x.example/a.png)}",
        "a{background:url(data:image/png;base64,AAAA)}",
        "a{filter:url(#blur)}",
        "/* url(nope.png) */ a{}",
        r#"a::after{content:"url(nope.png)"}"#,
        "a{--my-url(x):1}",
    ] {
        assert_eq!(abs(css), css, "{css}");
    }
}

#[test]
fn an_unterminated_url_does_not_panic_or_loop() {
    assert_eq!(abs("a{background:url(x.png"), "a{background:url(x.png");
}
