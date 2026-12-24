//! LOCALE-FROM-HOST: the language the user chose in the OS, as one source for everything a page or a server can see of it:
//! `navigator.language` / `navigator.languages`, the `Accept-Language` request header, and Intl's default locale (the last is
//! [`intl_locale`], not yet read by the Intl the page gets: INTL-ON). Nothing else may spell a language.
//!
//! Chrome 148.0.7778.216 uses ONLY the first OS language, mapped to a locale it ships a UI for; the other entries appear nowhere
//! (measured on a Mac by the tooling seat, fresh profile: ja-JP gives `ja`, en-GB `en-GB`, de-DE `de-DE`, and `fr-CA, en-US` gives
//! `fr-FR`, never `en-US`). `navigator.languages` is that one tag; `Accept-Language` is it plus its base language at q=0.9 when
//! they differ (`de-DE,de;q=0.9`, `ja`); Intl's default is the UI locale with its region dropped where Chrome's ICU has the
//! language (`de`, `fr`) and the region kept where it does not (`en-GB`, `es-MX`, `pt-BR`, `zh-CN`).
//!
//! The mapping below is derived from 96 tags measured on Linux with the same Chrome (the table in the tests, from
//! `docs/diagnostics/2026-12-17/locale-from-host/`) and agrees with the four Mac pins. What the 96 do not cover is a guess from
//! Chromium's rule and is marked: the other `es`/`pt`/`en` regions, and script forms (`zh-Hans`, `zh-Hant`).

use std::sync::RwLock;

/// What a host with no usable language setting gets (Chrome's own default).
const FALLBACK: &str = "en-US";

static OVERRIDE: RwLock<Option<Vec<String>>> = RwLock::new(None);

/// Set the language list instead of reading the OS (a test, or a user setting the app owns). `None` goes back to the OS.
pub fn set_host_languages(list: Option<Vec<String>>) {
    *OVERRIDE.write().unwrap_or_else(|e| e.into_inner()) = list.map(|l| l.iter().filter_map(|t| canonical(t)).collect());
}

/// The user's first preferred language as a BCP 47 tag (`en-GB`, never `en_GB.UTF-8`), read from the OS once per process (the
/// override of [`set_host_languages`] is checked first, every time). Never empty.
pub fn host_language() -> String {
    if let Some(list) = OVERRIDE.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        if let Some(first) = list.first() {
            return first.clone();
        }
    }
    // Once per process, as Chrome reads it at startup: the page (navigator), the loader (Accept-Language) and a worker must agree
    // for the whole session, and a language changed in the OS mid-session takes effect at the next launch.
    static OS: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    OS.get_or_init(|| sys_locale::get_locales().find_map(|tag| canonical(&tag)).unwrap_or_else(|| FALLBACK.to_string())).clone()
}

/// `tag` as Chrome spells it: `_` is `-`, no encoding or modifier (`.UTF-8`, `@euro`), language lower case, region upper case,
/// script title case, the script kept (`zh-Hant-TW`: `ui_language` reads it) and the region after it. `None` for what is not a language (`C`, `POSIX`, empty).
pub fn canonical(tag: &str) -> Option<String> {
    let tag = tag.split(['.', '@']).next().unwrap_or("").replace('_', "-");
    let mut parts = tag.split('-').filter(|p| !p.is_empty());
    let language = parts.next()?.to_ascii_lowercase();
    if language == "c" || language == "posix" || !(2..=3).contains(&language.len()) || !language.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let (mut script, mut region) = (None, None);
    for part in parts {
        let all_alpha = part.bytes().all(|b| b.is_ascii_alphabetic());
        if part.len() == 4 && all_alpha && script.is_none() && region.is_none() {
            let mut s = part.to_ascii_lowercase();
            s[..1].make_ascii_uppercase();
            script = Some(s);
        } else if region.is_none() && ((part.len() == 2 && all_alpha) || (part.len() == 3 && part.bytes().all(|b| b.is_ascii_digit()))) {
            region = Some(part.to_ascii_uppercase());
        }
    }
    Some(match (script, region) {
        (Some(script), Some(region)) => format!("{language}-{script}-{region}"),
        (None, Some(region)) => format!("{language}-{region}"),
        (Some(script), None) => format!("{language}-{script}"),
        (None, None) => language,
    })
}

/// Languages whose UI locale is the bare language (measured: `ja`, `ar`, `lt`, `fil`, `fa`, `sw`, `am`).
const BARE: &[&str] = &["ja", "ar", "lt", "fil", "fa", "sw", "am"];

/// Languages whose UI locale is `language-REGION`, whatever region the OS tag carries (measured: `de-AT` and `de-CH` give `de-DE`,
/// `fr-CA` and `fr-BE` give `fr-FR`, `nl-BE` gives `nl-NL`). The old codes are rows of their own: `no` is `nb-NO`, `iw` is `he-IL`.
const REGIONAL: &[(&str, &str)] = &[
    ("de", "de-DE"), ("fr", "fr-FR"), ("it", "it-IT"), ("ko", "ko-KR"), ("ru", "ru-RU"), ("nl", "nl-NL"), ("pl", "pl-PL"),
    ("sv", "sv-SE"), ("da", "da-DK"), ("fi", "fi-FI"), ("tr", "tr-TR"), ("he", "he-IL"), ("hi", "hi-IN"), ("th", "th-TH"),
    ("vi", "vi-VN"), ("id", "id-ID"), ("uk", "uk-UA"), ("cs", "cs-CZ"), ("el", "el-GR"), ("hu", "hu-HU"), ("ro", "ro-RO"),
    ("sk", "sk-SK"), ("bg", "bg-BG"), ("hr", "hr-HR"), ("lv", "lv-LV"), ("et", "et-EE"), ("sl", "sl-SI"), ("sr", "sr-RS"),
    ("ca", "ca-ES"), ("ta", "ta-IN"), ("te", "te-IN"), ("bn", "bn-IN"), ("gu", "gu-IN"), ("kn", "kn-IN"), ("ml", "ml-IN"),
    ("mr", "mr-IN"), ("nb", "nb-NO"), ("no", "nb-NO"), ("iw", "he-IL"),
];

/// Languages Chrome has no UI for but whose Intl data it ships: the page reads `en-US`, Intl keeps the language (measured:
/// `ms`, `ur`, `af`). Every other language without a UI is `en-US` in both (measured: `eu`, `gl`, `is`, `sq`, `mk`, `nn`).
const INTL_ONLY: &[&str] = &["ms", "ur", "af"];

/// Latin American Spanish: `es-419` for all of these (measured: MX AR US CO and 419; the rest are Chromium's list, not measured).
const ES_419: &[&str] = &["419", "MX", "AR", "US", "CO", "BO", "CL", "CR", "CU", "DO", "EC", "GT", "HN", "NI", "PA", "PE", "PR", "PY", "SV", "UY", "VE"];

/// Portuguese outside Brazil (`pt-PT`; measured: PT only, the rest are Chromium's list, not measured). Bare `pt` is `pt-BR`.
const PT_PT: &[&str] = &["PT", "AO", "CV", "GW", "MO", "MZ", "ST", "TL"];

/// English with British conventions: `en-GB` (measured: AU CA IN NZ ZA IE and GB); any other `en` is `en-US`.
const EN_GB: &[&str] = &["GB", "AU", "CA", "IN", "NZ", "ZA", "IE"];

fn split(tag: &str) -> (&str, Option<&str>, Option<&str>) {
    let mut parts = tag.split('-');
    let language = parts.next().unwrap_or("");
    let (mut script, mut region) = (None, None);
    for part in parts {
        if part.len() == 4 {
            script = Some(part);
        } else {
            region = Some(part);
        }
    }
    (language, script, region)
}

/// Chrome's language for the OS tag `tag`: what `navigator.language` and the first `Accept-Language` entry read.
pub fn ui_language(tag: &str) -> String {
    let Some(tag) = canonical(tag) else { return FALLBACK.to_string() };
    let (language, script, region) = split(&tag);
    let in_list = |list: &[&str]| region.is_some_and(|r| list.contains(&r));
    match language {
        "en" if in_list(EN_GB) => "en-GB".into(),
        "en" => "en-US".into(),
        "es" if in_list(ES_419) => "es-419".into(),
        "es" => "es-ES".into(),
        "pt" if in_list(PT_PT) => "pt-PT".into(),
        "pt" => "pt-BR".into(),
        // Hant, TW, HK and MO are Traditional (measured: TW, HK, SG, CN and bare zh; script forms are Chromium's rule, not measured).
        "zh" if script == Some("Hant") || matches!(region, Some("TW" | "HK" | "MO")) => "zh-TW".into(),
        "zh" => "zh-CN".into(),
        "tl" => "fil".into(),
        l if BARE.contains(&l) => l.into(),
        l => REGIONAL.iter().find(|(k, _)| *k == l).map_or_else(|| FALLBACK.to_string(), |(_, v)| v.to_string()),
    }
}

/// Intl's default locale for the OS tag `tag` (Chrome's `new Intl.DateTimeFormat().resolvedOptions().locale`): the UI locale with
/// the region dropped where the language alone is a locale (`de-DE` is `de`), kept where the region picks the data (`en-GB`,
/// `es-ES`, `pt-BR`, `zh-CN`), and `es-419` is `es-MX`.
pub fn intl_locale(tag: &str) -> String {
    let own = canonical(tag).unwrap_or_default();
    let (own_language, _, _) = split(&own);
    if INTL_ONLY.contains(&own_language) {
        return own_language.to_string();
    }
    let ui = ui_language(tag);
    match ui.as_str() {
        "en-US" | "en-GB" | "es-ES" | "pt-BR" | "pt-PT" | "zh-CN" | "zh-TW" => ui,
        "es-419" => "es-MX".into(),
        _ => split(&ui).0.to_string(),
    }
}

/// `navigator.language`: Chrome's language for the host's first OS language.
pub fn navigator_language() -> String {
    ui_language(&host_language())
}

/// `navigator.languages`: that one language, as Chrome reports it.
pub fn navigator_languages() -> Vec<String> {
    vec![navigator_language()]
}

/// Intl's default locale on this host.
pub fn host_intl_locale() -> String {
    intl_locale(&host_language())
}

/// The `Accept-Language` header for the language `ui`: the tag, and its base language at q=0.9 when they differ.
pub fn accept_language_for(ui: &str) -> String {
    match ui.split_once('-') {
        Some((base, _)) => format!("{ui},{base};q=0.9"),
        None => ui.to_string(),
    }
}

/// The `Accept-Language` header the host's language gives.
pub fn accept_language() -> String {
    accept_language_for(&navigator_language())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The language override and the environment are process-wide: the tests that set them take turns.
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// The four pins measured on a Mac with Chrome 148 (tooling seat, fresh profile, per-process `-AppleLanguages`): the OS list,
    /// then `navigator.language`, `navigator.languages`, Intl's default and `Accept-Language`.
    #[test]
    fn the_four_mac_pins() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        for (os, language, intl, header) in [
            (vec!["ja-JP"], "ja", "ja", "ja"),
            (vec!["en-GB"], "en-GB", "en-GB", "en-GB,en;q=0.9"),
            (vec!["de-DE"], "de-DE", "de", "de-DE,de;q=0.9"),
            (vec!["fr-CA", "en-US"], "fr-FR", "fr", "fr-FR,fr;q=0.9"),
        ] {
            set_host_languages(Some(os.iter().map(|t| t.to_string()).collect()));
            assert_eq!(navigator_language(), language, "{os:?}");
            assert_eq!(navigator_languages(), vec![language.to_string()], "{os:?}");
            assert_eq!(host_intl_locale(), intl, "{os:?}");
            assert_eq!(accept_language(), header, "{os:?}");
        }
        set_host_languages(None);
    }

    /// Chrome 148.0.7778.216 on Linux (`LANGUAGE=<tag>`, headful, fresh profile), one row per OS tag: `navigator.language`
    /// (= the sole `navigator.languages` entry), Intl's default locale, `Accept-Language`. The Mac pins above are rows of it.
    /// Re-measure with `docs/diagnostics/2026-12-17/locale-from-host/locale_probe.py`.
    const MEASURED: &[(&str, &str, &str, &str)] = &[
        ("en-US", "en-US", "en-US", "en-US,en;q=0.9"),
        ("en-GB", "en-GB", "en-GB", "en-GB,en;q=0.9"),
        ("en-AU", "en-GB", "en-GB", "en-GB,en;q=0.9"),
        ("en-CA", "en-GB", "en-GB", "en-GB,en;q=0.9"),
        ("en-IN", "en-GB", "en-GB", "en-GB,en;q=0.9"),
        ("en-NZ", "en-GB", "en-GB", "en-GB,en;q=0.9"),
        ("en-ZA", "en-GB", "en-GB", "en-GB,en;q=0.9"),
        ("en-IE", "en-GB", "en-GB", "en-GB,en;q=0.9"),
        ("en", "en-US", "en-US", "en-US,en;q=0.9"),
        ("de-DE", "de-DE", "de", "de-DE,de;q=0.9"),
        ("de-AT", "de-DE", "de", "de-DE,de;q=0.9"),
        ("de-CH", "de-DE", "de", "de-DE,de;q=0.9"),
        ("de", "de-DE", "de", "de-DE,de;q=0.9"),
        ("fr-FR", "fr-FR", "fr", "fr-FR,fr;q=0.9"),
        ("fr-CA", "fr-FR", "fr", "fr-FR,fr;q=0.9"),
        ("fr-CH", "fr-FR", "fr", "fr-FR,fr;q=0.9"),
        ("fr-BE", "fr-FR", "fr", "fr-FR,fr;q=0.9"),
        ("fr", "fr-FR", "fr", "fr-FR,fr;q=0.9"),
        ("es-ES", "es-ES", "es-ES", "es-ES,es;q=0.9"),
        ("es-MX", "es-419", "es-MX", "es-419,es;q=0.9"),
        ("es-AR", "es-419", "es-MX", "es-419,es;q=0.9"),
        ("es-US", "es-419", "es-MX", "es-419,es;q=0.9"),
        ("es-CO", "es-419", "es-MX", "es-419,es;q=0.9"),
        ("es-419", "es-419", "es-MX", "es-419,es;q=0.9"),
        ("es", "es-ES", "es-ES", "es-ES,es;q=0.9"),
        ("pt-BR", "pt-BR", "pt-BR", "pt-BR,pt;q=0.9"),
        ("pt-PT", "pt-PT", "pt-PT", "pt-PT,pt;q=0.9"),
        ("pt", "pt-BR", "pt-BR", "pt-BR,pt;q=0.9"),
        ("it-IT", "it-IT", "it", "it-IT,it;q=0.9"),
        ("it-CH", "it-IT", "it", "it-IT,it;q=0.9"),
        ("it", "it-IT", "it", "it-IT,it;q=0.9"),
        ("ja-JP", "ja", "ja", "ja"),
        ("ja", "ja", "ja", "ja"),
        ("ko-KR", "ko-KR", "ko", "ko-KR,ko;q=0.9"),
        ("ko", "ko-KR", "ko", "ko-KR,ko;q=0.9"),
        ("zh-CN", "zh-CN", "zh-CN", "zh-CN,zh;q=0.9"),
        ("zh-TW", "zh-TW", "zh-TW", "zh-TW,zh;q=0.9"),
        ("zh-HK", "zh-TW", "zh-TW", "zh-TW,zh;q=0.9"),
        ("zh-SG", "zh-CN", "zh-CN", "zh-CN,zh;q=0.9"),
        ("zh", "zh-CN", "zh-CN", "zh-CN,zh;q=0.9"),
        ("ru-RU", "ru-RU", "ru", "ru-RU,ru;q=0.9"),
        ("ru", "ru-RU", "ru", "ru-RU,ru;q=0.9"),
        ("nl-NL", "nl-NL", "nl", "nl-NL,nl;q=0.9"),
        ("nl-BE", "nl-NL", "nl", "nl-NL,nl;q=0.9"),
        ("nl", "nl-NL", "nl", "nl-NL,nl;q=0.9"),
        ("pl-PL", "pl-PL", "pl", "pl-PL,pl;q=0.9"),
        ("sv-SE", "sv-SE", "sv", "sv-SE,sv;q=0.9"),
        ("nb-NO", "nb-NO", "nb", "nb-NO,nb;q=0.9"),
        ("no", "nb-NO", "nb", "nb-NO,nb;q=0.9"),
        ("nn-NO", "en-US", "en-US", "en-US,en;q=0.9"),
        ("da-DK", "da-DK", "da", "da-DK,da;q=0.9"),
        ("fi-FI", "fi-FI", "fi", "fi-FI,fi;q=0.9"),
        ("tr-TR", "tr-TR", "tr", "tr-TR,tr;q=0.9"),
        ("ar-SA", "ar", "ar", "ar"),
        ("ar-EG", "ar", "ar", "ar"),
        ("ar", "ar", "ar", "ar"),
        ("he-IL", "he-IL", "he", "he-IL,he;q=0.9"),
        ("iw", "he-IL", "he", "he-IL,he;q=0.9"),
        ("hi-IN", "hi-IN", "hi", "hi-IN,hi;q=0.9"),
        ("th-TH", "th-TH", "th", "th-TH,th;q=0.9"),
        ("vi-VN", "vi-VN", "vi", "vi-VN,vi;q=0.9"),
        ("id-ID", "id-ID", "id", "id-ID,id;q=0.9"),
        ("uk-UA", "uk-UA", "uk", "uk-UA,uk;q=0.9"),
        ("cs-CZ", "cs-CZ", "cs", "cs-CZ,cs;q=0.9"),
        ("el-GR", "el-GR", "el", "el-GR,el;q=0.9"),
        ("hu-HU", "hu-HU", "hu", "hu-HU,hu;q=0.9"),
        ("ro-RO", "ro-RO", "ro", "ro-RO,ro;q=0.9"),
        ("sk-SK", "sk-SK", "sk", "sk-SK,sk;q=0.9"),
        ("bg-BG", "bg-BG", "bg", "bg-BG,bg;q=0.9"),
        ("hr-HR", "hr-HR", "hr", "hr-HR,hr;q=0.9"),
        ("lt-LT", "lt", "lt", "lt"),
        ("lv-LV", "lv-LV", "lv", "lv-LV,lv;q=0.9"),
        ("et-EE", "et-EE", "et", "et-EE,et;q=0.9"),
        ("sl-SI", "sl-SI", "sl", "sl-SI,sl;q=0.9"),
        ("sr-RS", "sr-RS", "sr", "sr-RS,sr;q=0.9"),
        ("ms-MY", "en-US", "ms", "en-US,en;q=0.9"),
        ("fil-PH", "fil", "fil", "fil"),
        ("tl", "fil", "fil", "fil"),
        ("ca-ES", "ca-ES", "ca", "ca-ES,ca;q=0.9"),
        ("fa-IR", "fa", "fa", "fa"),
        ("sw-KE", "sw", "sw", "sw"),
        ("ta-IN", "ta-IN", "ta", "ta-IN,ta;q=0.9"),
        ("te-IN", "te-IN", "te", "te-IN,te;q=0.9"),
        ("bn-BD", "bn-IN", "bn", "bn-IN,bn;q=0.9"),
        ("ur-PK", "en-US", "ur", "en-US,en;q=0.9"),
        ("af-ZA", "en-US", "af", "en-US,en;q=0.9"),
        ("am-ET", "am", "am", "am"),
        ("gu-IN", "gu-IN", "gu", "gu-IN,gu;q=0.9"),
        ("kn-IN", "kn-IN", "kn", "kn-IN,kn;q=0.9"),
        ("ml-IN", "ml-IN", "ml", "ml-IN,ml;q=0.9"),
        ("mr-IN", "mr-IN", "mr", "mr-IN,mr;q=0.9"),
        ("eu-ES", "en-US", "en-US", "en-US,en;q=0.9"),
        ("gl-ES", "en-US", "en-US", "en-US,en;q=0.9"),
        ("is-IS", "en-US", "en-US", "en-US,en;q=0.9"),
        ("sq-AL", "en-US", "en-US", "en-US,en;q=0.9"),
        ("mk-MK", "en-US", "en-US", "en-US,en;q=0.9"),
    ];

    #[test]
    fn the_measured_table_is_reproduced_row_by_row() {
        let mut wrong = Vec::new();
        for (os, language, intl, header) in MEASURED {
            let got = (ui_language(os), intl_locale(os), accept_language_for(&ui_language(os)));
            if got != (language.to_string(), intl.to_string(), header.to_string()) {
                wrong.push(format!("{os}: got {got:?}, Chrome {language} / {intl} / {header}"));
            }
        }
        assert!(wrong.is_empty(), "{} of {} rows differ:\n{}", wrong.len(), MEASURED.len(), wrong.join("\n"));
    }

    #[test]
    fn only_the_first_language_counts() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        set_host_languages(Some(vec!["en_GB.UTF-8".to_string(), "fr-FR".to_string()]));
        assert_eq!(host_language(), "en-GB");
        assert_eq!(navigator_languages(), vec!["en-GB".to_string()]);
        assert_eq!(accept_language(), "en-GB,en;q=0.9");
        set_host_languages(Some(Vec::new()));
        assert!(!host_language().is_empty(), "an empty setting falls back to the OS, and the OS to en-US");
        set_host_languages(None);
    }

    /// R2 on #1987: Chrome reads the OS language once, at startup. The loader's header is fixed at its build and the page reads
    /// navigator per realm, so a language changed in the OS mid-session must reach neither (they would disagree). Linux's
    /// sys-locale reads the environment on every call, which stands in for the OS setting changing.
    #[test]
    fn the_os_language_is_read_once_per_process() {
        let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
        set_host_languages(None);
        std::env::set_var("LC_ALL", "fr_FR.UTF-8");
        let first = host_language();
        std::env::set_var("LC_ALL", "de_DE.UTF-8");
        let later = host_language();
        std::env::remove_var("LC_ALL");
        assert_eq!(later, first, "a language changed in the OS after startup must not reach a later reader");
    }

    /// Not measured: Chromium's rule for the regions and scripts the table does not carry. Pinned so a change is seen, not
    /// because Chrome was asked.
    #[test]
    fn what_is_not_measured_follows_chromiums_rule() {
        assert_eq!(ui_language("zh-Hant"), "zh-TW");
        assert_eq!(ui_language("zh-Hans-CN"), "zh-CN");
        assert_eq!(ui_language("zh-Hant-TW"), "zh-TW");
        assert_eq!(ui_language("es-CL"), "es-419");
        assert_eq!(ui_language("pt-AO"), "pt-PT");
        assert_eq!(ui_language("xx-YY"), "en-US");
        assert_eq!(ui_language("C"), "en-US");
    }

    #[test]
    fn os_spellings_become_bcp_47_tags() {
        assert_eq!(canonical("en_GB.UTF-8").as_deref(), Some("en-GB"));
        assert_eq!(canonical("de_DE@euro").as_deref(), Some("de-DE"));
        assert_eq!(canonical("EN-us").as_deref(), Some("en-US"));
        assert_eq!(canonical("zh-Hans-CN").as_deref(), Some("zh-Hans-CN"));
        assert_eq!(canonical("sr-Latn").as_deref(), Some("sr-Latn"));
        assert_eq!(canonical("es-419").as_deref(), Some("es-419"));
        assert_eq!(canonical("C"), None);
        assert_eq!(canonical("POSIX"), None);
        assert_eq!(canonical(""), None);
    }
}
