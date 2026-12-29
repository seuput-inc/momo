//! One ordered stream per authenticated computer. The buffer is disposable. Retrying after
//! a lost reply starts at byte zero and only a complete, matching stream can be published.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};

use super::{AgentControl, Fail, R, fail};

use crate::agentctl::journal::ownership::VERSION;
const PART: usize = 2 * 1024 * 1024;
// The room and its associated journals have to be decoded together. Refuse oversized
// snapshots explicitly, before the source is fenced. Never send a truncated feed.
pub(super) const MAX_BYTES: usize = 128 * 1024 * 1024;

pub(super) struct Upload {
    token: String,
    digest: String,
    size: usize,
    bytes: Vec<u8>,
}

pub(super) fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl Upload {
    pub(super) fn begin(token: &str, request: &Value) -> R<Self> {
        let size = request["size"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok());
        let hash = request["digest"].as_str().filter(|hash| digest(hash));
        let (Some(size @ 1..=MAX_BYTES), Some(hash)) = (size, hash) else {
            return fail("Invalid group snapshot size or digest.");
        };
        Ok(Self {
            token: token.into(),
            digest: hash.into(),
            size,
            bytes: Vec::new(),
        })
    }

    pub(super) fn append(&mut self, token: &str, request: &Value) -> R<()> {
        let n = self.bytes.len();
        let data = request["data"].as_str().unwrap_or_default();
        if token != self.token
            || n >= self.size
            || request["offset"] != n
            || data.len() > PART.div_ceil(3) * 4
        {
            return fail("Unexpected group snapshot part.");
        }
        let part = STANDARD
            .decode(data)
            .map_err(|_| Fail::other("Invalid group snapshot part."))?;
        if part.len() != PART.min(self.size - n) {
            return fail("Incomplete group snapshot part.");
        }
        self.bytes.extend_from_slice(&part);
        Ok(())
    }

    pub(super) fn finish(self, token: &str) -> R<Vec<u8>> {
        if self.token != token
            || self.bytes.len() != self.size
            || momo_base::sha256_hex(&self.bytes) != self.digest
        {
            return fail("Group snapshot verification failed.");
        }
        Ok(self.bytes)
    }
}

pub(super) fn check(request: &Value, peer: &str) -> R<String> {
    if peer.is_empty() || request["version"] != VERSION {
        return fail("Both computers need a compatible version of Momo.");
    }
    request["token"]
        .as_str()
        .filter(|s| digest(s))
        .map(str::to_owned)
        .ok_or_else(|| Fail::other("Invalid group transfer id."))
}

pub(super) fn reply(token: &str, result: Value) -> Value {
    json!({"version": VERSION, "token": token, "result": result})
}

impl AgentControl {
    pub(super) async fn transfer_rpc(
        &self,
        peer: &str,
        token: &str,
        mut request: Value,
    ) -> R<Value> {
        request["action"] = json!("roomTransferPeer");
        request["token"] = json!(token);
        request["version"] = json!(VERSION);
        let mut answer = self.host.bots_on(peer, &request).await?;
        if answer["version"] != VERSION || answer["token"] != token || !answer["result"].is_object()
        {
            return fail(
                answer["refused"]
                    .as_str()
                    .unwrap_or("Update Momo on the destination computer."),
            );
        }
        Ok(answer["result"].take())
    }

    pub(super) async fn send_snapshot(&self, peer: &str, token: &str, bytes: &[u8]) -> R<()> {
        let start =
            json!({"step":"begin","size":bytes.len(),"digest":momo_base::sha256_hex(bytes)});
        self.transfer_rpc(peer, token, start).await?;
        for (i, part) in bytes.chunks(PART).enumerate() {
            let message = json!({"step":"part","offset":i * PART,"data":STANDARD.encode(part)});
            self.transfer_rpc(peer, token, message).await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_parts_bind_the_exact_bytes_and_order_to_one_attempt() {
        let token = "a".repeat(64);
        let bytes = vec![7; PART + 1];
        let start = json!({"size":bytes.len(),"digest":momo_base::sha256_hex(&bytes)});
        let first = json!({"offset":0,"data":STANDARD.encode(&bytes[..PART])});
        let last = json!({"offset":PART,"data":STANDARD.encode([7])});
        let mut upload = Upload::begin(&token, &start).unwrap();
        assert!(upload.append(&token, &last).is_err());
        assert!(upload.append("another", &first).is_err());
        upload.append(&token, &first).unwrap();
        assert!(upload.append(&token, &first).is_err());
        upload.append(&token, &last).unwrap();
        assert_eq!(upload.finish(&token).unwrap(), bytes);
        let mut corrupt = Upload::begin(&token, &start).unwrap();
        corrupt.append(&token, &first).unwrap();
        corrupt
            .append(&token, &json!({"offset":PART,"data":STANDARD.encode([8])}))
            .unwrap();
        assert!(corrupt.finish(&token).is_err());
    }
}
