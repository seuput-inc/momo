//! A paired host's video, recording or picture played here as a local one is: the page gets an `momo-media://` address
//! (a paired page an authenticated blob), and each range its player asks for is read from the host in parts of
//! [`PART`] over the tab's own link. Nothing is copied whole: a seek reads only the parts it lands on, the next
//! [`AHEAD`] are asked for while the player takes this one, and the last [`KEPT`] stay in memory for every player
//! together, so a loop or a short seek back asks the host nothing.
//!
//! Every part goes through [`Transfer`], a kept one too, so it is refused once the window no longer shows the tab, and
//! one whose file is no longer the size or the age it was registered with ends the stream instead of mixing two files. A link that drops for a
//! moment is waited for ([`WAITS`]).
use super::{Host, Transfer, failed, missing, read_bytes};
use crate::fs::media::{self, OpenParams, PeerFile, PeerRange};
use crate::ipc::IpcContext;
use crate::server::{Fault, Registry, Reply};
use crate::web::blobs::{MediaAnswer, MediaOpener};
use crate::web::deps::BoxFuture;
use hyper::body::Bytes;
use momo_base::relock::Relock;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::ops::RangeInclusive;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;
use tokio::sync::{OnceCell, mpsc};

const PART: u64 = 1024 * 1024;
const AHEAD: u64 = 2;
const KEPT: usize = 48;
/// Waits before a part is asked for again while the host cannot be reached.
const WAITS: [Duration; 3] = [
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(3),
];
const METHOD: &str = "host.fs.readRange";

type Slot = Arc<OnceCell<Bytes>>;

/// The parts read last, newest at the back, by the stream's address and the part's index.
#[derive(Default)]
struct Parts(Mutex<VecDeque<(Arc<str>, u64, Slot)>>);

static PARTS: LazyLock<Parts> = LazyLock::new(Parts::default);

impl Parts {
    /// The part's slot, now the newest; whether it was there.
    fn slot(&self, url: &Arc<str>, index: u64) -> (Slot, bool) {
        let mut parts = self.0.relock();
        let found = parts
            .iter()
            .position(|(have, at, _)| *at == index && have == url);
        let entry = found.and_then(|at| parts.remove(at));
        let known = entry.is_some();
        let entry = entry.unwrap_or_else(|| (Arc::clone(url), index, Slot::default()));
        let slot = Arc::clone(&entry.2);
        parts.push_back(entry);
        if parts.len() > KEPT {
            parts.pop_front();
        }
        (slot, known)
    }

    /// Forgets the parts of streams that ended.
    fn purge(&self, live: impl Fn(&str) -> bool) {
        self.0.relock().retain(|(url, _, _)| live(url));
    }
}

/// Drops what is kept of streams their page released or whose window closed.
pub fn released() {
    PARTS.purge(|url| media::peer_file(url).is_some());
}

fn length_of(size: u64, index: u64) -> u64 {
    PART.min(size.saturating_sub(index * PART))
}

/// One whole part from the host.
async fn fetch(host: &impl Host, file: &PeerFile, index: u64) -> Result<Bytes, Fault> {
    let want = length_of(file.size, index);
    let request = json!({"path": file.path, "offset": index * PART, "length": want});
    let mut waits = WAITS.iter();
    loop {
        match read_bytes(host, METHOD, request.clone()).await {
            Ok((meta, bytes)) => {
                if meta["ok"] != true {
                    return Err(Fault::new(
                        "file_not_found",
                        meta["error"]
                            .as_str()
                            .unwrap_or("The file could not be read")
                            .to_owned(),
                    ));
                }
                let modified = meta["mtimeMs"].as_f64().map(f64::to_bits);
                if meta["size"] != file.size
                    || (file.modified.is_some() && modified != file.modified)
                    || bytes.len() as u64 != want
                {
                    return Err(Fault::new("changed", "The file changed while it played"));
                }
                return Ok(bytes.into());
            }
            Err(error) => {
                let away = matches!(
                    error["code"].as_str(),
                    Some("remote_offline" | "remote_timeout")
                );
                match waits.next().filter(|_| away) {
                    Some(wait) => tokio::time::sleep(*wait).await,
                    None => {
                        return Err(Fault::new(
                            "remote_offline",
                            error["error"]
                                .as_str()
                                .unwrap_or("The host did not answer")
                                .to_owned(),
                        ));
                    }
                }
            }
        }
    }
}

fn transfer(file: &PeerFile) -> Transfer<'_> {
    Transfer {
        device: &file.device,
        tab: &file.tab,
        window: Some(file.window),
    }
}

/// A part, kept or from the host. A kept one asked nobody, so whether the window still shows the tab is asked here.
async fn part(
    host: &impl Host,
    url: &Arc<str>,
    file: &PeerFile,
    index: u64,
) -> Result<Bytes, Fault> {
    let (slot, _) = PARTS.slot(url, index);
    let bytes = slot
        .get_or_try_init(|| fetch(host, file, index))
        .await?
        .clone();
    host.shown().await?;
    Ok(bytes)
}

/// The bytes from `offset` to the end of its part, at most `length`; the parts after it are asked for meanwhile.
async fn read(url: &str, offset: u64, length: u64) -> Result<Bytes, Fault> {
    let file = streamed(url)?;
    let bytes = cut(&transfer(&file), url, &file, offset, length).await?;
    let url: Arc<str> = url.into();
    let index = offset / PART;
    for next in (index + 1..=index + AHEAD).filter(|next| next * PART < file.size) {
        let (slot, known) = PARTS.slot(&url, next);
        if !known && slot.get().is_none() {
            let (url, file) = (Arc::clone(&url), Arc::clone(&file));
            tokio::spawn(async move { part(&transfer(&file), &url, &file, next).await });
        }
    }
    Ok(bytes)
}

fn streamed(url: &str) -> Result<Arc<PeerFile>, Fault> {
    media::peer_file(url).ok_or_else(ended)
}

fn ended() -> Fault {
    Fault::new("file_not_found", "The stream has ended")
}

async fn cut(
    host: &impl Host,
    url: &str,
    file: &PeerFile,
    offset: u64,
    length: u64,
) -> Result<Bytes, Fault> {
    if offset >= file.size {
        return Err(ended());
    }
    let index = offset / PART;
    let bytes = part(host, &url.into(), file, index).await?;
    let from = (offset - index * PART) as usize;
    let to = bytes.len().min(from.saturating_add(length as usize));
    Ok(bytes.slice(from.min(to)..to))
}

/// `fs.media.read`: the shell pulls a player's range part by part.
pub fn register(registry: &mut Registry) {
    #[derive(serde::Deserialize)]
    struct Params {
        url: String,
        offset: u64,
        length: u64,
    }
    registry.add("fs.media.read", |call| {
        Box::pin(async move {
            let Params {
                url,
                offset,
                length,
            } = call.params()?;
            let bytes = read(&url, offset, length).await?;
            Ok(Reply::json(&json!({}))?.with_bin(bytes.to_vec()))
        })
    });
}

/// `fs:media-stream` for a paired host's tab.
pub async fn open(ctx: &IpcContext, device: &str, tab: &str, path: &Value) -> Result<Value, Fault> {
    let (Some(window), Some(path)) = (ctx.caller.window, path.as_str()) else {
        return Ok(missing());
    };
    let transfer = Transfer {
        device,
        tab,
        window: Some(window),
    };
    let first = read_bytes(
        &transfer,
        METHOD,
        json!({"path": path, "offset": 0, "length": PART}),
    )
    .await;
    let (meta, bytes) = match first {
        Ok(first) => first,
        // A host from before ranged reads: the page reads a small file whole.
        Err(error) if error["code"] == "unsupported" => return Ok(on_another_device()),
        Err(error) => return Ok(failed(error)),
    };
    if meta["ok"] != true {
        return Ok(failed(meta));
    }
    let (mime, size) = (
        meta["mime"].as_str().unwrap_or_default().to_owned(),
        meta["size"].as_u64().unwrap_or(0),
    );
    if !crate::fs::read::streamed(&mime) {
        return Ok(json!({
            "ok": false, "code": "unsupported",
            "error": format!("Not audio, video or a picture ({mime})"),
        }));
    }
    let file = PeerFile {
        device: device.to_owned(),
        tab: tab.to_owned(),
        window,
        path: path.to_owned(),
        size,
        modified: meta["mtimeMs"].as_f64().map(f64::to_bits),
    };
    let kind = mime.clone();
    let answer = crate::pool::register_media(window, move || {
        let url = media::register_peer(file, kind.clone(), window)?;
        Ok(json!({"ok": true, "url": url, "mime": kind, "size": size}))
    })
    .await?;
    if let Some(url) = answer["url"].as_str()
        && bytes.len() as u64 == length_of(size, 0)
    {
        let (slot, _) = PARTS.slot(&url.into(), 0);
        let _ = slot.set(bytes.into());
    }
    Ok(answer)
}

pub fn on_another_device() -> Value {
    json!({"ok":false,"error":"This file is on a paired device","code":"remote_path_native"})
}

/// A range's bytes one after another, until the first that is refused.
fn parts<R>(
    range: RangeInclusive<u64>,
    read: impl Fn(u64, u64) -> R + Send + 'static,
) -> mpsc::Receiver<Bytes>
where
    R: Future<Output = Result<Bytes, Fault>> + Send,
{
    // One part waits for the page; the parts after it are read ahead anyway.
    let (sender, body) = mpsc::channel(1);
    tokio::spawn(async move {
        let (mut at, end) = range.into_inner();
        while at <= end {
            let Ok(bytes) = read(at, end - at + 1).await else {
                break;
            };
            at += bytes.len() as u64;
            if bytes.is_empty() || sender.send(bytes).await.is_err() {
                break;
            }
        }
    });
    body
}

/// Serves a paired page's blob of a file on another paired computer.
pub struct PeerMedia;

impl MediaOpener for PeerMedia {
    fn open<'a>(
        &'a self,
        _: &'a str,
        url: &'a str,
        range: Option<&'a str>,
    ) -> BoxFuture<'a, Option<MediaAnswer>> {
        Box::pin(async move {
            let opened = media::open(&OpenParams {
                url: url.to_owned(),
                method: "GET".into(),
                range: range.map(str::to_owned),
            });
            let body = match opened.peer {
                Some(PeerRange { start, end }) => {
                    let url: Arc<str> = url.into();
                    parts(start..=end, move |at, length| {
                        let url = Arc::clone(&url);
                        async move { read(&url, at, length).await }
                    })
                }
                None => mpsc::channel(1).1,
            };
            Some(MediaAnswer {
                status: opened.status,
                headers: opened
                    .headers
                    .into_iter()
                    .map(|(name, value)| (name.to_ascii_lowercase(), value))
                    .collect(),
                body,
            })
        })
    }

    fn dropped(&self, url: &str) {
        if let Some(file) = media::peer_file(url) {
            media::release(Some(&url.into()), file.window);
            released();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::fs::peer::tests::{HostFn, slice};
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn file(size: u64) -> PeerFile {
        PeerFile {
            device: "host".into(),
            tab: "tab".into(),
            window: 9,
            path: "/clip.mp4".into(),
            size,
            modified: None,
        }
    }

    /// A host that is never asked, its tab shown or not.
    struct Kept<'a>(&'a AtomicBool);

    impl Host for Kept<'_> {
        async fn shown(&self) -> Result<(), Fault> {
            let shown = self.0.load(Ordering::SeqCst);
            shown
                .then_some(())
                .ok_or_else(|| Fault::new("unknown_tab", "Tab not found"))
        }

        async fn request(&self, _: &str, _: Value, _: u64) -> Result<Value, Value> {
            unreachable!("a kept part asks the host nothing")
        }

        fn knows(&self, _: &str) -> bool {
            false
        }
    }

    #[tokio::test]
    async fn a_file_replaced_by_one_of_its_size_ends_the_stream() {
        let modified = std::cell::Cell::new(1_700_000_000_000.25_f64);
        let host = HostFn(|_, _: Value, _| {
            let mut reply = slice(&[7; 5], 5);
            reply["mtimeMs"] = modified.get().into();
            std::future::ready(Ok(reply))
        });
        let known = PeerFile {
            modified: Some(modified.get().to_bits()),
            ..file(5)
        };
        assert_eq!(fetch(&host, &known, 0).await.unwrap(), vec![7; 5]);
        modified.set(1_700_000_000_001.25);
        assert_eq!(fetch(&host, &known, 0).await.unwrap_err().code, "changed");
    }

    #[tokio::test(start_paused = true)]
    async fn a_part_waits_for_a_link_that_comes_back_and_stops_at_a_changed_file() {
        let asked = AtomicUsize::new(0);
        let size = PART + 5;
        let host = HostFn(|method: String, p: Value, _: u64| {
            assert_eq!(method, METHOD);
            let reply = match (p["path"].as_str(), asked.fetch_add(1, Ordering::SeqCst)) {
                (Some("/clip.mp4"), 0) => Err(json!({"code":"remote_offline","error":"away"})),
                (Some("/clip.mp4"), _) => {
                    assert_eq!((&p["offset"], &p["length"]), (&json!(PART), &json!(5)));
                    Ok(slice(&[7; 5], size))
                }
                (Some("/grown.mp4"), _) => Ok(slice(&[7; 5], size + 1)),
                _ => Err(json!({"code":"file_not_found","error":"gone"})),
            };
            std::future::ready(reply)
        });
        assert_eq!(fetch(&host, &file(size), 1).await.unwrap(), vec![7; 5]);
        assert_eq!(asked.load(Ordering::SeqCst), 2);
        for (path, modified, code) in [
            ("/grown.mp4", None, "changed"),
            ("/clip.mp4", Some(1), "changed"),
            ("/none.mp4", None, "remote_offline"),
        ] {
            let other = PeerFile {
                path: path.into(),
                modified,
                ..file(size)
            };
            assert_eq!(fetch(&host, &other, 1).await.unwrap_err().code, code);
        }
        assert_eq!(
            asked.load(Ordering::SeqCst),
            5,
            "a refusal is not asked twice"
        );
    }

    #[test]
    fn the_parts_kept_are_bounded_and_go_with_their_stream() {
        let parts = Parts::default();
        let (first, second): (Arc<str>, Arc<str>) = ("a".into(), "b".into());
        for index in 0..KEPT as u64 {
            assert!(!parts.slot(&first, index).1);
        }
        // Played again: the newest.
        assert!(parts.slot(&first, 0).1);
        assert!(!parts.slot(&second, 0).1);
        assert_eq!(parts.0.relock().len(), KEPT);
        assert!(parts.slot(&first, 0).1);
        assert!(!parts.slot(&first, 1).1, "the oldest went");
        parts.purge(|url| url == "b");
        assert_eq!(parts.0.relock().len(), 1);
    }

    #[tokio::test]
    async fn a_paired_page_reads_a_range_of_a_file_on_another_computer() {
        let size = PART + 100;
        let url = media::register_peer(file(size), "video/mp4".into(), 9).unwrap();
        let shared: Arc<str> = url.as_str().into();
        for index in 0..2 {
            let bytes = vec![index as u8 + 1; length_of(size, index) as usize];
            PARTS.slot(&shared, index).0.set(bytes.into()).unwrap();
        }
        let range = format!("bytes={}-", PART - 10);
        let answer = PeerMedia.open("t", &url, Some(&range)).await.unwrap();
        assert_eq!(answer.status, 206);
        assert!(answer.headers.contains(&(
            "content-range".into(),
            format!("bytes {}-{}/{size}", PART - 10, size - 1)
        )));
        let shows = Arc::new(AtomicBool::new(true));
        let page = |range| {
            let (url, shows) = (Arc::clone(&shared), Arc::clone(&shows));
            parts(range, move |at, length| {
                let (url, shows) = (Arc::clone(&url), Arc::clone(&shows));
                async move {
                    let file = streamed(&url)?;
                    cut(&Kept(&shows), &url, &file, at, length).await
                }
            })
        };
        let mut body = page(PART - 10..=size - 1);
        let mut all = Vec::new();
        while let Some(chunk) = body.recv().await {
            all.extend_from_slice(&chunk);
        }
        assert_eq!(all, [vec![1; 10], vec![2; 100]].concat());
        // The tab moved to another window: the old address gives nothing, not even what is kept here.
        shows.store(false, Ordering::SeqCst);
        assert!(page(0..=size - 1).recv().await.is_none());
        let refused = read(&url, 0, 1).await.unwrap_err();
        assert_eq!(refused.code, "unknown_tab", "no window shows this tab");
        PeerMedia.dropped(&url);
        assert!(media::peer_file(&url).is_none());
        assert_eq!(PeerMedia.open("t", &url, None).await.unwrap().status, 404);
        assert_eq!(read(&url, 0, 1).await.unwrap_err().code, "file_not_found");
    }
}
