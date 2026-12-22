"""tools/served_diff/served_diff.py: the served-content diff's HAR summary, gate detection and verdicts.

Run by CI's script-guards job (python3 and pytest over scripts/tests) and the Mac gate's scripts
stage (pscripts). No network, no browser: HARs are built here.
"""

import base64
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools" / "served_diff"))
import served_diff as sd  # noqa: E402


def entry(url, status=200, mime="text/html", text=None, headers=(), b64=False, redirect=""):
    content = {"mimeType": mime}
    if text is not None:
        content["text"] = base64.b64encode(text.encode()).decode() if b64 else text
        if b64:
            content["encoding"] = "base64"
    return {"request": {"url": url},
            "response": {"status": status, "redirectURL": redirect, "content": content,
                         "headers": [{"name": k, "value": v} for k, v in headers]}}


def har(*entries):
    return {"log": {"entries": list(entries)}}


PAGE = '<html><head><title>Home</title><script src="/a.js?v=1"></script><script>x()</script>' \
       '<script src="https://cdn.example/b.js"></script></head><body>' + "x" * 60_000 + "</body></html>"


def site(text=PAGE, status=200, url="https://www.example.com/", extra=()):
    return sd.summarize_har(har(
        entry("https://example.com/", 301, headers=[("location", url)]),
        entry(url, status, text=text),
        entry("https://www.example.com/a.js?v=1", mime="application/javascript", text="var a=1;"),
        *extra))


def test_summary_follows_redirects_and_reads_the_document():
    s = site()
    assert s["document"] and s["status"] == 200 and s["redirects"] == [301]
    assert s["final_url"] == "https://www.example.com/"
    assert s["html_bytes"] == len(PAGE)
    assert s["doc_scripts"] == ["https://cdn.example/b.js", "https://www.example.com/a.js"]
    assert s["inline_scripts"] == 1 and s["fetched_scripts"] == 1 and s["script_bytes"] == 8
    assert s["gate"] is None


def test_summary_decodes_base64_and_counts_403_429():
    s = sd.summarize_har(har(entry("https://e.com/", text=PAGE, b64=True),
                             entry("https://e.com/x", 403, mime="text/plain"),
                             entry("https://e.com/y", 429, mime="text/plain")))
    assert s["html_bytes"] == len(PAGE) and s["denied_403"] == 1 and s["throttled_429"] == 1


def test_no_entries_is_no_document():
    assert sd.summarize_har(None) == {"entries": 0, "denied_403": 0, "throttled_429": 0, "document": False}


def test_gate_detection():
    cf = sd.summarize_har(har(entry("https://e.com/", 403, text="<title>Just a moment...</title>",
                                    headers=[("cf-mitigated", "challenge")])))
    assert cf["gate"] == "challenge:cloudflare"
    dd = sd.summarize_har(har(entry("https://e.com/", 403, text="<script src='https://geo.captcha-delivery.com/c.js'>")))
    assert dd["gate"] == "challenge:datadome"
    old = sd.summarize_har(har(entry("https://e.com/", text="<p>Your browser is not supported.</p>")))
    assert old["gate"] == "unsupported"
    consent = sd.summarize_har(har(entry("https://consent.google.com/ml", text="<p>Before you continue</p>")))
    assert consent["gate"] == "consent"
    # A login page that embeds reCAPTCHA in a full document is the site, not a gate.
    big = sd.summarize_har(har(entry("https://e.com/", text=PAGE + "<div class='g-recaptcha'></div>")))
    assert big["gate"] is None


def test_url_shape_drops_query_and_fragment():
    assert sd.url_shape("https://a.b/c/d?token=1#f") == "https://a.b/c/d"


def test_profiles_carry_metadata_and_the_headed_ua():
    assert sd.headed_ua("Mozilla/5.0 HeadlessChrome/148.0.0.0 Safari") == "Mozilla/5.0 Chrome/148.0.0.0 Safari"
    p = sd.chrome_profile("UA", {"brands": [{"brand": "HiWave", "version": "1"}], "platform": "macOS",
                                 "architecture": "arm", "bitness": "64",
                                 "uaFullVersion": "148.0.0.0"})
    m = p["userAgentMetadata"]
    assert p["userAgent"] == "UA" and m["brands"][0]["brand"] == "HiWave" and m["platformVersion"] == ""
    assert m["fullVersion"] == "148.0.0.0"
    assert m["mobile"] is False and m["wow64"] is False


def test_identity_mismatch_names_the_header():
    a = {"sent": {"user-agent": "X", "sec-ch-ua": '"HiWave";v="1"'}}
    b = {"sent": {"user-agent": "X"}}
    assert sd.identity_mismatch(a, b) == [("sec-ch-ua", '"HiWave";v="1"', None)]
    assert sd.identity_mismatch(a, a) == []


def arms(c, h, ch, c2=None):
    return {"chrome-a": c, "chrome-b": c2 or c, "hiwave": h, "chrome-as-hiwave": ch}


def test_verdict_same_served_and_engine():
    s = site()
    assert sd.verdict(arms(s, s, s), pixel=5.0)[0] == "SAME-SERVED"
    v, why = sd.verdict(arms(s, s, s), pixel=40.0, chrome_noise_pct=3.0)
    assert v == "ENGINE" and "40.0%" in why[0]
    # Chrome's own self-diff above the bound raises it.
    assert sd.verdict(arms(s, s, s), pixel=40.0, chrome_noise_pct=50.0)[0] == "SAME-SERVED"
    assert sd.verdict(arms(s, s, s), pixel=None)[0] == "ENGINE"


def test_verdict_sniffing_vs_other():
    chrome = site()
    blocked = site(text="<p>Your browser is not supported.</p>", status=200)
    v, why = sd.verdict(arms(chrome, blocked, blocked))
    assert v == "SERVED-DIFFERENTLY" and any("gate" in w for w in why)
    # chrome-as-hiwave got Chrome's page: the difference is not the identity.
    assert sd.verdict(arms(chrome, blocked, chrome))[0] == "SERVED-OTHER"
    third = site(status=500)
    assert sd.verdict(arms(chrome, blocked, third))[0] == "UNCLEAR"


def test_verdict_html_size_uses_chrome_noise():
    a = site()
    smaller = site(text=PAGE[:len(PAGE) // 2])
    assert sd.verdict(arms(a, smaller, smaller))[0] == "SERVED-DIFFERENTLY"
    # When Chrome's two loads differ that much themselves, the size is noise.
    assert sd.verdict(arms(a, smaller, a, c2=smaller), pixel=1.0)[0] == "SAME-SERVED"


def test_verdict_no_oracle_and_no_capture():
    s = site()
    cf = sd.summarize_har(har(entry("https://e.com/", 403, text="<title>Just a moment...</title>")))
    none = sd.summarize_har(None)
    assert sd.verdict(arms(none, s, s))[0] == "NO-ORACLE"
    assert sd.verdict(arms(cf, s, s))[0] == "NO-ORACLE"
    assert sd.verdict(arms(s, none, s))[0] == "NO-CAPTURE"


def test_markdown_rows_carry_no_query_or_content():
    s = site()
    row = {"id": "ex", "verdict": "SAME-SERVED", "why": [], "arms": arms(s, s, s), "pixel": 1.0, "chrome_noise": 0.5}
    md = sd.markdown_table([row])
    assert "| ex | SAME-SERVED | 200 " in md and "v=1" not in md and "xxxx" not in md


if __name__ == "__main__":
    failed = 0
    for name, fn in sorted(globals().items()):
        if name.startswith("test_") and callable(fn):
            try:
                fn()
                print("ok", name)
            except Exception as e:  # noqa: BLE001
                failed += 1
                print("FAIL", name, repr(e))
    sys.exit(1 if failed else 0)
