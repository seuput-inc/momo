//! Regression tests for memory sync (`memsync`) covering legacy-key / captured project collisions, per-project
//! isolation across pull/push/conclusions, phase isolation against older hosts, and fail-closed transient errors.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};
use tokio::net::TcpListener;

use crate::aimemory::client::{
    CODE_AMBIGUOUS_PROJECT, CODE_CONFLICT, CODE_NOT_FOUND, CODE_REFUSED, CODE_UNPROCESSABLE,
    Server, ambiguous_project, classify_http_error,
};
use crate::fs::disk::make_temp_dir;
use crate::http::test_support::read_request;
use crate::server::{Fault, Registry};

use super::{SkippedKey, remember_skipped};

#[derive(Clone)]
struct StoredPage {
    workspace: String,
    project: String,
    path: String,
    title: String,
    kind: String,
    tier: String,
    body: String,
    tags: Vec<String>,
    pinned: bool,
    origin: Option<String>,
    expires_at: Option<String>,
    id: String,
    updated_at: String,
}

#[derive(Clone)]
struct StoredConclusion {
    workspace: String,
    project: String,
    id: String,
    session_id: String,
    title: String,
    body: String,
    at: String,
    origin: Option<String>,
}

struct MockMemoryState {
    pages: BTreeMap<(String, String, String), StoredPage>,
    identities: HashMap<(String, String), String>,
    ambiguous: HashSet<(String, String)>,
    no_coordinate_route: bool,
    fail_read_once: HashSet<String>,
    fail_write_once: HashSet<String>,
    native: Vec<StoredConclusion>,
    synced: Vec<StoredConclusion>,
    writes: Vec<(String, String)>,
    database: String,
    tick: u64,
    version: u64,
}

impl MockMemoryState {
    fn new(database: &str) -> Self {
        Self {
            pages: BTreeMap::new(),
            identities: HashMap::new(),
            ambiguous: HashSet::new(),
            no_coordinate_route: false,
            fail_read_once: HashSet::new(),
            fail_write_once: HashSet::new(),
            native: Vec::new(),
            synced: Vec::new(),
            writes: Vec::new(),
            database: database.to_owned(),
            tick: 0,
            version: 0,
        }
    }

    fn next_time(&mut self) -> String {
        self.tick += 1;
        format!("2026-10-20T00:00:{:02}.000Z", self.tick)
    }

    fn put_page(&mut self, project: &str, path: &str, body: &str) {
        let at = self.next_time();
        self.put_page_at(project, path, body, &at, None);
    }

    fn put_page_at(
        &mut self,
        project: &str,
        path: &str,
        body: &str,
        updated_at: &str,
        expires_at: Option<&str>,
    ) {
        self.version += 1;
        self.pages.insert(
            ("default".to_owned(), project.to_owned(), path.to_owned()),
            StoredPage {
                workspace: "default".to_owned(),
                project: project.to_owned(),
                path: path.to_owned(),
                title: path.to_owned(),
                kind: "decision".to_owned(),
                tier: "semantic".to_owned(),
                body: body.to_owned(),
                tags: Vec::new(),
                pinned: false,
                origin: None,
                expires_at: expires_at.map(str::to_owned),
                id: format!("v{}", self.version),
                updated_at: updated_at.to_owned(),
            },
        );
    }

    /// Simulates `ai-memory rename-project`: updates the project name on pages and conclusions WITHOUT modifying any
    /// page's `updated_at` or any conclusion's `seq`.
    fn rename_project_preserving_timestamps(&mut self, from: &str, to: &str) {
        self.ambiguous
            .remove(&("default".to_owned(), from.to_owned()));
        let moved_pages: Vec<StoredPage> = self
            .pages
            .values()
            .filter(|p| p.workspace == "default" && p.project == from)
            .cloned()
            .collect();
        for mut page in moved_pages {
            self.pages
                .remove(&(page.workspace.clone(), from.to_owned(), page.path.clone()));
            page.project = to.to_owned();
            self.pages.insert(
                (
                    page.workspace.clone(),
                    page.project.clone(),
                    page.path.clone(),
                ),
                page,
            );
        }
        for row in &mut self.native {
            if row.workspace == "default" && row.project == from {
                row.project = to.to_owned();
            }
        }
        for row in &mut self.synced {
            if row.workspace == "default" && row.project == from {
                row.project = to.to_owned();
            }
        }
    }

    /// Removes a repository project (and clears any ambiguity on its legacy basename key) without touching other
    /// projects' timestamps or conclusion seqs.
    fn remove_repository_project(&mut self, project: &str, cleared_ambiguous: &str) {
        self.identities
            .remove(&("default".to_owned(), project.to_owned()));
        self.pages
            .retain(|(ws, p, _), _| !(ws == "default" && p == project));
        self.ambiguous
            .remove(&("default".to_owned(), cleared_ambiguous.to_owned()));
    }

    fn capture(&mut self, project: &str, id: &str, body: &str) {
        let at = self.next_time();
        self.native.push(StoredConclusion {
            workspace: "default".to_owned(),
            project: project.to_owned(),
            id: id.to_owned(),
            session_id: format!("s-{id}"),
            title: format!("Session {id}"),
            body: body.to_owned(),
            at,
            origin: None,
        });
    }

    fn ambiguous_error(workspace: &str, project: &str) -> Value {
        json!({
            "error": format!(
                "project '{project}' is ambiguous in workspace '{workspace}': \
                 it is the name of project '{project}' and the legacy key of project 'org-{project}' \
                 (owns repository github.com/org/{project})"
            )
        })
    }

    fn resolve_write_target(
        &mut self,
        workspace: &str,
        project: &str,
        identity: Option<&str>,
    ) -> Result<String, Value> {
        if let Some(identity) = identity.filter(|id| !id.is_empty()) {
            if let Some((_, existing)) = self
                .identities
                .iter()
                .find(|((ws, _), held)| ws == workspace && held.as_str() == identity)
                .map(|(k, _)| k.clone())
            {
                return Ok(existing);
            }
            let path_name = identity.split('/').skip(1).collect::<Vec<_>>().join("-");
            let target = if path_name.is_empty() {
                project.to_owned()
            } else {
                path_name
            };
            self.identities
                .insert((workspace.to_owned(), target.clone()), identity.to_owned());
            return Ok(target);
        }
        if self
            .ambiguous
            .contains(&(workspace.to_owned(), project.to_owned()))
        {
            return Err(Self::ambiguous_error(workspace, project));
        }
        // Match real `ai-memory` `create_explicit_scope_guarded`: when no exact-name row holds `project` and a
        // single repository owner's canonical or legacy key equals `project`, resolve into that owner instead of
        // minting a colliding twin row.
        let has_exact = self
            .pages
            .keys()
            .any(|(ws, p, _)| ws == workspace && p == project)
            || self
                .identities
                .contains_key(&(workspace.to_owned(), project.to_owned()));
        if !has_exact {
            let mut key_owners: Vec<String> = self
                .identities
                .iter()
                .filter_map(|((ws, owner_name), identity)| {
                    if ws != workspace {
                        return None;
                    }
                    let mut segs = identity.split('/').filter(|s| !s.is_empty());
                    let _host = segs.next();
                    let rest: Vec<&str> = segs.collect();
                    let canonical = rest.join("-");
                    let legacy = rest.last().copied().unwrap_or("");
                    (canonical == project || legacy == project).then(|| owner_name.clone())
                })
                .collect();
            if key_owners.len() == 1 {
                return Ok(key_owners.pop().unwrap());
            }
        }
        Ok(project.to_owned())
    }

    fn handle(&mut self, method: &str, raw_path: &str, body: &Value) -> (u16, Value) {
        let (path, query) = raw_path.split_once('?').unwrap_or((raw_path, ""));
        match (method, path) {
            ("GET", "/api/v1/projects") => {
                let mut seen: BTreeMap<(String, String), Option<String>> = BTreeMap::new();
                for (ws, proj, _) in self.pages.keys() {
                    seen.entry((ws.clone(), proj.clone())).or_insert(None);
                }
                for (ws, proj) in &self.ambiguous {
                    seen.entry((ws.clone(), proj.clone())).or_insert(None);
                }
                for ((ws, proj), id) in &self.identities {
                    seen.insert((ws.clone(), proj.clone()), Some(id.clone()));
                }
                let list: Vec<Value> = seen
                    .into_iter()
                    .map(|((ws, proj), identity)| {
                        let count = self
                            .pages
                            .keys()
                            .filter(|(w, p, _)| w == &ws && p == &proj)
                            .count();
                        let mut row = json!({
                            "workspace_name": ws,
                            "project_name": proj,
                            "page_count": count,
                            "last_updated": "2026-10-20T00:00:00Z",
                            "project_id": format!("id-{proj}"),
                        });
                        if let Some(identity) = identity {
                            row["identity"] = json!(identity);
                            row["identity_source"] = json!("git_remote");
                        }
                        row
                    })
                    .collect();
                (200, Value::Array(list))
            }
            ("GET", "/admin/project-coordinate") => {
                if self.no_coordinate_route {
                    return (404, json!({ "error": "not found" }));
                }
                let mut ws = "default";
                let mut proj = "";
                for pair in query.split('&') {
                    if let Some((k, v)) = pair.split_once('=') {
                        match k {
                            "workspace" => ws = v,
                            "project" => proj = v,
                            _ => {}
                        }
                    }
                }
                let status = if self.ambiguous.contains(&(ws.to_owned(), proj.to_owned())) {
                    "ambiguous"
                } else {
                    "exact"
                };
                (200, json!({ "status": status }))
            }
            ("GET", p) if p.starts_with("/api/v1/workspaces/") => {
                let rest = p.strip_prefix("/api/v1/workspaces/").unwrap();
                let Some((ws, rest)) = rest.split_once("/projects/") else {
                    return (404, json!({ "error": "not found" }));
                };
                let Some((proj, tail)) = rest.split_once("/pages") else {
                    return (404, json!({ "error": "not found" }));
                };
                if self.ambiguous.contains(&(ws.to_owned(), proj.to_owned())) {
                    return (400, Self::ambiguous_error(ws, proj));
                }
                let resolved_proj = self
                    .resolve_write_target(ws, proj, None)
                    .unwrap_or_else(|_| proj.to_owned());
                if tail.is_empty() {
                    let list: Vec<Value> = self
                        .pages
                        .values()
                        .filter(|page| page.workspace == ws && page.project == resolved_proj)
                        .map(|page| {
                            json!({
                                "path": page.path,
                                "title": page.title,
                                "kind": page.kind,
                                "tier": page.tier,
                                "updated_at": page.updated_at,
                            })
                        })
                        .collect();
                    return (200, Value::Array(list));
                }
                let page_path = tail.trim_start_matches('/');
                if self.fail_read_once.remove(page_path) {
                    return (500, json!({ "error": "Memory answered 500" }));
                }
                let Some(page) =
                    self.pages
                        .get(&(ws.to_owned(), resolved_proj, page_path.to_owned()))
                else {
                    return (404, json!({ "error": "page not found" }));
                };
                let mut frontmatter = serde_json::Map::new();
                if let Some(origin) = &page.origin {
                    frontmatter.insert("origin_device".to_owned(), json!(origin));
                }
                if let Some(expires_at) = &page.expires_at {
                    frontmatter.insert("expires_at".to_owned(), json!(expires_at));
                }
                (
                    200,
                    json!({
                        "id": page.id,
                        "workspace": page.workspace,
                        "project": page.project,
                        "path": page.path,
                        "title": page.title,
                        "kind": page.kind,
                        "tier": page.tier,
                        "pinned": page.pinned,
                        "updated_at": page.updated_at,
                        "body_markdown": page.body,
                        "tags": page.tags,
                        "frontmatter": Value::Object(frontmatter),
                    }),
                )
            }
            ("POST", "/admin/write-page") => {
                let ws = body["workspace"].as_str().unwrap_or("default");
                let proj = body["project"].as_str().unwrap_or("");
                let page_path = body["path"].as_str().unwrap_or("");
                if self.fail_write_once.remove(page_path) {
                    return (500, json!({ "error": "Memory answered 500" }));
                }
                let target = match self.resolve_write_target(ws, proj, body["identity"].as_str()) {
                    Ok(target) => target,
                    Err(err) => return (400, err),
                };
                let key = (ws.to_owned(), target.clone(), page_path.to_owned());
                let existing = self.pages.get(&key);
                if body["create_only"].as_bool() == Some(true) && existing.is_some() {
                    return (409, json!({ "error": "precondition failed" }));
                }
                if let Some(expected) = body["expected_page_id"].as_str()
                    && existing.map(|p| p.id.as_str()) != Some(expected)
                {
                    return (409, json!({ "error": "precondition failed" }));
                }
                self.version += 1;
                let at = self.next_time();
                self.writes.push((target.clone(), page_path.to_owned()));
                self.pages.insert(
                    key,
                    StoredPage {
                        workspace: ws.to_owned(),
                        project: target,
                        path: page_path.to_owned(),
                        title: body["title"].as_str().unwrap_or(page_path).to_owned(),
                        kind: body["kind"].as_str().unwrap_or("decision").to_owned(),
                        tier: body["tier"].as_str().unwrap_or("semantic").to_owned(),
                        body: body["body"].as_str().unwrap_or("").to_owned(),
                        tags: body["tags"]
                            .as_array()
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|v| v.as_str().map(str::to_owned))
                                    .collect()
                            })
                            .unwrap_or_default(),
                        pinned: body["pinned"].as_bool().unwrap_or(false),
                        origin: body["origin_device"].as_str().map(str::to_owned),
                        expires_at: body["expires_at"].as_str().map(str::to_owned),
                        id: format!("v{}", self.version),
                        updated_at: at,
                    },
                );
                (200, json!({ "ok": true }))
            }
            ("GET", "/admin/conclusions") => {
                let mut source = "native";
                let mut after = 0_usize;
                let mut limit = 200_usize;
                for pair in query.split('&') {
                    if let Some((k, v)) = pair.split_once('=') {
                        match k {
                            "source" => source = v,
                            "after" => after = v.parse().unwrap_or(0),
                            "limit" => limit = v.parse().unwrap_or(200),
                            _ => {}
                        }
                    }
                }
                let list = if source == "synced" {
                    &self.synced
                } else {
                    &self.native
                };
                let all: Vec<Value> = list
                    .iter()
                    .enumerate()
                    .map(|(idx, row)| {
                        let mut item = json!({
                            "seq": idx + 1,
                            "workspace": row.workspace,
                            "project": row.project,
                            "id": row.id,
                            "session_id": row.session_id,
                            "title": row.title,
                            "body": row.body,
                            "created_at": row.at,
                        });
                        if let Some(origin) = &row.origin {
                            item["origin_device"] = json!(origin);
                        }
                        item
                    })
                    .collect();
                let filtered: Vec<Value> = all
                    .into_iter()
                    .filter(|row| row["seq"].as_u64().unwrap_or(0) as usize > after)
                    .collect();
                let page: Vec<Value> = filtered.iter().take(limit).cloned().collect();
                let next = page
                    .last()
                    .and_then(|row| row["seq"].as_u64())
                    .unwrap_or(after as u64);
                let more = filtered.len() > page.len();
                (
                    200,
                    json!({
                        "conclusions": page,
                        "next": next,
                        "more": more,
                        "store": self.database,
                        "last": list.len(),
                    }),
                )
            }
            ("POST", "/admin/write-conclusions") => {
                let ws = body["workspace"].as_str().unwrap_or("default");
                let proj = body["project"].as_str().unwrap_or("");
                let origin = body["origin_device"].as_str().unwrap_or("").to_owned();
                let target = match self.resolve_write_target(ws, proj, body["identity"].as_str()) {
                    Ok(target) => target,
                    Err(err) => return (400, err),
                };
                let mut results = Vec::new();
                for item in body["conclusions"].as_array().into_iter().flatten() {
                    let id = item["id"].as_str().unwrap_or("").to_owned();
                    let body_text = item["body"].as_str().unwrap_or("").to_owned();
                    if body_text.trim().is_empty() {
                        results.push(json!({ "id": id, "status": "skipped" }));
                        continue;
                    }
                    let held = self.synced.iter().any(|row| {
                        row.workspace == ws
                            && row.project == target
                            && row.origin.as_deref() == Some(origin.as_str())
                            && row.id == id
                    });
                    if held {
                        results.push(json!({ "id": id, "status": "same" }));
                        continue;
                    }
                    self.synced.push(StoredConclusion {
                        workspace: ws.to_owned(),
                        project: target.clone(),
                        id: id.clone(),
                        session_id: item["session_id"].as_str().unwrap_or("").to_owned(),
                        title: item["title"].as_str().unwrap_or("").to_owned(),
                        body: body_text,
                        at: item["created_at"].as_str().unwrap_or("").to_owned(),
                        origin: Some(origin.clone()),
                    });
                    results.push(json!({ "id": id, "status": "written" }));
                }
                (200, json!({ "results": results }))
            }
            _ => (
                404,
                json!({ "error": format!("unhandled {method} {raw_path}") }),
            ),
        }
    }
}

struct MockMemoryServer {
    server: Server,
    state: Arc<Mutex<MockMemoryState>>,
}

impl MockMemoryServer {
    async fn start(state: MockMemoryState) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let state = Arc::new(Mutex::new(state));
        let bg = Arc::clone(&state);
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let state = Arc::clone(&bg);
                tokio::spawn(async move {
                    let request = read_request(&mut socket).await;
                    let end = request
                        .windows(4)
                        .position(|window| window == b"\r\n\r\n")
                        .unwrap();
                    let head = String::from_utf8_lossy(&request[..end]);
                    let mut parts = head.lines().next().unwrap().split(' ');
                    let method = parts.next().unwrap().to_owned();
                    let raw_path = parts.next().unwrap().to_owned();
                    let body: Value =
                        serde_json::from_slice(&request[end + 4..]).unwrap_or(Value::Null);
                    let (status, reply) = state.lock().unwrap().handle(&method, &raw_path, &body);
                    let payload = reply.to_string();
                    let response = format!(
                        "HTTP/1.1 {status} Status\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{payload}",
                        payload.len()
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        Self {
            server: Server {
                url: Some(url),
                data_dir: None,
            },
            state,
        }
    }

    fn server_json(&self) -> Value {
        json!({ "url": self.server.url, "dataDir": Value::Null })
    }
}

struct SyncHarness {
    lines: BufReader<ReadHalf<DuplexStream>>,
    write: WriteHalf<DuplexStream>,
    id: u64,
    sync_id: u64,
    state_file: PathBuf,
    dir: PathBuf,
    device: MockMemoryServer,
    host: MockMemoryServer,
    fail_host_pull: Option<Value>,
    logs: Vec<(String, Value)>,
    pull_sinces: Vec<Value>,
    conclusion_pull_sinces: Vec<Value>,
}

impl SyncHarness {
    async fn start(sync_id: u64, device: MockMemoryState, host: MockMemoryState) -> Self {
        let dir = make_temp_dir(&format!("momo-memsync-test-{sync_id}-")).unwrap();
        let state_file = dir.join("sync.json");
        let (client, server) = tokio::io::duplex(1 << 20);
        let (server_read, server_write) = tokio::io::split(server);
        let mut registry = Registry::default();
        super::register(&mut registry);
        tokio::spawn(crate::server::serve(server_read, server_write, registry));
        let (client_read, write) = tokio::io::split(client);
        let mut harness = Self {
            lines: BufReader::new(client_read),
            write,
            id: 0,
            sync_id,
            state_file,
            dir,
            device: MockMemoryServer::start(device).await,
            host: MockMemoryServer::start(host).await,
            fail_host_pull: None,
            logs: Vec::new(),
            pull_sinces: Vec::new(),
            conclusion_pull_sinces: Vec::new(),
        };
        assert_eq!(harness.next().await["event"], "ready");
        harness
    }

    /// The next frame main hears, past the disk-full list every main connection hears.
    async fn next(&mut self) -> Value {
        loop {
            let mut line = String::new();
            tokio::time::timeout(Duration::from_secs(30), self.lines.read_line(&mut line))
                .await
                .expect("memsync core did not respond within 30s")
                .unwrap();
            let frame = serde_json::from_str(&line).unwrap();
            if !momo_base::disk::full::is_state(&frame) {
                return frame;
            }
        }
    }

    async fn send(&mut self, frame: Value) {
        self.write
            .write_all(format!("{frame}\n").as_bytes())
            .await
            .unwrap();
    }

    async fn answer_ask(&mut self, call: u64, result: Value) {
        self.id += 1;
        self.send(json!({
            "id": self.id,
            "method": "memsync.answer",
            "params": { "call": call, "result": result },
        }))
        .await;
    }

    /// Runs one `memsync.sync` round against the mock host and returns its JSON result (`null` or report object).
    async fn sync(&mut self) -> Value {
        self.id += 1;
        let target_id = self.id;
        self.send(json!({
            "id": target_id,
            "method": "memsync.sync",
            "params": {
                "sync": self.sync_id,
                "testLink": true,
                "stateFile": self.state_file,
                "started": false,
                "host": "host-peer",
            },
        }))
        .await;
        // Pending host-side RPC calls (`memsync.serve*`) mapped from their core request id to the `memsync.ask` call id.
        let mut pending_host_calls: HashMap<u64, u64> = HashMap::new();
        loop {
            let frame = self.next().await;
            if frame["id"] == json!(target_id) {
                assert_eq!(frame["ok"], true, "memsync.sync failed: {frame}");
                return frame["result"].clone();
            }
            if let Some(resp_id) = frame["id"].as_u64()
                && let Some(ask_call) = pending_host_calls.remove(&resp_id)
            {
                let answer = if frame["ok"] == json!(true) {
                    json!({ "result": frame["result"] })
                } else {
                    json!({ "error": frame["error"] })
                };
                self.answer_ask(ask_call, answer).await;
                continue;
            }
            if frame["event"] == "memsync.log" {
                let data = &frame["data"];
                self.logs.push((
                    data["message"].as_str().unwrap_or("").to_owned(),
                    data["details"].clone(),
                ));
                continue;
            }
            if frame["event"] == "memsync.ask" {
                let data = &frame["data"];
                let call = data["call"].as_u64().unwrap();
                match data["kind"].as_str().unwrap() {
                    "state" => {
                        self.answer_ask(
                            call,
                            json!({
                                "server": self.device.server_json(),
                                "self": "device-peer",
                                "hosts": ["host-peer"],
                                "now": 1_792_540_800_000_i64,
                            }),
                        )
                        .await;
                    }
                    "redact" => {
                        self.answer_ask(call, data["texts"].clone()).await;
                    }
                    "request" => {
                        let method = data["method"].as_str().unwrap();
                        if method == "host.memory.pull" {
                            self.pull_sinces.push(data["params"]["since"].clone());
                        } else if method == "host.memory.conclusions.pull" {
                            self.conclusion_pull_sinces
                                .push(data["params"]["since"].clone());
                        }
                        if method == "host.memory.pull"
                            && let Some(err) = &self.fail_host_pull
                        {
                            self.answer_ask(call, json!({ "error": err })).await;
                            continue;
                        }
                        let core_method = match method {
                            "host.memory.pull" => "memsync.servePull",
                            "host.memory.push" => "memsync.servePush",
                            "host.memory.conclusions.pull" => "memsync.serveConclusionPull",
                            "host.memory.conclusions.push" => "memsync.serveConclusionPush",
                            other => panic!("unexpected link method {other}"),
                        };
                        self.id += 1;
                        let req_id = self.id;
                        pending_host_calls.insert(req_id, call);
                        self.send(json!({
                            "id": req_id,
                            "method": core_method,
                            "params": {
                                "server": self.host.server_json(),
                                "self": "host-peer",
                                "peer": "device-peer",
                                "params": data["params"],
                            },
                        }))
                        .await;
                    }
                    other => panic!("unexpected memsync ask {other}"),
                }
            }
        }
    }

    /// Simulates an app restart: disposes the current sync instance and starts a fresh one pointing at the same
    /// persisted `sync.json` file on disk and the same mock memory servers.
    async fn restart(&mut self, new_sync_id: u64) {
        self.id += 1;
        let dispose_id = self.id;
        self.send(json!({
            "id": dispose_id,
            "method": "memsync.dispose",
            "params": { "sync": self.sync_id },
        }))
        .await;
        loop {
            let frame = self.next().await;
            if frame["id"] == json!(dispose_id) {
                break;
            }
        }
        self.sync_id = new_sync_id;
    }

    async fn dispose(mut self) {
        self.id += 1;
        let dispose_id = self.id;
        self.send(json!({
            "id": dispose_id,
            "method": "memsync.dispose",
            "params": { "sync": self.sync_id },
        }))
        .await;
        loop {
            let frame = self.next().await;
            if frame["id"] == json!(dispose_id) {
                break;
            }
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn ambiguous_project_classifier_distinguishes_ambiguity_from_transient_errors() {
    assert_eq!(
        classify_http_error(
            400,
            "project 'legacy-proj' is ambiguous in workspace 'default': it is the name of project 'legacy-proj' and the legacy key of project 'org-legacy-proj'"
        ),
        CODE_AMBIGUOUS_PROJECT
    );
    assert_eq!(
        classify_http_error(
            400,
            "project name 'legacy-proj' is ambiguous in this workspace"
        ),
        CODE_AMBIGUOUS_PROJECT
    );
    assert_eq!(
        classify_http_error(
            404,
            "project 'this is ambiguous' not found in workspace 'default'"
        ),
        CODE_NOT_FOUND
    );
    assert_eq!(
        classify_http_error(
            422,
            "project name 'not found' is already taken in this workspace"
        ),
        CODE_UNPROCESSABLE
    );
    assert_eq!(
        classify_http_error(
            409,
            "invalid state: project 1234 was captured into; it is not renamed"
        ),
        CODE_CONFLICT
    );
    assert_eq!(
        classify_http_error(500, "Memory answered 500"),
        CODE_REFUSED
    );

    assert!(ambiguous_project(&Fault::new(
        CODE_AMBIGUOUS_PROJECT,
        "project 'legacy-proj' is ambiguous in workspace 'default'"
    )));
    assert!(!ambiguous_project(&Fault::new(
        CODE_REFUSED,
        "Memory answered 500"
    )));
    assert!(!ambiguous_project(&Fault::new(
        CODE_CONFLICT,
        "precondition failed"
    )));
    assert!(!ambiguous_project(&Fault::new(
        CODE_NOT_FOUND,
        "project 'this is ambiguous' not found in workspace 'default'"
    )));
    assert!(!ambiguous_project(&Fault::new(
        "memory_down",
        "project 'legacy-proj' is ambiguous"
    )));
}

#[tokio::test]
async fn ambiguous_captured_legacy_project_on_host_still_syncs_healthy_projects_and_reruns_idempotently()
 {
    let mut host = MockMemoryState::new("host-db");
    host.ambiguous
        .insert(("default".to_owned(), "legacy-proj".to_owned()));
    host.identities.insert(
        ("default".to_owned(), "org-legacy-proj".to_owned()),
        "github.com/org/legacy-proj".to_owned(),
    );
    host.put_page(
        "legacy-proj",
        "decisions/ambig.md",
        "Stuck captured legacy project.",
    );
    host.put_page(
        "org-legacy-proj",
        "decisions/owner.md",
        "Owner repo decision.",
    );
    host.put_page("proj-a", "decisions/host-a.md", "Healthy host decision.");
    host.capture("org-legacy-proj", "h-owner", "Host owner conclusion.");
    host.capture("proj-a", "h-a", "Host proj-a conclusion.");

    let mut device = MockMemoryState::new("device-db");
    device.put_page("proj-b", "decisions/dev-b.md", "Healthy device decision.");
    device.put_page(
        "legacy-proj",
        "decisions/dev-legacy.md",
        "Plain legacy page on device.",
    );
    device.capture(
        "legacy-proj",
        "d-legacy",
        "Plain legacy conclusion on device.",
    );
    device.capture("proj-b", "d-b", "Device proj-b conclusion.");

    let mut harness = SyncHarness::start(9101, device, host).await;
    let first = harness.sync().await;
    assert_eq!(
        first,
        json!({
            "pulled": 2,
            "pushed": 1,
            "conflicts": 0,
            "conclusions": { "pulled": 2, "pushed": 1 }
        })
    );
    assert!(
        harness.logs.iter().all(|(msg, _)| msg != "failed"),
        "ambiguous project on host must not emit failed logs: {:?}",
        harness.logs
    );

    {
        let dev = harness.device.state.lock().unwrap();
        assert_eq!(
            dev.pages
                .get(&(
                    "default".into(),
                    "proj-a".into(),
                    "decisions/host-a.md".into()
                ))
                .map(|p| p.body.as_str()),
            Some("Healthy host decision.")
        );
        assert_eq!(
            dev.pages
                .get(&(
                    "default".into(),
                    "org-legacy-proj".into(),
                    "decisions/owner.md".into()
                ))
                .map(|p| p.body.as_str()),
            Some("Owner repo decision.")
        );
        let dev_conclusions: HashSet<&str> = dev.synced.iter().map(|c| c.id.as_str()).collect();
        assert!(dev_conclusions.contains("h-a"));
        assert!(dev_conclusions.contains("h-owner"));
    }
    {
        let hst = harness.host.state.lock().unwrap();
        assert_eq!(
            hst.pages
                .get(&(
                    "default".into(),
                    "proj-b".into(),
                    "decisions/dev-b.md".into()
                ))
                .map(|p| p.body.as_str()),
            Some("Healthy device decision.")
        );
        let hst_conclusions: Vec<&str> = hst.synced.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(hst_conclusions, vec!["d-b"]);
    }

    // Re-running sync is idempotent and succeeds cleanly with zero writes.
    harness.device.state.lock().unwrap().writes.clear();
    harness.host.state.lock().unwrap().writes.clear();
    let second = harness.sync().await;
    assert_eq!(
        second,
        json!({
            "pulled": 0,
            "pushed": 0,
            "conflicts": 0,
            "conclusions": { "pulled": 0, "pushed": 0 }
        })
    );
    assert!(harness.device.state.lock().unwrap().writes.is_empty());
    assert!(harness.host.state.lock().unwrap().writes.is_empty());
    assert!(harness.logs.iter().all(|(msg, _)| msg != "failed"));

    // Subsequent new conclusions in healthy projects behind the skipped legacy conclusion still push.
    harness
        .device
        .state
        .lock()
        .unwrap()
        .capture("proj-b", "d-b-2", "Second device conclusion.");
    let third = harness.sync().await;
    assert_eq!(
        third,
        json!({
            "pulled": 0,
            "pushed": 0,
            "conflicts": 0,
            "conclusions": { "pulled": 0, "pushed": 1 }
        })
    );
    harness.dispose().await;
}

#[tokio::test]
async fn ambiguous_captured_legacy_project_on_device_logs_warning_and_keeps_cursors_moving() {
    let mut host = MockMemoryState::new("host-db");
    host.put_page("legacy-proj", "decisions/from-host.md", "Host legacy page.");
    host.put_page("proj-a", "decisions/host-a.md", "Healthy host page.");
    host.capture("legacy-proj", "h-legacy", "Host legacy conclusion.");
    host.capture("proj-a", "h-a", "Host healthy conclusion.");

    let mut device = MockMemoryState::new("device-db");
    device
        .ambiguous
        .insert(("default".to_owned(), "legacy-proj".to_owned()));
    device.identities.insert(
        ("default".to_owned(), "org-legacy-proj".to_owned()),
        "github.com/org/legacy-proj".to_owned(),
    );
    device.put_page("proj-b", "decisions/dev-b.md", "Healthy device page.");
    device.capture("proj-b", "d-b", "Device healthy conclusion.");

    let mut harness = SyncHarness::start(9102, device, host).await;
    let first = harness.sync().await;
    assert_eq!(
        first,
        json!({
            "pulled": 1,
            "pushed": 1,
            "conflicts": 0,
            "conclusions": { "pulled": 1, "pushed": 1 }
        })
    );
    assert!(
        harness.logs.iter().all(|(msg, _)| msg != "failed"),
        "ambiguous project on device must not emit failed logs: {:?}",
        harness.logs
    );
    let skipped_logs: Vec<&Value> = harness
        .logs
        .iter()
        .filter(|(msg, _)| msg == "skipped-project")
        .map(|(_, details)| details)
        .collect();
    assert!(
        skipped_logs.iter().any(|details| {
            details["project"] == "legacy-proj"
                && details["workspace"] == "default"
                && details["reason"] == "ambiguous_project"
        }),
        "expected structured skipped-project warning: {skipped_logs:?}"
    );

    // Re-running is idempotent.
    let second = harness.sync().await;
    assert_eq!(
        second,
        json!({
            "pulled": 0,
            "pushed": 0,
            "conflicts": 0,
            "conclusions": { "pulled": 0, "pushed": 0 }
        })
    );

    // New healthy pages & conclusions added after the skipped legacy items still sync (cursors were not wedged).
    {
        let mut hst = harness.host.state.lock().unwrap();
        hst.put_page(
            "proj-a",
            "decisions/host-a-2.md",
            "Second healthy host page.",
        );
        hst.capture("proj-a", "h-a-2", "Second healthy host conclusion.");
    }
    let third = harness.sync().await;
    assert_eq!(
        third,
        json!({
            "pulled": 1,
            "pushed": 0,
            "conflicts": 0,
            "conclusions": { "pulled": 1, "pushed": 0 }
        })
    );
    harness.dispose().await;
}

/// The `skipped-project` warnings logged so far for `project`, as `(step, workspace)`.
fn skipped_project_logs(harness: &SyncHarness, project: &str) -> Vec<(String, String)> {
    harness
        .logs
        .iter()
        .filter(|(msg, details)| msg == "skipped-project" && details["project"] == project)
        .map(|(_, details)| {
            assert_eq!(details["reason"], "ambiguous_project");
            (
                details["step"].as_str().unwrap_or_default().to_owned(),
                details["workspace"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect()
}

#[tokio::test]
async fn ambiguous_project_warning_is_logged_once_a_run_not_every_round() {
    let mut host = MockMemoryState::new("host-db");
    host.put_page("legacy-proj", "decisions/from-host.md", "Host legacy page.");
    host.put_page("proj-a", "decisions/host-a.md", "Healthy host page.");
    host.capture("legacy-proj", "h-legacy", "Host legacy conclusion.");

    let mut device = MockMemoryState::new("device-db");
    device
        .ambiguous
        .insert(("default".to_owned(), "legacy-proj".to_owned()));
    device.identities.insert(
        ("default".to_owned(), "org-legacy-proj".to_owned()),
        "github.com/org/legacy-proj".to_owned(),
    );
    device.put_page("proj-b", "decisions/dev-b.md", "Healthy device page.");

    let mut harness = SyncHarness::start(9132, device, host).await;
    harness.sync().await;
    let first = skipped_project_logs(&harness, "legacy-proj");
    assert!(
        !first.is_empty(),
        "the first round names the skipped project: {:?}",
        harness.logs
    );
    let unique: HashSet<&(String, String)> = first.iter().collect();
    assert_eq!(
        unique.len(),
        first.len(),
        "one line per step and project: {first:?}"
    );

    // Every later round meets the same ambiguous project again (the host has a new page of it each time); none of
    // them repeats the warning.
    for round in 0..5 {
        harness.host.state.lock().unwrap().put_page(
            "legacy-proj",
            &format!("decisions/from-host-{round}.md"),
            "Another host legacy page.",
        );
        harness.sync().await;
    }
    assert_eq!(skipped_project_logs(&harness, "legacy-proj"), first);

    harness.dispose().await;
}

#[test]
fn a_skipped_project_is_forgotten_only_when_a_whole_round_no_longer_meets_it() {
    let key =
        |step: &str, project: &str| (step.to_owned(), "default".to_owned(), project.to_owned());
    let set = |keys: &[SkippedKey]| keys.iter().cloned().collect::<HashSet<SkippedKey>>();
    let mut logged = set(&[key("pull", "a"), key("conclusions", "a"), key("pull", "b")]);

    // A complete round that still meets `a` (only through pull) keeps its conclusions line; `b` it no longer meets.
    remember_skipped(&mut logged, set(&[key("pull", "a")]), true);
    assert_eq!(logged, set(&[key("pull", "a"), key("conclusions", "a")]));

    // A round cut short forgets nothing, whatever it met.
    remember_skipped(&mut logged, set(&[key("push", "c")]), false);
    assert_eq!(
        logged,
        set(&[key("pull", "a"), key("conclusions", "a"), key("push", "c")])
    );

    // A complete round that meets nothing forgets all: each project logs again once it is skipped again.
    remember_skipped(&mut logged, HashSet::new(), true);
    assert!(logged.is_empty());
}

#[tokio::test]
async fn pull_failure_on_older_host_still_runs_push_and_conclusions() {
    let mut host = MockMemoryState::new("host-db");
    host.capture("proj-a", "h-a", "Host conclusion.");

    let mut device = MockMemoryState::new("device-db");
    device.put_page("proj-b", "decisions/dev-b.md", "Device decision.");
    device.capture("proj-b", "d-b", "Device conclusion.");

    let mut harness = SyncHarness::start(9103, device, host).await;
    harness.fail_host_pull = Some(json!({
        "code": "internal",
        "message": "project 'legacy-proj' is ambiguous in workspace 'default'"
    }));

    let report = harness.sync().await;
    assert_eq!(
        report,
        json!({
            "pulled": 0,
            "pushed": 1,
            "conflicts": 0,
            "conclusions": { "pulled": 1, "pushed": 1 }
        })
    );
    assert!(
        harness
            .logs
            .iter()
            .any(|(msg, details)| { msg == "failed" && details["step"] == "pull" })
    );
    assert_eq!(
        harness
            .host
            .state
            .lock()
            .unwrap()
            .pages
            .get(&(
                "default".into(),
                "proj-b".into(),
                "decisions/dev-b.md".into()
            ))
            .map(|p| p.body.as_str()),
        Some("Device decision.")
    );
    harness.dispose().await;
}

#[tokio::test]
async fn transient_host_read_error_stays_fail_closed_and_retries_next_round() {
    let mut host = MockMemoryState::new("host-db");
    host.put_page("proj-a", "decisions/a.md", "First decision.");
    host.put_page("proj-a", "decisions/b.md", "Second decision.");
    host.fail_read_once.insert("decisions/b.md".to_owned());

    let device = MockMemoryState::new("device-db");
    let mut harness = SyncHarness::start(9104, device, host).await;

    let first = harness.sync().await;
    assert_eq!(first, Value::Null);
    assert!(harness.device.state.lock().unwrap().writes.is_empty());
    assert!(
        harness
            .logs
            .iter()
            .any(|(msg, details)| { msg == "failed" && details["step"] == "pull" })
    );

    let second = harness.sync().await;
    assert_eq!(
        second,
        json!({
            "pulled": 2,
            "pushed": 0,
            "conflicts": 0,
            "conclusions": { "pulled": 0, "pushed": 0 }
        })
    );
    harness.dispose().await;
}

/// BLOCKER 1 regression: if local apply of a newer (and expired) host page fails during pull, push in the same round
/// MUST NOT overwrite the newer host version or clear its expiry; once local storage recovers, the next round applies
/// the newer expired host version cleanly on both sides.
#[tokio::test]
async fn pull_apply_failure_never_allows_push_to_overwrite_newer_or_expired_host_page() {
    let mut host = MockMemoryState::new("host-db");
    host.put_page_at(
        "proj-a",
        "decisions/shared.md",
        "Initial agreed version.",
        "2026-10-20T00:00:01.000Z",
        None,
    );
    let device = MockMemoryState::new("device-db");
    let mut harness = SyncHarness::start(9105, device, host).await;

    // Initial sync establishes agreement on v1.
    assert_eq!(
        harness.sync().await,
        json!({
            "pulled": 1,
            "pushed": 0,
            "conflicts": 0,
            "conclusions": { "pulled": 0, "pushed": 0 }
        })
    );

    // Both edit the same page: device edit is STALE (T2), host edit is NEWER and RETIRED/EXPIRED (T3).
    // Device also adds an unrelated healthy page (proj-b) and fails local write-page once for shared.md.
    {
        let mut dev = harness.device.state.lock().unwrap();
        dev.put_page_at(
            "proj-a",
            "decisions/shared.md",
            "Stale device edit.",
            "2026-10-20T00:00:02.000Z",
            None,
        );
        dev.put_page_at(
            "proj-b",
            "decisions/healthy.md",
            "Healthy device decision.",
            "2026-10-20T00:00:04.000Z",
            None,
        );
        dev.fail_write_once.insert("decisions/shared.md".to_owned());
    }
    {
        let mut hst = harness.host.state.lock().unwrap();
        hst.put_page_at(
            "proj-a",
            "decisions/shared.md",
            "Newer host retired decision.",
            "2026-10-20T00:00:03.000Z",
            Some("2026-10-20T00:00:03.000Z"),
        );
    }

    // Round 1: pull fails applying shared.md locally (HTTP 500), push still runs in the same round for proj-b.
    let first = harness.sync().await;
    assert_eq!(
        first,
        json!({
            "pulled": 0,
            "pushed": 1,
            "conflicts": 1,
            "conclusions": { "pulled": 0, "pushed": 0 }
        })
    );
    // CRITICAL: host MUST still hold the newer body AND its expires_at timestamp immediately after Round 1!
    {
        let hst = harness.host.state.lock().unwrap();
        let host_shared = hst
            .pages
            .get(&(
                "default".into(),
                "proj-a".into(),
                "decisions/shared.md".into(),
            ))
            .unwrap();
        assert_eq!(host_shared.body, "Newer host retired decision.");
        assert_eq!(
            host_shared.expires_at.as_deref(),
            Some("2026-10-20T00:00:03.000Z"),
            "stale device push must never clear newer host expiry"
        );
        assert_eq!(
            hst.pages
                .get(&(
                    "default".into(),
                    "proj-b".into(),
                    "decisions/healthy.md".into()
                ))
                .map(|p| p.body.as_str()),
            Some("Healthy device decision.")
        );
    }

    // Round 2: local write recovers -> pull applies the newer expired host page cleanly; both sides match!
    let second = harness.sync().await;
    assert_eq!(
        second,
        json!({
            "pulled": 1,
            "pushed": 0,
            "conflicts": 1,
            "conclusions": { "pulled": 0, "pushed": 0 }
        })
    );
    for side in [&harness.host.state, &harness.device.state] {
        let guard = side.lock().unwrap();
        let page = guard
            .pages
            .get(&(
                "default".into(),
                "proj-a".into(),
                "decisions/shared.md".into(),
            ))
            .unwrap();
        assert_eq!(page.body, "Newer host retired decision.");
        assert_eq!(page.expires_at.as_deref(), Some("2026-10-20T00:00:03.000Z"));
    }

    // Round 3 is quiet/idempotent.
    assert_eq!(
        harness.sync().await,
        json!({
            "pulled": 0,
            "pushed": 0,
            "conflicts": 0,
            "conclusions": { "pulled": 0, "pushed": 0 }
        })
    );
    harness.dispose().await;
}

/// BLOCKER 2 regression (host-side collision): when a colliding project on the host has OLDER pages (including an
/// expired page) and OLDER conclusions while a healthy project has NEWER items, resolving the collision WITHOUT
/// modifying timestamps or seqs — and across an app restart — recovers ALL historical pages (content + expiry) and
/// conclusions in both directions.
#[tokio::test]
async fn resolving_host_ambiguous_project_recovers_historical_pages_expiry_and_conclusions_across_restart()
 {
    let mut host = MockMemoryState::new("host-db");
    host.ambiguous
        .insert(("default".to_owned(), "legacy-proj".to_owned()));
    host.identities.insert(
        ("default".to_owned(), "org-legacy-proj".to_owned()),
        "github.com/org/legacy-proj".to_owned(),
    );
    // Colliding project has OLDER pages (T1 active + T2 expired) and OLDER conclusion (seq 1).
    host.put_page_at(
        "legacy-proj",
        "decisions/old-live.md",
        "Historical live decision.",
        "2026-10-20T00:00:01.000Z",
        None,
    );
    host.put_page_at(
        "legacy-proj",
        "decisions/old-retired.md",
        "Historical retired decision.",
        "2026-10-20T00:00:02.000Z",
        Some("2026-10-20T00:00:02.000Z"),
    );
    host.capture("legacy-proj", "h-old", "Historical host conclusion.");
    // Healthy project has NEWER page (T5) and NEWER conclusion (seq 2).
    host.put_page_at(
        "proj-a",
        "decisions/newer.md",
        "Newer healthy host page.",
        "2026-10-20T00:00:05.000Z",
        None,
    );
    host.capture("proj-a", "h-new", "Newer healthy host conclusion.");

    // Device also has an older conclusion targeting legacy-proj (seq 1) and a newer healthy one (seq 2).
    let mut device = MockMemoryState::new("device-db");
    device.capture("legacy-proj", "d-old", "Older device legacy conclusion.");
    device.capture("proj-b", "d-new", "Newer device healthy conclusion.");
    device.put_page_at(
        "proj-b",
        "decisions/dev-new.md",
        "Newer healthy device page.",
        "2026-10-20T00:00:06.000Z",
        None,
    );

    let mut harness = SyncHarness::start(9106, device, host).await;

    // Round 1: healthy items sync completely; colliding project is safely isolated.
    let first = harness.sync().await;
    assert_eq!(
        first,
        json!({
            "pulled": 1,
            "pushed": 1,
            "conflicts": 0,
            "conclusions": { "pulled": 1, "pushed": 1 }
        })
    );
    assert!(
        harness
            .device
            .state
            .lock()
            .unwrap()
            .synced
            .iter()
            .all(|c| c.id != "h-old"),
        "ambiguous host conclusion must not be exported before resolution"
    );

    // Resolve host collision WITHOUT changing any page's updated_at or any conclusion's seq, then simulate restart!
    harness
        .host
        .state
        .lock()
        .unwrap()
        .rename_project_preserving_timestamps("legacy-proj", "legacy-proj-resolved");
    harness.restart(9107).await;

    // Round 2 (fresh instance reading sync.json from disk): ALL historical host pages (including expired!) + host
    // conclusion recover cleanly under `legacy-proj-resolved`, while device's identity-less folder conclusion `d-old`
    // for bare `legacy-proj` MUST NOT contaminate host's Git repo `org-legacy-proj` via its legacy key!
    let second = harness.sync().await;
    assert_eq!(
        second,
        json!({
            "pulled": 2,
            "pushed": 0,
            "conflicts": 0,
            "conclusions": { "pulled": 1, "pushed": 0 }
        })
    );
    {
        let dev = harness.device.state.lock().unwrap();
        let live = dev
            .pages
            .get(&(
                "default".into(),
                "legacy-proj-resolved".into(),
                "decisions/old-live.md".into(),
            ))
            .expect("historical live page recovered");
        assert_eq!(live.body, "Historical live decision.");
        assert_eq!(live.expires_at, None);

        let retired = dev
            .pages
            .get(&(
                "default".into(),
                "legacy-proj-resolved".into(),
                "decisions/old-retired.md".into(),
            ))
            .expect("historical retired page recovered");
        assert_eq!(retired.body, "Historical retired decision.");
        assert_eq!(
            retired.expires_at.as_deref(),
            Some("2026-10-20T00:00:02.000Z")
        );

        assert!(
            dev.synced
                .iter()
                .any(|c| c.project == "legacy-proj-resolved" && c.id == "h-old"),
            "historical host conclusion recovered under resolved project"
        );
    }
    {
        let hst = harness.host.state.lock().unwrap();
        assert!(
            hst.pages.keys().all(|(_, p, _)| p != "org-legacy-proj"),
            "host Git repo `org-legacy-proj` must receive ZERO pages from identity-less folder `legacy-proj`"
        );
        assert!(
            hst.synced
                .iter()
                .all(|c| c.project != "org-legacy-proj" && c.id != "d-old"),
            "host Git repo `org-legacy-proj` must receive ZERO conclusions from identity-less folder `legacy-proj`"
        );
    }

    // Round 3: completely quiet & idempotent (no rescan loop).
    assert_eq!(
        harness.sync().await,
        json!({
            "pulled": 0,
            "pushed": 0,
            "conflicts": 0,
            "conclusions": { "pulled": 0, "pushed": 0 }
        })
    );
    harness.dispose().await;
}

/// BLOCKER 2 regression (device-side collision): when the colliding project is on the device with OLDER pages
/// (including expired) and OLDER conclusions while healthy projects have NEWER items, resolving the collision WITHOUT
/// changing timestamps or seqs — and across an app restart — recovers BOTH directions cleanly.
#[tokio::test]
async fn resolving_device_ambiguous_project_recovers_historical_pages_expiry_and_conclusions_across_restart()
 {
    let mut host = MockMemoryState::new("host-db");
    // Host has an older page + conclusion for legacy-proj and newer healthy ones for proj-a.
    host.put_page_at(
        "legacy-proj",
        "decisions/host-old.md",
        "Older host legacy page.",
        "2026-10-20T00:00:01.000Z",
        None,
    );
    host.capture("legacy-proj", "h-old", "Older host legacy conclusion.");
    host.put_page_at(
        "proj-a",
        "decisions/host-new.md",
        "Newer host healthy page.",
        "2026-10-20T00:00:05.000Z",
        None,
    );
    host.capture("proj-a", "h-new", "Newer host healthy conclusion.");

    let mut device = MockMemoryState::new("device-db");
    device
        .ambiguous
        .insert(("default".to_owned(), "legacy-proj".to_owned()));
    device.identities.insert(
        ("default".to_owned(), "org-legacy-proj".to_owned()),
        "github.com/org/legacy-proj".to_owned(),
    );
    // Device colliding project has OLDER pages (active + expired) and OLDER conclusion (seq 1).
    device.put_page_at(
        "legacy-proj",
        "decisions/dev-old-live.md",
        "Historical device live decision.",
        "2026-10-20T00:00:01.000Z",
        None,
    );
    device.put_page_at(
        "legacy-proj",
        "decisions/dev-old-retired.md",
        "Historical device retired decision.",
        "2026-10-20T00:00:02.000Z",
        Some("2026-10-20T00:00:02.000Z"),
    );
    device.capture("legacy-proj", "d-old", "Historical device conclusion.");
    // Healthy device project has NEWER page (T6) and NEWER conclusion (seq 2).
    device.put_page_at(
        "proj-b",
        "decisions/dev-new.md",
        "Newer device healthy page.",
        "2026-10-20T00:00:06.000Z",
        None,
    );
    device.capture("proj-b", "d-new", "Newer device healthy conclusion.");

    let mut harness = SyncHarness::start(9108, device, host).await;

    // Round 1: healthy items sync completely; colliding device project is isolated.
    let first = harness.sync().await;
    assert_eq!(
        first,
        json!({
            "pulled": 1,
            "pushed": 1,
            "conflicts": 0,
            "conclusions": { "pulled": 1, "pushed": 1 }
        })
    );
    assert!(
        harness
            .host
            .state
            .lock()
            .unwrap()
            .synced
            .iter()
            .all(|c| c.id != "d-old"),
        "ambiguous device conclusion must not be exported before resolution"
    );

    // Resolve device collision WITHOUT modifying timestamps or seqs, and simulate app restart!
    harness
        .device
        .state
        .lock()
        .unwrap()
        .rename_project_preserving_timestamps("legacy-proj", "legacy-proj-resolved");
    harness.restart(9109).await;

    // Round 2: ALL historical device pages (including expired!) + device conclusion recover cleanly on host under
    // `legacy-proj-resolved`, while host's identity-less folder `legacy-proj` MUST NOT contaminate device's Git repo
    // `org-legacy-proj` via its legacy key!
    let second = harness.sync().await;
    assert_eq!(
        second,
        json!({
            "pulled": 0,
            "pushed": 2,
            "conflicts": 0,
            "conclusions": { "pulled": 0, "pushed": 1 }
        })
    );
    {
        let hst = harness.host.state.lock().unwrap();
        let live = hst
            .pages
            .get(&(
                "default".into(),
                "legacy-proj-resolved".into(),
                "decisions/dev-old-live.md".into(),
            ))
            .expect("historical device live page recovered on host");
        assert_eq!(live.body, "Historical device live decision.");
        assert_eq!(live.expires_at, None);

        let retired = hst
            .pages
            .get(&(
                "default".into(),
                "legacy-proj-resolved".into(),
                "decisions/dev-old-retired.md".into(),
            ))
            .expect("historical device retired page recovered on host");
        assert_eq!(retired.body, "Historical device retired decision.");
        assert_eq!(
            retired.expires_at.as_deref(),
            Some("2026-10-20T00:00:02.000Z")
        );

        assert!(
            hst.synced
                .iter()
                .any(|c| c.project == "legacy-proj-resolved" && c.id == "d-old"),
            "historical device conclusion recovered on host under resolved project"
        );
    }
    {
        let dev = harness.device.state.lock().unwrap();
        assert!(
            dev.pages.keys().all(|(_, p, _)| p != "org-legacy-proj"),
            "device Git repo `org-legacy-proj` must receive ZERO pages from host's identity-less folder `legacy-proj`"
        );
        assert!(
            dev.synced
                .iter()
                .all(|c| c.project != "org-legacy-proj" && c.id != "h-old"),
            "device Git repo `org-legacy-proj` must receive ZERO conclusions from host's identity-less folder `legacy-proj`"
        );
    }

    // Round 3: quiet & idempotent (no rescan loop).
    assert_eq!(
        harness.sync().await,
        json!({
            "pulled": 0,
            "pushed": 0,
            "conflicts": 0,
            "conclusions": { "pulled": 0, "pushed": 0 }
        })
    );
    harness.dispose().await;
}

/// BLOCKER 3 regression (bidirectional): an identity-less folder project (`api`) that collides with another project's
/// legacy key (`org-api` -> `github.com/org/api`) on the SENDER must NEVER export its bare-name conclusions into an
/// unrelated single-owner repo named `api` (`github.com/other/api`) on the RECEIVER, in EITHER direction
/// (`host -> device` and `device -> host`), and after resolving the collision it replicates cleanly under its new name
/// without misrouting.
#[tokio::test]
async fn ambiguous_sender_conclusions_never_misroute_into_unrelated_peer_repo_and_recover_after_resolution()
 {
    // Part A: Host -> Device
    {
        let mut host = MockMemoryState::new("host-db");
        // Identity-less folder project `api` collides with `org-api` (git_remote `github.com/org/api` -> legacy `api`).
        // Disable `/admin/project-coordinate` (404) as well to prove catalog detection alone catches the collision!
        host.no_coordinate_route = true;
        host.ambiguous
            .insert(("default".to_owned(), "api".to_owned()));
        host.put_page("api", "decisions/folder.md", "Host folder api.");
        host.identities.insert(
            ("default".to_owned(), "org-api".to_owned()),
            "github.com/org/api".to_owned(),
        );
        host.capture("api", "h-folder-api", "Distinctive host folder conclusion.");
        host.capture("proj-a", "h-healthy", "Healthy host conclusion.");

        let mut device = MockMemoryState::new("device-db");
        // Receiver has a DIFFERENT single repo project named `api`.
        device.identities.insert(
            ("default".to_owned(), "api".to_owned()),
            "github.com/other/api".to_owned(),
        );

        let mut harness = SyncHarness::start(9110, device, host).await;
        let first = harness.sync().await;
        assert_eq!(first["conclusions"]["pulled"], json!(1));
        {
            let dev = harness.device.state.lock().unwrap();
            assert!(
                dev.synced.iter().all(|c| c.project != "api"),
                "receiver's unrelated `api` repo must receive ZERO conclusions from sender's colliding folder project: {:?}",
                dev.synced
                    .iter()
                    .map(|c| (&c.project, &c.id))
                    .collect::<Vec<_>>()
            );
            assert!(
                dev.synced
                    .iter()
                    .any(|c| c.project == "proj-a" && c.id == "h-healthy")
            );
        }

        // Resolve collision on host (rename folder project `api` -> `api-local`), restart, sync again:
        harness
            .host
            .state
            .lock()
            .unwrap()
            .rename_project_preserving_timestamps("api", "api-local");
        harness.restart(9111).await;
        let second = harness.sync().await;
        assert_eq!(second["conclusions"]["pulled"], json!(1));
        {
            let dev = harness.device.state.lock().unwrap();
            assert!(
                dev.synced.iter().all(|c| c.project != "api"),
                "resolved conclusion must NOT misroute into receiver's `api` repo"
            );
            assert!(
                dev.synced
                    .iter()
                    .any(|c| c.project == "api-local" && c.id == "h-folder-api"),
                "resolved conclusion must land cleanly in `api-local`"
            );
        }
        harness.dispose().await;
    }

    // Part B: Device -> Host
    {
        let mut host = MockMemoryState::new("host-db");
        // Receiver (host) has a DIFFERENT single repo project named `api`.
        host.identities.insert(
            ("default".to_owned(), "api".to_owned()),
            "github.com/other/api".to_owned(),
        );

        let mut device = MockMemoryState::new("device-db");
        // Sender (device) has identity-less folder project `api` colliding with `org-api` (`github.com/org/api`).
        device.no_coordinate_route = true;
        device
            .ambiguous
            .insert(("default".to_owned(), "api".to_owned()));
        device.put_page("api", "decisions/folder.md", "Device folder api.");
        device.identities.insert(
            ("default".to_owned(), "org-api".to_owned()),
            "github.com/org/api".to_owned(),
        );
        device.capture(
            "api",
            "d-folder-api",
            "Distinctive device folder conclusion.",
        );
        device.capture("proj-b", "d-healthy", "Healthy device conclusion.");

        let mut harness = SyncHarness::start(9112, device, host).await;
        let first = harness.sync().await;
        assert_eq!(first["conclusions"]["pushed"], json!(1));
        {
            let hst = harness.host.state.lock().unwrap();
            assert!(
                hst.synced.iter().all(|c| c.project != "api"),
                "host's unrelated `api` repo must receive ZERO conclusions from device's colliding folder project: {:?}",
                hst.synced
                    .iter()
                    .map(|c| (&c.project, &c.id))
                    .collect::<Vec<_>>()
            );
            assert!(
                hst.synced
                    .iter()
                    .any(|c| c.project == "proj-b" && c.id == "d-healthy")
            );
        }

        // Resolve collision on device (rename folder project `api` -> `api-local`), restart, sync again:
        harness
            .device
            .state
            .lock()
            .unwrap()
            .rename_project_preserving_timestamps("api", "api-local");
        harness.restart(9113).await;
        let second = harness.sync().await;
        assert_eq!(second["conclusions"]["pushed"], json!(1));
        {
            let hst = harness.host.state.lock().unwrap();
            assert!(
                hst.synced.iter().all(|c| c.project != "api"),
                "resolved conclusion must NOT misroute into host's `api` repo"
            );
            assert!(
                hst.synced
                    .iter()
                    .any(|c| c.project == "api-local" && c.id == "d-folder-api"),
                "resolved conclusion must land cleanly in `api-local`"
            );
        }
        harness.dispose().await;
    }
}

/// Final BLOCKER #1 regression (bidirectional):
/// (a) When receiver renames colliding folder `api` -> `api-local` leaving Git repo `org-api` (with legacy key `api`),
///     `org-api` receives ZERO pages and ZERO conclusions from sender's identity-less folder `api` in BOTH directions!
/// (b) When the Git repo legacy-key collision is resolved (so folder `api` owns canonical name `api`), the original
///     folder project recovers ALL historical pages (including expiry) and conclusions across a restart with ZERO
///     cross-repo contamination!
#[tokio::test]
async fn identity_less_bare_name_never_routes_into_git_repo_via_legacy_key_and_recovers_when_cleared()
 {
    // Direction 1: Host (folder `api`) -> Device (folder `api` + Git repo `org-api` with legacy key `api`)
    {
        let mut host = MockMemoryState::new("host-db");
        host.put_page_at(
            "api",
            "decisions/folder-live.md",
            "Host folder api live.",
            "2026-10-20T00:00:01.000Z",
            None,
        );
        host.put_page_at(
            "api",
            "decisions/folder-retired.md",
            "Host folder api retired.",
            "2026-10-20T00:00:02.000Z",
            Some("2026-10-20T00:00:02.000Z"),
        );
        host.capture("api", "h-api", "Host folder api conclusion.");
        host.put_page_at(
            "proj-a",
            "decisions/healthy.md",
            "Healthy host.",
            "2026-10-20T00:00:05.000Z",
            None,
        );
        host.capture("proj-a", "h-ok", "Healthy host conclusion.");

        let mut device = MockMemoryState::new("device-db");
        device
            .ambiguous
            .insert(("default".to_owned(), "api".to_owned()));
        device.put_page_at(
            "api",
            "decisions/local-folder.md",
            "Device folder api.",
            "2026-10-20T00:00:01.000Z",
            None,
        );
        device.identities.insert(
            ("default".to_owned(), "org-api".to_owned()),
            "github.com/org/api".to_owned(),
        );

        let mut harness = SyncHarness::start(9120, device, host).await;
        // Round 1: healthy syncs; colliding folder `api` is withheld from `org-api`.
        assert_eq!(
            harness.sync().await,
            json!({
                "pulled": 1,
                "pushed": 0,
                "conflicts": 0,
                "conclusions": { "pulled": 1, "pushed": 0 }
            })
        );

        // (a) Device renames colliding folder `api` -> `api-local`, leaving Git repo `org-api` (legacy key `api`).
        harness
            .device
            .state
            .lock()
            .unwrap()
            .rename_project_preserving_timestamps("api", "api-local");
        harness.restart(9121).await;
        let after_rename = harness.sync().await;
        assert_eq!(
            after_rename,
            json!({
                "pulled": 0,
                "pushed": 1,
                "conflicts": 0,
                "conclusions": { "pulled": 0, "pushed": 0 }
            })
        );
        {
            let dev = harness.device.state.lock().unwrap();
            assert!(
                dev.pages.keys().all(|(_, p, _)| p != "org-api"),
                "device Git repo `org-api` must receive ZERO pages from folder `api`"
            );
            assert!(
                dev.synced
                    .iter()
                    .all(|c| c.project != "org-api" && c.id != "h-api"),
                "device Git repo `org-api` must receive ZERO conclusions from folder `api`"
            );
        }
        harness.dispose().await;
    }

    // Direction 1b: Device clears Git repo `org-api` so folder `api` owns canonical name `api` -> full recovery!
    {
        let mut host = MockMemoryState::new("host-db");
        host.put_page_at(
            "api",
            "decisions/folder-live.md",
            "Host folder api live.",
            "2026-10-20T00:00:01.000Z",
            None,
        );
        host.put_page_at(
            "api",
            "decisions/folder-retired.md",
            "Host folder api retired.",
            "2026-10-20T00:00:02.000Z",
            Some("2026-10-20T00:00:02.000Z"),
        );
        host.capture("api", "h-api", "Host folder api conclusion.");
        host.put_page_at(
            "proj-a",
            "decisions/healthy.md",
            "Healthy host.",
            "2026-10-20T00:00:05.000Z",
            None,
        );
        host.capture("proj-a", "h-ok", "Healthy host conclusion.");

        let mut device = MockMemoryState::new("device-db");
        device
            .ambiguous
            .insert(("default".to_owned(), "api".to_owned()));
        device.identities.insert(
            ("default".to_owned(), "org-api".to_owned()),
            "github.com/org/api".to_owned(),
        );

        let mut harness = SyncHarness::start(9122, device, host).await;
        assert_eq!(
            harness.sync().await,
            json!({
                "pulled": 1,
                "pushed": 0,
                "conflicts": 0,
                "conclusions": { "pulled": 1, "pushed": 0 }
            })
        );
        // Remove Git repo `org-api` on device so folder `api` uniquely owns canonical name `api`.
        harness
            .device
            .state
            .lock()
            .unwrap()
            .remove_repository_project("org-api", "api");
        harness.restart(9123).await;
        assert_eq!(
            harness.sync().await,
            json!({
                "pulled": 2,
                "pushed": 0,
                "conflicts": 0,
                "conclusions": { "pulled": 1, "pushed": 0 }
            })
        );
        {
            let dev = harness.device.state.lock().unwrap();
            assert_eq!(
                dev.pages
                    .get(&(
                        "default".into(),
                        "api".into(),
                        "decisions/folder-live.md".into()
                    ))
                    .map(|p| p.body.as_str()),
                Some("Host folder api live.")
            );
            assert_eq!(
                dev.pages
                    .get(&(
                        "default".into(),
                        "api".into(),
                        "decisions/folder-retired.md".into()
                    ))
                    .and_then(|p| p.expires_at.as_deref()),
                Some("2026-10-20T00:00:02.000Z")
            );
            assert!(
                dev.synced
                    .iter()
                    .any(|c| c.project == "api" && c.id == "h-api")
            );
            assert!(dev.pages.keys().all(|(_, p, _)| p != "org-api"));
            assert!(dev.synced.iter().all(|c| c.project != "org-api"));
        }
        harness.dispose().await;
    }

    // Direction 2: Device (folder `api`) -> Host (folder `api` + Git repo `org-api` with legacy key `api`)
    // Both (a) host renames folder `api` -> `api-local` (ZERO writes to `org-api`) and
    //      (b) host clears Git repo `org-api` (full recovery into host folder `api`).
    {
        let mut host = MockMemoryState::new("host-db");
        host.ambiguous
            .insert(("default".to_owned(), "api".to_owned()));
        host.identities.insert(
            ("default".to_owned(), "org-api".to_owned()),
            "github.com/org/api".to_owned(),
        );

        let mut device = MockMemoryState::new("device-db");
        device.put_page_at(
            "api",
            "decisions/dev-live.md",
            "Device folder api live.",
            "2026-10-20T00:00:01.000Z",
            None,
        );
        device.put_page_at(
            "api",
            "decisions/dev-retired.md",
            "Device folder api retired.",
            "2026-10-20T00:00:02.000Z",
            Some("2026-10-20T00:00:02.000Z"),
        );
        device.capture("api", "d-api", "Device folder api conclusion.");
        device.put_page_at(
            "proj-b",
            "decisions/healthy.md",
            "Healthy device.",
            "2026-10-20T00:00:06.000Z",
            None,
        );
        device.capture("proj-b", "d-ok", "Healthy device conclusion.");

        let mut harness = SyncHarness::start(9124, device, host).await;
        assert_eq!(
            harness.sync().await,
            json!({
                "pulled": 0,
                "pushed": 1,
                "conflicts": 0,
                "conclusions": { "pulled": 0, "pushed": 1 }
            })
        );

        // (a) Host renames folder `api` -> `api-local`, leaving Git repo `org-api` with legacy key `api`.
        harness
            .host
            .state
            .lock()
            .unwrap()
            .rename_project_preserving_timestamps("api", "api-local");
        harness.restart(9125).await;
        assert_eq!(
            harness.sync().await,
            json!({
                "pulled": 0,
                "pushed": 0,
                "conflicts": 0,
                "conclusions": { "pulled": 0, "pushed": 0 }
            })
        );
        {
            let hst = harness.host.state.lock().unwrap();
            assert!(
                hst.pages.keys().all(|(_, p, _)| p != "org-api"),
                "host Git repo `org-api` must receive ZERO pages from device folder `api`"
            );
            assert!(
                hst.synced
                    .iter()
                    .all(|c| c.project != "org-api" && c.id != "d-api"),
                "host Git repo `org-api` must receive ZERO conclusions from device folder `api`"
            );
        }
        harness.dispose().await;
    }

    // Direction 2b: Host removes Git repo `org-api` so folder `api` owns canonical name `api` -> full recovery!
    {
        let mut host = MockMemoryState::new("host-db");
        host.ambiguous
            .insert(("default".to_owned(), "api".to_owned()));
        host.identities.insert(
            ("default".to_owned(), "org-api".to_owned()),
            "github.com/org/api".to_owned(),
        );

        let mut device = MockMemoryState::new("device-db");
        device.put_page_at(
            "api",
            "decisions/dev-live.md",
            "Device folder api live.",
            "2026-10-20T00:00:01.000Z",
            None,
        );
        device.put_page_at(
            "api",
            "decisions/dev-retired.md",
            "Device folder api retired.",
            "2026-10-20T00:00:02.000Z",
            Some("2026-10-20T00:00:02.000Z"),
        );
        device.capture("api", "d-api", "Device folder api conclusion.");
        device.put_page_at(
            "proj-b",
            "decisions/healthy.md",
            "Healthy device.",
            "2026-10-20T00:00:06.000Z",
            None,
        );
        device.capture("proj-b", "d-ok", "Healthy device conclusion.");

        let mut harness = SyncHarness::start(9126, device, host).await;
        assert_eq!(
            harness.sync().await,
            json!({
                "pulled": 0,
                "pushed": 1,
                "conflicts": 0,
                "conclusions": { "pulled": 0, "pushed": 1 }
            })
        );
        harness
            .host
            .state
            .lock()
            .unwrap()
            .remove_repository_project("org-api", "api");
        harness.restart(9127).await;
        assert_eq!(
            harness.sync().await,
            json!({
                "pulled": 0,
                "pushed": 2,
                "conflicts": 0,
                "conclusions": { "pulled": 0, "pushed": 1 }
            })
        );
        {
            let hst = harness.host.state.lock().unwrap();
            assert_eq!(
                hst.pages
                    .get(&(
                        "default".into(),
                        "api".into(),
                        "decisions/dev-live.md".into()
                    ))
                    .map(|p| p.body.as_str()),
                Some("Device folder api live.")
            );
            assert_eq!(
                hst.pages
                    .get(&(
                        "default".into(),
                        "api".into(),
                        "decisions/dev-retired.md".into()
                    ))
                    .and_then(|p| p.expires_at.as_deref()),
                Some("2026-10-20T00:00:02.000Z")
            );
            assert!(
                hst.synced
                    .iter()
                    .any(|c| c.project == "api" && c.id == "d-api")
            );
            assert!(hst.pages.keys().all(|(_, p, _)| p != "org-api"));
            assert!(hst.synced.iter().all(|c| c.project != "org-api"));
        }
        harness.dispose().await;
    }
}

/// Final BLOCKER #2 regression: a project literally named `"precondition"` that collides with a legacy key returns
/// HTTP 400 `memory_ambiguous_project` containing the substring `"precondition"`. `write_page_copy` must NOT swallow
/// that 400 as a 409 precondition miss; pull must register it in recovery state and recover both its live page and
/// expired page (including `expires_at`) after the collision clears.
#[tokio::test]
async fn project_literally_named_precondition_recovers_historical_pages_and_expiry_after_collision()
{
    let mut host = MockMemoryState::new("host-db");
    host.put_page_at(
        "precondition",
        "decisions/old-live.md",
        "Live page in project named precondition.",
        "2026-10-20T00:00:01.000Z",
        None,
    );
    host.put_page_at(
        "precondition",
        "decisions/old-retired.md",
        "Retired page in project named precondition.",
        "2026-10-20T00:00:02.000Z",
        Some("2026-10-20T00:00:02.000Z"),
    );
    host.put_page_at(
        "proj-a",
        "decisions/newer.md",
        "Newer healthy host page.",
        "2026-10-20T00:00:05.000Z",
        None,
    );

    let mut device = MockMemoryState::new("device-db");
    // Hidden/restricted collision (not listed in `identities`) so `POST /admin/write-page` directly returns HTTP 400
    // `"project 'precondition' is ambiguous in workspace 'default': ..."`, exercising `http_precondition()`.
    device
        .ambiguous
        .insert(("default".to_owned(), "precondition".to_owned()));

    let mut harness = SyncHarness::start(9128, device, host).await;

    // Round 1: healthy page pulls; `"precondition"` hits HTTP 400 `memory_ambiguous_project` and is recorded in
    // recovery state (NOT swallowed as `Ok(false)` by `precondition()`).
    assert_eq!(
        harness.sync().await,
        json!({
            "pulled": 1,
            "pushed": 0,
            "conflicts": 0,
            "conclusions": { "pulled": 0, "pushed": 0 }
        })
    );
    {
        let raw = std::fs::read_to_string(&harness.state_file).unwrap();
        assert!(
            raw.contains("default\\u0000precondition"),
            "pull must record ambiguous project literally named `precondition` in sync.json: {raw}"
        );
    }

    // Resolve the collision on device WITHOUT changing host timestamps, restart, and sync again.
    harness
        .device
        .state
        .lock()
        .unwrap()
        .ambiguous
        .remove(&("default".to_owned(), "precondition".to_owned()));
    harness.restart(9129).await;

    assert_eq!(
        harness.sync().await,
        json!({
            "pulled": 2,
            "pushed": 0,
            "conflicts": 0,
            "conclusions": { "pulled": 0, "pushed": 0 }
        })
    );
    {
        let dev = harness.device.state.lock().unwrap();
        assert_eq!(
            dev.pages
                .get(&(
                    "default".into(),
                    "precondition".into(),
                    "decisions/old-live.md".into()
                ))
                .map(|p| p.body.as_str()),
            Some("Live page in project named precondition.")
        );
        let retired = dev
            .pages
            .get(&(
                "default".into(),
                "precondition".into(),
                "decisions/old-retired.md".into(),
            ))
            .expect("retired page in project named precondition recovered");
        assert_eq!(retired.body, "Retired page in project named precondition.");
        assert_eq!(
            retired.expires_at.as_deref(),
            Some("2026-10-20T00:00:02.000Z")
        );
    }

    // Round 3: quiet & idempotent.
    assert_eq!(
        harness.sync().await,
        json!({
            "pulled": 0,
            "pushed": 0,
            "conflicts": 0,
            "conclusions": { "pulled": 0, "pushed": 0 }
        })
    );
    harness.dispose().await;
}

/// Final BLOCKER #3 regression: when a pre-upgrade device synced with a newer host during a collision, ignored
/// `skippedProjects`, and persisted an advanced `sync.json` with `ambiguousRecovery` absent, upgrading the device
/// performs ONE safe rescan after the collision resolves — recovering historical pages (incl. expiry) and conclusions
/// without disturbing agreed healthy items, and never rescanning again across subsequent restarts.
#[tokio::test]
async fn upgrading_from_legacy_sync_json_performs_one_time_rescan_and_recovers_skipped_history() {
    let mut host = MockMemoryState::new("host-db");
    // Host has already resolved its collision (`legacy-proj` -> `legacy-proj-resolved`) without changing timestamps
    // or conclusion seqs: historical items sit at T1, T2, seq 1 behind healthy `proj-a` at T5, seq 2.
    host.put_page_at(
        "legacy-proj-resolved",
        "decisions/old-live.md",
        "Historical live decision.",
        "2026-10-20T00:00:01.000Z",
        None,
    );
    host.put_page_at(
        "legacy-proj-resolved",
        "decisions/old-retired.md",
        "Historical retired decision.",
        "2026-10-20T00:00:02.000Z",
        Some("2026-10-20T00:00:02.000Z"),
    );
    host.capture(
        "legacy-proj-resolved",
        "h-old",
        "Historical host conclusion.",
    );
    host.put_page_at(
        "proj-a",
        "decisions/newer.md",
        "Newer healthy host page.",
        "2026-10-20T00:00:05.000Z",
        None,
    );
    host.capture("proj-a", "h-new", "Newer healthy host conclusion.");

    // Device already holds the healthy page & conclusion from pre-upgrade rounds.
    let mut device = MockMemoryState::new("device-db");
    device.put_page_at(
        "proj-a",
        "decisions/newer.md",
        "Newer healthy host page.",
        "2026-10-20T00:00:05.000Z",
        None,
    );
    device.synced.push(StoredConclusion {
        workspace: "default".to_owned(),
        project: "proj-a".to_owned(),
        id: "h-new".to_owned(),
        session_id: "s-h-new".to_owned(),
        title: "Session h-new".to_owned(),
        body: "Newer healthy host conclusion.".to_owned(),
        at: "2026-10-20T00:00:05.000Z".to_owned(),
        origin: Some("host-peer".to_owned()),
    });

    let mut harness = SyncHarness::start(9130, device, host).await;

    // Seed a legacy `sync.json` written by a pre-upgrade device: cursors already past T5 & seq 2, `identityPass`
    // already done, NO `ambiguousRecovery`, NO `ambiguousRecoveryVersion`.
    let legacy_sync_json = json!({
        "v": 1,
        "hosts": {
            "host-peer": {
                "pull": {
                    "at": "2026-10-20T00:00:05.000Z",
                    "key": "default\u{0}proj-a\u{0}decisions/newer.md"
                },
                "push": "2026-10-20T00:00:05.000Z",
                "base": {},
                "remote": {},
                "pending": [],
                "conclusions": {
                    "native": 2,
                    "synced": 0,
                    "store": "host-db"
                },
                "conclusionsSent": {
                    "native": 0,
                    "synced": 0,
                    "store": "device-db"
                },
                "identityPass": {
                    "at": 1_792_540_800_000_i64,
                    "done": true,
                    "running": false,
                    "seen": true,
                    "pages": true,
                    "conclusions": true
                }
            }
        }
    });
    std::fs::write(
        &harness.state_file,
        serde_json::to_string(&legacy_sync_json).unwrap(),
    )
    .unwrap();

    // First post-upgrade sync: performs ONE safe full rescan (since: null / native: 0) and recovers all skipped
    // historical pages (content + expiry) and conclusions cleanly without touching healthy `proj-a`.
    let first = harness.sync().await;
    assert_eq!(
        first,
        json!({
            "pulled": 2,
            "pushed": 0,
            "conflicts": 0,
            "conclusions": { "pulled": 1, "pushed": 0 }
        })
    );
    assert_eq!(harness.pull_sinces, vec![Value::Null]);
    assert_eq!(
        harness.conclusion_pull_sinces[0]["native"],
        json!(0),
        "first post-upgrade sync must rewind conclusion cursor once"
    );
    {
        let dev = harness.device.state.lock().unwrap();
        assert_eq!(
            dev.pages
                .get(&(
                    "default".into(),
                    "legacy-proj-resolved".into(),
                    "decisions/old-live.md".into()
                ))
                .map(|p| p.body.as_str()),
            Some("Historical live decision.")
        );
        let retired = dev
            .pages
            .get(&(
                "default".into(),
                "legacy-proj-resolved".into(),
                "decisions/old-retired.md".into(),
            ))
            .expect("historical expired page recovered after upgrade");
        assert_eq!(retired.body, "Historical retired decision.");
        assert_eq!(
            retired.expires_at.as_deref(),
            Some("2026-10-20T00:00:02.000Z")
        );
        assert!(
            dev.synced
                .iter()
                .any(|c| c.project == "legacy-proj-resolved" && c.id == "h-old"),
            "historical conclusion recovered after upgrade"
        );
    }
    {
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(&harness.state_file).unwrap()).unwrap();
        assert_eq!(
            saved["hosts"]["host-peer"]["ambiguousRecoveryVersion"],
            json!(1),
            "upgrade marker must be persisted in sync.json"
        );
    }

    // Restart and sync again: MUST NOT rescan (cursors stay at T5 and seq 2)!
    harness.pull_sinces.clear();
    harness.conclusion_pull_sinces.clear();
    harness.device.state.lock().unwrap().writes.clear();
    harness.restart(9131).await;
    assert_eq!(
        harness.sync().await,
        json!({
            "pulled": 0,
            "pushed": 0,
            "conflicts": 0,
            "conclusions": { "pulled": 0, "pushed": 0 }
        })
    );
    assert_eq!(
        harness.pull_sinces,
        vec![json!({
            "at": "2026-10-20T00:00:05.000Z",
            "key": "default\u{0}proj-a\u{0}decisions/newer.md"
        })],
        "subsequent restart must NOT rewind pull cursor again"
    );
    assert_eq!(
        harness.conclusion_pull_sinces[0]["native"],
        json!(2),
        "subsequent restart must NOT rewind conclusion cursor again"
    );
    assert!(harness.device.state.lock().unwrap().writes.is_empty());
    harness.dispose().await;
}

#[tokio::test]
async fn desktop_sync_calls_the_native_link_and_preserves_the_host_error_marker() {
    let (events, _sender, mut frames) = crate::server::Events::capture();
    let link = super::Link {
        events,
        host: "memory-unpaired",
        sync: 1,
        test_link: false,
    };
    let fault = link
        .request("host.memory.pull", json!({}))
        .await
        .unwrap_err();
    assert_eq!(fault.code, "remote_unknown_device");
    assert!(
        fault.message.contains("[remote_unknown_device]"),
        "{}",
        fault.message
    );
    assert!(frames.try_recv().is_err(), "a native request reached main");
}
