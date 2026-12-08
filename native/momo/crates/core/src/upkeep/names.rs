//! A project the memory server cannot read by name (was `src/main/ai-memory/ambiguous-names.ts`): its name is also
//! another project's canonical or legacy key, so the server refuses the name as "ambiguous". Seen on 21 Oct 2026: a
//! paired computer's sync made a plain `momo` here, then this computer's own capture of that repository
//! made `momo` with the canonical key `momo`, and every read of the first failed.
//!
//! The server's own remedy is a rename by id. Only a project no checkout ever captured into is renamed: the listing
//! skips one a repository claimed, and the server's `/admin/rename-unclaimed-project` refuses (409) one with a folder or
//! a session, checked in the rename itself; an older server without that route answers 404 and nothing is renamed. The
//! new name is `<name>-unclaimed` (`-2`, `-3`, … when taken): names only, no file moves, reversible by renaming back.

use std::collections::HashSet;

use serde::Serialize;

use super::store::Store;
use crate::aimemory::client::{CODE_CONFLICT, CODE_NOT_FOUND, CODE_UNPROCESSABLE};
use crate::aimemory::ops::ProjectRef;
use crate::server::Fault;

/// Tries before giving up on one project: names may be taken as names or as keys the listing does not show.
const NAME_TRIES: usize = 5;

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct RenamedProject {
    pub workspace: String,
    pub from: String,
    pub to: String,
}

/// An ambiguous name no rename took: the server's last answer, so it is said rather than left unreadable unseen.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct RefusedRename {
    pub workspace: String,
    pub project: String,
    pub detail: String,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct NameRepair {
    pub renamed: Vec<RenamedProject>,
    pub refused: Vec<RefusedRename>,
}

fn key(workspace: &str, project: &str) -> String {
    format!("{workspace}\u{0}{project}")
}

/// A refusal that trying another destination name cannot clear: HTTP 409 Conflict (captured project, `ops.rs:6884`),
/// HTTP 404 Not Found (missing route or vanished project), or an unreachable server. HTTP 422 (`already taken`) keeps
/// retrying regardless of the project's literal name (e.g. a project named `"not found"`).
fn is_permanent_rename_refusal(fault: &Fault) -> bool {
    match fault.code.as_ref() {
        CODE_CONFLICT | CODE_NOT_FOUND | "memory_down" | "memory_tls" => true,
        CODE_UNPROCESSABLE => false,
        "memory_main" => {
            let msg = fault.message.as_str();
            msg == "Memory answered 409"
                || msg == "Memory answered 404"
                || msg.contains("was captured into; it is not renamed")
        }
        _ => false,
    }
}

pub async fn rename_ambiguous_projects(store: &Store) -> Result<NameRepair, Fault> {
    let listed = store.projects().await?;
    let mut taken: HashSet<String> = listed
        .iter()
        .map(|project| key(&project.workspace, &project.project))
        .collect();
    let mut repair = NameRepair::default();
    for project in &listed {
        // `_global` and the like are reserved scopes; a project a repository claimed keeps its name.
        let id = project.id.as_deref().filter(|id| !id.is_empty());
        let claimed = project
            .identity
            .as_deref()
            .is_some_and(|identity| !identity.is_empty());
        let Some(id) = id.filter(|_| !claimed && !project.project.starts_with('_')) else {
            continue;
        };
        let at = ProjectRef {
            workspace: project.workspace.clone(),
            project: project.project.clone(),
        };
        if store.name_status(&at).await? != "ambiguous" {
            continue;
        }
        let mut detail = "no free name".to_owned();
        let mut done = false;
        for n in 1..=NAME_TRIES {
            if done {
                break;
            }
            let to = if n == 1 {
                format!("{}-unclaimed", project.project)
            } else {
                format!("{}-unclaimed-{n}", project.project)
            };
            if taken.contains(&key(&project.workspace, &to)) {
                continue;
            }
            if let Err(fault) = store
                .rename_unclaimed_project(&project.workspace, id, &to)
                .await
            {
                let stop = is_permanent_rename_refusal(&fault);
                detail = fault.message;
                if stop {
                    break;
                }
                continue;
            }
            taken.insert(key(&project.workspace, &to));
            repair.renamed.push(RenamedProject {
                workspace: project.workspace.clone(),
                from: project.project.clone(),
                to,
            });
            done = true;
        }
        if !done {
            repair.refused.push(RefusedRename {
                workspace: project.workspace.clone(),
                project: project.project.clone(),
                detail,
            });
        }
    }
    Ok(repair)
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use serde_json::{Value, json};
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    use super::*;
    use crate::aimemory::client::Server;
    use crate::http::test_support::read_request;

    async fn mock_server(
        handler: impl Fn(&str, &str, &Value) -> (u16, Value) + Send + Sync + 'static,
    ) -> (Server, Arc<Mutex<Vec<(String, String, Value)>>>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_bg = Arc::clone(&seen);
        let handler = Arc::new(handler);
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let seen = Arc::clone(&seen_bg);
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let request = read_request(&mut socket).await;
                    let end = request
                        .windows(4)
                        .position(|window| window == b"\r\n\r\n")
                        .unwrap();
                    let head = String::from_utf8_lossy(&request[..end]);
                    let mut parts = head.lines().next().unwrap().split(' ');
                    let method = parts.next().unwrap().to_owned();
                    let path = parts.next().unwrap().to_owned();
                    let body: Value =
                        serde_json::from_slice(&request[end + 4..]).unwrap_or(Value::Null);
                    seen.lock()
                        .unwrap()
                        .push((method.clone(), path.clone(), body.clone()));
                    let (status, reply) = handler(&method, &path, &body);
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
        (
            Server {
                url: Some(url),
                data_dir: None,
            },
            seen,
        )
    }

    #[tokio::test]
    async fn captured_ambiguous_project_stops_after_one_refusal_and_other_projects_still_rename() {
        let (server, seen) = mock_server(|method, path, body| match (method, path) {
            ("GET", "/api/v1/projects") => (
                200,
                json!([
                    { "workspace_name": "default", "project_name": "legacy-proj", "page_count": 1, "last_updated": "2026-10-20T00:00:00Z", "project_id": "id-legacy" },
                    { "workspace_name": "default", "project_name": "org-legacy-proj", "page_count": 2, "last_updated": "2026-10-21T00:00:00Z", "project_id": "id-owner", "identity": "github.com/org/legacy-proj", "identity_source": "git_remote" },
                    { "workspace_name": "default", "project_name": "proj-a", "page_count": 1, "last_updated": "2026-10-19T00:00:00Z", "project_id": "id-a" },
                    { "workspace_name": "default", "project_name": "proj-b", "page_count": 1, "last_updated": "2026-10-18T00:00:00Z", "project_id": "id-b" },
                ]),
            ),
            ("GET", p) if p.contains("project=legacy-proj") || p.contains("project=proj-a") => {
                (200, json!({ "status": "ambiguous" }))
            }
            ("GET", p) if p.starts_with("/admin/project-coordinate") => {
                (200, json!({ "status": "exact" }))
            }
            ("POST", "/admin/rename-unclaimed-project") => {
                if body["project_id"] == "id-legacy" {
                    (
                        409,
                        json!({ "error": "invalid state: project id-legacy was captured into; it is not renamed" }),
                    )
                } else {
                    (200, json!({ "from": "proj-a", "to": body["to"] }))
                }
            }
            _ => (404, json!({ "error": "not found" })),
        })
        .await;

        let repair = rename_ambiguous_projects(&Store::http(server))
            .await
            .unwrap();
        assert_eq!(
            repair.renamed,
            vec![RenamedProject {
                workspace: "default".to_owned(),
                from: "proj-a".to_owned(),
                to: "proj-a-unclaimed".to_owned(),
            }]
        );
        assert_eq!(
            repair.refused,
            vec![RefusedRename {
                workspace: "default".to_owned(),
                project: "legacy-proj".to_owned(),
                detail: "invalid state: project id-legacy was captured into; it is not renamed"
                    .to_owned(),
            }]
        );
        let legacy_attempts = seen
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, p, b)| {
                m == "POST"
                    && p == "/admin/rename-unclaimed-project"
                    && b["project_id"] == "id-legacy"
            })
            .count();
        assert_eq!(
            legacy_attempts, 1,
            "captured project refusal must not retry 5 candidate names"
        );
    }

    #[tokio::test]
    async fn name_taken_refusal_retries_next_candidate_name() {
        let (server, _seen) = mock_server(|method, path, body| match (method, path) {
            ("GET", "/api/v1/projects") => (
                200,
                json!([
                    { "workspace_name": "default", "project_name": "alpha", "page_count": 1, "last_updated": null, "project_id": "id-alpha" },
                    { "workspace_name": "default", "project_name": "alpha-unclaimed", "page_count": 1, "last_updated": null, "project_id": "id-taken" },
                ]),
            ),
            ("GET", p) if p.contains("project=alpha&") || p.ends_with("project=alpha") => {
                (200, json!({ "status": "ambiguous" }))
            }
            ("GET", p) if p.starts_with("/admin/project-coordinate") => {
                (200, json!({ "status": "exact" }))
            }
            ("POST", "/admin/rename-unclaimed-project") => {
                if body["to"] == "alpha-unclaimed-2" {
                    (
                        422,
                        json!({ "error": "project name 'alpha-unclaimed-2' is already taken in this workspace" }),
                    )
                } else {
                    (200, json!({ "from": "alpha", "to": body["to"] }))
                }
            }
            _ => (404, json!({ "error": "not found" })),
        })
        .await;

        let repair = rename_ambiguous_projects(&Store::http(server))
            .await
            .unwrap();
        assert_eq!(
            repair.renamed,
            vec![RenamedProject {
                workspace: "default".to_owned(),
                from: "alpha".to_owned(),
                to: "alpha-unclaimed-3".to_owned(),
            }]
        );
        assert!(repair.refused.is_empty());
    }

    #[tokio::test]
    async fn project_literally_named_not_found_still_retries_422_taken_candidates() {
        let (server, _seen) = mock_server(|method, path, body| match (method, path) {
            ("GET", "/api/v1/projects") => (
                200,
                json!([
                    { "workspace_name": "default", "project_name": "not found", "page_count": 1, "last_updated": null, "project_id": "id-nf" },
                ]),
            ),
            ("GET", p) if p.starts_with("/admin/project-coordinate") => {
                (200, json!({ "status": "ambiguous" }))
            }
            ("POST", "/admin/rename-unclaimed-project") => {
                if body["to"] == "not found-unclaimed" {
                    (
                        422,
                        json!({ "error": "project name 'not found-unclaimed' is already taken in this workspace" }),
                    )
                } else {
                    (200, json!({ "from": "not found", "to": body["to"] }))
                }
            }
            _ => (404, json!({ "error": "not found" })),
        })
        .await;

        let repair = rename_ambiguous_projects(&Store::http(server))
            .await
            .unwrap();
        assert_eq!(
            repair.renamed,
            vec![RenamedProject {
                workspace: "default".to_owned(),
                from: "not found".to_owned(),
                to: "not found-unclaimed-2".to_owned(),
            }]
        );
        assert!(repair.refused.is_empty());
    }
}
