//! `system:info`: the versions and environment the feedback form attaches to a bug report, the device language
//! Settings shows beside the reply language, and the platform a paired page and the new-bot sheet read (`SystemInfo`,
//! `src/shared/ipc-types.ts`). Main answered it from Node (`process.*`, `os.release()`, `Intl`); the shell answers the
//! same fields itself.

use crate::ipc_router::app_version;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;

/// What `system:info` reads once at launch: the device language from the launch facts' locale, and the Node the
/// shell runs main on.
pub(crate) struct Fixed {
    device_language: Option<String>,
    node: &'static str,
}

impl Fixed {
    /// `facts`: `hello`'s facts (`locale.preferredLanguages` first, `locale.appLocale` last, as main's
    /// `deviceLanguage()` read `app.getPreferredSystemLanguages()` and `app.getLocale()`).
    pub(crate) fn from_facts(facts: &Value, packaged: bool) -> Self {
        let locale = &facts["locale"];
        let preferred: Vec<&str> = locale["preferredLanguages"]
            .as_array()
            .map(|tags| tags.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        Self {
            device_language: device_language_tag(&preferred, locale["appLocale"].as_str()),
            // A packaged app runs the pinned Node in its resources; a checkout's run, whichever `node` it found.
            node: if packaged { pinned_node() } else { "?" },
        }
    }
}

/// The `SystemInfo` answer. `electron` keeps main's `shellEngine()` words and `chrome` its `?`: the Tauri shell runs
/// on the system WebView, not a bundled Chromium.
pub(crate) fn answer(app_package: &Path, fixed: &Fixed) -> Value {
    json!({
        "appVersion": app_version(app_package),
        "platform": node_platform(),
        "arch": node_arch(),
        "deviceLanguage": fixed.device_language,
        "osRelease": os_release(),
        "electron": shell_engine(),
        "chrome": "?",
        "node": fixed.node,
    })
}

/// Diagnostic reports read the same OS and language as system:info, plus the marketing version.
pub(crate) fn diagnostics(app_package: &Path, fixed: &Fixed, packaged: bool) -> Value {
    let mut info = answer(app_package, fixed);
    let fields = info.as_object_mut().expect("system info is an object");
    let release = fields["osRelease"].as_str().unwrap_or_default();
    fields.insert(
        "osVersion".into(),
        json!(os_version(node_platform(), release)),
    );
    fields.insert("packaged".into(), json!(packaged));
    let language = fields.remove("deviceLanguage").unwrap_or(Value::Null);
    fields.insert("language".into(), language);
    // Main supplies the actual Node version even in development.
    fields.remove("node");
    info
}

/// The shell, as the diagnostics, the feedback form and `system:info` name it (`momo-shell 0.1.0`).
pub(crate) fn shell_engine() -> String {
    format!("momo-shell {}", env!("CARGO_PKG_VERSION"))
}

/// `facts.os`, what main's diagnostics and local-build check read: the kernel release (`osRelease`) and the OS
/// marketing version (`process.getSystemVersion()` under Electron).
pub(crate) fn os_facts() -> Value {
    let release = os_release();
    json!({"release": release, "version": os_version(node_platform(), &release)})
}

/// The OS marketing version (macOS 15.5.0, Windows 10.0.22631): the kernel release on Windows, and on macOS the
/// Darwin kernel's version mapped back (Darwin 24.5.0 is macOS 15.5.0; the minor and patch carry over). A release it
/// cannot map stays as it is.
fn os_version(platform: &str, kernel: &str) -> String {
    if platform != "darwin" {
        return kernel.to_owned();
    }
    let mut parts = kernel.split('.');
    let major = parts.next().and_then(|major| major.parse::<u32>().ok());
    let minor = parts.next().unwrap_or("0");
    let patch = parts.next().unwrap_or("0");
    match major {
        // Darwin 25 is macOS 26, the first year-numbered; before it Darwin 20 was macOS 11.
        Some(darwin @ 25..) => format!("{}.{minor}.{patch}", darwin + 1),
        Some(darwin @ 20..) => format!("{}.{minor}.{patch}", darwin - 9),
        _ => kernel.to_owned(),
    }
}

/// Node's `process.platform` for this build.
fn node_platform() -> &'static str {
    match std::env::consts::OS {
        "macos" => "darwin",
        "windows" => "win32",
        other => other,
    }
}

/// Node's `process.arch` for this build.
fn node_arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        "x86" => "ia32",
        other => other,
    }
}

fn pinned_node() -> &'static str {
    static PIN: LazyLock<String> = LazyLock::new(|| {
        serde_json::from_str::<Value>(include_str!("../../../../../scripts/node-runtime-pin.json"))
            .ok()
            .and_then(|pin| pin["version"].as_str().map(str::to_owned))
            .unwrap_or_else(|| "?".into())
    });
    &PIN
}

/// Node's `os.release()`: the kernel release on macOS (`25.2.0`), `major.minor.build` on Windows (`10.0.26100`).
fn os_release() -> String {
    #[cfg(windows)]
    {
        windows_version()
            .map(|(major, minor, build)| format!("{major}.{minor}.{build}"))
            .unwrap_or_default()
    }
    #[cfg(target_os = "macos")]
    {
        darwin_release().unwrap_or_default()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        String::new()
    }
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn darwin_release() -> Option<String> {
    // SAFETY: `utsname` is fixed arrays of C chars, for which all zeros is a valid value.
    let mut name: libc::utsname = unsafe { std::mem::zeroed() };
    // SAFETY: `name` is a live `utsname` the call only writes; `release` is NUL-terminated after a successful call.
    if unsafe { libc::uname(&raw mut name) } != 0 {
        return None;
    }
    // SAFETY: as above, `release` holds a NUL-terminated string inside the array.
    let release = unsafe { std::ffi::CStr::from_ptr(name.release.as_ptr()) };
    Some(release.to_string_lossy().into_owned())
}

/// Windows' own version (major, minor, build), which no manifest shims: `RtlGetVersion`, the call libuv's
/// `uv_os_uname` (Node's `os.release()`) reads.
#[cfg(windows)]
#[allow(unsafe_code)]
pub(crate) fn windows_version() -> Option<(u32, u32, u32)> {
    use windows_sys::Win32::System::SystemInformation::OSVERSIONINFOW;
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn RtlGetVersion(info: *mut OSVERSIONINFOW) -> i32;
    }
    // SAFETY: OSVERSIONINFOW is plain integers and a UTF-16 array, for which all zeros is a valid value.
    let mut info: OSVERSIONINFOW = unsafe { std::mem::zeroed() };
    info.dwOSVersionInfoSize = size_of::<OSVERSIONINFOW>() as u32;
    // SAFETY: `info` is a live OSVERSIONINFOW with its size set, which the call only writes.
    (unsafe { RtlGetVersion(&raw mut info) } == 0).then_some((
        info.dwMajorVersion,
        info.dwMinorVersion,
        info.dwBuildNumber,
    ))
}

/// What Node's ICU knows of language tags, as `system_info/language_data.mjs` wrote it.
struct LanguageData {
    /// Languages with an English name (`Intl.DisplayNames(["en"], {type: "language"})`).
    named: HashSet<&'static str>,
    /// A 2-3 letter alias → its replacement (`lang`, `lang-Script`, `lang-REGION`).
    alias: HashMap<&'static str, &'static str>,
    /// A named language's usual script when it is not `Latn` (`-`: none).
    usual: HashMap<&'static str, &'static str>,
    /// `lang-REGION` → the script that region gives the language instead of its usual one (`-`: none).
    region: HashMap<&'static str, &'static str>,
    /// Scripts with an English name: `lang-Script` reads as "Language (Script)" only for these.
    scripts: HashSet<&'static str>,
}

static LANGUAGES: LazyLock<LanguageData> = LazyLock::new(|| {
    let mut sections: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut current = "";
    for line in include_str!("system_info/language_data.txt").lines() {
        if let Some(name) = line.strip_prefix("# ") {
            current = name;
        } else {
            sections
                .entry(current)
                .or_default()
                .extend(line.split_whitespace());
        }
    }
    let mut take = |name: &str| sections.remove(name).unwrap_or_default();
    let pairs = |items: Vec<&'static str>| -> HashMap<&'static str, &'static str> {
        items
            .into_iter()
            .filter_map(|item| item.split_once('='))
            .collect()
    };
    LanguageData {
        named: take("named").into_iter().collect(),
        alias: pairs(take("alias")),
        usual: pairs(take("usual")),
        region: pairs(take("region")),
        scripts: take("scripts").into_iter().collect(),
    }
});

/// Legacy tags whose variant names the language (`art-lojban` is Lojban), as `Intl.Locale` canonicalizes them.
const VARIANT_ALIASES: [(&str, &str, &str); 6] = [
    ("art", "lojban", "jbo"),
    ("zh", "guoyu", "zh"),
    ("zh", "hakka", "hak"),
    ("zh", "xiang", "hsn"),
    ("hy", "arevela", "hy"),
    ("hy", "arevmda", "hyw"),
];

/// A tag's language, script and region, or `None` where `new Intl.Locale(tag)` throws.
struct Tag {
    language: String,
    script: Option<String>,
    region: Option<String>,
    variants: Vec<String>,
}

fn alpha(s: &str, lens: std::ops::RangeInclusive<usize>) -> bool {
    lens.contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphabetic())
}

fn alnum(s: &str, lens: std::ops::RangeInclusive<usize>) -> bool {
    lens.contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Parses a Unicode locale identifier as `Intl.Locale` does: language, script, region, distinct variants, then
/// extensions (each singleton once) and a private use part.
fn parse_tag(tag: &str) -> Option<Tag> {
    let mut parts = tag.split('-').peekable();
    let language = parts
        .next()
        .filter(|l| alpha(l, 2..=3) || alpha(l, 5..=8))?;
    let mut parsed = Tag {
        language: language.to_ascii_lowercase(),
        script: None,
        region: None,
        variants: Vec::new(),
    };
    if let Some(script) = parts.next_if(|s| alpha(s, 4..=4)) {
        let mut script = script.to_ascii_lowercase();
        script[..1].make_ascii_uppercase();
        parsed.script = Some(script);
    }
    if let Some(region) = parts
        .next_if(|r| alpha(r, 2..=2) || (r.len() == 3 && r.bytes().all(|b| b.is_ascii_digit())))
    {
        parsed.region = Some(region.to_ascii_uppercase());
    }
    while let Some(variant) = parts.next_if(|v| {
        alnum(v, 5..=8) || (v.len() == 4 && v.as_bytes()[0].is_ascii_digit() && alnum(v, 4..=4))
    }) {
        let variant = variant.to_ascii_lowercase();
        if parsed.variants.contains(&variant) {
            return None;
        }
        parsed.variants.push(variant);
    }
    let mut singletons = Vec::new();
    while let Some(singleton) = parts.next() {
        if !alnum(singleton, 1..=1) {
            return None;
        }
        let singleton = singleton.to_ascii_lowercase();
        if singletons.contains(&singleton) {
            return None;
        }
        let private = singleton == "x";
        singletons.push(singleton);
        let min = if private { 1 } else { 2 };
        let mut any = false;
        while parts.next_if(|s| alnum(s, min..=8)).is_some() {
            any = true;
        }
        if !any {
            return None;
        }
        if private && parts.peek().is_some() {
            return None;
        }
    }
    Some(parsed)
}

/// `replyLanguageTag` (src/shared/reply-language.ts): a tag's language subtag, with a script that differs from the
/// language's usual one kept (`zh-TW` → `zh-Hant`); `None` for a malformed tag or a language without an English name.
fn reply_language_tag(tag: &str) -> Option<String> {
    let data = &*LANGUAGES;
    let mut tag = parse_tag(&tag.trim().replace('_', "-"))?;
    if let Some((_, _, to)) = VARIANT_ALIASES.iter().find(|(from, variant, _)| {
        tag.language == *from && tag.variants.iter().any(|v| v == variant)
    }) {
        tag.language = (*to).to_owned();
    } else if let Some(to) = data.alias.get(tag.language.as_str()) {
        let mut to = to.split('-');
        tag.language = to.next().unwrap_or_default().to_owned();
        for part in to {
            let slot = if part.len() == 4 {
                &mut tag.script
            } else {
                &mut tag.region
            };
            slot.get_or_insert_with(|| part.to_owned());
        }
    }
    let language = tag.language.as_str();
    if language == "und" || !data.named.contains(language) {
        return None;
    }
    let usual = data.usual.get(language).copied().unwrap_or("Latn");
    // `maximize()` fills an absent or unknown (`Zzzz`) script from the region, else the language's usual one.
    let script = match tag.script.as_deref() {
        Some(script) if script != "Zzzz" => script,
        _ => tag
            .region
            .as_deref()
            .and_then(|region| {
                data.region
                    .get(format!("{language}-{region}").as_str())
                    .copied()
            })
            .unwrap_or(usual),
    };
    if script == usual || script == "-" {
        return Some(language.to_owned());
    }
    // A script without an English name leaves `lang-Script` unnamed, so the plain language answers.
    Some(if data.scripts.contains(script) {
        format!("{language}-{script}")
    } else {
        language.to_owned()
    })
}

/// `deviceLanguageTag`: the first of `preferred`, then `fallback`, that has a reply language subtag.
fn device_language_tag(preferred: &[&str], fallback: Option<&str>) -> Option<String> {
    preferred
        .iter()
        .copied()
        .chain(fallback)
        .find_map(reply_language_tag)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn the_os_version_is_the_kernel_on_windows_and_the_mapped_darwin_on_macos() {
        assert_eq!(os_version("win32", "10.0.22631"), "10.0.22631");
        assert_eq!(os_version("darwin", "24.5.0"), "15.5.0");
        assert_eq!(os_version("darwin", "23.6.0"), "14.6.0");
        assert_eq!(os_version("darwin", "20.6.0"), "11.6.0");
        assert_eq!(os_version("darwin", "25.0.1"), "26.0.1");
        assert_eq!(os_version("darwin", "25"), "26.0.0");
        // A kernel it cannot map stays as it is.
        assert_eq!(os_version("darwin", "19.6.0"), "19.6.0");
        assert_eq!(os_version("darwin", ""), "");
        assert_eq!(os_version("linux", "6.8.0"), "6.8.0");
    }

    #[test]
    fn the_os_facts_carry_the_release_and_its_version() {
        let os = os_facts();
        let release = os["release"].as_str().unwrap();
        assert_eq!(os["version"], os_version(node_platform(), release));
        assert_eq!(
            shell_engine(),
            format!("momo-shell {}", env!("CARGO_PKG_VERSION"))
        );
    }

    /// `replyLanguageTag` under Node 24's ICU, case by case.
    #[test]
    fn reply_language_tag_answers_as_node_intl_did() {
        let cases: &[(&str, Option<&str>)] = &[
            ("ko-KR", Some("ko")),
            ("ko", Some("ko")),
            ("en-US", Some("en")),
            ("en", Some("en")),
            ("EN-us", Some("en")),
            ("en_GB", Some("en")),
            ("de-AT", Some("de")),
            ("ja-JP", Some("ja")),
            ("zh-Hans-CN", Some("zh")),
            ("zh-Hant-TW", Some("zh-Hant")),
            ("zh-TW", Some("zh-Hant")),
            ("zh-HK", Some("zh-Hant")),
            ("zh-MO", Some("zh-Hant")),
            ("zh-SG", Some("zh")),
            ("zh-CN", Some("zh")),
            ("zh", Some("zh")),
            ("zh-Hans-HK", Some("zh")),
            ("zh-Hant", Some("zh-Hant")),
            ("yue-Hant-HK", Some("yue")),
            ("yue-CN", Some("yue-Hans")),
            ("sr-Latn-RS", Some("sr-Latn")),
            ("sr-RS", Some("sr")),
            ("sr-ME", Some("sr-Latn")),
            ("sr-Cyrl-ME", Some("sr")),
            ("sh", Some("sr-Latn")),
            ("cnr", Some("sr-Latn")),
            ("cnr-RS", Some("sr")),
            ("iw-IL", Some("he")),
            ("in", Some("id")),
            ("tl-PH", Some("fil")),
            ("fil-PH", Some("fil")),
            ("mo", Some("ro")),
            ("pa-PK", Some("pa-Arab")),
            ("pa-Arab", Some("pa-Arab")),
            ("pa-IN", Some("pa")),
            ("uz-AF", Some("uz-Arab")),
            ("uz-Cyrl-UZ", Some("uz-Cyrl")),
            ("uz-Latn", Some("uz")),
            ("az-IR", Some("az-Arab")),
            ("az-Cyrl-AZ", Some("az-Cyrl")),
            ("en-Latn-US", Some("en")),
            ("ko-Latn", Some("ko-Latn")),
            ("en-Zzzz", Some("en")),
            ("en-Abcd", Some("en")),
            ("ja-Latn", Some("ja-Latn")),
            ("pt-BR", Some("pt")),
            ("es-419", Some("es")),
            ("es-MX", Some("es")),
            ("nb-NO", Some("nb")),
            ("no", Some("no")),
            ("haw", Some("haw")),
            ("chr-US", Some("chr")),
            ("und", None),
            ("und-KR", None),
            ("C", None),
            ("POSIX", None),
            ("en_US.UTF-8", None),
            ("", None),
            ("  fr-CA  ", Some("fr")),
            ("xx", None),
            ("qaa", None),
            ("x-private", None),
            ("en-US-u-ca-gregory", Some("en")),
            ("en-US-x-foo", Some("en")),
            ("en-US-POSIX", Some("en")),
            ("de-DE-1996", Some("de")),
            ("de-DE-1996-1996", None),
            ("en-a-bbb-a-ccc", None),
            ("en--US", None),
            ("toolongtag", None),
            ("abcdefghi", None),
            ("en-US-", None),
            ("e", None),
            ("1en", None),
            ("kok-IN", Some("kok")),
            ("mni-Beng-IN", Some("mni")),
            ("ks-Deva", Some("ks-Deva")),
            ("sd-IN", Some("sd-Deva")),
            ("ha-CM", Some("ha-Arab")),
            ("ms-Arab", Some("ms-Arab")),
            ("mn-Mong-CN", Some("mn-Mong")),
            ("mn-CN", Some("mn-Mong")),
            ("ff-Adlm-GN", Some("ff-Adlm")),
            ("ckb-IQ", Some("ckb")),
            ("vai-Vaii-LR", Some("vai")),
            ("cmn-TW", Some("zh-Hant")),
            ("art-lojban", Some("jbo")),
            ("zh-guoyu", Some("zh")),
            ("i-klingon", None),
            ("hy-arevmda", None),
            ("crr", Some("crr")),
            ("crr-Latn", Some("crr-Latn")),
            ("ar-001", Some("ar")),
            ("es-ES", Some("es")),
            ("es-150", Some("es")),
        ];
        for (tag, expected) in cases {
            assert_eq!(reply_language_tag(tag).as_deref(), *expected, "{tag:?}");
        }
    }

    #[test]
    fn device_language_is_the_first_named_preferred_then_the_app_locale() {
        assert_eq!(
            device_language_tag(&["C", "xx", "ko-KR"], Some("en")).as_deref(),
            Some("ko")
        );
        assert_eq!(
            device_language_tag(&[], Some("en-US")).as_deref(),
            Some("en")
        );
        assert_eq!(device_language_tag(&["und"], None), None);
        let fixed = Fixed::from_facts(
            &json!({"locale": {"appLocale": "en-US", "preferredLanguages": ["zh-Hant-TW", "en-US"]}}),
            false,
        );
        assert_eq!(fixed.device_language.as_deref(), Some("zh-Hant"));
        assert_eq!(fixed.node, "?");
        let fixed = Fixed::from_facts(&json!({}), true);
        assert_eq!(fixed.device_language, None);
        assert!(
            fixed.node.split('.').all(|n| n.parse::<u32>().is_ok()),
            "{}",
            fixed.node
        );
    }

    #[test]
    fn the_answer_has_every_system_info_field() {
        let dir = tempdir().unwrap();
        let package = dir.path().join("package.json");
        std::fs::write(&package, r#"{"version":"0.150.0"}"#).unwrap();
        let fixed = Fixed {
            device_language: Some("ko".into()),
            node: "26.13.1",
        };
        let info = answer(&package, &fixed);
        let fields: Vec<&str> = info
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            fields.len(),
            8,
            "appVersion platform arch deviceLanguage osRelease electron chrome node: {fields:?}"
        );
        assert_eq!(info["appVersion"], "0.150.0");
        assert_eq!(info["deviceLanguage"], "ko");
        assert_eq!(info["node"], "26.13.1");
        assert_eq!(info["chrome"], "?");
        assert_eq!(
            info["electron"],
            format!("momo-shell {}", env!("CARGO_PKG_VERSION"))
        );
        assert!(["darwin", "win32", "linux"].contains(&info["platform"].as_str().unwrap()));
        assert!(["arm64", "x64"].contains(&info["arch"].as_str().unwrap()));
        let release = info["osRelease"].as_str().unwrap();
        assert!(
            release.split('.').count() >= 2 && release.split('.').all(|n| n.parse::<u32>().is_ok()),
            "{release}"
        );
        let unknown = answer(
            &package,
            &Fixed {
                device_language: None,
                node: "?",
            },
        );
        assert_eq!(unknown["deviceLanguage"], Value::Null);
    }
}
