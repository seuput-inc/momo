//! An attachment sent in ordered parts, by a paired computer to a tab it runs here or by this computer's own page. Each
//! part goes to the file as it arrives (`uploads::Draft`), so a video of any length costs one part of memory. The sender
//! waits for a part's answer before it sends the next; one that stops for [`IDLE`] loses what arrived.
use momo_base::relock::Relock;
use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::clock;
use crate::server::{Answer, Call, Fault, Reply, at_once};
use crate::web::deps::UploadFailure;
use crate::web::uploads::{self, Draft};

/// Files on their way at once from one device.
const PER_DEVICE: usize = 8;
const IDLE: Duration = Duration::from_secs(120);

type Key = (u64, String, String); // host service, authenticated device, sender's upload id

struct Waiting {
    /// None before the first byte and while a part is being written.
    draft: Option<Draft>,
    /// The part expected next; none while one is being written.
    next: Option<u64>,
    timer: Option<clock::Timer>,
    token: u64,
}

static WAITING: LazyLock<Mutex<HashMap<Key, Waiting>>> = LazyLock::new(Mutex::default);

fn waiting() -> MutexGuard<'static, HashMap<Key, Waiting>> {
    WAITING.relock()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Part {
    /// The host service the paired computer talks to, or the window here.
    pub owner: u64,
    pub device_id: String,
    /// The sender's name for this file.
    pub upload: String,
    pub index: u64,
    pub last: bool,
    #[serde(default)]
    pub name: String,
    pub user_data: Option<std::path::PathBuf>,
}

fn refused(failure: UploadFailure) -> Fault {
    match uploads::error_code(failure.status) {
        Some(code) => Fault::new(code, failure.message),
        None => Fault::new("upload_refused", failure.message),
    }
}

/// The entry of a part being written: gone when the write fails or its request is dropped.
struct Writing {
    key: Key,
    token: u64,
    kept: bool,
}

impl Writing {
    fn keep(mut self) {
        self.kept = true;
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        if !self.kept {
            let mut held = waiting();
            if held.get(&self.key).is_some_and(|e| e.token == self.token) {
                held.remove(&self.key);
            }
        }
    }
}

pub(super) fn receive(mut call: Call) -> Answer {
    let part: Part = match call.params() {
        Ok(part) => part,
        Err(e) => return at_once(Err(e)),
    };
    let bytes = call.bin.take().unwrap_or_default();
    let answer = accept(part, bytes);
    Box::pin(async move { Reply::json(&answer.await?) })
}

type Accepted = Pin<Box<dyn Future<Output = Result<Value, Fault>> + Send>>;

/// One part: `{received}` with the bytes so far, or `{path, name, size}` after the last. The part is claimed before
/// this returns, in the order parts came; no disk work holds the caller.
pub fn accept(part: Part, bytes: Vec<u8>) -> Accepted {
    let key = (part.owner, part.device_id, part.upload);
    let token = super::next_id();
    let draft = {
        let mut held = waiting();
        let others = || {
            held.keys()
                .filter(|k| k.0 == key.0 && k.1 == key.1 && **k != key)
                .count()
        };
        if part.index == 0 && !part.last && others() >= PER_DEVICE {
            return refuse(Fault::new(
                "upload_refused",
                "Too many files are on their way from this device; try again later",
            ));
        }
        let previous = held.remove(&key);
        let expected = previous.as_ref().map_or(Some(0), |entry| entry.next);
        if expected != Some(part.index) {
            return refuse(Fault::new(
                "invalid_path",
                "A part of this file arrived out of order; attach it again",
            ));
        }
        held.insert(
            key.clone(),
            Waiting {
                draft: None,
                next: None,
                timer: None,
                token,
            },
        );
        previous.and_then(|entry| {
            if let Some(timer) = entry.timer {
                timer.cancel();
            }
            entry.draft
        })
    };
    let writing = Writing {
        key,
        token,
        kept: false,
    };
    Box::pin(async move {
        let Some(user_data) = part.user_data else {
            return Err(Fault::new(
                "unsupported",
                "This computer does not take attached files",
            ));
        };
        let mut draft = match draft {
            Some(draft) => draft,
            None => uploads::open(&user_data)
                .begin(
                    momo_base::clock::now_ms() as i64,
                    uploads::Limits::default(),
                    &writing.key.1,
                    &part.name,
                    0,
                )
                .await
                .map_err(refused)?,
        };
        if !bytes.is_empty() {
            draft.write(bytes).await.map_err(refused)?;
        }
        if part.last {
            let upload = draft.finish().await.map_err(refused)?;
            return Ok(json!({ "path": upload.path, "name": upload.name, "size": upload.size }));
        }
        let size = draft.size();
        let expiring = writing.key.clone();
        let timer = clock::after(IDLE, move || {
            let mut held = waiting();
            let gone = held
                .get(&expiring)
                .is_some_and(|e| e.token == token)
                .then(|| held.remove(&expiring));
            // Its file is removed without the lock.
            drop(held);
            drop(gone);
        });
        waiting().insert(
            writing.key.clone(),
            Waiting {
                draft: Some(draft),
                next: Some(part.index + 1),
                timer: Some(timer),
                token,
            },
        );
        writing.keep();
        Ok(json!({ "received": size }))
    })
}

fn refuse(fault: Fault) -> Accepted {
    Box::pin(std::future::ready(Err(fault)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::next_id;
    use crate::server::{Events, Scope};

    // WAITING counts files by owner and device across all profiles in the process.
    fn pending(owner: u64) -> usize {
        waiting().keys().filter(|key| key.0 == owner).count()
    }

    async fn send(
        owner: u64,
        profile: &std::path::Path,
        upload: &str,
        index: u64,
        last: bool,
        bytes: &[u8],
    ) -> Result<serde_json::Value, Fault> {
        let params = json!({
            "owner": owner, "deviceId": format!("mac-{owner}"), "userData": profile,
            "upload": upload, "index": index, "last": last, "name": "clip.mov",
        });
        let reply = receive(Call {
            params: serde_json::value::to_raw_value(&params).unwrap(),
            bin: Some(bytes.to_vec()),
            scope: Scope::detached(),
            events: Events::capture().0,
        })
        .await?;
        Ok(serde_json::from_str(reply.result.get()).unwrap())
    }

    #[tokio::test]
    async fn ordered_parts_make_one_file_and_a_part_out_of_order_ends_it() {
        let owner = next_id();
        let dir = tempfile::tempdir().unwrap();
        let part = |index, last, bytes| send(owner, dir.path(), "ordered", index, last, bytes);
        assert_eq!(part(0, false, b"ab").await.unwrap()["received"], 2);
        assert_eq!(part(1, false, b"cd").await.unwrap()["received"], 4);
        let done = part(2, true, b"e").await.unwrap();
        assert_eq!(done["name"], "clip.mov");
        assert_eq!(
            std::fs::read(done["path"].as_str().unwrap()).unwrap(),
            b"abcde"
        );

        let part = |index, last| send(owner, dir.path(), "skipped", index, last, b"x");
        part(0, false).await.unwrap();
        assert_eq!(pending(owner), 1);
        assert_eq!(part(2, false).await.unwrap_err().code, "invalid_path");
        // What arrived is gone, so the next part has nothing to follow.
        assert_eq!(part(1, true).await.unwrap_err().code, "invalid_path");
        assert_eq!(pending(owner), 0);
    }

    #[tokio::test]
    async fn a_device_has_a_bounded_number_of_files_on_their_way() {
        let owner = next_id();
        let dir = tempfile::tempdir().unwrap();
        let names: Vec<String> = (0..=PER_DEVICE).map(|n| format!("many-{n}")).collect();
        for name in &names[..PER_DEVICE] {
            send(owner, dir.path(), name, 0, false, b"x").await.unwrap();
        }
        let over = send(owner, dir.path(), &names[PER_DEVICE], 0, false, b"x").await;
        assert_eq!(over.unwrap_err().code, "upload_refused");
        assert_eq!(pending(owner), PER_DEVICE);
        for name in &names[..PER_DEVICE] {
            send(owner, dir.path(), name, 1, true, b"y").await.unwrap();
        }
        assert_eq!(pending(owner), 0);
    }
}
