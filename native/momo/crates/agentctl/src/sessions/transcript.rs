//! Page stock's replay on the bridge of the spawn that admitted the request. Keep the message JSON
//! opaque, including on a shrinking read: stock has already serialized it in the page's picture form.
use crate::server::Fault;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json, value::RawValue};

const MAX_PAGE: usize = 256;
const MIN_SHRUNK: usize = 20;
pub(crate) const PAGE_BUDGET: usize = 256 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    leaf_id: Option<String>,
    total: usize,
    messages: Vec<Box<RawValue>>,
    start_index: Option<usize>,
    version: Option<String>,
}
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Cursor {
    v: u8,
    leaf_id: Option<String>,
    total: usize,
    offset: usize,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    backward: bool,
}

fn invalid() -> Fault {
    Fault::new("bridge_error", "Invalid transcript cursor")
}

impl Cursor {
    fn decode(raw: &Value) -> Result<Self, Fault> {
        let raw = raw
            .as_str()
            .filter(|s| s.len() <= 2048)
            .ok_or_else(invalid)?;
        // Buffer.from(base64url) also accepts the standard alphabet and trailing padding.
        let clean = raw
            .trim_end_matches('=')
            .replace('+', "-")
            .replace('/', "_");
        let bytes = URL_SAFE_NO_PAD.decode(clean).map_err(|_| invalid())?;
        let object: Value = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if object.get("leafId").is_none() || object.get("backward").is_some_and(|v| !v.is_boolean())
        {
            return Err(invalid());
        }
        let cursor: Self = serde_json::from_value(object).map_err(|_| invalid())?;
        if cursor.v != 1 || cursor.offset > cursor.total {
            return Err(invalid());
        }
        Ok(cursor)
    }
    fn encode(&self) -> String {
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(self).expect("transcript cursor"))
    }
}

/// Main holds the actual JS page objects. A hit refers to the map supplied with this call,
/// even if a concurrent read advances the bridge's current version before this reply arrives.
#[derive(Default, Deserialize)]
pub(crate) struct Cached {
    version: String,
    keys: Vec<String>,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct PageData {
    messages: Vec<Box<RawValue>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    total_messages: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    start_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prev_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_cursor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    unchanged: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Answer {
    #[serde(skip_serializing_if = "Option::is_none")]
    data: Option<PageData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_key: Option<String>,
}

impl Answer {
    fn page(data: PageData) -> Self {
        Self {
            data: Some(data),
            cache_key: None,
        }
    }
}

fn params(offset: usize, limit: usize, backward: bool, refs: bool) -> Value {
    let mut p = json!({ "offset": offset, "limit": limit });
    if backward {
        p["snapToTurn"] = true.into();
    }
    if refs {
        p["imageRefs"] = true.into();
    }
    p
}

fn stale() -> Fault {
    Fault::new("stale_cursor", "RPC message cursor is stale")
}

fn over_budget(messages: &[Box<RawValue>]) -> bool {
    // Length of JSON.stringify(messages) in UTF-16 units, including the array and commas.
    let mut units = 2 + messages.len().saturating_sub(1);
    for raw in messages {
        units += raw.get().encode_utf16().count();
        if units > PAGE_BUDGET {
            return true;
        }
    }
    false
}

pub(crate) async fn read<F: Future<Output = Result<Box<RawValue>, Fault>> + Send>(
    command: &Value,
    cached: Option<&Cached>,
    fetch: impl Fn(Value) -> F + Sync,
) -> Result<Answer, Fault> {
    let page = |args| {
        let request = fetch(args);
        async move {
            let raw = request.await?;
            serde_json::from_str::<Page>(raw.get()).map_err(Fault::internal)
        }
    };
    if command["type"] == "get_transcript" {
        let first = page(params(0, MAX_PAGE, false, false)).await?;
        let mut messages = first.messages;
        while messages.len() < first.total {
            let next = page(params(messages.len(), MAX_PAGE, false, false)).await?;
            if next.leaf_id != first.leaf_id
                || next.total != first.total
                || next.messages.is_empty()
            {
                return Err(Fault::new(
                    "stale_cursor",
                    "Transcript changed while it was read",
                ));
            }
            messages.extend(next.messages);
        }
        return Ok(Answer::page(PageData {
            messages,
            ..Default::default()
        }));
    }
    if command["type"] != "get_transcript_page" {
        return Err(Fault::invalid_params("Unknown transcript command"));
    }
    let mut attempts = 0;
    loop {
        attempts += 1;
        match read_page(command, cached, &page).await {
            Err(fault)
                if fault.code == "stale_cursor"
                    && command.get("cursor").is_none()
                    && attempts < 4 =>
            {
                continue;
            }
            settled => return settled,
        }
    }
}

async fn read_page<F: Future<Output = Result<Page, Fault>> + Send>(
    command: &Value,
    cached: Option<&Cached>,
    page: impl Fn(Value) -> F + Sync,
) -> Result<Answer, Fault> {
    let cursor = command.get("cursor").map(Cursor::decode).transpose()?;
    let limit = command["limit"]
        .as_f64()
        .unwrap_or(100.0)
        .clamp(1.0, MAX_PAGE as f64) as usize;
    let refs = command["imageRefs"] == true;
    let key = if refs {
        format!("{limit}:refs")
    } else {
        limit.to_string()
    };
    let backward = command["fromEnd"] == true || cursor.as_ref().is_some_and(|c| c.backward);
    let meta = if backward && cursor.is_none() {
        Some(page(params(0, 0, false, false)).await?)
    } else {
        None
    };
    let version = meta.as_ref().and_then(|p| p.version.as_deref());
    if let Some(v) = version {
        if command["ifVersion"].as_str() == Some(v) {
            return Ok(Answer::page(PageData {
                total_messages: meta.as_ref().map(|p| p.total),
                version: Some(v.to_owned()),
                unchanged: true,
                ..Default::default()
            }));
        }
        if cached.is_some_and(|cache| cache.version == v && cache.keys.contains(&key)) {
            return Ok(Answer {
                data: None,
                cache_key: Some(key),
            });
        }
    }
    let end = cursor
        .as_ref()
        .map(|c| c.offset)
        .or_else(|| meta.as_ref().map(|p| p.total))
        .unwrap_or(limit);
    let mut take = if backward { limit.min(end) } else { limit };
    let mut offset = if backward {
        end - take
    } else {
        cursor.as_ref().map_or(0, |c| c.offset)
    };
    let mut got = page(params(offset, take, backward, refs)).await?;
    while backward && take > MIN_SHRUNK && over_budget(&got.messages) {
        take = (take / 2).max(MIN_SHRUNK);
        let smaller = page(params(end - take, take, true, refs)).await?;
        if smaller.start_index.unwrap_or(end - take) == got.start_index.unwrap_or(offset) {
            break;
        }
        offset = end - take;
        got = smaller;
    }
    if cursor
        .as_ref()
        .is_some_and(|c| c.leaf_id != got.leaf_id || c.total != got.total)
    {
        return Err(stale());
    }
    if meta
        .as_ref()
        .is_some_and(|p| p.leaf_id != got.leaf_id || p.total != got.total)
    {
        return Err(stale());
    }
    let start = got.start_index.unwrap_or(offset);
    let after = start.saturating_add(got.messages.len());
    let cursor = |offset| {
        Cursor {
            v: 1,
            leaf_id: got.leaf_id.clone(),
            total: got.total,
            offset,
            backward,
        }
        .encode()
    };
    let version = got.version.filter(|v| Some(v.as_str()) == version);
    let cache_key = version.as_ref().map(|_| key);
    Ok(Answer {
        data: Some(PageData {
            prev_cursor: (backward && start > 0).then(|| cursor(start)),
            next_cursor: (!backward && after < got.total).then(|| cursor(after)),
            start_index: Some(start),
            total_messages: Some(got.total),
            messages: got.messages,
            version,
            unchanged: false,
        }),
        cache_key,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn a_fresh_read_retries_a_stale_bridge_error_but_an_issued_cursor_does_not() {
        let calls = AtomicUsize::new(0);
        let fetch = |_| {
            std::future::ready(if calls.fetch_add(1, Ordering::Relaxed) == 0 {
                Err(stale())
            } else {
                serde_json::value::to_raw_value(&json!({"leafId":null, "total":0, "messages":[]}))
                    .map_err(Fault::internal)
            })
        };
        let mut cmd = json!({"type":"get_transcript_page","fromEnd":true});
        let page = read(&cmd, None, fetch).await.unwrap();
        assert_eq!(
            serde_json::to_value(page).unwrap()["data"]["totalMessages"],
            0
        );
        assert_eq!(calls.swap(0, Ordering::Relaxed), 3);
        cmd["cursor"] = URL_SAFE_NO_PAD
            .encode(br#"{"v":1,"leafId":null,"total":0,"offset":0,"backward":true}"#)
            .into();
        assert!(matches!(read(&cmd,None,fetch).await, Err(f) if f.code == "stale_cursor"));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }
}
