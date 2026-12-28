//! The page supplies a request, never its authority. Web subscriptions are
//! connection-specific and a computer peer must keep the same live link.
use super::{
    Arc, Fault, Handled, IpcContext, Mutex, OnceLock, R, Relock, Services, Value, active, json,
};
use crate::agentctl::service::{self as agents, desktop};
use crate::home_repo::{Channel, Error, HomeRepo};
use crate::remote::devices::host_call;
use crate::web::router;
use std::collections::HashMap;

const CHANGED: &str = "home-repo:changed";

#[derive(Default)]
pub(super) struct State {
    service: OnceLock<Arc<HomeRepo>>,
    // One subscription per page and owner. A new binding replaces the old.
    pages: Mutex<HashMap<(String, Option<String>), Page>>,
    peers: Mutex<HashMap<String, (u64, String)>>,
}

#[derive(Clone)]
struct Page {
    ctx: IpcContext,
    binding: String,
    link: Option<u64>,
}

fn fault(error: Error) -> Fault {
    Fault::new(error.code(), error.code()).marked()
}

/// Fault messages are code-only across all transports. A refused mutation
/// carries its bounded file list in the reply, never in a loggable message.
fn refusal(channel: Channel, error: Error) -> R<Value> {
    if channel != Channel::Read
        && let Some(blocked) = error.blocked()
    {
        return Ok(json!({"error":error.code(),"blocked":blocked}));
    }
    Err(fault(error))
}

fn denied() -> Fault {
    fault(Error::Forbidden)
}

fn allowed(ctx: &IpcContext, channel: &str, op: Option<&str>) -> bool {
    ctx.caller.desktop_window().is_some() || router::allows_home_repo(ctx, channel, op)
}

pub(crate) fn read(ctx: IpcContext, args: Vec<Value>) -> Handled {
    page(ctx, args, Channel::Read)
}
pub(crate) fn manage(ctx: IpcContext, args: Vec<Value>) -> Handled {
    page(ctx, args, Channel::Manage)
}
pub(crate) fn save(ctx: IpcContext, args: Vec<Value>) -> Handled {
    page(ctx, args, Channel::Save)
}

/// The successful native account check carries no peer or page-supplied data.
pub(crate) fn github_authenticated() {
    if let Some(svc) = active()
        && let Some(home) = svc.home.service.get()
    {
        home.github_authenticated();
    }
}

fn page(ctx: IpcContext, args: Vec<Value>, channel: Channel) -> Handled {
    Box::pin(async move {
        let [request]: [Value; 1] = args.try_into().map_err(|_| denied())?;
        let svc = active()
            .filter(|s| ctx.user_data.as_ref() == Some(&s.profile))
            .ok_or_else(denied)?;
        let answer = svc.home_page(ctx, request, channel).await?;
        Ok(Some(answer))
    })
}

impl Services {
    fn home_control(&self) -> R<agents::AgentControl> {
        let control = agents::instance(desktop::PORT)?;
        if !control
            .items()
            .stored_at(&desktop::items_file(&self.profile))
        {
            return Err(denied());
        }
        Ok(control)
    }

    pub(super) fn open_home_repo(self: &Arc<Self>, id: &str) {
        let weak = Arc::downgrade(self);
        let home = HomeRepo::new(
            &self.profile,
            id.to_owned(),
            self.scope.clone(),
            Arc::new(move |event| {
                if let Some(svc) = weak.upgrade() {
                    svc.home_changed(event);
                }
            }),
        );
        self.install_home_repo(home);
    }

    fn install_home_repo(&self, home: Arc<HomeRepo>) {
        if self.home.service.set(home.clone()).is_ok() {
            self.bind_home_sessions(&home);
            if let Ok(control) = self.home_control()
                && let Err(error) = control.connect_home_repo(home.clone(), self.links())
            {
                eprintln!("momo-core: home curator unavailable ({})", error.code());
            }
            // Restoring a large clone must not block launching the app.
            tokio::spawn(async move {
                if let Err(error) = home.start().await {
                    eprintln!(
                        "momo-core: home repository restore failed ({})",
                        error.code()
                    );
                }
            });
        }
    }

    async fn home_repo(&self) -> R<Arc<HomeRepo>> {
        let home = self.home.service.get().ok_or_else(denied)?.clone();
        home.start().await.map_err(fault)?;
        Ok(home)
    }

    fn subscribe_home(
        &self,
        ctx: IpcContext,
        owner: Option<String>,
        binding: String,
        link: Option<u64>,
    ) {
        self.home
            .pages
            .relock()
            .insert((ctx.caller.key.clone(), owner), Page { ctx, binding, link });
    }

    async fn home_page(
        self: &Arc<Self>,
        ctx: IpcContext,
        mut request: Value,
        channel: Channel,
    ) -> R<Value> {
        let name = match channel {
            Channel::Read => "home-repo:read",
            Channel::Manage => "home-repo:manage",
            Channel::Save => "home-repo:save",
        };
        let desktop = ctx.caller.desktop_window().is_some();
        let op = request["op"].as_str().map(str::to_owned);
        if !request.is_object()
            || op.as_deref() == Some("curator")
            || (op.as_deref() == Some("organize")
                && (!desktop || channel != Channel::Manage || request.get("ownerDevice").is_some()))
            || !allowed(&ctx, name, op.as_deref())
        {
            return Err(denied());
        }
        let home = self.home_repo().await?;
        if self.scope.cancelled() {
            return Err(denied());
        }
        if let Some(target) = request.get("ownerDevice") {
            let owner = target
                .as_str()
                .filter(|s| !s.is_empty() && desktop)
                .ok_or_else(denied)?
                .to_owned();
            if owner != home.owner_device() {
                let binding = request["binding"]
                    .as_str()
                    .filter(|b| !b.is_empty())
                    .ok_or_else(denied)?
                    .to_owned();
                let body = request.as_object_mut().ok_or_else(denied)?;
                body.remove("ownerDevice");
                body.remove("binding");
                let links = self.links().ok_or_else(denied)?;
                let link = links
                    .home_repo_link(&owner)
                    .ok_or_else(|| fault(Error::Offline))?;
                let payload = json!({"ownerDevice":owner,"binding":binding,"request":request});
                let reply = match channel {
                    Channel::Read => {
                        host_call::request_in(&links, &owner, "host.homeRepo.read", payload, None)
                            .await
                    }
                    Channel::Manage => {
                        host_call::request_in(&links, &owner, "host.homeRepo.manage", payload, None)
                            .await
                    }
                    Channel::Save => {
                        host_call::request_in(&links, &owner, "host.homeRepo.save", payload, None)
                            .await
                    }
                };
                if self.scope.cancelled() || links.home_repo_link(&owner) != Some(link) {
                    return Err(denied());
                }
                let value = reply.map_err(|err| {
                    let code = serde_json::from_value::<Error>(Value::String(err.message))
                        .unwrap_or(match err.code.as_ref() {
                            "remote_offline" | "remote_timeout" => Error::Offline,
                            _ => Error::Forbidden,
                        });
                    fault(code)
                })?;
                if channel == Channel::Read {
                    self.subscribe_home(ctx, Some(owner), binding, Some(link));
                }
                return Ok(value);
            }
        }
        let pin = if channel == Channel::Manage && op.as_deref() == Some("grant") {
            let peer = request["peer"]
                .as_str()
                .filter(|_| desktop)
                .ok_or_else(denied)?;
            Some(
                self.links()
                    .and_then(|l| l.home_repo_peer_key(peer))
                    .ok_or_else(denied)?,
            )
        } else {
            None
        };
        let check = {
            let ctx = ctx.clone();
            let original = home.active_binding();
            let home = Arc::downgrade(&home);
            let op = op.clone();
            Arc::new(move || {
                allowed(&ctx, name, op.as_deref())
                    && (desktop
                        || op.as_deref() == Some("repositories")
                        || home.upgrade().is_some_and(|h| {
                            h.active_binding() == original && (original.is_none() || h.verified())
                        }))
            })
        };
        let status = desktop && channel == Channel::Read && op.as_deref() == Some("status");
        if status {
            // Also listen while disconnected. Subscribe before reading so an
            // incoming selection cannot slip between the answer and attach.
            self.subscribe_home(
                ctx.clone(),
                None,
                home.active_binding().unwrap_or_default(),
                None,
            );
        }
        let mut result = match home.request(channel, request, check, pin).await {
            Ok(result) => result,
            Err(error) => return refusal(channel, error),
        };
        if status && let Some(repository) = home.pending_repository() {
            result["pendingRepository"] = json!(repository);
        }
        if desktop
            && channel == Channel::Manage
            && matches!(
                op.as_deref(),
                Some("connect" | "create" | "organize" | "disconnect")
            )
            && let Some(links) = self.links()
        {
            links.home_binding_changed();
        }
        if let Some(id) = home.active_binding()
            && op.as_deref() != Some("repositories")
        {
            self.subscribe_home(ctx, None, id, None);
        }
        Ok(result)
    }

    pub(super) async fn peer_home_repo(
        &self,
        peer: String,
        link: u64,
        method: String,
        params: Value,
    ) -> R<Value> {
        let channel = match method.as_str() {
            "host.homeRepo.read" => Channel::Read,
            "host.homeRepo.manage" => Channel::Manage,
            "host.homeRepo.save" => Channel::Save,
            _ => return Err(denied()),
        };
        let home = self.home_repo().await?;
        let binding = home.active_binding().ok_or_else(denied)?;
        let links = self.links().ok_or_else(denied)?;
        let key = links.home_repo_peer_key(&peer).ok_or_else(denied)?;
        let mut request = params["request"].clone();
        let Some(body) = request.as_object_mut() else {
            return Err(denied());
        };
        body.insert("binding".into(), json!(binding));
        let check = {
            let home = home.clone();
            let peer = peer.clone();
            let binding = binding.clone();
            let key = key.clone();
            Arc::new(move || {
                let grant = home.peer_grant(&binding, &key);
                links.allows_home_repo_peer(&peer, link, &method, &params, &binding, &grant)
            })
        };
        if channel == Channel::Manage && request["op"] == "curator" {
            if !check() {
                return Err(denied());
            }
            return self
                .home_control()?
                .home_ballot(&home, peer, binding, request["message"].take(), check)
                .await
                .map_err(fault);
        }
        let answer = match home.request(channel, request, check, None).await {
            Ok(answer) => answer,
            // A save or manage grant alone cannot disclose filenames.
            Err(error) if !home.peer_grant(&binding, &key).read => return Err(fault(error)),
            Err(error) => return refusal(channel, error),
        };
        if channel == Channel::Read {
            self.home.peers.relock().insert(peer, (link, binding));
        }
        Ok(answer)
    }

    fn home_changed(&self, event: Value) {
        let Some(home) = self.home.service.get() else {
            return;
        };
        if event["bindingChanged"] == true {
            // A change of local selection is only an invalidation for our
            // desktop windows. Never send it through a cross-device grant.
            let current = home.active_binding();
            let mut windows = Vec::new();
            self.home.pages.relock().retain(|(_, owner), page| {
                if owner.is_some() {
                    return true;
                }
                if let Some(win) = page.ctx.caller.desktop_window() {
                    windows.push(win);
                    return true;
                }
                current.as_ref() == Some(&page.binding)
            });
            self.home
                .peers
                .relock()
                .retain(|_, (_, binding)| current.as_ref() == Some(binding));
            crate::pages::send(&windows, CHANGED, &event);
            return;
        }
        let Some(binding) = event["binding"].as_str() else {
            return;
        };
        let current = home.active_binding();
        if current.as_deref() != Some(binding) {
            return;
        }
        self.home.pages.relock().retain(|(_, owner), page| {
            if owner.is_some() {
                return true;
            }
            if page.binding != binding {
                return page.ctx.caller.desktop_window().is_some();
            }
            if let Some(win) = page.ctx.caller.desktop_window() {
                crate::pages::send(&[win], CHANGED, &event);
            } else if home.verified()
                && router::allows_home_repo(&page.ctx, CHANGED, None)
                && let Some(id) = page.ctx.caller.conn_id.as_deref()
                && let Ok(bytes) = serde_json::to_vec(&event)
            {
                return router::deliver_connection(id, CHANGED, bytes);
            } else {
                return false;
            }
            true
        });
        let Some(links) = self.links() else {
            return;
        };
        self.home.peers.relock().retain(|peer, (link, id)| {
            if id != binding {
                return false;
            }
            let Some(key) = links.home_repo_peer_key(peer) else {
                return false;
            };
            let grant = home.peer_grant(binding, &key);
            links.send_home_repo_change(peer, *link, binding, &grant, &event)
        });
    }

    pub(super) fn peer_home_changed(&self, owner: &str, notice: &Value) {
        let Some(link) = notice["link"].as_u64() else {
            return;
        };
        if self.links().and_then(|l| l.home_repo_link(owner)) != Some(link) {
            return;
        }
        let mut event = notice["data"].clone();
        if !event.is_object() {
            return;
        }
        event["ownerDevice"] = json!(owner);
        let Some(binding) = event["binding"].as_str() else {
            return;
        };
        let pages = self.home.pages.relock();
        let windows = pages
            .iter()
            .filter(|((_, device), page)| {
                device.as_deref() == Some(owner)
                    && page.link == Some(link)
                    && page.binding == binding
            })
            .filter_map(|(_, page)| page.ctx.caller.desktop_window())
            .collect::<Vec<_>>();
        crate::pages::send(&windows, CHANGED, &event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ipc::Caller;

    fn owner() -> IpcContext {
        IpcContext {
            caller: Caller {
                key: "w1".into(),
                window: Some(1),
                device_id: None,
                conn_id: None,
                schedule_reservation_id: None,
                native_window: Some(true),
            },
            user_data: Some("profile".into()),
        }
    }

    #[tokio::test]
    async fn three_paired_desktops_exchange_local_clones_and_tombstones_once_per_link() {
        use crate::remote::devices::routes::LoopbackNetwork;
        use crate::server::Events;

        let _lock = crate::ipc::TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let mut net = LoopbackNetwork::open(dir.path()).await;
        let server = HomeRepo::test_server(dir.path());
        let [a, b, c] = [0, 1, 2].map(|i| {
            let (events, frames, _) = Events::capture();
            let profile = dir.path().join(&net.ids[i]);
            let home =
                HomeRepo::test_with_remote(&profile, &net.ids[i], &server, Default::default());
            let svc = Services::new(events, profile, json!({}), &frames);
            svc.devices.set(net.devices[i].id).unwrap();
            svc.install_home_repo(home);
            svc
        });
        let manage = async |svc: &Arc<Services>, op: &str| {
            svc.home_page(
                owner(),
                json!({"op":op,"repository":"sample/home"}),
                Channel::Manage,
            )
            .await
            .unwrap()
        };
        let snapshot = async |svc: &Arc<Services>| {
            svc.home_page(owner(), json!({"op":"status"}), Channel::Read)
                .await
                .unwrap()["snapshot"]
                .clone()
        };
        net.connect(1).await;
        net.connect(2).await;
        net.wait_idle().await;
        assert_eq!(net.exchanges(), 2);
        for (op, offline) in [("create", false), ("connect", true)] {
            if offline {
                net.disconnect(2);
            }
            let before = net.exchanges();
            let local = manage(&a, op).await;
            let head = &local["snapshot"]["head"];
            assert!(head.is_string());
            net.wait_idle().await;
            assert_eq!(&snapshot(&b).await["head"], head);
            if offline {
                assert!(snapshot(&c).await.is_null());
                net.connect(2).await;
                net.wait_idle().await;
            }
            assert_eq!(&snapshot(&c).await["head"], head);
            assert_eq!(net.exchanges(), before + 2);
            if offline {
                net.disconnect(2);
            }
            manage(&b, "disconnect").await;
            net.wait_idle().await;
            assert!(snapshot(&a).await.is_null());
            if offline {
                assert_eq!(&snapshot(&c).await["head"], head);
                net.connect(2).await;
                net.wait_idle().await;
            }
            for svc in [&a, &b, &c] {
                assert!(snapshot(svc).await.is_null());
            }
            assert_eq!(net.exchanges(), before + 4);
        }
    }

    #[tokio::test]
    async fn only_a_live_authorized_computer_can_vote_through_the_registered_curator() {
        use crate::hub::desktop::{managed, sessions, web};
        use crate::remote::devices::routes::Loopback;
        use crate::server::Events;
        let _lock = crate::ipc::TEST_LOCK.lock().await;
        crate::server::registry();
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path();
        let (events, frames, rx) = Events::capture();
        let mut wire = Loopback::open(profile, events.clone(), web::peer_request).await;
        let _desktop = sessions::Fixture::new(profile, events.clone(), frames, rx, wire.id);
        let _control = managed::tests::control(profile, profile, &events);
        let svc = active().unwrap();
        let home = HomeRepo::test_with_remote(
            profile,
            &wire.host,
            &HomeRepo::test_server(profile),
            Default::default(),
        );
        svc.install_home_repo(home.clone());
        let mut ctx = owner();
        ctx.user_data = Some(profile.into());
        svc.home_page(
            ctx.clone(),
            json!({"op":"connect","repository":"sample/home"}),
            Channel::Manage,
        )
        .await
        .unwrap();
        let snapshot = svc
            .home_page(ctx.clone(), json!({"op":"status"}), Channel::Read)
            .await
            .unwrap();
        assert!(snapshot["snapshot"]["automation"]["lastSyncAt"].is_number());
        let save = json!({"opId":"private","path":"plans.md","expectedBlob":null,
            "markdown":"token=not-for-the-reply"});
        let expected = json!({"error":"secret_detected",
            "blocked":{"total":1,"files":[{"path":"plans.md","reason":"secret"}]}});
        assert_eq!(
            svc.home_page(ctx.clone(), save.clone(), Channel::Save)
                .await
                .unwrap(),
            expected
        );
        let peer_save =
            json!({"ownerDevice":wire.host,"binding":home.active_binding(),"request":save});
        let denied = wire.request("host.homeRepo.save", peer_save.clone()).await;
        assert_eq!(denied["ok"], false);
        assert!(!denied.to_string().contains("plans.md"));
        for read in [false, true] {
            svc.home_page(
                ctx.clone(),
                json!({"op":"grant","peer":wire.peer,
                "grant":{"read":read,"manage":false,"save":true}}),
                Channel::Manage,
            )
            .await
            .unwrap();
            let refused = wire.request("host.homeRepo.save", peer_save.clone()).await;
            if read {
                assert_eq!(refused["result"], expected);
            } else {
                assert_eq!(refused["ok"], false);
                assert!(!refused.to_string().contains("plans.md"));
            }
            assert!(!refused.to_string().contains("not-for-the-reply"));
            for op in ["status", "health"] {
                let request = json!({"ownerDevice":wire.host,"binding":home.active_binding(),
                    "request":{"op":op}});
                let answer = wire.request("host.homeRepo.read", request).await;
                assert_eq!(answer["ok"], read);
                if !read {
                    assert!(!answer.to_string().contains("pipeline"));
                    continue;
                }
                let pipeline = if op == "status" {
                    &answer["result"]["snapshot"]["automation"]["pipeline"]
                } else {
                    &answer["result"]["pipeline"]
                };
                assert_eq!(pipeline["completedTurns"], 0);
                assert_eq!(pipeline, &snapshot["snapshot"]["automation"]["pipeline"]);
                for id in [&wire.peer, &wire.host] {
                    assert!(!pipeline.to_string().contains(id));
                }
            }
        }
        let round = json!({
            "head":snapshot["snapshot"]["head"],"members":[wire.host,wire.peer],
            "keys":["b".repeat(64)],
        });
        let term = json!({"generation":1,"token":"a".repeat(64),"expires":momo_base::clock::wall_ms()+90_000});
        let host = wire.host.clone();
        let peer = wire.peer.clone();
        let message = |action: &str| {
            json!({"ownerDevice":host,"binding":home.active_binding(),
            "request":{"op":"curator","message":{"action":action,"round":round,"term":term}}})
        };
        let method = "host.homeRepo.manage";
        let vote = message("vote");
        assert_eq!(wire.request(method, vote.clone()).await["ok"], false);
        let grant = |manage| {
            json!({"op":"grant","peer":peer,
            "grant":{"read":true,"manage":manage,"save":false}})
        };
        svc.home_page(ctx.clone(), grant(true), Channel::Manage)
            .await
            .unwrap();
        assert!(
            svc.home_page(ctx.clone(), vote["request"].clone(), Channel::Manage)
                .await
                .is_err()
        );
        let mut stale = vote.clone();
        stale["request"]["message"]["round"]["head"] = json!("0".repeat(40));
        let refused = wire.request(method, stale).await;
        assert_eq!(refused["ok"], false);
        assert!(refused.to_string().contains("revision_conflict"));
        assert!(
            !refused
                .to_string()
                .contains(snapshot["snapshot"]["head"].as_str().unwrap())
        );
        let answer = wire.request(method, vote.clone()).await;
        assert_eq!(answer["ok"], true, "{answer}");
        assert_eq!(answer["result"]["generation"], 1);
        let mut fence = message("fence");
        fence["request"]["message"]["voters"] = round["members"].clone();
        fence["request"]["message"]["publish"] = json!(false);
        assert_eq!(wire.request(method, fence.clone()).await["ok"], true);
        let mut forged = fence.clone();
        forged["request"]["message"]["term"]["token"] = json!("d".repeat(64));
        assert_eq!(wire.request(method, forged).await["ok"], false);
        svc.home_page(ctx, grant(false), Channel::Manage)
            .await
            .unwrap();
        assert_eq!(wire.request(method, fence).await["ok"], false);
    }

    #[test]
    fn an_owner_window_cannot_be_forged_with_an_id_or_a_delegated_context() {
        let mut ctx = owner();
        assert!(allowed(&ctx, "home-repo:manage", Some("connect")));
        ctx.caller.native_window = Some(false);
        for (channel, op) in [
            ("home-repo:manage", Some("connect")),
            ("home-repo:manage", Some("organize")),
            ("home-repo:manage", Some("create")),
            ("home-repo:manage", Some("disconnect")),
            ("home-repo:manage", Some("grant")),
            ("home-repo:read", Some("document")),
            ("home-repo:save", None),
            (CHANGED, None),
        ] {
            assert!(!allowed(&ctx, channel, op));
        }
        ctx.caller.native_window = Some(true);
        ctx.caller.device_id = Some("unpaired".into());
        assert!(!allowed(&ctx, "home-repo:save", None));
        ctx.caller.window = Some(-1);
        ctx.caller.conn_id = Some("invalid".into());
        assert!(!allowed(&ctx, "home-repo:read", Some("status")));
    }
}
