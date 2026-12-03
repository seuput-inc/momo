//! Regression tests for memory sync (`memsync`) covering legacy-key / captured project collisions, per-project
//! isolation across pull/push/conclusions, phase isolation against older hosts, and fail-closed transient errors.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};
use tokio::net::TcpListener;

use crate::aimemory::client::{Server, ambiguous_project};
use crate::fs::disk::make_temp_dir;
use crate::http::tests::read_request;
use crate::server::{Fault, Registry};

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
    fail_read_once: HashSet<String>,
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
            fail_read_once: HashSet::new(),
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
        self.version += 1;
        let at = self.next_time();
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
                expires_at: None,
                id: format!("v{}", self.version),
                updated_at: at,
            },
        );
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
                if tail.is_empty() {
                    let list: Vec<Value> = self
                        .pages
                        .values()
                        .filter(|page| page.workspace == ws && page.project == proj)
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
                        .get(&(ws.to_owned(), proj.to_owned(), page_path.to_owned()))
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
}

impl SyncHarness {
    async fn start(sync_id: u64, device: MockMemoryState, host: MockMemoryState) -> Self {
        let dir = make_temp_dir(&format!("momo-memsync-test-{sync_id}-")).unwrap();
        let state_file = dir.join("sync.json");
        let (client, server) = tokio::io::duplex(1 << 20);
        let (server_read, server_write) = tokio::io::split(server);
        let mut registry = Registry::default();
        super::register(&mut registry);
        tokio::spawn(crate::serve(server_read, server_write, registry));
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
        };
        assert_eq!(harness.next().await["event"], "ready");
        harness
    }

    async fn next(&mut self) -> Value {
        let mut line = String::new();
        tokio::time::timeout(Duration::from_secs(30), self.lines.read_line(&mut line))
            .await
            .expect("memsync core did not respond within 30s")
            .unwrap();
        serde_json::from_str(&line).unwrap()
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
    assert!(ambiguous_project(&Fault::new(
        "memory_refused",
        "project 'legacy-proj' is ambiguous in workspace 'default': it is the name of project 'legacy-proj' and the legacy key of project 'org-legacy-proj'"
    )));
    assert!(ambiguous_project(&Fault::new(
        "memory_refused",
        "project name 'legacy-proj' is ambiguous in this workspace"
    )));
    assert!(!ambiguous_project(&Fault::new(
        "memory_refused",
        "Memory answered 500"
    )));
    assert!(!ambiguous_project(&Fault::new(
        "memory_refused",
        "precondition failed"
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
