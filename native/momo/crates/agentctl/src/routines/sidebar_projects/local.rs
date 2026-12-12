//! The app's one list. Page IPC, host calls, the initial sync and index refreshes all
//! serialize here. Only session-index facts and window/device fan-out belong to main.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde::Deserialize;
use serde_json::{Value, json};

use super::list::{Catalog, Folders, Inputs, List, Roots, refuse_foreign};
use crate::ipc::IpcContext;
use crate::prefs::{self, sidebar::layout};
use crate::profiles::{Profiles, Release};
use crate::relock::Relock;
use crate::server::{Events, Fault, Registry, Reply, at_once, on_pool};

const KEY: &str = "sidebarProjects";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Open {
    user_data: PathBuf,
    file: String,
    roots: Roots,
    list: List,
    #[serde(skip)]
    publish: Option<fn(&Events, &Value)>,
}

struct Service {
    events: Events,
    open: Open,
    catalog: Catalog,
    ordinary: std::collections::HashSet<String>,
    layout: Option<Value>,
    foreign: Vec<String>,
}

type Shared = Arc<tokio::sync::Mutex<Service>>;
static LIVE: Mutex<Option<(Events, Shared)>> = Mutex::new(None);

fn attach(open: Open, events: Events) {
    let mut slot = LIVE.relock();
    if slot
        .as_ref()
        .is_some_and(|(owner, _)| owner.same_output(&events))
    {
        return;
    }
    let service = Service {
        events: events.clone(),
        open,
        catalog: Catalog::default(),
        ordinary: Default::default(),
        layout: None,
        foreign: vec![],
    };
    *slot = Some((events, Arc::new(tokio::sync::Mutex::new(service))));
}

/// Start the shared list before a renderer can ask for a catalog.
pub fn start_desktop(
    events: Events,
    user_data: PathBuf,
    file: String,
    chats: Vec<String>,
    bots_root: Option<String>,
    publish: fn(&Events, &Value),
) -> Result<(), Fault> {
    let list = prefs::get(&file, KEY)?
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    attach(
        Open {
            user_data,
            file,
            roots: Roots { chats, bots_root },
            list,
            publish: Some(publish),
        },
        events,
    );
    Ok(())
}

fn live() -> Result<Shared, Fault> {
    LIVE.relock()
        .as_ref()
        .filter(|(events, _)| events.same_output(events))
        .map(|(_, service)| service.clone())
        .ok_or_else(|| {
            Fault::new(
                "sidebar_projects_unavailable",
                "The sidebar's project list is not available yet",
            )
        })
}

/// Copy the ownership map before waiting on the session index. An index refresh
/// can itself schedule a sidebar read and must never wait on its own lock.
pub async fn worktrees() -> Result<std::collections::BTreeMap<String, String>, Fault> {
    Ok(live()?.lock().await.open.list.worktrees.clone())
}

/// A committed profile mutation uses the same serialized refresh and event as a
/// change of ownership from the sidebar.
pub async fn profiles_changed() -> Result<(), Fault> {
    run(
        live()?.lock_owned().await,
        json!({"action":"profilesChanged"}),
    )
    .await?;
    crate::sessions::ipc::owner_changed();
    Ok(())
}

fn needs_catalog(request: &Value) -> bool {
    request["action"] == "layout"
        || (request["action"] == "get" && request["registeredOnly"] != true)
}

pub(super) async fn page(ctx: IpcContext, request: Value) -> Result<Value, Fault> {
    let service = live()?;
    let mut service = service.lock_owned().await;
    if needs_catalog(&request) {
        let rows = crate::sessions::ipc::list_known(ctx)
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        service.catalog = serde_json::from_value(rows).unwrap_or_default();
    }
    run(service, request).await
}

// Directory checks, canonicalization, preference and profile files are synchronous. Keep
// them off the runtime's workers while allowing the shared git cache to do async reads.
async fn run(
    mut service: tokio::sync::OwnedMutexGuard<Service>,
    request: Value,
) -> Result<Value, Fault> {
    let runtime = tokio::runtime::Handle::current();
    on_pool(
        move || runtime.block_on(service.command(request)),
        "sidebar projects panicked",
    )
    .await?
}

impl Service {
    fn sight(&self) -> Result<layout::Sight, Fault> {
        let list = &self.open.list;
        let mut sessions = vec![];
        for row in self.catalog.sessions.iter().flatten() {
            let mut parsed: layout::Row =
                serde_json::from_value(row.clone()).map_err(Fault::invalid_params)?;
            parsed.chat = row["kind"] == "chat" || self.open.roots.chat(&parsed.cwd);
            sessions.push(parsed);
        }
        Ok(layout::Sight {
            projects: list.paths(),
            removed: list.removed.clone(),
            worktrees: list.worktrees.clone().into_iter().collect(),
            sessions,
        })
    }

    async fn command(&mut self, request: Value) -> Result<Value, Fault> {
        let file = &self.open.file;
        let profiles = Profiles::new(&self.open.user_data);
        let mut changed = false;
        let mut released = None;
        let mut applied = Value::Null;
        if request["action"] == "layout" {
            if self.catalog.sessions.is_none() {
                return Err(Fault::new(
                    "sessions_unavailable",
                    "The host session list is unavailable",
                ));
            }
            applied = json!(
                layout::update(file, &self.sight()?, &request["change"], "host")
                    .map_err(Fault::marked)?
            );
        } else if needs_catalog(&request)
            || request["action"] == "add"
            || request["action"] == "remove"
        {
            let folders = Folders::probe(
                &self.open.list,
                &request,
                &self.catalog,
                &self.open.roots,
                &mut self.ordinary,
            )
            .await;
            let pins = prefs::get(file, "sidebar")?.unwrap_or_default();
            let pinned: Vec<String> = pins["pinnedGroups"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|key| key.as_str().map(str::to_owned))
                .collect();
            let next = self
                .open
                .list
                .clone()
                .transition(
                    &request,
                    &Inputs {
                        roots: &self.open.roots,
                        catalog: &self.catalog,
                        folders: &folders,
                        now: crate::clock::wall_ms() as f64,
                        pinned: &pinned,
                        foreign: &self.foreign,
                    },
                )
                .map_err(Fault::marked)?;
            if let Some(path) = next.claim
                && let Ok(view) = profiles.view(std::slice::from_ref(&path), &Default::default())
            {
                refuse_foreign(&path, &view.foreign).map_err(Fault::marked)?;
            }
            if let Some(path) = next.remove {
                released = Some(
                    profiles
                        .release(&[path], Release::Active)
                        .map_err(Fault::marked)?,
                );
            }
            if next.list != self.open.list {
                prefs::update(file, KEY, |_| Some(json!(next.list)))?;
                self.open.list = next.list;
                changed = true;
                if !next.ended.is_empty() {
                    released = profiles.release(&next.ended, Release::Ended).ok();
                }
            }
        }
        let list = &self.open.list;
        if let Ok(mut view) = profiles.view(&list.paths(), &list.worktrees) {
            view.foreign.sort();
            changed |= view.foreign != self.foreign || request["action"] == "profilesChanged";
            self.foreign = view.foreign;
        }
        if changed || needs_catalog(&request) || request["action"] == "layoutChanged" {
            let next = layout::layout(file, &self.sight()?)?;
            changed |= self.layout.as_ref() != Some(&next);
            self.layout = Some(next);
        }
        let mut state = json!(list);
        if let Some(root) = &self.open.roots.bots_root {
            state["botsRoot"] = json!(root);
        }
        if !self.foreign.is_empty() {
            state["foreign"] = json!(self.foreign);
        }
        if let Some(layout) = &self.layout {
            state["layout"] = layout.clone();
        }
        let profiles = released.filter(|r| !r.released.is_empty()).map(|r| r.state);
        if changed && let Some(publish) = self.open.publish {
            publish(&self.events, &state);
        }
        if changed || !applied["change"].is_null() || profiles.is_some() {
            self.events.send(
                "sidebarProjects.changed",
                &json!({
                    "state": changed.then_some(&state),
                    "profiles": profiles,
                    "prefs": !applied["change"].is_null(),
                    "log": applied["log"],
                }),
            );
        }
        Ok(state)
    }
}

#[derive(Deserialize)]
struct Command {
    request: Value,
    catalog: Option<Catalog>,
}

/// A caller with its own stores (the parity fixtures) supplies facts instead of touching
/// the live application's folders or preferences. Only the proposed transition comes back.
#[derive(Deserialize)]
struct Snapshot {
    list: List,
    roots: Roots,
    catalog: Catalog,
    folders: Folders,
    pinned: Vec<String>,
    foreign: Vec<String>,
    now: f64,
    request: Value,
}

pub fn register(registry: &mut Registry) {
    registry.add("sidebarProjects.attach", |call| {
        at_once(call.params().and_then(|open| {
            attach(open, call.events);
            Reply::json(&())
        }))
    });
    registry.add("sidebarProjects.command", |call| {
        Box::pin(async move {
            let Command { request, catalog } = call.params()?;
            let request = match request["action"].as_str() {
                Some("profilesChanged" | "layoutChanged") => request,
                _ => super::request(&request)?,
            };
            let mut service = live()?.lock_owned().await;
            if needs_catalog(&request) {
                service.catalog = catalog.unwrap_or_default();
            }
            Reply::json(&run(service, request).await?)
        })
    });
    registry.add("sidebarProjects.plan", |call| {
        Box::pin(async move {
            let s: Snapshot = call.params()?;
            on_pool(
                move || {
                    Reply::json(
                        &s.list
                            .transition(
                                &s.request,
                                &Inputs {
                                    roots: &s.roots,
                                    catalog: &s.catalog,
                                    folders: &s.folders,
                                    pinned: &s.pinned,
                                    foreign: &s.foreign,
                                    now: s.now,
                                },
                            )
                            .map_err(Fault::marked)?,
                    )
                },
                "sidebar project transition panicked",
            )
            .await?
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routines::ipc::ipc_sidebar_projects_command;

    #[tokio::test]
    async fn page_and_host_share_persistence_and_profile_ownership() {
        let _serial = crate::TEST_LOCK.lock().await;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("prefs.json").to_string_lossy().into_owned();
        let (events, _output, mut pushes) = Events::capture();
        let ctx = IpcContext {
            caller: serde_json::from_value(json!({"key":"w1","window":1})).unwrap(),
            user_data: Some(dir.path().to_owned()),
        };
        let folder = dir.path().join("project").to_string_lossy().into_owned();
        attach(
            Open {
                user_data: dir.path().to_owned(),
                file: file.clone(),
                roots: Roots::default(),
                list: List::default(),
                publish: None,
            },
            events,
        );
        let add = json!({"action":"add","path":folder});
        let listed = ipc_sidebar_projects_command(ctx.clone(), vec![add.clone()])
            .await
            .unwrap()
            .unwrap();
        assert_eq!(listed["projects"][0]["path"], folder);
        let push = pushes.recv().await.unwrap();
        let frame: Value = serde_json::from_slice(push.parts().0).unwrap();
        assert_eq!(frame["event"], "sidebarProjects.changed");
        assert_eq!(frame["data"]["state"], listed);
        let saved = prefs::get(&file, KEY).unwrap().unwrap();
        assert_eq!(saved["projects"], listed["projects"]);
        assert!(saved.get("layout").is_none());

        let profiles = Profiles::new(dir.path());
        let (_, other) = profiles.create("Other").unwrap();
        profiles.switch(&other).unwrap();
        let read = json!({"action":"get","registeredOnly":true});
        let view = ipc_sidebar_projects_command(ctx.clone(), vec![read])
            .await
            .unwrap()
            .unwrap();
        assert_eq!(view["foreign"], json!([folder]));
        let remove = json!({"action":"remove","path":folder});
        for request in [add, remove.clone()] {
            assert_eq!(
                ipc_sidebar_projects_command(ctx.clone(), vec![request])
                    .await
                    .unwrap_err()
                    .code,
                "profile_project_foreign"
            );
        }
        assert_eq!(prefs::get(&file, KEY).unwrap().unwrap(), saved);
        profiles.switch("default").unwrap();
        let service = live().unwrap();
        profiles_changed().await.unwrap();
        let after = run(service.lock_owned().await, remove).await.unwrap();
        assert_eq!(after["removed"], json!([folder]));
        assert_eq!(after["projects"], json!([]));
        assert!(
            profiles
                .state()
                .unwrap()
                .profiles
                .iter()
                .all(|p| p.projects.is_empty())
        );
        *LIVE.relock() = None;
        prefs::flush(std::time::Duration::from_secs(2));
    }
}
