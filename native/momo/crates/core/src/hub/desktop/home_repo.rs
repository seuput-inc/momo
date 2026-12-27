//! The page supplies a request, never its authority. Web subscriptions are
//! connection-specific and a computer peer must keep the same live link.
use super::{
    Arc, Fault, Handled, IpcContext, Mutex, OnceLock, R, Relock, Services, Value, active, json,
};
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
        if self.home.service.set(home.clone()).is_ok() {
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
        if !request.is_object() || !allowed(&ctx, name, op.as_deref()) {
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

    #[test]
    fn an_owner_window_cannot_be_forged_with_an_id_or_a_delegated_context() {
        let mut ctx = IpcContext {
            caller: Caller {
                key: "w1".into(),
                window: Some(1),
                device_id: None,
                conn_id: None,
                schedule_reservation_id: None,
                native_window: Some(true),
            },
            user_data: Some("profile".into()),
        };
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
