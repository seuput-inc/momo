use crate::relock::Relock;
use std::collections::HashSet;
use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

pub(crate) mod index;
use serde::Serialize;
use serde_json::value::RawValue;
use tokio::task::spawn_blocking;

use super::snippet::{Query, excerpt, lowercase};

#[derive(Serialize)]
pub(super) struct Hit {
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    snippet: Option<Box<RawValue>>,
}

// Keep JSON lines intact for the original JavaScript-compatible snippet
// parser. The working set is one block or the longest record, not the file.
fn blocks(
    file: File,
    size: u64,
    cancelled: &AtomicBool,
) -> impl Iterator<Item = io::Result<String>> + '_ {
    let mut reader = BufReader::new(file.take(size));
    std::iter::from_fn(move || {
        let mut bytes = Vec::new();
        while bytes.len() < 256 * 1024 {
            if cancelled.load(Ordering::Acquire) {
                return Some(Err(io::ErrorKind::Interrupted.into()));
            }
            match reader.read_until(b'\n', &mut bytes) {
                Ok(0) if reader.get_ref().limit() != 0 => {
                    return Some(Err(io::ErrorKind::UnexpectedEof.into()));
                }
                Ok(0) => break,
                Ok(_) => (),
                Err(e) => return Some(Err(e)),
            }
        }
        (!bytes.is_empty()).then(|| {
            Ok(String::from_utf8(bytes)
                .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned()))
        })
    })
}

fn verify(
    root: &Path,
    path: String,
    tokens: &[super::snippet::Token],
    cancelled: &AtomicBool,
) -> Option<Hit> {
    let (file, meta) = open_journal(root, Path::new(&path))?;
    let mut found = vec![false; tokens.len()];
    let mut snippet = None;
    for block in blocks(file, meta.len(), cancelled) {
        let raw = block.ok()?;
        let lower = lowercase(&raw);
        for (seen, term) in found.iter_mut().zip(tokens) {
            *seen |= term.contains(&lower);
        }
        if snippet.is_none() && found[0] {
            snippet = excerpt(
                &raw,
                &lower,
                raw.encode_utf16().count() == lower.encode_utf16().count(),
                &tokens[0],
            );
        }
        if snippet.is_some() && found.iter().all(|s| *s) {
            break;
        }
    }
    found.iter().all(|s| *s).then_some(Hit { path, snippet })
}

#[derive(Default)]
pub(super) struct ContentCache {
    memory: Mutex<Option<index::Index>>,
    dirty: Mutex<Dirty>,
    profile: Mutex<Option<PathBuf>>,
}

#[derive(Default)]
struct Dirty {
    paths: HashSet<PathBuf>,
    all: bool,
}

struct Cancel(Arc<AtomicBool>);

impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

fn stock_key(path: &str) -> String {
    format!("s:{}", crate::sha256_hex(path.as_bytes()))
}

impl ContentCache {
    pub(super) fn bind(&self, profile: Option<PathBuf>) {
        *self.profile.relock() = profile;
    }

    pub(super) fn invalidate(&self, path: &Path) {
        self.dirty.relock().paths.insert(path.to_owned());
    }

    pub(super) fn clear(&self) {
        *self.dirty.relock() = Dirty {
            all: true,
            ..Default::default()
        };
    }

    pub(super) async fn search(
        self: &Arc<Self>,
        root: &Path,
        candidates: Vec<String>,
        query: &Query,
    ) -> Vec<Hit> {
        let tokens = query.tokens();
        if candidates.is_empty() || tokens.is_empty() || !root.is_absolute() {
            return Vec::new();
        }
        let Ok(root) = tokio::fs::canonicalize(root).await else {
            return Vec::new();
        };
        let expression = match query {
            Query::Text(s) => index::expression(lowercase(s).split(crate::fs::order::is_js_space)),
            Query::Units(_) => None,
        };
        let profile = self.profile.relock().clone();
        let cache = Arc::clone(self);
        let guard = Cancel(Arc::default());
        let cancelled = Arc::clone(&guard.0);
        spawn_blocking(move || {
            let allowed =
                |path: &str| !cancelled.load(Ordering::Acquire) && !super::deleted::has(path, None);
            let matches = expression.and_then(|expression| {
                let mut memory = cache.memory.relock();
                let mut disk;
                let db = if let Some(profile) = profile {
                    disk = index::Index::open(&profile)?;
                    &mut disk
                } else {
                    if memory.is_none() {
                        *memory = index::Index::memory();
                    }
                    memory.as_mut()?
                };
                // Watch events that arrive after this snapshot stay queued.
                let dirty = std::mem::take(&mut *cache.dirty.relock());
                let result = db.refresh(&expression, |writer| {
                    writer.invalidate(&dirty)?;
                    for path in &candidates {
                        if cancelled.load(Ordering::Acquire) {
                            break;
                        }
                        if !allowed(path) {
                            continue;
                        }
                        let Some((file, meta)) = open_journal(&root, Path::new(path)) else {
                            continue;
                        };
                        let key = stock_key(path);
                        writer.parts(&key, &meta, || {
                            blocks(file, meta.len(), &cancelled)
                                .map(|part| part.map(|text| lowercase(&text)))
                        })?;
                    }
                    Ok(())
                });
                if result.is_err() || cancelled.load(Ordering::Acquire) {
                    cache.clear();
                }
                result.ok()
            });
            let mut hits = Vec::new();
            for path in candidates {
                if cancelled.load(Ordering::Acquire) {
                    break;
                }
                if !allowed(&path)
                    || matches
                        .as_ref()
                        .is_some_and(|keys| !keys.contains(&stock_key(&path)))
                {
                    continue;
                }
                if let Some(hit) = verify(&root, path, &tokens, &cancelled) {
                    hits.push(hit);
                }
            }
            hits
        })
        .await
        .unwrap_or_default()
    }
}

/// A regular journal whose resolved path and opened handle both stay under the canonical root.
pub(super) fn open_journal(root: &Path, path: &Path) -> Option<(File, Metadata)> {
    if !path.is_absolute() || !is_jsonl(path) {
        return None;
    }
    let real = path.canonicalize().ok()?;
    if real == root || !real.starts_with(root) || !is_jsonl(&real) {
        return None;
    }
    let file = open_checked(&real)?;
    let metadata = file.metadata().ok()?;
    metadata.is_file().then_some((file, metadata))
}

fn is_jsonl(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        let name = name.as_encoded_bytes();
        name.ends_with(b".jsonl") && !(cfg!(windows) && name.contains(&b':'))
    })
}

/// Open the resolved path, not the candidate alias. A link swapped into an ancestor must not redirect this read.
pub fn open_checked(real: &Path) -> Option<File> {
    try_open_checked(real).ok()
}

pub(super) fn try_open_checked(real: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        #[cfg(target_os = "macos")]
        let nofollow = libc::O_NOFOLLOW_ANY;
        #[cfg(not(target_os = "macos"))]
        let nofollow = libc::O_NOFOLLOW;
        options.custom_flags(nofollow | libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    let file = options.open(real)?;
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let opened = std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
        if opened != real {
            return Err(io::Error::other("Journal path changed during open"));
        }
    }
    #[cfg(windows)]
    if crate::sys::final_file_path(&file)? != real {
        return Err(io::Error::other("Journal path changed during open"));
    }
    Ok(file)
}

pub(crate) fn resolution(text: &str) -> bool {
    let lower = text.to_lowercase();
    [
        "fixed",
        "resolved",
        "root cause",
        "regression test",
        "tests pass",
        "workaround",
        "수정했",
        "수정 완료",
        "해결했",
        "해결 방법",
        "원인을",
        "시험 통과",
        "테스트 통과",
        "修正済",
        "解決した",
        "已修复",
        "已解决",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

#[cfg(test)]
#[path = "search_tests.rs"]
mod tests;
