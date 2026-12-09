//! What a host tells its devices of itself beyond its hello, held by the link's client (was `RemoteDevices`'
//! `#readRemoteOpened`, `#readWebLink` and their events in `src/main/remote/devices.ts`): the tabs its sessions opened on
//! paired devices (`host.remoteOpened`) and its Mobile web address (`host.mobileWeb.changed`). Both are read as the link
//! comes up (an older host does not know the methods) and told to main with the client's state while it is online
//! (`remote.client.state` `remoteOpened`, `webUrl`), which `RemoteDevices`' `#hostView` reads.

use serde_json::{Map, Value};

/// The tabs the host's windows hold on a paired device that its sessions opened changed (`REMOTE_OPENED_EVENT`,
/// app-protocol.ts); `sessions.remoteOpened {}` answers the same list.
pub const REMOTE_OPENED_EVENT: &str = "host.remoteOpened";
pub const REMOTE_OPENED_METHOD: &str = "sessions.remoteOpened";
/// The host's Mobile web address changed (`MOBILE_WEB_LINK_EVENT`); `host.mobileWeb.link {}` answers it.
pub const MOBILE_WEB_LINK_EVENT: &str = "host.mobileWeb.changed";
pub const MOBILE_WEB_LINK_METHOD: &str = "host.mobileWeb.link";

/// Which of the two a frame or a read tells of.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    RemoteOpened,
    WebLink,
}

impl Part {
    pub fn of_event(event: &str) -> Option<Part> {
        match event {
            REMOTE_OPENED_EVENT => Some(Part::RemoteOpened),
            MOBILE_WEB_LINK_EVENT => Some(Part::WebLink),
            _ => None,
        }
    }

    pub fn method(self) -> &'static str {
        match self {
            Part::RemoteOpened => REMOTE_OPENED_METHOD,
            Part::WebLink => MOBILE_WEB_LINK_METHOD,
        }
    }
}

/// The host's view as its client holds it; empty while the link is down.
#[derive(Default)]
pub struct HostView {
    pub remote_opened: Option<Vec<Value>>,
    pub web_url: Option<String>,
}

impl HostView {
    /// Takes what the host told (`data`); true when it changed. A malformed reply changes nothing; `me` is this
    /// computer's device id, whose tabs are marked `here`.
    pub fn take(&mut self, part: Part, data: &Value, me: &str) -> bool {
        match part {
            Part::RemoteOpened => {
                let Some(tabs) = remote_opened(data, me) else {
                    return false;
                };
                if self.remote_opened.as_ref() == Some(&tabs) {
                    return false;
                }
                self.remote_opened = Some(tabs);
                true
            }
            Part::WebLink => {
                let Some(url) = web_link(data) else {
                    return false;
                };
                if self.web_url == url {
                    return false;
                }
                self.web_url = url;
                true
            }
        }
    }
}

/// `{ tabs }` (`RemoteOpenedReply`): each tab that reads as a `RemoteOpenedTab` (`RemoteOpenedTabSchema`, the rest of
/// its fields kept as sent), one this computer holds marked `here` (its own word for it is dropped). None: no list.
fn remote_opened(data: &Value, me: &str) -> Option<Vec<Value>> {
    let tabs = data.get("tabs")?.as_array()?;
    Some(
        tabs.iter()
            .filter_map(Value::as_object)
            .filter(|tab| is_tab(tab))
            .map(|tab| {
                let mut tab = tab.clone();
                tab.remove("here");
                if tab.get("device").and_then(Value::as_str) == Some(me) {
                    tab.insert("here".into(), Value::Bool(true));
                }
                Value::Object(tab)
            })
            .collect(),
    )
}

fn is_tab(tab: &Map<String, Value>) -> bool {
    let text = |key: &str| tab.get(key).and_then(Value::as_str);
    let filled = |key: &str| text(key).is_some_and(|value| !value.is_empty());
    ["tabId", "device", "sessionPath", "openedBySession"]
        .into_iter()
        .all(filled)
        && text("cwd").is_some()
        && text("status").is_some()
        && matches!(text("kind"), Some("agent" | "chat"))
}

/// `{ url }` (`MobileWebLinkReply`): an `https://` address, or null while the host serves no phones. None: malformed.
fn web_link(data: &Value) -> Option<Option<String>> {
    match data.as_object()?.get("url")? {
        Value::Null => Some(None),
        Value::String(url) if url.starts_with("https://") && url::Url::parse(url).is_ok() => {
            Some(Some(url.clone()))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tab(device: &str) -> Value {
        json!({
            "tabId": "t1", "device": device, "sessionPath": "/s.jsonl", "cwd": "/w", "kind": "agent",
            "openedBySession": "/o.jsonl", "status": "idle", "title": "kept",
        })
    }

    #[test]
    fn marks_this_computers_tabs_here_and_drops_malformed_ones() {
        let mut view = HostView::default();
        let mut claimed = tab("other");
        claimed["here"] = json!(true);
        let mut chatless = tab("me");
        chatless["kind"] = json!("shell");
        let data = json!({"tabs": [tab("me"), claimed, chatless, {"tabId": ""}, 3]});
        assert!(view.take(Part::RemoteOpened, &data, "me"));
        let tabs = view.remote_opened.clone().unwrap();
        assert_eq!(tabs.len(), 2);
        assert_eq!(tabs[0]["here"], json!(true));
        assert_eq!(tabs[0]["title"], json!("kept"));
        assert!(tabs[1].get("here").is_none());
        assert!(!view.take(Part::RemoteOpened, &data, "me"), "the same list");
        assert!(!view.take(Part::RemoteOpened, &json!({"tabs": 1}), "me"));
        assert_eq!(view.remote_opened, Some(tabs));
    }

    #[test]
    fn keeps_only_an_https_address_or_none() {
        let mut view = HostView::default();
        let url = "https://studio.tail1234.ts.net:8443";
        assert!(view.take(Part::WebLink, &json!({"url": url}), "me"));
        assert!(!view.take(Part::WebLink, &json!({"url": url}), "me"));
        assert!(!view.take(Part::WebLink, &json!({"url": "http://studio:47831"}), "me"));
        assert!(!view.take(Part::WebLink, &json!({"url": "https://"}), "me"));
        assert!(!view.take(Part::WebLink, &json!({}), "me"));
        assert_eq!(view.web_url.as_deref(), Some(url));
        assert!(view.take(Part::WebLink, &json!({"url": null}), "me"));
        assert_eq!(view.web_url, None);
    }

    #[test]
    fn names_its_events_and_methods() {
        assert_eq!(
            Part::of_event(REMOTE_OPENED_EVENT),
            Some(Part::RemoteOpened)
        );
        assert_eq!(Part::of_event(MOBILE_WEB_LINK_EVENT), Some(Part::WebLink));
        assert_eq!(Part::of_event("tab.event"), None);
        assert_eq!(Part::WebLink.method(), MOBILE_WEB_LINK_METHOD);
    }
}
