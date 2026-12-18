use crate::registry::Identity;
use serde_json::Value;
use tokio::sync::watch;

#[derive(Default)]
pub struct Pending {
    request: Option<String>,
    frame: Option<String>,
    url: Option<String>,
    /// A full main-frame commit on a managed web page, waiting for its title at load stop.
    visit: Option<String>,
}
pub struct Failure {
    pub error: String,
    pub url: String,
}
impl Pending {
    pub(super) fn committed(&mut self, panel: Option<super::routing::Panel>, url: &str) {
        self.visit = (panel == Some(super::routing::Panel::Web)).then(|| url.to_owned());
    }

    pub(super) fn stopped_visit(&mut self, failed: bool) -> Option<String> {
        self.visit.take().filter(|_| !failed)
    }

    pub fn observe(&mut self, method: &str, params: &Value, root: Option<&str>) -> Option<Failure> {
        match method {
            "Network.requestWillBeSent"
                if params["type"].as_str() == Some("Document")
                    && params["frameId"].as_str() == root
                    && root.is_some() =>
            {
                self.request = params["requestId"].as_str().map(str::to_owned);
                self.frame = params["frameId"].as_str().map(str::to_owned);
                self.url = params
                    .pointer("/request/url")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                None
            }
            "Network.loadingFailed"
                if params["requestId"].as_str() == self.request.as_deref()
                    && self.request.is_some()
                    && self.frame.as_deref() == root =>
            {
                self.request = None;
                Some(Failure {
                    error: params["errorText"].as_str()?.to_owned(),
                    url: self.url.take()?,
                })
            }
            "Network.loadingFinished"
                if params["requestId"].as_str() == self.request.as_deref() =>
            {
                self.request = None;
                self.url = None;
                None
            }
            _ => None,
        }
    }
}

/// Numbers a page's loads. A `Page.navigate` reply arrives after later operations already ran, so only the newest
/// load's reply may speak for the page: an older one failing is that load being replaced, not the page failing.
#[derive(Default)]
pub struct Loads {
    number: u64,
    paused: watch::Sender<Option<(String, Identity)>>,
}
impl Loads {
    pub fn begin(&mut self) -> u64 {
        self.cancel_gates();
        self.number += 1;
        self.number
    }
    pub fn is_current(&self, load: u64) -> bool {
        self.number == load
    }

    pub(super) fn gate(&self) -> Gate {
        Gate(self.paused.subscribe())
    }

    /// Close the old channel, including for a policy task still waiting for its pause.
    /// No decision can cross a host load, a root commit or a root detach.
    pub(super) fn cancel_gates(&mut self) {
        self.paused = watch::channel(None).0;
    }

    /// A child changes the surface generation, but the same root Fetch request
    /// is still paused. Never bridge a generation lost for any other reason.
    pub(super) fn invalidate(&mut self, change: FrameChange, before: Identity, after: Identity) {
        match change {
            FrameChange::Root => return self.cancel_gates(),
            FrameChange::Loading => return,
            FrameChange::Child => {}
        }
        self.paused.send_if_modified(|pause| {
            if let Some((_, identity)) = pause
                && *identity == before
            {
                *identity = after;
                return true;
            }
            false
        });
    }

    /// Only the primary session's root document. The policy task can run ahead of this
    /// ordered stream, including one or more frameStartedLoading events for its own request.
    pub(super) fn observe(&self, change: RootRequest<'_>, identity: Identity) {
        let pause = match change {
            RootRequest::Start => None,
            RootRequest::Paused(id) => Some((id.to_owned(), identity)),
        };
        self.paused.send_replace(pause);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FrameChange {
    Child,
    Root,
    Loading,
}

impl FrameChange {
    pub(super) fn decode(
        method: &str,
        params: &Value,
        primary: bool,
        root: Option<&str>,
    ) -> Option<Self> {
        let is_root = primary && root.is_some() && params["frameId"].as_str() == root;
        match method {
            "Page.frameNavigated" if primary && params.pointer("/frame/parentId").is_none() => {
                Some(Self::Root)
            }
            "Page.frameDetached" if is_root => Some(Self::Root),
            "Page.frameNavigated" | "Page.frameDetached" => Some(Self::Child),
            "Page.frameStartedLoading" if is_root => Some(Self::Loading),
            _ => None,
        }
    }
}

pub(super) enum RootRequest<'a> {
    Start,
    Paused(&'a str),
}

impl<'a> RootRequest<'a> {
    pub(super) fn decode(method: &str, params: &'a Value) -> Option<Self> {
        match method {
            "Fetch.requestPaused" if params["resourceType"] == "Document" => {
                Some(Self::Paused(params["requestId"].as_str()?))
            }
            "Page.frameStartedNavigating" => Some(Self::Start),
            "Network.requestWillBeSent" if params["type"] == "Document" => Some(Self::Start),
            _ => None,
        }
    }
}

/// A root request must pass policy against the exact document seen at its Fetch pause.
/// A new host load can supersede it even before Chromium reports the next navigation.
pub(super) struct Gate(watch::Receiver<Option<(String, Identity)>>);

impl Gate {
    /// The browser service's existing policy deadline bounds this wait and the authorization together.
    pub(super) async fn wait(&mut self, request: &str) -> Option<Identity> {
        let pause = self
            .0
            .wait_for(|pause| pause.as_ref().is_some_and(|(id, _)| id == request))
            .await
            .ok()?;
        Some(pause.as_ref()?.1)
    }

    // The caller holds the loads lock across this read and the registry check.
    pub(super) fn current(&self, request: &str) -> Option<Identity> {
        self.0.has_changed().ok()?;
        let pause = self.0.borrow();
        let (id, identity) = pause.as_ref()?;
        (id == request).then_some(*identity)
    }
}

pub enum Admission {
    Report,
    Duplicate,
    Superseded,
}

/// Decides under the document's lock whether a load failure speaks for the page now. `load` is set for the failure
/// a `Page.navigate` reply carries: once a newer load has begun it is that load being replaced, not the page failing.
pub fn admit(
    loads: &Loads,
    last_failure: &mut Option<(u64, String)>,
    generation: u64,
    loading: bool,
    message: &str,
    load: Option<u64>,
) -> Admission {
    if load.is_some_and(|load| !loads.is_current(load)) {
        return Admission::Superseded;
    }
    // The host clears a reported error when the page starts loading again. Only a page that is still stopped
    // has the earlier report in force; one that started loading since needs the failure again.
    let duplicate = !loading
        && last_failure
            .as_ref()
            .is_some_and(|(epoch, error)| *epoch == generation && error == message);
    if duplicate {
        return Admission::Duplicate;
    }
    *last_failure = Some((generation, message.to_owned()));
    Admission::Report
}

/// Whether a `Page.navigate` with these parameters replaces the root document's load: it names no frame, or the root.
pub fn replaces_main_load(params: &Value, root: Option<&str>) -> bool {
    params["frameId"]
        .as_str()
        .is_none_or(|frame| Some(frame) == root)
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pause(loads: &Loads, id: &str, identity: Identity) {
        let params = json!({"resourceType":"Document","requestId":id,"networkId":"chain",
                "request":{"url":"https://site.invalid/"}});
        let event = RootRequest::decode("Fetch.requestPaused", &params).unwrap();
        loads.observe(event, identity);
    }

    #[tokio::test(start_paused = true)]
    async fn child_changes_preserve_only_the_current_root_pause_until_root_replacement() {
        let mut registry = crate::registry::Registry::default();
        registry.create_view(1, 2).unwrap();
        let mut identity = registry.invalidate(2).unwrap();
        let mut loads = Loads::default();
        for (method, params, primary) in [
            (
                "Page.frameNavigated",
                json!({"frame":{"id":"child","parentId":"root"}}),
                true,
            ),
            ("Page.frameDetached", json!({"frameId":"child"}), true),
            (
                "Page.frameNavigated",
                json!({"frame":{"id":"child"}}),
                false,
            ),
            ("Page.frameDetached", json!({"frameId":"root"}), false),
        ] {
            let child = FrameChange::decode(method, &params, primary, Some("root")).unwrap();
            assert_eq!(child, FrameChange::Child);
            pause(&loads, "fetch", identity);
            let mut gate = loads.gate();
            assert_eq!(gate.wait("fetch").await, Some(identity));
            let next = registry.invalidate(2).unwrap();
            loads.invalidate(child, identity, next);
            assert!(!registry.current(identity));
            assert_eq!(gate.current("fetch"), Some(next));
            // Policy may also subscribe after the child has already gone away.
            let mut late = loads.gate();
            assert_eq!(
                tokio::time::timeout(std::time::Duration::from_secs(2), late.wait("fetch"))
                    .await
                    .unwrap(),
                Some(next)
            );
            identity = next;
        }
        for (method, params) in [
            ("Page.frameNavigated", json!({"frame":{"id":"new-root"}})),
            ("Page.frameDetached", json!({"frameId":"root"})),
        ] {
            let root = FrameChange::decode(method, &params, true, Some("root")).unwrap();
            assert_eq!(root, FrameChange::Root);
            pause(&loads, "fetch", identity);
            let mut gate = loads.gate();
            assert_eq!(gate.wait("fetch").await, Some(identity));
            let next = registry.invalidate(2).unwrap();
            loads.invalidate(root, identity, next);
            assert_eq!(gate.current("fetch"), None);
            identity = next;
        }
    }

    #[tokio::test]
    async fn a_child_cannot_revalidate_a_stale_root_pause() {
        let mut registry = crate::registry::Registry::default();
        registry.create_view(1, 2).unwrap();
        let mut loads = Loads::default();
        let first = registry.invalidate(2).unwrap();
        pause(&loads, "old", first);
        let mut gate = loads.gate();
        assert_eq!(gate.wait("old").await, Some(first));
        let replaced = registry.invalidate(2).unwrap();
        loads.invalidate(
            FrameChange::Child,
            replaced,
            registry.invalidate(2).unwrap(),
        );
        assert!(!registry.current(gate.current("old").unwrap()));
    }

    #[tokio::test(start_paused = true)]
    async fn policy_that_overtakes_two_loading_starts_uses_the_generation_at_its_pause() {
        let mut registry = crate::registry::Registry::default();
        registry.create_view(1, 2).unwrap();
        let mut loads = Loads::default();
        loads.begin();
        let first = registry.invalidate(2).unwrap();
        let mut gate = loads.gate();
        let mut waiting = std::pin::pin!(gate.wait("fetch"));
        tokio::select! {
            biased;
            _ = &mut waiting => panic!("policy ran before the observer saw this pause"),
            _ = std::future::ready(()) => {}
        }
        let second = registry.invalidate(2).unwrap();
        assert!(!registry.current(first));
        pause(&loads, "fetch", second);
        let observed = waiting.await.unwrap();
        assert_eq!(observed, second);
        assert!(registry.current(observed));
        registry.invalidate(2).unwrap();
        assert!(!registry.current(observed));
    }

    #[tokio::test(start_paused = true)]
    async fn another_load_or_document_revokes_both_waiting_and_answered_gates() {
        let identity = Identity {
            wc: 2,
            win: None,
            generation: 1,
        };
        for new_load in [false, true] {
            let mut loads = Loads::default();
            let mut waiting = loads.gate();
            pause(&loads, "earlier", identity);
            let mut answered = loads.gate();
            assert_eq!(answered.wait("earlier").await, Some(identity));
            assert!(answered.current("earlier").is_some());
            if new_load {
                loads.begin();
            } else {
                loads.cancel_gates();
            }
            pause(&loads, "later", identity);
            assert_eq!(waiting.wait("later").await, None);
            assert!(answered.current("earlier").is_none());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_redirect_or_same_url_navigation_needs_its_own_fetch_decision() {
        let identity = Identity {
            wc: 2,
            win: None,
            generation: 1,
        };
        let loads = Loads::default();
        pause(&loads, "first", identity);
        let mut first = loads.gate();
        assert_eq!(first.wait("first").await, Some(identity));
        // A redirect can retain the network id and even the URL.
        pause(&loads, "second", identity);
        assert!(first.current("first").is_none());
        let mut second = loads.gate();
        assert_eq!(second.wait("second").await, Some(identity));
        assert!(
            RootRequest::decode(
                "Fetch.requestPaused",
                &json!({"resourceType":"Image","requestId":"image"}),
            )
            .is_none()
        );
        assert!(second.current("second").is_some());
        loads.observe(
            RootRequest::decode(
                "Page.frameStartedNavigating",
                &json!({"url":"https://site.invalid/"}),
            )
            .unwrap(),
            identity,
        );
        assert!(second.current("second").is_none());
    }

    #[test]
    fn history_takes_the_latest_web_commit_once_at_stop_and_drops_a_failed_load() {
        use super::super::routing::Panel;

        let mut pending = Pending::default();
        for panel in [None, Some(Panel::Visual)] {
            pending.committed(panel, "https://example.org/");
            assert!(pending.stopped_visit(false).is_none());
        }
        pending.committed(Some(Panel::Web), "https://first.example/");
        pending.committed(Some(Panel::Web), "https://last.example/");
        assert_eq!(
            pending.stopped_visit(false).as_deref(),
            Some("https://last.example/")
        );
        assert!(pending.stopped_visit(false).is_none());
        pending.committed(Some(Panel::Web), "https://failed.example/");
        assert!(pending.stopped_visit(true).is_none());
        assert!(pending.stopped_visit(false).is_none());
    }

    #[test]
    fn subresource_and_superseded_failures_cannot_fail_the_current_document() {
        let mut pending = Pending::default();
        for (id, url) in [
            ("old", "https://old.invalid"),
            ("new", "https://new.invalid"),
        ] {
            pending.observe(
                "Network.requestWillBeSent",
                &json!({"type":"Document","frameId":"root","requestId":id,"request":{"url":url}}),
                Some("root"),
            );
        }
        assert!(
            pending
                .observe(
                    "Network.loadingFailed",
                    &json!({"requestId":"image","errorText":"net::ERR_FAILED"}),
                    Some("root")
                )
                .is_none()
        );
        assert!(
            pending
                .observe(
                    "Network.loadingFailed",
                    &json!({"requestId":"old","errorText":"net::ERR_ABORTED"}),
                    Some("root")
                )
                .is_none()
        );
        let error = pending
            .observe(
                "Network.loadingFailed",
                &json!({"requestId":"new","errorText":"net::ERR_NAME_NOT_RESOLVED"}),
                Some("root"),
            )
            .unwrap();
        assert_eq!(error.url, "https://new.invalid");
        assert_eq!(error.error, "net::ERR_NAME_NOT_RESOLVED");
    }
    #[test]
    fn a_replaced_loads_failed_reply_cannot_fail_the_page() {
        let mut loads = Loads::default();
        let mut last = None;
        let stopped = loads.begin();
        assert!(matches!(
            admit(
                &loads,
                &mut last,
                3,
                true,
                "net::ERR_ABORTED",
                Some(stopped)
            ),
            Admission::Report
        ));
        let replacement = loads.begin();
        last = None;
        assert!(matches!(
            admit(
                &loads,
                &mut last,
                3,
                true,
                "net::ERR_ABORTED",
                Some(stopped)
            ),
            Admission::Superseded
        ));
        assert!(last.is_none());
        assert!(matches!(
            admit(
                &loads,
                &mut last,
                3,
                true,
                "net::ERR_EMPTY_RESPONSE",
                Some(replacement)
            ),
            Admission::Report
        ));
        assert!(matches!(
            admit(&loads, &mut last, 3, false, "net::ERR_EMPTY_RESPONSE", None),
            Admission::Duplicate
        ));
        assert!(matches!(
            admit(&loads, &mut last, 3, true, "net::ERR_EMPTY_RESPONSE", None),
            Admission::Report
        ));
    }
    #[test]
    fn only_a_root_navigation_replaces_the_pending_load() {
        assert!(replaces_main_load(
            &json!({"url":"https://a.invalid"}),
            Some("root")
        ));
        assert!(replaces_main_load(
            &json!({"url":"https://a.invalid","frameId":"root"}),
            Some("root")
        ));
        assert!(!replaces_main_load(
            &json!({"url":"https://a.invalid","frameId":"child"}),
            Some("root")
        ));
    }
    #[test]
    fn failing_child_frame_does_not_replace_the_main_navigation() {
        let mut pending = Pending::default();
        pending.observe("Network.requestWillBeSent",&json!({"type":"Document","frameId":"child","requestId":"child-request","request":{"url":"https://child.invalid"}}),Some("root"));
        assert!(
            pending
                .observe(
                    "Network.loadingFailed",
                    &json!({"requestId":"child-request","errorText":"net::ERR_FAILED"}),
                    Some("root")
                )
                .is_none()
        );
    }
}
