//! Native OAuth for HTTP MCP servers. Keep rotating credentials separate
//! from shareable definitions. Only the exact resource URL gets its token.
use super::{Duration, Fault, Path, R, Value, config, invalid, json, timeout};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use momo_base::http::{self, Request};
use sha2::{Digest, Sha256};
use std::sync::Mutex;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    sync::oneshot,
};
use url::Url;

fn failure() -> Fault {
    invalid("Could not complete MCP sign-in. Check the server URL and try again.")
}
fn endpoint(text: &str) -> R<Url> {
    Url::parse(text)
        .ok()
        .filter(|url| {
            url.username().is_empty()
                && url.password().is_none()
                && url.has_host()
                && (url.scheme() == "https"
                    || (url.scheme() == "http"
                        && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))))
        })
        .ok_or_else(failure)
}
fn field<'a>(doc: &'a Value, key: &str) -> R<&'a str> {
    doc[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(failure)
}
fn nonce() -> R<String> {
    let mut bytes = [0; 32];
    momo_base::sys::random(&mut bytes).map_err(|_| failure())?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}
async fn send(url: &str, data: Option<(&str, &str)>) -> R<Value> {
    let url = endpoint(url)?;
    let response = http::send_once(Request {
        url: url.as_str(),
        headers: &[
            ("accept", "application/json"),
            ("content-type", data.map_or("application/json", |d| d.0)),
        ],
        body: data.map(|d| d.1.as_bytes()),
        proxy: None,
    })
    .await
    .map_err(|_| failure())?;
    if !(200..300).contains(&response.status) {
        return Err(failure());
    }
    serde_json::from_slice(&response.body).map_err(|_| failure())
}
pub(super) async fn challenge(entry: &Value) -> bool {
    let Some(url) = entry["url"].as_str() else {
        return false;
    };
    let init = br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"Momo","version":"1"}}}"#;
    let check = http::status_once(Request {
        url,
        headers: &[
            ("content-type", "application/json"),
            ("accept", "application/json, text/event-stream"),
        ],
        body: (config::transport(entry) != "sse").then_some(init.as_slice()),
        proxy: None,
    });
    matches!(timeout(Duration::from_secs(3), check).await, Ok(Ok(401)))
}

async fn metadata(url: &Url, kind: &str) -> R<Value> {
    let origin = url.origin().ascii_serialization();
    let path = url.path().trim_end_matches('/');
    let mut targets = vec![format!("{origin}/.well-known/{kind}{path}")];
    if !path.is_empty() {
        targets.push(format!("{origin}/.well-known/{kind}"));
    }
    if kind == "oauth-authorization-server" {
        targets.push(format!("{origin}{path}/.well-known/openid-configuration"));
    }
    for target in targets {
        if let Ok(doc) = send(&target, None).await {
            return Ok(doc);
        }
    }
    Err(failure())
}

async fn token(mut info: Value, params: Vec<(&str, &str)>) -> R<Value> {
    let body = {
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        form.extend_pairs(params)
            .append_pair("client_id", field(&info, "clientId")?)
            .append_pair("resource", field(&info, "resource")?);
        if let Some(secret) = info["clientSecret"].as_str() {
            form.append_pair("client_secret", secret);
        }
        form.finish()
    };
    let response = send(
        field(&info, "tokenUrl")?,
        Some(("application/x-www-form-urlencoded", &body)),
    )
    .await?;
    info["access"] = json!(field(&response, "access_token")?);
    if response["refresh_token"].is_string() {
        info["refresh"] = response["refresh_token"].clone();
    }
    info["expires"] = json!(
        response["expires_in"]
            .as_u64()
            .map(|secs| crate::clock::wall_ms().saturating_add(secs.saturating_mul(1000)))
    );
    Ok(info)
}

async fn callback(listener: TcpListener, state: &str) -> R<String> {
    loop {
        let (mut stream, _) = listener.accept().await.map_err(|_| failure())?;
        let mut first = String::new();
        let mut reader = BufReader::new((&mut stream).take(8192));
        if !matches!(
            timeout(Duration::from_secs(3), reader.read_line(&mut first)).await,
            Ok(Ok(_))
        ) {
            continue;
        }
        let Some(path) = first
            .strip_prefix("GET ")
            .and_then(|s| s.split_whitespace().next())
            .filter(|s| s.starts_with("/callback?"))
        else {
            continue;
        };
        let Ok(url) = Url::parse(&format!("http://localhost{path}")) else {
            continue;
        };
        let value = |key: &str| {
            url.query_pairs()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.into_owned())
        };
        if value("state").as_deref() != Some(state) {
            continue;
        }
        let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\nReturn to Momo to finish signing in.").await;
        return value("code").ok_or_else(failure);
    }
}

async fn login<F: Future<Output = R<()>>>(
    root: &Path,
    entry: &Value,
    open: impl FnOnce(Url) -> F,
) -> R<Value> {
    let resource = field(entry, "url")?;
    let url = endpoint(resource)?;
    let protected = metadata(&url, "oauth-protected-resource")
        .await
        .unwrap_or_default();
    let issuer = endpoint(
        protected["authorization_servers"][0]
            .as_str()
            .unwrap_or(&url.origin().ascii_serialization()),
    )?;
    let server = metadata(&issuer, "oauth-authorization-server").await?;
    let mut page = endpoint(field(&server, "authorization_endpoint")?)?;
    let token_url = endpoint(field(&server, "token_endpoint")?)?;
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|_| failure())?;
    let redirect = format!(
        "http://{}/callback",
        listener.local_addr().map_err(|_| failure())?
    );
    let client = send(
        field(&server, "registration_endpoint")?,
        Some((
            "application/json",
            &json!({
                "client_name":"Momo","redirect_uris":[redirect],"token_endpoint_auth_method":"none",
                "grant_types":["authorization_code","refresh_token"],"response_types":["code"]
            })
            .to_string(),
        )),
    )
    .await?;
    let id = field(&client, "client_id")?;
    let state = nonce()?;
    let verifier = nonce()?;
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    page.query_pairs_mut().extend_pairs([
        ("client_id", id),
        ("response_type", "code"),
        ("redirect_uri", &redirect),
        ("resource", resource),
        ("state", &state),
        ("code_challenge_method", "S256"),
        ("code_challenge", &challenge),
    ]);
    if let Some(scopes) = protected["scopes_supported"].as_array() {
        page.query_pairs_mut().append_pair(
            "scope",
            &scopes
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" "),
        );
    }
    open(page).await?;
    let code = callback(listener, &state).await?;
    let registration = json!({
        "tokenUrl":token_url.as_str(), "resource":resource,
        "clientId":id, "clientSecret":client["client_secret"]
    });
    let info = token(
        registration,
        vec![
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("redirect_uri", &redirect),
            ("code_verifier", &verifier),
        ],
    )
    .await?;
    config::update(root, "mcp-auth.json", |doc| {
        doc[resource] = info;
        Ok(())
    })?;
    Ok(json!({"ok":true}))
}

static ACTIVE: Mutex<Option<(String, Option<oneshot::Sender<()>>)>> = Mutex::new(None);
struct Guard;
impl Drop for Guard {
    fn drop(&mut self) {
        ACTIVE.lock().unwrap().take();
    }
}
pub(super) async fn sign_in(root: &Path, name: &str, entry: &Value, budget: Duration) -> R<Value> {
    let (abort, stop) = oneshot::channel();
    {
        let mut active = ACTIVE.lock().unwrap();
        if let Some((busy, _)) = &*active {
            return Err(Fault::new(
                "oauth_busy",
                format!("Sign-in for {busy} is in progress."),
            ));
        }
        *active = Some((name.into(), Some(abort)));
    }
    let _guard = Guard;
    tokio::select! {
        biased;
        _ = stop => Ok(json!({"ok":false,"error":"cancelled"})),
        result = timeout(budget, login(root, entry, |page| async move {
            crate::ipc::shell_request::<Value>("shell.openExternal", &json!({"url":page.as_str()})).await?;
            Ok(())
        })) => result.map_err(|_|failure())?,
    }
}
pub(super) fn cancel(name: &str) -> Value {
    let mut active = ACTIVE.lock().unwrap();
    if let Some((busy, sender)) = active.as_mut()
        && busy == name
        && let Some(sender) = sender.take()
    {
        let _ = sender.send(());
        return json!({"cancelled":true});
    }
    json!({"cancelled":false})
}

pub(super) async fn refresh(root: &Path) -> bool {
    let Ok(Value::Object(auth)) = config::read(root, "mcp-auth.json") else {
        return false;
    };
    let mut changed = false;
    for (url, entry) in auth {
        if entry["expires"]
            .as_u64()
            .is_none_or(|at| at > crate::clock::wall_ms() + 300_000)
        {
            continue;
        }
        let Some(refresh) = entry["refresh"].as_str() else {
            continue;
        };
        let request = token(
            entry.clone(),
            vec![("grant_type", "refresh_token"), ("refresh_token", refresh)],
        );
        if let Ok(Ok(updated)) = timeout(Duration::from_secs(30), request).await {
            let _ = config::update(root, "mcp-auth.json", |doc| {
                if doc[&url] == entry {
                    doc[&url] = updated;
                    changed = true;
                }
                Ok(())
            });
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::test_support::read_request;
    use tokio::net::TcpStream;

    #[tokio::test]
    async fn cancelling_an_in_progress_mcp_login_releases_the_slot_without_writing() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join(".momo");
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let entry = json!({"url":format!("http://{}/mcp",listener.local_addr().unwrap())});
        let budget = Duration::from_secs(10);
        let pending = sign_in(&root, "docs", &entry, budget);
        let cancel_first = async {
            let _connection = timeout(budget, listener.accept()).await.unwrap().unwrap();
            let busy = sign_in(&root, "other", &entry, budget).await.unwrap_err();
            assert_eq!(busy.code, "oauth_busy");
            assert_eq!(cancel("other")["cancelled"], false);
            assert_eq!(cancel("docs")["cancelled"], true);
        };
        let (result, _) = tokio::join!(pending, cancel_first);
        assert_eq!(result.unwrap()["ok"], false);
        assert!(ACTIVE.lock().unwrap().is_none());
        assert!(!root.exists());
    }

    #[tokio::test]
    async fn mcp_sign_in_checks_state_pkce_and_rotates_the_native_token() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join(".momo");
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let resource = format!("{origin}/mcp");
        let (send, receive) = oneshot::channel::<String>();
        let page_url = origin.clone();
        let server = tokio::spawn(async move {
            let mut challenge = Some(receive);
            for route in [
                "/.well-known/oauth-protected-resource/mcp",
                "/.well-known/oauth-authorization-server/auth",
                "/register",
                "/token",
                "/refresh",
            ] {
                let (mut stream, _) = listener.accept().await.unwrap();
                let request = String::from_utf8(read_request(&mut stream).await).unwrap();
                let path = request.split_whitespace().nth(1).unwrap();
                assert_eq!(path, if route == "/refresh" { "/token" } else { route });
                let body = request.split_once("\r\n\r\n").unwrap().1;
                let response = match route {
                    "/register" => {
                        let doc: Value = serde_json::from_str(body).unwrap();
                        assert!(
                            doc["redirect_uris"][0]
                                .as_str()
                                .unwrap()
                                .starts_with("http://127.0.0.1:")
                        );
                        json!({"client_id":"test-client"})
                    }
                    "/token" => {
                        let verifier = url::form_urlencoded::parse(body.as_bytes())
                            .find(|(k, _)| k == "code_verifier")
                            .unwrap()
                            .1;
                        assert_eq!(
                            challenge.take().unwrap().await.unwrap(),
                            URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
                        );
                        assert!(body.contains("code=ok"));
                        json!({"access_token":"old","refresh_token":"rotate","expires_in":1})
                    }
                    "/refresh" => {
                        assert!(body.contains("refresh_token=rotate"));
                        json!({"access_token":"fresh","refresh_token":"rotated","expires_in":3600})
                    }
                    _ if path.ends_with("/mcp") => {
                        json!({"authorization_servers":[format!("{origin}/auth")]})
                    }
                    _ => {
                        json!({"issuer":format!("{origin}/auth"),"authorization_endpoint":format!("{origin}/authorize"),
                        "token_endpoint":format!("{origin}/token"),"registration_endpoint":format!("{origin}/register")})
                    }
                };
                let response = response.to_string();
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
                    response.len()
                );
                stream.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        let entry = json!({"url":resource});
        let result = login(&root, &entry, |page| async move {
            assert_eq!(
                page.as_str().split('?').next().unwrap(),
                format!("{page_url}/authorize")
            );
            let arg = |key: &str| {
                page.query_pairs()
                    .find(|(k, _)| k == key)
                    .unwrap()
                    .1
                    .into_owned()
            };
            let callback = Url::parse(&arg("redirect_uri")).unwrap();
            send.send(arg("code_challenge")).unwrap();
            for state in [String::from("incorrect"), arg("state")] {
                let mut stream = TcpStream::connect(("127.0.0.1", callback.port().unwrap()))
                    .await
                    .unwrap();
                stream
                    .write_all(
                        format!("GET /callback?state={state}&code=ok HTTP/1.1\r\n\r\n").as_bytes(),
                    )
                    .await
                    .unwrap();
            }
            Ok(())
        });
        assert_eq!(
            timeout(Duration::from_secs(10), result)
                .await
                .unwrap()
                .unwrap(),
            json!({"ok":true})
        );
        assert!(refresh(&root).await);
        server.await.unwrap();
        let auth = config::read(&root, "mcp-auth.json").unwrap();
        assert_eq!(auth[&resource]["access"], "fresh");
        assert_eq!(auth[&resource]["refresh"], "rotated");
        assert!(!refresh(&root).await);
        assert!(!home.path().join(".omp").exists());
    }
}
