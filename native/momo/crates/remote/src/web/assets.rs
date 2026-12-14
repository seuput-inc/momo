//! The renderer's built files a browser may be handed (`server.ts` `#static`, `#resolveFile`, `#brotliOf`): the
//! allowlist, the MIME table, a file resolved inside its root (a symlink pointing out is refused), and the brotli copy:
//! a `.br` beside the file when it is not older than the file (builds before 15 Dec 2026 wrote them at quality 11, and
//! the previous builds' archive keeps theirs), else compressed here once at quality 9 (11 is too slow for a request)
//! and kept in memory.

use momo_base::relock::Relock;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use hyper::body::Bytes;

/// Compressed copies of static files kept in memory, in bytes.
const COMPRESSED_CACHE_MAX_BYTES: usize = 64 * 1024 * 1024;
/// A file at most this long is sent as it is: brotli would cost more than it saves.
pub const BROTLI_MIN_BYTES: u64 = 1024;
const BROTLI_QUALITY: i32 = 9;
const BROTLI_LGWIN: i32 = 22;

const STATIC_DIRS: [&str; 6] = [
    "/assets/",
    "/cmaps/",
    "/standard_fonts/",
    "/wasm/",
    "/icons/",
    "/screenshots/",
];
const STATIC_FILES: [&str; 5] = [
    "/manifest.webmanifest",
    "/sw.js",
    "/pre-paint.js",
    "/favicon.ico",
    "/apple-touch-icon.png",
];
/// The plugin editor's frame (`src/renderer/public/plugin-frame.html`, `PLUGIN_FRAME_URL` in `src/shared/plugin-ui.ts`):
/// served with `PLUGIN_FRAME_POLICY` as its header, not the page's policy, and framed by this origin only.
pub const PLUGIN_FRAME_ROUTE: &str = "/plugin-frame.html";
/// The editor frame's policy as a header: `PLUGIN_FRAME_CSP` (`src/shared/plugin-ui.ts`) and a sandbox of scripts
/// alone, so the document is an opaque origin however it is opened. A header, unlike the `about:srcdoc` frame's
/// `<meta>`, is not intersected with the page's `script-src 'self'`, so the plugin's inline scripts run.
pub const PLUGIN_FRAME_POLICY: &str = "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; connect-src 'none'; frame-src 'none'; worker-src 'none'; form-action 'none'; base-uri 'none'; sandbox allow-scripts";
/// Pages of the single-page app: both are `web.html`.
pub const PAGE_ROUTES: [&str; 2] = ["/", "/pair"];
pub const PAGE_FILE: &str = "web.html";

/// Where the built renderer is, as main knows it (`staticRoot`, `previousBuilds`).
pub trait Assets: Send + Sync {
    /// The folder holding `web.html` and the assets; `None` while there is none.
    fn root(&self) -> Option<PathBuf>;
    /// Replaced builds' folders, newest first: a hashed `/assets/` file the current build lacks is served from them.
    fn previous_builds(&self) -> Vec<PathBuf>;
}

pub fn is_page(pathname: &str) -> bool {
    PAGE_ROUTES.contains(&pathname)
}

pub fn is_allowed(pathname: &str) -> bool {
    is_page(pathname)
        || pathname == PLUGIN_FRAME_ROUTE
        || STATIC_FILES.contains(&pathname)
        || STATIC_DIRS.iter().any(|dir| pathname.starts_with(dir))
}

/// `/\\|\0|%00|%2e|%2f|%5c/i`, a `//`, or a `..` segment: never a built file.
pub fn is_bad_path(pathname: &str) -> bool {
    let lower = pathname.to_ascii_lowercase();
    pathname.contains(['\\', '\0'])
        || ["%00", "%2e", "%2f", "%5c"]
            .iter()
            .any(|bad| lower.contains(bad))
        || pathname.contains("//")
        || pathname.split('/').any(|segment| segment == "..")
}

pub fn mime(extension: &str) -> &'static str {
    match extension {
        ".html" => "text/html; charset=utf-8",
        ".js" | ".mjs" => "text/javascript; charset=utf-8",
        ".css" => "text/css; charset=utf-8",
        ".json" | ".map" => "application/json; charset=utf-8",
        ".webmanifest" => "application/manifest+json; charset=utf-8",
        ".svg" => "image/svg+xml",
        ".png" => "image/png",
        ".ico" => "image/x-icon",
        ".jpg" => "image/jpeg",
        ".woff" => "font/woff",
        ".woff2" => "font/woff2",
        ".ttf" => "font/ttf",
        ".wasm" => "application/wasm",
        ".bcmap" | ".pfb" => "application/octet-stream",
        _ => "application/octet-stream",
    }
}

/// `/^(text\/|application\/(json|manifest\+json|wasm)|image\/svg\+xml)/`.
pub fn compressible(content_type: &str) -> bool {
    content_type.starts_with("text/")
        || [
            "application/json",
            "application/manifest+json",
            "application/wasm",
            "image/svg+xml",
        ]
        .iter()
        .any(|prefix| content_type.starts_with(prefix))
}

/// `/\bbr\b/` over the `Accept-Encoding` value: `br` as a whole word.
pub fn accepts_brotli(accept_encoding: &str) -> bool {
    let bytes = accept_encoding.as_bytes();
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    accept_encoding.match_indices("br").any(|(at, _)| {
        (at == 0 || !word(bytes[at - 1])) && (at + 2 >= bytes.len() || !word(bytes[at + 2]))
    })
}

pub struct File {
    pub path: PathBuf,
    pub size: u64,
    pub modified: SystemTime,
    /// From the last `.` of the resolved path, as the TypeScript read it (a dot in a folder's name counts).
    pub extension: String,
}

/// A regular file inside `root` (symlinks resolved: one pointing out is refused), or `None`.
pub fn resolve_file(root: &Path, relative: &str) -> Option<File> {
    let real_root = std::fs::canonicalize(root).ok()?;
    let real = std::fs::canonicalize(root.join(relative)).ok()?;
    let prefix = format!(
        "{}{}",
        real_root.to_string_lossy(),
        std::path::MAIN_SEPARATOR
    );
    if !real.to_string_lossy().starts_with(&prefix) {
        return None;
    }
    let info = std::fs::metadata(&real).ok()?;
    if !info.is_file() {
        return None;
    }
    let text = real.to_string_lossy();
    let extension = text
        .rfind('.')
        .map_or_else(String::new, |at| text[at..].to_owned());
    Some(File {
        size: info.len(),
        modified: info.modified().ok()?,
        extension,
        path: real,
    })
}

/// Brotli copies kept in memory, keyed by file, size and modification time.
#[derive(Default)]
pub struct CompressedCache {
    state: Mutex<(HashMap<String, Bytes>, usize)>,
}

impl CompressedCache {
    /// The file brotli-compressed: a `.br` beside it, else made here at quality 9.
    pub fn brotli_of(&self, file: &File, base: &Path, relative: &str) -> std::io::Result<Bytes> {
        let since_epoch = file
            .modified
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let key = format!("{}:{}:{since_epoch}", file.path.display(), file.size);
        if let Some(hit) = self.state.relock().0.get(&key) {
            return Ok(hit.clone());
        }
        let built = resolve_file(base, &format!("{relative}.br"))
            .filter(|built| built.modified >= file.modified);
        let packed = match built {
            Some(built) => std::fs::read(&built.path)?,
            None => {
                let input = std::fs::read(&file.path)?;
                let params = brotli::enc::BrotliEncoderParams {
                    quality: BROTLI_QUALITY,
                    lgwin: BROTLI_LGWIN,
                    size_hint: usize::try_from(file.size).unwrap_or(usize::MAX),
                    ..Default::default()
                };
                let mut out = Vec::new();
                brotli::BrotliCompress(&mut input.as_slice(), &mut out, &params)?;
                out
            }
        };
        let packed = Bytes::from(packed);
        self.keep(key, &packed);
        Ok(packed)
    }

    /// Keeps `packed` under `key` while the cache stays within its bytes. Two first requests of one file both miss and
    /// both compress it: the second finds the first's copy kept and counts nothing.
    fn keep(&self, key: String, packed: &Bytes) {
        let mut state = self.state.relock();
        let (copies, bytes) = &mut *state;
        if *bytes + packed.len() <= COMPRESSED_CACHE_MAX_BYTES
            && let Entry::Vacant(slot) = copies.entry(key)
        {
            *bytes += packed.len();
            slot.insert(packed.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowlist_and_bad_paths() {
        for ok in [
            "/",
            "/pair",
            "/sw.js",
            "/assets/a.js",
            "/icons/x.png",
            "/favicon.ico",
            "/plugin-frame.html",
        ] {
            assert!(is_allowed(ok), "{ok}");
        }
        for no in [
            "/secret.txt",
            "/assets",
            "/api/x",
            "/Sw.js",
            "/pair/",
            "/web.html",
            "/plugin-frame.htm",
        ] {
            assert!(!is_allowed(no), "{no}");
        }
        for bad in [
            "/assets/../x",
            "/assets/%2E%2e/x",
            "/assets//x",
            "/assets/a\\b",
            "/assets/a%00",
            "/assets/%2F",
            "/assets/%5C",
        ] {
            assert!(is_bad_path(bad), "{bad}");
        }
        assert!(!is_bad_path("/assets/a..b.js") && !is_bad_path("/assets/a%20b.js"));
    }

    #[test]
    fn the_frame_policy_is_the_renderers_with_a_scripts_only_sandbox() {
        let shared = include_str!("../../../../../../src/shared/plugin-ui.ts");
        let csp = PLUGIN_FRAME_POLICY
            .strip_suffix("; sandbox allow-scripts")
            .unwrap();
        assert!(
            shared.contains(&format!("export const PLUGIN_FRAME_CSP =\n\t\"{csp}\";")),
            "PLUGIN_FRAME_CSP in src/shared/plugin-ui.ts must equal the policy the server sends"
        );
    }

    #[test]
    fn brotli_is_a_whole_word() {
        for yes in ["br", "gzip, deflate, br", "br;q=0", "gzip,br,zstd", "br,"] {
            assert!(accepts_brotli(yes), "{yes}");
        }
        for no in ["gzip", "brotli", "abr", "", "identity"] {
            assert!(!accepts_brotli(no), "{no}");
        }
    }

    #[test]
    fn compressible_types() {
        assert!(
            compressible("text/html; charset=utf-8")
                && compressible("application/wasm")
                && compressible("image/svg+xml")
        );
        assert!(
            !compressible("image/png")
                && !compressible("application/octet-stream")
                && !compressible("font/woff2")
        );
        assert_eq!(mime(".map"), "application/json; charset=utf-8");
        assert_eq!(mime(".nope"), "application/octet-stream");
    }

    #[test]
    fn a_file_is_resolved_only_inside_its_root() {
        let dir = std::env::temp_dir().join(format!("web-assets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(dir.join("assets/a.js"), "x").unwrap();
        std::fs::write(dir.join("outside.js"), "y").unwrap();
        assert_eq!(
            resolve_file(&dir, "assets/a.js").map(|f| f.extension),
            Some(".js".to_owned())
        );
        assert!(
            resolve_file(&dir, "assets").is_none(),
            "a directory is not a file"
        );
        assert!(
            resolve_file(&dir.join("assets"), "../outside.js").is_none(),
            "outside the root"
        );
        assert!(
            resolve_file(&dir, "assets/../outside.js").is_some(),
            "inside this root"
        );
        assert!(resolve_file(&dir, "assets/missing.js").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A renderer folder of one test's own, removed when the test ends.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("web-assets-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("assets")).unwrap();
            Self(dir)
        }

        /// Writes `relative` and sets its modification time to `at`.
        fn put(&self, relative: &str, bytes: &[u8], at: SystemTime) {
            let path = self.0.join(relative);
            std::fs::write(&path, bytes).unwrap();
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(at)
                .unwrap();
        }

        fn file(&self, relative: &str) -> File {
            resolve_file(&self.0, relative).unwrap()
        }

        fn brotli(&self, cache: &CompressedCache, relative: &str) -> Bytes {
            cache
                .brotli_of(&self.file(relative), &self.0, relative)
                .unwrap()
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// `n` days after a fixed day of 2027.
    fn day(n: u32) -> SystemTime {
        SystemTime::UNIX_EPOCH
            + std::time::Duration::from_secs(1_800_000_000)
            + std::time::Duration::from_secs(24 * 60 * 60) * n
    }

    /// Script text brotli shrinks, different for each `seed`.
    fn script(seed: u32) -> Vec<u8> {
        (0..400)
            .map(|line| format!("export const value{line} = {};\n", line * seed))
            .collect::<String>()
            .into_bytes()
    }

    fn quality_9(input: &[u8]) -> Vec<u8> {
        let params = brotli::enc::BrotliEncoderParams {
            quality: 9,
            lgwin: 22,
            size_hint: input.len(),
            ..Default::default()
        };
        let mut out = Vec::new();
        brotli::BrotliCompress(&mut &input[..], &mut out, &params).unwrap();
        out
    }

    fn unbrotli(packed: &[u8]) -> Vec<u8> {
        use std::io::Read;
        let mut out = Vec::new();
        brotli::Decompressor::new(packed, 4096)
            .read_to_end(&mut out)
            .unwrap();
        out
    }

    #[test]
    fn brotli_of_compresses_at_quality_9_once_per_file_size_and_time() {
        let scratch = Scratch::new("quality-9");
        let source = script(1);
        scratch.put("assets/a.js", &source, day(10));
        let cache = CompressedCache::default();
        let file = scratch.file("assets/a.js");
        let packed = cache.brotli_of(&file, &scratch.0, "assets/a.js").unwrap();
        assert_eq!(packed.as_ref(), quality_9(&source).as_slice());
        assert_eq!(unbrotli(&packed), source);
        assert!(packed.len() < source.len());
        assert_eq!(cache.state.relock().1, packed.len());

        // Kept in memory: the file is not read again.
        std::fs::remove_file(&file.path).unwrap();
        let again = cache.brotli_of(&file, &scratch.0, "assets/a.js").unwrap();
        assert_eq!(again.as_ptr(), packed.as_ptr(), "the kept copy");

        // Another size or another modification time is another copy.
        let changed = script(3);
        scratch.put("assets/a.js", &changed, day(11));
        let resized = scratch.brotli(&cache, "assets/a.js");
        assert_eq!(unbrotli(&resized), changed);
        scratch.put("assets/a.js", &changed, day(12));
        let touched = scratch.brotli(&cache, "assets/a.js");
        assert_ne!(touched.as_ptr(), resized.as_ptr(), "made again");
        assert_eq!(unbrotli(&touched), changed);
        let state = cache.state.relock();
        assert_eq!(state.0.len(), 3);
        assert_eq!(state.1, packed.len() + resized.len() + touched.len());
    }

    #[test]
    fn brotli_of_sends_the_br_beside_a_file_only_when_it_is_not_older() {
        let scratch = Scratch::new("built-br");
        let source = script(2);
        let built = b"the build's copy".to_vec();
        for (name, built_at) in [("same", day(10)), ("newer", day(11)), ("older", day(9))] {
            scratch.put(&format!("assets/{name}.js"), &source, day(10));
            scratch.put(&format!("assets/{name}.js.br"), &built, built_at);
        }
        let cache = CompressedCache::default();
        assert_eq!(
            scratch.brotli(&cache, "assets/same.js").as_ref(),
            built.as_slice()
        );
        assert_eq!(
            scratch.brotli(&cache, "assets/newer.js").as_ref(),
            built.as_slice()
        );
        let older = scratch.brotli(&cache, "assets/older.js");
        assert_eq!(older.as_ref(), quality_9(&source).as_slice(), "made here");
        assert_eq!(unbrotli(&older), source);
    }

    #[test]
    fn brotli_of_keeps_no_copy_past_its_cap() {
        let scratch = Scratch::new("cap");
        let source = script(4);
        let size = quality_9(&source).len();
        scratch.put("assets/a.js", &source, day(10));
        scratch.put("assets/b.js", &source, day(10));
        let cache = CompressedCache::default();
        cache.state.relock().1 = COMPRESSED_CACHE_MAX_BYTES - size + 1;
        let over = scratch.brotli(&cache, "assets/a.js");
        assert_eq!(unbrotli(&over), source, "still answered");
        {
            let state = cache.state.relock();
            assert!(state.0.is_empty());
            assert_eq!(state.1, COMPRESSED_CACHE_MAX_BYTES - size + 1);
        }
        cache.state.relock().1 = COMPRESSED_CACHE_MAX_BYTES - size;
        scratch.brotli(&cache, "assets/b.js");
        let state = cache.state.relock();
        assert_eq!((state.0.len(), state.1), (1, COMPRESSED_CACHE_MAX_BYTES));
    }

    #[test]
    fn a_copy_two_first_requests_made_is_counted_once() {
        let cache = CompressedCache::default();
        let packed = Bytes::from_static(b"packed");
        cache.keep("file".to_owned(), &packed);
        cache.keep("file".to_owned(), &Bytes::from_static(b"packed"));
        let state = cache.state.relock();
        assert_eq!((state.0.len(), state.1), (1, packed.len()));
    }
}
