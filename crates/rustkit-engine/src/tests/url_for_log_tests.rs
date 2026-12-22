use super::url_for_log;

#[test]
fn a_url_on_an_info_line_is_scheme_host_and_path() {
    let s = "a6-secret";
    let u = |t: &str| url::Url::parse(t).unwrap();
    assert_eq!(url_for_log(&u(&format!("https://u:{s}@a.test:8080/p/q?t={s}#{s}"))), "https://a.test:8080/p/q");
    assert_eq!(url_for_log(&u(&format!("data:text/html,<p>{s}</p>"))), "data:text/html");
    assert_eq!(url_for_log(&u("about:blank")), "about:blank");
}
