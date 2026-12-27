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

/// Native tools and the IPC host share one service and one writer lock for
/// the active profile. Registration of a curator is never exposed to pages.
pub(crate) async fn service(profile: &std::path::Path) -> R<Arc<HomeRepo>> {
    let svc = active()
        .filter(|s| s.profile == profile)
        .ok_or_else(denied)?;
    svc.home_repo().await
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
            || !allowed(&ctx, name, op.as_deref())
        {
            return Err(denied());
        }
        let home = service(&self.profile).await?;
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
        let result = home
            .request(channel, request, check, pin)
            .await
            .map_err(fault)?;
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
        let answer = home
            .request(channel, request, check, None)
            .await
            .map_err(fault)?;
        if channel == Channel::Read {
            self.home.peers.relock().insert(peer, (link, binding));
        }
        Ok(answer)
    }

    fn home_changed(&self, event: Value) {
        let Some(home) = self.home.service.get() else {
            return;
        };
        let Some(binding) = event["binding"].as_str() else {
            return;
        };
        let current = home.active_binding();
        if current.as_deref().is_some_and(|id| id != binding) {
            return;
        }
        self.home.pages.relock().retain(|(_, owner), page| {
            if owner.is_some() {
                return true;
            }
            if page.binding != binding {
                return false;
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
            current.is_some()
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
