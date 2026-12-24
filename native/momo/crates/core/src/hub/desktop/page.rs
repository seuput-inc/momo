//! The web router has authenticated the socket, checked its grants and admitted
//! the channel. Derive the caller exclusively from that event. This connection
//! gets its own IPC lane, even when several pages share the same window.
#[path = "host.rs"]
mod host;

use super::{HANDLERS, R, Services, web::config};
use crate::remote::quota::{self, Which};
use crate::server::{Call, Fault, Reply};
use crate::web::{blobs, router, uploads};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::FutureExt;
use serde_json::{Value, json, value::to_raw_value};
use std::sync::{Arc, LazyLock};

/// Only the shell calls that the paired page actually forwards after its
/// browser overrides. The router already checked direction and grants.
static PAIRED_SHELL: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../ipc/paired-shell.json"))
        .expect("paired shell channels")
});
use tokio::task::JoinSet;

/// What a page's call is handed besides its arguments.
#[derive(Default)]
struct Landed {
    bytes: Option<Vec<u8>>,
    /// The upload the call names, kept until this goes.
    claim: Option<crate::ipc::fs::Claim>,
}

fn forbidden(reason: &str) -> Fault {
    Fault::new("web_forbidden", reason)
}

fn member(list: &Value, item: &Value) -> bool {
    list.as_array().is_some_and(|values| values.contains(item))
}

pub(crate) fn uses_model(command: &Value) -> bool {
    let kind = &command["type"];
    match kind.as_str() {
        Some("switch_leaf") => command["summarize"] == true,
        Some("set_goal") => {
            command["action"] == "resume"
                || command["objective"]
                    .as_str()
                    .is_some_and(|s| !s.trim().is_empty())
        }
        // ipc::rpc refuses removed modes before any local or peer dispatch.
        Some(
            "get_plan_mode" | "plan_approval" | "auto_mode_decide" | "auto_mode_prefetch"
            | "auto_mode_undo" | "auto_mode_end",
        )
        | None => false,
        _ => member(&config()["modelCommands"], kind) || !member(&config()["freeCommands"], kind),
    }
}

fn scoped(parts: &Value) -> String {
    crate::sha256_hex(parts.to_string().as_bytes())
}

fn request_id(event: &Value) -> R<&str> {
    event["requestId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| forbidden("A metered call needs a request id"))
}

struct Charge {
    id: String,
    weight: u64,
}

/// The page may supply a logical delivery ID, never another device's receipt
/// or a new reservation for a retry of the same prompt.
fn charge(event: &Value, args: &mut Value) -> R<Option<Charge>> {
    if event["dir"] != "invoke" {
        return Ok(None);
    }
    let ch = &event["ch"];
    let ipc = &config()["ipc"];
    let device = &event["device"];
    let mut key = None;
    let weight = if member(&config()["channels"]["rpc"], ch) {
        if !uses_model(&args[0]["command"]) {
            return Ok(None);
        }
        let command = &mut args[0]["command"];
        if command["type"] == "prompt"
            && let Some(id) = command.get("deliveryId")
        {
            let id = id
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| forbidden("Invalid prompt delivery id"))?;
            let delivery = format!("web:delivery:{}", scoped(&json!([device, id])));
            command["deliveryId"] = json!(delivery);
            key = Some(delivery);
        } else if command["type"] == "agent_control_mail"
            && let Some(id) = command["details"]["id"].as_str()
        {
            key = Some(format!("web:mail:{}", scoped(&json!([device, id]))));
        }
        1
    } else if *ch == ipc["BENCH_RUN"] {
        let models = args[0]["models"].as_array().map_or(0, Vec::len);
        let count = models as f64 * args[0]["runs"].as_f64().unwrap_or_default();
        if count.is_finite() {
            (count as u64).max(1)
        } else {
            1
        }
    } else if *ch == ipc["MODEL_SETUP_RUN"] {
        1
    } else {
        return Ok(None);
    };
    let request = request_id(event)?;
    let id = key.unwrap_or_else(|| format!("web:{}:{request}", ch.as_str().unwrap_or_default()));
    Ok(Some(Charge { id, weight }))
}

fn caller(event: &Value, window: i64, args: &Value) -> R<Value> {
    let conn = event["connId"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| forbidden("Missing connection"))?;
    let mut caller = json!({"key":format!("c{conn}"),"connId":conn,"window":window,
        "nativeWindow":false,"deviceId":event["device"]});
    let action = &args[0]["action"];
    if event["ch"] == config()["channels"]["schedulesCommand"]
        && matches!(action.as_str(), Some("runNow" | "sampleCall"))
    {
        let key = scoped(&json!([event["device"], action, request_id(event)?]));
        caller["scheduleReservationId"] = json!(format!("web-{key}"));
    }
    Ok(caller)
}

fn secret(key: &str) -> bool {
    let key = key.to_ascii_lowercase();
    [
        "token",
        "secret",
        "password",
        "passphrase",
        "credential",
        "api-key",
        "api_key",
        "apikey",
    ]
    .iter()
    .any(|word| key.contains(word))
}

fn filter(ch: &Value, request: &Value, result: &mut Value) {
    let channels = &config()["channels"];
    if *ch == channels["botsCommand"] || *ch == channels["itemsQuery"] {
        *result = crate::routines::item_feeds::without_legacy_peer_request(result);
    }
    if *ch == config()["ipc"]["PREFS_GET"]
        && request["key"].as_str().is_none_or(str::is_empty)
        && let Some(store) = result.as_object_mut()
    {
        store.retain(|key, _| !secret(key));
    }
}

fn collect_images<'a>(value: &'a mut Value, depth: usize, blocks: &mut Vec<&'a mut Value>) {
    if value["type"] == "image"
        && value["upload"].is_string()
        && value["mimeType"].is_string()
        && value.get("data").is_none()
    {
        blocks.push(value);
    } else if depth < 8 {
        match value {
            Value::Array(items) => {
                for item in items {
                    collect_images(item, depth + 1, blocks);
                }
            }
            Value::Object(items) => {
                for item in items.values_mut() {
                    collect_images(item, depth + 1, blocks);
                }
            }
            _ => {}
        }
    }
}

fn now() -> i64 {
    crate::clock::wall_ms() as i64
}

impl Services {
    pub(super) fn web_call(
        self: &Arc<Self>,
        pending: &mut JoinSet<()>,
        event: Value,
        bin: Option<Vec<u8>>,
    ) {
        let svc = self.clone();
        let mut task = Box::pin(async move {
            let result = svc.page(&event, bin).await;
            if event["answer"] != true || svc.scope.cancelled() {
                return;
            }
            // Even an ended connection may still hold a heavy request slot.
            let mut reply = json!({"host":event["host"],"call":event["call"],"ok":true});
            let bytes = match result {
                _ if event["dir"] == "send" => None,
                Ok(value) => value.map(|v| v.to_string().into_bytes()),
                Err(fault) => {
                    reply["ok"] = json!(false);
                    reply["e"] = json!({"code":fault.code,"message":fault.message});
                    None
                }
            };
            svc.push("web.reply", reply, bytes);
        });
        // Ordinary calls must take their place in ipc.call before the next
        // frame is read. Only the reply and asynchronous uploads may overlap.
        if task.as_mut().now_or_never().is_none() {
            pending.spawn(task);
        }
    }

    async fn page(&self, event: &Value, bin: Option<Vec<u8>>) -> R<Option<Value>> {
        let device = event["device"]
            .as_str()
            .ok_or_else(|| forbidden("Missing device"))?;
        let window = self
            .web
            .window(&event["device"])
            .filter(|win| *win < 0)
            .ok_or_else(|| forbidden("This device is no longer paired"))?;
        if self.scope.cancelled() {
            return Err(Fault::cancelled());
        }
        let ch = &event["ch"];
        let mut args = serde_json::from_slice::<Value>(bin.as_deref().unwrap_or_default())
            .map_err(Fault::invalid_params)?;
        if !args.is_array() {
            return Err(Fault::invalid_params("Expected page arguments"));
        }
        let cfg = config();
        if ch
            .as_str()
            .is_some_and(|name| cfg["webChannels"].get(name).is_some())
        {
            return self.page_host(device, window, event, &args[0]).await;
        }
        let ipc = &cfg["ipc"];
        if *ch == ipc["PREFS_GET"] && args[0]["key"].as_str().is_some_and(secret) {
            return Err(forbidden("This preference is private"));
        }
        let caller = caller(event, window, &args)?;
        if let Some(dir) = ch.as_str().and_then(|key| PAIRED_SHELL.get(key)) {
            if *dir != event["dir"] {
                return Err(forbidden("Invalid shell channel direction"));
            }
            let request = json!({"caller":caller,"channel":ch,"dir":dir,"args":args});
            return crate::ipc::shell_request("ipc.paired", &request)
                .await
                .map(Some);
        }
        let charge = charge(event, &mut args)?;
        if let Some(Charge { id, weight }) = &charge {
            let reserved = quota::reserve(&self.profile, Which::Web, device, id, *weight)?;
            if reserved["ok"] != true {
                if reserved["refusal"] == "duplicate" {
                    return Err(Fault::new(
                        "quota_duplicate",
                        "This request was already reserved. Check its original result.",
                    ));
                }
                let reason = if reserved["refusal"] == "requests" && *weight > 1 {
                    format!(
                        "This needs {weight} of this device's daily requests on this computer's models, more than are left today."
                    )
                } else {
                    let unit = if reserved["refusal"] == "requests" {
                        "request"
                    } else {
                        "token"
                    };
                    format!(
                        "This device's {unit} limit for today on this computer's models is used up."
                    )
                };
                return Err(Fault::new("remote_limit_reached", reason));
            }
        }
        let landed = self.land(device, ch, &mut args).await;
        // After dispatch an error, a timeout or a page-provided field cannot
        // prove no model started. Only failures before submission are refundable.
        if landed.is_err() || self.scope.cancelled() {
            if let Some(charge) = charge {
                quota::refund(&self.profile, Which::Web, device, &charge.id)?;
            }
            landed?;
            return Err(Fault::cancelled());
        }
        // The upload stays for as long as the call that reads it.
        let Landed { bytes, claim } = landed?;
        if charge.is_some() && member(&cfg["channels"]["rpc"], ch) {
            let tab = match args[0]["tabId"].as_str() {
                Some(tab) => Some(tab.to_owned()),
                None => crate::pool::ipc_active_tab_for_window(window)
                    .await
                    .ok()
                    .flatten(),
            };
            if let (Some(host), Some(tab)) = (event["host"].as_u64(), tab) {
                router::note_driver(host, device, tab, &self.profile);
            }
        }
        let mut params = json!({"caller":caller,"channel":ch,"dir":event["dir"]});
        params["args"] = args;
        let reply = self.call_bin("ipc.call", &params, bytes).await;
        drop(claim);
        let reply = reply?;
        let mut result: Value =
            serde_json::from_str(reply.result.get()).map_err(Fault::internal)?;
        let Some(value) = result.get_mut("value") else {
            return Ok(None);
        };
        let request = &params["args"][0];
        filter(ch, request, value);
        if *ch == ipc["FS_READ_BINARY"] || *ch == ipc["FS_SAVE_COPY"] {
            if let Some(bytes) = reply.bin {
                let fields = value
                    .as_object_mut()
                    .ok_or_else(|| Fault::internal("Invalid binary reply"))?;
                fields.remove("data");
                if bytes.len() <= 512 * 1024 {
                    fields.insert("dataBase64".into(), json!(STANDARD.encode(bytes)));
                } else {
                    let mime = fields
                        .get("mime")
                        .and_then(Value::as_str)
                        .unwrap_or("application/octet-stream");
                    let url = self.blob(
                        device,
                        blobs::Source::Bytes(bytes.into()),
                        mime,
                        "file",
                        false,
                    );
                    fields.insert("blobUrl".into(), json!(url));
                }
            }
        } else if *ch == ipc["FS_MEDIA_STREAM"] && value["ok"] == true {
            // The page sees only its authenticated blob. Retire the temporary
            // desktop handle as soon as its native file has been resolved.
            let url = value["url"].take();
            let opened = self.call("fs.media.open", json!({"url":url})).await;
            // A file on another paired computer keeps its handle until the blob goes.
            let peer = url
                .as_str()
                .filter(|url| crate::fs::media::peer_file(url).is_some());
            if peer.is_none() {
                crate::fs::media::release(Some(&url), window);
            }
            let opened = opened?;
            if opened["status"] != 200 {
                return Err(Fault::new("file_not_found", "Media unavailable"));
            }
            let source = match (opened["file"]["path"].as_str(), peer) {
                (Some(path), _) => blobs::Source::File(path.into()),
                (None, Some(url)) => {
                    blobs::open(&self.profile)
                        .set_media_opener(std::sync::Arc::new(crate::ipc::fs::PeerMedia));
                    blobs::Source::Media(url.to_owned())
                }
                (None, None) => blobs::Source::Bytes(Default::default()),
            };
            value["url"] = json!(self.blob(
                device,
                source,
                value["mime"].as_str().unwrap_or("application/octet-stream"),
                "media",
                false
            ));
        } else if *ch == ipc["SESSIONS_MESSAGES"]
            || (member(&cfg["channels"]["rpc"], ch)
                && matches!(
                    request["command"]["type"].as_str(),
                    Some(
                        "get_transcript"
                            | "get_transcript_page"
                            | "get_subagent_transcript"
                            | "get_subagent_messages"
                    )
                ))
        {
            router::lift_reply(
                &blobs::open(&self.profile),
                device,
                request["tabId"].as_str(),
                value,
                now(),
            );
        }
        Ok(Some(value.take()))
    }

    async fn call_bin(&self, method: &str, params: &Value, bin: Option<Vec<u8>>) -> R<Reply> {
        let handler = HANDLERS
            .get()
            .and_then(|r| r.get(method))
            .ok_or_else(|| Fault::new("no_handler", method))?;
        handler(Call {
            params: to_raw_value(params).map_err(Fault::internal)?,
            bin,
            events: self.events.clone(),
            scope: self.scope.clone(),
        })
        .await
    }

    async fn land(&self, device: &str, ch: &Value, args: &mut Value) -> R<Landed> {
        let ipc = &config()["ipc"];
        if *ch == ipc["FS_UPLOAD_TO_HOST"] {
            let upload = args[0]["upload"]
                .as_str()
                .ok_or_else(|| Fault::new("invalid_path", "No uploaded file named"))?;
            let claimed = uploads::open(&self.profile)
                .claim(device, upload)
                .await
                .map_err(|_| {
                    Fault::new(
                        "file_not_found",
                        "The file is no longer on the computer; attach it again",
                    )
                })?;
            let fields = args[0].as_object_mut().unwrap();
            fields.remove("upload");
            fields.remove("part");
            // The handler reads the file from disk; it is never held whole.
            let claim = crate::ipc::fs::claim_upload(claimed);
            fields.insert("claim".into(), json!(claim.name()));
            return Ok(Landed {
                bytes: None,
                claim: Some(claim),
            });
        }
        if *ch == ipc["FS_MEDIA_RELEASE"] {
            if let Some(url) = args[0].as_str() {
                blobs::open(&self.profile).release(device, url);
            }
            *args = json!([]);
            return Ok(Landed::default());
        }
        let mut blocks = Vec::new();
        collect_images(args, 0, &mut blocks);
        for block in blocks {
            let upload = block["upload"].as_str().unwrap();
            let bytes = uploads::open(&self.profile)
                .take(device, upload)
                .await
                .map_err(|_| {
                    Fault::new(
                        "file_not_found",
                        "A picture this message names is no longer on the computer; attach it again",
                    )
                })?;
            block.as_object_mut().unwrap().remove("upload");
            block["data"] = json!(STANDARD.encode(bytes));
            let mime = block["mimeType"]
                .as_str()
                .unwrap()
                .trim()
                .to_ascii_lowercase();
            if mime.starts_with("image/")
                && !matches!(
                    mime.as_str(),
                    "image/jpeg" | "image/jpg" | "image/png" | "image/gif" | "image/webp"
                )
            {
                let (host, events) = crate::stock::desktop()
                    .ok_or_else(|| Fault::new("unsupported_image", "No image converter"))?;
                *block = crate::stock::request_in_process(
                    &events,
                    host,
                    "image.toModel",
                    block,
                    std::time::Duration::from_secs(30),
                )
                .await
                .map_err(|_| {
                    Fault::new(
                        "unsupported_image",
                        "This picture could not be converted for the model",
                    )
                })?;
            }
        }
        Ok(Landed::default())
    }

    fn blob(
        &self,
        device: &str,
        source: blobs::Source,
        mime: &str,
        name: &str,
        download: bool,
    ) -> String {
        let token = blobs::mint();
        blobs::open(&self.profile).add(
            now(),
            &token,
            blobs::NewBlob {
                device,
                picture_tab: None,
                source,
                mime,
                name,
                download,
            },
        );
        format!("{}{token}", blobs::URL_PREFIX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[tokio::test]
    async fn paired_pages_merge_preferences_and_charge_one_ledger() {
        use crate::web::devices::{Devices, NewDevice};
        use crate::web::store::FileDevices;
        let profile = tempfile::tempdir().unwrap();
        let store = FileDevices::open(profile.path());
        let (paired, _) = store.create(
            NewDevice {
                name: "Test".into(),
                user_agent: "Browser".into(),
                tailscale_login: None,
                node_id: None,
                public_key: None,
                grants: vec!["workspace".into()],
            },
            now(),
        );
        let id = paired.device_id;
        assert!(
            store
                .set_ui_pref(&id, "palette", Some(json!("day")))
                .unwrap()
        );
        assert!(store.set_ui_pref(&id, "zoom", Some(json!(2))).unwrap());
        assert!(
            store
                .set_ui_pref(&id, "excess", Some(json!("x".repeat(65536))))
                .is_err()
        );
        assert_eq!(
            store.get(&id).unwrap().ui_prefs,
            json!({"palette":"day","zoom":2})
        );
        assert!(store.set_ui_pref(&id, "palette", None).unwrap());
        assert_eq!(store.get(&id).unwrap().ui_prefs, json!({"zoom":2}));
        let reserve = || quota::reserve(profile.path(), Which::Web, &id, "once", 2).unwrap();
        assert_eq!(reserve()["ok"], true);
        assert_eq!(reserve()["refusal"], "duplicate");
        quota::refund(profile.path(), Which::Web, &id, "once").unwrap();
        quota::record_tokens(profile.path(), Which::Web, &id, 7).unwrap();
        let usage = store.get(&id).unwrap().usage.unwrap();
        assert_eq!(usage["requests"], 0);
        assert_eq!(usage["tokens"], 7);
        store.flush().await.unwrap();
    }

    #[tokio::test]
    async fn an_upload_a_cancelled_call_named_is_let_go() {
        let profile = tempfile::tempdir().unwrap();
        let store = uploads::open(profile.path());
        let services = Services::new(
            crate::server::Events::capture().0,
            profile.path().to_owned(),
            json!({}),
            &tokio::sync::mpsc::unbounded_channel().0,
        );
        let channel = config()["ipc"]["FS_UPLOAD_TO_HOST"].clone();
        let send = async || {
            let bytes = b"whole file".to_vec();
            let kept = store
                .store(now(), uploads::Limits::default(), "phone", "a.txt", bytes)
                .await
                .unwrap_or_else(|_| panic!("not stored"));
            // A page cannot name a claim of its own.
            let args = json!([{"tabId":"t","name":"a.txt","upload":kept.path,"claim":"mine"}]);
            (kept.path, args)
        };
        let (path, mut args) = send().await;
        let landed = services.land("phone", &channel, &mut args).await.unwrap();
        let claim = landed.claim.as_ref().unwrap().name().to_owned();
        assert_eq!(args[0]["claim"], claim);
        assert!(crate::ipc::fs::claimed(&claim) && Path::new(&path).exists());
        // Cancelled, timed out or dropped before the call took it: nothing of it stays.
        drop(landed);
        assert!(!crate::ipc::fs::claimed(&claim) && !Path::new(&path).exists());
        // Another device's upload is not there to claim.
        let (path, mut args) = send().await;
        assert!(services.land("other", &channel, &mut args).await.is_err());
        assert!(Path::new(&path).exists());
    }

    #[test]
    fn prompt_and_schedule_ids_belong_to_one_device() {
        let mut event = json!({"device":"first","requestId":"a","dir":"invoke",
            "ch":config()["channels"]["rpc"][0],"connId":"conn"});
        let held = json!([{"command":{"type":"prompt","deliveryId":"held"}}]);
        let mut sent = held.clone();
        let first = charge(&event, &mut sent).unwrap().unwrap();
        assert_eq!(first.weight, 1);
        assert_eq!(sent[0]["command"]["deliveryId"], first.id);
        assert!(first.id.starts_with("web:delivery:"));
        event["requestId"] = json!("b");
        event["ch"] = config()["channels"]["rpc"][1].clone();
        assert_eq!(
            charge(&event, &mut held.clone()).unwrap().unwrap().id,
            first.id
        );
        event["device"] = json!("second");
        assert_ne!(
            charge(&event, &mut held.clone()).unwrap().unwrap().id,
            first.id
        );

        event["ch"] = config()["channels"]["schedulesCommand"].clone();
        let request =
            json!([{"action":"runNow","deviceId":"spoof","scheduleReservationId":"spoof"}]);
        let page = caller(&event, -7, &request).unwrap();
        assert_eq!(page["deviceId"], "second");
        assert_eq!(page["nativeWindow"], false);
        assert_eq!(page["key"], "cconn");
        assert_eq!(page["window"], -7);
        assert!(
            page["scheduleReservationId"]
                .as_str()
                .unwrap()
                .starts_with("web-")
        );
        event["requestId"] = Value::Null;
        assert!(caller(&event, -7, &request).is_err());
    }

    #[test]
    fn budgets_meter_conditional_and_unknown_commands_before_forwarding() {
        assert!(uses_model(&json!({"type":"future-command"})));
        assert!(!uses_model(&json!({"type":"get_state"})));
        assert!(!uses_model(&json!({"type":"auto_mode_decide"})));
        assert!(!uses_model(&json!({"type":"set_goal","objective":"  "})));
        assert!(uses_model(&json!({"type":"set_goal","objective":"go"})));
        assert!(uses_model(&json!({"type":"switch_leaf","summarize":true})));
        let mut event = json!({"device":"device","dir":"invoke","ch":config()["ipc"]["BENCH_RUN"]});
        let mut request = json!([{"models":["a","b","c"],"runs":2}]);
        assert!(charge(&event, &mut request).is_err());
        event["requestId"] = json!("run");
        assert_eq!(charge(&event, &mut request).unwrap().unwrap().weight, 6);
    }

    #[test]
    fn public_replies_drop_credentials_and_other_devices() {
        let mut prefs = json!({"api_KEY":"x","sessionToken":"y","Password":"z","theme":"day"});
        filter(&config()["ipc"]["PREFS_GET"], &json!({}), &mut prefs);
        assert_eq!(prefs, json!({"theme":"day"}));
        let mut state = json!({"bots":[{"legacyPeerRequest":"private","name":"bot"}]});
        filter(&config()["channels"]["itemsQuery"], &json!({}), &mut state);
        assert_eq!(state, json!({"bots":[{"name":"bot"}]}));
    }
}
