//! A remote Preview may reach only this view's own bridge endpoint and
//! ports that this session's live process tree currently owns.
use super::{Ctx, R, invalid};
use crate::hub::desktop::{call_desktop, push_desktop};
use serde_json::{Value, json};

pub(super) fn remember(view: u64, reply: &Value) {
    push_desktop(
        "preview.rememberRelay",
        json!({"scope":view,"key":"preview","reply":reply}),
    );
}

pub(super) fn forget(view: u64) {
    crate::remotebytes::remember_relay((view, "preview".into()), None);
}

pub(super) async fn request(
    ctx: &Ctx,
    tab: &str,
    view: u64,
    link: u64,
    method: &str,
    params: &Value,
) -> R<Value> {
    let fields = params.as_object().ok_or_else(invalid)?;
    let mut args = json!({"scope":view,"key":"preview","link":link,"rtab":params["rtab"]});
    let data = || params["data"].as_str().ok_or_else(invalid);
    if method.starts_with("host.previewRelay.") {
        return match method {
            "host.previewRelay.open" if fields.len() == 1 => {
                call_desktop("remotebytes.tunnelOpen", args).await
            }
            "host.previewRelay.close" if fields.len() == 1 => {
                push_desktop("remotebytes.tunnelClose", args);
                Ok(Value::Null)
            }
            "host.previewRelay.send" if fields.len() == 2 => {
                args["data"] = data()?.into();
                call_desktop("remotebytes.tunnelSend", args).await
            }
            _ => Err(invalid()),
        };
    }
    let conn = params["conn"]
        .as_u64()
        .filter(|n| (1..(1 << 53)).contains(n))
        .ok_or_else(invalid)?;
    let mut args = json!({"tab":view,"link":link,"conn":conn});
    match method {
        "host.portTunnel.connect" if fields.len() == 3 => {
            let port = params["port"]
                .as_u64()
                .filter(|n| (1..=65535).contains(n))
                .ok_or_else(invalid)?;
            args["ticket"] = crate::remote::next_id().into();
            push_desktop("remotebytes.portBegin", args.clone());
            let query = json!({"command":{"type":"get_session_ports"}});
            let reply = super::super::desktop_gui::page(ctx, tab, &query)
                .await
                .unwrap_or_default();
            let owned = reply["success"] == true
                && reply["data"].as_array().is_some_and(|rows| {
                    rows.iter().any(|r| {
                        r["ports"]
                            .as_array()
                            .is_some_and(|ports| ports.contains(&json!(port)))
                    })
                });
            args["port"] = json!(owned.then_some(port));
            call_desktop("remotebytes.portDial", args).await
        }
        "host.portTunnel.send" if fields.len() == 3 => {
            args["data"] = data()?.into();
            call_desktop("remotebytes.portSend", args).await
        }
        "host.portTunnel.close" if fields.len() == 2 => {
            push_desktop("remotebytes.portClose", args);
            Ok(Value::Null)
        }
        _ => Err(invalid()),
    }
}
