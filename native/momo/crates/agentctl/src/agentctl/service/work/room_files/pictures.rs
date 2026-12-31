//! A paired member sends only verified snapshots. The group never opens a sender's path.
//! Check the same receipt again on delivery, including replay from a lost acknowledgement.

use super::super::super::a2ui::{BATCH_BYTES, image_fields, is_http_url};
use super::super::room_transfer_files::{attachment_path, publish, read};
use super::super::room_ui::RoomUi;
use super::super::rooms::version;
use super::*;
use crate::agentctl::journal::attachments::ATTACHMENT_MAX_BYTES;
use momo_base::fs::{picture, workspace};
use std::collections::BTreeMap;

pub(in crate::agentctl::service::work) const PICTURES_MAX: usize = 24;

fn invalid() -> Fail {
    Fail::Tool("The group picture is missing, changed or invalid. Post it again.".into())
}

fn snapshot(url: &str) -> Option<&str> {
    url.strip_prefix(workspace::IMAGE_REFERENCE)
        .filter(|s| workspace::image_digest(s))
}

/// Match the picture positions of momo_ui, including repeated images and both slider panes.
fn references(messages: &Value) -> BTreeMap<String, Vec<String>> {
    let mut keys = BTreeMap::<String, Vec<String>>::new();
    for (at, url) in image_fields(messages) {
        if let Some(hash) = snapshot(url) {
            keys.entry(hash.to_owned()).or_default().push(at);
        }
    }
    keys
}

fn name(device: &str, bot: &str, hash: &str) -> String {
    version((device, bot, hash))
}

fn picture_name(stem: &str, bytes: &[u8]) -> R<String> {
    let mime = crate::fs::mime::image(bytes).ok_or_else(invalid)?;
    Ok(format!(
        "{stem}.{}",
        mime.strip_prefix("image/").ok_or_else(invalid)?
    ))
}

async fn verified(root: PathBuf, path: String, hash: String, left: usize) -> R<Vec<u8>> {
    tokio::task::spawn_blocking(move || {
        let bytes = read(&root, &path, left.min(ATTACHMENT_MAX_BYTES))?.ok_or_else(invalid)?;
        if sha256_hex(&bytes) != hash || !picture::valid_snapshot(&bytes) {
            return Err(invalid());
        }
        Ok(bytes)
    })
    .await
    .map_err(|_| invalid())?
}

impl AgentControl {
    pub(in crate::agentctl::service::work) async fn send_room_pictures(
        &self,
        device: &str,
        room: &str,
        bot: &str,
        messages: &Value,
    ) -> R<Option<Value>> {
        let refs = references(messages);
        if refs.is_empty() {
            return Ok(None);
        }
        if refs.len() > PICTURES_MAX {
            return fail(format!(
                "A paired group post takes up to {PICTURES_MAX} distinct pictures."
            ));
        }
        let profile = self.bots().profile().ok_or_else(invalid)?.to_owned();
        let mut receipts = BTreeMap::new();
        let mut left = BATCH_BYTES;
        for hash in refs.into_keys() {
            let file = format!("{}/{hash}", workspace::IMAGE_SNAPSHOTS);
            let bytes = verified(profile.clone(), file, hash.clone(), left).await?;
            left -= bytes.len();
            let upload = uploads::uuid();
            let mut parts = bytes.chunks(PART as usize).enumerate().peekable();
            while let Some((index, part)) = parts.next() {
                let last = parts.peek().is_none();
                let request = json!({"action":"roomPicture","room":room,"bot":bot,
                    "upload":upload,"index":index,"last":last,"sha256":hash,
                    "dataBase64":STANDARD.encode(part)});
                let receipt = self.host.bots_on(device, &request).await?;
                if let Some(why) = receipt["refused"].as_str() {
                    return fail(why);
                }
                if last {
                    if receipt["sha256"] != hash
                        || receipt["room"] != room
                        || receipt["bot"] != bot
                        || receipt["file"]["size"] != bytes.len()
                    {
                        return Err(invalid());
                    }
                    receipts.insert(hash.clone(), receipt["file"].clone());
                } else if receipt["received"] != (index + 1) * PART as usize {
                    return Err(invalid());
                }
            }
        }
        Ok(Some(json!(receipts)))
    }

    /// The authenticated sender must still host this member, even on the last part.
    pub(in crate::agentctl::service::work) async fn room_picture_here(
        &self,
        request: &Value,
        device: &str,
    ) -> R<Value> {
        let room = request["room"].as_str().ok_or_else(invalid)?;
        let bot = request["bot"].as_str().ok_or_else(invalid)?;
        let hash = request["sha256"]
            .as_str()
            .filter(|s| workspace::image_digest(s))
            .ok_or_else(invalid)?;
        let record = self
            .rooms()
            .find(room)
            .filter(|r| r.id == room)
            .cloned()
            .ok_or_else(invalid)?;
        if !self
            .room_members_of(&record)
            .iter()
            .any(|m| m.id == bot && m.device.as_deref() == Some(device) && !m.offline)
            || request["index"]
                .as_u64()
                .is_none_or(|i| i >= (ATTACHMENT_MAX_BYTES as u64).div_ceil(PART))
        {
            return Err(invalid());
        }
        self.room_writable(room)?;
        let expected = name(device, bot, hash);
        let result = self.receive_room_part(request, device, &expected).await?;
        if request["last"] != true {
            return Ok(result);
        }
        if result["name"] != expected {
            return Err(invalid());
        }
        let root = self.room_files()?;
        let profile = root.parent().ok_or_else(invalid)?.to_owned();
        let path = result["path"].as_str().ok_or_else(invalid)?;
        let claim = uploads::open(&profile)
            .claim(device, path)
            .await
            .map_err(|_| invalid())?;
        let relative = claim
            .path
            .strip_prefix(&profile)
            .map_err(|_| invalid())?
            .to_str()
            .ok_or_else(invalid)?
            .replace('\\', "/");
        let bytes = verified(profile.clone(), relative, hash.into(), ATTACHMENT_MAX_BYTES).await?;
        let name = picture_name(&expected, &bytes)?;
        let file = RoomFile {
            path: format!("{room}/{}/{name}", uploads::uuid()),
            name,
            size: bytes.len() as u64,
            mime_type: crate::fs::mime::viewer(&bytes, "").to_owned(),
        };
        attachment_path(room, &file)?;
        let relative = format!(
            "{}/{}",
            crate::agentctl::journal::rooms::FILES_FOLDER,
            file.path
        );
        tokio::task::spawn_blocking(move || publish(&profile, &relative, &bytes))
            .await
            .map_err(|_| invalid())??;
        Ok(json!({"room":room,"bot":bot,"file":file,"sha256":hash}))
    }

    pub(in crate::agentctl::service::work) async fn received_room_ui(
        &self,
        device: &str,
        room: &str,
        bot: &str,
        post: &Value,
        direct: bool,
    ) -> R<RoomUi> {
        let mut ui = RoomUi::from_post(post);
        let fields = image_fields(&post["uiMessages"]);
        if direct
            && fields.iter().any(|(_, url)| !is_http_url(url))
            && !post["roomPictures"].is_object()
        {
            return Err(invalid());
        }
        let Some(receipts) = post.get("roomPictures").filter(|r| !r.is_null()) else {
            return Ok(ui);
        };
        // A mixed batch must never make a raw bot path a request on the group's computer.
        if fields
            .iter()
            .any(|(_, url)| snapshot(url).is_none() && !is_http_url(url))
        {
            return Err(invalid());
        }
        let receipts = receipts.as_object().ok_or_else(invalid)?;
        let mut messages = Value::Array(std::mem::take(&mut ui.messages));
        let refs = references(&messages);
        if refs.is_empty() || refs.len() > PICTURES_MAX || refs.len() != receipts.len() {
            return Err(invalid());
        }
        let root = self.room_files()?;
        let mut left = BATCH_BYTES;
        for (hash, positions) in refs {
            let mut file: RoomFile =
                serde_json::from_value(receipts.get(&hash).cloned().ok_or_else(invalid)?)
                    .map_err(|_| invalid())?;
            attachment_path(room, &file)?;
            let stem = name(device, bot, &hash);
            if !file.name.starts_with(&stem) {
                return Err(invalid());
            }
            let bytes = verified(root.clone(), file.path.clone(), hash, left).await?;
            left -= bytes.len();
            if file.size != bytes.len() as u64 || file.name != picture_name(&stem, &bytes)? {
                return Err(invalid());
            }
            file.mime_type = crate::fs::mime::viewer(&bytes, "").to_owned();
            for at in positions {
                *messages.pointer_mut(&at).ok_or_else(invalid)? = json!(file.path);
            }
            ui.files.push(file);
        }
        if RoomUi::visibility(&messages).is_none() {
            return Err(invalid());
        }
        if let Value::Array(list) = messages {
            ui.messages = list;
        }
        Ok(ui)
    }
}
