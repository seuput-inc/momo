//! A chat can outlive a worktree, an upload and the outbox that delivered it. Keep each
//! original once in the owning host's profile. The tool result ties it to a literal in
//! the immutable provider call, so replay never needs the original file or viewer cwd.

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::Path;

use momo_base::disk::{saves, tree};
use momo_base::fs::{disk, mime, picture, workspace};
use momo_base::server::Fault;
use serde_json::{Value, json};

use super::super::{AgentControl, ControlTab};
use super::{A2uiError, MAX_MESSAGES_BYTES, byte_length, js_trim};
use crate::agentctl::journal::attachments::ATTACHMENT_MAX_BYTES;

const RESULT_MARKER: &str = "\nMomo image snapshots: ";
pub(in crate::agentctl::service) const BATCH_BYTES: usize = 64 * 1024 * 1024;
type Images = BTreeMap<String, String>;
/// Pictures' bytes by their digest.
type Originals = HashMap<String, Vec<u8>>;

const IMAGE_RULE: &str = "Use a readable local PNG, JPEG, GIF or WebP image (up to 10 MiB each and 64 MiB per call). Symlinks and path traversal are not allowed.";

fn error(pointer: &str, message: &str) -> A2uiError {
    A2uiError {
        code: "VALIDATION_FAILED".into(),
        surface_id: None,
        path: format!("/messages{pointer}"),
        message: message.into(),
    }
}

fn unavailable() -> A2uiError {
    error("", "Momo could not save the local images for this chat.")
}

fn snapshot(url: &str) -> bool {
    url.strip_prefix(workspace::IMAGE_REFERENCE)
        .is_some_and(workspace::image_digest)
}

// Match mapLocalImages in the bridge. The catalog requires literal image fields:
// a form answer or dataModel update must never become a request to read a file.
pub(in crate::agentctl::service) fn image_fields<'a>(
    messages: &'a Value,
) -> Vec<(String, &'a str)> {
    let mut found = Vec::new();
    for (i, envelope) in messages.as_array().into_iter().flatten().enumerate() {
        for kind in ["createSurface", "updateComponents"] {
            let Some(nodes) = envelope[kind]["components"].as_array() else {
                continue;
            };
            for (j, node) in nodes.iter().enumerate() {
                let mut visit = |field: String, value: &'a Value| {
                    let Some(url) = value.as_str() else { return };
                    found.push((format!("/{i}/{kind}/components/{j}/{field}"), url));
                };
                match node["component"].as_str() {
                    Some("Image") => visit("url".into(), &node["url"]),
                    Some("ImageCompare") => {
                        visit("before".into(), &node["before"]);
                        visit("after".into(), &node["after"]);
                    }
                    Some("Gallery") => {
                        for (k, image) in
                            node["images"].as_array().into_iter().flatten().enumerate()
                        {
                            visit(format!("images/{k}/url"), &image["url"]);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    found
}

fn local_images(messages: &Value) -> Vec<(String, &str)> {
    image_fields(messages)
        .into_iter()
        .filter(|(_, url)| {
            let lower = js_trim(url).to_ascii_lowercase();
            !snapshot(url)
                && !["https://", "http://", "//", "data:", "blob:"]
                    .iter()
                    .any(|prefix| lower.starts_with(prefix))
        })
        .collect()
}

/// Check the literal source before replacing a local path with a snapshot.
pub(in crate::agentctl::service) fn check_room_images(messages: &Value) -> bool {
    image_fields(messages).into_iter().all(|(_, url)| {
        if super::is_http_url(url) {
            return true;
        }
        let Some(path) = super::local_asset_path(url) else {
            return false;
        };
        !snapshot(js_trim(url)) && !momo_remote::remote::attachments::sensitive(&path, false)
    })
}

fn apply(messages: &mut Value, images: &Images) {
    for (pointer, url) in images {
        if let Some(value) = messages.pointer_mut(pointer) {
            *value = Value::String(url.clone());
        }
    }
}

/// The caller has already checked that this was the matching, successful tool result.
pub(super) fn restore(messages: &mut Value, result: &Value) {
    let parsed;
    let map = if let Some(details) = result["details"]["imageSnapshots"].as_object() {
        details
    } else {
        let Some(text) = crate::agent::parsers::extract_text_content(&result["content"]) else {
            return;
        };
        let Some((_, tail)) = text.trim_end().rsplit_once(RESULT_MARKER) else {
            return;
        };
        let Ok(value) = serde_json::from_str::<Value>(tail) else {
            return;
        };
        parsed = value;
        let Some(map) = parsed.as_object() else {
            return;
        };
        map
    };
    // Only follow pointers derived from the original call. A forged result cannot
    // rewrite another field, inject a host path or replace a remote URL.
    let images = local_images(messages)
        .into_iter()
        .filter_map(|(pointer, _)| {
            let url = map.get(&pointer)?.as_str().filter(|url| snapshot(url))?;
            Some((pointer, url.to_owned()))
        })
        .collect();
    apply(messages, &images);
}

fn read_file(path: &Path, limit: usize) -> Option<Vec<u8>> {
    let file = crate::sessions::open_checked(path)?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > limit as u64 {
        return None;
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(metadata.len() + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 == metadata.len()).then_some(bytes)
}

/// Runs under the kept writer's per-digest lock, including retries after a full disk.
fn write_image(file: &Path, bytes: &[u8]) -> Result<(), Fault> {
    let invalid = || Fault::new("invalid_path", "Invalid chat image store");
    let dir = file.parent().ok_or_else(invalid)?;
    tree::make_dirs(dir, 0o700)?;
    let identity = disk::directory_identity(dir).map_err(|_| invalid())?;
    let safe_file = || match std::fs::symlink_metadata(file) {
        Ok(meta) => meta.is_file() && !disk::linked(&meta),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    };
    if !safe_file() {
        return Err(invalid());
    }
    if let Ok(real) = std::fs::canonicalize(file)
        && read_file(&real, bytes.len()).as_deref() == Some(bytes)
    {
        return Ok(());
    }
    tree::write_atomic_if(file, bytes, Some(0o600), 0o700, &|| {
        disk::directory_identity(dir).is_ok_and(|id| id == identity) && safe_file()
    })?
    .then_some(())
    .ok_or_else(invalid)
}

/// Blocking. The host supplies both roots. Validate the entire batch before publishing
/// files or changing the view, and charge reads even when two paths have identical bytes.
pub fn snapshot_images(
    cwd: &str,
    profile: &Path,
    messages: &mut Value,
) -> Result<Images, A2uiError> {
    snapshot_with(cwd, profile, messages, write_image)
}

/// Blocking. Keeps a copy of each picture a bot's question names, under the rules of a `momo_ui` picture: all of them
/// or none. Gives their references in the order of `paths`.
pub(in crate::agentctl::service) fn snapshot_files(
    cwd: &str,
    profile: &Path,
    paths: &[String],
) -> Result<Vec<String>, String> {
    let found = paths.iter().map(|path| (path.clone(), path.as_str()));
    let (images, originals) = read_images(cwd, profile, found)
        .map_err(|path| format!("Could not attach {path}. {IMAGE_RULE}"))?;
    save_images(profile, originals, write_image)
        .map_err(|_| "Momo could not save the question's images.".to_owned())?;
    Ok(paths.iter().map(|path| images[path].clone()).collect())
}

/// The reference of each picture of `found` (a name and its path) by that name. The error is the name of one that may
/// not be read or is no picture.
fn read_images<'a>(
    cwd: &str,
    profile: &Path,
    found: impl IntoIterator<Item = (String, &'a str)>,
) -> Result<(Images, Originals), String> {
    let mut paths = HashMap::new();
    let mut originals = Originals::new();
    let mut images = Images::new();
    let mut budget = BATCH_BYTES;
    for (pointer, url) in found {
        let invalid = || pointer.clone();
        // Match classifyImageSrc: only an image filename may have a cache suffix.
        let url = js_trim(url);
        let bare = url.split(['?', '#']).next().unwrap_or(url);
        let raw = if bare != url && mime::viewer(&[], bare).starts_with("image/") {
            bare
        } else {
            url
        };
        let path = super::local_asset_path(raw).ok_or_else(invalid)?;
        let reference = match paths.entry(path) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let real =
                    workspace::image_source(cwd, profile, entry.key()).map_err(|_| invalid())?;
                let bytes =
                    read_file(&real, budget.min(ATTACHMENT_MAX_BYTES)).ok_or_else(invalid)?;
                budget -= bytes.len();
                let digest = momo_base::sha256_hex(&bytes);
                let reference = format!("{}{digest}", workspace::IMAGE_REFERENCE);
                if let std::collections::hash_map::Entry::Vacant(original) = originals.entry(digest)
                {
                    if !picture::valid_snapshot(&bytes) {
                        return Err(invalid());
                    }
                    original.insert(bytes);
                }
                entry.insert(reference)
            }
        };
        images.insert(pointer, reference.clone());
    }
    Ok((images, originals))
}

fn save_images(
    profile: &Path,
    originals: Originals,
    write: fn(&Path, &[u8]) -> Result<(), Fault>,
) -> Result<(), Fault> {
    let store = profile.join(workspace::IMAGE_SNAPSHOTS);
    for (digest, bytes) in originals {
        saves::write_kept_with(&store.join(digest), &bytes, write)?;
    }
    Ok(())
}

fn snapshot_with(
    cwd: &str,
    profile: &Path,
    messages: &mut Value,
    write: fn(&Path, &[u8]) -> Result<(), Fault>,
) -> Result<Images, A2uiError> {
    let (images, originals) = read_images(cwd, profile, local_images(messages))
        .map_err(|pointer| error(&pointer, IMAGE_RULE))?;
    if !images.is_empty() {
        let mut prepared = messages.clone();
        apply(&mut prepared, &images);
        if byte_length(&prepared) > MAX_MESSAGES_BYTES
            || byte_length(&json!(images)) > MAX_MESSAGES_BYTES
        {
            return Err(error(
                "",
                "The saved image references exceed the message size limit.",
            ));
        }
        save_images(profile, originals, write).map_err(|_| unavailable())?;
        *messages = prepared;
    }
    Ok(images)
}

pub(in crate::agentctl::service) struct Prepared {
    pub messages: Value,
    images: Images,
}

impl Prepared {
    pub fn result(&self, mut text: String) -> String {
        if !self.images.is_empty() {
            text.push_str(RESULT_MARKER);
            text.push_str(&json!(self.images).to_string());
        }
        text
    }
}

impl AgentControl {
    pub(in crate::agentctl::service) async fn prepare_ui_images(
        &self,
        caller: &ControlTab,
        mut messages: Value,
    ) -> Result<Prepared, A2uiError> {
        if local_images(&messages).is_empty() {
            return Ok(Prepared {
                messages,
                images: Images::new(),
            });
        }
        let pin = caller.pin();
        let active = || {
            let state = self.host.state();
            state.tabs.iter().any(|tab| {
                pin.held_by(tab)
                    && tab.cwd == caller.cwd
                    && tab.status.is_up()
                    && !tab.viewing
                    && tab.device.is_none()
                    && tab.opened_by_session.is_none()
                    && state.parent_of(&tab.tab_id).is_none()
                    && !self.native_worker(tab)
            })
        };
        if !active() {
            return Err(unavailable());
        }
        let profile = self.bots().profile().ok_or_else(unavailable)?.to_owned();
        let cwd = caller.cwd.clone();
        let prepared = tokio::task::spawn_blocking(move || {
            let images = snapshot_images(&cwd, &profile, &mut messages)?;
            Ok::<_, A2uiError>(Prepared { messages, images })
        })
        .await
        .map_err(|_| unavailable())??;
        active().then_some(prepared).ok_or_else(unavailable)
    }
}

/// The private stock bridge endpoint has no caller-supplied tab, folder or profile.
pub(crate) async fn bridge_images(
    lane: &str,
    session: Option<&str>,
    messages: Value,
) -> Result<Images, A2uiError> {
    let session = session
        .filter(|path| !path.is_empty())
        .ok_or_else(unavailable)?;
    let (control, id) = super::super::gui_host(lane, crate::agent::BackendId::Omp, session)
        .ok_or_else(unavailable)?;
    let state = control.host.state();
    let caller = state
        .tabs
        .iter()
        .find(|tab| {
            tab.tab_id == id
                && tab.session_path.as_deref() == Some(session)
                && tab.lane_tab.as_deref() == Some(lane)
        })
        .ok_or_else(unavailable)?;
    if let Some(scoped) = control.turn_scope_of(caller)
        && crate::agent::permission_scope::tool_refusal(
            scoped.scope,
            super::A2UI_MCP_TOOL,
            &json!({"messages":messages}),
        )
        .is_some()
    {
        return Err(unavailable());
    }
    if let Some(error) = super::check_a2ui_messages(Some(&messages))
        .into_iter()
        .next()
    {
        return Err(error);
    }
    Ok(control.prepare_ui_images(caller, messages).await?.images)
}

#[cfg(test)]
mod tests {
    use super::*;
    use momo_base::fs::picture::pixel_png as png;
    use std::fs;

    fn image(url: impl Into<Value>) -> Value {
        json!([{"version":"1.0","createSurface":{"surfaceId":"snap","components":[
            {"id":"root","component":"Image","url":url.into()}
        ]}}])
    }

    #[test]
    fn originals_are_content_addressed_across_calls_and_replacements() {
        let home = tempfile::tempdir().unwrap();
        let profile = home.path().join("profile");
        let store = profile.join(workspace::IMAGE_SNAPSHOTS);
        let work = home.path().join("worktree");
        fs::create_dir(&work).unwrap();
        let cwd = work.to_str().unwrap();
        let original = png();
        fs::write(work.join("a b.png"), &original).unwrap();
        let copy = home.path().join("worker.png");
        fs::write(&copy, &original).unwrap();
        let file_url = format!(
            "file://localhost/{}",
            copy.to_str()
                .unwrap()
                .replace('\\', "/")
                .trim_start_matches('/')
        );
        let mut batch = json!([
            {"version":"1.0","createSurface":{"surfaceId":"snap","components":[
                {"id":"root","component":"Image","url":"./a%20b.png?v=1#hi"}
            ]}},
            {"version":"1.0","updateComponents":{"surfaceId":"snap","components":[
                {"id":"root","component":"ImageCompare","before":"a b.png","after":file_url},
                {"id":"g","component":"Gallery","images":[{"url":copy},{"url":"https://example.org/p.png"}]}
            ]}}
        ]);
        let input = batch.clone();
        let saved = snapshot_images(cwd, &profile, &mut batch).unwrap();
        let digest = momo_base::sha256_hex(&original);
        let reference = format!("momo-image:{digest}");
        assert_eq!(saved.len(), 4);
        for (pointer, value) in &saved {
            assert_eq!(value, &reference);
            assert_eq!(batch.pointer(pointer).unwrap(), &reference);
        }
        assert_eq!(
            batch
                .pointer("/1/updateComponents/components/1/images/1/url")
                .unwrap(),
            "https://example.org/p.png"
        );
        let stored = store.join(&digest);
        let meta = fs::metadata(&stored).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(meta.permissions().mode() & 0o777, 0o600);
            assert_eq!(
                fs::metadata(&store).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        assert_eq!(
            snapshot_images(cwd, &profile, &mut input.clone()).unwrap(),
            saved
        );
        assert_eq!(
            fs::metadata(&stored).unwrap().modified().unwrap(),
            meta.modified().unwrap()
        );
        assert_eq!(fs::read_dir(&store).unwrap().count(), 1);

        let replacement = picture::noisy(2, 2, 255);
        fs::write(work.join("a b.png"), &replacement).unwrap();
        let mut changed = image("a b.png");
        snapshot_images(cwd, &profile, &mut changed).unwrap();
        assert_ne!(
            changed[0]["createSurface"]["components"][0]["url"],
            reference
        );
        assert_eq!(fs::read_dir(&store).unwrap().count(), 2);
        fs::remove_dir_all(&work).unwrap();
        fs::remove_file(copy).unwrap();
        assert_eq!(fs::read(&stored).unwrap(), original);
        assert!(
            snapshot_images(cwd, &profile, &mut batch)
                .unwrap()
                .is_empty()
        );
        for result in [
            json!({"details":{"imageSnapshots":saved}}),
            json!({"content":[{"type":"text","text":format!("Shown.{RESULT_MARKER}{}",json!(saved))}]}),
        ] {
            let mut replay = input.clone();
            restore(&mut replay, &result);
            assert_eq!(replay, batch);
        }
    }

    #[test]
    fn a_full_disk_does_not_confirm_a_lost_image_and_the_kept_original_can_retry() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let profile = root.join("profile");
        let original = png();
        let file = profile
            .join(workspace::IMAGE_SNAPSHOTS)
            .join(momo_base::sha256_hex(&original));
        fs::write(root.join("shot.png"), &original).unwrap();
        let mut messages = image("shot.png");
        let cwd = root.to_str().unwrap();
        let result = snapshot_with(cwd, &profile, &mut messages, |_, _| {
            Err(Fault::new("io", "ENOSPC: full"))
        });
        assert!(result.is_err());
        assert_eq!(messages, image("shot.png"));
        assert!(!file.exists());
        assert_eq!(saves::waiting_content(&file).as_ref(), Some(&original));
        assert!(
            !snapshot_images(cwd, &profile, &mut messages)
                .unwrap()
                .is_empty()
        );
        assert_eq!(saves::waiting_content(&file), None);
        assert_eq!(fs::read(&file).unwrap(), original);
    }

    #[test]
    fn failed_validation_never_publishes_a_partial_batch_or_a_non_image() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let profile = root.join("profile");
        let work = root.join("worktree");
        fs::create_dir(&work).unwrap();
        fs::write(work.join("ok.png"), png()).unwrap();
        fs::write(root.join("outside.png"), png()).unwrap();
        fs::write(work.join("shell.png"), b"<script>unsafe()</script>").unwrap();
        fs::write(work.join("doc.svg"), b"<svg onload='unsafe()'/>").unwrap();
        fs::write(work.join("truncated.png"), &png()[..32]).unwrap();
        fs::write(
            work.join("trailing.png"),
            [png(), b"script".to_vec()].concat(),
        )
        .unwrap();
        fs::write(work.join("ok.txt"), png()).unwrap();
        fs::File::create(work.join("large.png"))
            .unwrap()
            .set_len(ATTACHMENT_MAX_BYTES as u64 + 1)
            .unwrap();
        for bad in [
            "../outside.png",
            "%2e%2e%2foutside.png",
            "..%20/outside.png",
            r"..\outside.png",
            "file://evil/path.png",
            r"\\evil\share\path.png",
            "%2f%2fevil/share/path.png",
            "x:foo.png",
            "ok.png:stream.png",
            "ok%00.png",
            "shell.png",
            "doc.svg",
            "truncated.png",
            "trailing.png",
            "ok.txt",
            "large.png",
            "missing.png",
            "momo-image:../../outside.png",
        ] {
            let mut messages = json!([{"version":"1.0","createSurface":{"surfaceId":"snap","components":[
                {"id":"root","component":"ImageCompare","before":"ok.png","after":bad}
            ]}}]);
            let original = messages.clone();
            let err =
                snapshot_images(work.to_str().unwrap(), &profile, &mut messages).expect_err(bad);
            assert_eq!(
                err.path, "/messages/0/createSurface/components/0/after",
                "{bad}"
            );
            assert_eq!(messages, original);
            assert!(!profile.exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn refuses_source_and_store_links_including_ancestor_directories() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let cwd = root.to_str().unwrap();
        let profile = root.join("profile");
        let store = profile.join(workspace::IMAGE_SNAPSHOTS);
        fs::create_dir(&profile).unwrap();
        let outside = root.join("outside");
        fs::create_dir(&outside).unwrap();
        let file = outside.join("pic.png");
        fs::write(&file, png()).unwrap();
        symlink(&file, root.join("link.png")).unwrap();
        symlink(&outside, root.join("alias")).unwrap();
        for path in ["link.png", "alias/pic.png"] {
            assert!(snapshot_images(cwd, &profile, &mut image(path)).is_err());
        }
        symlink(&outside, &store).unwrap();
        assert!(snapshot_images(cwd, &profile, &mut image("outside/pic.png")).is_err());
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
        fs::remove_file(&store).unwrap();
        fs::create_dir(&store).unwrap();
        symlink(&file, store.join(momo_base::sha256_hex(&png()))).unwrap();
        assert!(snapshot_images(cwd, &profile, &mut image("outside/pic.png")).is_err());
        assert_eq!(fs::read(file).unwrap(), png());
    }

    #[test]
    fn legacy_bindings_and_direct_urls_do_not_authorize_file_reads_or_result_pointers() {
        let dir = tempfile::tempdir().unwrap();
        let mut messages = json!([
            {"createSurface":{"surfaceId":"s","components":[
                {"component":"Image","url":{"@path":"/path"}},
                {"component":"Gallery","images":[{"url":"HTTPS://example.org/ok.png"},{"url":"data:image/png;base64,AAA="},{"url":"blob:valid"}]},
                {"component":"Text","text":"keep"}
            ]}},
            {"updateDataModel":{"surfaceId":"s","path":"/path","value":"missing.png"}}
        ]);
        let input = messages.clone();
        assert!(
            snapshot_images("", dir.path(), &mut messages)
                .unwrap()
                .is_empty()
        );
        let url = format!("momo-image:{}", "b".repeat(64));
        restore(
            &mut messages,
            &json!({"details":{"imageSnapshots":{
                "/0/createSurface/components/0/url":url,
                "/0/createSurface/components/1/images/0/url":url,
                "/0/createSurface/components/2/text":url,
                "/1/updateDataModel/value":url
            }}}),
        );
        assert_eq!(messages, input);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
        let mut old = image("legacy.png");
        for result in [
            json!({}),
            json!({"content":"Shown to the person."}),
            json!({"details":{"imageSnapshots":{
                "/0/createSurface/components/0/url":"/unrelated.png"
            }}}),
        ] {
            restore(&mut old, &result);
            assert_eq!(old, image("legacy.png"));
        }
    }
}
