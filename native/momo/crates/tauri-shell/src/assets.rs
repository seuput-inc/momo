use crate::range::{ParsedRange, parse_range};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use tauri::http::{Method, Request, Response, StatusCode, header};

fn empty(status: StatusCode) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .body(Vec::new())
        .expect("valid response")
}

fn path_from_uri(uri: &tauri::http::Uri) -> Option<PathBuf> {
    let origin = (uri.scheme_str(), uri.authority().map(|a| a.as_str()));
    let valid_origin = origin == (Some("app"), Some("momo"))
        || (cfg!(windows)
            && matches!(
                origin,
                (Some("app"), Some("localhost")) | (Some("http"), Some("app.localhost"))
            ));
    if !valid_origin {
        return None;
    }
    let raw = uri.path().strip_prefix('/')?;
    if raw.is_empty() {
        return Some(PathBuf::from("index.html"));
    }
    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let byte = if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            let value = u8::from_str_radix(hex, 16).ok()?;
            if matches!(value, b'/' | b'\\' | 0 | b'%') {
                return None;
            }
            i += 3;
            value
        } else {
            let value = bytes[i];
            i += 1;
            value
        };
        if byte == b'\\' || byte == 0 {
            return None;
        }
        decoded.push(byte);
    }
    let text = std::str::from_utf8(&decoded).ok()?;
    if text
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == ".." || part.contains(':'))
    {
        return None;
    }
    let path = PathBuf::from(text);
    path.components()
        .all(|component| matches!(component, Component::Normal(_)))
        .then_some(path)
}

fn mime(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "html" | "htm" => "text/html",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "json" | "map" | "webmanifest" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "wasm" => "application/wasm",
        "webm" => "video/webm",
        "mp4" => "video/mp4",
        "mp3" => "audio/mpeg",
        "txt" => "text/plain",
        _ => "application/octet-stream",
    }
}

/// The plugin editor's frame (`src/renderer/public/plugin-frame.html`, `PLUGIN_FRAME_URL` in `src/shared/plugin-ui.ts`):
/// the one renderer file the page may frame, served with `PLUGIN_FRAME_POLICY` instead of the page's policy.
pub(crate) const PLUGIN_FRAME_FILE: &str = "plugin-frame.html";
/// The editor frame's policy as a header: `PLUGIN_FRAME_CSP` (`src/shared/plugin-ui.ts`) and a sandbox of scripts
/// alone, so the document is an opaque origin however it is opened. A header, unlike the `about:srcdoc` frame's
/// `<meta>`, is not intersected with the page's `script-src 'self'`, so the plugin's inline scripts run.
const PLUGIN_FRAME_POLICY: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; connect-src 'none'; frame-src 'none'; worker-src 'none'; form-action 'none'; base-uri 'none'; sandbox allow-scripts";

/// Whether `uri` asks for the profile-migration page (`/__profile/migrate`), whichever form of the app origin it has.
pub fn is_bootstrap(uri: &tauri::http::Uri) -> bool {
    path_from_uri(uri).is_some_and(|path| path == Path::new("__profile/migrate"))
}

/// Serves renderer files. The caller must run this function off the UI thread.
pub fn serve(root: &Path, request: Request<Vec<u8>>, policy: &str) -> Response<Vec<u8>> {
    let head = request.method() == Method::HEAD;
    if request.method() != Method::GET && !head {
        return Response::builder()
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .header(header::ALLOW, "GET, HEAD")
            .body(Vec::new())
            .expect("valid response");
    }
    let Some(relative) = path_from_uri(request.uri()) else {
        return empty(StatusCode::NOT_FOUND);
    };
    if relative == Path::new("__profile/migrate") {
        let body = if head {
            Vec::new()
        } else {
            b"<!doctype html><html><head><meta charset=\"utf-8\"><title>Momo</title></head><body><p id=\"omp-profile-error\" role=\"alert\"></p><button id=\"omp-profile-retry\" hidden onclick=\"location.reload()\">Retry / \xeb\x8b\xa4\xec\x8b\x9c \xec\x8b\x9c\xeb\x8f\x84</button></body></html>".to_vec()
        };
        return Response::builder().status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/html; charset=utf-8")
            .header(header::CACHE_CONTROL, "no-store")
            .header(header::CONTENT_SECURITY_POLICY, "default-src 'none'; script-src 'unsafe-inline'; connect-src ipc: http://ipc.localhost; frame-src 'none'; object-src 'none'")
            .body(body).expect("bootstrap response");
    }
    let Ok(root) = root.canonicalize() else {
        return empty(StatusCode::NOT_FOUND);
    };
    let Ok(path) = root.join(&relative).canonicalize() else {
        return empty(StatusCode::NOT_FOUND);
    };
    if !path.starts_with(&root) {
        return empty(StatusCode::NOT_FOUND);
    }
    let Ok(mut file) = File::open(path) else {
        return empty(StatusCode::NOT_FOUND);
    };
    let Ok(metadata) = file.metadata() else {
        return empty(StatusCode::NOT_FOUND);
    };
    if !metadata.is_file() {
        return empty(StatusCode::NOT_FOUND);
    }
    let frame = relative == Path::new(PLUGIN_FRAME_FILE);
    // The document's own `<meta>` policy narrows the header's (a page answers to both). Its connect, image and media
    // sources are the Electron page's: they leave out the host's IPC endpoint and the app-media origins the header
    // names, so the header alone speaks for those three.
    let mut page = None;
    let size = if mime(&relative) == "text/html" && !frame {
        let mut raw = Vec::new();
        if file.read_to_end(&mut raw).is_err() {
            return empty(StatusCode::INTERNAL_SERVER_ERROR);
        }
        let raw = match String::from_utf8(raw) {
            Ok(text) => without_meta_network_sources(&text).into_bytes(),
            Err(error) => error.into_bytes(),
        };
        let size = raw.len() as u64;
        page = Some(raw);
        size
    } else {
        metadata.len()
    };
    let selected = request
        .headers()
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|v| parse_range(v, size))
        .unwrap_or(ParsedRange::None);
    let selected = match selected {
        ParsedRange::None => None,
        ParsedRange::Range(start, end) => Some((start, end)),
        ParsedRange::Unsatisfiable => {
            return Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{size}"))
                .header(header::CONTENT_LENGTH, "0")
                .body(Vec::new())
                .expect("valid response");
        }
    };
    let (start, length) = selected.map_or((0, size), |(start, end)| (start, end - start + 1));
    let mut builder = Response::builder()
        .status(if selected.is_some() {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        })
        .header(header::CONTENT_TYPE, mime(&relative))
        .header(header::CONTENT_LENGTH, length.to_string())
        .header(header::ACCEPT_RANGES, "bytes")
        .header(
            header::CACHE_CONTROL,
            if frame { "no-store" } else { "no-cache" },
        );
    if frame {
        builder = builder
            .header(header::CONTENT_SECURITY_POLICY, PLUGIN_FRAME_POLICY)
            .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    } else if mime(&relative) == "text/html" {
        builder = builder.header(header::CONTENT_SECURITY_POLICY, policy);
    }
    if let Some((start, end)) = selected {
        builder = builder.header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{size}"));
    }
    let mut body = Vec::new();
    if !head {
        if let Some(page) = &page {
            body.extend_from_slice(&page[start as usize..(start + length) as usize]);
        } else if file.seek(SeekFrom::Start(start)).is_err()
            || file.take(length).read_to_end(&mut body).is_err()
            || body.len() as u64 != length
        {
            return empty(StatusCode::INTERNAL_SERVER_ERROR);
        }
    }
    builder.body(body).expect("valid response")
}

/// The page with its `<meta http-equiv="Content-Security-Policy">` stripped of `default-src` and the `connect-src`,
/// `img-src` and `media-src` directives (without those three, `default-src` would govern them again: the header
/// carries its own full `default-src`). A page carrying no such meta comes back as it was.
fn without_meta_network_sources(html: &str) -> String {
    const MARK: &str = "http-equiv=\"Content-Security-Policy\"";
    let Some(mark) = html.find(MARK) else {
        return html.to_owned();
    };
    let tag_end = html[mark..].find('>').map_or(html.len(), |at| mark + at);
    let Some(open) = html[mark..tag_end]
        .find("content=\"")
        .map(|at| mark + at + "content=\"".len())
    else {
        return html.to_owned();
    };
    let Some(close) = html[open..].find('"').map(|at| open + at) else {
        return html.to_owned();
    };
    let kept: Vec<&str> = html[open..close]
        .split(';')
        .map(str::trim)
        .filter(|directive| {
            !directive.is_empty()
                && !matches!(
                    directive.split_ascii_whitespace().next(),
                    Some("default-src" | "connect-src" | "img-src" | "media-src")
                )
        })
        .collect();
    format!("{}{}{}", &html[..open], kept.join("; "), &html[close..])
}

pub fn content_policy(media_origin: Option<&str>) -> Result<String, String> {
    if let Some(origin) = media_origin {
        let parsed = url::Url::parse(origin).map_err(|_| "Invalid native media origin")?;
        if parsed.scheme() != "http"
            || parsed.host_str() != Some("127.0.0.1")
            || parsed.port().is_none_or(|port| port == 0)
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.path() != "/"
            || parsed.query().is_some()
            || parsed.fragment().is_some()
            || parsed.origin().ascii_serialization() != origin
        {
            return Err("Native media CSP requires the exact allocated loopback origin".into());
        }
    }
    let media_origin = media_origin.unwrap_or("");
    let registered_media = if cfg!(windows) {
        "http://momo-media.localhost"
    } else {
        ""
    };
    // The page frames the plugin editor's file alone, at the app origin this platform's webview uses.
    let frame = if cfg!(windows) {
        "http://app.localhost"
    } else {
        "app://momo"
    };
    Ok(format!(
        "default-src 'self' app: http://app.localhost; script-src 'self' 'wasm-unsafe-eval' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob: momo-media: {registered_media} {media_origin}; media-src 'self' blob: momo-media: {registered_media} {media_origin}; font-src 'self' data:; connect-src 'self' ipc: http://ipc.localhost; frame-src {frame}/{PLUGIN_FRAME_FILE}; object-src 'none'; base-uri 'self'"
    ))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_documents_meta_policy_keeps_every_directive_but_the_three_the_header_widens() {
        let page = "<head><meta charset=\"UTF-8\" />\n<meta\n http-equiv=\"Content-Security-Policy\"\n content=\"default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; img-src 'self' data: blob:; media-src 'self' blob: momo-media:; connect-src 'self'; worker-src 'self' blob:\"\n/>\n<title>x</title></head>";
        let rewritten = without_meta_network_sources(page);
        for policy in [&rewritten, &content_policy(None).unwrap()] {
            assert!(policy.contains("'wasm-unsafe-eval'"));
            assert!(!policy.contains("'unsafe-eval'"));
        }
        assert!(
            rewritten.contains(
                "content=\"script-src 'self' 'wasm-unsafe-eval'; worker-src 'self' blob:\""
            )
        );
        assert!(rewritten.starts_with("<head><meta charset=\"UTF-8\" />\n<meta\n http-equiv="));
        assert!(rewritten.ends_with("\n/>\n<title>x</title></head>"));
        assert_eq!(
            without_meta_network_sources("<p>no policy</p>"),
            "<p>no policy</p>"
        );
    }
    #[test]
    fn a_served_page_loses_only_the_meta_sources_and_ranges_read_the_rewritten_bytes() {
        let fixture = Fixture::new();
        let page = "<meta http-equiv=\"Content-Security-Policy\" content=\"script-src 'self'; connect-src 'self'\">";
        fs::write(fixture.0.join("page.html"), page).unwrap();
        let whole = fixture.get("app://momo/page.html");
        let expected =
            "<meta http-equiv=\"Content-Security-Policy\" content=\"script-src 'self'\">";
        assert_eq!(whole.body(), expected.as_bytes());
        assert_eq!(
            whole.headers()[header::CONTENT_LENGTH],
            expected.len().to_string()
        );
        let ranged = serve(
            &fixture.0,
            Request::builder()
                .uri("app://momo/page.html")
                .header(header::RANGE, "bytes=1-4")
                .body(Vec::new())
                .unwrap(),
            &content_policy(None).unwrap(),
        );
        assert_eq!(ranged.body(), &expected.as_bytes()[1..5]);
    }
    #[test]
    fn media_gateway_permission_is_exact_and_does_not_allow_network_connections() {
        let origin = "http://127.0.0.1:49152";
        let policy = content_policy(Some(origin)).unwrap();
        let permitted: Vec<_> = policy
            .split(';')
            .filter(|directive| directive.contains(origin))
            .collect();
        assert_eq!(permitted.len(), 2);
        assert!(
            permitted
                .iter()
                .any(|directive| directive.trim_start().starts_with("img-src "))
        );
        assert!(
            permitted
                .iter()
                .any(|directive| directive.trim_start().starts_with("media-src "))
        );
        assert!(
            !policy
                .split(';')
                .find(|directive| directive.trim_start().starts_with("connect-src "))
                .unwrap()
                .contains(origin)
        );
        let fixture = Fixture::new();
        let response = serve(
            &fixture.0,
            Request::builder()
                .uri("app://momo/index.html")
                .body(Vec::new())
                .unwrap(),
            &policy,
        );
        assert_eq!(response.headers()[header::CONTENT_SECURITY_POLICY], policy);
    }
    #[cfg(windows)]
    #[test]
    fn windows_player_response_permits_initial_media_request_and_exact_redirect() {
        let initial =
            crate::preview::media::for_webview("momo-media://stream/native-player").unwrap();
        let initial = url::Url::parse(&initial)
            .unwrap()
            .origin()
            .ascii_serialization();
        let redirect = "http://127.0.0.1:49152";
        let fixture = Fixture::new();
        let response = serve(
            &fixture.0,
            Request::builder()
                .uri("http://app.localhost/index.html")
                .body(Vec::new())
                .unwrap(),
            &content_policy(Some(redirect)).unwrap(),
        );
        let header = response.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap();
        let sources = |name| {
            header
                .split(';')
                .find_map(|directive| {
                    let mut fields = directive.split_ascii_whitespace();
                    (fields.next() == Some(name)).then(|| fields.collect::<Vec<_>>())
                })
                .unwrap()
        };
        let media = sources("media-src");
        assert!(
            media.contains(&initial.as_str()),
            "audio/video must reach the native 302 handler"
        );
        assert!(
            media.contains(&redirect),
            "audio/video must follow the allocated stream redirect"
        );
        assert!(!media.contains(&"http://127.0.0.1:*"));
        assert!(!media.contains(&"http://127.0.0.1:49153"));
        let connections = sources("connect-src");
        assert!(!connections.contains(&initial.as_str()));
        assert!(!connections.contains(&redirect));
    }
    #[test]
    fn the_page_frames_the_plugin_editor_file_alone_which_answers_with_its_own_policy() {
        let policy = content_policy(None).unwrap();
        let frames: Vec<_> = policy
            .split(';')
            .filter(|directive| directive.trim_start().starts_with("frame-src "))
            .collect();
        let origin = if cfg!(windows) {
            "http://app.localhost"
        } else {
            "app://momo"
        };
        assert_eq!(
            frames,
            [format!(" frame-src {origin}/plugin-frame.html").as_str()]
        );
        let shared = include_str!("../../../../../src/shared/plugin-ui.ts");
        let csp = PLUGIN_FRAME_POLICY
            .strip_suffix("; sandbox allow-scripts")
            .unwrap();
        assert!(
            shared.contains(&format!("export const PLUGIN_FRAME_CSP =\n\t\"{csp}\";")),
            "PLUGIN_FRAME_CSP in src/shared/plugin-ui.ts must equal the policy the shell sends"
        );
        let fixture = Fixture::new();
        let page = "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; connect-src 'none'\"><script>1</script>";
        fs::write(fixture.0.join("plugin-frame.html"), page).unwrap();
        let frame = fixture.get(&format!("{origin}/plugin-frame.html"));
        assert_eq!(frame.status(), StatusCode::OK);
        assert_eq!(
            frame.body(),
            page.as_bytes(),
            "the frame's own meta is kept"
        );
        assert_eq!(
            frame.headers()[header::CONTENT_SECURITY_POLICY],
            PLUGIN_FRAME_POLICY
        );
        assert_eq!(frame.headers()[header::CACHE_CONTROL], "no-store");
        assert_eq!(frame.headers()[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        // Any other page keeps the app's policy.
        fs::write(fixture.0.join("other.html"), page).unwrap();
        let other = fixture.get(&format!("{origin}/other.html"));
        assert_eq!(
            other.headers()[header::CONTENT_SECURITY_POLICY],
            content_policy(None).unwrap()
        );
    }

    #[test]
    fn media_policy_rejects_wildcards_and_unrelated_or_injected_origins() {
        for origin in [
            "http://127.0.0.1:*",
            "http://localhost:49152",
            "https://127.0.0.1:49152",
            "http://127.0.0.1:49152/path",
            "http://name@127.0.0.1:49152",
            "http://127.0.0.1:49152#fragment",
            "http://127.0.0.1:49152; connect-src *",
        ] {
            assert!(content_policy(Some(origin)).is_err(), "{origin}");
        }
    }
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);
    use std::fs;
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!(
                "momo-assets-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("index.html"), b"index").unwrap();
            fs::write(dir.join("app.js"), b"abcdef").unwrap();
            Self(dir)
        }
        fn get(&self, uri: &str) -> Response<Vec<u8>> {
            serve(
                &self.0,
                Request::builder().uri(uri).body(Vec::new()).unwrap(),
                &content_policy(None).unwrap(),
            )
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn serves_only_assets_from_the_expected_origin() {
        let f = Fixture::new();
        assert_eq!(f.get("app://momo/?v=1").body(), b"index");
        if cfg!(windows) {
            assert_eq!(f.get("http://app.localhost/app.js?x=1").body(), b"abcdef");
            assert_eq!(f.get("app://localhost/app.js?x=1").body(), b"abcdef");
        }
        assert_eq!(f.get("app://other/app.js").status(), StatusCode::NOT_FOUND);
        assert_eq!(f.get("app://momo/missing").status(), StatusCode::NOT_FOUND);
        assert_eq!(
            f.get("app://momo/app.js").headers()[header::CONTENT_TYPE],
            "text/javascript"
        );
        for path in [
            "%2e%2e/secret",
            "%2e/secret",
            "a%2fb",
            "a%5cb",
            "%252e%252e/secret",
            "a//b",
            "C:%5csecret",
        ] {
            assert_eq!(
                f.get(&format!("app://momo/{path}")).status(),
                StatusCode::NOT_FOUND,
                "{path}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlinks_outside_root() {
        use std::os::unix::fs::symlink;
        let f = Fixture::new();
        let outside = Fixture::new();
        symlink(&outside.0, f.0.join("outside")).unwrap();
        assert_eq!(
            f.get("app://momo/outside/index.html").status(),
            StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn handles_methods_and_ranges() {
        let f = Fixture::new();
        let request = |method, range_value: Option<&str>| {
            let mut builder = Request::builder().method(method).uri("app://momo/app.js");
            if let Some(value) = range_value {
                builder = builder.header(header::RANGE, value);
            }
            serve(
                &f.0,
                builder.body(Vec::new()).unwrap(),
                &content_policy(None).unwrap(),
            )
        };
        let partial = request(Method::GET, Some("bytes=1-3"));
        assert_eq!(partial.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(partial.body(), b"bcd");
        assert_eq!(partial.headers()[header::CONTENT_RANGE], "bytes 1-3/6");
        let head = request(Method::HEAD, Some("bytes=-2"));
        assert_eq!(head.status(), StatusCode::PARTIAL_CONTENT);
        assert!(head.body().is_empty());
        assert_eq!(head.headers()[header::CONTENT_LENGTH], "2");
        let unsatisfiable = request(Method::GET, Some("bytes=9-"));
        assert_eq!(unsatisfiable.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(unsatisfiable.headers()[header::CONTENT_RANGE], "bytes */6");
        assert_eq!(
            request(Method::POST, None).status(),
            StatusCode::METHOD_NOT_ALLOWED
        );
    }
}
