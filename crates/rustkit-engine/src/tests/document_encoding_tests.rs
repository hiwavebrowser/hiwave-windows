use super::*;
use std::io::{Read, Write};

fn serve(routes: Vec<(&'static str, String, Vec<u8>)>) -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 8192];
            let n = stream.read(&mut buf).unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).to_string();
            let path = head.split_whitespace().nth(1).unwrap_or("").to_string();
            let (ctype, body) = routes
                .iter()
                .find(|(p, _, _)| *p == path)
                .map(|(_, c, b)| (c.clone(), b.clone()))
                .unwrap_or(("text/plain".into(), Vec::new()));
            // A path under /e403/ answers 403, the rest 200.
            let status = if path.starts_with("/e403/") { "403 Forbidden" } else { "200 OK" };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(&body);
        }
    });
    port
}

fn page(head: &[u8], text: &[u8]) -> Vec<u8> {
    let mut b = b"<!doctype html><html><head>".to_vec();
    b.extend_from_slice(head);
    b.extend_from_slice(b"</head><body><p id=t>");
    b.extend_from_slice(text);
    b.extend_from_slice(b"</p></body></html>");
    b
}

fn text_of(port: u16, path: &str) -> String {
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 })
        .expect("view");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(engine.load_url(view, Url::parse(&format!("http://127.0.0.1:{port}{path}")).unwrap()))
        .expect("a document that is not UTF-8 must load");
    let out = engine.execute_script(view, "document.getElementById('t').textContent").unwrap();
    out.strip_prefix("String(\"").and_then(|o| o.strip_suffix("\")")).unwrap_or(&out).to_string()
}

// "Привет" in windows-1251, and "中文" in GBK.
const CP1251: &[u8] = &[0xCF, 0xF0, 0xE8, 0xE2, 0xE5, 0xF2];
const GBK: &[u8] = &[0xD6, 0xD0, 0xCE, 0xC4];

#[test]
fn a_meta_charset_in_the_first_1024_bytes_decodes_the_document() {
    let port = serve(vec![
        ("/meta", "text/html".into(), page(b"<meta charset=\"windows-1251\">", CP1251)),
        (
            "/equiv",
            "text/html".into(),
            page(b"<meta http-equiv=\"Content-Type\" content=\"text/html; charset=windows-1251\">", CP1251),
        ),
    ]);
    assert_eq!(text_of(port, "/meta"), "Привет");
    assert_eq!(text_of(port, "/equiv"), "Привет");
}

#[test]
fn the_content_type_charset_decodes_the_document_and_beats_the_meta() {
    let port = serve(vec![
        ("/gbk", "text/html; charset=GBK".into(), page(b"", GBK)),
        // The header wins over a <meta> that says otherwise.
        ("/both", "text/html; charset=gbk".into(), page(b"<meta charset=\"windows-1251\">", GBK)),
    ]);
    assert_eq!(text_of(port, "/gbk"), "中文");
    assert_eq!(text_of(port, "/both"), "中文");
}

/// A server's error page is shown as the page, so it is decoded the same
/// way. Chrome for Testing 148.0.7778.216, status 403, body
/// `<p id=p>Acc\xe8s refus\xe9 caf\xe9</p>`: "Accès refusé café" with the
/// charset in the header, in a <meta>, and with no declaration (Talos,
/// 12-05). The strict UTF-8 read made the body '' and failed the load.
#[test]
fn an_error_page_that_is_not_utf8_is_decoded_like_any_document() {
    let body = b"Acc\xe8s refus\xe9 caf\xe9";
    let port = serve(vec![
        ("/e403/header", "text/html; charset=windows-1252".into(), page(b"", body)),
        ("/e403/meta", "text/html".into(), page(b"<meta charset=windows-1252>", body)),
        ("/e403/bare", "text/html".into(), page(b"", body)),
    ]);
    for path in ["/e403/header", "/e403/meta", "/e403/bare"] {
        assert_eq!(text_of(port, path), "Accès refusé café", "{path}");
    }
}

#[test]
fn an_error_response_with_no_body_still_fails_the_navigation() {
    let port = serve(vec![("/e403/empty", "text/html".into(), Vec::new())]);
    let mut engine = Engine::new(EngineConfig::default()).expect("engine");
    let view = engine
        .create_headless_view(Bounds { x: 0, y: 0, width: 200, height: 100 })
        .expect("view");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    assert!(rt
        .block_on(engine.load_url(view, Url::parse(&format!("http://127.0.0.1:{port}/e403/empty")).unwrap()))
        .is_err());
}

#[test]
fn an_undeclared_document_that_is_not_utf8_loads_as_windows_1252() {
    // No BOM, header charset or meta: Chrome for Testing 148.0.7778.216
    // decodes it as windows-1252 (characterSet "windows-1252", text "café").
    let port = serve(vec![("/bare", "text/html".into(), page(b"", b"caf\xE9"))]);
    assert_eq!(text_of(port, "/bare"), "café");
}
