//! HiWave's network identity: the one compatibility profile every surface
//! reports (docs/NETWORK_IDENTITY.md).
//!
//! The HTTP `User-Agent` header, `navigator.userAgent` / `appVersion` /
//! `vendor` / `platform`, the `Sec-CH-UA` client hints and
//! `navigator.userAgentData` all come from here, so they cannot disagree.
//! The profile is a Chromium-family identity branded HiWave: the `Chrome/148`
//! token and the `Chromium` brand are the compatibility class (the pinned
//! Chrome for Testing baseline, frozen in the doc), the `HiWave` product token
//! and brand are what we are. No other product is claimed.
//!
//! Changing any value here is a profile change: update the doc's table and
//! its tests in the same PR.

use std::sync::LazyLock;

/// The Chrome major the compatibility tokens name: the campaign's pinned
/// Chrome for Testing (148.0.7778.216). Frozen; it moves only with the pin.
pub const CHROME_COMPAT_MAJOR: u32 = 148;

/// HiWave's product version in the `HiWave/` token and the `HiWave` brand's
/// full version: the last promoted release (V1.6.0). The release promotion
/// PR bumps it.
pub const HIWAVE_VERSION: &str = "1.6.0";

/// `navigator.vendor`, as every Chromium-family browser reports it.
pub const NAVIGATOR_VENDOR: &str = "Google Inc.";

/// `navigator.product`, frozen by HTML for every browser.
pub const NAVIGATOR_PRODUCT: &str = "Gecko";

/// `navigator.productSub`, as Chromium-family browsers report it.
pub const NAVIGATOR_PRODUCT_SUB: &str = "20030107";

/// The GREASE brand (UA-CH §6.2): an arbitrary, fixed entry so servers do
/// not parse the brand list by position or exact set.
pub const GREASE_BRAND: (&str, &str) = ("Not_A Brand", "99");

/// The platform part of the UA string: Chromium's frozen values.
pub const UA_PLATFORM: &str = if cfg!(target_os = "macos") {
    "Macintosh; Intel Mac OS X 10_15_7"
} else if cfg!(windows) {
    "Windows NT 10.0; Win64; x64"
} else {
    "X11; Linux x86_64"
};

/// `Sec-CH-UA-Platform` / `navigator.userAgentData.platform`.
pub const CH_PLATFORM: &str = if cfg!(target_os = "macos") {
    "macOS"
} else if cfg!(windows) {
    "Windows"
} else {
    "Linux"
};

/// `getHighEntropyValues` `architecture` (UA-CH): the real CPU family.
pub const CH_ARCHITECTURE: &str = if cfg!(target_arch = "aarch64") { "arm" } else { "x86" };

/// HiWave's major version, the `HiWave` brand's significant version.
pub fn hiwave_major() -> &'static str {
    HIWAVE_VERSION.split('.').next().unwrap_or(HIWAVE_VERSION)
}

/// The profile's User-Agent string, for the HTTP header and
/// `navigator.userAgent`.
pub fn user_agent() -> &'static str {
    static UA: LazyLock<String> = LazyLock::new(|| {
        format!(
            "Mozilla/5.0 ({UA_PLATFORM}) AppleWebKit/537.36 (KHTML, like Gecko) \
             Chrome/{CHROME_COMPAT_MAJOR}.0.0.0 Safari/537.36 HiWave/{}",
            HIWAVE_VERSION
        )
    });
    UA.as_str()
}

/// `navigator.appVersion` for a user agent: everything after `Mozilla/`,
/// as Chromium derives it.
pub fn app_version_for(user_agent: &str) -> &str {
    user_agent.strip_prefix("Mozilla/").unwrap_or(user_agent)
}

/// The brand list (significant versions), in the order sent and exposed.
pub fn brands() -> [(&'static str, String); 3] {
    [
        ("HiWave", hiwave_major().to_string()),
        ("Chromium", CHROME_COMPAT_MAJOR.to_string()),
        (GREASE_BRAND.0, GREASE_BRAND.1.to_string()),
    ]
}

/// The brand list with full versions (`fullVersionList`).
pub fn full_version_brands() -> [(&'static str, String); 3] {
    [
        ("HiWave", HIWAVE_VERSION.to_string()),
        ("Chromium", format!("{CHROME_COMPAT_MAJOR}.0.0.0")),
        (GREASE_BRAND.0, format!("{}.0.0.0", GREASE_BRAND.1)),
    ]
}

/// The `Sec-CH-UA` header value (a structured-field list).
pub fn sec_ch_ua() -> String {
    brands()
        .iter()
        .map(|(b, v)| format!("\"{b}\";v=\"{v}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The low-entropy client hints Chromium sends on every request to a
/// potentially trustworthy origin, in its order: `sec-ch-ua`,
/// `sec-ch-ua-mobile`, `sec-ch-ua-platform`. Only for the profile's own
/// user agent: a client configured with any other UA (a test tool) sends no
/// hints, so header and hints never disagree.
pub fn client_hint_headers(user_agent: &str) -> Option<[(&'static str, String); 3]> {
    (user_agent == self::user_agent()).then(|| {
        [
            ("sec-ch-ua", sec_ch_ua()),
            ("sec-ch-ua-mobile", "?0".to_string()),
            ("sec-ch-ua-platform", format!("\"{CH_PLATFORM}\"")),
        ]
    })
}

/// Whether a request to this scheme and host carries client hints (and, on
/// the HTTP/1 path, Fetch Metadata): Chromium sends them to potentially
/// trustworthy origins only (Secure Contexts §3.1): https, wss, file, and
/// http/ws to a loopback host.
pub fn sends_client_hints(scheme: &str, host: &str) -> bool {
    match scheme {
        "https" | "wss" | "file" => true,
        "http" | "ws" => is_loopback_host(host),
        _ => false,
    }
}

/// 127.0.0.0/8, ::1, `localhost` and any `*.localhost` name (the final dot
/// optional, as Chromium's `IsLocalHostname`).
fn is_loopback_host(host: &str) -> bool {
    let name = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    if name == "localhost" || name.ends_with(".localhost") {
        return true;
    }
    if let Ok(v4) = name.parse::<std::net::Ipv4Addr>() {
        return v4.is_loopback();
    }
    let bare = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
    bare.parse::<std::net::Ipv6Addr>().is_ok_and(|v6| v6.is_loopback())
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn json_brands(list: &[(&'static str, String)]) -> String {
    let items: Vec<String> = list
        .iter()
        .map(|(b, v)| format!("{{\"brand\":{},\"version\":{}}}", json_str(b), json_str(v)))
        .collect();
    format!("[{}]", items.join(","))
}

/// The navigator identity a document gets, as JSON for the bindings'
/// installer. The profile's own UA gets the whole profile (vendor, client
/// hints); any other UA (a test tool's) gets only `userAgent` and
/// `appVersion`, an empty vendor and no `userAgentData`.
pub fn navigator_identity_json(user_agent: &str) -> String {
    let profile = user_agent == self::user_agent();
    let ua_data = if profile {
        format!(
            "{{\"brands\":{},\"fullVersionList\":{},\"mobile\":false,\"platform\":{},\
             \"architecture\":{},\"bitness\":\"64\",\"model\":\"\",\"wow64\":false,\
             \"uaFullVersion\":{},\"formFactors\":[\"Desktop\"]}}",
            json_brands(&brands()),
            json_brands(&full_version_brands()),
            json_str(CH_PLATFORM),
            json_str(CH_ARCHITECTURE),
            json_str(&format!("{CHROME_COMPAT_MAJOR}.0.0.0")),
        )
    } else {
        "null".to_string()
    };
    format!(
        "{{\"userAgent\":{},\"appVersion\":{},\"vendor\":{},\"product\":{},\"productSub\":{},\"uaData\":{}}}",
        json_str(user_agent),
        json_str(app_version_for(user_agent)),
        json_str(if profile { NAVIGATOR_VENDOR } else { "" }),
        json_str(NAVIGATOR_PRODUCT),
        json_str(NAVIGATOR_PRODUCT_SUB),
        ua_data,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_profile_ua_is_chromium_compatible_and_names_hiwave() {
        let ua = user_agent();
        assert!(ua.starts_with(&format!("Mozilla/5.0 ({UA_PLATFORM}) AppleWebKit/537.36 (KHTML, like Gecko) ")));
        assert!(ua.contains(&format!(" Chrome/{CHROME_COMPAT_MAJOR}.0.0.0 Safari/537.36 ")));
        assert!(ua.ends_with(&format!(" HiWave/{HIWAVE_VERSION}")));
    }

    #[test]
    fn the_profile_makes_no_safari_claim() {
        // Safari's own tokens: WebKit 605, `Version/x` before `Safari/605`.
        let ua = user_agent();
        assert!(!ua.contains("605.1.15"), "{ua}");
        assert!(!ua.contains("Version/"), "{ua}");
        assert!(!navigator_identity_json(ua).contains("Apple Computer"));
    }

    #[test]
    fn the_chrome_major_is_the_pinned_baseline() {
        assert_eq!(CHROME_COMPAT_MAJOR, 148);
    }

    #[test]
    fn brands_name_hiwave_and_match_the_ua_tokens() {
        let header = sec_ch_ua();
        assert!(header.contains(&format!("\"HiWave\";v=\"{}\"", hiwave_major())), "{header}");
        assert!(header.contains(&format!("\"Chromium\";v=\"{CHROME_COMPAT_MAJOR}\"")), "{header}");
        assert!(!header.contains("Google Chrome"), "{header}");
        assert_eq!(app_version_for(user_agent()), &user_agent()["Mozilla/".len()..]);
    }

    #[test]
    fn hints_go_with_the_profile_ua_only() {
        assert!(client_hint_headers(user_agent()).is_some());
        assert!(client_hint_headers("TestAgent/1.0").is_none());
        let json = navigator_identity_json("TestAgent/1.0");
        assert!(json.contains("\"uaData\":null") && json.contains("\"vendor\":\"\""), "{json}");
    }

    #[test]
    fn hints_only_to_potentially_trustworthy_origins() {
        assert!(sends_client_hints("https", "example.com"));
        assert!(sends_client_hints("http", "localhost"));
        assert!(sends_client_hints("http", "127.0.0.1"));
        assert!(!sends_client_hints("http", "example.com"));
    }

    /// Secure Contexts §3.1 "potentially trustworthy": all of 127.0.0.0/8,
    /// `localhost` and every `*.localhost` name (with or without the final
    /// dot), and `file:`. Run by `cargo test -p rustkit-common`.
    #[test]
    fn every_loopback_name_and_file_is_potentially_trustworthy() {
        for host in ["127.0.0.2", "127.255.255.254", "app.localhost", "a.b.localhost", "localhost.", "app.localhost.", "[::1]"] {
            assert!(sends_client_hints("http", host), "{host}");
            assert!(sends_client_hints("ws", host), "{host}");
        }
        assert!(sends_client_hints("file", ""));
        for host in ["128.0.0.1", "126.255.255.255", "localhost.example", "notlocalhost", "xlocalhost", "[::2]", "0.0.0.0"] {
            assert!(!sends_client_hints("http", host), "{host}");
        }
        assert!(!sends_client_hints("ftp", "localhost"));
    }
}
