//! Backward paging across the verified, read-only segments of a bot chat.
//! The active lane still owns its cursors and the prompt's model context.
use crate::server::Fault;
use serde_json::{Value, json};

const PREFIX: &str = "momo-prior:";

pub(super) fn stale() -> Fault {
    Fault::new(
        "stale_cursor",
        "The conversation changed while loading earlier messages.",
    )
}

fn cursor(request: &Value) -> Option<&str> {
    request["cursor"].as_str()?.strip_prefix(PREFIX)
}

/// Admit an earlier page through the same live tab and generation checks as
/// its tail. A history cursor is never given to the current provider.
pub(super) fn probe(request: &Value) -> Option<Value> {
    cursor(request)?;
    let mut probe = request.clone();
    let fields = probe.as_object_mut()?;
    fields.remove("cursor");
    fields.remove("ifVersion");
    probe["fromEnd"] = true.into();
    probe["limit"] = 1.into();
    Some(probe)
}

pub(super) fn join(request: &Value, page: &mut Value, mut prior: Vec<Value>) -> Result<(), Fault> {
    if request["type"] == "get_transcript" {
        prior.append(page["messages"].as_array_mut().ok_or_else(stale)?);
        page["messages"] = Value::Array(prior);
        return Ok(());
    }
    let total = prior.len();
    let last = prior
        .last()
        .and_then(|row| row["entryId"].as_str())
        .ok_or_else(stale)?
        .to_owned();
    let active = page["totalMessages"].as_u64().ok_or_else(stale)?;
    let start = page["startIndex"].as_u64().ok_or_else(stale)?;
    page["totalMessages"] = json!(active + total as u64);
    page["startIndex"] = json!(start + total as u64);
    let token = |end| format!("{PREFIX}{last}:{end}");
    let end = if let Some(raw) = cursor(request) {
        let (anchor, offset) = raw.rsplit_once(':').ok_or_else(stale)?;
        let end = offset.parse::<usize>().map_err(|_| stale())?;
        if anchor != last || end == 0 || end > total {
            return Err(stale());
        }
        end
    } else if active == 0 {
        total
    } else {
        if start == 0 {
            page["prevCursor"] = json!(token(total));
        }
        return Ok(());
    };
    let limit = request["limit"].as_u64().unwrap_or(100).clamp(1, 256) as usize;
    let mut from = end;
    let mut bytes = 0;
    for row in prior[..end].iter().rev().take(limit) {
        bytes += row.to_string().len();
        if from < end && bytes > 256 * 1024 {
            break;
        }
        from -= 1;
    }
    page["messages"] = Value::Array(prior.drain(from..end).collect());
    page["startIndex"] = json!(from);
    let fields = page.as_object_mut().ok_or_else(stale)?;
    fields.remove("nextCursor");
    fields.remove("prevCursor");
    if from > 0 {
        page["prevCursor"] = json!(token(from));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switched_bot_pages_reach_the_first_of_48_messages_without_growing_the_model_handoff() {
        let rows = || {
            (0..48)
                .map(|i| json!({"entryId":format!("first-{i}"),"content":i}))
                .collect()
        };
        let tail =
            || json!({"version":"v1","startIndex":0,"totalMessages":1,"messages":[{"content":48}]});
        let mut page = tail();
        let mut request = json!({"type":"get_transcript_page","fromEnd":true,"limit":8});
        join(&request, &mut page, rows()).unwrap();
        assert_eq!(page["startIndex"], 48);
        assert_eq!(page["totalMessages"], 49);
        for start in (0..48).step_by(8).rev() {
            request["cursor"] = page["prevCursor"].clone();
            assert!(probe(&request).unwrap().get("cursor").is_none());
            page = tail();
            join(&request, &mut page, rows()).unwrap();
            assert_eq!(page["messages"][0]["content"], start);
            assert_eq!(page["startIndex"], start);
        }
        assert!(page.get("prevCursor").is_none());
        assert!(join(&request, &mut tail(), vec![]).is_err());
    }
}
