//! How a request reaches the memory server: its address, the root token, one REST exchange (`send`) and one MCP
//! `tools/call` (`tool`), with the faults they answer.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::sync::OnceCell;
use tokio::task::JoinSet;

use super::stamp::{self, Stamped};
use super::value::{get, rows, text};
use crate::fs::order::js_trim;
use crate::http::{self, Request};
use crate::json::whole_surrogates;
use crate::server::Fault;

/// `/healthz` answers at once or the server is not up.
const HEALTH_TIMEOUT: Duration = Duration::from_secs(2);
/// A read the server aggregates (`projects`, a sync pull) over a store of millions of observations can take well past
/// ten seconds on a busy machine while `/healthz` still answers at once.
pub const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// A lint pass, a sweep and a write touch the disk and the index: more time than a read.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(60);

/// The shortest token taken out of a fault's words; a shorter one would blank ordinary text.
const TOKEN_MIN: usize = 8;

/// Where the server is, as main knows it now: its URL (`null` before setup found one) and ai-memory's data folder
/// (`null` before the plan named it).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Server {
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub data_dir: Option<String>,
}

/// Each data folder's root token, shared by every `Client`: a request (and every poll's status read) takes it without
/// reading the file again until the file changed, as when `init` wrote a new one (`stamp.rs`).
static TOKENS: Stamped<Option<String>> = Stamped::new();

/// The token in `file`, trimmed; none when it holds nothing else. A read that failed stays a failure, so the cache
/// never keeps it (`Stamped::read`).
fn read_token(file: &Path) -> std::io::Result<Option<String>> {
    let bytes = stamp::read(file)?;
    Ok(
        Some(js_trim(&String::from_utf8_lossy(&bytes)).to_owned())
            .filter(|token| !token.is_empty()),
    )
}

/// One request's view of the server. The token is taken once per request of the core, at its first use.
pub struct Client {
    server: Server,
    token: OnceCell<Option<String>>,
}

/// Structured HTTP refusal codes produced by [`Client::send`].
pub const CODE_AMBIGUOUS_PROJECT: &str = "memory_ambiguous_project";
pub const CODE_CONFLICT: &str = "memory_conflict";
pub const CODE_NOT_FOUND: &str = "memory_not_found";
pub const CODE_UNPROCESSABLE: &str = "memory_unprocessable";
pub const CODE_REFUSED: &str = "memory_refused";

/// Exact `ai-memory` wording for `ScopeResolutionError::ProjectNameAmbiguous` and `StoreError::ProjectNameAmbiguous`.
fn matches_ambiguous_project_message(error: &str) -> bool {
    if let Some(rest) = error.strip_prefix("project '") {
        return rest.contains("' is ambiguous in workspace '");
    }
    if let Some(rest) = error.strip_prefix("project name '") {
        return rest.contains("' is ambiguous in this workspace");
    }
    false
}

/// Classifies a non-2xx HTTP response from the memory server using both status code and structured error wording so
/// literal project names (e.g. `"this is ambiguous"`, `"not found"`) never trigger false positives.
pub fn classify_http_error(status: u16, error: &str) -> &'static str {
    match status {
        400 if matches_ambiguous_project_message(error) => CODE_AMBIGUOUS_PROJECT,
        404 => CODE_NOT_FOUND,
        409 => CODE_CONFLICT,
        422 => CODE_UNPROCESSABLE,
        _ => CODE_REFUSED,
    }
}

/// Nothing answered at the server's address: no URL known, the connection refused or broken.
pub fn down() -> Fault {
    Fault::new("memory_down", "Memory is not running")
}

/// The server took the request but gave no answer within its bound: it runs, it is busy. Never `down`, so a slow
/// query is not reported as a stopped server.
pub fn timed_out() -> Fault {
    Fault::new("memory_timeout", "Memory did not answer in time")
}

/// A JSON text as `response.json()` read it: a byte order mark dropped, bytes that are no UTF-8 as U+FFFD.
fn parse(body: &[u8]) -> Result<Value, serde_json::Error> {
    let body = body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(body);
    serde_json::from_str(&whole_surrogates(&String::from_utf8_lossy(body)))
}

impl Client {
    pub fn new(server: Server) -> Arc<Client> {
        Arc::new(Client {
            server,
            token: OnceCell::new(),
        })
    }

    /// The root bearer token `init` wrote into `<data dir>/auth-tokens/default`, or none before it has.
    pub async fn token(&self) -> Option<&str> {
        self.token
            .get_or_init(|| async {
                let file = Path::new(self.server.data_dir.as_deref()?)
                    .join("auth-tokens")
                    .join("default");
                tokio::task::spawn_blocking(move || TOKENS.read(&file, read_token).ok().flatten())
                    .await
                    .ok()?
            })
            .await
            .as_deref()
    }

    /// A failure in the server's words. The token is never among them: a server that echoed it reads `***`.
    pub fn fault(&self, code: &'static str, message: &str) -> Fault {
        match self.token.get() {
            Some(Some(token)) if token.len() >= TOKEN_MIN => {
                Fault::new(code, message.replace(token.as_str(), "***"))
            }
            _ => Fault::new(code, message),
        }
    }

    /// `/healthz` answers 2xx within two seconds (no token needed).
    pub async fn healthy(&self) -> bool {
        let Some(url) = self.server.url.as_deref() else {
            return false;
        };
        let url = format!("{url}/healthz");
        let request = Request {
            url: &url,
            headers: &[],
            body: None,
            proxy: None,
        };
        matches!(
            tokio::time::timeout(HEALTH_TIMEOUT, http::status(request)).await,
            Ok(Ok(200..=299))
        )
    }

    pub async fn get(&self, path: &str) -> Result<Value, Fault> {
        self.send(path, None, READ_TIMEOUT, None).await
    }

    pub async fn post(&self, path: &str, body: &Value) -> Result<Value, Fault> {
        self.send(path, Some(body), WRITE_TIMEOUT, None).await
    }

    /// One exchange: the server's JSON for a 2xx; its `error` text, else `Memory answered <status>`, for anything
    /// else; `Memory's TLS connection failed: <why>` when no TLS connection came about; `Memory is not running` when
    /// nothing answered; `Memory did not answer in time` when no answer came in `timeout`.
    async fn send(
        &self,
        path: &str,
        body: Option<&Value>,
        timeout: Duration,
        accept: Option<&str>,
    ) -> Result<Value, Fault> {
        let url = self.server.url.as_deref().ok_or_else(down)?;
        let bearer = self.token().await.map(|token| format!("Bearer {token}"));
        let mut headers = Vec::new();
        if let Some(bearer) = &bearer {
            headers.push(("authorization", bearer.as_str()));
        }
        let body = match body {
            Some(body) => {
                headers.push(("content-type", "application/json"));
                Some(serde_json::to_vec(body).map_err(Fault::internal)?)
            }
            None => None,
        };
        if let Some(accept) = accept {
            headers.push(("accept", accept));
        }
        let url = format!("{url}{path}");
        let request = Request {
            url: &url,
            headers: &headers,
            body: body.as_deref(),
            proxy: None,
        };
        let response = match tokio::time::timeout(timeout, http::send(request)).await {
            Ok(Ok(response)) => response,
            Ok(Err(http::Failure::Tls(why))) => {
                let message = format!("Memory's TLS connection failed: {why}");
                return Err(self.fault("memory_tls", &message));
            }
            Ok(Err(_)) => return Err(down()),
            Err(_) => return Err(timed_out()),
        };
        if !(200..300).contains(&response.status) {
            let detail = parse(&response.body).unwrap_or_default();
            let error = text(get(&detail, "error"));
            let code = classify_http_error(response.status, error);
            return Err(match error {
                "" => Fault::new(code, format!("Memory answered {}", response.status)),
                error => self.fault(code, error),
            });
        }
        parse(&response.body).map_err(|error| Fault::new("memory_json", error.to_string()))
    }

    /// A tool the REST surface has no route for: MCP `tools/call`, one request, no session. Answers the object the
    /// tool's text holds (null when it holds none).
    pub async fn tool(&self, name: &str, arguments: Map<String, Value>) -> Result<Value, Fault> {
        let request = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": name, "arguments": arguments },
        });
        let accept = Some("application/json, text/event-stream");
        let body = self
            .send("/mcp", Some(&request), WRITE_TIMEOUT, accept)
            .await?;
        if let Value::String(message) = get(get(&body, "error"), "message") {
            return Err(self.fault("memory_tool", message));
        }
        let result = get(&body, "result");
        let said: String = rows(get(result, "content"))
            .map(|part| text(get(part, "text")))
            .collect();
        if get(result, "isError") == &Value::Bool(true) {
            return Err(match said.as_str() {
                "" => Fault::new("memory_tool", format!("{name} failed")),
                said => self.fault("memory_tool", said),
            });
        }
        Ok(serde_json::from_str(&whole_surrogates(&said)).unwrap_or_default())
    }
}

/// The server refused a REST conditional write (`409 Conflict`) because the page moved on from `expected_page_id` or
/// `create_only`. Never matches `400` / `memory_ambiguous_project` even for a project literally named `"precondition"`.
pub fn http_precondition(fault: &Fault) -> bool {
    fault.code == CODE_CONFLICT && fault.message.to_ascii_lowercase().contains("precondition")
}

/// The server refused a conditional write because the page is not the version named: HTTP `409` on REST routes, or
/// an MCP `memory_write_page` precondition refusal (never a `400` / `memory_ambiguous_project` error for a project
/// literally named `"precondition"`).
pub fn precondition(fault: &Fault) -> bool {
    if http_precondition(fault) {
        return true;
    }
    if fault.code != "memory_tool" || matches_ambiguous_project_message(&fault.message) {
        return false;
    }
    let message = fault.message.to_ascii_lowercase();
    message.starts_with("precondition")
        || message.contains("precondition_failed")
        || message.contains("precondition failed")
}

/// The server refused a project name as ambiguous (`400 Bad Request` with `ProjectNameAmbiguous` wording, e.g. a
/// captured project whose name collides with another project's canonical or legacy key).
pub fn ambiguous_project(fault: &Fault) -> bool {
    fault.code == CODE_AMBIGUOUS_PROJECT
}

/// Runs `jobs` side by side and answers their results in the order given, as `Promise.all` over them did. Dropping
/// the wait ends them.
pub async fn together<T, F>(jobs: Vec<F>) -> Result<Vec<T>, Fault>
where
    T: Send + 'static,
    F: Future<Output = T> + Send + 'static,
{
    let mut set = JoinSet::new();
    let mut answers: Vec<Option<T>> = jobs.iter().map(|_| None).collect();
    for (index, job) in jobs.into_iter().enumerate() {
        set.spawn(async move { (index, job.await) });
    }
    while let Some(joined) = set.join_next().await {
        let (index, answer) =
            joined.map_err(|_| Fault::new("internal", "A memory read panicked"))?;
        answers[index] = Some(answer);
    }
    Ok(answers.into_iter().flatten().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aimemory::tests::{data_dir, fake};

    fn client(url: &str, dir: &Path) -> Arc<Client> {
        Client::new(Server {
            url: Some(url.to_owned()),
            data_dir: Some(dir.to_string_lossy().into_owned()),
        })
    }

    #[tokio::test]
    async fn reads_an_unchanged_token_once_across_clients() {
        use crate::aimemory::stamp::{long_ago, reads};
        let dir = data_dir(Some("token-one-0001"));
        let file = dir.join("auth-tokens").join("default");
        long_ago(&file, 0);
        async fn token_in(dir: &Path) -> Option<String> {
            client("http://127.0.0.1:1", dir)
                .token()
                .await
                .map(str::to_owned)
        }
        for _ in 0..3 {
            assert_eq!(token_in(&dir).await.as_deref(), Some("token-one-0001"));
        }
        assert_eq!(reads(&file), 1);

        // A new token of the same length, written later, is read again.
        std::fs::write(&file, "token-two-0002").unwrap();
        long_ago(&file, 5);
        assert_eq!(token_in(&dir).await.as_deref(), Some("token-two-0002"));
        assert_eq!(reads(&file), 2);

        // One written just now is read by every client until its time is safely past.
        std::fs::write(&file, "token-three-03").unwrap();
        for _ in 0..2 {
            assert_eq!(token_in(&dir).await.as_deref(), Some("token-three-03"));
        }
        assert_eq!(reads(&file), 4);

        std::fs::remove_file(&file).unwrap();
        assert_eq!(token_in(&dir).await, None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_refused_connection_is_memory_down() {
        let dir = data_dir(None);
        // Port 1 on loopback: nothing listens, the connection is refused at once.
        let fault = client("http://127.0.0.1:1", &dir)
            .get("/api/v1/projects")
            .await
            .unwrap_err();
        assert_eq!(
            (fault.code.as_ref(), fault.message.as_str()),
            ("memory_down", "Memory is not running")
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_read_past_its_bound_is_a_timeout_not_a_stopped_server() {
        let dir = data_dir(None);
        let server = fake(json!({
            "GET /healthz": {"json": {}},
            "GET /api/v1/projects": {"json": [], "delayMs": 2_000},
        }))
        .await;
        let client = client(&server.url, &dir);
        let fault = client
            .send("/api/v1/projects", None, Duration::from_millis(200), None)
            .await
            .unwrap_err();
        assert_eq!(
            (fault.code.as_ref(), fault.message.as_str()),
            ("memory_timeout", "Memory did not answer in time")
        );
        // The server runs all along: its health check still answers.
        assert!(client.healthy().await);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_heavy_read_longer_than_the_old_ten_seconds_answers() {
        assert!(READ_TIMEOUT >= Duration::from_secs(30));
        assert!(HEALTH_TIMEOUT <= Duration::from_secs(3));
        let dir = data_dir(None);
        let server = fake(json!({
            "GET /api/v1/projects": {"json": [{"name": "p"}], "delayMs": 10_500},
        }))
        .await;
        let answer = client(&server.url, &dir)
            .get("/api/v1/projects")
            .await
            .unwrap();
        assert_eq!(answer, json!([{"name": "p"}]));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn classifies_http_status_and_structured_error_without_project_name_false_positives() {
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
        // Literal project name "this is ambiguous" must NEVER be misclassified as ambiguous_project.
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
                "project name 'this is ambiguous' is already taken in this workspace"
            ),
            CODE_UNPROCESSABLE
        );
        assert_eq!(
            classify_http_error(500, "internal server error: this is ambiguous"),
            CODE_REFUSED
        );
        assert_eq!(
            classify_http_error(400, "invalid workspace name: this is ambiguous"),
            CODE_REFUSED
        );
        // Literal project name "not found" returning 422 stays unprocessable, not 404.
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
            classify_http_error(503, "service unavailable"),
            CODE_REFUSED
        );

        assert!(ambiguous_project(&Fault::new(
            CODE_AMBIGUOUS_PROJECT,
            "project 'legacy-proj' is ambiguous in workspace 'default'"
        )));
        assert!(!ambiguous_project(&Fault::new(
            CODE_NOT_FOUND,
            "project 'this is ambiguous' not found in workspace 'default'"
        )));
        assert!(!ambiguous_project(&Fault::new(
            CODE_REFUSED,
            "project 'legacy-proj' is ambiguous in workspace 'default'"
        )));
        assert!(!ambiguous_project(&Fault::new(
            "memory_down",
            "Memory is not running"
        )));

        // Precondition matching is restricted to HTTP 409 conflict (and real MCP tool precondition refusals);
        // a 400 ambiguous-project refusal for a project literally named "precondition" must NEVER match.
        let ambig_precondition = Fault::new(
            classify_http_error(
                400,
                "project 'precondition' is ambiguous in workspace 'default': it is the name of project 'precondition' and the legacy key of project 'org-precondition'",
            ),
            "project 'precondition' is ambiguous in workspace 'default': it is the name of project 'precondition' and the legacy key of project 'org-precondition'",
        );
        assert_eq!(ambig_precondition.code, CODE_AMBIGUOUS_PROJECT);
        assert!(ambiguous_project(&ambig_precondition));
        assert!(!http_precondition(&ambig_precondition));
        assert!(!precondition(&ambig_precondition));
        assert!(!precondition(&Fault::new(
            CODE_REFUSED,
            "project 'precondition' failed with 500"
        )));
        assert!(!precondition(&Fault::new(
            CODE_CONFLICT,
            "invalid state: project 1234 was captured into; it is not renamed"
        )));
        assert!(!precondition(&Fault::new(
            "memory_tool",
            "project 'precondition' is ambiguous in workspace 'default'"
        )));
        let real_http_precondition = Fault::new(
            classify_http_error(409, "Precondition failed for a.md: latest is pg-8"),
            "Precondition failed for a.md: latest is pg-8",
        );
        assert!(http_precondition(&real_http_precondition));
        assert!(precondition(&real_http_precondition));
        assert!(precondition(&Fault::new(
            "memory_tool",
            "precondition_failed: page moved"
        )));
        assert!(precondition(&Fault::new(
            "memory_tool",
            "precondition failed for a.md: expected pg-2, found pg-3"
        )));
    }
}
