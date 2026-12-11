//! Per-phone notification windows. The first event shows immediately. Followers update the
//! tab's entry and the summary replaces the first banner when the fixed window closes.

use super::push::Urgency;
use momo_base::json::utf16_prefix;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

/// Selected from the host's native_labels.json catalog for the current UI language.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Labels {
    completion: String,
    error: String,
    ask: String,
    finished_one: String,
    finished_other: String,
    failed: String,
    needs_you_one: String,
    needs_you_other: String,
    more: String,
}

pub const WINDOW: std::time::Duration = std::time::Duration::from_secs(4);

#[derive(Deserialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(super) enum Action {
    Notice {
        kind: String,
        tab_id: String,
        title: String,
        body: String,
    },
    Ask {
        tab_id: String,
        request_id: String,
        title: String,
        body: String,
    },
    AskClosed {
        request_id: String,
    },
    Released {
        tab_id: String,
    },
    Seen {
        tab_id: String,
    },
    DropDevice {
        device_id: String,
    },
    Flush {
        device_id: String,
    },
    Dispose,
}

/// Only devices with a current subscription have an entry.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Device {
    #[serde(skip)]
    pub(super) subscription: Option<super::devices::PushSubscription>,
    pub(super) device_id: String,
    pub(super) categories: Vec<String>,
    pub(super) hide_content: bool,
    pub(super) visible: bool,
}

#[derive(Default, Serialize)]
pub(super) struct Effects {
    pub(super) sends: Vec<Send>,
    pub(super) start: Vec<String>,
    pub(super) cancel: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Send {
    #[serde(skip)]
    pub(super) subscription: Option<super::devices::PushSubscription>,
    pub(super) device_id: String,
    pub(super) payload: Value,
    pub(super) options: Options,
}

#[derive(Serialize)]
pub(super) struct Options {
    pub(super) ttl: u32,
    pub(super) urgency: Urgency,
}

impl Effects {
    fn send(&mut self, device: &Device, payload: Value, options: Options) {
        self.sends.push(Send {
            subscription: device.subscription.clone(),
            device_id: device.device_id.clone(),
            payload,
            options,
        });
    }

    fn clear(&mut self, device: &Device, tab_id: &str, badge: usize) {
        self.send(
            device,
            json!({
                "v": 1, "kind": "clear", "title": "", "body": "", "tabId": tab_id,
                "tag": format!("tab:{tab_id}"), "silent": true, "badge": badge,
            }),
            Options {
                ttl: 120,
                urgency: Urgency::Normal,
            },
        );
    }
}

/// Declaration order is summary priority.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum NoticeKind {
    Completion,
    Error,
    Ask,
}

impl NoticeKind {
    fn name(self) -> &'static str {
        match self {
            Self::Completion => "completion",
            Self::Error => "error",
            Self::Ask => "ask",
        }
    }
    fn hidden_title(self, labels: &Labels) -> &str {
        match self {
            Self::Completion => &labels.completion,
            Self::Error => &labels.error,
            Self::Ask => &labels.ask,
        }
    }
    fn options(self) -> Options {
        if self == Self::Ask {
            Options {
                ttl: 21_600,
                urgency: Urgency::High,
            }
        } else {
            Options {
                ttl: 3_600,
                urgency: Urgency::Normal,
            }
        }
    }
}

#[derive(Default)]
struct OpenAsk {
    request_id: String,
    tab_id: String,
    /// A first banner showed this ask; closing the ask may need a silent clear.
    shown: HashSet<String>,
    /// A batch counted this ask; a previous ask's clear must leave its banner up.
    fed: HashSet<String>,
}

struct Entry {
    title: String,
    kind: NoticeKind,
    sequence: u64,
}

/// The same window is filled by the desktop banner sink and by each subscribed phone.
#[derive(Default)]
pub struct BatchEntries {
    entries: HashMap<String, Entry>,
    arrivals: u64,
}

#[derive(Default, Serialize)]
struct Counts {
    finished: usize,
    failed: usize,
    asks: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary<'a> {
    kind: NoticeKind,
    tab_id: &'a str,
    counts: Counts,
    titles: Vec<&'a str>,
}

impl BatchEntries {
    /// Returns true for the first banner. Even if that tab was later seen, the window stays open.
    pub fn record(&mut self, tab: String, title: String, kind: NoticeKind) -> bool {
        self.arrivals += 1;
        let kind = self
            .entries
            .get(&tab)
            .map_or(kind, |old| old.kind.max(kind));
        self.entries.insert(
            tab,
            Entry {
                title,
                kind,
                sequence: self.arrivals,
            },
        );
        self.arrivals == 1
    }

    pub fn forget(&mut self, tab: &str) {
        self.entries.remove(tab);
    }

    pub fn retract(&mut self, tab: &str) {
        if self
            .entries
            .get(tab)
            .is_some_and(|entry| entry.kind == NoticeKind::Ask)
        {
            self.forget(tab);
        }
    }

    pub fn summary(&self) -> Option<Summary<'_>> {
        if self.arrivals < 2 {
            return None;
        }
        let mut ranked: Vec<_> = self.entries.iter().collect();
        ranked.sort_unstable_by_key(|(_, e)| Reverse((e.kind, e.sequence)));
        let &(tab_id, strongest) = ranked.first()?;
        let mut counts = Counts::default();
        for (_, entry) in &ranked {
            match entry.kind {
                NoticeKind::Completion => counts.finished += 1,
                NoticeKind::Error => counts.failed += 1,
                NoticeKind::Ask => counts.asks += 1,
            }
        }
        Some(Summary {
            kind: strongest.kind,
            tab_id,
            counts,
            titles: ranked.iter().map(|(_, e)| e.title.as_str()).collect(),
        })
    }
}

struct Window {
    first_tag: String,
    entries: BatchEntries,
}

#[derive(Default)]
pub(super) struct Batches {
    windows: HashMap<String, Window>,
    asks: Vec<OpenAsk>,
    /// Unretracted first banners by tab and device.
    banners: HashMap<String, HashSet<String>>,
}

struct Notice {
    kind: NoticeKind,
    tab_id: String,
    title: String,
    body: String,
}

fn clip(value: &str, max: usize) -> String {
    // JS /\s+/ includes the BOM and excludes NEXT LINE (U+0085).
    let flat = value
        .split(|c: char| c == '\u{feff}' || (c != '\u{85}' && c.is_whitespace()))
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if flat.encode_utf16().count() <= max {
        flat
    } else {
        format!("{}…", utf16_prefix(&flat, max - 1))
    }
}

impl Batches {
    pub(super) fn apply(
        &mut self,
        action: Action,
        devices: &[Device],
        may_feed: bool,
        labels: &Labels,
    ) -> Effects {
        let mut effects = Effects::default();
        match action {
            Action::Notice {
                kind,
                tab_id,
                title,
                body,
            } if may_feed => {
                let kind = match kind.as_str() {
                    "error" => NoticeKind::Error,
                    "completion" => NoticeKind::Completion,
                    _ => return effects,
                };
                self.feed(
                    Notice {
                        kind,
                        tab_id,
                        title,
                        body,
                    },
                    None,
                    devices,
                    labels,
                    &mut effects,
                );
            }
            Action::Notice { .. } => {}
            Action::Ask {
                tab_id,
                request_id,
                title,
                body,
            } => {
                if !self.asks.iter().any(|ask| ask.request_id == request_id) {
                    let index = self.asks.len();
                    self.asks.push(OpenAsk {
                        tab_id: tab_id.clone(),
                        request_id,
                        ..Default::default()
                    });
                    if may_feed {
                        // Main supplies the fallback question in its active UI language.
                        self.feed(
                            Notice {
                                kind: NoticeKind::Ask,
                                tab_id,
                                title,
                                body,
                            },
                            Some(index),
                            devices,
                            labels,
                            &mut effects,
                        );
                    }
                }
            }
            Action::AskClosed { request_id } => {
                if let Some(index) = self
                    .asks
                    .iter()
                    .position(|ask| ask.request_id == request_id)
                {
                    self.close_ask(index, devices, &mut effects);
                }
            }
            Action::Released { tab_id } => {
                while let Some(index) = self.asks.iter().position(|ask| ask.tab_id == tab_id) {
                    self.close_ask(index, devices, &mut effects);
                }
                self.banners.remove(&tab_id);
            }
            Action::Seen { tab_id } => {
                for window in self.windows.values_mut() {
                    window.entries.forget(&tab_id);
                }
                if let Some(shown) = self.banners.remove(&tab_id) {
                    for ask in self.asks.iter_mut().filter(|ask| ask.tab_id == tab_id) {
                        ask.shown.clear();
                    }
                    for device in devices
                        .iter()
                        .filter(|d| !d.visible && shown.contains(&d.device_id))
                    {
                        effects.clear(device, &tab_id, self.badge());
                    }
                }
            }
            Action::DropDevice { device_id } => {
                if self.windows.remove(&device_id).is_some() {
                    effects.cancel.push(device_id.clone());
                }
                for ask in &mut self.asks {
                    ask.fed.remove(&device_id);
                    ask.shown.remove(&device_id);
                }
                self.banners.retain(|_, shown| {
                    shown.remove(&device_id);
                    !shown.is_empty()
                });
            }
            Action::Flush { device_id } => {
                if let Some(window) = self.windows.remove(&device_id)
                    && let Some(summary) = window.entries.summary()
                    && let Some(device) = devices
                        .iter()
                        .find(|d| d.device_id == device_id && !d.visible)
                {
                    summary.show(
                        device,
                        labels,
                        &window.first_tag,
                        self.badge(),
                        &mut effects,
                    );
                }
            }
            Action::Dispose => {
                effects
                    .cancel
                    .extend(self.windows.drain().map(|(id, _)| id));
                self.asks.clear();
                self.banners.clear();
            }
        }
        effects
    }

    fn badge(&self) -> usize {
        self.asks
            .iter()
            .map(|ask| &ask.tab_id)
            .collect::<HashSet<_>>()
            .len()
    }

    fn feed(
        &mut self,
        notice: Notice,
        ask: Option<usize>,
        devices: &[Device],
        labels: &Labels,
        effects: &mut Effects,
    ) {
        let Notice {
            kind,
            tab_id,
            title,
            body,
        } = notice;
        let title = clip(&title, 120);
        let title = if title.is_empty() {
            "Momo".to_owned()
        } else {
            title
        };
        let body = clip(&body, 240);
        let badge = self.badge();
        for device in devices
            .iter()
            .filter(|d| !d.visible && d.categories.iter().any(|c| c == kind.name()))
        {
            let id = &device.device_id;
            if let Some(index) = ask {
                self.asks[index].fed.insert(id.clone());
            }

            let window = self.windows.entry(id.clone()).or_insert_with(|| Window {
                first_tag: format!("tab:{tab_id}"),
                entries: BatchEntries::default(),
            });
            if !window.entries.record(tab_id.clone(), title.clone(), kind) {
                continue;
            }
            let tag = &window.first_tag;
            effects.send(
                device,
                json!({
                    "v": 1, "kind": kind.name(), "tabId": tab_id, "tag": tag, "badge": badge,
                    "title": if device.hide_content { kind.hidden_title(labels) } else { &title },
                    "body": if device.hide_content { "" } else { &body },
                }),
                kind.options(),
            );
            self.banners
                .entry(tab_id.clone())
                .or_default()
                .insert(id.clone());
            if kind == NoticeKind::Ask {
                for ask in self.asks.iter_mut().filter(|ask| ask.tab_id == tab_id) {
                    ask.shown.insert(id.clone());
                }
            }
            effects.start.push(id.clone());
        }
    }

    fn close_ask(&mut self, index: usize, devices: &[Device], effects: &mut Effects) {
        let ask = self.asks.remove(index);
        let mut cleared = ask.shown;
        let mut tab_still_asks = false;
        for other in self
            .asks
            .iter_mut()
            .filter(|other| other.tab_id == ask.tab_id)
        {
            tab_still_asks = true;
            // The two asks share a tag. If the later one is a silent follower it never
            // showed a banner itself; it inherits the clear when the first ask closes.
            cleared.retain(|id| {
                if other.fed.contains(id) {
                    other.shown.insert(id.clone());
                    false
                } else {
                    true
                }
            });
        }
        if !tab_still_asks {
            for window in self.windows.values_mut() {
                window.entries.retract(&ask.tab_id);
            }
        }
        let badge = self.badge();
        for device in devices {
            if device.visible {
                cleared.remove(&device.device_id);
            } else if cleared.contains(&device.device_id) {
                effects.clear(device, &ask.tab_id, badge);
            }
        }
        // A device that lost its subscription has no banner to clear on a later subscription.
        if let Some(shown) = self.banners.get_mut(&ask.tab_id) {
            shown.retain(|id| !cleared.contains(id));
            if shown.is_empty() {
                self.banners.remove(&ask.tab_id);
            }
        }
    }
}

impl Summary<'_> {
    fn show(
        &self,
        device: &Device,
        labels: &Labels,
        tag: &str,
        badge: usize,
        effects: &mut Effects,
    ) {
        let mut parts = Vec::new();
        for (count, one, many) in [
            (
                self.counts.finished,
                &labels.finished_one,
                &labels.finished_other,
            ),
            (self.counts.failed, &labels.failed, &labels.failed),
            (
                self.counts.asks,
                &labels.needs_you_one,
                &labels.needs_you_other,
            ),
        ] {
            if count > 0 {
                parts.push(
                    if count == 1 { one } else { many }.replace("{count}", &count.to_string()),
                );
            }
        }
        let body = if device.hide_content {
            String::new()
        } else {
            let shown = self.titles.len().min(3);
            let list = self.titles[..shown].join(", ");
            if self.titles.len() > shown {
                // Fill count first so a tab title containing a placeholder stays literal.
                labels
                    .more
                    .replace("{count}", &(self.titles.len() - shown).to_string())
                    .replace("{list}", &list)
            } else {
                list
            }
        };
        let mut payload = json!({
            "v": 1, "kind": "batch", "title": parts.join(" · "), "body": body,
            "silent": true, "tag": tag, "badge": badge,
        });
        if self.titles.len() == 1 {
            payload["tabId"] = json!(self.tab_id);
        }
        effects.send(device, payload, self.kind.options());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_ask_in_the_same_window_inherits_the_first_banners_clear() {
        let labels: Labels = serde_json::from_value(json!({
            "completion":"", "error":"", "ask":"", "finishedOne":"", "finishedOther":"",
            "failed":"", "needsYouOne":"", "needsYouOther":"", "more":""
        }))
        .unwrap();
        let devices = [Device {
            subscription: None,
            device_id: "phone".into(),
            categories: vec!["ask".into()],
            hide_content: false,
            visible: false,
        }];
        let mut batches = Batches::default();
        let mut step = |action| batches.apply(action, &devices, true, &labels).sends;
        let ask = |id: &str| Action::Ask {
            tab_id: "tab".into(),
            request_id: id.into(),
            title: "Task".into(),
            body: "Proceed?".into(),
        };
        let close = |id: &str| Action::AskClosed {
            request_id: id.into(),
        };
        assert_eq!(step(ask("first"))[0].payload["kind"], "ask");
        assert!(step(ask("second")).is_empty());
        assert!(step(close("first")).is_empty());
        let sends = step(close("second"));
        assert_eq!(sends.len(), 1);
        assert_eq!(sends[0].payload["kind"], "clear");
        assert_eq!(sends[0].payload["badge"], 0);
        assert!(
            step(Action::Flush {
                device_id: "phone".into()
            })
            .is_empty()
        );
    }

    #[test]
    fn the_body_orders_by_kind_and_latest_event_and_the_click_uses_the_first() {
        let mut entries = BatchEntries::default();
        for (name, kind) in [
            ("old failure", NoticeKind::Error),
            ("ask", NoticeKind::Ask),
            ("new failure", NoticeKind::Error),
            ("done", NoticeKind::Completion),
        ] {
            entries.record(name.to_owned(), name.to_owned(), kind);
        }
        assert_eq!(
            json!(entries.summary()),
            json!({
                "kind": "ask", "tabId": "ask",
                "counts": { "finished": 1, "failed": 2, "asks": 1 },
                "titles": ["ask", "new failure", "old failure", "done"]
            })
        );
        assert!(BatchEntries::default().summary().is_none());
    }
}
