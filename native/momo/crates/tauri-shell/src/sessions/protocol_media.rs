//! `momo-media://` served by the shell itself: the core's registry (`fs/media.rs`, `fs.media.open`) answers which
//! status and headers a player's request gets and which bytes of which file, and the shell reads those bytes in
//! credit-sized chunks into a bounded queue, so a paused player stops the disk read (backpressure) and a cancelled one
//! ends it. A file on a paired computer comes from the core part by part the same way (`fs.media.read`), under the same
//! bound. The page-identity and origin checks stay where every scheme request has them (`protocol_macos.rs`,
//! `preview/media.rs`, `handles_scheme`).

use std::io::{Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::{Body, Chunk, Request, Response};

/// The read's bound: at most `WINDOW_CHUNKS` chunks of `CHUNK_BYTES` (1 MiB) wait for the player.
const WINDOW_CHUNKS: usize = 16;
const CHUNK_BYTES: usize = 64 * 1024;

pub(super) const SCHEME: &str = "momo-media";

/// As long as a scheme request waits for Node's header.
const OPEN_TIMEOUT: Duration = Duration::from_secs(30);
/// One part from a paired computer, the core's own waits for a lost link included.
const PART_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Deserialize)]
struct Opened {
    status: u16,
    headers: Vec<(String, String)>,
    file: Option<FileRange>,
    /// The bytes of a paired computer's file, which the core reads.
    peer: Option<PeerRange>,
}

#[derive(Clone, Copy, Deserialize)]
struct PeerRange {
    start: u64,
    end: u64,
}

#[derive(Deserialize)]
struct FileRange {
    path: String,
    start: u64,
    end: u64,
}

pub(super) async fn open(request: &Request) -> Result<Response, String> {
    let range = request
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("range"))
        .map(|(_, value)| value.clone());
    let params = json!({"url": request.url, "method": request.method, "range": range});
    let pending = crate::core_ipc::call_method("fs.media.open", params).map_err(refusal)?;
    let answer = pending
        .wait_for(OPEN_TIMEOUT)
        .await
        .map_err(refusal)?
        .ok_or("media answer is empty")?;
    let opened: Opened = serde_json::from_value(answer).map_err(|error| error.to_string())?;
    let Some(range) = opened.peer else {
        return respond(opened);
    };
    let url = request.url.clone();
    Ok(relay(opened, range, move |offset, length| {
        let params = json!({"url": url, "offset": offset, "length": length});
        async move {
            let (pending, tail) =
                crate::core_ipc::call_method_bin("fs.media.read", params).map_err(refusal)?;
            pending.wait_for(PART_TIMEOUT).await.map_err(refusal)?;
            let bytes = tail.lock().expect("media part").take();
            Ok(bytes.unwrap_or_default())
        }
    }))
}

/// A paired computer's `range`, each part asked for with `read(offset, length)` once the player took most of the one
/// before: a paused player stops the reads and a gone one ends them.
fn relay<F>(
    opened: Opened,
    range: PeerRange,
    read: impl Fn(u64, u64) -> F + Send + 'static,
) -> Response
where
    F: Future<Output = Result<Vec<u8>, String>> + Send,
{
    let (chunks, receiver) = mpsc::channel(WINDOW_CHUNKS);
    let error = Arc::new(Mutex::new(None));
    let failed = error.clone();
    tauri::async_runtime::spawn(async move {
        let mut at = range.start;
        while at <= range.end {
            let bytes = tokio::select! {
                () = chunks.closed() => return,
                bytes = read(at, range.end - at + 1) => bytes,
            };
            match bytes {
                Ok(bytes) if !bytes.is_empty() => {
                    at += bytes.len() as u64;
                    for chunk in bytes.chunks(CHUNK_BYTES) {
                        if chunks.send(Chunk::local(chunk.to_vec())).await.is_err() {
                            return;
                        }
                    }
                }
                other => {
                    let why = other.err().unwrap_or_else(|| "The file ended early".into());
                    *failed.lock().expect("media error") = Some(why);
                    return;
                }
            }
        }
    });
    Response {
        status: opened.status,
        status_text: String::new(),
        headers: opened.headers,
        body: Body::local(receiver, error),
    }
}

fn refusal(error: Value) -> String {
    error["message"]
        .as_str()
        .map_or_else(|| error.to_string(), String::from)
}

fn respond(opened: Opened) -> Result<Response, String> {
    let (chunks, receiver) = mpsc::channel(WINDOW_CHUNKS);
    let error = Arc::new(Mutex::new(None));
    if let Some(file) = opened.file {
        let failed = error.clone();
        std::thread::Builder::new()
            .name("momo-media".into())
            .spawn(move || {
                if let Err(read) = stream(&file, &chunks) {
                    *failed.lock().expect("media error") = Some(read.to_string());
                }
            })
            .map_err(|error| error.to_string())?;
    }
    Ok(Response {
        status: opened.status,
        status_text: String::new(),
        headers: opened.headers,
        body: Body::local(receiver, error),
    })
}

/// `file`'s bytes `start..=end` into `chunks`, each send waiting for room; a consumer gone stops it. A file that
/// shrank since the core looked ends early, as a read stream does.
fn stream(file: &FileRange, chunks: &mpsc::Sender<Chunk>) -> std::io::Result<()> {
    let mut disk = std::fs::File::open(&file.path)?;
    disk.seek(SeekFrom::Start(file.start))?;
    let mut left = file.end.saturating_sub(file.start).saturating_add(1);
    while left > 0 {
        let mut bytes = vec![0; CHUNK_BYTES.min(usize::try_from(left).unwrap_or(usize::MAX))];
        let read = disk.read(&mut bytes)?;
        if read == 0 {
            break;
        }
        bytes.truncate(read);
        left -= read as u64;
        if chunks.blocking_send(Chunk::local(bytes)).is_err() {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened(path: &std::path::Path, start: u64, end: u64) -> Opened {
        Opened {
            status: 206,
            headers: vec![("Content-Type".into(), "video/webm".into())],
            file: Some(FileRange {
                path: path.to_string_lossy().into(),
                start,
                end,
            }),
            peer: None,
        }
    }

    async fn collect(response: &mut Response) -> Result<Vec<u8>, String> {
        let mut all = Vec::new();
        while let Some(chunk) = response.body.next().await {
            all.extend_from_slice(chunk?.as_slice());
        }
        Ok(all)
    }

    #[tokio::test]
    async fn streams_the_range_the_core_named_in_bounded_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.webm");
        let bytes: Vec<u8> = (0..CHUNK_BYTES * 3 + 10).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        let mut response = respond(opened(&path, 5, (CHUNK_BYTES * 2 + 7) as u64)).unwrap();
        assert_eq!(response.status, 206);
        assert_eq!(response.headers[0].1, "video/webm");
        let first = response.body.next().await.unwrap().unwrap();
        assert_eq!(first.len(), CHUNK_BYTES);
        drop(first);
        let rest = collect(&mut response).await.unwrap();
        assert_eq!(rest, bytes[5 + CHUNK_BYTES..=CHUNK_BYTES * 2 + 7]);
    }

    #[tokio::test]
    async fn a_paused_player_holds_the_read_and_a_gone_one_ends_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("long.webm");
        let chunks = WINDOW_CHUNKS * 4;
        std::fs::write(&path, vec![1u8; CHUNK_BYTES * chunks]).unwrap();
        let (sender, mut receiver) = mpsc::channel(WINDOW_CHUNKS);
        let file = FileRange {
            path: path.to_string_lossy().into(),
            start: 0,
            end: (CHUNK_BYTES * chunks - 1) as u64,
        };
        let reader = std::thread::spawn(move || stream(&file, &sender));
        // Nothing consumed: the reader stops at the queue's bound instead of reading the whole file.
        while receiver.len() < WINDOW_CHUNKS {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(receiver.len(), WINDOW_CHUNKS);
        assert!(!reader.is_finished());
        receiver.recv().await.unwrap();
        drop(receiver);
        reader.join().unwrap().unwrap();
    }

    #[tokio::test]
    async fn a_missing_file_or_a_head_answer_ends_the_body() {
        let dir = tempfile::tempdir().unwrap();
        let mut gone = respond(opened(&dir.path().join("gone.webm"), 0, 9)).unwrap();
        assert!(collect(&mut gone).await.is_err());
        assert!(gone.body.next().await.is_none());
        let mut head = respond(Opened {
            status: 200,
            headers: Vec::new(),
            file: None,
            peer: None,
        })
        .unwrap();
        assert!(head.body.next().await.is_none());
    }

    fn paired(end: u64) -> (Opened, PeerRange) {
        let range = PeerRange { start: 10, end };
        let opened = Opened {
            status: 206,
            headers: Vec::new(),
            file: None,
            peer: Some(range),
        };
        (opened, range)
    }

    #[tokio::test]
    async fn a_paired_computers_file_is_read_part_by_part_and_a_failed_part_ends_it() {
        const PART: u64 = 100_000;
        let file: Arc<Vec<u8>> = Arc::new((0..250_000u32).map(|i| (i % 251) as u8).collect());
        let end = file.len() as u64 - 1;
        let source = file.clone();
        let part = move |offset: u64, length: u64| {
            let to = (offset + length).min((offset / PART + 1) * PART) as usize;
            let bytes = source[offset as usize..to].to_vec();
            async move { Ok(bytes) }
        };
        let (opened, range) = paired(end);
        let mut response = relay(opened, range, part);
        assert_eq!(collect(&mut response).await.unwrap(), file[10..]);

        let (opened, range) = paired(end);
        let mut response = relay(opened, range, |offset, _| async move {
            if offset == 10 {
                Ok(vec![1; 90])
            } else {
                Err("The host went away".to_owned())
            }
        });
        assert_eq!(
            collect(&mut response).await.unwrap_err(),
            "The host went away"
        );
    }

    #[tokio::test]
    async fn a_paused_player_stops_the_reads_from_a_paired_computer() {
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = asked.clone();
        let (opened, range) = paired(u64::MAX - 1);
        let response = relay(opened, range, move |_, _| {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async { Ok(vec![0; CHUNK_BYTES * WINDOW_CHUNKS]) }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        // One part waits in the queue and the next for room in it.
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 2);
        drop(response);
    }
}
