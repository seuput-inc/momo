//! The Preview panel's managed pages opt in at creation. Other clients of the shell
//! can install their own navigation, popup, login and dialog listeners.

use crate::native_sink::{Answer, EventRoute, RequestRoute};
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Panel {
    Web,
    Visual,
}

impl Panel {
    pub(super) fn from_preferences(prefs: &Value) -> Option<Self> {
        match prefs["previewPanel"].as_str()? {
            "web" => Some(Self::Web),
            "visual" => Some(Self::Visual),
            _ => None,
        }
    }
}

/// The core already owns the relay's HTTP(S), credentials and loopback rules.
/// Bound the wait off the CDP reader and the UI thread. A lost or late answer leaves the original host gate in force.
pub(super) async fn web_destination(url: &str) -> Option<Value> {
    core_value("preview.webDestination", json!({"url":url})).await
}

async fn core_value(method: &'static str, params: Value) -> Option<Value> {
    let pending = crate::core_ipc::call_method(method, params).ok()?;
    tokio::task::spawn_blocking(move || pending.wait_for(Duration::from_secs(2)))
        .await
        .ok()?
        .ok()?
}

pub(super) async fn relay_frame(wc: u64, partition: &str, message: &mut Value) -> Option<Value> {
    let mut params = message.take();
    take(&mut params, "wcId");
    params["tab"] = json!(wc);
    params["persistentProfile"] = json!(shell_preview::profiles::profile_of(partition).is_some());
    core_value("preview.relayFrame", params).await
}

pub(crate) fn cdp_message(mut data: Value) -> EventRoute {
    if data.get("binding").is_some() {
        data["tab"] = take(&mut data, "wcId");
        // Queue on this thread in CDP order. There is no recipient if this core or its socket ended.
        let _ = crate::core_ipc::call_method("preview.localRelayEvent", data);
        return EventRoute::Handled;
    }
    if data.get("relayFrame").is_some_and(Value::is_null) {
        return EventRoute::Handled;
    }
    EventRoute::Fallback(data)
}

pub(crate) fn navigate(mut p: Value, answer: Answer) -> RequestRoute {
    let panel = take(&mut p, "panel");
    let destination = take(&mut p, "destination");
    if panel == "web"
        && p["kind"] == "will-frame-navigate"
        && matches!(destination.as_str(), Some("refused" | "web"))
    {
        answer(Ok(json!({"prevent":destination != "web"})));
        return RequestRoute::Handled;
    }
    RequestRoute::Fallback(p, answer)
}

pub(crate) fn window_open(mut p: Value, answer: Answer) -> RequestRoute {
    let panel = take(&mut p, "panel");
    let destination = take(&mut p, "destination");
    if !panel.is_null() && destination == "refused" {
        answer(Ok(json!({"action":"deny"})));
        return RequestRoute::Handled;
    }
    RequestRoute::Fallback(p, answer)
}

pub(crate) fn login(mut p: Value, answer: Answer) -> RequestRoute {
    if take(&mut p, "panel") == "visual" {
        answer(Ok(Value::Null));
        return RequestRoute::Handled;
    }
    RequestRoute::Fallback(p, answer)
}

/// The panel's console consumer is its problems list; it subscribes only to warnings and errors.
pub(crate) fn page_event(mut data: Value) -> EventRoute {
    let panel = take(&mut data, "panel");
    if !panel.is_null()
        && data["name"] == "console-message"
        && matches!(
            data.pointer("/args/0/level").and_then(Value::as_str),
            Some("info" | "debug")
        )
    {
        return EventRoute::Handled;
    }
    EventRoute::Fallback(data)
}

pub(crate) fn download(mut data: Value) -> EventRoute {
    let panel = take(&mut data, "panel");
    let destination = take(&mut data, "destination");
    if panel == "visual" || (panel == "web" && destination == "refused") {
        return EventRoute::Handled;
    }
    EventRoute::Fallback(data)
}

pub(crate) fn dialog(mut p: Value, answer: Answer) -> RequestRoute {
    if take(&mut p, "desktopPanel") == true && p["channel"] == super::dialogs::CHANNEL {
        answer(Ok(json!({"value":null})));
        return RequestRoute::Handled;
    }
    RequestRoute::Fallback(p, answer)
}

fn take(data: &mut Value, field: &str) -> Value {
    data.as_object_mut()
        .and_then(|obj| obj.remove(field))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The synchronous native answer, or the exact request handed back to the host.
    fn route(handler: crate::native_sink::NativeRequest, params: Value) -> Result<Value, Value> {
        let (sent, received) = std::sync::mpsc::channel();
        match handler(
            params,
            Box::new(move |answer| sent.send(answer.unwrap()).unwrap()),
        ) {
            RequestRoute::Handled => Ok(received.try_recv().expect("one native answer")),
            RequestRoute::Fallback(p, _) => Err(p),
        }
    }

    #[test]
    fn managed_web_frame_navigations_consult_node_only_for_live_context_or_a_lost_core() {
        for (panel, kind, dest, expected) in [
            ("web", "will-frame-navigate", "web", Some(false)),
            ("web", "will-frame-navigate", "refused", Some(true)),
            ("web", "will-frame-navigate", "loopback", None),
            ("web", "will-frame-navigate", "unavailable", None),
            ("visual", "will-frame-navigate", "web", None),
            ("web", "will-navigate", "web", None),
        ] {
            let original =
                json!({"wcId":13,"kind":kind,"url":"https://example.org","isMainFrame":false});
            let mut p = original.clone();
            p["panel"] = json!(panel);
            p["destination"] = json!(dest);
            assert_eq!(
                route(navigate, p),
                expected
                    .map(|prevent| json!({"prevent":prevent}))
                    .ok_or(original)
            );
        }
    }

    #[test]
    fn a_suppressed_relay_frame_never_reaches_the_host_socket() {
        assert!(matches!(
            cdp_message(json!({"wcId":8,"relayFrame":null,"attachment":1})),
            EventRoute::Handled
        ));
        for message in [
            json!({"wcId":8,"method":"Target.attachedToTarget","params":{"sessionId":"child"}}),
            json!({"wcId":8,"relayFrame":{"t":"cdpEvent","tabId":8,"method":"Page.loadEventFired"},"attachment":1}),
        ] {
            assert!(
                matches!(cdp_message(message.clone()), EventRoute::Fallback(data) if data == message)
            );
        }
    }

    #[test]
    fn console_events_keep_the_original_args_for_the_panel_and_for_other_listeners() {
        for managed in [true, false] {
            for level in ["info", "debug", "warning", "error"] {
                let original = json!({"wcId":1,"name":"console-message","args":[{"level":level,"message":"text","sourceId":"url","lineNumber":9}]});
                let mut data = original.clone();
                if managed {
                    data["panel"] = json!("web");
                }
                match page_event(data) {
                    EventRoute::Handled => assert!(managed && matches!(level, "info" | "debug")),
                    EventRoute::Fallback(data) => {
                        assert!(!managed || matches!(level, "warning" | "error"));
                        assert_eq!(data, original);
                    }
                }
            }
        }
    }

    #[test]
    fn only_managed_panels_skip_dialogs_auth_and_link_offers_without_a_consumer() {
        let original = json!({"wcId":8,"channel":super::super::dialogs::CHANNEL,"args":[]});
        for desktop in [true, false] {
            let mut p = original.clone();
            p["desktopPanel"] = json!(desktop);
            let expected = if desktop {
                Ok(json!({"value":null}))
            } else {
                Err(original.clone())
            };
            assert_eq!(route(dialog, p), expected);
        }
        for panel in [Value::Null, json!("web"), json!("visual")] {
            let original = json!({"wcId":2,"url":"file:///some-file"});
            let mut p = original.clone();
            p["panel"] = panel.clone();
            assert_eq!(
                route(login, p.clone()),
                if panel == "visual" {
                    Ok(Value::Null)
                } else {
                    Err(original.clone())
                }
            );
            for destination in ["refused", "web", "loopback"] {
                p["destination"] = json!(destination);
                let refused = !panel.is_null() && destination == "refused";
                assert_eq!(
                    route(window_open, p.clone()),
                    if refused {
                        Ok(json!({"action":"deny"}))
                    } else {
                        Err(original.clone())
                    }
                );
                match download(p.clone()) {
                    EventRoute::Handled => assert!(refused || panel == "visual"),
                    EventRoute::Fallback(data) => {
                        assert!(!refused && panel != "visual");
                        assert_eq!(data, original);
                    }
                }
            }
        }
    }
}
