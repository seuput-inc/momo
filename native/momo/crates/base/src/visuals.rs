//! `gui_visualize` file admission, snapshot history and `omp-visual:` serving.

mod check;
mod store;

use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};
pub use store::{TabRequest, ipc_visuals, open_file, saved_after_retry, tab_views};
use tokio::io::AsyncReadExt;

use crate::fs::{disk, error::NodeError};
use crate::hub::{Kind, Outcome, params};
use crate::server::{Fault, Reply};

pub fn register(registry: &mut crate::server::Registry) {
    store::register(registry);
    check::register(registry);
}

const MAX_FILE: u64 = 5 * 1024 * 1024;
/// The most bytes of inline HTML a `gui_visualize` open takes.
const MAX_HTML: usize = 2 * 1024 * 1024;

/// The policy on every `omp-visual:` response. A visual's page loads only from its own origin (the entry and the assets
/// `Request::resolve` allows) and from `data:`/`blob:`, so it cannot send what it reads to another site by `fetch`,
/// `sendBeacon`, `<a ping>`, a WebSocket, an image, a stylesheet, a prefetch, a form or a frame. `default-src 'none'` is
/// stricter than `'self'`: every allowed kind is named below. Inline script and style stay (agent-written pages are one
/// file) and so does `unsafe-eval`, which adds nothing to what inline script can do. What CSP does not cover
/// (navigation, popups, WebRTC) the visual session in main/preview/host.ts refuses.
const CSP: &str = concat!(
    "default-src 'none'; ",
    "script-src 'self' 'unsafe-inline' 'unsafe-eval' blob:; ",
    "style-src 'self' 'unsafe-inline'; ",
    "img-src 'self' data: blob:; ",
    "media-src 'self' data: blob:; ",
    "font-src 'self' data:; ",
    "connect-src 'self' data: blob:; ",
    "worker-src 'self' blob:; ",
    "frame-src 'none'; ",
    "object-src 'none'; ",
    "base-uri 'self'; ",
    "form-action 'none'",
);

/// Synchronous page navigation and committed version tracking in the Preview host.
pub const KIND: Kind = Kind {
    name: "visualNavigation",
    open: |_, _, _| Ok(()),
    close: |_| {},
    call: |_, method, raw| match method {
        "destination" => {
            Outcome::Now(params::<Navigation>(raw).map(|p| destination(p.shown.as_deref(), &p.url)))
        }
        _ => Outcome::fault(
            "unknown_method",
            format!("Unknown visual navigation method: {method}"),
        ),
    },
};

#[derive(serde::Deserialize)]
struct Navigation {
    shown: Option<String>,
    url: String,
}

fn destination(shown: Option<&str>, address: &str) -> Value {
    let Ok(url) = url::Url::parse(address) else {
        return Value::Null;
    };
    if url.scheme() == "about" && matches!(url.path(), "blank" | "srcdoc") {
        return json!({});
    }
    match identity(&url) {
        Some((id, version)) if Some(id) == shown => json!({ "version": version }),
        _ => Value::Null,
    }
}

fn identity(url: &url::Url) -> Option<(&str, &str)> {
    if url.scheme() != "omp-visual" {
        return None;
    }
    let (version, id) = url.host_str()?.strip_prefix('v')?.split_once('-')?;
    if version.is_empty() || !version.bytes().all(|b| b.is_ascii_digit()) || !store::valid_id(id) {
        return None;
    }
    Some((id, version))
}

/// What an `omp-visual://v<N>-<id>/<path>` address names: the visual, its version (none past `u64`) and the path,
/// percent-decoded without its leading slashes (WHATWG parsing, as main's `new URL` and `decodeURIComponent` did). None
/// for another scheme, a host of another shape or a path that does not decode to UTF-8.
fn named(address: &str) -> Option<(String, Option<u64>, String)> {
    let url = url::Url::parse(address).ok()?;
    let (id, version) = identity(&url)?;
    let path = percent_encoding::percent_decode_str(url.path())
        .decode_utf8()
        .ok()?;
    Some((
        id.to_owned(),
        version.parse().ok(),
        path.trim_start_matches('/').to_owned(),
    ))
}

fn mime(path: &Path, asset: bool) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?;
    let mut folded = [0; 5];
    let folded = folded.get_mut(..ext.len())?;
    folded.copy_from_slice(ext.as_bytes());
    folded.make_ascii_lowercase();
    Some(match &*folded {
        b"html" | b"htm" => "text/html",
        b"svg" => "image/svg+xml",
        b"png" => "image/png",
        b"jpg" | b"jpeg" => "image/jpeg",
        b"gif" => "image/gif",
        b"webp" => "image/webp",
        b"avif" => "image/avif",
        b"txt" => "text/plain",
        _ if !asset => return None,
        b"css" => "text/css",
        b"js" | b"mjs" => "text/javascript",
        b"json" => "application/json",
        b"ico" => "image/x-icon",
        b"woff" => "font/woff",
        b"woff2" => "font/woff2",
        b"ttf" => "font/ttf",
        b"otf" => "font/otf",
        b"mp4" => "video/mp4",
        b"webm" => "video/webm",
        b"mp3" => "audio/mpeg",
        b"wav" => "audio/wav",
        b"wasm" => "application/wasm",
        b"md" => "text/plain",
        _ => return None,
    })
}

async fn source(
    cwd: &str,
    raw: &str,
    path: &Path,
) -> Result<(PathBuf, PathBuf, String, Vec<u8>), Fault> {
    let fail = |message| Fault::new("visual", message);
    let root = disk::real(cwd)
        .await
        .ok_or_else(|| fail(format!("The working directory is unavailable: {cwd}")))?;
    let target = disk::real(path)
        .await
        .ok_or_else(|| fail(format!("No such file: {raw}")))?;
    let entry = target
        .strip_prefix(&root)
        .ok()
        .filter(|entry| !entry.as_os_str().as_encoded_bytes().starts_with(b".."))
        .ok_or_else(|| fail(format!("{raw} is outside the working directory")))?;
    let io = |error, syscall| {
        let error = NodeError::new(&error, syscall, target.to_str());
        Fault::new(error.code, error.message)
    };
    let stat = tokio::fs::metadata(&target)
        .await
        .map_err(|e| io(e, "stat"))?;
    if !stat.is_file() {
        return Err(fail(format!("{raw} is not a file")));
    }
    if mime(&target, false).is_none() {
        return Err(fail(
            "visualize shows .html, .htm, .svg, .txt and image files".into(),
        ));
    }
    let too_large = || fail(format!("{raw} is larger than 5 MB"));
    if stat.len() > MAX_FILE {
        return Err(too_large());
    }
    let mut bytes = Vec::with_capacity(stat.len() as usize);
    tokio::fs::File::open(&target)
        .await
        .map_err(|e| io(e, "open"))?
        .take(MAX_FILE + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|e| io(e, "read"))?;
    if bytes.len() as u64 > MAX_FILE {
        return Err(too_large());
    }
    let entry = entry.to_string_lossy().into_owned();
    #[cfg(windows)]
    let entry = entry.replace('\\', "/");
    Ok((target, root, entry, bytes))
}

enum Location {
    Snapshot {
        dir: PathBuf,
        id: String,
        file: String,
    },
    Asset {
        root: PathBuf,
        relative: String,
    },
}

struct Request {
    entry: PathBuf,
    location: Location,
}

fn visible(name: &str) -> bool {
    !name
        .split(std::path::is_separator)
        .any(|part| part.starts_with('.'))
}

impl Request {
    async fn resolve(&self) -> Option<(PathBuf, &'static str)> {
        match &self.location {
            Location::Snapshot { dir, id, file } => {
                if !store::valid_id(id) || Path::new(file).file_name()?.to_str()? != file {
                    return None;
                }
                let folder = disk::real(dir).await?.join(id);
                let real = disk::real(folder.join(file)).await?;
                (real.parent()? == folder)
                    .then(|| (real, mime(&self.entry, false).unwrap_or("text/html")))
            }
            Location::Asset { root, relative } => {
                let requested = Path::new(relative);
                if !visible(relative)
                    || !requested
                        .components()
                        .all(|c| matches!(c, Component::Normal(_)))
                {
                    return None;
                }
                let kind = mime(requested, true)?;
                let parent = self.entry.parent()?;
                let mut parts = requested.components();
                for component in parent.components() {
                    let other = parts.next()?;
                    if component != other
                        && !(cfg!(windows)
                            && component
                                .as_os_str()
                                .eq_ignore_ascii_case(other.as_os_str()))
                    {
                        return None;
                    }
                }
                let real = disk::real(root.join(requested)).await?;
                let within = real.strip_prefix(root.join(parent)).ok()?;
                if !visible(within.to_str()?)
                    || mime(&real, true)? != kind
                    || !tokio::fs::metadata(&real).await.ok()?.is_file()
                {
                    return None;
                }
                Some((real, kind))
            }
        }
    }
}

/// The response to an `omp-visual:` request, which main passes on as it is: status, headers (`CSP` on every one) and the
/// body as the `bin` tail. 200 with the file `resolve` allows and its type, else 404.
async fn file(p: Option<Request>) -> Result<Reply, Fault> {
    let resolved = match p {
        Some(p) => p.resolve().await,
        None => None,
    };
    let found = match resolved {
        Some((file, kind)) => tokio::fs::read(file).await.ok().map(|body| (body, kind)),
        None => None,
    };
    let content_type = match &found {
        Some((_, kind)) if kind.starts_with("text/") => format!("{kind}; charset=utf-8"),
        Some((_, kind)) => (*kind).to_owned(),
        None => "text/plain; charset=utf-8".to_owned(),
    };
    let reply = Reply::json(&json!({
        "status": if found.is_some() { 200 } else { 404 },
        "headers": {
            "Content-Security-Policy": CSP,
            "Cache-Control": "no-store",
            "X-Content-Type-Options": "nosniff",
            "Content-Type": content_type,
        },
    }))?;
    Ok(reply.with_bin(found.map_or_else(|| b"Not found".to_vec(), |(body, _)| body)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn named_reads_a_visual_address_as_new_url_and_decode_uri_component_did() {
        let id = "0123456789abcdef";
        assert_eq!(
            named(&format!("omp-visual://v3-{id}//site/a%20b.css?x#y")),
            Some((id.into(), Some(3), "site/a b.css".into()))
        );
        assert_eq!(
            named(&format!("omp-visual://v1-{id}/a/../b.html")),
            Some((id.into(), Some(1), "b.html".into()))
        );
        assert_eq!(
            named(&format!("omp-visual://v99999999999999999999-{id}/x")),
            Some((id.into(), None, "x".into()))
        );
        for refused in [
            format!("https://v1-{id}/x"),
            format!("omp-visual://v-{id}/x"),
            format!("omp-visual://v1-{}/x", &id[1..]),
            "omp-visual://v1-0123456789ABCDEF/x".into(),
            format!("omp-visual://v1-{id}/%FF"),
            "not a url".into(),
        ] {
            assert_eq!(named(&refused), None, "{refused}");
        }
    }

    #[test]
    fn navigation_allows_only_empty_documents_and_versions_of_the_shown_visual() {
        let shown = Some("0123456789abcdef");
        for (url, version) in [
            ("omp-visual://v3-0123456789abcdef", "3"),
            ("omp-visual://v1-0123456789abcdef/site/index.html", "1"),
            (
                "omp-visual://v9-0123456789abcdef/other/page.html?x=1#y",
                "9",
            ),
            (
                "omp-visual://v99999999999999999999-0123456789abcdef/%FF",
                "99999999999999999999",
            ),
        ] {
            assert_eq!(destination(shown, url), json!({"version": version}));
            assert_eq!(destination(None, url), Value::Null);
        }
        for url in ["about:blank", "about:blank#top", "about:srcdoc"] {
            assert_eq!(destination(shown, url), json!({}));
            assert_eq!(destination(None, url), json!({}));
        }
        for url in [
            "https://v3-0123456789abcdef/",
            "omp-visual://v3-0123456789ABCDEF/",
            "omp-visual://x3-0123456789abcdef/",
            "omp-visual://v3-0123456789abcdef0/",
            "omp-visual://v1-fedcba9876543210/index.html",
            "blob:omp-visual://v1-0123456789abcdef/uuid",
            "https://evil.example/?d=secret",
            "http://127.0.0.1:9/",
            "http://localhost/",
            "ws://evil.example/",
            "file:///etc/passwd",
            "data:text/html,<script>1</script>",
            "javascript:alert(1)",
            "about:version",
            "chrome://gpu",
            "mailto:a@example.com",
            "",
            "not a url",
        ] {
            assert_eq!(destination(shown, url), Value::Null, "{url}");
        }
    }

    #[tokio::test]
    async fn every_response_carries_the_policy_and_a_miss_is_a_404_body() {
        let missing = file(None).await.unwrap();
        assert_eq!(missing.bin.as_deref(), Some(&b"Not found"[..]));
        let result: serde_json::Value = serde_json::from_str(missing.result.get()).unwrap();
        assert_eq!(result["status"], 404);
        assert_eq!(result["headers"]["Content-Security-Policy"], CSP);
        assert_eq!(result["headers"]["Cache-Control"], "no-store");
        assert_eq!(result["headers"]["X-Content-Type-Options"], "nosniff");
        assert_eq!(
            result["headers"]["Content-Type"],
            "text/plain; charset=utf-8"
        );
        assert!(!CSP.contains("http") && !CSP.contains('*'));
    }
}
