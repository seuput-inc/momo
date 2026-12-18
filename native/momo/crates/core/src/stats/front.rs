use std::convert::Infallible;
use std::net::Ipv4Addr;
use std::time::Duration;

use http_body_util::{BodyExt, Empty, Full, Limited, combinators::UnsyncBoxBody};
use hyper::body::{Body, Bytes, Incoming};
use hyper::header::{AUTHORIZATION, HOST, HeaderValue, ORIGIN};
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use url::form_urlencoded;

use super::Endpoint;
use super::page::{Query, page};
use crate::server::Fault;

pub(super) type HttpError = (u16, &'static str);
type Out = UnsyncBoxBody<Bytes, hyper::Error>;

#[derive(Clone)]
pub(super) struct Target {
    pub port: u16,
    pub bearer: HeaderValue,
}

pub(super) fn bearer() -> std::io::Result<HeaderValue> {
    let mut bytes = [0; 32];
    crate::sys::random(&mut bytes)?;
    let mut value = HeaderValue::from_str(&format!("Bearer {}", crate::hex(&bytes)))
        .expect("hex is a valid header value");
    value.set_sensitive(true);
    Ok(value)
}

impl Target {
    fn authorized(&self, headers: &hyper::HeaderMap) -> bool {
        let values = headers.get_all(AUTHORIZATION);
        let mut auth = values.iter();
        auth.next()
            .is_some_and(|value| value.as_bytes().ct_eq(self.bearer.as_bytes()).into())
            && auth.next().is_none()
    }

    async fn send<B>(&self, mut request: Request<B>) -> Result<Response<Incoming>, HttpError>
    where
        B: Body<Data = Bytes> + Send + Unpin + 'static,
        B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        let headers = request.headers_mut();
        headers.insert(HOST, format!("127.0.0.1:{}", self.port).parse().unwrap());
        headers.insert(AUTHORIZATION, self.bearer.clone());
        headers.remove(ORIGIN);
        send(self.port, request).await
    }
}

async fn send<B>(port: u16, request: Request<B>) -> Result<Response<Incoming>, HttpError>
where
    B: Body<Data = Bytes> + Send + Unpin + 'static,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    let bad = (502, "Stats server is not answering");
    let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .map_err(|_| bad)?;
    let (mut client, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|_| bad)?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    client.send_request(request).await.map_err(|_| bad)
}

fn json_response(status: u16, value: &Value) -> Response<Out> {
    let mut response = Response::new(
        Full::new(Bytes::from(value.to_string()))
            .map_err(|never| match never {})
            .boxed_unsync(),
    );
    *response.status_mut() =
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    response.headers_mut().insert(
        "content-type",
        hyper::header::HeaderValue::from_static("application/json"),
    );
    response
}

fn local_origin(headers: &hyper::HeaderMap, port: u16) -> bool {
    let hosts = headers.get_all(HOST);
    let mut hosts = hosts.iter();
    let Some(host) = hosts.next().and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let origins = headers.get_all(ORIGIN);
    let mut origins = origins.iter();
    hosts.next().is_none()
        && (host == format!("127.0.0.1:{port}") || host == format!("localhost:{port}"))
        && origins.next().is_none_or(|origin| {
            origin.to_str().ok().and_then(|s| s.strip_prefix("http://")) == Some(host)
        })
        && origins.next().is_none()
}

async fn route(
    local: &Target,
    upstream: &Target,
    db: &mpsc::Sender<Query>,
    req: Request<Incoming>,
) -> Result<Response<Out>, Infallible> {
    let answer = if !local_origin(req.headers(), local.port) {
        Err((403, "Local dashboard requests only"))
    } else if !local.authorized(req.headers()) {
        Err((401, "Stats authentication required"))
    } else if req.uri().authority().is_some()
        || req.uri().scheme().is_some()
        || req.method() == Method::CONNECT
    {
        Err((400, "Invalid request target"))
    } else if req.method() == Method::GET && req.uri().path() == "/api/stats/requests" {
        page(req.uri().query().unwrap_or_default(), db)
            .await
            .map(|value| json_response(200, &value))
    } else {
        upstream
            .send(req)
            .await
            .map(|res| res.map(BodyExt::boxed_unsync))
    };
    Ok(
        answer
            .unwrap_or_else(|(status, message)| json_response(status, &json!({"error": message}))),
    )
}

pub(super) async fn serve(endpoint: &Endpoint, upstream: Target) -> std::io::Result<()> {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            accepted = endpoint.listener.accept() => {
                let (stream, _) = accepted?;
                let db = endpoint.queries.clone();
                let local = endpoint.local.clone();
                let upstream = upstream.clone();
                connections.spawn(async move {
                    let _ = hyper::server::conn::http1::Builder::new().serve_connection(
                        TokioIo::new(stream), service_fn(|req| route(&local, &upstream, &db, req)),
                    ).await;
                });
            }
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
        }
    }
}

fn method(path: &str) -> Option<Method> {
    match path {
        "/api/sync" => Some(Method::POST),
        "/api/status"
        | "/api/stats/overview"
        | "/api/stats/model-dashboard"
        | "/api/stats/costs"
        | "/api/stats/frustration"
        | "/api/stats/tools"
        | "/api/stats/providers"
        | "/api/stats/provider-windows"
        | "/api/stats/requests"
        | "/api/stats/errors"
        | "/api/stats/models"
        | "/api/stats/folders"
        | "/api/stats/gain" => Some(Method::GET),
        _ if path
            .strip_prefix("/api/request/")
            .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())) =>
        {
            Some(Method::GET)
        }
        _ => None,
    }
}

#[derive(Deserialize)]
pub(super) struct Fetch {
    pub id: u64,
    path: String,
    #[serde(default)]
    params: std::collections::BTreeMap<String, String>,
}

pub(super) async fn fetch(
    local: &Target,
    p: Fetch,
) -> Result<Box<serde_json::value::RawValue>, Fault> {
    let verb = method(&p.path).ok_or_else(|| {
        Fault::new(
            "invalid_stats_path",
            format!("Invalid stats path: {}", p.path),
        )
    })?;
    let mut path = p.path;
    if !p.params.is_empty() {
        path.push('?');
        let offset = path.len();
        path = form_urlencoded::Serializer::for_suffix(path, offset)
            .extend_pairs(p.params)
            .finish();
    }
    let request = Request::builder()
        .method(verb)
        .uri(path)
        .body(Empty::<Bytes>::new())
        .map_err(|_| Fault::new("invalid_stats_path", "Invalid stats path"))?;
    tokio::time::timeout(Duration::from_secs(15), async {
        let res = local
            .send(request)
            .await
            .map_err(|(_, msg)| Fault::new("stats_api_error", msg))?;
        let status = res.status();
        if !status.is_success() {
            let reason = res
                .extensions()
                .get::<hyper::ext::ReasonPhrase>()
                .and_then(|reason| std::str::from_utf8(reason.as_bytes()).ok())
                .or_else(|| status.canonical_reason())
                .unwrap_or_default();
            return Err(Fault::new(
                "stats_api_error",
                format!("Stats API error: {} {reason}", status.as_u16()),
            ));
        }
        let body = Limited::new(res.into_body(), crate::http::BODY_MAX)
            .collect()
            .await
            .map_err(|_| Fault::new("stats_api_error", "Could not read stats response"))?
            .to_bytes();
        serde_json::from_slice(&body).map_err(|e| Fault::new("stats_api_error", e.to_string()))
    })
    .await
    .map_err(|_| Fault::new(TIMED_OUT, "Stats API request timed out"))?
}

/// The fault of a read past its 15 s deadline: the caller asks [`answers`] whether the server is slow or hung.
pub(super) const TIMED_OUT: &str = "stats_timeout";

/// Whether the stats server behind `local` still answers its status (stock's in-memory ingest state, no database
/// read) within `deadline`. A read past its deadline with no answer here means the server's loop is stuck.
pub(super) async fn answers(local: &Target, deadline: Duration) -> bool {
    let Ok(request) = Request::builder()
        .method(Method::GET)
        .uri("/api/status")
        .body(Empty::<Bytes>::new())
    else {
        return false;
    };
    matches!(
        tokio::time::timeout(deadline, local.send(request)).await,
        Ok(Ok(res)) if res.status().is_success()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    /// A loopback server that accepts and then either answers 200 or stays silent, as a hung stats worker does.
    async fn server(answer: bool) -> Target {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let target = Target {
            port,
            bearer: bearer().unwrap(),
        };
        let expected = target.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let expected = &expected;
                let service = service_fn(|req: Request<Incoming>| async move {
                    if !answer {
                        std::future::pending::<()>().await;
                    }
                    let valid =
                        expected.authorized(req.headers()) && local_origin(req.headers(), port);
                    Ok::<_, Infallible>(json_response(if valid { 200 } else { 403 }, &json!({})))
                });
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            }
        });
        target
    }

    #[tokio::test]
    async fn sessions_require_authentication_even_on_loopback() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (db, _) = mpsc::channel(1);
        let endpoint = Endpoint::new(listener, db).unwrap();
        let local = endpoint.local.clone();
        let upstream = server(true).await;
        let wrong = upstream.bearer.clone();
        let front = tokio::spawn(async move { serve(&endpoint, upstream).await });
        for path in [
            "/api/sessions",
            "/api/stats/requests",
            "/api/status",
            "/api/sync",
        ] {
            let request = Request::builder()
                .method(if path == "/api/sync" {
                    Method::POST
                } else {
                    Method::GET
                })
                .uri(path)
                .header(HOST, format!("127.0.0.1:{port}"))
                .body(Empty::<Bytes>::new())
                .unwrap();
            for auth in [
                vec![],
                vec![wrong.clone()],
                vec![local.bearer.clone(), wrong.clone()],
            ] {
                let mut request = request.clone();
                for value in auth {
                    request.headers_mut().append(AUTHORIZATION, value);
                }
                assert_eq!(
                    send(port, request).await.unwrap().status(),
                    StatusCode::UNAUTHORIZED
                );
            }
        }
        for path in ["/api/stats/overview", "/api/sync"] {
            let query = serde_json::from_value(json!({"id": 1, "path": path})).unwrap();
            assert_eq!(fetch(&local, query).await.unwrap().get(), "{}");
        }
        assert!(answers(&local, Duration::from_secs(2)).await);
        front.abort();
    }

    #[tokio::test]
    async fn a_server_that_accepts_but_never_answers_its_status_is_not_answering() {
        assert!(answers(&server(true).await, Duration::from_secs(2)).await);
        assert!(!answers(&server(false).await, Duration::from_millis(200)).await);
    }

    #[test]
    fn a_browser_cannot_rebind_the_listener_or_post_from_another_origin() {
        let mut request = Request::builder()
            .header("host", "127.0.0.1:1234")
            .body(())
            .unwrap();
        assert!(local_origin(request.headers(), 1234));
        request
            .headers_mut()
            .insert("origin", "http://example.invalid".parse().unwrap());
        assert!(!local_origin(request.headers(), 1234));
        request.headers_mut().remove("origin");
        request
            .headers_mut()
            .insert("host", "example.invalid:1234".parse().unwrap());
        assert!(!local_origin(request.headers(), 1234));
    }

    #[test]
    fn only_sync_posts_and_only_numeric_ids_are_dynamic() {
        assert_eq!(method("/api/sync"), Some(Method::POST));
        assert_eq!(method("/api/request/003"), Some(Method::GET));
        for path in [
            "/api/request/",
            "/api/request/-1",
            "/api/request/1?x",
            "//other/api/sync",
            "constructor",
            "__proto__",
        ] {
            assert!(method(path).is_none());
        }
    }
}
