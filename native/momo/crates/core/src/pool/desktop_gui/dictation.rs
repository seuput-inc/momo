use super::{Fault, R, Value, desktop_launch, json};
use crate::server::Scope;
use base64::{Engine, engine::general_purpose::STANDARD};
use momo_base::relock::Relock;
use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
};

type Key = (String, String);
static TAKES: LazyLock<Mutex<HashMap<Key, Scope>>> = LazyLock::new(Mutex::default);
struct Take(Key);
impl Drop for Take {
    fn drop(&mut self) {
        TAKES.relock().remove(&self.0);
    }
}

pub(super) async fn external(tab: &str, kind: &str, cmd: &Value) -> R<Option<Value>> {
    let id = cmd["requestId"].as_str().filter(|v| !v.is_empty());
    if kind == "transcribe_cancel" {
        let takes = TAKES.relock();
        let take = id.and_then(|id| takes.get(&(tab.into(), id.into())));
        if let Some(scope) = take {
            scope.cancel();
        }
        return Ok(Some(json!({"cancelled":take.is_some()})));
    }
    let profile = crate::accounts::shared_registry().user_data().to_owned();
    let target = desktop_launch::probe("transcription.target", json!({"userData":profile})).await?;
    if target["external"] != true {
        return Ok(None);
    }
    Ok(Some(match kind {
        "stt_prepare" => json!({"language":null,"modelKey":"openai-compatible","state":"ready"}),
        "stt_warm" => json!({"warmed":false}),
        "stt_stream_start" => json!({"streamId":null}),
        "transcribe_audio" => {
            let bytes = STANDARD
                .decode(cmd["audioBase64"].as_str().unwrap_or_default())
                .map_err(Fault::invalid_params)?;
            if bytes.is_empty() {
                return Err(Fault::invalid_params("No audio to transcribe"));
            }
            let scope = Scope::detached();
            let _take = if let Some(id) = id {
                let key = (tab.to_owned(), id.to_owned());
                let mut takes = TAKES.relock();
                if takes.contains_key(&key) {
                    return Err(Fault::new("busy", "Transcription already running"));
                }
                takes.insert(key.clone(), scope.clone());
                Some(Take(key))
            } else {
                None
            };
            let (_, events) = crate::stock::desktop().ok_or_else(super::super::no_desktop)?;
            let proxy = crate::prefs::get(&profile.join("prefs.json").to_string_lossy(), "proxy")?;
            let reply=desktop_launch::scoped(events,"transcription.take",json!({"userData":profile,"mimeType":cmd["mimeType"],"timeoutMs":120000,"proxyPref":proxy}),Some(bytes),scope).await?;
            serde_json::from_str(reply.result.get()).map_err(Fault::internal)?
        }
        _ => return Ok(None),
    }))
}
