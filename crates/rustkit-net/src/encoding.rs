//! Character encoding of HTML documents (HTML Living Standard §13.2.3,
//! "Determining the character encoding"; labels and decoders from the WHATWG
//! Encoding Standard via `encoding_rs`).
//!
//! The order, as Chrome applies it to a navigation:
//! 1. a byte order mark;
//! 2. the `charset` parameter of the Content-Type header;
//! 3. the prescan: the first `<meta charset>` or `<meta http-equiv=content-type
//!    content="...charset=...">` anywhere in the document. The spec's prescan
//!    reads 1024 bytes, but Chrome also honours a later one (after a long <head>,
//!    or inside <body>) by re-decoding; decoding once with it gives the same text;
//! 4. UTF-8 when the bytes are valid UTF-8 (Chrome's detector picks UTF-8 for
//!    such bytes), otherwise windows-1252 (the default for an en-US user).
//!    Chrome runs a content detector here (undeclared Cyrillic windows-1251
//!    text reads as windows-1251); that is row CHARSET-DETECTOR.
//!
//! A UTF-16 label found by the prescan means UTF-8, and `x-user-defined`
//! means windows-1252 (§13.2.3.2 step "get an attribute" outcome rules).

use encoding_rs::{Encoding, UTF_8, WINDOWS_1252};

/// Decode an HTML document. Malformed byte sequences become U+FFFD; this
/// never fails.
pub fn decode_html(bytes: &[u8], content_type: Option<&str>) -> (String, &'static Encoding) {
    let enc = sniff(bytes, content_type);
    // `decode` strips a BOM and, as the standard requires, lets a BOM override `enc`.
    let (text, used, _) = enc.decode(bytes);
    (text.into_owned(), used)
}

/// The encoding [`decode_html`] would use.
pub fn sniff(bytes: &[u8], content_type: Option<&str>) -> &'static Encoding {
    if let Some((enc, _)) = Encoding::for_bom(bytes) {
        return enc;
    }
    if let Some(enc) = content_type.and_then(charset_param).and_then(|l| Encoding::for_label(l.as_bytes())) {
        return enc;
    }
    if let Some(enc) = prescan(bytes) {
        return enc;
    }
    if std::str::from_utf8(bytes).is_ok() {
        UTF_8
    } else {
        WINDOWS_1252
    }
}

/// The `charset` parameter of a Content-Type value, unquoted.
fn charset_param(ct: &str) -> Option<&str> {
    ct.split(';').skip(1).find_map(|p| {
        let (k, v) = p.split_once('=')?;
        k.trim()
            .eq_ignore_ascii_case("charset")
            .then(|| v.trim().trim_matches(|c| c == '"' || c == '\''))
            .filter(|v| !v.is_empty())
    })
}

/// The prescan (§13.2.3.2), reduced to what decides the outcome: each
/// `<meta` tag's attributes; comments are skipped, other tags are passed over with
/// their attributes, and raw-text elements with their content.
fn prescan(head: &[u8]) -> Option<&'static Encoding> {
    let mut i = 0;
    while i < head.len() {
        if head[i..].starts_with(b"<!--") {
            i = find(head, i + 4, b"-->").map_or(head.len(), |e| e + 3);
            continue;
        }
        if head[i] == b'<'
            && head.len() > i + 5
            && head[i + 1..i + 5].eq_ignore_ascii_case(b"meta")
            && matches!(head[i + 5], b' ' | b'\t' | b'\n' | b'\x0c' | b'\r' | b'/')
        {
            let mut j = i + 5;
            let (mut http_equiv_ct, mut content_charset, mut charset) = (false, None, None);
            while let Some((name, value, next)) = attribute(head, j) {
                j = next;
                match name.as_slice() {
                    b"http-equiv" => http_equiv_ct |= value.eq_ignore_ascii_case(b"content-type"),
                    b"content" if content_charset.is_none() => {
                        content_charset = charset_from_content(&value);
                    }
                    b"charset" if charset.is_none() => charset = Some(value),
                    _ => {}
                }
            }
            let label = charset.or(if http_equiv_ct { content_charset } else { None });
            if let Some(enc) = label.and_then(|l| Encoding::for_label(&l)) {
                return Some(prescan_outcome(enc));
            }
            i = j;
            continue;
        }
        // Any other start tag: pass over its attributes (a quoted value may hold `<meta`), and
        // over the whole content of a raw-text element, where Chrome's tokenizer sees no tags.
        if head[i] == b'<' && head.get(i + 1).is_some_and(u8::is_ascii_alphabetic) {
            let mut j = i + 1;
            while j < head.len() && !matches!(head[j], b' ' | b'\t' | b'\n' | b'\x0c' | b'\r' | b'/' | b'>') {
                j += 1;
            }
            let name = head[i + 1..j].to_ascii_lowercase();
            while let Some((_, _, next)) = attribute(head, j) {
                if next <= j {
                    break;
                }
                j = next;
            }
            j = (j + 1).min(head.len());
            if name == b"plaintext" {
                return None; // the rest of the document is text
            }
            if RAW_TEXT.contains(&name.as_slice()) {
                let mut close = b"</".to_vec();
                close.extend_from_slice(&name);
                // Only `</name` followed by whitespace, `/` or `>` ends it (`</scriptx` does not).
                let mut from = j;
                j = loop {
                    match find_ignore_case(head, from, &close) {
                        Some(at) if head.get(at + close.len()).is_some_and(|c| {
                            matches!(c, b' ' | b'\t' | b'\n' | b'\x0c' | b'\r' | b'/' | b'>')
                        }) => break at,
                        Some(at) if at + close.len() < head.len() => from = at + 1,
                        _ => break head.len(),
                    }
                };
            }
            i = j;
            continue;
        }
        i += 1;
    }
    None
}

/// Elements whose content the tokenizer reads as text, not tags (with scripting on, as in
/// Chrome, `noscript` is one).
const RAW_TEXT: [&[u8]; 9] =
    [b"script", b"style", b"title", b"textarea", b"xmp", b"iframe", b"noembed", b"noframes", b"noscript"];

fn find_ignore_case(h: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    h.get(from..)?
        .windows(needle.len())
        .position(|w| w.eq_ignore_ascii_case(needle))
        .map(|p| from + p)
}

fn prescan_outcome(enc: &'static Encoding) -> &'static Encoding {
    if enc == encoding_rs::UTF_16BE || enc == encoding_rs::UTF_16LE {
        UTF_8
    } else if enc == encoding_rs::X_USER_DEFINED {
        WINDOWS_1252
    } else {
        enc
    }
}

fn find(h: &[u8], from: usize, needle: &[u8]) -> Option<usize> {
    h.get(from..)?.windows(needle.len()).position(|w| w == needle).map(|p| from + p)
}

/// One attribute from `at`: (lowercased name, value, index after it), or
/// None at `>` or the end.
fn attribute(h: &[u8], mut at: usize) -> Option<(Vec<u8>, Vec<u8>, usize)> {
    while at < h.len() && matches!(h[at], b' ' | b'\t' | b'\n' | b'\x0c' | b'\r' | b'/') {
        at += 1;
    }
    if at >= h.len() || h[at] == b'>' {
        return None;
    }
    let mut name = Vec::new();
    while at < h.len() && !matches!(h[at], b'=' | b' ' | b'\t' | b'\n' | b'\x0c' | b'\r' | b'/' | b'>') {
        name.push(h[at].to_ascii_lowercase());
        at += 1;
    }
    while at < h.len() && matches!(h[at], b' ' | b'\t' | b'\n' | b'\x0c' | b'\r') {
        at += 1;
    }
    if at >= h.len() || h[at] != b'=' {
        return Some((name, Vec::new(), at));
    }
    at += 1;
    while at < h.len() && matches!(h[at], b' ' | b'\t' | b'\n' | b'\x0c' | b'\r') {
        at += 1;
    }
    let mut value = Vec::new();
    if at < h.len() && matches!(h[at], b'"' | b'\'') {
        let q = h[at];
        at += 1;
        while at < h.len() && h[at] != q {
            value.push(h[at].to_ascii_lowercase());
            at += 1;
        }
        at += 1;
    } else {
        while at < h.len() && !matches!(h[at], b' ' | b'\t' | b'\n' | b'\x0c' | b'\r' | b'>') {
            value.push(h[at].to_ascii_lowercase());
            at += 1;
        }
    }
    Some((name, value, at.min(h.len())))
}

/// "Extracting a character encoding from a meta element": the value after
/// `charset=` in a `content` attribute.
fn charset_from_content(v: &[u8]) -> Option<Vec<u8>> {
    let p = find(v, 0, b"charset")?;
    let mut i = p + 7;
    while i < v.len() && v[i].is_ascii_whitespace() {
        i += 1;
    }
    if v.get(i) != Some(&b'=') {
        return None;
    }
    i += 1;
    while i < v.len() && v[i].is_ascii_whitespace() {
        i += 1;
    }
    let rest = &v[i..];
    let out: Vec<u8> = match rest.first() {
        Some(&q @ (b'"' | b'\'')) => rest[1..].iter().take_while(|&&c| c != q).copied().collect(),
        _ => rest.iter().take_while(|&&c| !c.is_ascii_whitespace() && c != b';').copied().collect(),
    };
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_bom_header_meta_default() {
        let meta = b"<meta charset=windows-1251><p>\xCF";
        assert_eq!(sniff(meta, None).name(), "windows-1251");
        assert_eq!(sniff(meta, Some("text/html; charset=\"GBK\"")).name(), "GBK");
        assert_eq!(sniff(b"\xEF\xBB\xBF<meta charset=gbk>", Some("text/html; charset=gbk")).name(), "UTF-8");
        assert_eq!(sniff(b"<p>plain ascii", None).name(), "UTF-8");
        assert_eq!(sniff(b"<p>caf\xE9", None).name(), "windows-1252");
    }

    #[test]
    fn prescan_reads_http_equiv_skips_comments_and_maps_utf16() {
        let equiv = b"<META HTTP-EQUIV='Content-Type' CONTENT='text/html; charset=koi8-r'>";
        assert_eq!(sniff(equiv, None).name(), "KOI8-R");
        // content= without http-equiv=content-type is ignored.
        assert_eq!(sniff(b"<meta content='text/html; charset=koi8-r'>\xE9", None).name(), "windows-1252");
        assert_eq!(sniff(b"<!-- <meta charset=gbk> --><p>\xE9", None).name(), "windows-1252");
        assert_eq!(sniff(b"<meta charset=utf-16le><p>", None).name(), "UTF-8");
        // Not only the first 1024 bytes: Chrome for Testing 148.0.7778.216 (no Content-Type
        // charset) reads KOI8-R from a `<meta charset>` after a 50,000-byte comment in <head>, and
        // from one inside <body> after a <div> (R1 on #1673).
        let mut late = b"<head><!--".to_vec();
        late.extend(std::iter::repeat(b'x').take(50_000));
        late.extend_from_slice(b"--><meta charset=koi8-r></head><body><p>\xE9");
        assert_eq!(sniff(&late, None).name(), "KOI8-R");
        let in_body = b"<head></head><body><div>xxxx</div><meta charset=koi8-r><p>\xE9";
        assert_eq!(sniff(in_body, None).name(), "KOI8-R");
    }

    #[test]
    fn a_meta_inside_raw_text_or_another_tags_attribute_is_not_a_declaration() {
        // Chrome for Testing 148.0.7778.216 ignores a `<meta charset=koi8-r>` written inside
        // <script>, <style>, <title>, <textarea> and <noscript>, early or after 2 KB (R1 on #1673:
        // the whole-document scan must not read script strings).
        let pad = format!("<!--{}-->", "x".repeat(2000));
        for wrap in [
            "<script>var s='<meta charset=koi8-r>';</script>",
            "<style>/*<meta charset=koi8-r>*/</style>",
            "<title><meta charset=koi8-r></title>",
            "<textarea><meta charset=koi8-r></textarea>",
            "<noscript><meta charset=koi8-r></noscript>",
            "<div title='<meta charset=koi8-r>'></div>",
        ] {
            for pre in ["", pad.as_str()] {
                let page = format!("<head>{pre}{wrap}</head><body><p>caf");
                let mut bytes = page.into_bytes();
                bytes.push(0xE9);
                assert_eq!(sniff(&bytes, None).name(), "windows-1252", "{wrap} after {} bytes", pre.len());
            }
        }
        // `</scriptx` does not end a script; <plaintext> makes the rest text.
        assert_eq!(sniff(b"<script></scriptx><meta charset=koi8-r></script><p>\xE9", None).name(), "windows-1252");
        assert_eq!(sniff(b"<plaintext><meta charset=koi8-r><p>\xE9", None).name(), "windows-1252");
        // A real meta after a script still counts.
        assert_eq!(sniff(b"<script>var a='<b>';</script><meta charset=koi8-r>\xE9", None).name(), "KOI8-R");
    }

    #[test]
    fn decoding_never_fails_and_replaces_malformed_bytes() {
        let (t, e) = decode_html(b"<p>\xFF\xFE\xFD</p>", Some("text/html; charset=utf-8"));
        assert_eq!(e.name(), "UTF-8");
        assert_eq!(t, "<p>\u{FFFD}\u{FFFD}\u{FFFD}</p>");
    }
}
